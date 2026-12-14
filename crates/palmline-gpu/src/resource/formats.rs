//! Elements, console layouts and footprints of textures, and the formats
//! the host has them in (stand-ins, families, views of typeless copies).

use palmline_formats::texture;

use crate::object::This;

use super::{AllocationInfo, BUFFER, KIB_64, MIB_4, ResourceDesc, TEXTURE_3D, resource};
use super::hosted::host_resource;

/// Bytes per element and the element's width in texels (4 for block
/// compression), by DXGI format number. `None` for 1-bit and video
/// formats. The console adds 116/117 (10-bit float color), 118-120 (16-bit
/// depth with 8-bit stencil, two planes: 3 bytes per texel), 189 (signed
/// 10-bit color), 190 (two 4-bit channels) and 191 (24/8 color).
pub(crate) fn element(format: u32) -> Option<(u64, u64)> {
    Some(match format {
        1..=4 => (16, 1),
        5..=8 => (12, 1),
        9..=22 => (8, 1),
        23..=47 | 67 | 87..=93 | 116 | 117 | 189 | 191 => (4, 1),
        118..=120 => (3, 1),
        48..=59 | 68 | 69 | 85 | 86 | 115 => (2, 1),
        60..=65 | 190 => (1, 1),
        70..=72 | 79..=81 => (8, 4),
        73..=78 | 82..=84 | 94..=99 => (16, 4),
        _ => return None,
    })
}

/// A texture's layout in console memory, as the console's layout library
/// gives it (`palmline-hle`'s `xg` serves the same): the description's
/// layout field is `0x100 | swizzle mode`, 1 linear, 0 the library's pick.
pub(crate) fn texture_layout(desc: &ResourceDesc) -> Option<texture::Texture> {
    use texture::{Dimension, Swizzle, TextureDesc};
    const TEXTURE_1D: u32 = 2;
    const TEXTURE_2D: u32 = 3;
    const RENDER_TARGET: u32 = 1;
    const DEPTH: u32 = 2;
    let dimension = match desc.dimension {
        TEXTURE_1D => Dimension::Tex1d,
        TEXTURE_2D => Dimension::Tex2d,
        TEXTURE_3D => Dimension::Tex3d,
        _ => return None,
    };
    let swizzle = match desc.layout {
        0 if dimension == Dimension::Tex1d => Swizzle::LINEAR,
        0 if desc.flags & DEPTH != 0 => Swizzle::SW_64KB_Z_X,
        0 if desc.flags & RENDER_TARGET != 0 => Swizzle::SW_64KB_R_X,
        0 => Swizzle::SW_4KB_S,
        1 => Swizzle::LINEAR,
        l if l & !0xff == 0x100 => Swizzle(l & 0xff),
        _ => return None,
    };
    texture::Texture::new(&TextureDesc {
        dimension,
        width: u32::try_from(desc.width).ok()?,
        height: desc.height,
        depth_or_array: u32::from(desc.depth_or_array_size),
        mips: u32::from(desc.mip_levels),
        format: desc.format,
        samples: desc.sample_count.max(1),
        swizzle,
    })
    .ok()
}

/// Bytes and alignment a resource takes: buffers their width (64 KiB
/// aligned), textures their console layout (formats it does not know:
/// every mip of every array slice and sample, packed, 64 KiB aligned),
/// rounded up to the alignment.
pub(super) fn footprint(desc: &ResourceDesc) -> Option<AllocationInfo> {
    if desc.dimension != BUFFER
        && let Some(t) = texture_layout(desc)
    {
        // As the console: the layout's own alignment unless more is asked
        // (4 KiB for 4 KiB modes, where PC says 64 KiB).
        // The title keeps these sizes in its texture tables, and its streaming
        // asserts when they disagree with the streamed layout.
        let alignment = desc.alignment.max(t.alignment);
        if !alignment.is_power_of_two() {
            return None;
        }
        return Some(AllocationInfo {
            size: t.size.checked_next_multiple_of(alignment)?,
            alignment,
        });
    }
    let bytes = if desc.dimension == BUFFER {
        desc.width
    } else {
        let (element, block) = element(desc.format)?;
        let (depth, slices) = if desc.dimension == TEXTURE_3D {
            (u64::from(desc.depth_or_array_size), 1)
        } else {
            (1, u64::from(desc.depth_or_array_size))
        };
        let height = u64::from(desc.height);
        let mips = mip_count(desc);
        let mut chain = 0u64;
        for mip in 0..mips.min(64) {
            let w = (desc.width >> mip).max(1).div_ceil(block);
            let h = (height >> mip).max(1).div_ceil(block);
            let d = (depth >> mip).max(1);
            chain = chain.checked_add(w.checked_mul(h)?.checked_mul(d)?.checked_mul(element)?)?;
        }
        chain
            .checked_mul(slices)?
            .checked_mul(u64::from(desc.sample_count.max(1)))?
    };
    if bytes == 0 {
        return None;
    }
    let minimum = if desc.sample_count > 1 { MIB_4 } else { KIB_64 };
    let alignment = desc.alignment.max(minimum);
    if !alignment.is_power_of_two() {
        return None;
    }
    Some(AllocationInfo {
        size: bytes.checked_next_multiple_of(KIB_64)?,
        alignment,
    })
}

/// A format as the host has it. The console's 16-bit depth with stencil
/// (and its typeless views) has no PC format: the 24-bit ones stand in.
pub(crate) fn pc_format(format: u32) -> u32 {
    match format {
        118 => 45,
        119 => 46,
        120 => 47,
        other => other,
    }
}

/// The format of a texture the host GPU renders to or writes as unordered
/// access, for the title's `format`. The console's GPU does both with the
/// 16-bit colour formats B5G5R5A1 (86) and B4G4R4A4 (115), and
/// the title has full-screen targets in both; a host that refuses either use
/// (NVIDIA) refused the whole texture, so every pass that wrote it drew
/// nothing. There 8-bit RGBA stands in: the same channels in the same
/// order, every 4-bit level exact and every 5-bit level within 1/510.
/// The console also renders to and writes R9G9B9E5 (67): the output of
/// the title's FidelityFX path is such a texture, and no pass of its
/// other path made one (one run: the host refused the texture, so the
/// upscaler had nothing to write). There 16-bit float RGBA stands in:
/// every value of the format is a 16-bit float exactly (nine bits of
/// mantissa, from 2^-24 to 65408).
/// The title's pipelines and views of such targets name the stand-in too
/// ([`view_format`], the host view checks).
/// shortcut: copies between such a target and a texture the title fills
/// itself in the 16-bit format are skipped ([`stands_in`]); convert them
/// if a pass turns out to need one.
/// Whether 16-bit depth textures (`D16_UNORM` / `R16_TYPELESS` with depth flag)
/// are promoted to 32-bit float (`D32_FLOAT` / `R32_TYPELESS`) on the host.
/// On by default on an Intel Battlemage card under Windows (B580: D16 shadow-map array page
/// faults, #3990); `PALMLINE_INTEL_DEPTH16_AS_32` `0`/`off` or `1`/`on` wins ([`depth16_as_32_for`]).
pub(crate) fn depth16_as_32() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = depth16_as_32_for(
            std::env::var("PALMLINE_INTEL_DEPTH16_AS_32").ok().as_deref(),
            crate::host::is_intel_battlemage(),
        );
        if on {
            tracing::info!("depth: promoting D16_UNORM depth resources to D32_FLOAT on Intel Arc (PALMLINE_INTEL_DEPTH16_AS_32)");
        }
        on
    })
}

/// [`depth16_as_32`] from `PALMLINE_INTEL_DEPTH16_AS_32` (spaces and case ignored) and whether
/// the card is Battlemage.
pub(crate) fn depth16_as_32_for(env: Option<&str>, battlemage: bool) -> bool {
    match env.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => battlemage,
    }
}

/// Pure helper for [`depth_format`]: promotes `D16_UNORM` (55) to `D32_FLOAT`
/// (40) when `promote_d16` is true.
pub(crate) fn depth_format_for(format: u32, promote_d16: bool) -> u32 {
    if format == 55 && promote_d16 { 40 } else { format }
}

/// Depth format for host DSVs, PSOs, and clear values: promotes `D16_UNORM` (55)
/// to `D32_FLOAT` (40) when [`depth16_as_32`] is active.
pub(crate) fn depth_format(format: u32) -> u32 {
    depth_format_for(format, depth16_as_32())
}

/// Pure helper for depth clear-value format promotion: promotes `D16_UNORM` (55)
/// to `D32_FLOAT` (40) only on depth-stencil resources when `promote_d16` is true.
pub(crate) fn depth_clear_format_for(format: u32, flags: u32, promote_d16: bool) -> u32 {
    const DEPTH: u32 = 2;
    if flags & DEPTH != 0 {
        depth_format_for(format, promote_d16)
    } else {
        format
    }
}

/// Pure helper for depth resource format promotion: promotes `R16_TYPELESS` (53)
/// to `R32_TYPELESS` (39) and `D16_UNORM` (55) to `D32_FLOAT` (40) only on
/// depth-stencil resources (`flags & DEPTH != 0`) when `promote_d16` is true.
pub(crate) fn depth_resource_format_for(format: u32, flags: u32, promote_d16: bool) -> u32 {
    const DEPTH: u32 = 2;
    if flags & DEPTH != 0 && promote_d16 {
        match format {
            53 => 39,
            55 => 40,
            other => other,
        }
    } else {
        format
    }
}

/// Pure helper for SRV/UAV/DSV cast formats on a promoted 16-bit depth resource:
/// maps `R16_FLOAT`/`R16_UNORM` (54/56) -> `R32_FLOAT` (41), `D16_UNORM` (55) ->
/// `D32_FLOAT` (40), and `R16_UINT` (57) -> `R32_UINT` (42) when `promote_d16`
/// is true.
pub(crate) fn depth_view_cast_for(format: u32, promote_d16: bool) -> u32 {
    if promote_d16 {
        match format {
            54 | 56 => 41,
            55 => 40,
            57 => 42,
            other => other,
        }
    } else {
        format
    }
}

/// Pure helper for [`view_format`]'s depth-resource own-format lookup: promotes
/// `R16_TYPELESS` (53) and `D16_UNORM` (55) to `D32_FLOAT` (40) on depth-stencil
/// resources when `promote_d16` is true.
pub(crate) fn view_own_depth_format_for(own: u32, flags: u32, promote_d16: bool) -> u32 {
    const DEPTH: u32 = 2;
    if promote_d16 && flags & DEPTH != 0 {
        match own {
            53 | 55 => 40,
            _ => own,
        }
    } else {
        own
    }
}

pub(crate) fn target_format(format: u32) -> u32 {
    const STAND_INS: [(u32, u32); 3] = [(86, 28), (115, 28), (67, 10)];
    let Some(i) = STAND_INS.iter().position(|&(f, _)| f == format) else {
        return format;
    };
    use windows::Win32::Graphics::Direct3D12::*;
    static REFUSED: std::sync::OnceLock<[bool; 3]> = std::sync::OnceLock::new();
    let refused = REFUSED.get_or_init(|| {
        STAND_INS.map(|(f, stand_in)| {
            let Some(host) = crate::host::host() else {
                return false;
            };
            let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(f as i32),
                ..Default::default()
            };
            // SAFETY: a plain query into our own structure.
            let asked = unsafe {
                host.device.CheckFeatureSupport(
                    D3D12_FEATURE_FORMAT_SUPPORT,
                    (&raw mut support).cast(),
                    size_of_val(&support) as u32,
                )
            };
            let both = D3D12_FORMAT_SUPPORT1_RENDER_TARGET.0
                | D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0;
            let refused = asked.is_err() || support.Support1.0 & both != both;
            if refused {
                tracing::debug!(
                    format = f,
                    stand_in,
                    "formats: the host does not render to this one: another stands in (28: 8-bit RGBA, 10: 16-bit float RGBA)"
                );
            }
            refused
        })
    });
    if refused[i] {
        return STAND_INS[i].1;
    }
    format
}

/// Whether the host copy of the title texture `this` is in a stand-in
/// format ([`target_format`]): its texels are not laid out as the title's.
pub(crate) fn stands_in(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    let own = pc_format(resource(this).desc.format);
    target_format(own) != own
        && host_resource(this)
            // SAFETY: a live resource.
            .is_some_and(|host| unsafe { host.GetDesc() }.Format.0 as u32 == target_format(own))
}

/// The typeless format of a format's family (itself if it has none).
pub(crate) fn family(format: u32) -> u32 {
    const FAMILIES: [(u32, u32); 22] = [
        (1, 4),
        (5, 8),
        (9, 14),
        (15, 18),
        (19, 22),
        (23, 25),
        (27, 32),
        (33, 38),
        (39, 43),
        (44, 47),
        (48, 52),
        (53, 59),
        (60, 65),
        (70, 72),
        (73, 75),
        (76, 78),
        (79, 81),
        (82, 84),
        (90, 91),
        (92, 93),
        (94, 96),
        (97, 99),
    ];
    match format {
        87 => 90,
        88 => 92,
        f => FAMILIES
            .iter()
            .find(|&&(first, last)| (first..=last).contains(&f))
            .map_or(f, |&(first, _)| first),
    }
}

/// sRGB formats and their linear twins.
pub(crate) const SRGB: [(u32, u32); 3] = [(29, 28), (91, 87), (93, 88)];

/// The format a view of a title texture must name when its host copy is
/// typeless (see [`DEPTH_FORMATS`], [`SRGB`]): the title's own; `None` if
/// the host copy is typed.
pub(crate) fn view_format(this: This) -> Option<u32> {
    // First: a view of no resource (a typed null view) has none.
    let host = host_resource(this)?;
    let desc = resource(this).desc;
    let own = view_own_depth_format_for(pc_format(desc.format), desc.flags, depth16_as_32());
    // SAFETY: a live resource.
    let format = unsafe { host.GetDesc() }.Format.0 as u32;
    // A stand-in target is typed.
    (format != own && format != target_format(own)).then_some(own)
}

/// The description words (format, dimension, then the union) of the view a
/// title texture's render target (`depth` false) or depth view without a
/// description stands for, where its host copy is typeless and the host
/// needs one spelled out ([`view_format`]): the texture's own format, its
/// dimension and samples, mip 0 and all its slices (a view's default, as
/// the console has it). `None` with a typed host copy, or for a texture
/// no such view can be of (a 3D or buffer depth view). From Kestrel-Next
/// (niansi12580) ef166ce, GPL-3.0-or-later: a 2D view of a multisampled,
/// array or 3D texture made the host remove the device.
pub(crate) fn default_target_view_words(this: This, depth: bool) -> Option<[u32; 6]> {
    let own = view_format(this)?;
    let d = &resource(this).desc;
    default_view_words(own, d.dimension, u32::from(d.depth_or_array_size), d.sample_count, depth)
}

/// [`default_target_view_words`] of a texture in `own` of title dimension
/// `dimension` (2: 1D, 3: 2D, [`TEXTURE_3D`]), `slices` slices (a 3D
/// texture's depth) and `samples` samples.
fn default_view_words(own: u32, dimension: u32, slices: u32, samples: u32, depth: bool) -> Option<[u32; 6]> {
    let slices = slices.max(1);
    let (array, multi) = (slices > 1, samples > 1);
    // Depth views: [format, dimension, flags, union]; render target views:
    // [format, dimension, union]. Dimensions as the host numbers them.
    if depth {
        match (dimension, multi, array) {
            (2, false, false) => Some([own, 1, 0, 0, 0, 0]),
            (2, false, true) => Some([own, 2, 0, 0, 0, slices]),
            (3, false, false) => Some([own, 3, 0, 0, 0, 0]),
            (3, false, true) => Some([own, 4, 0, 0, 0, slices]),
            (3, true, false) => Some([own, 5, 0, 0, 0, 0]),
            (3, true, true) => Some([own, 6, 0, 0, slices, 0]),
            _ => None,
        }
    } else {
        match (dimension, multi, array) {
            (2, false, false) => Some([own, 2, 0, 0, 0, 0]),
            (2, false, true) => Some([own, 3, 0, 0, slices, 0]),
            (3, false, false) => Some([own, 4, 0, 0, 0, 0]),
            (3, false, true) => Some([own, 5, 0, 0, slices, 0]),
            (3, true, false) => Some([own, 6, 0, 0, 0, 0]),
            (3, true, true) => Some([own, 7, 0, slices, 0, 0]),
            (TEXTURE_3D, false, _) => Some([own, 8, 0, 0, slices, 0]),
            _ => None,
        }
    }
}

/// Depth formats with their typeless family: depth textures that shaders
/// read are made typeless on the host, which only allows views of
/// typeless depth resources.
pub(crate) const DEPTH_FORMATS: [(u32, u32); 4] = [(20, 19), (40, 39), (45, 44), (55, 53)];

/// Mip levels, the full chain for 0.
pub(super) fn mip_count(desc: &ResourceDesc) -> u32 {
    let depth = if desc.dimension == TEXTURE_3D {
        u64::from(desc.depth_or_array_size)
    } else {
        1
    };
    match desc.mip_levels {
        0 => {
            64 - desc
                .width
                .max(u64::from(desc.height))
                .max(depth)
                .max(1)
                .leading_zeros()
        }
        n => u32::from(n),
    }
}

#[cfg(test)]
mod default_view_tests {
    use super::{TEXTURE_3D, default_view_words};

    /// A plain 2D texture keeps the 2D view it had; multisampled, array and
    /// 3D textures get the view of their kind, over all their slices.
    #[test]
    fn default_views_fit_their_texture() {
        // Render target views.
        assert_eq!(default_view_words(28, 3, 1, 1, false), Some([28, 4, 0, 0, 0, 0]));
        assert_eq!(default_view_words(28, 3, 6, 1, false), Some([28, 5, 0, 0, 6, 0]));
        assert_eq!(default_view_words(28, 3, 1, 4, false), Some([28, 6, 0, 0, 0, 0]));
        assert_eq!(default_view_words(28, 3, 2, 4, false), Some([28, 7, 0, 2, 0, 0]));
        assert_eq!(default_view_words(28, 2, 1, 1, false), Some([28, 2, 0, 0, 0, 0]));
        assert_eq!(default_view_words(28, 2, 3, 1, false), Some([28, 3, 0, 0, 3, 0]));
        assert_eq!(default_view_words(28, TEXTURE_3D, 32, 1, false), Some([28, 8, 0, 0, 32, 0]));
        assert_eq!(default_view_words(28, 1, 1, 1, false), None);
        // Depth views.
        assert_eq!(default_view_words(40, 3, 1, 1, true), Some([40, 3, 0, 0, 0, 0]));
        assert_eq!(default_view_words(40, 3, 6, 1, true), Some([40, 4, 0, 0, 0, 6]));
        assert_eq!(default_view_words(40, 3, 1, 4, true), Some([40, 5, 0, 0, 0, 0]));
        assert_eq!(default_view_words(40, 3, 2, 4, true), Some([40, 6, 0, 0, 2, 0]));
        assert_eq!(default_view_words(40, 2, 3, 1, true), Some([40, 2, 0, 0, 0, 3]));
        assert_eq!(default_view_words(40, TEXTURE_3D, 4, 1, true), None);
        // No slices said is one.
        assert_eq!(default_view_words(40, 3, 0, 1, true), Some([40, 3, 0, 0, 0, 0]));
    }
}
