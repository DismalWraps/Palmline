//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    /// Converts console sampler fields into a sanitized D3D12 descriptor.
    ///
    /// `aniso_point_mip`: whether the host supports anisotropic filtering
    /// with point mips ([`aniso_point_mip`]).
    fn host(&self, aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        let aniso = anisotropic(self.mag, self.min, self.anisotropy, one_tap_point_on());
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            // Anisotropic with point mips where the host supports it
            // (`D3D12_OPTIONS19::AnisoFilterWithPointMipSupported`); else
            // with linear mips (`0x55`), the nearest legal filter.
            0x54 | u32::from(self.mip == 2 || !aniso_point_mip)
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        let min_lod = finite_lod(self.min_lod, 0.0);
        // Without a mip filter the console clamps sampling to `min_lod`.
        let max_lod = if self.mip == 0 {
            min_lod
        } else {
            finite_lod(self.max_lod, min_lod).max(min_lod)
        };
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: address_mode(self.address[0]),
            AddressV: address_mode(self.address[1]),
            AddressW: address_mode(self.address[2]),
            // Held to the host's range as an immediate sampler's bias is
            // (`palmline_shader::emit::lod_bias`); the sum is `level_bias`'s.
            MipLODBias: palmline_shader::emit::lod_bias(self.bias, 0.0),
            MaxAnisotropy: if aniso {
                self.anisotropy.clamp(1, 16)
            } else {
                1
            },
            ComparisonFunc: if reduction == 1 {
                comparison_func(self.compare)
            } else {
                D3D12_COMPARISON_FUNC_NEVER
            },
            BorderColor: self.border.map(border_component),
            MinLOD: min_lod,
            MaxLOD: max_lod,
        }
    }
}

/// Whether a sampler of these magnification and minification filters and
/// this anisotropy ratio filters anisotropically on the host. The console
/// describes some point samplers as an anisotropic point filter (2) of ratio
/// one: one tap, so a point filter. Made anisotropic, the host blended
/// texels where the title point-samples. With `one_tap_point` such a sampler
/// stays a point sampler (its mip filter and reduction kept); an anisotropic
/// point filter of more taps, or an anisotropic linear one (3) of any ratio,
/// is anisotropic. Without it, any anisotropic filter is, as before.
fn anisotropic(mag: u32, min: u32, ratio: u32, one_tap_point: bool) -> bool {
    if !one_tap_point {
        return mag >= 2 || min >= 2;
    }
    mag == 3 || min == 3 || (ratio > 1 && (mag == 2 || min == 2))
}

/// Whether a one-tap anisotropic point sampler stays a point sampler
/// ([`anisotropic`]; `PALMLINE_ONE_TAP_POINT`, on unless an off word).
fn one_tap_point_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::asked("PALMLINE_ONE_TAP_POINT") != Some(false);
        tracing::info!(on, "samplers: a one-tap anisotropic point sampler stays a point sampler (PALMLINE_ONE_TAP_POINT)");
        on
    })
}

/// Queries `device` directly for `D3D12_OPTIONS19::AnisoFilterWithPointMipSupported`.
/// Older runtimes may reject `D3D12_FEATURE_D3D12_OPTIONS19`, which means no.
fn query_aniso_point_mip(device: &ID3D12Device) -> bool {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
    // SAFETY: `device` is a live shared `ID3D12Device` COM reference upheld by
    // the caller, `options` is an initialized stack-local
    // `D3D12_FEATURE_DATA_D3D12_OPTIONS19` exclusively owned here, and the
    // `D3D12_FEATURE_D3D12_OPTIONS19` query matches its exact type and byte
    // size. Older runtimes may fail the query, which maps to unsupported.
    unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS19,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    }
    .is_ok()
        && options.AnisoFilterWithPointMipSupported.as_bool()
}

/// Whether `device` filters anisotropically with point mips
/// (`D3D12_OPTIONS19`, optional): queried once for the host device. Older
/// runtimes do not know the query, which means no.
pub(crate) fn aniso_point_mip(device: &ID3D12Device) -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| query_aniso_point_mip(device))
}

/// Maps a console address mode (`1..=5`) to host D3D12, falling back to `CLAMP`.
fn address_mode(mode: u32) -> D3D12_TEXTURE_ADDRESS_MODE {
    match mode {
        1..=5 => D3D12_TEXTURE_ADDRESS_MODE(mode as i32),
        _ => D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    }
}

/// Maps a console comparison function (`1..=8`) to host D3D12, falling back to `NEVER`.
fn comparison_func(func: u32) -> D3D12_COMPARISON_FUNC {
    match func {
        1..=8 => D3D12_COMPARISON_FUNC(func as i32),
        _ => D3D12_COMPARISON_FUNC_NEVER,
    }
}

/// Sanitizes an LOD bound for D3D12, substituting `fallback` for `NaN` and clamping infinities.
fn finite_lod(value: f32, fallback: f32) -> f32 {
    if value.is_nan() {
        fallback
    } else {
        value.clamp(-D3D12_FLOAT32_MAX, D3D12_FLOAT32_MAX)
    }
}

/// Sanitizes a border color component for D3D12, replacing `NaN` with `0.0` and clamping to `[0.0, 1.0]`.
fn border_component(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(
            D3D12_MIN_BORDER_COLOR_COMPONENT,
            D3D12_MAX_BORDER_COLOR_COMPONENT,
        )
    }
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
///
/// The host's bias is the sum of both biases ([`level_bias`]): the title puts
/// the bias of its own upscaler (about `log2(render / output) - 1`) into the
/// secondary one, and without it every texture read through such a sampler
/// takes a mip one to two levels coarser than the console does (small text,
/// the phone's screen and distant detail softer). `PALMLINE_SECOND_LOD_BIAS=0`
/// leaves the secondary bias out, as before.
///
/// `aniso_point_mip`: as [`aniso_point_mip`] reports.
pub(crate) fn console(words: &[u32; 27], aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    let second = words[12];
    if second != 0 {
        static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LAST.swap(second, std::sync::atomic::Ordering::Relaxed) != second {
            tracing::info!(
                first = f(11),
                second = f(12),
                taken = second_bias_on(),
                "samplers: a console sampler with a secondary LOD bias (PALMLINE_SECOND_LOD_BIAS)"
            );
        }
    }
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: level_bias(f(11), f(12), second_bias_on()),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host(aniso_point_mip)
}

/// The host's LOD bias from the console's two: the secondary one held to the
/// range its field can carry (-2 to 1.9375), a value that is not finite taken
/// as 0. The sum is clamped to the host's limits by [`Fields::host`].
fn level_bias(first: f32, second: f32, with_second: bool) -> f32 {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let second = if with_second { finite(second).clamp(-2.0, 1.9375) } else { 0.0 };
    finite(first) + second
}

/// Whether the secondary LOD bias is taken (`PALMLINE_SECOND_LOD_BIAS`, on
/// unless `0` or `off`), as the translator takes it for immediate samplers
/// (`palmline_shader::emit::second_lod_bias`).
fn second_bias_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_shader::emit::second_lod_bias();
        tracing::info!(
            on,
            "samplers: the console's secondary LOD bias reaches the host's (PALMLINE_SECOND_LOD_BIAS)"
        );
        on
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates an isolated D3D12 device (default adapter, then WARP) without
    /// touching `crate::host` or `aniso_point_mip`'s `OnceLock`, returning
    /// `None` when no D3D12 device is available.
    fn bare_d3d12_device() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
        };

        let mut device: Option<ID3D12Device> = None;
        // SAFETY: `None` selects the default adapter and `&mut device` is a
        // valid stack out-pointer for the newly created COM interface.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_ok()
            && let Some(device) = device
        {
            return Some(device);
        }
        let mut warp: Option<ID3D12Device> = None;
        // SAFETY: valid DXGI flags and stack out-pointers; `adapter` stays
        // live through `D3D12CreateDevice`.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter1 = factory.EnumWarpAdapter().ok()?;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut warp).ok()?;
        }
        warp
    }

    #[test]
    fn console_descriptions_decode() {
        let mut w = [0u32; 27];
        w[1] = 1; // bilinear magnification
        w[2] = 0; // point minification
        w[3] = 2; // linear mips
        w[6..9].copy_from_slice(&[3, 3, 3]);
        w[10] = 1000.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!(d.Filter.0, 0x5, "min point, mag and mip linear");
        assert_eq!(d.AddressW, D3D12_TEXTURE_ADDRESS_MODE_CLAMP);
        assert_eq!(d.MaxLOD, 1000.0);
        // A less-or-equal test makes a comparison sampler; never and always do not.
        w[16] = 4;
        assert_eq!(console(&w, true).Filter.0, 0x85);
        assert_eq!(
            console(&w, true).ComparisonFunc,
            D3D12_COMPARISON_FUNC_LESS_EQUAL
        );
        w[16] = 1;
        assert_eq!(console(&w, true).Filter.0, 0x5);
        w[16] = 8;
        assert_eq!(console(&w, true).Filter.0, 0x5);
        assert_eq!(console(&w, true).ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);
    }

    #[test]
    fn the_secondary_bias_is_added_and_held_to_its_range() {
        assert_eq!(level_bias(0.5, -1.5, true), -1.0);
        assert_eq!(level_bias(0.5, -1.5, false), 0.5);
        assert_eq!(level_bias(0.0, -5.0, true), -2.0);
        assert_eq!(level_bias(0.0, 4.0, true), 1.9375);
        assert_eq!(level_bias(f32::NAN, f32::INFINITY, true), 0.0);
        let mut w = [0u32; 27];
        w[11] = 0.25f32.to_bits();
        w[12] = (-1.25f32).to_bits();
        // On by default (the test process sets no PALMLINE_SECOND_LOD_BIAS).
        if std::env::var("PALMLINE_SECOND_LOD_BIAS").is_err() {
            assert_eq!(console(&w, true).MipLODBias, -1.0);
        }
    }

    /// An immediate sampler's two bias fields reach the host as the same
    /// one bias as a heap sampler given those values. Word 2's bias fields
    /// are signed fixed point (primary bits 0-13 with 8 fraction bits,
    /// secondary bits 14-19 with 4), so the secondary one is in its range.
    #[test]
    fn immediate_and_heap_samplers_bias_alike() {
        let fields = |bias| Fields {
            mag: 0,
            min: 0,
            mip: 0,
            mode: 0,
            address: [1; 3],
            anisotropy: 1,
            compare: 0,
            min_lod: 0.0,
            max_lod: 0.0,
            bias,
            border: [0.0; 4],
        };
        for (primary, secondary, raw_primary, raw_secondary) in [
            (0.0f32, -2.0f32, 0u32, 0x20u32),
            (0.75, -1.0, 0xc0, 0x30),
            (-1.5, 0.5, 0x3e80, 0x08),
            (15.5, 1.9375, 0xf80, 0x1f),
            (-16.0, -2.0, 0x3000, 0x20),
            (31.99609375, 0.0, 0x1fff, 0),
        ] {
            let immediate =
                palmline_shader::emit::StaticSampler::from_words_biased([0, 0, raw_primary | raw_secondary << 14, 0], true);
            let heap = fields(level_bias(primary, secondary, true)).host(true);
            assert_eq!(immediate.mip_lod_bias, heap.MipLODBias, "primary {primary}, secondary {secondary}");
            let immediate =
                palmline_shader::emit::StaticSampler::from_words_biased([0, 0, raw_primary | raw_secondary << 14, 0], false);
            let heap = fields(level_bias(primary, secondary, false)).host(true);
            assert_eq!(immediate.mip_lod_bias, heap.MipLODBias, "without the second: primary {primary}");
        }
    }

    /// The shared clamp's limits are D3D12's.
    #[test]
    fn the_shared_bias_limits_are_d3d12s() {
        assert_eq!(palmline_shader::emit::MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MIN);
        assert_eq!(palmline_shader::emit::MIP_LOD_BIAS_MAX, D3D12_MIP_LOD_BIAS_MAX);
    }

    #[test]
    fn anisotropy_is_clamped_to_d3d12_limits() {
        let mut w = [0u32; 27];
        w[1] = 2; // anisotropic magnification
        for (requested, expected) in [(0, 1), (1, 1), (16, 16), (17, 16)] {
            w[13] = requested;
            assert_eq!(console(&w, true).MaxAnisotropy, expected);
        }

        w[1] = 1; // non-anisotropic filters always use the D3D12 minimum
        w[13] = 17;
        assert_eq!(console(&w, true).MaxAnisotropy, 1);
    }

    /// An anisotropic point filter of one tap is a point filter; with more
    /// taps, or linear, it is anisotropic. Without the switch every
    /// anisotropic filter is, as before.
    #[test]
    fn a_one_tap_anisotropic_point_filter_is_a_point_filter() {
        for ratio in [0, 1] {
            assert!(!anisotropic(2, 2, ratio, true), "ratio {ratio}");
            assert!(!anisotropic(2, 0, ratio, true), "ratio {ratio}");
            assert!(anisotropic(2, 2, ratio, false), "ratio {ratio}, switched off");
        }
        assert!(anisotropic(2, 2, 2, true));
        assert!(anisotropic(0, 2, 4, true));
        assert!(anisotropic(3, 3, 1, true));
        assert!(anisotropic(1, 3, 0, true));
        assert!(!anisotropic(1, 1, 16, true));
        assert!(!anisotropic(1, 0, 16, false));
    }

    /// The host description of a one-tap anisotropic point sampler: a point
    /// sampler with its mip filter, reduction and comparison kept, at the
    /// switch's default (the test process sets no `PALMLINE_ONE_TAP_POINT`).
    #[test]
    fn a_one_tap_anisotropic_point_sampler_stays_a_point_sampler() {
        if std::env::var_os("PALMLINE_ONE_TAP_POINT").is_some() {
            return;
        }
        let described = |mag: u32, min: u32, mip: u32, mode: u32, ratio: u32, compare: u32| {
            let mut w = [0u32; 27];
            [w[1], w[2], w[3], w[5], w[13], w[16]] = [mag, min, mip, mode, ratio, compare];
            let d = console(&w, false);
            (d.Filter.0, d.MaxAnisotropy)
        };
        assert_eq!(described(2, 2, 1, 0, 1, 0), (0x00, 1));
        assert_eq!(described(2, 2, 2, 0, 1, 0), (0x01, 1));
        assert_eq!(described(2, 2, 1, 1, 1, 0), (0x100, 1)); // minimum
        assert_eq!(described(2, 2, 1, 0, 1, 2), (0x80, 1)); // compares (less)
        assert_eq!(described(2, 2, 2, 0, 4, 0), (0x55, 4));
        assert_eq!(described(3, 3, 2, 0, 1, 0), (0x55, 1));
    }

    #[test]
    fn anisotropic_samplers_keep_point_mips_where_the_host_can() {
        let mut w = [0u32; 27];
        w[1] = 3; // anisotropic bilinear magnification
        w[2] = 3; // and minification
        w[13] = 8;
        for (mip, supported, filter) in [
            (1, true, 0x54),
            (1, false, 0x55),
            (2, true, 0x55),
            (2, false, 0x55),
            (0, true, 0x54),
            (0, false, 0x55),
        ] {
            w[3] = mip;
            let d = console(&w, supported);
            assert_eq!(
                d.Filter.0, filter,
                "mip filter {mip}, point-mip support {supported}"
            );
            assert_eq!(d.MaxAnisotropy, 8);
        }
        w[3] = 1;
        w[16] = 4; // less or equal: a comparison sampler
        assert_eq!(console(&w, true).Filter.0, 0xd4);
        assert_eq!(console(&w, false).Filter.0, 0xd5);
        w[16] = 0;
        w[5] = 2; // maximum reduction
        assert_eq!(console(&w, true).Filter.0, 0x1d4);
        assert_eq!(console(&w, false).Filter.0, 0x1d5);
        w[5] = 1; // minimum reduction
        assert_eq!(console(&w, true).Filter.0, 0x154);
        assert_eq!(console(&w, false).Filter.0, 0x155);
    }

    #[test]
    fn the_host_takes_its_anisotropic_samplers() {
        let Some(device) = bare_d3d12_device() else {
            eprintln!("skipped: no D3D12 device available");
            return;
        };
        let supported = query_aniso_point_mip(&device);
        let mut w = [0u32; 27];
        (w[1], w[2], w[3], w[13]) = (3, 3, 1, 16);
        let point_mip = console(&w, supported);
        assert_eq!(point_mip.Filter.0, if supported { 0x54 } else { 0x55 });

        w[3] = 2;
        let linear_mip = console(&w, supported);
        assert_eq!(linear_mip.Filter.0, 0x55);

        let mut bad = [0u32; 27];
        bad[6..9].copy_from_slice(&[0, 6, 99]);
        bad[9] = f32::NAN.to_bits();
        bad[10] = f32::INFINITY.to_bits();
        bad[11] = f32::NAN.to_bits();
        bad[16] = u32::MAX;
        let sanitized = console(&bad, supported);

        let heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        };
        // SAFETY: `device` is a live `ID3D12Device` created above, and `heap`
        // owns a 1-slot sampler heap whose start handle is valid for
        // `CreateSampler`.
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&heap_desc)
                .expect("create sampler descriptor heap");
            let slot = heap.GetCPUDescriptorHandleForHeapStart();
            device.CreateSampler(&point_mip, slot);
            device.CreateSampler(&linear_mip, slot);
            device.CreateSampler(&sanitized, slot);
            let reason = device.GetDeviceRemovedReason();
            assert!(
                reason.is_ok(),
                "point-mip support {supported}: {reason:?}"
            );
        }
    }

    #[test]
    fn mip_none_clamps_to_min_lod_and_inverted_lod_range_clamps() {
        let mut w = [0u32; 27];
        w[3] = 0; // mip none
        w[9] = 3.0f32.to_bits();
        w[10] = 8.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (3.0, 3.0));

        w[9] = f32::NAN.to_bits();
        w[10] = 8.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (0.0, 0.0));

        w[9] = f32::INFINITY.to_bits();
        w[10] = 8.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (D3D12_FLOAT32_MAX, D3D12_FLOAT32_MAX));

        w[3] = 2; // linear mips
        w[9] = 4.0f32.to_bits();
        w[10] = 1.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (4.0, 4.0));

        w[9] = f32::NAN.to_bits();
        w[10] = f32::INFINITY.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (0.0, D3D12_FLOAT32_MAX));

        w[9] = 2.5f32.to_bits();
        w[10] = f32::NAN.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (2.5, 2.5));

        w[9] = f32::NEG_INFINITY.to_bits();
        w[10] = f32::NEG_INFINITY.to_bits();
        let d = console(&w, true);
        assert_eq!(
            (d.MinLOD, d.MaxLOD),
            (-D3D12_FLOAT32_MAX, -D3D12_FLOAT32_MAX)
        );
    }

    #[test]
    fn bias_address_and_comparison_stay_in_host_bounds() {
        let mut w = [0u32; 27];
        w[6..9].copy_from_slice(&[0, 6, 3]);
        w[11] = 24.0f32.to_bits();
        w[16] = 99;
        let d = console(&w, true);
        assert_eq!(d.MipLODBias, D3D12_MIP_LOD_BIAS_MAX);
        assert_eq!(
            [d.AddressU, d.AddressV, d.AddressW],
            [D3D12_TEXTURE_ADDRESS_MODE_CLAMP; 3]
        );
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);

        w[11] = (-24.0f32).to_bits();
        w[5] = 1; // minimum reduction
        w[16] = 4; // less-or-equal, ignored when reduction != 1
        let d = console(&w, true);
        assert_eq!(d.MipLODBias, D3D12_MIP_LOD_BIAS_MIN);
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);

        w[11] = f32::NAN.to_bits();
        w[5] = 0; // plain mode, reduction == 1 from compare == 4
        w[6..9].copy_from_slice(&[1, 4, 5]);
        w[16] = 4;
        let d = console(&w, true);
        assert_eq!(d.MipLODBias, 0.0);
        assert_eq!(
            [d.AddressU, d.AddressV, d.AddressW],
            [
                D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                D3D12_TEXTURE_ADDRESS_MODE_BORDER,
                D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
            ]
        );
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_LESS_EQUAL);
    }

    #[test]
    fn comparison_func_rejects_out_of_range_values() {
        assert_eq!(comparison_func(0), D3D12_COMPARISON_FUNC_NEVER);
        for valid in 1..=8 {
            assert_eq!(comparison_func(valid), D3D12_COMPARISON_FUNC(valid as i32));
        }
        assert_eq!(comparison_func(9), D3D12_COMPARISON_FUNC_NEVER);
        assert_eq!(comparison_func(u32::MAX), D3D12_COMPARISON_FUNC_NEVER);

        let mut w = [0u32; 27];
        for valid_compare in 2..=7 {
            w[16] = valid_compare;
            let d = console(&w, true);
            assert_eq!(
                d.ComparisonFunc,
                D3D12_COMPARISON_FUNC(valid_compare as i32)
            );
            assert_eq!(
                (d.Filter.0 >> 7) & 3,
                1,
                "compare={valid_compare} must select comparison reduction"
            );
        }
        for invalid in [0u32, 1, 8, 9, 10, u32::MAX] {
            w[16] = invalid;
            let d = console(&w, true);
            assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);
            assert_eq!(
                (d.Filter.0 >> 7) & 3,
                0,
                "compare={invalid} must not set comparison reduction"
            );
        }
    }

    #[test]
    fn border_color_components_sanitize_nan_inf_and_out_of_range() {
        let mut w = [0u32; 27];
        w[6..9].copy_from_slice(&[4, 4, 4]); // BORDER
        for (i, value) in [f32::NAN, f32::NEG_INFINITY, f32::INFINITY, 2.5]
            .into_iter()
            .enumerate()
        {
            w[17 + i] = value.to_bits();
        }
        let d = console(&w, true);
        assert_eq!(
            [d.AddressU, d.AddressV, d.AddressW],
            [D3D12_TEXTURE_ADDRESS_MODE_BORDER; 3]
        );
        assert_eq!(d.BorderColor, [0.0, 0.0, 1.0, 1.0]);

        for (i, value) in [-0.25f32, 0.0, 0.5, 1.0].into_iter().enumerate() {
            w[17 + i] = value.to_bits();
        }
        let d = console(&w, true);
        assert_eq!(d.BorderColor, [0.0, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn max_anisotropy_clamps_boundary_values() {
        let mut w = [0u32; 27];
        w[1] = 3; // anisotropic bilinear magnification
        w[2] = 3; // and minification
        for (raw, expected) in [(0, 1), (1, 1), (16, 16), (17, 16)] {
            w[13] = raw;
            assert_eq!(
                console(&w, true).MaxAnisotropy,
                expected,
                "anisotropic raw anisotropy {raw}"
            );
        }

        // Non-anisotropic samplers ignore console anisotropy and clamp to 1.
        w[1] = 1; // bilinear
        w[2] = 1;
        w[13] = 16;
        assert_eq!(console(&w, true).MaxAnisotropy, 1);
    }
}
