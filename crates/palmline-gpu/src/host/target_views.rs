//! Render target and depth views checked before the host makes them
//! ([`super::Host::rtv`], [`super::Host::dsv`]). The console takes any view
//! the title describes; the host's `CreateRenderTargetView` and
//! `CreateDepthStencilView` refuse a view its resource does not allow (no
//! `ALLOW_RENDER_TARGET` / `ALLOW_DEPTH_STENCIL`), one in a format the card
//! cannot render to or of another family than the resource's, one whose
//! dimension does not fit the resource (a 2D view of a multisampled or 3D
//! texture), or one of a mip or slice it does not have, and in the
//! minigames such a view removed the device on the spot (0x887A0007). A view
//! that passes is made as described (array sizes of "all", `u32::MAX`, made
//! the slices there are; `READ_ONLY_STENCIL` dropped from a depth format
//! without stencil); one that does not is a typed null render target view
//! (its slot kept, so the next targets stay where the pixel shader writes
//! them) or no depth view, each kind of refusal said once.
//!
//! Ported from Kestrel-Next (niansi12580) ef166ce, GPL-3.0-or-later
//! (`validate_live_rtv_desc`, `validate_live_dsv_desc`,
//! `sanitize_null_rtv_desc`); changed here: a view in a format its host
//! texture was made castable to (`crate::formatviews`) passes, the card's
//! format support is not asked under Wine (vkd3d-proton answers it from
//! Vulkan's features, which say less than it renders), and a planar
//! format's second plane is a plane it has.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Why a view was refused, for the one line each kind gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The resource was not made to be a target of this kind.
    NotAllowed = 0,
    /// The view's format: none to take, not one the card renders to, or of
    /// another family than the resource's (and not one it is castable to).
    Format = 1,
    /// The view's dimension does not fit the resource's (or its samples).
    Dimension = 2,
    /// A mip, slice or plane the resource does not have.
    Range = 3,
}

impl Refusal {
    fn words(self) -> &'static str {
        match self {
            Refusal::NotAllowed => "its texture was not made for it",
            Refusal::Format => "its format does not fit its texture or the card",
            Refusal::Dimension => "its dimension does not fit its texture",
            Refusal::Range => "a mip, slice or plane its texture does not have",
        }
    }
}

/// Whether the card renders to `format` (`D3D12_FORMAT_SUPPORT1_RENDER_TARGET`);
/// under Wine any format but none.
pub(super) fn renders(format: DXGI_FORMAT) -> bool {
    supports(format, D3D12_FORMAT_SUPPORT1_RENDER_TARGET)
}

/// Whether the card takes `format` for a depth view
/// (`D3D12_FORMAT_SUPPORT1_DEPTH_STENCIL`); under Wine any format but none.
pub(super) fn takes_depth(format: DXGI_FORMAT) -> bool {
    supports(format, D3D12_FORMAT_SUPPORT1_DEPTH_STENCIL)
}

fn supports(format: DXGI_FORMAT, what: D3D12_FORMAT_SUPPORT1) -> bool {
    format.0 != 0
        && (crate::host::on_wine() || crate::descriptor::host::format_support(format).0 & what.0 != 0)
}

/// Says the first refusal of each kind for render target (`depth` false) or
/// depth views.
pub(super) fn say(depth: bool, why: Refusal, res: &D3D12_RESOURCE_DESC, format: i32, dimension: i32) {
    static SAID: [[AtomicBool; 4]; 2] = [const { [const { AtomicBool::new(false) }; 4] }; 2];
    if SAID[usize::from(depth)][why as usize].swap(true, Ordering::Relaxed) {
        return;
    }
    tracing::warn!(
        why = why.words(),
        texture_format = res.Format.0,
        texture_flags = res.Flags.0,
        texture_dimension = res.Dimension.0,
        mips = res.MipLevels,
        slices = res.DepthOrArraySize,
        samples = res.SampleDesc.Count,
        view_format = format,
        view_dimension = dimension,
        "{} view: the host would refuse it, {} (said once for this kind)",
        if depth { "depth" } else { "render target" },
        if depth { "no depth view bound" } else { "a typed null view in its slot" },
    );
}

/// `count` slices from `first` of `limit`, `u32::MAX` all from `first`:
/// how many, if all are there and at least one.
fn slices_in(first: u32, count: u32, limit: u32) -> Option<u32> {
    let left = limit.checked_sub(first).filter(|&left| left > 0)?;
    let count = if count == u32::MAX { left } else { count };
    (count > 0 && count <= left).then_some(count)
}

/// Whether `format` has two planes (NV12, P010, P016, 420_OPAQUE, NV11,
/// P208, V208, V408): a 2D view of it may name plane 1.
fn planar(format: DXGI_FORMAT) -> bool {
    matches!(format.0, 103..=106 | 110 | 130..=132)
}

/// Whether the host takes a view in `view` of a texture in `own`: its family,
/// a format the texture was made castable to (`casts`, host formats), or a
/// pair of `crate::formatviews`.
fn castable(own: u32, view: u32, casts: &[u32]) -> bool {
    use crate::resource::family;
    family(view) == family(own) || casts.contains(&view) || crate::formatviews::pair(own, view)
}

/// The render target view the host is to make of a texture described by
/// `res` (the host copy's description) for the title's `desc`: `Ok(None)`,
/// the texture's own view (no description); `Ok(Some)`, `desc` as the host
/// takes it; or why it would refuse it. `casts`: the formats outside its
/// family the texture was made castable to.
pub(super) fn rtv_desc(
    res: &D3D12_RESOURCE_DESC,
    desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
    casts: &[u32],
    renders: impl Fn(DXGI_FORMAT) -> bool,
) -> Result<Option<D3D12_RENDER_TARGET_VIEW_DESC>, Refusal> {
    if res.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 == 0 {
        return Err(Refusal::NotAllowed);
    }
    let Some(d) = desc else {
        // The texture's own view: of a typed texture the card renders to.
        return if renders(res.Format) { Ok(None) } else { Err(Refusal::Format) };
    };
    let mut out = *d;
    let own = res.Format.0 as u32;
    if out.Format.0 == 0 {
        out.Format = res.Format;
    } else if out.Format != res.Format && crate::resource::target_format(out.Format.0 as u32) == own {
        // A target whose format the host refuses, in the title's format:
        // in the stand-in its host copy has.
        out.Format = res.Format;
    }
    if !castable(own, out.Format.0 as u32, casts) || !renders(out.Format) {
        return Err(Refusal::Format);
    }
    let mips = u32::from(res.MipLevels).max(1);
    let depth = u32::from(res.DepthOrArraySize).max(1);
    let samples = res.SampleDesc.Count > 1;
    let planes = if planar(res.Format) { 2 } else { 1 };
    // SAFETY (each union read below): the variant `ViewDimension` names.
    match (res.Dimension, samples, out.ViewDimension) {
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, false, D3D12_RTV_DIMENSION_TEXTURE1D) => {
            if unsafe { out.Anonymous.Texture1D }.MipSlice >= mips {
                return Err(Refusal::Range);
            }
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, false, D3D12_RTV_DIMENSION_TEXTURE1DARRAY) => {
            let mut t = unsafe { out.Anonymous.Texture1DArray };
            if t.MipSlice >= mips {
                return Err(Refusal::Range);
            }
            t.ArraySize = slices_in(t.FirstArraySlice, t.ArraySize, depth).ok_or(Refusal::Range)?;
            out.Anonymous.Texture1DArray = t;
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, false, D3D12_RTV_DIMENSION_TEXTURE2D) => {
            let t = unsafe { out.Anonymous.Texture2D };
            if t.MipSlice >= mips || t.PlaneSlice >= planes {
                return Err(Refusal::Range);
            }
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, false, D3D12_RTV_DIMENSION_TEXTURE2DARRAY) => {
            let mut t = unsafe { out.Anonymous.Texture2DArray };
            if t.MipSlice >= mips || t.PlaneSlice >= planes {
                return Err(Refusal::Range);
            }
            t.ArraySize = slices_in(t.FirstArraySlice, t.ArraySize, depth).ok_or(Refusal::Range)?;
            out.Anonymous.Texture2DArray = t;
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, true, D3D12_RTV_DIMENSION_TEXTURE2DMS) => {}
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, true, D3D12_RTV_DIMENSION_TEXTURE2DMSARRAY) => {
            let mut t = unsafe { out.Anonymous.Texture2DMSArray };
            t.ArraySize = slices_in(t.FirstArraySlice, t.ArraySize, depth).ok_or(Refusal::Range)?;
            out.Anonymous.Texture2DMSArray = t;
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, false, D3D12_RTV_DIMENSION_TEXTURE3D) => {
            let mut t = unsafe { out.Anonymous.Texture3D };
            if t.MipSlice >= mips {
                return Err(Refusal::Range);
            }
            // The mip's depth slices.
            let deep = (depth >> t.MipSlice.min(31)).max(1);
            t.WSize = slices_in(t.FirstWSlice, t.WSize, deep).ok_or(Refusal::Range)?;
            out.Anonymous.Texture3D = t;
        }
        _ => return Err(Refusal::Dimension),
    }
    Ok(Some(out))
}

/// The typed null render target view that stands in a slot for a view the
/// host would refuse or a target without a host copy: in the view's format
/// if the card renders to it, else the texture's (`own`), else 8-bit RGBA;
/// of the view's dimension (2D without one), its first mip and slice.
pub(super) fn null_rtv_desc(
    own: Option<DXGI_FORMAT>,
    desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
    renders: impl Fn(DXGI_FORMAT) -> bool,
) -> D3D12_RENDER_TARGET_VIEW_DESC {
    let format = desc
        .map(|d| d.Format)
        .filter(|&f| renders(f))
        .or_else(|| own.filter(|&f| renders(f)))
        .unwrap_or(DXGI_FORMAT_R8G8B8A8_UNORM);
    let dimension = desc
        .map(|d| d.ViewDimension)
        .filter(|v| (1..=8).contains(&v.0))
        .unwrap_or(D3D12_RTV_DIMENSION_TEXTURE2D);
    let mut out = D3D12_RENDER_TARGET_VIEW_DESC { Format: format, ViewDimension: dimension, Anonymous: Default::default() };
    match dimension {
        D3D12_RTV_DIMENSION_BUFFER => out.Anonymous.Buffer = D3D12_BUFFER_RTV { FirstElement: 0, NumElements: 1 },
        D3D12_RTV_DIMENSION_TEXTURE1DARRAY => {
            out.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_RTV { MipSlice: 0, FirstArraySlice: 0, ArraySize: 1 }
        }
        D3D12_RTV_DIMENSION_TEXTURE2DARRAY => {
            out.Anonymous.Texture2DArray =
                D3D12_TEX2D_ARRAY_RTV { MipSlice: 0, FirstArraySlice: 0, ArraySize: 1, PlaneSlice: 0 }
        }
        D3D12_RTV_DIMENSION_TEXTURE2DMSARRAY => {
            out.Anonymous.Texture2DMSArray = D3D12_TEX2DMS_ARRAY_RTV { FirstArraySlice: 0, ArraySize: 1 }
        }
        D3D12_RTV_DIMENSION_TEXTURE3D => {
            out.Anonymous.Texture3D = D3D12_TEX3D_RTV { MipSlice: 0, FirstWSlice: 0, WSize: 1 }
        }
        // 1D, 2D (mip and plane 0, the zeroed union) and 2D multisampled.
        _ => {}
    }
    out
}

/// The depth view the host is to make of a texture described by `res` for
/// the title's `desc`, as [`rtv_desc`]: a typeless texture without a
/// description gets one in its family's depth format, of all its slices; a
/// view's format 0, or a typeless one, is that format; a typed depth
/// texture's view takes its format; `READ_ONLY_STENCIL` is dropped where the
/// format has no stencil.
pub(super) fn dsv_desc(
    res: &D3D12_RESOURCE_DESC,
    desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>,
    casts: &[u32],
    takes_depth: impl Fn(DXGI_FORMAT) -> bool,
) -> Result<Option<D3D12_DEPTH_STENCIL_VIEW_DESC>, Refusal> {
    if res.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 == 0 {
        return Err(Refusal::NotAllowed);
    }
    let one_d = match res.Dimension {
        D3D12_RESOURCE_DIMENSION_TEXTURE1D => true,
        D3D12_RESOURCE_DIMENSION_TEXTURE2D => false,
        _ => return Err(Refusal::Dimension),
    };
    let mips = u32::from(res.MipLevels).max(1);
    let slices = u32::from(res.DepthOrArraySize).max(1);
    let samples = res.SampleDesc.Count > 1;
    let own = res.Format.0 as u32;
    let typed = takes_depth(res.Format);
    // The depth format of the texture's family.
    let depth_format = if typed {
        Some(res.Format)
    } else {
        crate::resource::DEPTH_FORMATS
            .iter()
            .find(|&&(_, typeless)| typeless == own)
            .map(|&(typed, _)| DXGI_FORMAT(typed as i32))
            .filter(|&f| takes_depth(f))
    };
    let Some(d) = desc else {
        if typed {
            return Ok(None);
        }
        let format = depth_format.ok_or(Refusal::Format)?;
        let mut out = D3D12_DEPTH_STENCIL_VIEW_DESC { Format: format, ..Default::default() };
        match (one_d, samples, slices > 1) {
            (true, false, false) => out.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE1D,
            (true, false, true) => {
                out.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE1DARRAY;
                out.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_DSV { MipSlice: 0, FirstArraySlice: 0, ArraySize: slices };
            }
            (false, false, false) => out.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2D,
            (false, false, true) => {
                out.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DARRAY;
                out.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_DSV { MipSlice: 0, FirstArraySlice: 0, ArraySize: slices };
            }
            (false, true, false) => out.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DMS,
            (false, true, true) => {
                out.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DMSARRAY;
                out.Anonymous.Texture2DMSArray = D3D12_TEX2DMS_ARRAY_DSV { FirstArraySlice: 0, ArraySize: slices };
            }
            // A multisampled 1D texture is no texture.
            (true, true, _) => return Err(Refusal::Dimension),
        }
        return Ok(Some(out));
    };
    let mut out = *d;
    if out.Format.0 == 0 {
        out.Format = depth_format.ok_or(Refusal::Format)?;
    } else if typed && out.Format != res.Format {
        out.Format = res.Format;
    } else if let Some(&(depth, _)) =
        crate::resource::DEPTH_FORMATS.iter().find(|&&(_, typeless)| typeless == out.Format.0 as u32)
    {
        // A depth view in a typeless format: its family's depth format.
        out.Format = DXGI_FORMAT(depth as i32);
    }
    if !castable(own, out.Format.0 as u32, casts) || !takes_depth(out.Format) {
        return Err(Refusal::Format);
    }
    let mut kept = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if matches!(out.Format, DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_D32_FLOAT_S8X24_UINT) {
        kept |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    out.Flags = D3D12_DSV_FLAGS(out.Flags.0 & kept);
    // SAFETY (each union read below): the variant `ViewDimension` names.
    match (one_d, samples, out.ViewDimension) {
        (true, false, D3D12_DSV_DIMENSION_TEXTURE1D) => {
            if unsafe { out.Anonymous.Texture1D }.MipSlice >= mips {
                return Err(Refusal::Range);
            }
        }
        (true, false, D3D12_DSV_DIMENSION_TEXTURE1DARRAY) => {
            let mut t = unsafe { out.Anonymous.Texture1DArray };
            if t.MipSlice >= mips {
                return Err(Refusal::Range);
            }
            t.ArraySize = slices_in(t.FirstArraySlice, t.ArraySize, slices).ok_or(Refusal::Range)?;
            out.Anonymous.Texture1DArray = t;
        }
        (false, false, D3D12_DSV_DIMENSION_TEXTURE2D) => {
            if unsafe { out.Anonymous.Texture2D }.MipSlice >= mips {
                return Err(Refusal::Range);
            }
        }
        (false, false, D3D12_DSV_DIMENSION_TEXTURE2DARRAY) => {
            let mut t = unsafe { out.Anonymous.Texture2DArray };
            if t.MipSlice >= mips {
                return Err(Refusal::Range);
            }
            t.ArraySize = slices_in(t.FirstArraySlice, t.ArraySize, slices).ok_or(Refusal::Range)?;
            out.Anonymous.Texture2DArray = t;
        }
        (false, true, D3D12_DSV_DIMENSION_TEXTURE2DMS) => {}
        (false, true, D3D12_DSV_DIMENSION_TEXTURE2DMSARRAY) => {
            let mut t = unsafe { out.Anonymous.Texture2DMSArray };
            t.ArraySize = slices_in(t.FirstArraySlice, t.ArraySize, slices).ok_or(Refusal::Range)?;
            out.Anonymous.Texture2DMSArray = t;
        }
        _ => return Err(Refusal::Dimension),
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS, slices: u16, mips: u16, samples: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: slices,
            MipLevels: mips,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
            Flags: flags,
            ..Default::default()
        }
    }

    /// What a card renders to and takes depth in, for the tests: typed
    /// colour and depth formats, not typeless ones.
    fn renders(f: DXGI_FORMAT) -> bool {
        matches!(f, DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB | DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R32_FLOAT)
    }
    fn takes_depth(f: DXGI_FORMAT) -> bool {
        matches!(f, DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_D16_UNORM)
    }

    fn rtv_2d(format: DXGI_FORMAT, mip: u32) -> D3D12_RENDER_TARGET_VIEW_DESC {
        D3D12_RENDER_TARGET_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_RTV { MipSlice: mip, PlaneSlice: 0 } },
        }
    }

    fn rtv_2d_array(format: DXGI_FORMAT, first: u32, size: u32) -> D3D12_RENDER_TARGET_VIEW_DESC {
        D3D12_RENDER_TARGET_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2DARRAY,
            Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_RTV { MipSlice: 0, FirstArraySlice: first, ArraySize: size, PlaneSlice: 0 },
            },
        }
    }

    /// A sound view passes unchanged; one with format 0 takes the texture's.
    #[test]
    fn sound_render_target_views_pass() {
        let res = texture(DXGI_FORMAT_R8G8B8A8_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 4, 1);
        let view = rtv_2d(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, 3);
        let out = rtv_desc(&res, Some(&view), &[], renders).unwrap().unwrap();
        assert_eq!(out.Format, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB);
        let typed = texture(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 1, 1);
        let out = rtv_desc(&typed, Some(&rtv_2d(DXGI_FORMAT_UNKNOWN, 0)), &[], renders).unwrap().unwrap();
        assert_eq!(out.Format, DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert!(matches!(rtv_desc(&typed, None, &[], renders), Ok(None)));
    }

    /// What the host would refuse: no target flag, a typeless format, another
    /// family, a mip it lacks, a 2D view of a multisampled texture.
    #[test]
    fn views_the_host_refuses_are_refused() {
        let flag = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        let res = texture(DXGI_FORMAT_R8G8B8A8_TYPELESS, flag, 1, 4, 1);
        let view = rtv_2d(DXGI_FORMAT_R8G8B8A8_UNORM, 0);
        let plain = texture(DXGI_FORMAT_R8G8B8A8_TYPELESS, D3D12_RESOURCE_FLAG_NONE, 1, 4, 1);
        assert_eq!(rtv_desc(&plain, Some(&view), &[], renders).err(), Some(Refusal::NotAllowed));
        assert_eq!(rtv_desc(&res, None, &[], renders).err(), Some(Refusal::Format));
        assert_eq!(rtv_desc(&res, Some(&rtv_2d(DXGI_FORMAT_UNKNOWN, 0)), &[], renders).err(), Some(Refusal::Format));
        assert_eq!(rtv_desc(&res, Some(&rtv_2d(DXGI_FORMAT_R32_FLOAT, 0)), &[], renders).err(), Some(Refusal::Format));
        assert_eq!(rtv_desc(&res, Some(&rtv_2d(DXGI_FORMAT_R8G8B8A8_UNORM, 4)), &[], renders).err(), Some(Refusal::Range));
        let ms = texture(DXGI_FORMAT_R8G8B8A8_TYPELESS, flag, 1, 1, 4);
        assert_eq!(rtv_desc(&ms, Some(&view), &[], renders).err(), Some(Refusal::Dimension));
    }

    /// A format the texture was made castable to passes.
    #[test]
    fn castable_formats_pass() {
        let res = texture(DXGI_FORMAT_R8G8B8A8_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 1, 1);
        let view = rtv_2d(DXGI_FORMAT_R32_FLOAT, 0);
        assert!(rtv_desc(&res, Some(&view), &[DXGI_FORMAT_R32_FLOAT.0 as u32], renders).is_ok());
    }

    /// Slices: "all" becomes those there are from the first; past the end or
    /// none is refused.
    #[test]
    fn array_slices_are_bounded() {
        let res = texture(DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 6, 1, 1);
        let out = rtv_desc(&res, Some(&rtv_2d_array(DXGI_FORMAT_R8G8B8A8_UNORM, 2, u32::MAX)), &[], renders);
        assert_eq!(unsafe { out.unwrap().unwrap().Anonymous.Texture2DArray }.ArraySize, 4);
        for (first, size) in [(6, 1), (2, 5), (0, 0)] {
            let view = rtv_2d_array(DXGI_FORMAT_R8G8B8A8_UNORM, first, size);
            assert_eq!(rtv_desc(&res, Some(&view), &[], renders).err(), Some(Refusal::Range), "{first} {size}");
        }
        assert_eq!(slices_in(0, 6, 6), Some(6));
        assert_eq!(slices_in(5, u32::MAX, 6), Some(1));
    }

    /// The null view keeps a format the card renders to and a sound shape.
    #[test]
    fn null_views_are_typed() {
        let typeless = rtv_2d_array(DXGI_FORMAT_R8G8B8A8_TYPELESS, 7, 9);
        let out = null_rtv_desc(Some(DXGI_FORMAT_R16G16B16A16_FLOAT), Some(&typeless), renders);
        assert_eq!(out.Format, DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(out.ViewDimension, D3D12_RTV_DIMENSION_TEXTURE2DARRAY);
        let t = unsafe { out.Anonymous.Texture2DArray };
        assert_eq!((t.FirstArraySlice, t.ArraySize), (0, 1));
        let out = null_rtv_desc(None, None, renders);
        assert_eq!((out.Format, out.ViewDimension), (DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RTV_DIMENSION_TEXTURE2D));
        let srgb = rtv_2d(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, 3);
        assert_eq!(null_rtv_desc(None, Some(&srgb), renders).Format, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB);
    }

    fn dsv_2d(format: DXGI_FORMAT, flags: D3D12_DSV_FLAGS) -> D3D12_DEPTH_STENCIL_VIEW_DESC {
        D3D12_DEPTH_STENCIL_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
            Flags: flags,
            Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_DSV { MipSlice: 0 } },
        }
    }

    /// Depth views: a typeless texture without a description gets its
    /// family's depth format over all slices; format 0 takes it too; read-only
    /// stencil is dropped without stencil; no depth flag or a 3D texture is
    /// refused.
    #[test]
    fn depth_views() {
        let flag = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        let res = texture(DXGI_FORMAT_R32_TYPELESS, flag, 4, 1, 1);
        let out = dsv_desc(&res, None, &[], takes_depth).unwrap().unwrap();
        assert_eq!((out.Format, out.ViewDimension), (DXGI_FORMAT_D32_FLOAT, D3D12_DSV_DIMENSION_TEXTURE2DARRAY));
        assert_eq!(unsafe { out.Anonymous.Texture2DArray }.ArraySize, 4);
        let one = texture(DXGI_FORMAT_R32_TYPELESS, flag, 1, 1, 1);
        let both = D3D12_DSV_FLAGS(D3D12_DSV_FLAG_READ_ONLY_DEPTH.0 | D3D12_DSV_FLAG_READ_ONLY_STENCIL.0);
        let out = dsv_desc(&one, Some(&dsv_2d(DXGI_FORMAT_UNKNOWN, both)), &[], takes_depth).unwrap().unwrap();
        assert_eq!((out.Format, out.Flags), (DXGI_FORMAT_D32_FLOAT, D3D12_DSV_FLAG_READ_ONLY_DEPTH));
        let stencil = texture(DXGI_FORMAT_R24G8_TYPELESS, flag, 1, 1, 1);
        let out = dsv_desc(&stencil, Some(&dsv_2d(DXGI_FORMAT_D24_UNORM_S8_UINT, both)), &[], takes_depth);
        assert_eq!(out.unwrap().unwrap().Flags, both);
        let typed = texture(DXGI_FORMAT_D32_FLOAT, flag, 1, 1, 1);
        assert!(matches!(dsv_desc(&typed, None, &[], takes_depth), Ok(None)));
        let plain = texture(DXGI_FORMAT_R32_TYPELESS, D3D12_RESOURCE_FLAG_NONE, 1, 1, 1);
        assert_eq!(dsv_desc(&plain, None, &[], takes_depth).err(), Some(Refusal::NotAllowed));
        let deep = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..one };
        assert_eq!(dsv_desc(&deep, None, &[], takes_depth).err(), Some(Refusal::Dimension));
        let typeless = dsv_2d(DXGI_FORMAT_R32_TYPELESS, D3D12_DSV_FLAG_NONE);
        let out = dsv_desc(&one, Some(&typeless), &[], takes_depth).unwrap().unwrap();
        assert_eq!(out.Format, DXGI_FORMAT_D32_FLOAT);
        let other = dsv_2d(DXGI_FORMAT_D24_UNORM_S8_UINT, D3D12_DSV_FLAG_NONE);
        assert_eq!(dsv_desc(&one, Some(&other), &[], takes_depth).err(), Some(Refusal::Format));
    }
}
