//! Where each subresource goes in an upload buffer, and the footprint of
//! resources placed one after another.

use crate::object::This;

use super::{AllocationInfo, BUFFER, KIB_64, ResourceDesc, TEXTURE_3D};
use super::desc1::AllocationInfo1;
use super::formats::{element, footprint, mip_count};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlacedFootprint {
    pub(crate) offset: u64,
    pub(super) format: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(crate) depth: u32,
    pub(crate) row_pitch: u32,
}

/// Bytes, width and height of one complete storage block. Packed RGB
/// (`R8G8_B8G8_UNORM` / `G8R8_G8B8_UNORM`, DXGI 68/69) shares two color
/// components across two adjacent texels on the same row.
fn texel_block(format: u32) -> Option<(u64, u64, u64)> {
    if matches!(format, 68 | 69) {
        return Some((4, 2, 1));
    }
    let (bytes, block) = element(format)?;
    Some((bytes, block, block))
}

impl PlacedFootprint {
    /// The bytes it spans in a buffer: every row pitched but the last.
    pub(crate) fn bytes(&self) -> Option<u64> {
        let (element, block_w, block_h) = texel_block(self.format)?;
        let lines = u64::from(self.height).div_ceil(block_h) * u64::from(self.depth);
        let last = u64::from(self.width).div_ceil(block_w).checked_mul(element)?;
        u64::from(self.row_pitch)
            .checked_mul(lines.saturating_sub(1))?
            .checked_add(last)
    }

    /// For a read back through a host buffer: this footprint at offset 0
    /// with its rows pitched as the host wants them (multiples of 256
    /// bytes), then the bytes that buffer needs, the bytes of a row, the
    /// rows, and the title's own pitch.
    pub(crate) fn host_rows(&self) -> Option<(PlacedFootprint, [u64; 4])> {
        let (element, block_w, block_h) = texel_block(self.format)?;
        let lines = (u64::from(self.height).div_ceil(block_h) * u64::from(self.depth)).max(1);
        let row = u64::from(self.width).div_ceil(block_w).checked_mul(element)?;
        let pitch = row.max(1).checked_next_multiple_of(256)?;
        let host = PlacedFootprint {
            offset: 0,
            row_pitch: u32::try_from(pitch).ok()?,
            ..*self
        };
        Some((
            host,
            [pitch.checked_mul(lines)?, row, lines, u64::from(self.row_pitch)],
        ))
    }
}

const _: () = assert!(size_of::<PlacedFootprint>() == 32);

pub(crate) const NO_FOOTPRINT: PlacedFootprint = PlacedFootprint {
    offset: u64::MAX,
    format: 0,
    width: 0,
    height: 0,
    depth: 0,
    row_pitch: 0,
};

/// One subresource's upload footprint (offset 0), row count and unpadded row size.
pub(crate) fn subresource(desc: &ResourceDesc, index: u32) -> Option<(PlacedFootprint, u32, u64)> {
    const PITCH: u64 = 256;
    if desc.dimension == BUFFER {
        let footprint = PlacedFootprint {
            offset: 0,
            format: 0,
            width: u32::try_from(desc.width).ok()?,
            height: 1,
            depth: 1,
            row_pitch: u32::try_from(desc.width.checked_next_multiple_of(PITCH)?).ok()?,
        };
        return (index == 0).then_some((footprint, 1, desc.width));
    }
    let mips = mip_count(desc);
    let slices = if desc.dimension == TEXTURE_3D {
        1
    } else {
        u32::from(desc.depth_or_array_size).max(1)
    };
    let mip = index % mips;
    let plane = index / mips / slices;
    let depth_stencil = matches!(desc.format, 19..=22 | 44..=47);
    // Each plane contains all the mip levels and array slices. Depth and
    // stencil copies use separate formats and 512-byte row alignment.
    let (format, pitch_alignment) = match (depth_stencil, plane) {
        (true, 0) => (39, 512), // DXGI_FORMAT_R32_TYPELESS
        (true, 1) => (60, 512), // DXGI_FORMAT_R8_TYPELESS
        (false, 0) => (desc.format, PITCH),
        _ => return None,
    };
    let (element, block_width, block_height) = texel_block(format)?;
    let width = desc
        .width
        .checked_shr(mip)
        .unwrap_or(0)
        .max(1)
        .checked_next_multiple_of(block_width)?;
    let height = u64::from(desc.height)
        .checked_shr(mip)
        .unwrap_or(0)
        .max(1)
        .checked_next_multiple_of(block_height)?;
    let depth = if desc.dimension == TEXTURE_3D {
        u32::from(desc.depth_or_array_size)
            .checked_shr(mip)
            .unwrap_or(0)
            .max(1)
    } else {
        1
    };
    let row_size = (width / block_width).checked_mul(element)?;
    let footprint = PlacedFootprint {
        offset: 0,
        format,
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
        depth,
        row_pitch: u32::try_from(row_size.checked_next_multiple_of(pitch_alignment)?).ok()?,
    };
    Some((
        footprint,
        u32::try_from(height / block_height).ok()?,
        row_size,
    ))
}

/// Device method: places subresources at 512-byte boundaries relative to the
/// caller's base. Row pitch is aligned to 512 bytes for depth/stencil planes
/// and 256 bytes otherwise. Unknown or overflowing sizes give the documented
/// all-ones values.
pub(crate) extern "system" fn copyable_footprints(
    _: This,
    desc: *const ResourceDesc,
    first: u32,
    count: u32,
    base: u64,
    layouts: *mut PlacedFootprint,
    rows: *mut u32,
    row_sizes: *mut u64,
    total: *mut u64,
) {
    const PLACEMENT: u64 = 512;
    // SAFETY: the title passes a description (null is tolerated).
    let desc = unsafe { desc.as_ref() };
    let mut end = 0u64;
    let mut known = desc.is_some();
    for i in 0..count {
        let one = desc.filter(|_| known).and_then(|d| {
            let index = first.checked_add(i)?;
            let (mut footprint, row_count, row_size) = subresource(d, index)?;
            let offset = end.checked_next_multiple_of(PLACEMENT)?;
            footprint.offset = base.checked_add(offset)?;
            let pitch = u64::from(footprint.row_pitch);
            let lines = u64::from(row_count).checked_mul(u64::from(footprint.depth))?;
            let span = pitch
                .checked_mul(lines.saturating_sub(1))?
                .checked_add(row_size)?;
            let next_end = offset.checked_add(span)?;
            base.checked_add(next_end)?;
            end = next_end;
            Some((footprint, row_count, row_size))
        });
        let (layout, row_count, row_size) = match one {
            Some(placed) => placed,
            None => {
                known = false;
                (NO_FOOTPRINT, u32::MAX, u64::MAX)
            }
        };
        let i = i as usize;
        // SAFETY: each output is null or holds `count` entries.
        unsafe {
            if !layouts.is_null() {
                layouts.add(i).write(layout);
            }
            if !rows.is_null() {
                rows.add(i).write(row_count);
            }
            if !row_sizes.is_null() {
                row_sizes.add(i).write(row_size);
            }
        }
    }
    if !known {
        tracing::warn!(?desc, "no footprint for this resource");
    }
    if !total.is_null() {
        // SAFETY: checked non-null.
        unsafe { total.write(if known { end } else { u64::MAX }) };
    }
}

/// Device method: the footprint of resources placed one after another.
/// Returns a 16-byte value, through a hidden first argument. Invalid input
/// gives the documented size `u64::MAX`.
pub(crate) extern "system" fn allocation_info(
    out: *mut AllocationInfo,
    _: This,
    _visible: u32,
    count: u32,
    descs: *const ResourceDesc,
) -> *mut AllocationInfo {
    let descs = if descs.is_null() {
        &[][..]
    } else {
        // SAFETY: the title passes `count` descriptions.
        unsafe { std::slice::from_raw_parts(descs, count as usize) }
    };
    // SAFETY: the caller passes room for the value.
    unsafe { out.write(place(descs.iter().copied().map(Some), |_, _| ())) };
    out
}

/// Resources placed one after another: the whole footprint, telling `each`
/// where every resource goes. Unknown sizes give `u64::MAX`.
pub(super) fn place(
    descs: impl Iterator<Item = Option<ResourceDesc>>,
    mut each: impl FnMut(usize, AllocationInfo1),
) -> AllocationInfo {
    let mut total = AllocationInfo {
        size: 0,
        alignment: KIB_64,
    };
    for (i, desc) in descs.enumerate() {
        let Some((desc, one)) = desc.and_then(|desc| {
            let Some(one) = footprint(&desc) else {
                tracing::warn!(?desc, "no size for this resource");
                return None;
            };
            Some((desc, one))
        }) else {
            each(
                i,
                AllocationInfo1 {
                    offset: u64::MAX,
                    alignment: 0,
                    size: u64::MAX,
                },
            );
            return AllocationInfo {
                size: u64::MAX,
                alignment: 0,
            };
        };
        tracing::trace!(?desc, ?one, "allocation info");
        let offset = total.size.next_multiple_of(one.alignment);
        each(
            i,
            AllocationInfo1 {
                offset,
                alignment: one.alignment,
                size: one.size,
            },
        );
        total.size = offset + one.size;
        total.alignment = total.alignment.max(one.alignment);
    }
    total
}
