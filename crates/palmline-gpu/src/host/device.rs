//! Making the host device: the adapter's identity for the pipeline cache, the device,
//! its features and its video memory.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DisplayConfigGetDeviceInfo,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{Interface, w};

use crate::pipeline::{WindowsIdentity, set_windows_identity};

/// `PALMLINE_D3D12_BACKGROUND_OFF=1`: the device is asked for no background
/// work (`D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK`), so the
/// driver no longer compiles shaders again on its "D3D Background Thread"s
/// while the title runs. Off by default, for an A/B test: in VI-M's runs an
/// NVIDIA driver (621.47) crashed in `SetPipelineState` with all six of
/// those threads compiling at that moment; that the two belong together is
/// likely, not proven. They also took 1.4 of 12 logical processors in play
/// on a 6-core PC whose processors were all busy. Windows allows the change
/// only in developer mode; without it the log says so and the driver stays
/// as it is.
fn background_off(device: &ID3D12Device) {
    const NAME: &str = "PALMLINE_D3D12_BACKGROUND_OFF";
    if !palmline_core::switch::on(NAME) {
        return;
    }
    let result = device.cast::<ID3D12Device6>().and_then(|d6| {
        // SAFETY: a live device; no event, no answer asked for.
        unsafe {
            d6.SetBackgroundProcessingMode(
                D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                None,
                None,
            )
        }
    });
    match result {
        Ok(()) => tracing::info!("host device: background work off: no shader recompiles on the D3D Background Threads ({NAME}=1)"),
        Err(e) => tracing::warn!(%e, "host device: background work could not be turned off ({NAME}=1; Windows wants developer mode for it)"),
    }
}

use super::{Host, dred_any, dred_on};
use super::is_nvidia_blackwell_description;
use super::notes::{d3d12_debug_on, d3d12_gbv_on};
use super::mapped::on_wine;
use super::present::build_name;
use super::submit::{GraphicsTurn, WarmPipelineRelease};

/// Whether [`palmline_shader::emit::ps_keep_waterfall_enabled`] defaults on: only on Windows
/// AMD cards without native `SV_Barycentrics` (RDNA 1 / RX 5000), where `amdxc64.dll` hangs
/// (`0x887A0006`) on pixel-shader `createHandleFromHeap(..., nonUniform=true)` feeding
/// implicit-LOD samples.
fn ps_keep_waterfall_default_for(is_amd: bool, wine: bool, missing_barycentrics: bool) -> bool {
    is_amd && !wine && missing_barycentrics
}

/// Whether the device supports `SV_Barycentrics`
/// (`D3D12_OPTIONS3.BarycentricsSupported`), `None` if the query fails.
pub(crate) fn barycentrics_supported(device: &ID3D12Device) -> Option<bool> {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS3,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    asked.is_ok().then_some(options.BarycentricsSupported.as_bool())
}

/// Whether the device runs mesh shaders at shader model 6.6
/// (`D3D12_OPTIONS7.MeshShaderTier` and `D3D12_FEATURE_SHADER_MODEL`), `None`
/// if a required query fails.
pub(crate) fn mesh_shaders_supported(device: &ID3D12Device) -> Option<bool> {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
    // SAFETY: a plain query into a struct of its size.
    unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS7,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    }
    .ok()?;
    if options.MeshShaderTier == D3D12_MESH_SHADER_TIER_NOT_SUPPORTED {
        return Some(false);
    }
    let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
        HighestShaderModel: D3D_SHADER_MODEL_6_6,
    };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_SHADER_MODEL,
            (&raw mut model).cast(),
            size_of_val(&model) as u32,
        )
    };
    asked.is_ok().then_some(model.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0)
}

/// Whether the device runs native 16-bit shader operations
/// (`D3D12_OPTIONS4.Native16BitShaderOpsSupported`), `None` if the query
/// fails.
pub(crate) fn native_16bit_supported(device: &ID3D12Device) -> Option<bool> {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS4,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    asked.is_ok().then_some(options.Native16BitShaderOpsSupported.as_bool())
}

/// [`native_16bit_supported`] of the host device, read once when it is made.
static NATIVE_16BIT: OnceLock<Option<bool>> = OnceLock::new();

/// Whether the host device runs native 16-bit shader operations: `None`
/// before the host device is made, or when the query failed.
pub(crate) fn native_16bit_ops() -> Option<bool> {
    NATIVE_16BIT.get().copied().flatten()
}

/// Reads the host device's native 16-bit shader operations once: records
/// [`NATIVE_16BIT`], warns when the replacements that need them cannot run, and
/// tells the translator whether it may use them ([`probe_device_native16`]).
/// No startup gate: without them a replacement is refused at its program's
/// first use, and translations keep their integer code. Called before anything
/// else is sent to the queues of `host`.
pub(super) fn note_native_16bit(host: &Host) -> Result<(), String> {
    let supported = native_16bit_supported(&host.device);
    let _ = NATIVE_16BIT.set(supported);
    if supported == Some(false) {
        tracing::warn!("{}", native_16bit_missing(on_wine()));
    }
    let asked = native16_env_override();
    let queue = &host.queues[crate::queues::COMPUTE];
    let passed = probe_device_native16(&host.device, Some(queue), asked);
    if !passed && palmline_shader::emit::native_f16_asked() {
        // SAFETY: `host.device` is a live D3D12 device created by `create()`.
        if let Err(reason) = unsafe { host.device.GetDeviceRemovedReason() } {
            return Err(setup_refusal(
                "the native 16-bit shader check",
                &reason.to_string(),
                reason.code().0,
            ));
        }
    }
    apply_host_native16(Some(passed), asked);
    Ok(())
}

/// The warning a run on a device without native 16-bit shader operations
/// goes on with.
fn native_16bit_missing(wine: bool) -> String {
    format!(
        "host device: no native 16-bit shader operations (D3D12_OPTIONS4.Native16BitShaderOpsSupported): \
         the shader replacements that use 16-bit floats are not used, and their programs run as translated, \
         which can be slower.{}",
        if wine { WINE_SHADER_CAPS } else { "" }
    )
}

#[cfg(test)]
#[test]
fn the_missing_native_16bit_warning_says_what_runs_instead() {
    let native = native_16bit_missing(false);
    for part in ["Native16BitShaderOpsSupported", "shader replacements", "run as translated"] {
        assert!(native.contains(part), "{part:?} in {native}");
    }
    assert!(!native.contains("vkd3d"), "{native}");
    assert!(native_16bit_missing(true).contains("vkd3d-proton"));
}

/// What a host device's non-optional D3D12 shader capabilities
/// (`SV_Barycentrics` and mesh shaders at SM 6.6) mean for a run.
#[derive(Debug, PartialEq, Eq)]
enum RequiredShaderCaps {
    Supported,
    Unknown {
        barycentrics_unknown: bool,
        mesh_shaders_unknown: bool,
    },
    Refused {
        missing_barycentrics: bool,
        missing_mesh_shaders: bool,
    },
}

/// The verdict for a device's `SV_Barycentrics` and SM 6.6 mesh shader probes
/// (`None`: the query failed). Any confirmed `Some(false)` refuses startup even
/// if the other query returned `None`.
fn required_shader_caps(barycentrics: Option<bool>, mesh_shaders: Option<bool>) -> RequiredShaderCaps {
    let missing_barycentrics = barycentrics == Some(false);
    let missing_mesh_shaders = mesh_shaders == Some(false);
    if missing_barycentrics || missing_mesh_shaders {
        return RequiredShaderCaps::Refused {
            missing_barycentrics,
            missing_mesh_shaders,
        };
    }
    let barycentrics_unknown = barycentrics.is_none();
    let mesh_shaders_unknown = mesh_shaders.is_none();
    if barycentrics_unknown || mesh_shaders_unknown {
        return RequiredShaderCaps::Unknown {
            barycentrics_unknown,
            mesh_shaders_unknown,
        };
    }
    RequiredShaderCaps::Supported
}

fn shader_cap_names(barycentrics: bool, mesh_shaders: bool) -> &'static str {
    match (barycentrics, mesh_shaders) {
        (true, true) => "SV_Barycentrics and mesh shaders (SM 6.6)",
        (true, false) => "SV_Barycentrics",
        (false, true) => "mesh shaders (SM 6.6)",
        (false, false) => "required D3D12 shader capabilities",
    }
}

/// Under Wine/Proton these D3D12 shader capabilities come from vkd3d-proton
/// and the underlying Vulkan driver.
const WINE_SHADER_CAPS: &str = " Under Wine/Proton these capabilities come from vkd3d-proton: check that \
                                vkd3d-proton and the Vulkan driver are current.";

/// The text a run refused for missing `SV_Barycentrics` and/or SM 6.6 mesh
/// shaders stops with. Missing barycentrics are emulated unless
/// `PALMLINE_EMULATE_BARYCENTRICS` is off; mesh shaders have no fallback.
fn shader_caps_refusal(missing_barycentrics: bool, missing_mesh_shaders: bool, wine: bool) -> String {
    let missing = shader_cap_names(missing_barycentrics, missing_mesh_shaders);
    format!(
        "host device: unsupported GPU: it does not support {missing}, which translated pipelines require \
         (D3D12 would refuse them with E_INVALIDARG and the world would not draw). This is a missing GPU \
         capability, not a lost device. GPUs lacking required D3D12 shader capabilities (GTX 10-series, \
         RX 5000 / RDNA 1, Vega, many integrated GPUs) are not supported: {SUPPORTED_GPUS}.{}",
        if wine { WINE_SHADER_CAPS } else { "" }
    )
}

/// Whether pixel programs read emulated barycentrics: on a device that reports no
/// `SV_Barycentrics` (`supported`, `None` if the query failed), unless
/// `PALMLINE_EMULATE_BARYCENTRICS` (`switch`, `None` when unset) turns it on (always) or off
/// (never).
fn barycentrics_emulation(supported: Option<bool>, switch: Option<bool>) -> bool {
    switch.unwrap_or(supported == Some(false))
}

/// `PALMLINE_EMULATE_BARYCENTRICS` as an on or off switch word, `None` when unset or another
/// value (with a warning): the probe decides then.
fn barycentrics_switch() -> Option<bool> {
    const ON: [&str; 4] = ["1", "on", "true", "yes"];
    const WORDS: [&str; 8] = ["1", "on", "true", "yes", "0", "off", "false", "no"];
    palmline_core::switch::word("PALMLINE_EMULATE_BARYCENTRICS", &WORDS).map(|word| ON.contains(&word))
}

#[cfg(test)]
#[test]
fn barycentrics_are_emulated_only_where_missing_or_asked() {
    assert!(barycentrics_emulation(Some(false), None));
    assert!(!barycentrics_emulation(Some(true), None));
    assert!(!barycentrics_emulation(None, None), "an unread capability is not taken as missing");
    assert!(barycentrics_emulation(Some(true), Some(true)));
    assert!(!barycentrics_emulation(Some(false), Some(false)));
    assert!(barycentrics_emulation(None, Some(true)));
}

/// Refuses a host device missing `SV_Barycentrics` or mesh shaders (SM 6.6):
/// `Err` is the refusal's text, and `host()` stops the run
/// ([`refuse_unsupported_gpu`]). Runs before `require_ray_queries`, so cards
/// without these capabilities are not told `PALMLINE_ALLOW_NO_RT=1` can bypass
/// them.
pub(super) fn require_shader_caps(device: &ID3D12Device) -> Result<(), String> {
    // Barycentrics the translator emulates are not missing.
    let barycentrics = if palmline_shader::emit::barycentrics_emulated() {
        Some(true)
    } else {
        barycentrics_supported(device)
    };
    let mesh_shaders = mesh_shaders_supported(device);
    match required_shader_caps(barycentrics, mesh_shaders) {
        RequiredShaderCaps::Supported => Ok(()),
        RequiredShaderCaps::Unknown {
            barycentrics_unknown,
            mesh_shaders_unknown,
        } => {
            tracing::warn!(
                "host device: {} support could not be read; continuing without startup refusal",
                shader_cap_names(barycentrics_unknown, mesh_shaders_unknown),
            );
            Ok(())
        }
        RequiredShaderCaps::Refused {
            missing_barycentrics,
            missing_mesh_shaders,
        } => Err(shader_caps_refusal(
            missing_barycentrics,
            missing_mesh_shaders,
            on_wine(),
        )),
    }
}

/// Stops the run on a host device palmline refuses, with `refusal` logged and
/// exit code [`EXIT_UNSUPPORTED_GPU`]. palmline-gpu's own test binary is not
/// stopped: it prints `refusal` and returns, `host()` keeps no device, and
/// the tests that need one skip. Runs inside `host()`'s initialization,
/// which `extern "system"` methods reach, so a refusal returns rather than
/// panics.
/// Where a fatal refusal is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FatalSink {
    Log,
    Stderr,
}

fn fatal_sink() -> FatalSink {
    if tracing::enabled!(tracing::Level::ERROR) {
        FatalSink::Log
    } else {
        FatalSink::Stderr
    }
}

/// Writes the refusal to the log, or directly to stderr when PALMLINE_LOG
/// filters error-level events, so startup never fails silently.
pub(super) fn write_fatal(text: &str) {
    match fatal_sink() {
        FatalSink::Log => tracing::error!("{text}"),
        FatalSink::Stderr => eprintln!("{text}"),
    }
}

/// In test builds, a refusal is logged and returns instead of exiting.
/// In production, it writes the fatal message and exits with the refusal code.
pub(super) fn refuse_unsupported_gpu(refusal: &str) {
    if cfg!(test) {
        write_fatal(&format!("{refusal}\nhost device refused: tests that need it skip"));
        return;
    }
    write_fatal(refusal);
    palmline_core::logging::flush();
    std::process::exit(EXIT_UNSUPPORTED_GPU);
}

/// In palmline-gpu's test binary a refusal returns instead of panicking or
/// ending the process.
#[cfg(test)]
#[test]
fn a_refusal_in_the_test_binary_returns() {
    refuse_unsupported_gpu("host device: unsupported GPU (this test's own refusal)");
}

#[cfg(test)]
#[test]
fn required_shader_caps_covers_all_probe_combinations() {
    assert_eq!(required_shader_caps(Some(true), Some(true)), RequiredShaderCaps::Supported);

    assert_eq!(
        required_shader_caps(Some(false), Some(true)),
        RequiredShaderCaps::Refused {
            missing_barycentrics: true,
            missing_mesh_shaders: false,
        }
    );
    assert_eq!(
        required_shader_caps(Some(true), Some(false)),
        RequiredShaderCaps::Refused {
            missing_barycentrics: false,
            missing_mesh_shaders: true,
        }
    );
    assert_eq!(
        required_shader_caps(Some(false), Some(false)),
        RequiredShaderCaps::Refused {
            missing_barycentrics: true,
            missing_mesh_shaders: true,
        }
    );
    assert_eq!(
        required_shader_caps(Some(false), None),
        RequiredShaderCaps::Refused {
            missing_barycentrics: true,
            missing_mesh_shaders: false,
        }
    );
    assert_eq!(
        required_shader_caps(None, Some(false)),
        RequiredShaderCaps::Refused {
            missing_barycentrics: false,
            missing_mesh_shaders: true,
        }
    );

    assert_eq!(
        required_shader_caps(None, Some(true)),
        RequiredShaderCaps::Unknown {
            barycentrics_unknown: true,
            mesh_shaders_unknown: false,
        }
    );
    assert_eq!(
        required_shader_caps(Some(true), None),
        RequiredShaderCaps::Unknown {
            barycentrics_unknown: false,
            mesh_shaders_unknown: true,
        }
    );
    assert_eq!(
        required_shader_caps(None, None),
        RequiredShaderCaps::Unknown {
            barycentrics_unknown: true,
            mesh_shaders_unknown: true,
        }
    );
}

#[cfg(test)]
#[test]
fn ps_keep_waterfall_default_is_windows_amd_without_barycentrics_only() {
    let cases = [
        // (is_amd, wine, missing_barycentrics, expected)
        (false, false, false, false), // Windows NVIDIA/Intel with barycentrics
        (false, false, true, false),  // Windows NVIDIA/Intel without barycentrics
        (false, true, false, false),  // Wine NVIDIA/Intel with barycentrics
        (false, true, true, false),   // Wine NVIDIA/Intel without barycentrics
        (true, false, false, false),  // Windows AMD RDNA 2+ (native barycentrics)
        (true, false, true, true),    // Windows AMD RDNA 1 (RX 5000): the only case on
        (true, true, false, false),   // Wine AMD RDNA 2+ (RADV)
        (true, true, true, false),    // Wine AMD RDNA 1 (RADV)
    ];
    for (is_amd, wine, missing_barycentrics, expected) in cases {
        assert_eq!(
            ps_keep_waterfall_default_for(is_amd, wine, missing_barycentrics),
            expected,
            "is_amd={is_amd} wine={wine} missing_barycentrics={missing_barycentrics}"
        );
    }
}

#[cfg(test)]
#[test]
fn shader_caps_refusal_names_missing_caps_and_cards() {
    for wine in [false, true] {
        let bary_only = shader_caps_refusal(true, false, wine);
        assert!(bary_only.contains("SV_Barycentrics"), "{bary_only}");
        assert!(!bary_only.contains("mesh shaders"), "{bary_only}");

        let mesh_only = shader_caps_refusal(false, true, wine);
        assert!(mesh_only.contains("mesh shaders (SM 6.6)"), "{mesh_only}");
        assert!(!mesh_only.contains("SV_Barycentrics"), "{mesh_only}");

        let both = shader_caps_refusal(true, true, wine);
        assert!(both.contains("SV_Barycentrics"), "{both}");
        assert!(both.contains("mesh shaders (SM 6.6)"), "{both}");

        for msg in [&bary_only, &mesh_only, &both] {
            for part in [
                "E_INVALIDARG",
                "This is a missing GPU capability, not a lost device.",
                "not a lost device",
                SUPPORTED_GPUS,
                "GTX 10-series",
                "RX 5000",
                "RDNA 1",
                "Vega",
                "integrated GPUs",
            ] {
                assert!(msg.contains(part), "{part:?} in {msg}");
            }
            assert!(!msg.contains("PALMLINE_ALLOW_NO_RT"), "{msg}");
            assert!(!msg.contains("nodxr"), "{msg}");
            assert!(!msg.to_ascii_lowercase().contains("dxr"), "{msg}");
            if wine {
                assert!(msg.contains("vkd3d"), "{msg}");
                assert!(msg.contains("Vulkan"), "{msg}");
            } else {
                assert!(!msg.contains("vkd3d"), "{msg}");
            }
        }
    }
}

/// What a host device's ray-tracing tier means for a run.
#[derive(Debug, PartialEq, Eq)]
enum RayQueries {
    /// Tier 1.1 or above: the host runs the title's ray queries.
    Supported,
    /// Tier 1.0: the title reaches gameplay, but host ray tracing is off
    /// (`crate::rt` needs 1.1), so indirectly lit places go dark.
    Partial,
    /// The tier could not be read: the run goes on, host ray tracing off.
    Unknown,
    /// No ray tracing, run anyway (`PALMLINE_ALLOW_NO_RT`).
    AllowedWithout,
    /// No ray tracing: the run stops before the title stalls or crashes in
    /// its first 3D scene.
    Refused,
}

/// The verdict for a device whose ray-tracing tier (`D3D12_RAYTRACING_TIER`,
/// e.g. 11 for 1.1) is `tier` (`None`: the query failed), given
/// `PALMLINE_ALLOW_NO_RT`.
fn ray_queries(tier: Option<i32>, allow_without: bool) -> RayQueries {
    match tier {
        None => RayQueries::Unknown,
        Some(t) if t >= D3D12_RAYTRACING_TIER_1_1.0 => RayQueries::Supported,
        Some(t) if t >= D3D12_RAYTRACING_TIER_1_0.0 => RayQueries::Partial,
        Some(_) if allow_without => RayQueries::AllowedWithout,
        Some(_) => RayQueries::Refused,
    }
}

/// The device's ray-tracing tier (`D3D12_OPTIONS5.RaytracingTier`), `None`
/// if the query fails.
pub(crate) fn raytracing_tier(device: &ID3D12Device) -> Option<i32> {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut options).cast(), size_of_val(&options) as u32)
    };
    asked.is_ok().then_some(options.RaytracingTier.0)
}

/// A ray-tracing tier as it is written, `1.1` for 11.
pub(crate) fn tier_text(tier: i32) -> String {
    format!("{}.{}", tier / 10, tier % 10)
}

/// Where the GPUs palmline supports are listed.
const SUPPORTED_GPUS: &str = "https://github.com/larpcity/larp/blob/main/docs/troubleshooting-and-crashes.md";

/// Under Wine/Proton the tier is vkd3d-proton's answer, which settings can
/// lower on a capable card.
const WINE_TIER: &str = " Under Wine/Proton the tier comes from vkd3d-proton: check that VKD3D_CONFIG has no \
                         `nodxr` and that the driver is current.";

/// The text a refused run stops with: the tier found, what palmline needs, the
/// cards it hits, where the supported GPUs are listed and how to run anyway.
fn ray_queries_refusal(tier: i32, wine: bool) -> String {
    format!(
        "host device: unsupported GPU: it reports no DirectX ray tracing (DXR tier {}), and palmline needs DXR \
         (tier 1.1 for full lighting); without it the title stalls or crashes once it reaches its first 3D scene. \
         This is a missing GPU capability, not a lost device. GPUs below DXR 1.1 (GTX 10- and 16-series, \
         RX 5000 / RDNA 1, many integrated GPUs) are not supported: {SUPPORTED_GPUS}. PALMLINE_ALLOW_NO_RT=1 starts \
         the title anyway, with host ray tracing off.{}",
        tier_text(tier),
        if wine { WINE_TIER } else { "" }
    )
}

/// The warning a tier-1.0 run goes on with.
fn ray_queries_partial(wine: bool) -> String {
    format!(
        "host device: DXR tier 1.0: the title runs, but host ray tracing needs tier 1.1 and stays off, so \
         indirectly lit places are dark. GPUs below DXR 1.1 are not supported: {SUPPORTED_GPUS}.{}",
        if wine { WINE_TIER } else { "" }
    )
}

/// Refuses a host device with no ray tracing, unless `PALMLINE_ALLOW_NO_RT`
/// allows it: the title's ray-traced work would otherwise be dropped and the
/// title led into a stall or crash. `Err` is the refusal's text, and `host()`
/// stops the run ([`refuse_unsupported_gpu`]). Warns at tier 1.0 or when the
/// tier can't be read. `create()` has one caller, `host()`, which runs this;
/// palmline_shader's `Host` makes its own device and is not checked.
pub(super) fn require_ray_queries(device: &ID3D12Device) -> Result<(), String> {
    let tier = raytracing_tier(device);
    let wine = on_wine();
    match ray_queries(tier, palmline_core::switch::on("PALMLINE_ALLOW_NO_RT")) {
        RayQueries::Supported => {}
        RayQueries::Partial => tracing::warn!("{}", ray_queries_partial(wine)),
        RayQueries::Unknown => {
            tracing::warn!("host device: the ray-tracing tier could not be read; host ray tracing stays off")
        }
        RayQueries::AllowedWithout => tracing::warn!(
            tier = %tier_text(tier.unwrap_or(0)),
            "host device: no DXR, run anyway (PALMLINE_ALLOW_NO_RT): host ray tracing is off and its work is \
             dropped; expect stalls or a crash in 3D scenes"
        ),
        RayQueries::Refused => return Err(ray_queries_refusal(tier.unwrap_or(0), wine)),
    }
    Ok(())
}

/// The process' exit code for a GPU the runtime cannot run on: no ray
/// tracing, missing shader capabilities, or no usable D3D12 device at all
/// (not 3: that is `abort()`'s on Windows and under Wine).
pub(super) const EXIT_UNSUPPORTED_GPU: i32 = 78;

/// Stops the run when [`create`] failed with `error`: before, the run went on
/// with no host, and the game crashed later at an unrelated address
/// (0xC0000005). One line says the adapter's refusal, or the setup step that
/// failed after the device was made, and what to check; then the process
/// exits with [`EXIT_UNSUPPORTED_GPU`]. The test binary returns instead, so
/// tests on a machine without a card still skip.
pub(super) fn stop_without_device(error: &windows::core::Error) {
    let text = match setup_failed() {
        Some(step) => setup_refusal(step, &error.to_string(), error.code().0),
        None => no_device_refusal(&error.to_string(), on_wine()),
    };
    // (to stderr as well when the log leaves this crate's lines out: it ends
    // the run)
    write_fatal(&text);
    if !cfg!(test) {
        palmline_core::logging::flush();
        std::process::exit(EXIT_UNSUPPORTED_GPU);
    }
}

/// The text a run stopped for having no usable D3D12 device: `error` is the
/// last adapter's refusal ([`create`]).
fn no_device_refusal(error: &str, wine: bool) -> String {
    format!(
        "host device: no usable D3D12 device ({error}), so the runtime stops here instead of starting the game \
         with nothing to draw with. It needs a DirectX 12 GPU with enhanced barriers, mesh shaders and DXR: \
         check that the GPU driver is current, that a laptop runs the game on its discrete GPU, and that \
         D3D12\\D3D12Core.dll beside palmline.exe is the one the package ships (enhanced barriers come from that \
         runtime). Supported GPUs: {SUPPORTED_GPUS}.{}",
        if wine {
            " Under Wine/Proton the device comes from vkd3d-proton: check that vkd3d-proton and the Vulkan driver \
             are current."
        } else {
            ""
        }
    )
}

/// The step of [`create`] after the device was made that failed, if one did:
/// its queues, fences and event are no adapter's missing feature.
static SETUP_FAILED: Mutex<Option<&'static str>> = Mutex::new(None);

fn setup_failed() -> Option<&'static str> {
    *SETUP_FAILED.lock().unwrap_or_else(|e| e.into_inner())
}

/// `result` of setup step `what` of [`create`], remembered if it failed.
fn step<T>(what: &'static str, result: windows::core::Result<T>) -> windows::core::Result<T> {
    if result.is_err() {
        *SETUP_FAILED.lock().unwrap_or_else(|e| e.into_inner()) = Some(what);
    }
    result
}

/// The text a run stopped for a setup step that failed after the device was
/// made ([`step`]).
fn setup_refusal(what: &str, error: &str, code: i32) -> String {
    format!(
        "host device: the D3D12 device was made, but {what} failed ({error}, HRESULT {code:#010x}), so the \
         runtime stops here. This is no missing GPU feature: update the GPU driver and close other programs \
         using the GPU heavily; if it keeps happening, attach play.log to a report."
    )
}

#[cfg(test)]
#[test]
fn a_setup_failure_names_its_step_and_code_and_is_no_missing_feature() {
    let text = setup_refusal("creating the copy fence", "Not enough memory resources", 0x8007000E_u32 as i32);
    assert!(text.starts_with("host device: the D3D12 device was made, but creating the copy fence failed"));
    assert!(text.contains("HRESULT 0x8007000e"), "{text}");
    assert!(text.contains("no missing GPU feature"));
    assert!(!text.contains("D3D12Core.dll"));
    assert_eq!(step("x", Ok::<u8, windows::core::Error>(1)).ok(), Some(1));
}

#[cfg(test)]
#[test]
fn a_run_without_a_device_says_why_and_what_to_check() {
    let text = no_device_refusal("the host device has no D3D12 enhanced barriers", false);
    assert!(text.starts_with("host device: no usable D3D12 device (the host device has no D3D12 enhanced barriers)"));
    for needle in ["driver", "discrete GPU", "D3D12\\D3D12Core.dll", SUPPORTED_GPUS] {
        assert!(text.contains(needle), "{needle:?} missing from {text:?}");
    }
    assert!(!text.contains("vkd3d"));
    assert!(no_device_refusal("x", true).contains("vkd3d-proton"));
}

#[cfg(test)]
#[test]
fn only_a_device_without_ray_tracing_is_refused() {
    let none = Some(D3D12_RAYTRACING_TIER_NOT_SUPPORTED.0);
    assert_eq!(ray_queries(none, false), RayQueries::Refused);
    assert_eq!(ray_queries(none, true), RayQueries::AllowedWithout);
    for allow in [false, true] {
        assert_eq!(ray_queries(Some(D3D12_RAYTRACING_TIER_1_0.0), allow), RayQueries::Partial);
        assert_eq!(ray_queries(Some(D3D12_RAYTRACING_TIER_1_1.0), allow), RayQueries::Supported);
        assert_eq!(ray_queries(Some(D3D12_RAYTRACING_TIER_1_1.0 + 1), allow), RayQueries::Supported);
        assert_eq!(ray_queries(None, allow), RayQueries::Unknown);
    }
}

#[cfg(test)]
#[test]
fn the_refusal_names_the_tier_the_cards_and_the_way_round() {
    let native = ray_queries_refusal(D3D12_RAYTRACING_TIER_NOT_SUPPORTED.0, false);
    for part in ["DXR tier 0.0", "tier 1.1", "RX 5000", "PALMLINE_ALLOW_NO_RT=1", "not a lost device", SUPPORTED_GPUS] {
        assert!(native.contains(part), "{part:?} in {native}");
    }
    assert!(!native.contains("vkd3d"), "{native}");
    assert!(ray_queries_refusal(0, true).contains("nodxr"));
    assert!(ray_queries_partial(true).contains("nodxr") && !ray_queries_partial(false).contains("nodxr"));
}

#[cfg(test)]
#[test]
fn tiers_are_written_as_their_version() {
    assert_eq!(tier_text(D3D12_RAYTRACING_TIER_1_1.0), "1.1");
    assert_eq!(tier_text(D3D12_RAYTRACING_TIER_1_0.0), "1.0");
    assert_eq!(tier_text(0), "0.0");
}

/// Whether the host device's adapter shares the PC's memory (UMA: an integrated GPU), as
/// the device reported when it was made: false before that. Unlike [`is_uma_if_ready`],
/// readable while the host is still being made (the pipeline workers start then).
static HOST_UMA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`HOST_UMA`].
pub(crate) fn host_is_uma() -> bool {
    HOST_UMA.load(Ordering::Relaxed)
}

/// Whether a host device has already been created and reports UMA (never
/// initializes D3D12 prematurely).
pub(crate) fn is_uma_if_ready() -> bool {
    super::HOST.get().and_then(Option::as_ref).is_some_and(Host::is_uma)
}

/// Native driver blob compatibility for the adapter selected by D3D12.
pub(crate) fn windows_pipeline_identity(adapter: &IDXGIAdapter3, pix: bool) -> Option<WindowsIdentity> {
    // SAFETY: the live adapter fills a descriptor with value fields.
    let desc = unsafe { adapter.GetDesc1() }.ok()?;
    // The LUID addresses this adapter in the current boot. Windows returns a
    // device interface path, which identifies the instance across boots.
    let mut name = DISPLAYCONFIG_ADAPTER_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
            size: size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32,
            adapterId: desc.AdapterLuid,
            id: 0,
        },
        ..Default::default()
    };
    // SAFETY: the header starts a writable packet of its declared size.
    let status = unsafe { DisplayConfigGetDeviceInfo((&raw mut name).cast()) };
    let display_path = (status == 0).then_some(name.adapterDevicePath.as_slice());
    let (identity_name, used_description) = adapter_identity_name(&desc, display_path);
    if used_description {
        tracing::debug!(
            status,
            "host adapter: using DXGI description for native pipeline identity"
        );
    }
    // SAFETY: DXGI accepts this IID to report the selected adapter's driver
    // package version, shared by its D3D9, D3D11 and D3D12 UMDs since WDDM 2.3.
    let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }
        .inspect_err(|error| tracing::debug!(%error, "host adapter: no driver package version"))
        .ok()? as u64;
    adapter_identity(&desc, &identity_name, driver, pix)
}

// A display-less adapter still has a stable DXGI description. Prefix it so
// it cannot collide with a display path; the identity also hashes its PCI IDs.
fn adapter_identity_name(
    desc: &DXGI_ADAPTER_DESC1,
    display_path: Option<&[u16]>,
) -> (Vec<u16>, bool) {
    if let Some(path) = display_path
        && let Some(end) = path.iter().position(|&unit| unit == 0).filter(|&end| end != 0)
    {
        return (path[..=end].to_vec(), false);
    }
    let mut name: Vec<u16> = "desc:".encode_utf16().collect();
    name.extend(
        desc.Description
            .iter()
            .copied()
            .take_while(|&unit| unit != 0),
    );
    name.push(0);
    (name, true)
}

fn adapter_identity(desc: &DXGI_ADAPTER_DESC1, name: &[u16], driver: u64, pix: bool) -> Option<WindowsIdentity> {
    if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32 != 0
        || desc.VendorId == 0
        || desc.DeviceId == 0
        || driver == 0
    {
        return None;
    }
    let end = name.iter().position(|&unit| unit == 0).filter(|&end| end != 0)?;
    let mut hash = blake3::Hasher::new();
    for id in [desc.VendorId, desc.DeviceId, desc.SubSysId, desc.Revision] {
        hash.update(&id.to_le_bytes());
    }
    for &unit in &name[..end] {
        let unit = u8::try_from(unit).map_or(unit, |ascii| u16::from(ascii.to_ascii_lowercase()));
        hash.update(&unit.to_le_bytes());
    }
    // (The runtime's key is set with it: `crate::pipeline::set_windows_identity`.)
    Some(WindowsIdentity { adapter: *hash.finalize().as_bytes(), driver, pix, runtime: 0 })
}

#[cfg(test)]
#[test]
fn windows_pipeline_identity_uses_device_instance_across_luid_changes() {
    let mut desc = DXGI_ADAPTER_DESC1 { VendorId: 1, DeviceId: 2, ..Default::default() };
    let a = adapter_identity(&desc, &[65, 0], 1, false).unwrap();
    desc.AdapterLuid.LowPart = 3;
    desc.AdapterLuid.HighPart = 4;
    let restarted = adapter_identity(&desc, &[65, 0], 1, false).unwrap();
    let recased = adapter_identity(&desc, &[97, 0], 1, false).unwrap();
    let other_adapter = adapter_identity(&desc, &[66, 0], 1, false).unwrap();
    assert_eq!(a.adapter, restarted.adapter);
    assert_eq!(a.adapter, recased.adapter);
    assert_ne!(a.adapter, other_adapter.adapter);
    assert!(adapter_identity(&desc, &[0], 1, false).is_none());
    assert!(adapter_identity(&desc, &[65], 1, false).is_none());
    assert!(adapter_identity(&desc, &[65, 0], 0, false).is_none());
}

#[cfg(test)]
#[test]
fn headless_adapters_are_named_by_their_description() {
    let mut desc = DXGI_ADAPTER_DESC1 {
        VendorId: 0x10de,
        DeviceId: 0x1f0b,
        ..Default::default()
    };
    desc.Description[..4].copy_from_slice(&[78, 86, 73, 0]);

    let (fallback, used_description) = adapter_identity_name(&desc, None);
    let expected: Vec<u16> = "desc:NVI".encode_utf16().chain([0]).collect();
    assert!(used_description);
    assert_eq!(fallback, expected);
    let (empty_path, used_description) = adapter_identity_name(&desc, Some(&[0, 0]));
    assert!(used_description);
    assert_eq!(empty_path, fallback);
    let (unterminated_path, used_description) = adapter_identity_name(&desc, Some(&[65]));
    assert!(used_description);
    assert_eq!(unterminated_path, fallback);
    let path = [65, 0];
    let (display_name, used_description) = adapter_identity_name(&desc, Some(&path));
    assert!(!used_description);
    assert_eq!(display_name, path);

    let identity = adapter_identity(&desc, &fallback, 1, false).unwrap();
    desc.AdapterLuid.LowPart = 3;
    desc.AdapterLuid.HighPart = 4;
    let (restarted_name, _) = adapter_identity_name(&desc, None);
    let restarted = adapter_identity(&desc, &restarted_name, 1, false).unwrap();
    assert_eq!(identity.adapter, restarted.adapter);

    desc.Description[0] = 110;
    let (recased_name, _) = adapter_identity_name(&desc, None);
    let recased = adapter_identity(&desc, &recased_name, 1, false).unwrap();
    assert_eq!(identity.adapter, recased.adapter);

    let other = DXGI_ADAPTER_DESC1 { VendorId: 0x10de, DeviceId: 0x1f02, ..desc };
    let (other_name, _) = adapter_identity_name(&other, None);
    let other_identity = adapter_identity(&other, &other_name, 1, false).unwrap();
    assert_ne!(identity.adapter, other_identity.adapter);
}

/// What `PALMLINE_HOST_NATIVE16` asks for: `None` when it is unset or not a word
/// the switches know.
pub fn native16_env_override() -> Option<bool> {
    palmline_core::switch::asked("PALMLINE_HOST_NATIVE16")
}

/// Whether translated programs may use native 16-bit operations. `checked` is
/// what [`probe_device_native16`] found, `None` where there is no device (the
/// offline translator), and only there does asking for them turn them on: a
/// device that rounds otherwise than the console would draw wrong.
pub(super) fn resolve_host_native16(checked: Option<bool>, asked: Option<bool>) -> bool {
    match (checked, asked) {
        (_, Some(false)) => false,
        (Some(passed), _) => passed,
        (None, asked) => asked == Some(true),
    }
}

/// Whether the startup native 16-bit device probe should run for these switches.
pub(super) fn should_probe_native16(asked: Option<bool>, opt_asked: bool) -> bool {
    opt_asked && asked != Some(false)
}

/// Gives the translator the answer of [`resolve_host_native16`] and returns it.
pub fn apply_host_native16(checked: Option<bool>, asked: Option<bool>) -> bool {
    let on = resolve_host_native16(checked, asked);
    if asked == Some(true) && !on && palmline_shader::emit::native_f16_asked() {
        tracing::warn!(
            "native 16-bit translation: PALMLINE_HOST_NATIVE16=1 ignored, the host device did not pass the check"
        );
    }
    palmline_shader::emit::set_host_native16(on);
    on
}

/// Whether `device` has native 16-bit shader operations and they give the
/// console's results. The capability bit alone promises neither a rounding nor
/// a fused multiply-add, so a small compute dispatch checks both
/// (`palmline_shader::emit::fp16_probe`), on `queue` if there is an idle one. Not
/// run where `PALMLINE_HOST_NATIVE16` is off or `PALMLINE_SHADER_OPT` lacks bit 1024.
pub fn probe_device_native16(
    device: &ID3D12Device,
    queue: Option<&ID3D12CommandQueue>,
    asked: Option<bool>,
) -> bool {
    if asked == Some(false) {
        tracing::info!("native 16-bit translation: off (PALMLINE_HOST_NATIVE16), check not run");
        return false;
    }
    if !should_probe_native16(asked, palmline_shader::emit::native_f16_asked()) {
        tracing::info!("native 16-bit translation: off (PALMLINE_SHADER_OPT lacks 1024), check not run");
        return false;
    }
    if native_16bit_supported(device) != Some(true) {
        tracing::info!("native 16-bit translation: off, the host device does not report 16-bit operations");
        return false;
    }
    let started = std::time::Instant::now();
    let checked = palmline_shader::emit::fp16_probe::check(device, queue);
    let ms = started.elapsed().as_secs_f32() * 1000.0;
    match checked {
        Ok(()) => {
            tracing::info!("native 16-bit translation: on, the host device passed the check ({ms:.1} ms)");
            true
        }
        Err(why) => {
            tracing::info!("native 16-bit translation: off, the host device failed the check ({ms:.1} ms): {why}");
            false
        }
    }
}

pub(super) fn create() -> windows::core::Result<Host> {
    // Before the device: vkd3d-proton reads its options when it is made.
    crate::pipeline::prepare_host();
    // And PIX's capture libraries hook its making.
    crate::pix::load();
    // And NVIDIA's Aftermath takes no device made before it was enabled.
    #[cfg(feature = "aftermath")]
    crate::aftermath::enable();
    // SAFETY: plain D3D12 object creation with valid descriptions.
    unsafe {
        // The debug layer under its switch, in every build: a fault that
        // shows only at a release build's frame times is looked for there.
        let debug = d3d12_debug_on();
        if debug {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => match &layer {
                    Some(l) => {
                        l.EnableDebugLayer();
                        tracing::info!("D3D12 debug layer: on (PALMLINE_D3D12_DEBUG)");
                    }
                    None => tracing::warn!(
                        "D3D12 debug layer: not available, no interface (PALMLINE_D3D12_DEBUG)"
                    ),
                },
                Err(e) => tracing::warn!(error = %e, "D3D12 debug layer: not available (PALMLINE_D3D12_DEBUG)"),
            }
            // GPU-based validation (`PALMLINE_D3D12_GBV`): out-of-range
            // descriptor heap indices and the like become messages naming
            // the command instead of page faults. Without state tracking
            // (directly indexed textures are not transitioned).
            if d3d12_gbv_on()
                && let Some(l) = &layer
            {
                if let Ok(d1) = l.cast::<ID3D12Debug1>() {
                    d1.SetEnableGPUBasedValidation(true);
                    tracing::info!("D3D12 debug layer: GPU-based validation on (PALMLINE_D3D12_GBV)");
                } else {
                    tracing::warn!(
                        "D3D12 debug layer: GPU-based validation not available (PALMLINE_D3D12_GBV)"
                    );
                }
                if let Ok(d2) = l.cast::<ID3D12Debug2>() {
                    d2.SetGPUBasedValidationFlags(
                        D3D12_GPU_BASED_VALIDATION_FLAGS_DISABLE_STATE_TRACKING,
                    );
                }
            }
        }
        // Device-removed data (the command that faulted, the faulting
        // address), read when the device is removed. With
        // `PALMLINE_D3D12_DRED=hw` the faulting address only: no
        // breadcrumbs, whose recording changes the lists' timing.
        if dred_any() {
            let mut dred: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            if D3D12GetDebugInterface(&mut dred).is_ok()
                && let Some(dred) = dred
            {
                if dred_on() {
                    dred.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                }
                dred.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                if dred_on() {
                    tracing::info!("device-removed data on (PALMLINE_D3D12_DRED): breadcrumbs and page faults");
                } else {
                    tracing::info!("device-removed data on (PALMLINE_D3D12_DRED=hw): page faults only");
                }
            } else {
                tracing::warn!("device-removed data asked (PALMLINE_D3D12_DRED) but this D3D12 gave no settings for it");
            }
        }
        // The indirect clamp's diagnostic switches, read (and named) once.
        let _ = crate::indirect::clamp_switches();
        // Streamline, only on explicit opt-in (`PALMLINE_FG_BACKEND=streamline`):
        // loaded before the device. Unset, nothing of it is loaded or run.
        if crate::slfg::backend_streamline() {
            crate::slfg::init();
        }
        tracing::info!(build = build_name(), "Palmline: palmline build {}", build_name());
        let native = !on_wine();
        // Under Wine, vkd3d-proton's dxil-spirv reads the translated code: one
        // return block, as DXC writes it (a loop with a returning exit plus
        // another exit is what older dxil-spirv wrote invalid SPIR-V for).
        palmline_shader::emit::set_single_return(!native);
        // PIX can also launch this process with the GPU capturer already loaded.
        let pix = native
            && (crate::pix::capturing() || GetModuleHandleW(w!("WinPixGpuCapturer.dll")).is_ok());
        if pix || (native && GetModuleHandleW(w!("WinPixTimingCapturer.dll")).is_ok()) {
            crate::pix::mark_attached();
        }
        let device = create_host_device()?;
        // Before anything else has a static sampler.
        crate::pipeline::samplers::prime(&device);
        crate::tdr::log();
        #[cfg(feature = "aftermath")]
        crate::aftermath::initialize(&device);
        // The runtime's background work (the driver compiling shaders again
        // on the "D3D Background Thread"s, for minutes after pipelines were
        // made or loaded) is left as it is: while those threads ran, the
        // same shot took 1,000-1,200 ms a frame, and 830-950 ms from the
        // moment they stopped (one run), but whether
        // the card is slower with the shaders it then keeps is not known.
        // PALMLINE_D3D12_BACKGROUND_OFF=1 asks the device for none, for an
        // A/B test ([`background_off`]).
        background_off(&device);
        // the widest wave the GPU runs: 32 (NVIDIA) gets console wave64 compute programs whose
        // cross-lane code stays in 32-lane halves translated for waves of 32
        let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut o1).cast(), size_of_val(&o1) as u32)
            .is_ok()
        {
            let effective_wave = wave_override(
                std::env::var("PALMLINE_HOST_MAX_WAVE").ok().as_deref(),
                std::env::var("PALMLINE_HOST_WAVE").ok().as_deref(),
                o1.WaveLaneCountMin,
                o1.WaveLaneCountMax,
            );
            tracing::info!(
                min = o1.WaveLaneCountMin,
                max = o1.WaveLaneCountMax,
                effective = effective_wave,
                "host device: wave lanes"
            );
            palmline_shader::emit::set_host_max_wave(effective_wave);
        }
        // Inline ray queries (ray-tracing tier 1.1), or the title's walks run and every ray
        // misses (`crate::rt::inline_rt`): known before any program is translated.
        palmline_shader::emit::set_host_inline_rt(crate::rt::inline_rt(&device));
        // No `SV_Barycentrics` (GTX 10 series, RDNA 1 under Windows): pixel programs read
        // inputs of ours in their place, which a geometry stage writes
        // (`palmline_shader::emit::barycentric_gs`). `PALMLINE_EMULATE_BARYCENTRICS=1` or `0`
        // decides instead (1 on a card with barycentrics compares the two paths).
        let barycentrics = barycentrics_supported(&device);
        let emulate = barycentrics_emulation(barycentrics, barycentrics_switch());
        tracing::info!(supported = ?barycentrics, emulated = emulate, "host device: barycentrics");
        palmline_shader::emit::set_emulate_barycentrics(emulate);
        let messages = debug
            .then(|| device.cast::<ID3D12InfoQueue>().ok())
            .flatten();
        // With Streamline's frame generation the direct queue is made through
        // its device proxy (the native queue behind it is ours to submit on).
        let queue: ID3D12CommandQueue = match crate::slfg::device_made(&device) {
            Some(queue) => queue,
            None => step(
                "creating the direct queue",
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                }),
            )?,
        };
        let compute: ID3D12CommandQueue = step(
            "creating the compute queue",
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: crate::queues::COMPUTE_TYPE,
                ..Default::default()
            }),
        )?;
        let fence: ID3D12Fence = step("creating the direct fence", device.CreateFence(0, D3D12_FENCE_FLAG_NONE))?;
        let graphics_queues = crate::vkqueue::graphics_queues(&device, &queue);
        let compute_fence: ID3D12Fence =
            step("creating the compute fence", device.CreateFence(0, D3D12_FENCE_FLAG_NONE))?;
        let copy_queue: ID3D12CommandQueue = step(
            "creating the copy queue",
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COPY,
                ..Default::default()
            }),
        )?;
        let copy_fence: ID3D12Fence = step("creating the copy fence", device.CreateFence(0, D3D12_FENCE_FLAG_NONE))?;
        let tiles_fence: ID3D12Fence = step("creating the tiles fence", device.CreateFence(0, D3D12_FENCE_FLAG_NONE))?;
        let event = step("creating the fence event", CreateEventW(None, false, false, None))?;
        let rtv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
        let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter3>(device.GetAdapterLuid()))
            .ok();
        // The card maker, for the translator switches that default by it (the
        // colour scrub and clamp and the mesh programs' exact counts, on for
        // Intel), before the first translation.
        let desc = adapter.as_ref().and_then(|a| a.GetDesc1().ok());
        let vendor = desc.as_ref().map_or(0, |d| d.VendorId);
        palmline_shader::emit::set_host_vendor(vendor);
        log_colour_switches(vendor);
        // The vendor of the adapter the device is on, by the device's own LUID: the same on
        // every path the device is made by (an adapter picked, or the default one).
        super::record_host_vendor(vendor);
        super::INTEL_XE_HPG.store(desc.as_ref().is_some_and(|d| super::is_xe_hpg_device(d.VendorId, d.DeviceId)), Ordering::Relaxed);
        super::INTEL_BATTLEMAGE.store(
            !on_wine() && desc.as_ref().is_some_and(|d| super::is_battlemage_device(d.VendorId, d.DeviceId)),
            Ordering::Relaxed,
        );
        tracing::info!(
            vendor = format_args!("{vendor:#06x}"),
            is_intel = super::is_intel(),
            intel_vendor = super::is_intel_vendor(),
            xe_hpg = super::is_intel_xe_hpg(),
            wine = !native,
            "host device: adapter vendor"
        );
        // The runtime's background shader work (the driver compiling shaders again on the "D3D
        // Background Thread"s for minutes after pipelines were made): off on an Intel card under
        // Windows unless `PALMLINE_D3D12_BACKGROUND=1`, and on any card with `PALMLINE_D3D12_BACKGROUND=0`.
        // On an A750 the compiler it drives grew the process by gigabytes a minute and crashed with
        // "internal compiler error", which removes the device.
        if super::background_work_off(std::env::var("PALMLINE_D3D12_BACKGROUND").ok().as_deref(), super::is_intel())
            && let Ok(device6) = device.cast::<ID3D12Device6>()
        {
            let set = device6.SetBackgroundProcessingMode(
                D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                None,
                None,
            );
            tracing::info!(ok = set.is_ok(), "host device: the runtime's background shader work is off (PALMLINE_D3D12_BACKGROUND)");
        }
        // `PALMLINE_HOST_FLOAT` acts on NVIDIA only (`host_float_bits`).
        if palmline_shader::emit::host_nvidia() && palmline_shader::emit::host_float_bits() != 0 {
            tracing::info!(
                bits = palmline_shader::emit::host_float_bits(),
                "NVIDIA float forms enabled (PALMLINE_HOST_FLOAT: FMax/FMin, med3 clamp, legacy_mul)"
            );
        }
        // larp's AMD workarounds (BVH fences, first-lane heap indices, coherent views, killed
        // pixels leaving at the kill): on an AMD card only.
        let is_amd = desc.as_ref().is_some_and(desc_amd);
        palmline_shader::emit::set_host_amd(is_amd);
        super::record_host_amd(is_amd);
        if !is_amd && vendor == 0x1002 {
            tracing::info!(
                "host device: the adapter reports AMD's vendor id but names another maker's card (DXVK hides it); the AMD workarounds stay off"
            );
        }
        // AMD RDNA 2, by what its driver lacks: byte offset views
        // (`D3D12_OPTIONS22.CreateByteOffsetViewsSupported`, see `crate::byteviews`);
        // iceboerg00/larp-amd 39da78c.
        let rdna2 = is_amd && {
            let mut options = [0i32; 4];
            device
                .CheckFeatureSupport(D3D12_FEATURE(65), options.as_mut_ptr().cast(), size_of_val(&options) as u32)
                .is_err()
                || options[1] == 0
        };
        palmline_shader::emit::set_host_rdna2(rdna2);
        // Windows AMD RDNA 1 (no native `SV_Barycentrics`): pixel shaders keep the
        // console's waterfall loops (`PALMLINE_PS_KEEP_WATERFALL`).
        let ps_keep_waterfall_default =
            ps_keep_waterfall_default_for(is_amd, on_wine(), barycentrics_supported(&device) == Some(false));
        palmline_shader::emit::set_ps_keep_waterfall_default(ps_keep_waterfall_default);
        if palmline_shader::emit::ps_keep_waterfall_enabled() {
            tracing::info!(
                default = ps_keep_waterfall_default,
                "shader translation: pixel shaders keep the console's waterfall loops (PALMLINE_PS_KEEP_WATERFALL)"
            );
        }
        if is_amd {
            tracing::info!(
                bvh_fences = palmline_shader::emit::bvh_fences_enabled(),
                heap_first_lane = palmline_shader::emit::heap_first_lane_enabled(),
                rt_hit_guard = palmline_shader::emit::rt_hit_guard(),
                repeated_tests = palmline_shader::emit::repeated_tests(),
                amd_split_joins = palmline_shader::emit::amd_split_joins(),
                plain_branches = palmline_shader::emit::plain_branches(),
                texture_sizes = palmline_shader::emit::amd_texture_sizes(),
                rdna2,
                heap_nonuniform = ?palmline_shader::emit::heap_nonuniform_programs()
                    .iter()
                    .map(|h| format!("{h:016x}"))
                    .collect::<Vec<_>>(),
                "host device: AMD GPU detected (AMD workarounds active; NVIDIA unaffected)"
            );
        }
        if let Some(programs) = palmline_shader::emit::no_live_quads_key() {
            tracing::info!(
                programs,
                "shader translation: killed pixels leave at the kill, not with their quad (PALMLINE_NO_LIVE_QUADS; 0 turns it off)"
            );
        }
        let unread = palmline_shader::emit::no_live_quads_unread();
        if !unread.is_empty() {
            tracing::warn!(
                ?unread,
                "PALMLINE_NO_LIVE_QUADS: entries that are no 16-digit shader hash (nor all); the value is read as unset unless all is in it"
            );
        }
        if let Some(programs) = palmline_shader::emit::kills_go_on_key() {
            tracing::info!(
                programs,
                hang_guard = palmline_shader::emit::amd_hang_guard(),
                "shader translation: killed pixels go on past the kill until the export, keeping their quad partners (PALMLINE_KILLS_GO_ON; 0 turns it off)"
            );
        }
        if let Some(programs) = palmline_shader::emit::kills_go_on_elsewhere() {
            tracing::warn!(programs, "PALMLINE_KILLS_GO_ON: not applied: it is for AMD cards, and this host is not one");
        }
        let unread = palmline_shader::emit::kills_go_on_unread();
        if !unread.is_empty() {
            tracing::warn!(
                ?unread,
                "PALMLINE_KILLS_GO_ON: entries that are no 16-digit shader hash (nor all, nor 0); the value is read as unset unless all is in it"
            );
        }
        if palmline_shader::emit::unused_barycentrics_dropped() {
            tracing::info!(
                "shader translation: pixel programs leave out the SV_Barycentrics no code reads (PALMLINE_UNUSED_BARYCENTRICS; 0 keeps them)"
            );
        }
        if native {
            set_windows_identity(adapter.as_ref().and_then(|adapter| windows_pipeline_identity(adapter, pix)));
        }
        let (uma, cache_coherent_uma, uma_source) = {
            let mut arch1 = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
            let (mut is_uma, coherent, mut source) = if device
                .CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut arch1).cast(), size_of_val(&arch1) as u32)
                .is_ok()
            {
                (Some(arch1.UMA.as_bool()), arch1.CacheCoherentUMA.as_bool(), "d3d12-arch1")
            } else {
                let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE::default();
                if device
                    .CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE, (&raw mut arch).cast(), size_of_val(&arch) as u32)
                    .is_ok()
                {
                    (Some(arch.UMA.as_bool()), arch.CacheCoherentUMA.as_bool(), "d3d12-arch")
                } else {
                    (None, false, "unknown")
                }
            };
            match palmline_core::switch::asked("PALMLINE_UMA") {
                Some(asked) => {
                    is_uma = Some(asked);
                    source = "env";
                }
                _ if is_uma != Some(true) && on_wine() => {
                    // vkd3d-proton exposes AMD/Intel APUs as discrete-like VRAM carveout + GTT;
                    // identify integrated APUs via DXGI adapter memory sizes.
                    if let Some(desc) = adapter.as_ref().and_then(|a| a.GetDesc1().ok()) {
                        let vram = desc.DedicatedVideoMemory as u64;
                        let shared = desc.SharedSystemMemory as u64;
                        if wine_apu_guess(desc.VendorId, vram, shared) {
                            is_uma = Some(true);
                            source = "wine-dxgi-apu";
                            static SAID: std::sync::Once = std::sync::Once::new();
                            SAID.call_once(|| {
                                tracing::warn!(
                                    "host device: UMA guessed from Wine DXGI figures (source=wine-dxgi-apu); \
                                     if this is a discrete card, set PALMLINE_UMA=0 (said once)"
                                );
                            });
                        }
                    }
                }
                _ => {}
            }
            (is_uma, coherent, source)
        };
        tracing::info!(
            uma = uma.unwrap_or(false),
            cache_coherent_uma,
            source = uma_source,
            "host device: memory architecture"
        );
        HOST_UMA.store(uma.unwrap_or(false), Ordering::Relaxed);
        // The card's kind for the Arc guards (`crate::arc`), which say which are on: with its
        // memory known, as an Arc card without GPU_UPLOAD heaps takes other defaults.
        let gpu_upload = {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            device
                .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, (&raw mut options).cast(), size_of_val(&options) as u32)
                .is_ok()
                && options.GPUUploadHeapSupported.as_bool()
        };
        crate::arc::set_card(
            vendor,
            &desc.as_ref().map(adapter_name).unwrap_or_default(),
            crate::arc::Memory { gpu_upload, uma: uma.unwrap_or(false) },
        );
        say_card(adapter.as_ref());
        // Proprietary NVIDIA workarounds: by the DXGI vendor natively, by the Vulkan driver's
        // identity under Wine (NVK reports NVIDIA's vendor id too).
        let driver_id = if on_wine() && vendor == 0x10de {
            match crate::vkqueue::driver_id(&device) {
                Ok(id) => Some(id),
                Err(error) => {
                    tracing::info!(
                        %error,
                        "host device: Vulkan driver identity unavailable; proprietary NVIDIA workarounds stay off"
                    );
                    None
                }
            }
        } else {
            None
        };
        let nvidia_driver = super::nvidia_driver_for_host(on_wine(), (vendor != 0).then_some(vendor), driver_id);
        tracing::info!(
            vendor_id = format_args!("{vendor:#06x}"),
            vulkan_driver_id = ?driver_id,
            nvidia_driver,
            "host device: NVIDIA driver identity"
        );
        tracing::info!("host device: D3D12 device made");
        // No other thread submits before this host is published: the grey
        // stand-in is made now, so its first use never holds up a frame.
        let neutral = OnceLock::new();
        if super::neutral::grey_stand_in_wanted() {
            match super::neutral::make_neutral_texture(&device, &queue) {
                Ok(texture) => {
                    let _ = neutral.set(texture);
                    tracing::info!("host device: grey stand-in for waiting textures made (PALMLINE_GREY_STAND_IN=0 keeps zeros)");
                }
                Err(error) => tracing::warn!(
                    %error,
                    "host device: grey stand-in for waiting textures not made; their views read zeros"
                ),
            }
        }
        let mut host = Host {
            device,
            queues: [queue, compute],
            fences: [fence, compute_fence],
            submitted: Mutex::new([0; 2]),
            graphics_turn: GraphicsTurn::default(),
            warm_pipeline_release: WarmPipelineRelease(None),
            signalled: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
            waited: Mutex::new([0; 2]),
            ordered: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
            sends_made: std::sync::atomic::AtomicBool::new(false),
            sends_at: std::sync::atomic::AtomicU64::new(0),
            copy_queue,
            copy_fence,
            copy_sent: std::sync::atomic::AtomicU64::new(0),
            copy_waited: Mutex::new([0; 2]),
            tiles_fence,
            tiles_sent: std::sync::atomic::AtomicU64::new(0),
            tiles_waited: std::sync::atomic::AtomicU64::new(0),
            event,
            rtv_size,
            messages,
            presenter: Mutex::new(None),
            pix_queue_events: [Mutex::default(), Mutex::default()],
            adapter,
            nvidia_driver,
            uma,
            cache_coherent_uma,
            neutral,
            graphics_queues,
        };
        host.warm_pipeline_release = WarmPipelineRelease::for_driver(host.nvidia_driver_version());
        if host.warm_pipeline_release.0.is_some() {
            tracing::info!("host device: NVIDIA 610.74, a warm pipeline nobody asked for is let go between presents");
        }
        Ok(host)
    }
}

/// One line at the start: whether the colour scrub (`PALMLINE_NAN_SCRUB`) and
/// the HDR clamp (`PALMLINE_HDR_CLAMP`) are on, and whether their variable or
/// the card maker (`vendor`, on for Intel) says so.
fn log_colour_switches(vendor: u32) {
    use palmline_shader::emit::{SwitchFrom, hdr_clamp_from, nan_scrub_from};
    let say = |(on, from): (bool, SwitchFrom)| match (on, from) {
        (true, SwitchFrom::Variable) => "on (its variable)",
        (false, SwitchFrom::Variable) => "off (its variable)",
        (true, SwitchFrom::Vendor) => "on (Intel adapter default)",
        (false, SwitchFrom::Vendor) => "off (default for this card maker)",
    };
    tracing::info!(
        vendor = format_args!("{vendor:#06x}"),
        "shader colour guards: PALMLINE_NAN_SCRUB {}, PALMLINE_HDR_CLAMP {}",
        say(nan_scrub_from()),
        say(hdr_clamp_from())
    );
}

/// An adapter's name as DXGI gives it (its description, to the first nul).
fn adapter_name(d: &DXGI_ADAPTER_DESC1) -> String {
    let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
    String::from_utf16_lossy(&d.Description[..end])
}

/// The host device: on the card [`super::adapter::chosen`] takes (the one
/// `PALMLINE_D3D12_ADAPTER` names, else the strongest), and should a device
/// not be made on it after all, on the next of its order; with no card that
/// can be the host's, on Windows' default card, which then says why not.
/// The NVIDIA architecture and the card maker follow the device's card.
unsafe fn create_host_device() -> windows::core::Result<ID3D12Device> {
    let mut last_err: Option<windows::core::Error> = None;
    if let Some(choice) = super::adapter::chosen() {
        for &at in &choice.order {
            let card = &choice.seen[at];
            // SAFETY: as in `device_on`.
            match unsafe { device_on(card.luid()) } {
                Ok(dev) => {
                    super::record_host_vendor(card.vendor);
                    crate::mfg::set_device_adapter(card.luid());
                    // (This line's form is read by tools/measure and named in the docs.)
                    tracing::info!(
                        adapter = %card.name,
                        vendor = format_args!("{:#06x}", card.vendor),
                        is_intel = super::intel_for(card.vendor, on_wine()).0,
                        vram_mb = card.dedicated_mb,
                        "host device: selected high-performance adapter"
                    );
                    return Ok(dev);
                }
                Err(e) => {
                    tracing::warn!(
                        "host device: no device on {} after all ({}); the next card of the order",
                        card.name,
                        super::adapter::refusal(&e)
                    );
                    last_err = Some(windows::core::Error::new(e.code(), format!("{}: {}", card.name, super::adapter::refusal(&e))));
                }
            }
        }
    }
    // No card could be chosen, or none made a device after all: Windows' default card, whose
    // refusal is then said with every card's (the error ends the run: `stop_without_device`).
    let with_cards = |e: windows::core::Error| match super::adapter::seen_said() {
        Some(seen) => windows::core::Error::new(e.code(), format!("{}; cards seen: {seen}", super::adapter::refusal(&e))),
        None => e,
    };
    let mut device: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.map_err(|e| with_cards(last_err.clone().unwrap_or(e)))?;
    let device = device.ok_or_else(|| with_cards(last_err.clone().unwrap_or_else(windows::core::Error::empty)))?;
    enhanced_barriers(&device).map_err(|e| with_cards(last_err.unwrap_or(e)))?;
    // SAFETY: live D3D12 device.
    crate::mfg::set_device_adapter(unsafe { device.GetAdapterLuid() });
    // (The default adapter: its vendor is asked by the device's LUID where the host is made,
    // `record_host_vendor` there, as for an adapter picked above.)
    tracing::info!("host device: default adapter (none picked by GPU preference)");
    Ok(device)
}

/// A host device on the card of `luid`: feature level 12_0 and enhanced
/// barriers ([`enhanced_barriers`]).
unsafe fn device_on(luid: windows::Win32::Foundation::LUID) -> windows::core::Result<ID3D12Device> {
    // SAFETY: plain factory and adapter queries and device creation.
    unsafe {
        let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?.EnumAdapterByLuid::<IDXGIAdapter1>(luid)?;
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device = device.ok_or_else(windows::core::Error::empty)?;
        enhanced_barriers(&device)?;
        Ok(device)
    }
}


/// What the host device must have for the layer's barriers: D3D12 enhanced
/// barriers (`D3D12_OPTIONS12.EnhancedBarriersSupported`), and its lists as
/// `ID3D12GraphicsCommandList7`, whose `Barrier` records them. The title's
/// barrier groups and the layer's own waits go to the host as enhanced
/// barriers (`crate::barriers`), and a title texture's host texture is
/// made in the layout the title names, which `ID3D12Device10` takes. The
/// error names the missing one; a device without it is no host device.
pub(super) fn enhanced_barriers(device: &ID3D12Device) -> windows::core::Result<()> {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    // SAFETY: writes `options` of the given size.
    let ok = unsafe {
        device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS12, (&raw mut options).cast(), size_of_val(&options) as u32)
            .is_ok()
    };
    if !ok || !options.EnhancedBarriersSupported.as_bool() {
        return Err(windows::core::Error::new(
            DXGI_ERROR_UNSUPPORTED,
            "the host device has no D3D12 enhanced barriers (D3D12_OPTIONS12.EnhancedBarriersSupported), which \
             the layer requires",
        ));
    }
    device.cast::<ID3D12Device10>().map_err(|e| {
        windows::core::Error::new(
            e.code(),
            "the host device is no ID3D12Device10 (D3D12 enhanced barriers: a texture made in a layout), which the \
             layer requires",
        )
    })?;
    crate::allocators::closed_list(crate::allocators::DIRECT, device)?
        .cast::<ID3D12GraphicsCommandList7>()
        .map(drop)
        .map_err(|e| {
            windows::core::Error::new(
                e.code(),
                "the host device's command lists are no ID3D12GraphicsCommandList7 (D3D12 enhanced barriers), \
                 which the layer requires",
            )
        })
}

impl Host {
    /// Whether the host runs mesh shaders at shader model 6.6 (translated
    /// mesh shaders need both); logged once.
    pub(crate) fn mesh_shaders(&self) -> bool {
        static MESH: OnceLock<bool> = OnceLock::new();
        *MESH.get_or_init(|| {
            let mesh = mesh_shaders_supported(&self.device).unwrap_or(false);
            tracing::info!(supported = mesh, "host device: mesh shaders");
            mesh
        })
    }

    /// The host device as `ID3D12Device10` if it reports relaxed format
    /// casting (`D3D12_OPTIONS12.RelaxedFormatCastingSupported`): what makes
    /// a texture castable to formats outside its family
    /// (`crate::formatviews`); with the answer and whether the device has
    /// that interface. Asked once.
    pub(crate) fn format_casting(&self) -> (Option<&'static ID3D12Device10>, bool, bool) {
        static CASTING: OnceLock<(Option<ID3D12Device10>, bool, bool)> = OnceLock::new();
        let (device, relaxed, device10) = CASTING.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
            // SAFETY: writes `options` of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS12,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
            };
            let relaxed = ok && options.RelaxedFormatCastingSupported.as_bool();
            let device = self.device.cast::<ID3D12Device10>().ok();
            let device10 = device.is_some();
            (device.filter(|_| relaxed), relaxed, device10)
        });
        (device.as_ref(), *relaxed, *device10)
    }

    /// The host device as `ID3D12Device10`, whose creation calls take a
    /// texture's first layout (`crate::resource` `host_texture`).
    pub(crate) fn device10(&self) -> Option<&'static ID3D12Device10> {
        static DEVICE: OnceLock<Option<ID3D12Device10>> = OnceLock::new();
        DEVICE.get_or_init(|| self.device.cast().ok()).as_ref()
    }

    /// Whether the host GPU supports the depth bounds test; logged once.
    pub(crate) fn depth_bounds(&self) -> bool {
        static BOUNDS: OnceLock<bool> = OnceLock::new();
        *BOUNDS.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
            // SAFETY: writes `options` of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS2,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
            };
            let supported = ok && options.DepthBoundsTestSupported.as_bool();
            tracing::info!(supported, "host device: depth bounds test");
            supported
        })
    }

    /// The card's memory as the system accounts it to this process, in
    /// bytes: the budget and the use of the card's own memory, then of the
    /// PC's memory shared with the card (where the system moves what does
    /// not fit on the card).
    pub(crate) fn video_memory(&self) -> Option<[u64; 4]> {
        let adapter = self.adapter.as_ref()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries that fill our structures.
        unsafe {
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .ok()?;
        }
        // The card's budget moved by 256 MB or more since the last look:
        // said at once, with what was in use at the last look, so the log
        // has the moment. (It fell from 11,242 MB to some 10,300 MB with
        // the first world frame in seven runs, and the memory line,
        // seconds later, was the first to show it, with nothing reserved
        // and the swap chain made once, at the start. A small card now
        // reserves its memory, `crate::cardmem` `reserve_look`.)
        static LAST: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
        let now = [own.Budget, own.CurrentUsage, shared.CurrentUsage];
        let last = [0, 1, 2].map(|i| LAST[i].swap(now[i], Ordering::Relaxed));
        if last[0] != 0 && last[0].abs_diff(own.Budget) >= (256u64 << 20) {
            tracing::info!(
                "card memory: the system changed its budget from {} MB to {} MB (frame {}); at the last look {} MB of \
                 the card's and {} MB of the PC's shared memory were in use",
                last[0] >> 20,
                own.Budget >> 20,
                crate::frame::current(),
                last[1] >> 20,
                last[2] >> 20
            );
            self.log_video_memory("right after that change");
        }
        Some([own.Budget, own.CurrentUsage, shared.Budget, shared.CurrentUsage])
    }

    /// The host GPU adapter's name, as the driver gives it.
    pub(crate) fn card_name(&self) -> Option<String> {
        let d = self.adapter.as_ref().and_then(|a| unsafe { a.GetDesc1() }.ok())?;
        let name = String::from_utf16_lossy(&d.Description);
        Some(name.trim_end_matches('\0').trim().to_owned())
    }

    /// How many Vulkan queues vkd3d-proton has in the family the graphics
    /// queue runs on, and from where, read once when the device was made
    /// ([`crate::vkqueue::graphics_queues`]); an error says why it is not
    /// known (always on a native D3D12 driver).
    pub(crate) fn graphics_queues(&self) -> Result<crate::vkqueue::GraphicsQueues, &str> {
        self.graphics_queues
            .as_ref()
            .copied()
            .map_err(String::as_str)
    }

    /// Dedicated video memory in bytes, or 0 if unavailable. On UMA this
    /// can be just a reservation. Unlike [`Self::video_memory`]'s
    /// budget this does not move with other processes or `--card-budget`.
    pub(crate) fn adapter_memory(&self) -> u64 {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .map_or(0, |d| d.DedicatedVideoMemory as u64)
    }

    /// Whether the host GPU adapter is an AMD GPU ([`desc_amd`]).
    pub(crate) fn is_amd(&self) -> bool {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .is_some_and(|d| desc_amd(&d))
    }

    /// The host adapter's PCI vendor and device id, if the adapter can say.
    pub(crate) fn adapter_ids(&self) -> Option<(u32, u32)> {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .map(|d| (d.VendorId, d.DeviceId))
    }

    /// Whether the host device reports a Unified Memory Architecture (APU / integrated GPU).
    pub(crate) fn is_uma(&self) -> bool {
        self.uma.unwrap_or(false)
    }

    /// The resolved host policy, preserving an unknown architecture for the pager.
    pub(crate) fn uma_classification(&self) -> Option<bool> {
        self.uma
    }

    /// Whether the host UMA device supports cache-coherent CPU/GPU access.
    #[allow(dead_code)]
    pub(crate) fn is_cache_coherent_uma(&self) -> bool {
        self.cache_coherent_uma
    }

    /// Whether the host uses NVIDIA's proprietary driver and reports dedicated video memory.
    pub(crate) fn is_discrete_nvidia(&self) -> bool {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .is_some_and(|d| self.nvidia_driver && d.DedicatedVideoMemory > 0)
    }

    /// Whether the active adapter is a native Windows NVIDIA Blackwell GPU
    /// (used to scope `#249`'s `ptxas` OOM workaround away from Ada/Ampere `#1201`).
    pub(crate) fn is_nvidia_blackwell(&self) -> bool {
        static BLACKWELL: OnceLock<bool> = OnceLock::new();
        *BLACKWELL.get_or_init(|| {
            if on_wine() {
                return false;
            }
            let Some(adapter) = self.adapter.as_ref() else {
                return false;
            };
            // SAFETY: plain DXGI descriptor query on live adapter.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                return false;
            };
            if desc.VendorId != 0x10de {
                return false;
            }
            let len = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..len]);
            is_nvidia_blackwell_description(&name)
        })
    }

    /// Converts the UMD version returned by DXGI to NVIDIA's public driver version.
    pub(super) fn nvidia_driver_version_from_umd(umd: u64) -> u32 {
        let build = ((umd >> 16) & 0xffff) as u32;
        let revision = (umd & 0xffff) as u32;
        (build % 10) * 10_000 + revision
    }

    /// NVIDIA display driver version (e.g. `61664` for `616.64`) on native
    /// Windows (`VendorId == 0x10de` and `!on_wine()`), via `IDXGIAdapter::CheckInterfaceSupport`.
    pub(crate) fn nvidia_driver_version(&self) -> Option<u32> {
        static VERSION: OnceLock<Option<u32>> = OnceLock::new();
        *VERSION.get_or_init(|| {
            if on_wine() {
                return None;
            }
            let adapter = self.adapter.as_ref()?;
            // SAFETY: plain DXGI descriptor query on live adapter.
            let desc = unsafe { adapter.GetDesc1() }.ok()?;
            if desc.VendorId != 0x10de {
                return None;
            }
            // SAFETY: queries the UMD version for IDXGIDevice on this adapter.
            let umd = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
            Some(Self::nvidia_driver_version_from_umd(umd))
        })
    }

    /// Both of the system's memory groups for this process, in bytes: for
    /// the card's own memory and then for the PC's memory shared with the
    /// card, the budget, the use, what could still be reserved and what
    /// is reserved (on a small card, `crate::cardmem` `reserve_look`).
    pub(crate) fn video_memory_groups(&self) -> Option<[[u64; 4]; 2]> {
        let adapter = self.adapter.as_ref()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries that fill our structures.
        unsafe {
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .ok()?;
        }
        let all = |m: &DXGI_QUERY_VIDEO_MEMORY_INFO| {
            [m.Budget, m.CurrentUsage, m.AvailableForReservation, m.CurrentReservation]
        };
        Some([all(&own), all(&shared)])
    }

    /// Asks the system to keep `bytes` of the card's own memory for this process
    /// (`IDXGIAdapter3::SetVideoMemoryReservation`; `crate::cardmem` `reserve_look`): the least it
    /// holds the process's budget at, and what it moves to the PC's memory last. 0 gives it back.
    pub(crate) fn reserve_video_memory(&self, bytes: u64) -> windows::core::Result<()> {
        let Some(adapter) = self.adapter.as_ref() else {
            return Err(windows::Win32::Foundation::E_NOINTERFACE.into());
        };
        // SAFETY: a live adapter, its first node and the card's own memory group.
        unsafe { adapter.SetVideoMemoryReservation(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, bytes) }
    }

    /// Logs [`Self::video_memory_groups`], with `when` it is said.
    pub(crate) fn log_video_memory(&self, when: &str) {
        let Some([own, shared]) = self.video_memory_groups() else {
            return;
        };
        tracing::debug!(
            "video memory as the system counts it, {}: the card's own: budget {} MB, in use {} MB, {} MB could still be \
             reserved, {} MB reserved; the PC's shared with the card: budget {} MB, in use {} MB, {} MB could still be \
             reserved, {} MB reserved",
            when,
            own[0] >> 20,
            own[1] >> 20,
            own[2] >> 20,
            own[3] >> 20,
            shared[0] >> 20,
            shared[1] >> 20,
            shared[2] >> 20,
            shared[3] >> 20
        );
    }
}

/// The log's `gpu` line: the card the host device is on, as a report needs
/// it: its name, its PCI ids, the driver's version as DXGI gives it (with
/// NVIDIA's public number for it on an NVIDIA card), its own memory and the
/// budget the system gives this process of it.
fn card_line(name: &str, vendor: u32, device: u32, driver: Option<u64>, own_mb: u64, budget_mb: Option<u64>) -> String {
    let driver = match driver {
        Some(v) => {
            let part = |shift: u32| (v >> shift) & 0xffff;
            let mut text = format!("driver {}.{}.{}.{}", part(48), part(32), part(16), part(0));
            if vendor == 0x10de {
                let public = Host::nvidia_driver_version_from_umd(v);
                text.push_str(&format!(" (NVIDIA {}.{:02})", public / 100, public % 100));
            }
            text
        }
        None => "driver version not given by the system".to_owned(),
    };
    let budget = match budget_mb {
        Some(mb) => format!("the system's budget for this process {mb} MB"),
        None => "budget not given by the system".to_owned(),
    };
    format!(
        "gpu            {name} (vendor {vendor:#06x}, device {device:#06x}), {driver}, {own_mb} MB of its own memory, {budget}"
    )
}

/// Says [`card_line`] for the host device's adapter in the log's summary
/// lines, and keeps it for the summary a crashed run ends with.
fn say_card(adapter: Option<&IDXGIAdapter3>) {
    // SAFETY: plain queries of a live adapter that fill our structures.
    let line = adapter.and_then(|adapter| unsafe {
        let desc = adapter.GetDesc1().ok()?;
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);
        let driver = adapter.CheckInterfaceSupport(&IDXGIDevice::IID).ok().map(|v| v as u64);
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let budget = adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
            .is_ok()
            .then_some(own.Budget >> 20);
        Some(card_line(
            name.trim(),
            desc.VendorId,
            desc.DeviceId,
            driver,
            (desc.DedicatedVideoMemory >> 20) as u64,
            budget,
        ))
    });
    let line = line.unwrap_or_else(|| "gpu            the adapter of the host device is not named by the system".to_owned());
    palmline_core::runinfo::set("gpu", line["gpu".len()..].trim_start());
    println!("{line}");
}

#[cfg(test)]
#[test]
fn the_card_line_names_the_card_its_driver_and_its_memory() {
    assert_eq!(
        card_line("NVIDIA GeForce RTX 5060 Laptop GPU", 0x10de, 0x2d19, Some(0x0020_0000_000f_23b8), 7899, Some(7131)),
        "gpu            NVIDIA GeForce RTX 5060 Laptop GPU (vendor 0x10de, device 0x2d19), driver 32.0.15.9144 (NVIDIA \
         591.44), 7899 MB of its own memory, the system's budget for this process 7131 MB"
    );
    assert_eq!(
        card_line("AMD Radeon RX 7800 XT", 0x1002, 0x747e, None, 16_368, None),
        "gpu            AMD Radeon RX 7800 XT (vendor 0x1002, device 0x747e), driver version not given by the system, \
         16368 MB of its own memory, budget not given by the system"
    );
}

/// Whether an adapter of PCI vendor `vendor` named `description` is AMD's
/// (`0x1002`). Under Wine, DXVK's DXGI reports a card it hides with AMD's
/// vendor id: an NVIDIA card unless NVAPI is on (`dxgi.hideNvidiaGpu`), an
/// Intel card when asked or with XeSS loaded (`dxgi.hideIntelGpu`). The
/// description keeps the card's name, so such a card is not taken for AMD.
fn amd_adapter(vendor: u32, description: &str) -> bool {
    let name = description.to_ascii_uppercase();
    vendor == 0x1002 && !name.contains("NVIDIA") && !name.contains("INTEL")
}

/// [`amd_adapter`] of the adapter `desc` describes: what [`Host::is_amd`]
/// answers and the shader translator is told.
fn desc_amd(desc: &DXGI_ADAPTER_DESC1) -> bool {
    let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
    amd_adapter(desc.VendorId, &String::from_utf16_lossy(&desc.Description[..end]))
}

#[cfg(test)]
mod amd_adapter_tests {
    use super::{amd_adapter, desc_amd};
    use windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1;

    fn desc(vendor: u32, name: &str) -> DXGI_ADAPTER_DESC1 {
        let mut desc = DXGI_ADAPTER_DESC1 { VendorId: vendor, ..Default::default() };
        for (slot, unit) in desc.Description.iter_mut().zip(name.encode_utf16()) {
            *slot = unit;
        }
        desc
    }

    #[test]
    fn an_adapter_with_amds_id_and_another_makers_name_is_not_amd() {
        assert!(desc_amd(&desc(0x1002, "AMD Radeon RX 7900 XTX")));
        assert!(!desc_amd(&desc(0x1002, "NVIDIA GeForce RTX 3080")));
        assert!(!desc_amd(&desc(0x10de, "NVIDIA GeForce RTX 3080")));
        // The name ends at its first NUL.
        assert!(desc_amd(&desc(0x1002, "AMD Radeon RX 6800\0NVIDIA")));
        assert!(!amd_adapter(0x1002, "Intel(R) Arc(TM) A770 Graphics"));
        assert!(!amd_adapter(0x1002, "Intel(R) UHD Graphics 770"));
        assert!(!amd_adapter(0x8086, "AMD"));
        assert!(amd_adapter(0x1002, "AMD Radeon RX 5700 XT"));
        assert!(!amd_adapter(0x1002, "NVIDIA GeForce GTX 1080 Ti"));
        assert!(!amd_adapter(0x1002, "Intel(R) UHD Graphics 770"));
        assert!(!amd_adapter(0x10de, "NVIDIA GeForce RTX 4070"));
    }
}

/// Whether Wine DXGI figures look like an integrated APU rather than a
/// discrete card: an AMD or Intel vendor, a carveout of at most 4 GiB,
/// and at least 4 GiB (and twice the carveout) of shared system memory.
/// Extracted from the host-init guess so the boundary is testable
/// without a device; the predicate itself is unchanged (#5959).
pub(super) fn wine_apu_guess(vendor: u32, vram: u64, shared: u64) -> bool {
    matches!(vendor, 0x1002 | 0x8086)
        && vram <= (4u64 << 30)
        && shared >= (4u64 << 30)
        && shared >= vram.saturating_mul(2)
}

#[cfg(test)]
mod wine_apu_guess_tests {
    use super::wine_apu_guess;

    const GIB: u64 = 1 << 30;
    const AMD: u32 = 0x1002;
    const INTEL: u32 = 0x8086;
    const NVIDIA: u32 = 0x10de;

    #[test]
    fn an_apu_carveout_with_plenty_shared_is_guessed() {
        // Steam Deck-like: small carveout, most of RAM shared.
        assert!(wine_apu_guess(AMD, 512 << 20, 8 * GIB));
        assert!(wine_apu_guess(INTEL, 2 * GIB, 8 * GIB));
    }

    #[test]
    fn the_boundaries_are_inclusive_as_shipped() {
        // vram == 4 GiB and shared == 2 * vram == 8 GiB still guesses.
        assert!(wine_apu_guess(AMD, 4 * GIB, 8 * GIB));
        // A discrete 4 GiB card on a 16 GiB machine matches too: this is
        // the false positive #5959 reports, pinned until the predicate
        // is tightened deliberately.
        assert!(wine_apu_guess(AMD, 4 * GIB, 16 * GIB));
    }

    #[test]
    fn outside_the_boundary_is_not_guessed() {
        assert!(!wine_apu_guess(AMD, 4 * GIB + 1, 16 * GIB));
        assert!(!wine_apu_guess(AMD, 2 * GIB, 4 * GIB - 1));
        assert!(!wine_apu_guess(AMD, 3 * GIB, 4 * GIB)); // shared < 2 * vram
        assert!(!wine_apu_guess(NVIDIA, 512 << 20, 8 * GIB));
    }
}

#[cfg(test)]
mod fatal_tests {
    use super::{FatalSink, fatal_sink};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata};

    /// A subscriber that takes everything, as an unfiltered log does.
    struct Everything;
    impl tracing::Subscriber for Everything {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, _: &Event<'_>) {}
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    /// With no subscriber taking errors (a `PALMLINE_LOG` that filters out the
    /// GPU's), the stop line goes to stderr; with one that does, to the log.
    #[test]
    fn a_stop_line_goes_to_stderr_when_the_log_filters_it_out() {
        tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
            assert_eq!(fatal_sink(), FatalSink::Stderr);
        });
        tracing::subscriber::with_default(Everything, || {
            assert_eq!(fatal_sink(), FatalSink::Log);
        });
    }
}

#[cfg(test)]
mod wave_override_tests {
    use super::{parse_wave_override, wave_override};
    use std::sync::{Arc, Mutex};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata};

    /// One wave-lane override warning, with its fields read as typed
    /// values, so the warning is checked without a device.
    #[derive(Debug, Clone, PartialEq)]
    struct WaveWarning {
        var: String,
        value: String,
        min: u32,
        max: u32,
    }

    /// Keeps every wave-lane warning, as the file's other subscribers keep
    /// log lines; a test binary installs no other subscriber, so the
    /// warning is otherwise unobserved there.
    struct WaveWarns(Arc<Mutex<Vec<WaveWarning>>>);

    impl tracing::Subscriber for WaveWarns {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            *metadata.level() <= tracing::Level::WARN
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &Event<'_>) {
            struct Fields(WaveWarning);
            impl tracing::field::Visit for Fields {
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    match field.name() {
                        "var" => self.0.var = value.to_owned(),
                        "value" => self.0.value = value.to_owned(),
                        _ => {}
                    }
                }

                fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                    match field.name() {
                        "min" => self.0.min = value as u32,
                        "max" => self.0.max = value as u32,
                        _ => {}
                    }
                }

                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    // A tracing version may route these fields through debug.
                    let text = format!("{value:?}");
                    match field.name() {
                        "var" => self.0.var = text.trim_matches('"').to_owned(),
                        "value" => self.0.value = text.trim_matches('"').to_owned(),
                        "min" => self.0.min = text.parse().unwrap_or(0),
                        "max" => self.0.max = text.parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }
            let mut fields = Fields(WaveWarning {
                var: String::new(),
                value: String::new(),
                min: 0,
                max: 0,
            });
            event.record(&mut fields);
            // Only the wave-lane warning names a variable.
            if !fields.0.var.is_empty() {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).push(fields.0);
            }
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    /// Runs `pick` with [`WaveWarns`] as the subscriber, returning the wave
    /// it chose and every wave-lane warning it logged.
    fn warned(pick: impl FnOnce() -> u32) -> (u32, Vec<WaveWarning>) {
        let warns = Arc::new(Mutex::new(Vec::new()));
        let wave = tracing::subscriber::with_default(WaveWarns(warns.clone()), pick);
        let warns = warns.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (wave, warns)
    }

    /// Runs `body` as the only test of a process of its own: `wave_override`
    /// says its warning once per process, so each test that expects the
    /// warning needs a process where the guard is still fresh (see
    /// [`super::alone_in_process`]).
    fn alone(name: &str, body: impl FnOnce()) {
        crate::host::alone_in_process::alone(module_path!(), name, &[], body);
    }

    #[test]
    fn an_in_range_power_of_two_is_accepted_verbatim() {
        assert_eq!(parse_wave_override(Some("32"), 1, 64), Some(32));
        assert_eq!(parse_wave_override(Some(" 16 "), 1, 64), Some(16));
        assert_eq!(parse_wave_override(Some("1"), 1, 64), Some(1));
    }

    #[test]
    fn the_range_boundaries_are_inclusive() {
        assert_eq!(parse_wave_override(Some("2"), 2, 64), Some(2));
        assert_eq!(parse_wave_override(Some("64"), 2, 64), Some(64));
        assert_eq!(parse_wave_override(Some("1"), 2, 64), None);
        assert_eq!(parse_wave_override(Some("128"), 2, 64), None);
        // A realistic adapter range (WaveLaneCountMin 4, max 32).
        assert_eq!(parse_wave_override(Some("4"), 4, 32), Some(4));
        assert_eq!(parse_wave_override(Some("64"), 4, 32), None);
    }

    #[test]
    fn garbage_and_non_powers_of_two_are_none() {
        for bad in ["", "  ", "abc", "4.0", "-4", "0", "3", "12", "99999999999999999999"] {
            assert_eq!(parse_wave_override(Some(bad), 1, 64), None, "{bad:?} must be rejected");
        }
        assert_eq!(parse_wave_override(None, 1, 64), None);
    }

    #[test]
    fn an_invalid_primary_warns_once_for_it_and_falls_back_to_the_maximum() {
        alone("an_invalid_primary_warns_once_for_it_and_falls_back_to_the_maximum", || {
            // The alias is a valid 32, but the primary is set, so it is never
            // consulted: the run takes the adapter maximum and is told why.
            let (wave, warns) = warned(|| wave_override(Some("48"), Some("32"), 32, 64));
            assert_eq!(wave, 64);
            assert_eq!(
                warns,
                vec![WaveWarning {
                    var: "PALMLINE_HOST_MAX_WAVE".to_owned(),
                    value: "48".to_owned(),
                    min: 32,
                    max: 64,
                }]
            );
        });
    }

    #[test]
    fn an_invalid_alias_alone_warns_for_it() {
        alone("an_invalid_alias_alone_warns_for_it", || {
            let (wave, warns) = warned(|| wave_override(None, Some("48"), 32, 64));
            assert_eq!(wave, 64);
            assert_eq!(
                warns,
                vec![WaveWarning {
                    var: "PALMLINE_HOST_WAVE".to_owned(),
                    value: "48".to_owned(),
                    min: 32,
                    max: 64,
                }]
            );
        });
    }

    #[test]
    fn a_second_invalid_override_does_not_warn_again() {
        alone("a_second_invalid_override_does_not_warn_again", || {
            // The guard says the warning once per process: the second invalid
            // setting falls back to the maximum without a second warning.
            let (wave, warns) = warned(|| {
                assert_eq!(wave_override(Some("48"), None, 32, 64), 64);
                wave_override(Some("40"), None, 32, 64)
            });
            assert_eq!(wave, 64);
            assert_eq!(warns.len(), 1);
            assert_eq!(
                warns[0],
                WaveWarning {
                    var: "PALMLINE_HOST_MAX_WAVE".to_owned(),
                    value: "48".to_owned(),
                    min: 32,
                    max: 64,
                }
            );
        });
    }

    #[test]
    fn an_absent_override_does_not_warn() {
        let (wave, warns) = warned(|| wave_override(None, None, 32, 64));
        assert_eq!(wave, 64);
        assert!(warns.is_empty());
    }

    #[test]
    fn a_valid_override_does_not_warn() {
        let (wave, warns) = warned(|| wave_override(Some("32"), None, 32, 64));
        assert_eq!(wave, 32);
        assert!(warns.is_empty());
    }
}

/// The `PALMLINE_HOST_MAX_WAVE` (or its `PALMLINE_HOST_WAVE` alias) value as
/// offered: a power of two within the adapter's wave range, else
/// `None` — the caller warns when the variable was set but invalid.
fn parse_wave_override(value: Option<&str>, min: u32, max: u32) -> Option<u32> {
    value?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|&w| w >= min && w <= max && w.is_power_of_two())
}

/// The wave-lane override for this run: the `PALMLINE_HOST_MAX_WAVE` value,
/// else the `PALMLINE_HOST_WAVE` alias, when one of them is set to a power of
/// two within the adapter's wave range; otherwise the adapter maximum.
/// When a variable was set but its value cannot be used, this warns once
/// naming the variable, the value and the range.
fn wave_override(primary: Option<&str>, alias: Option<&str>, min: u32, max: u32) -> u32 {
    let (name, raw) = match primary {
        Some(value) => ("PALMLINE_HOST_MAX_WAVE", value),
        None => match alias {
            Some(value) => ("PALMLINE_HOST_WAVE", value),
            None => return max,
        },
    };
    match parse_wave_override(Some(raw), min, max) {
        Some(wave) => wave,
        None => {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    var = name,
                    value = raw,
                    min = min,
                    max = max,
                    "host device: wave-lane override ignored (must be a power of two within the adapter range); \
                     using the adapter maximum (said once)"
                );
            }
            max
        }
    }
}
