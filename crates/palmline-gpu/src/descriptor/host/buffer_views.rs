//! Buffer view descriptions: the title memory a view reads, its host copy,
//! the raw window over it, and whether the host accepts it.

#[cfg(feature = "diagnostics")]
use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::descriptor::View;

/// A view description from its words, with the format as the host has it.
pub(super) fn srv_desc(words: &[u32; 10]) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    let mut words = *words;
    words[0] = crate::resource::pc_format(words[0]);
    // SAFETY: 40 bytes in the host's layout.
    unsafe {
        std::ptr::from_ref(&words)
            .cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>()
            .read_unaligned()
    }
}

pub(super) fn uav_desc(words: &[u32; 10]) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    let mut words = *words;
    words[0] = crate::resource::pc_format(words[0]);
    // SAFETY: 40 bytes in the host's layout.
    unsafe {
        std::ptr::from_ref(&words)
            .cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>()
            .read_unaligned()
    }
}

/// A buffer view of title memory at `address` on its host copy: the first
/// element moves by the copy's offset.
/// Bytes per element of a buffer view.
pub(super) fn element_size(desc: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> u64 {
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32).map_or(0, |(bytes, _)| bytes)
    }
}

/// The title memory a buffer shader or unordered access view reads: its
/// address and length.
pub(crate) fn buffer_range(view: &View) -> Option<(u64, u64)> {
    let (base, words): (u64, &[u32; 10]) = match view {
        View::Shader(r, Some(desc)) => (
            crate::resource::buffer_bytes(*r as crate::object::This)?.0 as u64,
            desc,
        ),
        View::Placed(false, resource, desc) if resource[0] == 1 => (
            u64::from(desc[10]) | u64::from(desc[11]) << 32,
            desc[..10].try_into().ok()?,
        ),
        View::Unordered(r, _, Some(desc)) => {
            let base = crate::resource::buffer_bytes(*r as crate::object::This)?.0 as u64;
            return unordered_range(base, desc);
        }
        View::Placed(true, resource, desc) if resource[0] == 1 => {
            let base = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            return unordered_range(base, desc[..10].try_into().ok()?);
        }
        _ => return None,
    };
    let desc = srv_desc(words);
    let element = element_size(&desc);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    Some((
        base + buffer.FirstElement * element,
        u64::from(buffer.NumElements) * element,
    ))
}

/// The title memory the host slot of buffer view `view` is made on
/// (address, bytes): the whole buffer the view is of, which is what
/// [`make`] finds the host copy by. [`buffer_range`] is the part of it the
/// view reads.
pub(crate) fn buffer_extent(view: &View) -> Option<(u64, u64)> {
    match view {
        View::Shader(r, Some(_)) | View::Unordered(r, _, Some(_)) => {
            let (data, len) = crate::resource::buffer_bytes(*r as crate::object::This)?;
            Some((data as u64, len))
        }
        // The resource description's width, cut to the buffer it pads
        // (`crate::shadow::view_extent`).
        View::Placed(_, resource, desc) if resource[0] == 1 => {
            let base = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            let width = u64::from(resource[4]) | u64::from(resource[5]) << 32;
            let read_end = buffer_range(view).map_or(base.saturating_add(width), |(at, len)| at.saturating_add(len));
            Some((base, crate::shadow::view_extent(base, width, read_end)))
        }
        _ => None,
    }
}

/// The host copy buffer view `view` reads, and the title range (address,
/// bytes) it reads there; `None` for other views and empty ranges.
///
/// The copy is the one the view's slot shows: [`make`] finds it by the
/// whole buffer the view is of ([`buffer_extent`]). Looked up by the range
/// the view reads, as it was, the copy is another one wherever the two
/// lookups differ: for memory outside buffer objects, a view of a part of a
/// buffer that crosses a window line (the buffer's window is two cells, the
/// part's one), and for buffer objects, a part that also lies in a smaller
/// buffer object. The slot then showed a copy nothing brought up to date,
/// and what shaders wrote through it was looked for in the other copy.
pub(crate) fn buffer_copy(view: &View) -> Option<(crate::shadow::Found, u64, u64)> {
    buffer_copy_by(view).map(|(copy, _)| copy)
}

/// [`buffer_copy`], with the title range (address, bytes) the copy was
/// found by: the whole buffer, or the range the view reads.
pub(crate) fn buffer_copy_by(view: &View) -> Option<((crate::shadow::Found, u64, u64), (u64, u64))> {
    buffer_copy_watched(view)?.0
}

/// The host copy as [`buffer_copy_by`] gives it, if the view's memory has
/// one, with the title memory `[start, end)` whose host copies decide the
/// answer: the range the view reads together with the whole buffer it is
/// of. While no change of the copies there is told
/// (`crate::descriptor::stage::changed`), the answer stands. `None` for other views and
/// empty ranges.
#[allow(clippy::type_complexity)]
pub(crate) fn buffer_copy_watched(
    view: &View,
) -> Option<(Option<((crate::shadow::Found, u64, u64), (u64, u64))>, (u64, u64))> {
    let BufferWatch { read: (address, len), extent, watch } = buffer_watch(view)?;
    if let Some((base, width)) = extent
        // (The console is lax: a view may begin past its buffer's end.)
        && address >= base
        && address - base < width.max(1)
        && let Some(shadow) = crate::shadow::found(base, width)
    {
        return Some((Some(((shadow, address, len), (base, width))), watch));
    }
    let found = crate::shadow::found(address, len).map(|shadow| ((shadow, address, len), (address, len)));
    Some((found, watch))
}

/// The read, lookup extent and exact watch of a buffer view. Computing
/// these never looks up a second shadow after a descriptor was installed.
#[derive(Clone, Copy)]
pub(crate) struct BufferWatch {
    pub(crate) read: (u64, u64),
    pub(super) extent: Option<(u64, u64)>,
    pub(crate) watch: (u64, u64),
}

impl BufferWatch {
    /// Descriptor validation uses the padded host allocation. Refreshes
    /// address the logical copy, which can end inside that allocation.
    pub(crate) fn checked_read(&self, offset_in: impl FnOnce(u64) -> Option<u64>) -> Option<(u64, u64)> {
        let (address, len) = self.read;
        offset_in(address)?;
        address.checked_add(len)?;
        Some((address, len))
    }
}

pub(super) fn buffer_watch(view: &View) -> Option<BufferWatch> {
    let (address, len) = buffer_range(view)?;
    if len == 0 {
        return None;
    }
    let extent = buffer_extent(view);
    let end = address.saturating_add(len);
    let watch = extent.map_or((address, end), |(base, width)| {
        (base.min(address), base.saturating_add(width.max(1)).max(end))
    });
    Some(BufferWatch { read: (address, len), extent, watch })
}

/// [`buffer_range`] of an unordered access view of memory at `base`.
fn unordered_range(base: u64, words: &[u32; 10]) -> Option<(u64, u64)> {
    let desc = uav_desc(words);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    let element = if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32)?.0
    };
    Some((
        base + buffer.FirstElement * element,
        u64::from(buffer.NumElements) * element,
    ))
}

/// The host resource a slot made by [`make`] views, if any.
pub(in crate::descriptor) type Kept = Option<ID3D12Resource>;

/// An untyped buffer view (`first`, `count` elements of `element` bytes,
/// `offset` bytes into its host copy: a structured view and its stride, or
/// the title's raw view and 4) as a raw view: its first dword, its dwords,
/// and the bytes (0, 4, 8 or 12) by which it begins before the view's own.
/// Translated shaders read every untyped buffer through raw handles, at
/// `element * stride + offset` for a structured access (the stride from
/// the used-resource entry, or from the table by heap slot for a buffer
/// picked by index), and D3D12 leaves a raw read through a structured view
/// undefined. A raw view must begin on 16 bytes of its buffer
/// (`D3D12_RAW_UAV_SRV_BYTE_ALIGNMENT`); the console's untyped views begin
/// on any dword (the instance culling's index lists begin on 4). So the raw
/// view begins
/// on the 16 bytes at or below the view's start, with as many more dwords,
/// and the shader adds that shift to every byte offset through the slot and
/// takes it from the sizes it reports (`palmline_shader::emit::SLOT_SHIFTS`,
/// [`HostHeap::set_shift`]): it reads the view's own bytes, and the ones
/// before them are outside it. `None` where the bytes do not start on 4 or
/// are not whole dwords. A view of no elements has no dwords (and is
/// refused: left null, as the console's descriptor of no records reads
/// nothing).
pub(super) fn raw_window(offset: u64, first: u64, count: u32, element: u32) -> Option<(u64, u32, u32)> {
    if element == 0 {
        return None;
    }
    let start = first.checked_mul(u64::from(element))?.checked_add(offset)?;
    let bytes = u64::from(count) * u64::from(element);
    if !start.is_multiple_of(4) || !bytes.is_multiple_of(4) {
        return None;
    }
    let shift = start % 16;
    let dwords = if bytes == 0 { 0 } else { u32::try_from((shift + bytes) / 4).ok()? };
    Some(((start - shift) / 4, dwords, shift as u32))
}

/// Whether the host accepts a buffer view with these fields of a buffer of
/// `width` bytes. It removes the device for one it does not (view creation
/// returns nothing), and the console is laxer: the title's heap holds
/// views past their memory's end, of no elements, of typeless formats
/// without the raw flag, with strides the host has no structured buffers
/// for. Since every buffer view of the heap is made for shaders that pick
/// them by index, one such view ended the run.
///
/// A typed view (`unordered`: an unordered access view) also needs its
/// format to be one the host's device takes for buffers
/// (`D3D12_FORMAT_SUPPORT1_BUFFER`), and an unordered one for typed
/// unordered access too (`..._TYPED_UNORDERED_ACCESS_VIEW`): an element
/// size alone does not say so (R32G32B32_FLOAT has one, and few cards store
/// to it). Under Wine only the first: vkd3d-proton derives the typed UAV
/// bit from storage images, while buffer views are storage texel buffers
/// (R32G32B32_FLOAT on RADV). Ported from larpcity/larp 0c5a9eb (#4179,
/// ExzoTikStyle; from victory-7900xtx 08706c7 by mattiolocoding).
pub(super) fn buffer_view_ok(
    format: DXGI_FORMAT,
    first: u64,
    count: u32,
    stride: u32,
    raw: bool,
    width: u64,
    unordered: bool,
) -> bool {
    use crate::resource::family;
    let f = format.0 as u32;
    let element = if raw {
        // raw: R32 typeless, counted in dwords, starting on 16 bytes
        if format != DXGI_FORMAT_R32_TYPELESS || stride != 0 || !first.is_multiple_of(4) {
            return false;
        }
        4
    } else if stride > 0 {
        // structured: no format, a stride the host takes
        if format != DXGI_FORMAT_UNKNOWN || stride > 2048 || !stride.is_multiple_of(4) {
            return false;
        }
        u64::from(stride)
    } else {
        // typed: a format with a size that is not typeless
        let typeless = family(f) == f && family(f + 1) == f;
        match crate::resource::element(f) {
            Some((bytes, 1)) if f != 0 && !typeless && bytes > 0 => bytes,
            _ => return false,
        }
    };
    count > 0
        && first
            .checked_add(u64::from(count))
            .and_then(|end| end.checked_mul(element))
            .is_some_and(|end| end <= width)
        && (raw || stride > 0 || {
            let required = if unordered && !crate::host::on_wine() {
                D3D12_FORMAT_SUPPORT1_BUFFER.0 | D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0
            } else {
                D3D12_FORMAT_SUPPORT1_BUFFER.0
            };
            format_support(format).0 & required == required
        })
}

/// What the host's device supports of `format` (`D3D12_FORMAT_SUPPORT1`),
/// asked once a format for the process (with no lock afterwards); none for
/// a format past the table or with no device. Buffer views
/// ([`buffer_view_ok`]) and texture unordered access views
/// (`texture_views::typed_store`) read it.
pub(crate) fn format_support(format: DXGI_FORMAT) -> D3D12_FORMAT_SUPPORT1 {
    // Every DXGI format there is fits (the last, A4B4G4R4_UNORM, is 191).
    static FORMATS: [std::sync::OnceLock<D3D12_FORMAT_SUPPORT1>; 256] = [const { std::sync::OnceLock::new() }; 256];
    let Some(slot) = usize::try_from(format.0).ok().and_then(|i| FORMATS.get(i)) else {
        return D3D12_FORMAT_SUPPORT1_NONE;
    };
    if let Some(&known) = slot.get() {
        return known;
    }
    let Some(host) = crate::host::host() else {
        return D3D12_FORMAT_SUPPORT1_NONE;
    };
    *slot.get_or_init(|| {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
        // SAFETY: a plain query into a struct of its size.
        let asked = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&raw mut support).cast(),
                size_of_val(&support) as u32,
            )
        };
        if asked.is_ok() { support.Support1 } else { D3D12_FORMAT_SUPPORT1_NONE }
    })
}

/// How many of `count` elements of `element` bytes from `first` on lie in
/// `width` bytes: the console lets a view reach past its buffer's end, the
/// host refuses one (and the slot was left null: every read of it zero). A
/// view with no element inside keeps its count (and is refused).
/// Bytes a typed buffer view reaches past the last element the title gave
/// it, within its host copy ([`elements_inside`] still bounds it there; owned
/// copies are whole 64 KiB). The console does not stop a typed access at the
/// view's last element: `CS_GenerateRayCoords` (022eb4531da1421b) appends
/// 80 x 46 ray-tile blocks to a two-class list of 80 x 45 entries a class, and
/// the classified reconstructions (d9978c76c746d809, 982f3cccd5c04294) read
/// them back by group. When every block is one class (open sky), 80 entries
/// land past the view. Dropped on the host (and read back as zeros), their
/// blocks were never rebuilt and kept the fog and clouds of two frames before:
/// squares in the sky while the camera turns.
const VIEW_SLACK: u64 = 4096;

/// `count` elements of `element` bytes, and [`VIEW_SLACK`] bytes more.
pub(crate) fn with_slack(count: u32, element: u64) -> u32 {
    if element == 0 || count == 0 {
        return count;
    }
    count.saturating_add(u32::try_from(VIEW_SLACK / element).unwrap_or(0))
}

pub(super) fn elements_inside(first: u64, count: u32, element: u64, width: u64) -> u32 {
    let room = (width / element.max(1)).saturating_sub(first);
    match u32::try_from(room) {
        Ok(0) | Err(_) => count,
        Ok(room) => count.min(room),
    }
}

/// Diagnostics: a buffer view left null, and why (one of [`buffer_null`],
/// named as `crate::nullviews` names it). Told at each doubling of the
/// distinct views of a kind.
pub(super) fn left_null(_why: u8, _unordered: bool, _address: u64, _len: u64, _element: u64, _first: u64) {
    #[cfg(feature = "diagnostics")]
    {
        type Seen = std::collections::BTreeMap<(u8, bool, u64), std::collections::HashSet<(u64, u64)>>;
        static SEEN: Mutex<Seen> = Mutex::new(Seen::new());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let views = seen.entry((_why, _unordered, _element)).or_default();
        if views.insert((_address, _len)) && views.len().is_power_of_two() {
            tracing::warn!(
                views = views.len(),
                unordered = _unordered,
                element = _element,
                first = _first,
                len = _len,
                address = format_args!("{_address:#x}"),
                "buffer views left null: {}",
                crate::nullviews::name(_why)
            );
        }
    }
}

/// Why a buffer view's host slot reads nothing, as `crate::nullviews`
/// counts it (its names there): no host copy of its memory; a typed view
/// not on an element of its copy, the copy a buffer of its own; the same
/// in the fed heap, with no buffer of those bytes on the
/// element's grid (`crate::shadow::Shadow::on_element`); a typeless typed view of channels under
/// 32 bits; no element; no element inside the copy; a raw view the host
/// refuses; another view the host refuses (format, stride); unordered
/// access to a copy shaders cannot write. Then two that are not made by
/// [`make`]: a structured view made structured as its bytes do not start
/// on 16 of its copy, which is not null but read through raw handles
/// (`crate::nullviews::MISMATCH`); a root view not on 16 bytes whose
/// program adds no bias to its offsets (`crate::draw`, root SRVs).
pub(crate) mod buffer_null {
    pub(crate) const NO_COPY: u8 = 10;
    pub(crate) const OFF_ELEMENT: u8 = 11;
    pub(crate) const OFF_ELEMENT_NO_ALIAS: u8 = 12;
    pub(crate) const TYPELESS: u8 = 13;
    pub(crate) const NO_ELEMENTS: u8 = 14;
    pub(crate) const PAST_END: u8 = 15;
    pub(crate) const RAW_REFUSED: u8 = 16;
    pub(crate) const REFUSED: u8 = 17;
    pub(crate) const NOT_WRITABLE: u8 = 18;
    #[cfg(feature = "diagnostics")]
    pub(crate) const STRUCTURED_OFF_16: u8 = 19;
    #[cfg(feature = "diagnostics")]
    pub(crate) const ROOT_OFF_16: u8 = 20;
}

/// Diagnostics: why the buffer view being made reads nothing
/// (`crate::nullviews`, one of [`buffer_null`]), counted for the path
/// making it.
pub(super) fn null_buffer(_why: u8) {
    #[cfg(feature = "diagnostics")]
    crate::nullviews::made_null(_why);
}

/// Whether a structured view (`first`, `count` elements of `stride` bytes,
/// `offset` bytes into its host copy) is left structured by
/// [`raw_window`] for its start alone: whole dwords, but not starting on
/// 16 bytes.
#[cfg(feature = "diagnostics")]
fn structured_off_16(offset: u64, first: u64, count: u32, stride: u32) -> bool {
    let bytes = u64::from(count) * u64::from(stride);
    stride != 0
        && bytes.is_multiple_of(4)
        && u32::try_from(bytes / 4).is_ok()
        && first
            .checked_mul(u64::from(stride))
            .and_then(|b| b.checked_add(offset))
            .is_some_and(|start| !start.is_multiple_of(16))
}

/// Diagnostics: a buffer view made (`crate::nullviews::BUFFER_HOW`), from
/// the title's description `title` with `format`: as a raw view from the
/// 16 bytes at or below an untyped view's bytes, by the bytes it begins
/// early (`shift`, see `raw_window`), a structured view's and the title's
/// raw view's apart; else by the description. A structured view left
/// structured for its start alone (none is: `raw_window` takes any start on
/// 4) is noted as read through raw handles (`crate::nullviews::MISMATCH`)
/// for the stage that reads it.
#[cfg(feature = "diagnostics")]
pub(super) fn made_how(unordered: bool, format: DXGI_FORMAT, title: (u64, u32, u32, bool), shift: Option<u32>, offset: u64) {
    use crate::nullviews as n;
    let (first, count, stride, title_raw) = title;
    let how = if let Some(shift) = shift {
        let by = (shift / 4) as usize;
        if title_raw { n::HOW_RAW + by } else { n::HOW_STRUCTURED_RAW + by }
    } else if format == DXGI_FORMAT_UNKNOWN && stride > 0 {
        if structured_off_16(offset, first, count, stride) {
            n::made(n::MISMATCH);
            n::HOW_STRUCTURED_OFF_16
        } else {
            n::HOW_STRUCTURED_OTHER
        }
    } else {
        n::HOW_TYPED
    };
    n::BUFFER_HOW[usize::from(unordered)][how].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Diagnostics: which refusal of [`buffer_view_ok`] a view met.
pub(super) fn refusal(format: DXGI_FORMAT, first: u64, count: u32, raw: bool, unit: u64, width: u64) -> u8 {
    use buffer_null as w;
    let f = format.0 as u32;
    if count == 0 {
        w::NO_ELEMENTS
    } else if first.saturating_mul(unit.max(1)) >= width {
        w::PAST_END
    } else if raw {
        w::RAW_REFUSED
    } else if f != 0 && crate::resource::family(f) == f && crate::resource::family(f + 1) == f {
        w::TYPELESS
    } else {
        w::REFUSED
    }
}

/// The typed format a typed shader view of a typeless format is made in,
/// for the typeless formats of 32-bit channels (R32G32B32A32, R32G32B32,
/// R32G32, R32): its float one. The host takes no typeless typed view;
/// translated shaders declare every typed buffer they read with float
/// channels (`palmline-shader` `emit/lower.rs`, `buffer_load_format_*`),
/// and a load of 32-bit channels converts nothing whatever the number
/// format, so the float format gives the shader the title's bits as any
/// of the family would. Narrower typeless formats (whose number format
/// changes the values) are left refused.
pub(super) fn typeless_as_float(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R32G32B32_TYPELESS => DXGI_FORMAT_R32G32B32_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        _ => return None,
    })
}

/// The host format check of typed buffer views (larpcity/larp 0c5a9eb, #4179). They ask the
/// host's device, so each is skipped without one.
#[cfg(test)]
mod tests {
    use crate::descriptor::host::By;
    use crate::descriptor::host::HostHeap;
    use crate::descriptor::host::SAMPLERS;
    use crate::descriptor::host::buffer_slots::Shifts;
    use crate::descriptor::host::buffer_slots::write_shift;
    use crate::descriptor::host::mirror::Again;
    use crate::descriptor::host::new_heap::null_fill_block_size;
    use crate::descriptor::host::new_heap::null_fill_count;
    use super::*;
    use crate::host::host;

    /// What the device says of `format` itself, asked here without the table.
    fn asked(format: DXGI_FORMAT) -> D3D12_FORMAT_SUPPORT1 {
        let host = host().expect("a host device");
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
        // SAFETY: a plain query into our own structure.
        unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&raw mut support).cast(),
                size_of_val(&support) as u32,
            )
        }
        .unwrap();
        support.Support1
    }

    #[test]
    fn null_fill_bounds_preserve_sampler_fallbacks_and_cap_block() {
        assert_eq!(null_fill_count(true, 128, 2048), 128);
        assert_eq!(null_fill_count(true, 0, 2048), 0);
        assert_eq!(null_fill_count(false, 1024, 131_072), 131_072);

        assert_eq!(null_fill_block_size(0), 0);
        assert_eq!(null_fill_block_size(128), 128);
        assert_eq!(null_fill_block_size(2048), 2048);
        assert_eq!(null_fill_block_size(1_000_000), 1 << 16);
    }

    /// Sampler heaps of fewer title slots than the host's size (the linear
    /// fallbacks after them), of exactly that size, and with no title slot,
    /// made with the debug layer on: the null fill of the title slots says
    /// nothing to the layer. Run alone: the host is made with the layer on.
    #[test]
    #[ignore = "requires D3D12 with the debug layer (Graphics Tools); run alone"]
    fn sampler_heaps_null_fill_their_title_slots_without_validation_messages() {
        // SAFETY: set before the host is made, on the one test thread that uses it.
        unsafe { std::env::set_var("PALMLINE_D3D12_DEBUG", "1") };
        let host = host().expect("a D3D12 host");
        let _ = host.log_messages();
        for count in [128, SAMPLERS, 0] {
            let heap = HostHeap::new(true, count).expect("a host sampler heap");
            assert_eq!(host.log_messages(), None, "sampler heap of {count} title slots");
            drop(heap);
        }
        // SAFETY: the device made above.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    #[test]
    fn formats_without_buffer_support_fail_the_host_check() {
        if host().is_none() {
            eprintln!("no host GPU; skipped");
            return;
        }
        for format in [DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_D32_FLOAT] {
            let supports_buffer = asked(format).0 & D3D12_FORMAT_SUPPORT1_BUFFER.0 != 0;
            if format == DXGI_FORMAT_D32_FLOAT || !crate::host::on_wine() {
                assert!(!supports_buffer, "format {} unexpectedly supports buffers", format.0);
            }
            assert_eq!(
                buffer_view_ok(format, 0, 16, 0, false, 4096, false),
                supports_buffer,
                "buffer validation disagrees with host format support for format {}",
                format.0
            );
        }
    }

    #[test]
    fn a_srv_buffer_format_is_not_necessarily_a_uav_format() {
        if host().is_none() {
            eprintln!("no host GPU; skipped");
            return;
        }
        let format = DXGI_FORMAT_R32G32B32_FLOAT;
        let support = asked(format);
        assert_ne!(support.0 & D3D12_FORMAT_SUPPORT1_BUFFER.0, 0);
        let expected_uav =
            crate::host::on_wine() || support.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0;
        assert!(buffer_view_ok(format, 0, 16, 0, false, 4096, false));
        assert_eq!(buffer_view_ok(format, 0, 16, 0, false, 4096, true), expected_uav);
    }

    #[test]
    fn supported_typed_buffer_views_stay_available() {
        if host().is_none() {
            eprintln!("no host GPU; skipped");
            return;
        }
        for format in [DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_UINT] {
            for uav in [false, true] {
                assert!(buffer_view_ok(format, 2, 16, 0, false, 4096, uav));
                assert!(!buffer_view_ok(format, 1020, 16, 0, false, 4096, uav));
                assert!(!buffer_view_ok(format, 0, 0, 0, false, 4096, uav));
            }
        }
        for uav in [false, true] {
            assert!(buffer_view_ok(DXGI_FORMAT_R32_TYPELESS, 0, 16, 0, true, 4096, uav));
            assert!(buffer_view_ok(DXGI_FORMAT_UNKNOWN, 0, 16, 16, false, 4096, uav));
        }
    }

    #[test]
    fn shifts_keeps_backing_buffer_alive_after_heap_handle_drops() {
        use std::rc::Rc;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Backing {
            dropped: Arc<AtomicBool>,
            _mem: Box<[u32]>,
        }
        impl Drop for Backing {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let mut mem = vec![0u32; palmline_shader::emit::SLOT_STRIDES_COUNT as usize].into_boxed_slice();
        let ptr = mem.as_mut_ptr();
        let backing = Backing { dropped: dropped.clone(), _mem: mem };

        let heap_side = Rc::new(Shifts::new(backing, ptr));
        // Simulates `stage::REGION` cloning its shared `Shifts` handle from `HostHeap::new`.
        let stage_side = Rc::clone(&heap_side);

        // Dropping the `HostHeap`-side owner must NOT drop the backing buffer
        // while `stage::REGION` still holds its clone.
        drop(heap_side);
        assert!(!dropped.load(Ordering::SeqCst));

        // Writes through the surviving clone land in the still-live buffer,
        // skip unchanged shifts, and ignore out-of-bounds indices.
        write_shift(Some(&stage_side), 7, 12);
        // SAFETY: `stage_side` still owns `backing._mem` (`ptr` is live).
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 12);

        // Unchanged shift (12) skips the write (verified by overwriting the
        // backing slot with a sentinel and observing `write_shift` leaves it).
        // SAFETY: `ptr` is live and exclusively accessed by this test.
        unsafe { ptr.add(7).write_volatile(0xDEAD_BEEF) };
        write_shift(Some(&stage_side), 7, 12);
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 0xDEAD_BEEF);

        // Changing back to 4 updates the backing slot.
        write_shift(Some(&stage_side), 7, 4);
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 4);

        // Out-of-bounds index is a no-op.
        write_shift(Some(&stage_side), palmline_shader::emit::SLOT_STRIDES_COUNT, 8);

        // Only dropping the final handle releases the backing buffer.
        drop(stage_side);
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn padded_descriptor_at_byte_32_does_not_refresh_a_16_byte_buffer() {
        let base = 0x5772_0000_0000u64;
        let width = 16;
        let allocation = 64 * 1024;
        // The registry and change log are process-wide.
        const CHILD: &str = "PALMLINE_TEST_PADDED_BUFFER_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .args(["--exact", "descriptor::host::buffer_views::tests::padded_descriptor_at_byte_32_does_not_refresh_a_16_byte_buffer"])
                .env(CHILD, "1")
                .output()
                .expect("the test binary started again");
            let report = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && report.contains("test result: ok. 1 passed;"),
                "{report}\n{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        crate::shadow::register(1, base, width);
        let span = crate::shadow::extent(base).expect("registered buffer");
        assert_eq!(span, (base, 16));
        // A raw SRV at dword eight passes the host allocation check.
        assert!(buffer_view_ok(DXGI_FORMAT_R32_TYPELESS, 8, 1, 0, true, allocation, false));
        let mut resource = [0; 14];
        resource[0] = 1;
        resource[4] = width as u32;
        let mut desc = [0; 16];
        desc[0] = DXGI_FORMAT_R32_TYPELESS.0 as u32;
        desc[1] = 1;
        desc[6] = 1;
        desc[8] = 1;
        desc[10] = base as u32;
        desc[11] = (base >> 32) as u32;
        let read = |first| {
            let mut words = desc;
            words[4] = first;
            buffer_watch(&View::Placed(false, resource, words)).unwrap()
        };
        let offset = |address| crate::shadow::logical_offset(span, address);
        let outside = read(8);
        assert_eq!(outside.read, (base + 32, 4));
        assert_eq!(outside.checked_read(offset), None);
        assert_eq!(outside.watch, (base, base + 36));
        assert_eq!(read(0).checked_read(offset), Some((base, 4)));
        crate::shadow::unregister(1, base);
    }

}

/// The free-run search of [`super::HostHeap::dynamic`], on its own.
#[cfg(test)]
mod free_run_tests {
    use crate::descriptor::host::slots::free_run;
    use crate::descriptor::host::slots::search_order;

    fn ring(taken: &str) -> Vec<bool> {
        taken.bytes().map(|b| b == b'x').collect()
    }

    /// A run that begins before `next` and runs past it is found: the first
    /// part of the search (from `next` to the end) cannot see it.
    #[test]
    fn a_run_that_lies_across_next_is_found() {
        let t = ring("xx....xx");
        assert_eq!(free_run(&t, 2, 4), Some(2));
        // The same ring with `next` past the run's end: found from the start.
        assert_eq!(free_run(&t, 6, 4), Some(2));
        // One free slot short of a run: none.
        assert_eq!(free_run(&t, 2, 5), None);
        // A run never wraps past the end of the ring: the free slots 6, 7, 0 and 1
        // are four, but not in a row on the ring.
        assert_eq!(free_run(&ring("..xxxx.."), 6, 4), None);
        // From the start the first fit is the run at 0, not the wrap.
        assert_eq!(free_run(&ring("..xxxx.."), 0, 2), Some(0));
    }

}

#[cfg(all(test, feature = "diagnostics"))]
mod drawstat_tests {
    use super::drawstat::{BUFFER_NONE, OTHER, READABLE_EMPTY, readable_bucket};

    #[test]
    fn readable_empty_views_do_not_fall_into_other() {
        assert_eq!(readable_bucket(OTHER, true), READABLE_EMPTY);
        assert_eq!(readable_bucket(OTHER, false), OTHER);
        assert_eq!(readable_bucket(BUFFER_NONE, false), BUFFER_NONE);
    }

    /// The table answers as the device does, and a format past it is supported by nothing.
    #[test]
    fn the_table_answers_as_the_device() {
        if host().is_none() {
            eprintln!("no host GPU; skipped");
            return;
        }
        for format in [DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_B5G5R5A1_UNORM, DXGI_FORMAT_D32_FLOAT] {
            assert_eq!(format_support(format).0, asked(format).0, "format {}", format.0);
            // Asked twice, the same.
            assert_eq!(format_support(format).0, asked(format).0, "format {}", format.0);
        }
        assert_eq!(format_support(DXGI_FORMAT(256)).0, 0);
        assert_eq!(format_support(DXGI_FORMAT(-1)).0, 0);
    }
}
