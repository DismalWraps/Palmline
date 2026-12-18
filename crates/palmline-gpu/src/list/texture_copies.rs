//! Copies of texture regions, read-backs into title memory, copies into
//! upload blocks, and resolves.

use crate::object::This;

use super::host_list_work;
use super::barriers::uses;
use super::copies::{COPY_DEST, COPY_SOURCE, buffer_range, unlike};

/// A copy location as titles pass it, laid out as the host's: a resource,
/// then a subresource index (type 0) or a placed footprint (type 1).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CopyLocation {
    pub(super) resource: This,
    pub(super) kind: u32,
    footprint: crate::resource::PlacedFootprint,
}

/// Subresource index encoded in `CopyLocation` when `kind == 0`
/// (`D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX`).
fn copy_location_subresource(location: &CopyLocation) -> Option<u32> {
    (location.kind == 0).then_some(location.footprint.offset as u32)
}

/// Whether copying from `src_subresource` (`source_box`) to `dst_subresource`
/// at `(x, y, z)` on the same texture must be skipped: full-subresource copies
/// (`None`), degenerate/empty boxes (`min >= max`), or overlapping regions on
/// the same subresource.
fn same_subresource_copy_conflicts(
    dst_subresource: u32,
    src_subresource: u32,
    x: u32,
    y: u32,
    z: u32,
    source_box: Option<[u32; 6]>,
) -> bool {
    if dst_subresource != src_subresource {
        return false;
    }
    let Some([left, top, front, right, bottom, back]) = source_box else {
        return true;
    };
    if left >= right || top >= bottom || front >= back {
        return true;
    }
    let overlaps_1d = |src_min: u32, src_max: u32, dst_min: u32| -> bool {
        let extent = u64::from(src_max - src_min);
        let dst_max = u64::from(dst_min) + extent;
        u64::from(src_min) < dst_max && u64::from(dst_min) < u64::from(src_max)
    };
    overlaps_1d(left, right, x)
        && overlaps_1d(top, bottom, y)
        && overlaps_1d(front, back, z)
}

/// Texture to texture on the GPU; buffer to texture through an upload
/// buffer filled at submission. Texture to buffer (read back) is not done
/// yet.
pub(super) extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    let _zone = palmline_tracy::zone_fine!("list: copy texture region");
    use windows::Win32::Graphics::Direct3D12::{D3D12_BOX, D3D12_TEXTURE_COPY_LOCATION};
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    // SAFETY: the title passes both locations (null is tolerated).
    let (Some(list), Some(&dst), Some(&src)) = (host_list_work(this), unsafe { dst.as_ref() }, unsafe {
        src.as_ref()
    }) else {
        return;
    };
    crate::mesh_rest::leave(list);
    let Some(to) = crate::resource::host_resource(dst.resource) else {
        // Texture to buffer: a read back. The list copies the texels
        // into a host buffer of ours; once it has run they go to the
        // title's buffer (`HostList::defer_read_back`).
        // The title reads two tiny float targets back every frame (5x1
        // and 1x1 RGBA32F, 80 and 16 bytes: one run), and read a buffer
        // nobody wrote.
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let made = read_back(list, dst, x, y, z, src, source_box);
        if n <= 16 || n.is_multiple_of(4096) || made.is_err() {
            static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            if made.is_err() && REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 16 {
                return;
            }
            let source = crate::resource::host_resource(src.resource).map(|r| {
                // SAFETY: a live resource.
                let d = unsafe { r.GetDesc() };
                format!("{}x{} f{} mips {}", d.Width, d.Height, d.Format.0, d.MipLevels)
            });
            tracing::debug!(
                copies = n,
                made = ?made,
                source = ?source,
                source_kind = src.kind,
                destination_kind = dst.kind,
                destination_offset = dst.footprint.offset,
                destination_bytes = ?dst.footprint.bytes(),
                "copies: a texture to buffer copy (a read back)"
            );
        }
        return;
    };
    if unlike(dst.resource, src.resource) {
        return;
    }
    let mut from = src;
    let _upload; // keeps the source alive while this call records it
    #[cfg(feature = "diagnostics")]
    let mut read = None;
    if src.kind == FOOTPRINT {
        let (Some(host), Some(bytes)) = (crate::host::host(), src.footprint.bytes()) else {
            return;
        };
        let Some(data) = buffer_range(src.resource, src.footprint.offset, bytes) else {
            return;
        };
        // Memory the GPU owns: from its host copy, on the card.
        let (buffer, offset) = if crate::regions::owned(data as usize, bytes as usize) {
            let Some(placed) = owned_footprint_source(list, host, data as u64, bytes) else {
                return;
            };
            placed
        } else {
            let Some((buffer, staging)) = list.upload(host, bytes) else {
                return;
            };
            // The list owns this mapped D3D12 upload buffer. Wine can report
            // its address as MEM_FREE, so use the host-upload path.
            list.defer_fill(staging, data, bytes as usize, crate::host::StepFrom::FillFootprint);
            (buffer, 0)
        };
        from.resource = buffer.as_raw().cast_const().cast();
        from.footprint.offset = offset;
        #[cfg(feature = "diagnostics")]
        {
            // SAFETY: a live buffer.
            read = Some((unsafe { buffer.GetGPUVirtualAddress() } + offset, bytes));
        }
        _upload = buffer;
    } else {
        let Some(texture) = crate::resource::host_resource(src.resource) else {
            return;
        };
        if to.as_raw() == texture.as_raw()
            && let (Some(dst_sub), Some(src_sub)) =
                (copy_location_subresource(&dst), copy_location_subresource(&src))
        {
            // SAFETY: `source_box`, when non-null, points to a readable title
            // `D3D12_BOX` (`[u32; 6]`), as required by `CopyTextureRegion`.
            let src_box = unsafe { source_box.as_ref() }.copied();
            if same_subresource_copy_conflicts(dst_sub, src_sub, x, y, z, src_box) {
                return;
            }
        }
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(texture) {
            crate::texture::used(src.resource);
        }
        uses(list, src.resource, COPY_SOURCE);
        from.resource = texture.as_raw().cast_const().cast();
    }
    uses(list, dst.resource, COPY_DEST);
    crate::texture::host_written(dst.resource);
    let mut to_location = dst;
    to_location.resource = to.as_raw().cast_const().cast();
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    {
        let text = || {
            // SAFETY: a live texture; the box is the title's or null.
            let (d, b) = unsafe { (to.GetDesc(), host_box.map(|b| *b)) };
            format!(
                "copy to {:?} {}x{} f{} sub/kind {} at {x},{y},{z} from {:?} kind {} footprint {:?} box {b:?}",
                dst.resource,
                d.Width,
                d.Height,
                d.Format.0,
                dst.kind,
                src.resource,
                src.kind,
                (src.kind == FOOTPRINT).then_some(src.footprint)
            )
        };
        match read {
            Some(range) => list.note_read(text, range),
            None => list.note_op(text),
        }
    }
    const _: () = {
        assert!(size_of::<CopyLocation>() == size_of::<D3D12_TEXTURE_COPY_LOCATION>());
        assert!(
            std::mem::offset_of!(CopyLocation, footprint)
                == std::mem::offset_of!(D3D12_TEXTURE_COPY_LOCATION, Anonymous)
        );
        assert!(std::mem::offset_of!(crate::resource::PlacedFootprint, offset) == 0);
        assert!(size_of::<[u32; 6]>() == size_of::<D3D12_BOX>());
        assert!(align_of::<[u32; 6]>() == align_of::<D3D12_BOX>());
    };
    // SAFETY: an open list; both locations in the host's layout, naming
    // live resources; the box is the title's (same layout).
    unsafe {
        list.list.CopyTextureRegion(
            (&raw const to_location).cast(),
            x,
            y,
            z,
            (&raw const from).cast(),
            host_box,
        )
    };
}

/// The buffer and offset a buffer-to-texture copy reads `bytes` of title
/// memory at `data` from, memory the GPU owns: its host copy, where the
/// offset suits a placed footprint (512 bytes); else a buffer of the list's
/// own the bytes are first copied into on the card. `None` (said once) if
/// there is no host copy.
fn owned_footprint_source(
    list: &crate::host::HostList,
    host: &crate::host::Host,
    data: u64,
    bytes: u64,
) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u64)> {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT,
    };
    let Some(shadow) = crate::shadow::find(data, bytes).filter(|s| s.left(data) >= bytes) else {
        crate::regions::refused(crate::regions::Refused::Copy, data as usize, bytes as usize);
        return None;
    };
    shadow.refresh(list, data, bytes, crate::askwhy::Ask::sized(crate::askwhy::Who::CopySource, bytes));
    #[cfg(feature = "diagnostics")]
    crate::regions::on_card(0, data as usize, bytes as usize);
    let at = shadow.offset(data);
    crate::barriers::wait(list, crate::barriers::Wait::CopyBefore);
    if at.is_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT)) {
        return Some((shadow.buffer.clone(), at));
    }
    let Some(through) = transient_copy_buffer(host, bytes) else {
        crate::regions::refused(crate::regions::Refused::Copy, data as usize, bytes as usize);
        return None;
    };
    // SAFETY: an open list; the range lies in the live copy (checked
    // above); `through` is fresh, so in the common state until this copy.
    unsafe {
        list.list.CopyBufferRegion(&through, 0, &shadow.buffer, at, bytes);
        list.list.ResourceBarrier(&[crate::host::transition(
            &through,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
    }
    list.keep(&through);
    Some((through, 0))
}

/// A buffer on the card a copy goes through (`copy_owned`,
/// `owned_footprint_source`): placed in one of `crate::heaps`' card heaps,
/// which are kept and reused, where it fits; else committed, as before
/// (always with `PALMLINE_PLACED_COPY_BUFFERS=0`). Its bytes are not
/// zeroed: both callers write the whole range they copy before it is read,
/// and keep it in the list (`HostList::keep`) until the list's submission
/// has finished.
pub(super) fn transient_copy_buffer(
    host: &crate::host::Host,
    size: u64,
) -> Option<windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON};
    placed_copy_buffers()
        .then(|| {
            crate::heaps::buffer(
                &host.device,
                crate::heaps::Kind::Card,
                crate::hostmem::Pool::Bind,
                size,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_FLAG_NONE,
            )
        })
        .flatten()
        .or_else(|| host.uav_buffer(crate::hostmem::Pool::Bind, size))
}

/// Whether [`transient_copy_buffer`] places its buffers: on unless
/// `PALMLINE_PLACED_COPY_BUFFERS` is an off word. Read once.
fn placed_copy_buffers() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::asked("PALMLINE_PLACED_COPY_BUFFERS") != Some(false))
}

/// Records a texture to buffer copy (a read back) of [`copy_texture_region`]
/// into `list`, or says why not.
#[allow(clippy::too_many_arguments)] // the method's own arguments
fn read_back(
    list: &crate::host::HostList,
    dst: CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: CopyLocation,
    source_box: *const [u32; 6],
) -> Result<(), &'static str> {
    use windows::Win32::Graphics::Direct3D12::D3D12_BOX;
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    if dst.kind != FOOTPRINT || src.kind == FOOTPRINT {
        return Err("not a texture subresource into a placed footprint");
    }
    if (x, y, z) != (0, 0, 0) {
        return Err("a destination corner other than the footprint's");
    }
    let host = crate::host::host().ok_or("no host")?;
    let (footprint, [size, row, rows, pitch]) = dst.footprint.host_rows().ok_or("an unknown format")?;
    // The title's buffer holds every row at its own pitch.
    let bytes = pitch * (rows - 1) + row;
    let data = buffer_range(dst.resource, dst.footprint.offset, bytes).ok_or("a destination outside its buffer")?;
    // A buffer object of `crate::bufobj`'s class there leaves it: the texels
    // go to title memory.
    crate::bufobj::destination(data as usize, bytes as usize);
    let texture = crate::resource::host_resource(src.resource).ok_or("no host texture")?;
    // Memory the GPU owns: straight into its host copy, on the card, where
    // the title's rows are pitched as the host's and the offset suits a
    // placed footprint; else not made (said once).
    let owned = if crate::regions::owned(data as usize, bytes as usize) {
        use windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT;
        let mut title = dst.footprint;
        title.offset = 0;
        let copy = crate::shadow::find(data as u64, bytes).filter(|s| s.left(data as u64) >= bytes);
        let Some(copy) = copy.filter(|c| {
            title == footprint && c.offset(data as u64).is_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT))
        }) else {
            crate::regions::refused(crate::regions::Refused::ReadBack, data as usize, bytes as usize);
            return Err("into memory the GPU owns, with rows or an offset the host cannot copy to");
        };
        copy.refresh(list, data as u64, bytes, crate::askwhy::Ask::sized(crate::askwhy::Who::CopyDest, bytes as u64));
        copy.gpu_writes(list, data as u64, bytes);
        #[cfg(feature = "diagnostics")]
        crate::regions::on_card(data as usize, 0, bytes as usize);
        title.offset = copy.offset(data as u64);
        Some((copy.buffer.clone(), title))
    } else {
        None
    };
    if let Some((buffer, placed)) = owned {
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(texture) {
            crate::texture::used(src.resource);
        }
        uses(list, src.resource, COPY_SOURCE);
        let mut from = src;
        from.resource = texture.as_raw().cast_const().cast();
        let mut to = dst;
        to.resource = buffer.as_raw().cast_const().cast();
        to.footprint = placed;
        let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
        crate::barriers::wait(list, crate::barriers::Wait::CopyBefore);
        // SAFETY: an open list; both locations in the host's layout, naming
        // a live texture and the live host copy, which the list keeps; the
        // footprint lies in the copy (checked above); the box is the
        // title's.
        unsafe {
            list.list
                .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
        };
        crate::barriers::wait(list, crate::barriers::Wait::CopyAfter);
        return Ok(());
    }
    let buffer = host.read_back_buffer(crate::hostmem::Pool::ReadBack, size).ok_or("no read-back buffer")?;
    #[cfg(feature = "diagnostics")]
    if crate::texture::title_written(texture) {
        crate::texture::used(src.resource);
    }
    uses(list, src.resource, COPY_SOURCE);
    let mut from = src;
    from.resource = texture.as_raw().cast_const().cast();
    let mut to = dst;
    to.resource = buffer.as_raw().cast_const().cast();
    to.footprint = footprint;
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    list.note_op(|| {
        format!(
            "read back of {:?} sub {} into buffer {:?}+{:#x}: {rows} rows of {row} bytes",
            src.resource, src.footprint.offset as u32, dst.resource, dst.footprint.offset
        )
    });
    // SAFETY: an open list; both locations in the host's layout (asserted
    // in `copy_texture_region`), naming a live texture and our buffer, which
    // the list keeps until it is reset; the box is the title's.
    unsafe {
        list.list
            .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
    };
    list.defer_read_back(buffer, data, [row as usize, rows as usize, pitch as usize]);
    Ok(())
}

/// What a copy out of a subresource of a title texture needs around it, by
/// the host layout the subresource has where the copy stands (`None`: the
/// texture has no such subresource).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyBracket {
    /// No such subresource: nothing is recorded.
    Invalid,
    /// Its layout holds the copy's read: waits before and after the copy.
    Held,
    /// Its layout does not: taken from this layout to COPY_SOURCE and back.
    Around(u32),
}

fn copy_bracket(layout: Option<u32>) -> CopyBracket {
    match layout {
        None => CopyBracket::Invalid,
        Some(layout) if crate::barriers::holds(layout, crate::barriers::ACCESS_COPY_SOURCE) => CopyBracket::Held,
        Some(layout) => CopyBracket::Around(layout),
    }
}

/// The title's copy of a readback item's level, where it states it
/// (`gctx_copy_from_texture_memory_q`, `crate::copyback::buffers`
/// `item_copy`): subresource `subresource` of title texture `resource` into
/// the item's block `buffer` at `footprint`, recorded in title list `this`
/// where it stands, as a read back of [`copy_texture_region`]'s.
/// False if there is no list or host copy, or no such subresource.
///
/// On the console the title copies the level as plain memory and states
/// no barrier for it, so the texture may be in a layout that does not
/// hold a copy's read (a target's, unordered access): a title texture's
/// subresource is then taken to COPY_SOURCE and back around the copy, and
/// otherwise the copy waits for the work before it and the work after it
/// waits for the copy (on AMD the phone's photos came out black without
/// it). A texture of the layer's own is moved by [`uses`].
pub(crate) fn copy_into_block(
    this: This,
    resource: This,
    subresource: u32,
    buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    footprint: windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) -> bool {
    use windows::Win32::Graphics::Direct3D12::*;
    let (Some(list), Some(copy)) = (host_list_work(this), crate::resource::host_copy(resource)) else {
        return false;
    };
    let texture = &copy.texture;
    let title_owned = copy.rest().is_none();
    let bracket = if title_owned {
        match copy_bracket(list.layout_of_now(&copy, subresource)) {
            CopyBracket::Invalid => return false,
            CopyBracket::Held => None,
            CopyBracket::Around(layout) => Some(crate::barriers::around(
                texture,
                [subresource, 0, 0, 0, 0, 0],
                layout,
                crate::barriers::ACCESS_COPY_SOURCE,
            )),
        }
    } else {
        None
    };
    let texture = &copy.texture;
    // The title's `gctx_copy_from_texture_memory_q` uses `CopyMemoryToMemoryX`
    // on the console and may not transition the texture into a copy-source
    // layout first. For title-managed textures (`rest().is_none()`), bracket
    // with a layout transition to `COPY_SOURCE` (and back) when the texture's
    // current layout does not allow copy reads, or emit a copy-before barrier
    // otherwise so prior GPU writes (and DCC on AMD) are visible to
    // `CopyTextureRegion`. Layer-owned textures (`rest().is_some()`) are
    // transitioned by `uses` via `own_use`.
    let bracket = if copy.rest().is_none() {
        match copy_bracket(list.layout_of_now(&copy, subresource)) {
            CopyBracket::Invalid => return false,
            CopyBracket::Held => None,
            CopyBracket::Around(l) => {
                Some(crate::barriers::around(texture, [subresource, 0, 0, 0, 0, 0], l, crate::barriers::ACCESS_COPY_SOURCE))
            }
        }
    } else {
        None
    };
    crate::mesh_rest::leave(list);
    #[cfg(feature = "diagnostics")]
    if crate::texture::title_written(texture) {
        crate::texture::used(resource);
    }
    uses(list, resource, COPY_SOURCE);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("copy of {resource:?} sub {subresource} into a readback item's block"));
    if let Some([there, _]) = &bracket {
        crate::barriers::record_textures(&list.list, std::slice::from_ref(there));
    } else if title_owned {
        crate::barriers::wait(list, crate::barriers::Wait::CopyBefore);
    }
    // SAFETY: an open list; a live texture and our buffer, which the list
    // keeps until it is reset; the footprint lies in the buffer.
    unsafe {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
        };
        list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
    }
    if let Some([_, back]) = &bracket {
        crate::barriers::record_textures(&list.list, std::slice::from_ref(back));
    } else if title_owned {
        crate::barriers::wait(list, crate::barriers::Wait::CopyAfter);
    }
    list.keep(buffer);
    true
}

#[allow(clippy::too_many_arguments)] // the method's own arguments
pub(super) extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

/// The extent of subresource `sub` of a texture of `desc` and `shape`
/// (mips, slices, planes): its mip's width and height, at least 1 each.
/// Each array slice and plane repeats the same mip chain.
fn resolve_extent(
    desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
    shape: [u32; 3],
    sub: u32,
) -> Result<[i32; 2], &'static str> {
    if crate::barriers::covers(shape, crate::barriers::WHOLE, sub) != Some(true) {
        return Err("subresource index out of range");
    }
    let mip = sub % shape[0];
    const OVERFLOW: &str = "resolve extent overflow";
    let width = desc.Width.checked_shr(mip).ok_or(OVERFLOW)?;
    let height = desc.Height.checked_shr(mip).ok_or(OVERFLOW)?;
    Ok([i32::try_from(width.max(1)).map_err(|_| OVERFLOW)?, i32::try_from(height.max(1)).map_err(|_| OVERFLOW)?])
}

/// How a resolve is recorded: whole, or as a region bounded by both
/// subresources' extents.
#[derive(Debug, PartialEq)]
enum ResolveDispatch {
    Full,
    Region(windows::Win32::Foundation::RECT),
}

/// Whether and how the resolve of subresource `src_sub` of `src` into
/// `dst_sub` of `dst` is recorded: both 2D textures, the source with more
/// than one sample and the destination with one, both subresources inside
/// their textures and their extents in a rectangle's range. Whole where the
/// base sizes, array sizes and selected mips' extents agree (as
/// `ResolveSubresource` requires); else the region both mips cover, as the
/// console clips a larger source to the destination.
fn resolve_dispatch(
    dst: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
    dst_shape: [u32; 3],
    dst_sub: u32,
    src: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
    src_shape: [u32; 3],
    src_sub: u32,
) -> Result<ResolveDispatch, &'static str> {
    use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    if src.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || dst.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D {
        return Err("non-Texture2D resource");
    }
    if src.SampleDesc.Count <= 1 || dst.SampleDesc.Count != 1 {
        return Err("invalid MSAA sample counts");
    }
    let dst_extent = resolve_extent(dst, dst_shape, dst_sub)?;
    let src_extent = resolve_extent(src, src_shape, src_sub)?;
    if dst.Width == src.Width
        && dst.Height == src.Height
        && dst.DepthOrArraySize == src.DepthOrArraySize
        && dst_extent == src_extent
    {
        return Ok(ResolveDispatch::Full);
    }
    Ok(ResolveDispatch::Region(windows::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: dst_extent[0].min(src_extent[0]),
        bottom: dst_extent[1].min(src_extent[1]),
    }))
}

/// Resolves skipped as invalid ([`resolve_dispatch`]), since the start.
static RESOLVES_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) extern "system" fn resolve(
    this: This,
    dst: This,
    dst_sub: u32,
    src: This,
    src_sub: u32,
    format: u32,
) {
    let _zone = palmline_tracy::zone_fine!("list: resolve");
    if let Some(list) = host_list_work(this)
        && let (Some(to), Some(from)) = (
            crate::resource::host_copy(dst),
            crate::resource::host_copy(src),
        )
    {
        use windows::Win32::Graphics::Direct3D12::D3D12_RESOLVE_MODE_AVERAGE;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
        const RESOLVE_DEST: u32 = 0x1000;
        const RESOLVE_SOURCE: u32 = 0x2000;
        if unlike(dst, src) {
            return;
        }
        // SAFETY: both host copies hold their live textures.
        let (a, b) = unsafe { (to.texture.GetDesc(), from.texture.GetDesc()) };
        // Checked before anything is recorded or counted written: an invalid
        // resolve is undefined on the host (a removed device at worst).
        let dispatch = match resolve_dispatch(&a, to.shape(), dst_sub, &b, from.shape(), src_sub) {
            Ok(dispatch) => dispatch,
            Err(reason) => {
                RESOLVES_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(?dst, dst_sub, ?src, src_sub, "resolve: skipped, {reason} (said once; counted)");
                });
                return;
            }
        };
        crate::mesh_rest::leave(list);
        uses(list, dst, RESOLVE_DEST);
        uses(list, src, RESOLVE_SOURCE);
        crate::texture::host_written(dst);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("resolve {src:?} to {dst:?} format {format}"));
        let format = if crate::resource::stands_in(dst) { a.Format } else { DXGI_FORMAT(format as i32) };
        let (to, from) = (&to.texture, &from.texture);
        // SAFETY: an open list7 (inherits ID3D12GraphicsCommandList1) and
        // live textures; `resolve_dispatch` checked the subresources and
        // bounded a region by both selected mips.
        unsafe {
            match dispatch {
                ResolveDispatch::Full => list.list.ResolveSubresource(to, dst_sub, from, src_sub, format),
                ResolveDispatch::Region(rect) => list.list7.ResolveSubresourceRegion(
                    to,
                    dst_sub,
                    0,
                    0,
                    from,
                    src_sub,
                    Some(&rect),
                    format,
                    D3D12_RESOLVE_MODE_AVERAGE,
                ),
            }
        }
    }
}

/// The layout a readback item's copy finds its subresource in, and what
/// the copy records around it by that layout.
#[cfg(test)]
mod resolve_tests {
    use super::{ResolveDispatch, resolve_dispatch};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    fn resolve_texture(width: u64, height: u32, mips: u16, slices: u16, samples: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width,
            Height: height,
            MipLevels: mips,
            DepthOrArraySize: slices,
            SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
            ..Default::default()
        }
    }

    fn region(right: i32, bottom: i32) -> Result<ResolveDispatch, &'static str> {
        Ok(ResolveDispatch::Region(RECT { left: 0, top: 0, right, bottom }))
    }

    #[test]
    fn resolve_clips_equal_bases_to_the_selected_mip() {
        let dst = resolve_texture(257, 3, 4, 3, 1);
        let src = resolve_texture(257, 3, 1, 3, 4);
        // Four mips per slice, three slices per plane: plane 1, slice 2, mip 2.
        assert_eq!(resolve_dispatch(&dst, [4, 3, 2], 22, &src, [1, 3, 2], 5), region(64, 1));
        assert_eq!(resolve_dispatch(&dst, [4, 3, 2], 24, &src, [1, 3, 2], 5), Err("subresource index out of range"));
        assert_eq!(resolve_dispatch(&dst, [4, 3, 2], 22, &src, [1, 3, 2], 6), Err("subresource index out of range"));
    }

    #[test]
    fn resolve_uses_region_for_matching_mips_of_different_bases() {
        let dst = resolve_texture(512, 256, 3, 2, 1);
        let src = resolve_texture(256, 128, 1, 2, 4);
        // Slice 1, mip 1 of the destination matches slice 1 of the MSAA source.
        assert_eq!(resolve_dispatch(&dst, [3, 2, 1], 4, &src, [1, 2, 1], 1), region(256, 128));
    }

    #[test]
    fn resolve_uses_full_for_matching_bases_and_selected_slices() {
        let dst = resolve_texture(512, 256, 3, 3, 1);
        let src = resolve_texture(512, 256, 1, 3, 4);
        assert_eq!(resolve_dispatch(&dst, [3, 3, 1], 6, &src, [1, 3, 1], 1), Ok(ResolveDispatch::Full));
    }

    #[test]
    fn resolve_uses_region_for_different_array_sizes() {
        let dst = resolve_texture(128, 64, 1, 1, 1);
        let src = resolve_texture(128, 64, 1, 2, 4);
        assert_eq!(resolve_dispatch(&dst, [1, 1, 1], 0, &src, [1, 2, 1], 1), region(128, 64));
    }

    #[test]
    fn resolve_clips_each_axis_to_the_smaller_extent() {
        let dst = resolve_texture(256, 64, 1, 1, 1);
        let src = resolve_texture(128, 128, 1, 1, 4);
        assert_eq!(resolve_dispatch(&dst, [1; 3], 0, &src, [1; 3], 0), region(128, 64));
    }

    #[test]
    fn resolve_requires_msaa_to_single_sample_2d_textures() {
        use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        let dst = resolve_texture(128, 64, 1, 1, 1);
        let src = resolve_texture(128, 64, 1, 1, 4);
        let volume_dst = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..dst };
        let volume_src = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..src };
        let dispatch = |to, from| resolve_dispatch(to, [1; 3], 0, from, [1; 3], 0);
        assert_eq!(dispatch(&dst, &src), Ok(ResolveDispatch::Full));
        assert_eq!(dispatch(&volume_dst, &src), Err("non-Texture2D resource"));
        assert_eq!(dispatch(&dst, &volume_src), Err("non-Texture2D resource"));
        assert_eq!(dispatch(&dst, &dst), Err("invalid MSAA sample counts"));
        assert_eq!(dispatch(&src, &src), Err("invalid MSAA sample counts"));
    }

    #[test]
    fn resolve_rejects_extents_outside_rect_range_before_clipping() {
        let dst = resolve_texture(128, 64, 1, 1, 1);
        let src = resolve_texture(128, 64, 1, 1, 4);
        let wide = resolve_texture(i32::MAX as u64 + 1, 64, 1, 1, 1);
        let tall = resolve_texture(128, i32::MAX as u32 + 1, 1, 1, 4);
        let dispatch = |to, from| resolve_dispatch(to, [1; 3], 0, from, [1; 3], 0);
        assert_eq!(dispatch(&dst, &src), Ok(ResolveDispatch::Full));
        assert_eq!(dispatch(&wide, &src), Err("resolve extent overflow"));
        assert_eq!(dispatch(&dst, &tall), Err("resolve extent overflow"));
    }
}

#[cfg(test)]
mod copy_bracket_tests {
    use super::{CopyBracket, copy_bracket};
    use crate::barriers::{
        ACCESS_COPY_SOURCE, LAYOUT_COMMON, LAYOUT_COPY_DEST, LAYOUT_COPY_SOURCE, LAYOUT_UNORDERED_ACCESS, WHOLE,
        covers, holds, layout_after,
    };

    // D3D12_BARRIER_LAYOUT_RENDER_TARGET, _SHADER_RESOURCE.
    const RENDER_TARGET: u32 = 2;
    const SHADER_RESOURCE: u32 = 6;

    #[test]
    fn copy_source_holds_only_its_layouts() {
        for layout in [LAYOUT_COMMON, 1, LAYOUT_COPY_SOURCE, 19] {
            assert!(holds(layout, ACCESS_COPY_SOURCE), "layout {layout}");
        }
        for layout in [RENDER_TARGET, LAYOUT_UNORDERED_ACCESS, LAYOUT_COPY_DEST, SHADER_RESOURCE, u32::MAX] {
            assert!(!holds(layout, ACCESS_COPY_SOURCE), "layout {layout}");
        }
    }

    #[test]
    fn each_subresource_follows_the_entries_that_cover_it() {
        // 4 mips, 3 slices, 1 plane.
        let shape = [4, 3, 1];
        let mip2_slice0 = 2;
        let mip1_slice2 = 1 + 2 * 4;
        let entries = [
            (WHOLE, SHADER_RESOURCE),
            ([mip2_slice0, 0, 0, 0, 0, 0], RENDER_TARGET),
            // Mips 1 and 2 of slices 1 and 2.
            ([1, 2, 1, 2, 0, 1], LAYOUT_UNORDERED_ACCESS),
            ([0, 0, 0, 0, 0, 0], LAYOUT_COPY_SOURCE),
        ];
        assert_eq!(layout_after(shape, LAYOUT_COMMON, entries, mip2_slice0), Some(RENDER_TARGET));
        assert_eq!(layout_after(shape, LAYOUT_COMMON, entries, mip1_slice2), Some(LAYOUT_UNORDERED_ACCESS));
        assert_eq!(layout_after(shape, LAYOUT_COMMON, entries, 0), Some(LAYOUT_COPY_SOURCE));
        // Mip 3 of slice 1: only the whole-texture entry covers it.
        assert_eq!(layout_after(shape, LAYOUT_COMMON, entries, 3 + 4), Some(SHADER_RESOURCE));
        assert_eq!(layout_after(shape, LAYOUT_COMMON, entries, 12), None);
    }

    #[test]
    fn ranges_cover_planes_and_stop_at_their_end() {
        // 2 mips, 1 slice, 2 planes: index 2 and 3 are the second plane.
        let shape = [2, 1, 2];
        let second_plane = [0, 2, 0, 1, 1, 1];
        assert_eq!(covers(shape, second_plane, 0), Some(false));
        assert_eq!(covers(shape, second_plane, 2), Some(true));
        assert_eq!(covers(shape, second_plane, 3), Some(true));
        assert_eq!(covers(shape, second_plane, 4), None);
        // A range that reaches past the last mip does not wrap.
        assert_eq!(covers(shape, [1, u32::MAX, 0, 1, 0, 2], 1), Some(true));
        assert_eq!(covers(shape, [1, u32::MAX, 0, 1, 0, 2], 0), Some(false));
    }

    #[test]
    fn a_missing_subresource_records_nothing() {
        // 2 mips, 3 slices, 2 planes: 12 subresources.
        let shape = [2, 3, 2];
        let entries = [(WHOLE, LAYOUT_COPY_SOURCE)];
        let last = layout_after(shape, LAYOUT_COMMON, entries, 11);
        assert_eq!(copy_bracket(last), CopyBracket::Held);
        for subresource in [12, 13, u32::MAX] {
            let layout = layout_after(shape, LAYOUT_COMMON, entries, subresource);
            assert_eq!(layout, None);
            assert_eq!(copy_bracket(layout), CopyBracket::Invalid);
        }
    }

    #[test]
    fn layouts_that_do_not_hold_the_read_are_bracketed() {
        for layout in [LAYOUT_COPY_SOURCE, LAYOUT_COMMON] {
            assert_eq!(copy_bracket(Some(layout)), CopyBracket::Held);
        }
        for layout in [LAYOUT_COPY_DEST, LAYOUT_UNORDERED_ACCESS, RENDER_TARGET] {
            assert_eq!(copy_bracket(Some(layout)), CopyBracket::Around(layout));
        }
    }
}
