//! Immediate samplers: the console's four sampler words (the GPU's public
//! `SQ_IMG_SAMP_WORD0-3` layout) as a D3D12 static sampler.
//!
//! Word 0: address modes x, y, z (bits 0-8, 3 each), log2 of the maximum
//! anisotropy (9-11), comparison function (12-14), reduction (29-30: 0
//! filtering, 1 minimum, 2 maximum). Word 1: minimum and maximum LOD
//! (0-11, 12-23, unsigned 4.8). Word 2: LOD bias (0-13, signed 5.8),
//! secondary LOD bias (14-19, signed 1.4; the host takes their sum,
//! [`lod_bias`], the secondary one as [`second_lod_bias`] says),
//! magnification and minification filters (20-21, 22-23: point, linear,
//! anisotropic point, anisotropic linear), mip filter (26-27: none, point,
//! linear). Word 3: border colour (30-31: transparent black, opaque black,
//! opaque white, custom).
//!
//! Comparison is the sampling instruction's, not the sampler's: the console
//! encodes a comparison function in every sampler (D3D's default, less or
//! equal, when unused).

/// A static sampler in D3D12 terms; the integers are the `D3D12_FILTER`,
/// `D3D12_TEXTURE_ADDRESS_MODE`, `D3D12_COMPARISON_FUNC` and
/// `D3D12_STATIC_BORDER_COLOR` values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticSampler {
    pub filter: u32,
    /// U, V, W.
    pub address: [u32; 3],
    pub mip_lod_bias: f32,
    pub max_anisotropy: u32,
    pub comparison: u32,
    pub border: u32,
    pub min_lod: f32,
    pub max_lod: f32,
}

// The floats come from fixed-point fields: never NaN.
impl Eq for StaticSampler {}

/// D3D12's least mip LOD bias (`D3D12_MIP_LOD_BIAS_MIN`).
pub const MIP_LOD_BIAS_MIN: f32 = -16.0;
/// D3D12's greatest mip LOD bias (`D3D12_MIP_LOD_BIAS_MAX`).
pub const MIP_LOD_BIAS_MAX: f32 = 15.99;

/// The one host LOD bias for a console sampler's two: their sum, within
/// D3D12's range ([`MIP_LOD_BIAS_MIN`], [`MIP_LOD_BIAS_MAX`]). Both bias the
/// computed LOD, and a sampler may set either alone: the title puts its
/// upscaler's bias in the secondary one. Immediate samplers and the heap's
/// (`palmline-gpu`'s `sampler.rs`, which first holds a secondary bias given
/// as a float to the range of its 6-bit field) both end here.
///
/// The hardware scales the secondary bias per view (the image descriptor's
/// `PERF_MOD`), which nothing here reads: the sum is exact at full scale,
/// the strength a title's upscaler bias needs. The primary field alone
/// reaches [-32, 32); the clamp is the host's.
///
/// A `NaN` bias counts as none, so it cannot wipe out the other; a sum with
/// no value (opposite infinities) is no bias.
pub fn lod_bias(primary: f32, secondary: f32) -> f32 {
    let bias = |b: f32| if b.is_nan() { 0.0 } else { b };
    let sum = bias(primary) + bias(secondary);
    if sum.is_nan() { 0.0 } else { sum.clamp(MIP_LOD_BIAS_MIN, MIP_LOD_BIAS_MAX) }
}

/// Whether a sampler's secondary LOD bias is added to its first
/// (`PALMLINE_SECOND_LOD_BIAS`, on unless `0` or `off`): for immediate
/// samplers here, part of the translation ([`crate::SWITCHES`]), and for the
/// heap's samplers in `palmline-gpu`, which reads it from here.
pub fn second_lod_bias() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| second_lod_bias_asked(std::env::var("PALMLINE_SECOND_LOD_BIAS").ok().as_deref()))
}

/// What `PALMLINE_SECOND_LOD_BIAS`'s value asks for: off for `0` or `off`
/// (any case, spaces around it), on for anything else or none.
fn second_lod_bias_asked(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off"))
}

impl StaticSampler {
    /// Decodes the four sampler words, the secondary LOD bias as
    /// [`second_lod_bias`] says.
    pub fn from_words(w: [u32; 4]) -> Self {
        Self::from_words_biased(w, second_lod_bias())
    }

    /// Decodes the four sampler words; `second`: whether the secondary LOD
    /// bias is added to the first.
    pub fn from_words_biased(w: [u32; 4], second: bool) -> Self {
        let bits = |word: u32, at: u32, n: u32| word >> at & ((1 << n) - 1);
        // wrap, mirror, clamp, mirror once; the half-border modes have no
        // D3D form and become their nearest.
        let address = |m: u32| [1, 2, 3, 5, 3, 5, 4, 5][m as usize];
        let (mag, min, mip) = (bits(w[2], 20, 2), bits(w[2], 22, 2), bits(w[2], 26, 2));
        let reduction = match bits(w[0], 29, 2) {
            1 => 2,
            2 => 3,
            _ => 0,
        };
        let filter = if mag >= 2 || min >= 2 {
            0x55 | reduction << 7
        } else {
            (min & 1) << 4 | (mag & 1) << 2 | u32::from(mip == 2) | reduction << 7
        };
        let lod = |v: u32| v as f32 / 256.0;
        // A signed field of `n` bits with `fraction` fraction bits.
        let signed = |v: u32, n: u32, fraction: u32| ((v << (32 - n)) as i32 >> (32 - n)) as f32 / (1 << fraction) as f32;
        let secondary = if second { signed(bits(w[2], 14, 6), 6, 4) } else { 0.0 };
        let mip_lod_bias = lod_bias(signed(bits(w[2], 0, 14), 14, 8), secondary);
        // Without a mip filter the base level is sampled.
        let (min_lod, max_lod) = if mip == 0 {
            (0.0, 0.0)
        } else {
            (lod(bits(w[1], 0, 12)), lod(bits(w[1], 12, 12)))
        };
        StaticSampler {
            filter,
            address: [0, 3, 6].map(|at| address(bits(w[0], at, 3))),
            mip_lod_bias,
            max_anisotropy: 1 << bits(w[0], 9, 3).min(4),
            comparison: bits(w[0], 12, 3) + 1,
            // shortcut: a custom border colour (type 3, a table entry) becomes
            // transparent black; upgrade when a title uses one.
            border: bits(w[3], 30, 2) % 3,
            min_lod,
            max_lod,
        }
    }

    /// Whether the sampler compares (D3D12 reduction type comparison, 0x80).
    pub fn compares(&self) -> bool {
        self.filter & 0x180 == 0x80
    }

    /// The sampler for an instruction that compares or not. A comparison takes the
    /// place of the 2-bit reduction type (bits 7..8): a minimum sampler (0x100) must
    /// become comparison (0x80), not maximum (0x180) as OR-ing 0x80 in made it, which
    /// gave shadow filtering the depth maximum instead of a comparison.
    pub fn from_words_for(words: [u32; 4], compares: bool) -> Self {
        let mut sampler = Self::from_words(words);
        if compares {
            sampler.filter = (sampler.filter & !0x180) | 0x80;
        }
        sampler
    }
}

#[cfg(test)]
mod comparison_tests {
    use super::*;

    #[test]
    fn the_second_bias_switch_reads_off_words_only() {
        for value in ["0", "off", "OFF", " Off ", " 0 "] {
            assert!(!second_lod_bias_asked(Some(value)), "{value:?}");
        }
        for value in [None, Some(""), Some("1"), Some("on"), Some("offf")] {
            assert!(second_lod_bias_asked(value), "{value:?}");
        }
    }

    fn filters(mag: u32, min: u32, mip: u32) -> u32 {
        mag << 20 | min << 22 | mip << 26
    }

    #[test]
    fn comparison_takes_the_place_of_the_reduction() {
        let trilinear = filters(1, 1, 2);
        let aniso = filters(2, 2, 2);
        // Reduction field (word 0 bits 29..30): 0 standard, 1 minimum, 2 maximum.
        for (reduction, plain) in [(0u32, 0x00), (1, 0x100), (2, 0x180)] {
            for (f, low) in [(trilinear, 0x15), (aniso, 0x55)] {
                let words = [reduction << 29, 0, f, 0];
                let s = StaticSampler::from_words_for(words, false);
                assert_eq!(s.filter, low | plain);
                assert_eq!(s.compares(), false);
                let c = StaticSampler::from_words_for(words, true);
                assert_eq!(c.filter, low | 0x80, "reduction {reduction}");
                assert!(c.compares());
            }
        }
    }
}
