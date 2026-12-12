//! Intel XeSS Super Resolution (XeSS-SR) in place of the title's FidelityFX upscaler: the
//! fourth answer of [`crate::dlss`] ([`crate::dlss::XESS`]), whose four entry points pass a
//! context made for XeSS here. Off by default: taken only where asked
//! (`PALMLINE_UPSCALER=xess`, or the settings' upscaler 4). On every card maker's card XeSS
//! initialises on: Intel's Arc cards run its XMX path, other cards its shader model 6.4 path
//! (every card Palmline runs on has 6.6).
//!
//! Ported from TrustNo1's Darner build rel14b (`crates/darner-gpu/src/xess.rs`, its ABI in
//! `xess/abi.rs`; GPL-3.0), whose module credits VIctory-NVIDIA's `docs/xess.md`; reworked for
//! Palmline's upscaler path ([`crate::fsr`]'s pattern): the title's `ffxDispatch` is recorded
//! by XeSS into the title's host list where the dispatch stands, from the same colour, depth,
//! motion vectors and exposure into the same output.
//!
//! Nothing of Intel's is part of this program. `libxess.dll` (XeSS 2.0 or later, binary-only
//! under Intel's licence) is loaded at run time from `PALMLINE_XESS_PATH` (its folder, or the
//! file itself), else from `xess\` beside `palmline.exe`; the launchers look for one an
//! installed game brings. Its Authenticode signature is checked before it is loaded
//! (`PALMLINE_XESS_VERIFY=0` skips that, for Wine, whose trust checks may refuse a valid one).
//!
//! Conventions (Darner's, from Intel's XeSS SR developer guide, "Inputs and Outputs"):
//! FidelityFX's jitter is in render pixels with the sign XeSS uses; its motion vectors times
//! their scale are render pixels from this frame to the last, which is what XeSS reads
//! (`xessSetVelocityScale` takes the scale). Inverted depth, display-size motion vectors,
//! motion vectors with the jitter in them, LDR colour and auto-exposure map to XeSS's init flags
//! ([`init_flags`]); the title's reset is passed through and its pre-exposure taken out by the
//! exposure multiplier. `PALMLINE_XESS_JITTER` and `PALMLINE_XESS_MV` (`"x,y"` multipliers)
//! fix a sign or a scale should one be off; `PALMLINE_XESS_REACTIVE=1` passes the title's
//! FidelityFX reactive mask as XeSS's responsive pixel mask (off: the mask is made for FSR).
//!
//! XeSS-SR is not thread safe (its guide, "Thread safety"): every call into it is made under
//! one lock ([`lock`]). A context is initialised for one output size, quality setting and set
//! of flags; where those change, a new context is made, and the old one is destroyed once the
//! last host list that recorded it has run (each holds it, [`crate::host::HostList::hold`]).
//! XeSS Frame Generation is [`crate::xefg`] (`PALMLINE_XESS_FG=2`), whose libraries are looked
//! for in the folder this one is found in.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use windows::core::Interface;

use crate::ffx;
use crate::object::This;

/// The parts of Intel's XeSS SR API called here, as the XeSS SDK's headers declare them
/// (`xess.h`, `xess_d3d12.h`), from Darner's `xess/abi.rs`. The headers pack every structure to
/// 8, which on x64 is each field's natural alignment, so `repr(C)` lays them out the same; every
/// enum is 4 bytes.
#[allow(dead_code)]
mod abi {
    use std::ffi::{c_char, c_void};

    /// `xess_context_handle_t`.
    pub type Context = *mut c_void;

    /// `xess_version_t`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Version {
        pub major: u16,
        pub minor: u16,
        pub patch: u16,
        pub reserved: u16,
    }

    /// `xess_2d_t`, `xess_coord_t`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Size {
        pub x: u32,
        pub y: u32,
    }

    impl Size {
        pub fn of(size: [u32; 2]) -> Self {
            Size { x: size[0], y: size[1] }
        }

        pub fn pair(self) -> [u32; 2] {
            [self.x, self.y]
        }
    }

    // `xess_quality_settings_t`.
    pub const QUALITY_ULTRA_PERFORMANCE: u32 = 100;
    pub const QUALITY_PERFORMANCE: u32 = 101;
    pub const QUALITY_BALANCED: u32 = 102;
    pub const QUALITY_QUALITY: u32 = 103;
    pub const QUALITY_ULTRA_QUALITY: u32 = 104;
    pub const QUALITY_ULTRA_QUALITY_PLUS: u32 = 105;
    pub const QUALITY_AA: u32 = 106;

    /// Every quality setting, largest input first.
    pub const QUALITIES: [u32; 7] = [
        QUALITY_AA,
        QUALITY_ULTRA_QUALITY_PLUS,
        QUALITY_ULTRA_QUALITY,
        QUALITY_QUALITY,
        QUALITY_BALANCED,
        QUALITY_PERFORMANCE,
        QUALITY_ULTRA_PERFORMANCE,
    ];

    pub fn quality_name(quality: u32) -> &'static str {
        match quality {
            QUALITY_ULTRA_PERFORMANCE => "ultra performance",
            QUALITY_PERFORMANCE => "performance",
            QUALITY_BALANCED => "balanced",
            QUALITY_QUALITY => "quality",
            QUALITY_ULTRA_QUALITY => "ultra quality",
            QUALITY_ULTRA_QUALITY_PLUS => "ultra quality plus",
            QUALITY_AA => "native AA",
            _ => "?",
        }
    }

    // `xess_init_flags_t`.
    pub const INIT_NONE: u32 = 0;
    pub const INIT_HIGH_RES_MV: u32 = 1 << 0;
    pub const INIT_INVERTED_DEPTH: u32 = 1 << 1;
    pub const INIT_EXPOSURE_SCALE_TEXTURE: u32 = 1 << 2;
    pub const INIT_RESPONSIVE_PIXEL_MASK: u32 = 1 << 3;
    pub const INIT_USE_NDC_VELOCITY: u32 = 1 << 4;
    pub const INIT_EXTERNAL_DESCRIPTOR_HEAP: u32 = 1 << 5;
    pub const INIT_LDR_INPUT_COLOR: u32 = 1 << 6;
    pub const INIT_JITTERED_MV: u32 = 1 << 7;
    pub const INIT_ENABLE_AUTOEXPOSURE: u32 = 1 << 8;

    // `xess_result_t`.
    pub const WARNING_NONEXISTING_FOLDER: i32 = 1;
    pub const WARNING_OLD_DRIVER: i32 = 2;
    pub const SUCCESS: i32 = 0;
    pub const ERROR_UNSUPPORTED_DEVICE: i32 = -1;
    pub const ERROR_UNSUPPORTED_DRIVER: i32 = -2;
    pub const ERROR_UNINITIALIZED: i32 = -3;
    pub const ERROR_INVALID_ARGUMENT: i32 = -4;
    pub const ERROR_DEVICE_OUT_OF_MEMORY: i32 = -5;
    pub const ERROR_DEVICE: i32 = -6;
    pub const ERROR_NOT_IMPLEMENTED: i32 = -7;
    pub const ERROR_INVALID_CONTEXT: i32 = -8;
    pub const ERROR_OPERATION_IN_PROGRESS: i32 = -9;
    pub const ERROR_UNSUPPORTED: i32 = -10;
    pub const ERROR_CANT_LOAD_LIBRARY: i32 = -11;
    pub const ERROR_WRONG_CALL_ORDER: i32 = -12;
    pub const ERROR_UNKNOWN: i32 = -1000;

    /// A result's name, for the log.
    pub fn result_name(code: i32) -> &'static str {
        match code {
            WARNING_NONEXISTING_FOLDER => "warning: no such folder",
            WARNING_OLD_DRIVER => "warning: old driver",
            SUCCESS => "success",
            ERROR_UNSUPPORTED_DEVICE => "unsupported device (an SM 6.4 GPU is needed)",
            ERROR_UNSUPPORTED_DRIVER => "unsupported driver",
            ERROR_UNINITIALIZED => "uninitialized",
            ERROR_INVALID_ARGUMENT => "invalid argument",
            ERROR_DEVICE_OUT_OF_MEMORY => "out of GPU memory",
            ERROR_DEVICE => "device error",
            ERROR_NOT_IMPLEMENTED => "not implemented",
            ERROR_INVALID_CONTEXT => "invalid context",
            ERROR_OPERATION_IN_PROGRESS => "operation in progress",
            ERROR_UNSUPPORTED => "unsupported in this configuration",
            ERROR_CANT_LOAD_LIBRARY => "cannot load library",
            ERROR_WRONG_CALL_ORDER => "wrong call order",
            ERROR_UNKNOWN => "unknown error",
            _ => "?",
        }
    }

    /// Whether a result lets the call count as done: success and the warnings.
    pub fn ok(code: i32) -> bool {
        code >= 0
    }

    // `xess_logging_level_t`.
    pub const LOG_DEBUG: i32 = 0;
    pub const LOG_INFO: i32 = 1;
    pub const LOG_WARNING: i32 = 2;
    pub const LOG_ERROR: i32 = 3;

    /// `xess_app_log_callback_t`.
    pub type LogCallback = unsafe extern "C" fn(message: *const c_char, level: i32);

    /// `xess_d3d12_execute_params_t`. The textures are borrowed `ID3D12Resource` pointers.
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct ExecuteParams {
        pub color: *mut c_void,
        pub velocity: *mut c_void,
        pub depth: *mut c_void,
        pub exposure_scale: *mut c_void,
        pub responsive_mask: *mut c_void,
        pub output: *mut c_void,
        pub jitter_x: f32,
        pub jitter_y: f32,
        pub exposure: f32,
        pub reset_history: u32,
        pub input_width: u32,
        pub input_height: u32,
        pub color_base: Size,
        pub motion_base: Size,
        pub depth_base: Size,
        pub responsive_base: Size,
        pub reserved0: Size,
        pub output_base: Size,
        pub descriptor_heap: *mut c_void,
        pub descriptor_heap_offset: u32,
    }

    /// `xess_d3d12_init_params_t`. No heaps or pipeline library of ours: XeSS allocates its
    /// own temporary storage and descriptors.
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct InitParams {
        pub output: Size,
        pub quality: u32,
        pub flags: u32,
        pub creation_node_mask: u32,
        pub visible_node_mask: u32,
        pub temp_buffer_heap: *mut c_void,
        pub buffer_heap_offset: u64,
        pub temp_texture_heap: *mut c_void,
        pub texture_heap_offset: u64,
        pub pipeline_library: *mut c_void,
    }

    impl InitParams {
        pub fn new(output: [u32; 2], quality: u32, flags: u32) -> Self {
            InitParams {
                output: Size::of(output),
                quality,
                flags,
                creation_node_mask: 1,
                visible_node_mask: 1,
                temp_buffer_heap: std::ptr::null_mut(),
                buffer_heap_offset: 0,
                temp_texture_heap: std::ptr::null_mut(),
                texture_heap_offset: 0,
                pipeline_library: std::ptr::null_mut(),
            }
        }
    }

    const _: () = assert!(size_of::<Version>() == 8);
    const _: () = assert!(size_of::<Size>() == 8);
    const _: () = assert!(size_of::<ExecuteParams>() == 136);
    const _: () = assert!(std::mem::offset_of!(ExecuteParams, jitter_x) == 48);
    const _: () = assert!(std::mem::offset_of!(ExecuteParams, input_width) == 64);
    const _: () = assert!(std::mem::offset_of!(ExecuteParams, color_base) == 72);
    const _: () = assert!(std::mem::offset_of!(ExecuteParams, descriptor_heap) == 120);
    const _: () = assert!(size_of::<InitParams>() == 64);
    const _: () = assert!(std::mem::offset_of!(InitParams, temp_buffer_heap) == 24);
    const _: () = assert!(std::mem::offset_of!(InitParams, pipeline_library) == 56);

    // The exports (`XESS_API`, the C calling convention).
    pub type GetVersion = unsafe extern "C" fn(*mut Version) -> i32;
    pub type GetIntelXeFxVersion = unsafe extern "C" fn(Context, *mut Version) -> i32;
    pub type GetOptimalInputResolution = unsafe extern "C" fn(Context, *const Size, u32, *mut Size, *mut Size, *mut Size) -> i32;
    pub type DestroyContext = unsafe extern "C" fn(Context) -> i32;
    pub type SetVelocityScale = unsafe extern "C" fn(Context, f32, f32) -> i32;
    pub type SetExposureMultiplier = unsafe extern "C" fn(Context, f32) -> i32;
    pub type SetLoggingCallback = unsafe extern "C" fn(Context, i32, LogCallback) -> i32;
    pub type IsOptimalDriver = unsafe extern "C" fn(Context) -> i32;
    pub type D3d12CreateContext = unsafe extern "C" fn(device: *mut c_void, *mut Context) -> i32;
    pub type D3d12Init = unsafe extern "C" fn(Context, *const InitParams) -> i32;
    pub type D3d12Execute = unsafe extern "C" fn(Context, list: *mut c_void, *const ExecuteParams) -> i32;
}

/// The library's name.
const LIBRARY: &str = "libxess.dll";

/// The library's exports.
struct Functions {
    version: abi::Version,
    get_optimal: abi::GetOptimalInputResolution,
    destroy: abi::DestroyContext,
    set_velocity_scale: abi::SetVelocityScale,
    set_exposure_multiplier: abi::SetExposureMultiplier,
    create: abi::D3d12CreateContext,
    init: abi::D3d12Init,
    execute: abi::D3d12Execute,
    /// Only for the log.
    get_xefx_version: Option<abi::GetIntelXeFxVersion>,
    set_logging: Option<abi::SetLoggingCallback>,
    is_optimal_driver: Option<abi::IsOptimalDriver>,
}

static LIB: OnceLock<Functions> = OnceLock::new();
static PREPARED: OnceLock<Result<String, String>> = OnceLock::new();

/// Every call into XeSS is made under it (module comment).
fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is asked of XeSS beside the upscaler itself, read once.
#[derive(Clone, Copy, Debug)]
struct Asked {
    jitter: [f32; 2],
    mvec: [f32; 2],
    reactive: bool,
}

/// `"x,y"` multipliers (one number: both), 1 each where unset or not numbers.
fn pair(value: Option<&str>) -> [f32; 2] {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else { return [1.0, 1.0] };
    let parts: Vec<Option<f32>> = value.split(',').map(|p| p.trim().parse::<f32>().ok().filter(|v| v.is_finite())).collect();
    match parts.as_slice() {
        [Some(both)] => [*both, *both],
        [Some(x), Some(y)] => [*x, *y],
        _ => [1.0, 1.0],
    }
}

fn asked() -> Asked {
    static ASKED: OnceLock<Asked> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let var = |name: &str| std::env::var(name).ok();
        Asked {
            jitter: pair(var("PALMLINE_XESS_JITTER").as_deref()),
            mvec: pair(var("PALMLINE_XESS_MV").as_deref()),
            reactive: var("PALMLINE_XESS_REACTIVE").is_some_and(|v| v.trim() == "1"),
        }
    })
}

/// Where `libxess.dll` is looked for: `PALMLINE_XESS_PATH` (a folder, or the file), else
/// `xess\` beside the executable.
fn library_path(named: Option<&str>, beside_exe: Option<&Path>) -> Result<PathBuf, String> {
    match named.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) if p.to_ascii_lowercase().ends_with(".dll") => Ok(PathBuf::from(p)),
        Some(p) => Ok(Path::new(p).join(LIBRARY)),
        None => {
            let folder = beside_exe.ok_or("the executable's folder is not known")?.join("xess");
            let dll = folder.join(LIBRARY);
            if dll.is_file() {
                Ok(dll)
            } else {
                Err("PALMLINE_XESS_PATH unset (and no xess\\ folder with libxess.dll beside the executable)".to_owned())
            }
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The library is validly signed (Authenticode), unless `PALMLINE_XESS_VERIFY=0`.
pub(crate) fn verify_signature(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::Security::WinTrust::*;
    if std::env::var("PALMLINE_XESS_VERIFY").is_ok_and(|v| v.trim() == "0") {
        tracing::warn!(path = %path.display(), "XeSS: the library's signature is not checked (PALMLINE_XESS_VERIFY=0)");
        return Ok(());
    }
    let file = wide(path);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: file.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: filled structures that live through both calls.
    let code = unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: as above; closes the state the first call opened.
    unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("{} is not validly signed ({:#x}; PALMLINE_XESS_VERIFY=0 skips the check)", path.display(), code as u32))
    }
}

fn load(path: &Path) -> Result<Functions, String> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    if !path.is_file() {
        return Err(format!("no {}", path.display()));
    }
    verify_signature(path)?;
    let file = wide(path);
    // Its own folder and System32 only, never the current folder.
    // SAFETY: a NUL-terminated full path.
    let module =
        unsafe { LoadLibraryExW(file.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return Err(format!("{} did not load ({})", path.display(), std::io::Error::last_os_error()));
    }
    // (The module stays loaded for the process: contexts may live to its end.)
    let find = |name: &CStr| {
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }.map(|f| f as *const c_void)
    };
    let need = |name: &CStr| find(name).ok_or_else(|| format!("{LIBRARY} has no {}", name.to_string_lossy()));
    macro_rules! get {
        ($name:literal, $t:ty) => {
            // SAFETY: the export of that name has the header's signature.
            unsafe { std::mem::transmute::<*const c_void, $t>(need($name)?) }
        };
    }
    macro_rules! may {
        ($name:literal, $t:ty) => {
            // SAFETY: as above.
            find($name).map(|f| unsafe { std::mem::transmute::<*const c_void, $t>(f) })
        };
    }
    let get_version = get!(c"xessGetVersion", abi::GetVersion);
    let mut version = abi::Version::default();
    // SAFETY: a structure to fill.
    let code = unsafe { get_version(&mut version) };
    if !abi::ok(code) {
        return Err(format!("xessGetVersion: {} ({code})", abi::result_name(code)));
    }
    // The 2.x API the structures above are of; Darner's build takes no older one either.
    if version.major < 2 {
        return Err(format!(
            "{} is XeSS {}.{}.{}; 2.0 or later is needed",
            path.display(),
            version.major,
            version.minor,
            version.patch
        ));
    }
    Ok(Functions {
        version,
        get_optimal: get!(c"xessGetOptimalInputResolution", abi::GetOptimalInputResolution),
        destroy: get!(c"xessDestroyContext", abi::DestroyContext),
        set_velocity_scale: get!(c"xessSetVelocityScale", abi::SetVelocityScale),
        set_exposure_multiplier: get!(c"xessSetExposureMultiplier", abi::SetExposureMultiplier),
        create: get!(c"xessD3D12CreateContext", abi::D3d12CreateContext),
        init: get!(c"xessD3D12Init", abi::D3d12Init),
        execute: get!(c"xessD3D12Execute", abi::D3d12Execute),
        get_xefx_version: may!(c"xessGetIntelXeFXVersion", abi::GetIntelXeFxVersion),
        set_logging: may!(c"xessSetLoggingCallback", abi::SetLoggingCallback),
        is_optimal_driver: may!(c"xessIsOptimalDriver", abi::IsOptimalDriver),
    })
}

/// XeSS's own log, into ours.
unsafe extern "C" fn log(message: *const c_char, level: i32) {
    if message.is_null() {
        return;
    }
    // SAFETY: XeSS passes a NUL-terminated message for the call.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    match level {
        abi::LOG_ERROR => tracing::error!(target: "xess", "{text}"),
        abi::LOG_WARNING => tracing::warn!(target: "xess", "{text}"),
        abi::LOG_INFO => tracing::info!(target: "xess", "{text}"),
        _ => tracing::debug!(target: "xess", "{text}"),
    }
}

/// The level XeSS is asked to log from: warnings, or everything with the diagnostics build.
const LOG_LEVEL: i32 = if cfg!(feature = "diagnostics") { abi::LOG_DEBUG } else { abi::LOG_WARNING };

/// Loads `libxess.dll` once the host device is made, and makes a context on that device to
/// see that XeSS runs there. Ok: the line to print; Err: why it is not used. Calling again
/// returns the first answer.
pub fn prepare() -> Result<String, String> {
    PREPARED
        .get_or_init(|| {
            let host = crate::host::host().ok_or("no host D3D12 device")?;
            let exe = std::env::current_exe().ok();
            let path = library_path(std::env::var("PALMLINE_XESS_PATH").ok().as_deref(), exe.as_deref().and_then(Path::parent))?;
            let functions = load(&path)?;
            let v = functions.version;
            let lib = LIB.get_or_init(|| functions);
            // A first context, on the host device: what the card and the driver are to XeSS.
            let probe = Handle::new(lib, &host.device)?;
            let mut said = format!("XeSS {}.{}.{} from {}", v.major, v.minor, v.patch, path.display());
            {
                let _xess = lock();
                if let Some(optimal) = lib.is_optimal_driver {
                    // SAFETY: a live context.
                    let code = unsafe { optimal(probe.0) };
                    said.push_str(&format!("; driver: {}", abi::result_name(code)));
                }
                if let Some(xefx) = lib.get_xefx_version {
                    let mut version = abi::Version::default();
                    // SAFETY: a live context and a structure to fill.
                    if abi::ok(unsafe { xefx(probe.0, &mut version) }) {
                        said.push_str(&format!("; XeFX {}.{}.{} (Intel's XMX path)", version.major, version.minor, version.patch));
                    }
                }
            }
            drop(probe);
            Ok(said)
        })
        .clone()
}

/// XeSS can answer: [`prepare`] loaded it and made a context on the host device.
pub fn ready() -> bool {
    PREPARED.get().is_some_and(Result::is_ok)
}

/// The library's version, for the settings' status.
pub fn version() -> Option<String> {
    LIB.get().filter(|_| ready()).map(|l| format!("{}.{}.{}", l.version.major, l.version.minor, l.version.patch))
}

/// An XeSS context; destroyed, under the lock, when dropped.
struct Handle(abi::Context);

// SAFETY: an XeSS handle, used only under the lock (XeSS-SR is not thread safe, and has no
// thread affinity this relies on).
unsafe impl Send for Handle {}
// SAFETY: as above.
unsafe impl Sync for Handle {}

impl Handle {
    /// A new context on `device`, with our log callback. Takes the lock: not to be called
    /// with it held.
    fn new(lib: &Functions, device: &windows::Win32::Graphics::Direct3D12::ID3D12Device) -> Result<Handle, String> {
        let _xess = lock();
        let mut handle: abi::Context = std::ptr::null_mut();
        // SAFETY: the live host device (XeSS takes its own reference) and an out pointer.
        let code = unsafe { (lib.create)(device.as_raw(), &mut handle) };
        if !abi::ok(code) || handle.is_null() {
            return Err(format!("xessD3D12CreateContext: {} ({code})", abi::result_name(code)));
        }
        if let Some(set_logging) = lib.set_logging {
            // SAFETY: a context just made and a callback that lives for the process.
            unsafe { set_logging(handle, LOG_LEVEL, log) };
        }
        Ok(Handle(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let Some(lib) = LIB.get() else { return };
        let _xess = lock();
        // SAFETY: our context; whoever drops it holds no recorded work that still uses it.
        let code = unsafe { (lib.destroy)(self.0) };
        if !abi::ok(code) {
            tracing::warn!(result = abi::result_name(code), "XeSS: a context could not be destroyed");
        }
        DESTROYED.fetch_add(1, Relaxed);
    }
}

/// What an XeSS context was initialised for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Config {
    output: [u32; 2],
    quality: u32,
    flags: u32,
}

/// An initialised context: shared by the title's context and every host list that recorded an
/// upscaling with it.
struct Live {
    handle: Handle,
    config: Config,
    /// The velocity scale and exposure multiplier last set on it.
    scales: Mutex<Option<([f32; 2], f32)>>,
}

/// XeSS's answer for a quality setting and an output: the optimal input size, the smallest and
/// the largest it takes (`None` if it refused).
type Sizes = Option<[[u32; 2]; 3]>;

/// The XeSS side of a context the title made.
pub(crate) struct Context {
    live: Mutex<Option<Arc<Live>>>,
    /// XeSS's sizes per output.
    sizes: Mutex<Vec<([u32; 2], Vec<(u32, Sizes)>)>>,
}

/// Since the start: contexts initialised and destroyed; since the last report: upscalings
/// recorded, failed, and with nothing recorded.
static INITIALISED: AtomicU64 = AtomicU64::new(0);
static DESTROYED: AtomicU64 = AtomicU64::new(0);
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// A context for the title's FidelityFX context: XeSS's is made and initialised at its first
/// dispatch, when the sizes are known.
pub(crate) fn create() -> Context {
    Context { live: Mutex::new(None), sizes: Mutex::new(Vec::new()) }
}

/// The XeSS init flags for an upscaling whose FidelityFX context was made with `ffx` (its
/// `FFX_UPSCALE_ENABLE_*` flags), given whether an exposure texture and a responsive mask are
/// passed. LDR colour takes no exposure (Intel's guide: "set the exposure value to 1.0 and
/// avoid using auto-exposure"). Darner's rule.
pub(crate) fn init_flags(ffx: u32, exposure_texture: bool, responsive: bool) -> u32 {
    const HDR: u32 = 1 << 0;
    const DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
    const MV_JITTERED: u32 = 1 << 2;
    const DEPTH_INVERTED: u32 = 1 << 3;
    const AUTO_EXPOSURE: u32 = 1 << 5;
    let mut flags = abi::INIT_NONE;
    if ffx & DISPLAY_RESOLUTION_MV != 0 {
        flags |= abi::INIT_HIGH_RES_MV;
    }
    if ffx & DEPTH_INVERTED != 0 {
        flags |= abi::INIT_INVERTED_DEPTH;
    }
    if ffx & MV_JITTERED != 0 {
        flags |= abi::INIT_JITTERED_MV;
    }
    if ffx & HDR == 0 {
        flags |= abi::INIT_LDR_INPUT_COLOR;
    } else if ffx & AUTO_EXPOSURE != 0 {
        flags |= abi::INIT_ENABLE_AUTOEXPOSURE;
    } else if exposure_texture {
        flags |= abi::INIT_EXPOSURE_SCALE_TEXTURE;
    }
    if responsive {
        flags |= abi::INIT_RESPONSIVE_PIXEL_MASK;
    }
    flags
}

/// The quality setting for a `render` scene and an `output`: `current` if its range still
/// holds the scene (no new context for a scene that moves within it), else, of the settings
/// whose range holds it, the one whose optimal size is nearest to it. `None` if none holds it.
/// Darner's rule.
fn pick_quality(render: [u32; 2], output: [u32; 2], sizes: &[(u32, Sizes)], current: Option<u32>) -> Option<u32> {
    if render.contains(&0) || render[0] > output[0] || render[1] > output[1] {
        return None;
    }
    let holds = |s: &[[u32; 2]; 3]| (0..2).all(|i| s[1][i] <= render[i] && render[i] <= s[2][i]);
    if let Some(c) = current
        && sizes.iter().any(|(q, s)| *q == c && s.as_ref().is_some_and(holds))
    {
        return Some(c);
    }
    let area = |s: [u32; 2]| u64::from(s[0]) * u64::from(s[1]);
    sizes
        .iter()
        .filter_map(|(q, s)| s.filter(|s| holds(s)).map(|s| (*q, s)))
        .min_by_key(|(_, s)| area(s[0]).abs_diff(area(render)))
        .map(|(q, _)| q)
}

/// The sizes XeSS answers for each quality setting at `output`, asked of `handle`.
fn sizes_of(lib: &Functions, handle: &Handle, output: [u32; 2]) -> Vec<(u32, Sizes)> {
    let _xess = lock();
    abi::QUALITIES
        .iter()
        .map(|&quality| {
            let (mut optimal, mut min, mut max) = <(abi::Size, abi::Size, abi::Size)>::default();
            // SAFETY: a live context, an output size and three to fill.
            let code = unsafe { (lib.get_optimal)(handle.0, &abi::Size::of(output), quality, &mut optimal, &mut min, &mut max) };
            let sizes = (abi::ok(code) && !optimal.pair().contains(&0)).then(|| [optimal.pair(), min.pair(), max.pair()]);
            tracing::debug!(quality = abi::quality_name(quality), ?output, result = abi::result_name(code), ?sizes, "XeSS: input sizes");
            (quality, sizes)
        })
        .collect()
}

/// The context initialised for this dispatch's sizes and flags: the one the title's context
/// has where it still fits, else a new one. Err: why XeSS does not take the dispatch.
fn settle(ctx: &Context, render: [u32; 2], output: [u32; 2], flags: u32) -> Result<Arc<Live>, String> {
    let lib = LIB.get().ok_or("XeSS is not loaded")?;
    let mut live = ctx.live.lock().unwrap_or_else(|e| e.into_inner());
    let current = live.as_ref().filter(|l| l.config.output == output && l.config.flags == flags);
    let mut sizes = ctx.sizes.lock().unwrap_or_else(|e| e.into_inner());
    // A context to ask the sizes of, and to initialise if a new one is needed.
    let mut fresh: Option<Handle> = None;
    if !sizes.iter().any(|(o, _)| *o == output) {
        let asked = match live.as_ref() {
            Some(l) => sizes_of(lib, &l.handle, output),
            None => {
                let host = crate::host::host().ok_or("no host device")?;
                let handle = fresh.insert(Handle::new(lib, &host.device)?);
                sizes_of(lib, handle, output)
            }
        };
        sizes.push((output, asked));
    }
    let known = sizes.iter().find(|(o, _)| *o == output).map(|(_, s)| s.as_slice()).unwrap_or_default();
    let quality = pick_quality(render, output, known, current.map(|l| l.config.quality))
        .ok_or_else(|| format!("no XeSS quality setting takes a render size of {}x{} for {}x{}", render[0], render[1], output[0], output[1]))?;
    let config = Config { output, quality, flags };
    if let Some(l) = live.as_ref().filter(|l| l.config == config) {
        return Ok(l.clone());
    }
    let handle = match fresh.take() {
        Some(h) => h,
        None => Handle::new(lib, &crate::host::host().ok_or("no host device")?.device)?,
    };
    let began = std::time::Instant::now();
    let params = abi::InitParams::new(config.output, config.quality, config.flags);
    let code = {
        let _xess = lock();
        // SAFETY: a live context no recorded work uses, and filled parameters.
        unsafe { (lib.init)(handle.0, &params) }
    };
    if !abi::ok(code) {
        return Err(format!("xessD3D12Init ({}, {:#x}): {} ({code})", abi::quality_name(quality), flags, abi::result_name(code)));
    }
    INITIALISED.fetch_add(1, Relaxed);
    tracing::info!(
        ?output,
        ?render,
        quality = abi::quality_name(quality),
        flags = format_args!("{flags:#x}"),
        ms = began.elapsed().as_millis() as u64,
        "XeSS: a context initialised"
    );
    let made = Arc::new(Live { handle, config, scales: Mutex::new(None) });
    // The one before goes once the lists that recorded it have run (they hold it).
    let _before = live.replace(made.clone());
    Ok(made)
}

fn once_failed(why: &str) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!("XeSS: {why}; the title's upscaled picture is not written (said once; counted)");
    }
}

/// `FfxApiResourceState` bits as legacy D3D12 states (as [`crate::fsr`]).
fn legacy_state(state: u32) -> u32 {
    const MAP: [(u32, u32); 9] = [
        (ffx::STATE_UNORDERED_ACCESS, 0x8),
        (ffx::STATE_COMPUTE_READ, 0x40),
        (1 << 3, 0x80),
        (1 << 4, 0x800),
        (1 << 5, 0x400),
        (1 << 6, 0x200),
        (1 << 8, 0x4),
        (1 << 9, 0x10),
        (1 << 0, 0),
    ];
    MAP.iter().filter(|(bit, _)| state & bit != 0).fold(0, |s, (_, legacy)| s | legacy)
}

/// What the card's time in an XeSS upscaling goes under (`crate::cardzones`).
pub(crate) const CARD_UPSCALING: &str = "layer: XeSS upscaling";

fn read<T: Copy>(desc: *const u8, offset: usize) -> T {
    // SAFETY: a field of the description the title passed, by the layout of `ffx_upscale.h`.
    unsafe { desc.add(offset).cast::<T>().read_unaligned() }
}

// The places of the dispatch's resources (`ffxDispatchDescUpscale`).
const COLOUR: usize = 0;
const DEPTH: usize = 1;
const MOTION: usize = 2;
const EXPOSURE: usize = 3;
const REACTIVE: usize = 4;
const OUTPUT: usize = 6;

/// `ffxDispatch` on an XeSS context: the upscaling recorded by XeSS into the title's host list
/// where the dispatch stands, with the host list and host resources in place of the title's,
/// and the layer's sharpening behind it ([`crate::sharpen`]; XeSS has none).
pub(crate) fn dispatch(ctx: &Context, ctx_flags: u32, desc: *const u8, title_list: This, handed: crate::dlss::Handed) -> u32 {
    let _zone = palmline_tracy::zone!("upscaler: XeSS dispatch");
    // `FfxApiResource`: the resource first, its state at 0x28, 0x30 bytes each, from 0x18.
    let named: [This; 7] = std::array::from_fn(|i| read::<usize>(desc, 0x18 + 0x30 * i) as This);
    let stated: [u32; 7] = std::array::from_fn(|i| read::<u32>(desc, 0x18 + 0x30 * i + 0x28));
    let jitter: [f32; 2] = [read(desc, 0x168), read(desc, 0x16C)];
    let scale: [f32; 2] = [read(desc, 0x170), read(desc, 0x174)];
    let render: [u32; 2] = [read(desc, 0x178), read(desc, 0x17C)];
    let upscale: [u32; 2] = [read(desc, 0x180), read(desc, 0x184)];
    // The title's reset or a change of size since the last dispatch, and a
    // sound pre-exposure (`crate::dlss::Handed`).
    let pre_exposure = handed.pre_exposure;
    let reset = handed.reset;
    let asked = asked();
    let exposure_texture = !named[EXPOSURE].is_null();
    let responsive = asked.reactive && !named[REACTIVE].is_null();
    let flags = init_flags(ctx_flags, exposure_texture, responsive);
    let used = |i: usize| {
        !named[i].is_null()
            && match i {
                EXPOSURE => flags & abi::INIT_EXPOSURE_SCALE_TEXTURE != 0,
                REACTIVE => flags & abi::INIT_RESPONSIVE_PIXEL_MASK != 0,
                COLOUR | DEPTH | MOTION | OUTPUT => true,
                _ => false,
            }
    };
    let live = match settle(ctx, render, upscale, flags) {
        Ok(live) => live,
        Err(why) => {
            once_failed(&why);
            return ffx::ERROR;
        }
    };
    let velocity = [0, 1].map(|i| (if scale[i] == 0.0 { 1.0 } else { scale[i] }) * asked.mvec[i]);
    let multiplier = if pre_exposure.is_finite() && pre_exposure > 0.0 { 1.0 / pre_exposure } else { 1.0 };
    let jitter = [0, 1].map(|i| jitter[i] * asked.jitter[i]);
    let Some(lib) = LIB.get() else { return ffx::ERROR };
    let mut code = ffx::ERROR;
    let mut ran = false;
    crate::list::with_state(title_list, |list, state| {
        ran = true;
        // XeSS reads its inputs in the non-pixel shader resource state and writes its output in
        // unordered access: each resource stated as the title states it where that holds, else
        // moved for the upscaling and back (as `crate::fsr`).
        let needs = |i: usize| if i == OUTPUT { ffx::STATE_UNORDERED_ACCESS } else { ffx::STATE_COMPUTE_READ };
        let moved: Vec<(usize, u32, u32)> = (0..7)
            .filter(|&i| used(i) && crate::resource::host_side(named[i]).is_some())
            .filter(|&i| stated[i] & needs(i) == 0)
            .map(|i| (i, legacy_state(stated[i]), legacy_state(needs(i))))
            .collect();
        for &(i, from, to) in &moved {
            crate::barriers::title_transition(list, named[i] as usize, u32::MAX, from, to);
        }
        let host: [Option<&windows::Win32::Graphics::Direct3D12::ID3D12Resource>; 7] = std::array::from_fn(|i| match i {
            _ if !used(i) => None,
            OUTPUT => crate::dlss::output_resource(list, named[i]),
            _ => crate::dlss::input_resource(list, named[i]),
        });
        let raw = |i: usize| host[i].map_or(std::ptr::null_mut(), |r| r.as_raw());
        let result = if [COLOUR, DEPTH, MOTION, OUTPUT].iter().all(|&i| host[i].is_some()) {
            crate::cardzones::own(list, CARD_UPSCALING);
            let params = abi::ExecuteParams {
                color: raw(COLOUR),
                velocity: raw(MOTION),
                depth: raw(DEPTH),
                exposure_scale: raw(EXPOSURE),
                responsive_mask: raw(REACTIVE),
                output: raw(OUTPUT),
                jitter_x: jitter[0],
                jitter_y: jitter[1],
                exposure: 1.0,
                reset_history: u32::from(reset),
                input_width: render[0],
                input_height: render[1],
                color_base: abi::Size::default(),
                motion_base: abi::Size::default(),
                depth_base: abi::Size::default(),
                responsive_base: abi::Size::default(),
                reserved0: abi::Size::default(),
                output_base: abi::Size::default(),
                descriptor_heap: std::ptr::null_mut(),
                descriptor_heap_offset: 0,
            };
            let _xess = lock();
            let mut scales = live.scales.lock().unwrap_or_else(|e| e.into_inner());
            let mut set = abi::SUCCESS;
            if *scales != Some((velocity, multiplier)) {
                // SAFETY: a live, initialised context.
                set = unsafe { (lib.set_velocity_scale)(live.handle.0, velocity[0], velocity[1]) };
                if abi::ok(set) {
                    // SAFETY: as above.
                    set = unsafe { (lib.set_exposure_multiplier)(live.handle.0, multiplier) };
                }
                if abi::ok(set) {
                    *scales = Some((velocity, multiplier));
                }
            }
            Some(if abi::ok(set) {
                // SAFETY: a live, initialised context; an open list; textures that live until
                // the list has run (the list holds them).
                unsafe { (lib.execute)(live.handle.0, list.list.as_raw(), &params) }
            } else {
                set
            })
        } else {
            SKIPPED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    "XeSS: a dispatch recorded nothing; its colour, depth, motion vectors or output has no host copy, and the \
                     output keeps what it had (said once; counted)"
                );
            }
            None
        };
        for &(i, from, to) in &moved {
            crate::barriers::title_transition(list, named[i] as usize, u32::MAX, to, from);
        }
        let Some(result) = result else { return };
        // XeSS left the list with its own heaps, root signature and pipeline.
        state.after_foreign(list);
        // The list's run needs the context: destroyed only after it.
        list.hold(Box::new(live.clone()));
        if !abi::ok(result) {
            once_failed(&format!("xessD3D12Execute: {} ({result})", abi::result_name(result)));
            crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
            return;
        }
        EVALUATED.fetch_add(1, Relaxed);
        code = ffx::OK;
        crate::sharpen::record(list, state, raw(OUTPUT), ctx_flags & 1 != 0);
        // The frame's depth, motion vectors and camera, for the frame generated at its present.
        crate::dlssfg::dispatched(
            list,
            title_list,
            &crate::dlssfg::Dispatched {
                depth: named[DEPTH],
                vectors: named[MOTION],
                render,
                upscale,
                vectors_scale: scale,
                jitter: [read(desc, 0x168), read(desc, 0x16C)],
                reset,
                planes: [read(desc, 0x19C), read(desc, 0x1A0)],
                fov: read(desc, 0x1A4),
                depth_inverted: ctx_flags & (1 << 3) != 0,
                vectors_jittered: ctx_flags & (1 << 2) != 0,
                vectors_at_output: ctx_flags & (1 << 1) != 0,
            },
        );
        crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
    });
    if !ran {
        SKIPPED.fetch_add(1, Relaxed);
    }
    let first = EVALUATED.load(Relaxed) > 0 && !SAID_FIRST.swap(true, Relaxed);
    if first {
        tracing::info!(
            ?render,
            output = ?upscale,
            quality = abi::quality_name(live.config.quality),
            flags = format_args!("{:#x}", live.config.flags),
            ?jitter,
            ?velocity,
            exposure_multiplier = multiplier,
            "XeSS: the first upscaling recorded in place of the title's FidelityFX"
        );
    }
    code
}

static SAID_FIRST: AtomicBool = AtomicBool::new(false);

/// The XeSS part of the upscaler's report line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) -> String {
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    format!(
        "XeSS {:.2} recorded, {:.2} failed, {:.2} with nothing recorded; since the start {} contexts initialised, {} destroyed",
        per(&EVALUATED),
        per(&FAILED),
        per(&SKIPPED),
        INITIALISED.load(Relaxed),
        DESTROYED.load(Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HDR: u32 = 1 << 0;
    const DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
    const MV_JITTERED: u32 = 1 << 2;
    const DEPTH_INVERTED: u32 = 1 << 3;
    const AUTO_EXPOSURE: u32 = 1 << 5;

    #[test]
    fn flags_follow_the_titles_fidelityfx_flags() {
        let hdr_inverted = HDR | DEPTH_INVERTED;
        assert_eq!(init_flags(hdr_inverted, true, false), abi::INIT_INVERTED_DEPTH | abi::INIT_EXPOSURE_SCALE_TEXTURE);
        assert_eq!(init_flags(hdr_inverted, false, false), abi::INIT_INVERTED_DEPTH);
        assert_eq!(init_flags(hdr_inverted | AUTO_EXPOSURE, true, false), abi::INIT_INVERTED_DEPTH | abi::INIT_ENABLE_AUTOEXPOSURE);
        assert_eq!(
            init_flags(DISPLAY_RESOLUTION_MV | MV_JITTERED, true, true),
            abi::INIT_HIGH_RES_MV | abi::INIT_JITTERED_MV | abi::INIT_LDR_INPUT_COLOR | abi::INIT_RESPONSIVE_PIXEL_MASK
        );
        // LDR colour takes no exposure.
        assert_eq!(init_flags(AUTO_EXPOSURE, true, false), abi::INIT_LDR_INPUT_COLOR);
    }

    /// Sizes in the shape XeSS answers for 2560x1440 (made up for the test, not Intel's).
    fn sizes_1440p() -> Vec<(u32, Sizes)> {
        let at = |w: u32, h: u32| Some([[w, h], [w * 9 / 10, h * 9 / 10], [w * 11 / 10, h * 11 / 10]]);
        vec![
            (abi::QUALITY_AA, Some([[2560, 1440], [2560, 1440], [2560, 1440]])),
            (abi::QUALITY_ULTRA_QUALITY_PLUS, at(1969, 1108)),
            (abi::QUALITY_ULTRA_QUALITY, at(1707, 960)),
            (abi::QUALITY_QUALITY, at(1506, 847)),
            (abi::QUALITY_BALANCED, at(1280, 720)),
            (abi::QUALITY_PERFORMANCE, at(1113, 626)),
            (abi::QUALITY_ULTRA_PERFORMANCE, None),
        ]
    }

    #[test]
    fn the_quality_follows_the_scene_size() {
        let s = sizes_1440p();
        assert_eq!(pick_quality([2560, 1440], [2560, 1440], &s, None), Some(abi::QUALITY_AA));
        assert_eq!(pick_quality([1706, 960], [2560, 1440], &s, None), Some(abi::QUALITY_ULTRA_QUALITY));
        assert_eq!(pick_quality([1280, 720], [2560, 1440], &s, None), Some(abi::QUALITY_BALANCED));
        assert_eq!(pick_quality([640, 360], [2560, 1440], &s, None), None);
        assert_eq!(pick_quality([2600, 1440], [2560, 1440], &s, None), None);
        assert_eq!(pick_quality([0, 720], [2560, 1440], &s, None), None);
    }

    #[test]
    fn the_current_quality_stays_while_it_holds_the_scene() {
        let s = sizes_1440p();
        assert_eq!(pick_quality([1160, 660], [2560, 1440], &s, None), Some(abi::QUALITY_PERFORMANCE));
        assert_eq!(pick_quality([1160, 660], [2560, 1440], &s, Some(abi::QUALITY_BALANCED)), Some(abi::QUALITY_BALANCED));
        assert_eq!(pick_quality([1506, 847], [2560, 1440], &s, Some(abi::QUALITY_PERFORMANCE)), Some(abi::QUALITY_QUALITY));
    }

    #[test]
    fn multipliers_are_read_as_pairs() {
        assert_eq!(pair(None), [1.0, 1.0]);
        assert_eq!(pair(Some("-1")), [-1.0, -1.0]);
        assert_eq!(pair(Some(" 1 , -1 ")), [1.0, -1.0]);
        assert_eq!(pair(Some("x,1")), [1.0, 1.0]);
        assert_eq!(pair(Some("1,2,3")), [1.0, 1.0]);
    }

    #[test]
    fn the_library_is_named_or_beside_the_executable() {
        assert_eq!(library_path(Some(r"D:\Games\X\libxess.dll"), None), Ok(PathBuf::from(r"D:\Games\X\libxess.dll")));
        assert_eq!(library_path(Some(r"D:\Games\X"), None), Ok(Path::new(r"D:\Games\X").join(LIBRARY)));
        assert!(library_path(None, None).is_err());
        assert!(library_path(Some("  "), Some(Path::new(r"Z:\nowhere"))).is_err());
    }
}
