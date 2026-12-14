//! Clears of render targets and depth, and the driver hint.

use crate::object::This;

use super::host_list_work;
use super::barriers::uses;

#[repr(C)]
pub(crate) struct Rect {
    pub(super) left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

pub(super) extern "system" fn clear_rtv(
    this: This,
    handle: u64,
    color: *const [f32; 4],
    count: u32,
    rects: *const Rect,
) {
    let _zone = palmline_tracy::zone_fine!("list: clear");
    let (Some(list), Some(record)) = (host_list_work(this), crate::descriptor::rtv_record(handle))
    else {
        return;
    };
    let (Some(texture), Some(host)) = (
        crate::resource::host_resource(record.resource),
        crate::host::host(),
    ) else {
        return;
    };
    // SAFETY: the title passes four floats (null is tolerated).
    let Some(color) = (unsafe { color.as_ref() }) else {
        return;
    };
    let rects = (count > 0 && !rects.is_null()).then(|| {
        // SAFETY: the title passes `count` rectangles, laid out as the host's.
        unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
    });
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        format!(
            "clear colour of {:#x} {}x{} f{} to {color:?}, {count} rectangles",
            record.resource as usize, d.Width, d.Height, d.Format.0
        )
    });
    #[cfg(feature = "diagnostics")]
    crate::passrec::clear(list, record.resource as usize, || format!("colour to {color:?}, {count} rectangles"));
    const RENDER_TARGET: u32 = 0x4;
    let casts = crate::resource::host_copy(record.resource);
    let casts = casts.as_deref().map_or(&[][..], |copy| copy.casts());
    // A view the host would refuse clears nothing (`Host::target_view`).
    let (rtv, live) = host.target_view(0, Some(texture), record.desc().as_ref(), casts);
    if !live {
        return;
    }
    // SAFETY: an open list, a fresh view of a live texture.
    unsafe {
        uses(list, record.resource, RENDER_TARGET);
        list.list.ClearRenderTargetView(rtv, color, rects);
    }
}

/// Depth (1) and stencil (2) bits accepted by `ClearDepthStencilView`.
/// Zero means neither plane is cleared and the call is a D3D12-invalid no-op.
fn dsv_clear_flags(flags: u32) -> Option<i32> {
    let clear = (flags & 3) as i32;
    (clear != 0).then_some(clear)
}

/// `ClearDepthStencilView(handle, flags, depth, stencil, count, rects)`;
/// flags: 1 depth, 2 stencil.
pub(super) extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    let _zone = palmline_tracy::zone_fine!("list: clear");
    use windows::Win32::Graphics::Direct3D12::D3D12_CLEAR_FLAGS;
    let Some(clear_flags) = dsv_clear_flags(flags) else {
        return;
    };
    let (Some(list), Some(record)) = (host_list_work(this), crate::descriptor::dsv_record(handle))
    else {
        return;
    };
    crate::mesh_rest::leave(list);
    let (Some(texture), Some(host)) = (
        crate::resource::host_resource(record.resource),
        crate::host::host(),
    ) else {
        return;
    };
    let rects = (count > 0 && !rects.is_null()).then(|| {
        // SAFETY: the title passes `count` rectangles, laid out as the host's.
        unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
    });
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        format!(
            "clear depth of {:#x} {}x{} f{} flags {flags:#x} to {depth} stencil {stencil}, {count} rectangles",
            record.resource as usize, d.Width, d.Height, d.Format.0
        )
    });
    #[cfg(feature = "diagnostics")]
    crate::passrec::clear(list, record.resource as usize, || {
        format!("depth flags {flags:#x} to {depth} stencil {stencil}, {count} rectangles")
    });
    let casts = crate::resource::host_copy(record.resource);
    let casts = casts.as_deref().map_or(&[][..], |copy| copy.casts());
    // A depth view the host would refuse clears nothing (`Host::dsv`).
    let Some(dsv) = host.dsv(texture, record.depth_desc().as_ref(), casts) else {
        return;
    };
    const DEPTH_WRITE: u32 = 0x10;
    uses(list, record.resource, DEPTH_WRITE);
    if crate::resource::depth_and_unordered(record.resource) {
        crate::resource::DEPTH_UNORDERED[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    // SAFETY: an open list, a fresh view of a live texture.
    unsafe {
        list.list
            .ClearDepthStencilView(dsv, D3D12_CLEAR_FLAGS(clear_flags), depth, stencil, rects)
    };
}

/// `DriverHintX(feature, value)`: no hints for the host.
pub(super) extern "system" fn driver_hint(_: This, _feature: u64, _value: u64) -> u64 {
    0
}
