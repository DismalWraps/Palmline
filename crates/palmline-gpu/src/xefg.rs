//! Intel XeSS Frame Generation (XeSS-FG), 2x, with Intel's latency reduction
//! (XeLL): one more frame generator beside FSR, MVFG and DLSS, for every card
//! Intel's library runs on (Intel, NVIDIA and AMD alike). Off by default and
//! experimental: taken only where asked, for the whole run
//! (`PALMLINE_XESS_FG=2`), as its swap chain is made in place of ours.
//!
//! Intel's swap chain is a proxy made in place of ours ([`swap_chain`]); it
//! presents and paces the generated frame itself, so while a session owns the
//! swap chain the layer's own frame generation (`crate::dlssfg`), Anti-Lag 2
//! and Reflex stand aside: one generator, one latency provider. Generated
//! frames are never counted in the frame rate the layer shows or logs: the 5 s
//! line below says what Intel reported it showed, apart.
//!
//! The inputs of a frame are the layer's copies of the depth and motion
//! vectors made at the upscaler dispatch (`crate::dlssfg::dispatched`, so one
//! of DLSS, FSR, XeSS or DittoSR must answer the title's upscaler), moved to
//! "submitted" only when the title submits the list holding that copy, and
//! taken once by the next present (`crate::dlssfg::take_for_xefg`). The
//! colour without the interface is the capture in front of the title's
//! interface composite (`crate::hudless`) when there is one for this present,
//! else the picture before the interface planes. Every tag, the present id
//! and the present itself happen on the presenting thread under one lock.
//!
//! Card order: tags are "valid only now", so Intel records its reads into
//! the present's copy list. That list goes to the graphics queue behind
//! every compute flight in the air (`crate::host::Host::xefg_order`) and
//! holds the copies until it has run; the copies come from a ring whose
//! entries are written again only once nothing in flight holds them. A
//! present that ran a queue past an unmet title wait
//! (`crate::queue::unmet_at_present`) has inputs of unknown order: it is not
//! tagged and the next one starts a new history.
//!
//! Teardown ([`retire`]) runs after the caller settled the card and dropped
//! every proxy reference: XeFG first, then XeLL, as Intel asks. A failed
//! destroy leaves the contexts and refuses any new session for the run.
//!
//! Nothing of Intel's is part of this program. `libxess_fg.dll` and
//! `libxell.dll` (XeSS SDK 2.1 or later, binary-only under Intel's licence)
//! are loaded from the folder the XeSS upscaler's library is found in
//! (`PALMLINE_XESS_PATH`, its folder or a file in it, else `xess\` beside
//! `palmline.exe`), each checked for a valid signature first
//! (`PALMLINE_XESS_VERIFY=0` skips that, as for `libxess.dll`), and only from
//! that folder and System32.
//!
//! Ported from BeanStalknJimmy's LarpCity-1.3.1-AMD-XeSS (f8d9dad and its
//! review fixes 8d9c5f3, GPL-3.0), whose ABI declarations follow Intel's SDK
//! 3.0.2 headers in their first Rust form by MrEikka (jaxe) as ported by
//! iceboerg00; the same 2x + XeLL design as Avennitro10's larpcity-xess-fg.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_STATES, ID3D12CommandQueue, ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{DXGI_SWAP_CHAIN_DESC1, IDXGIFactory2, IDXGISwapChain3, IDXGISwapChain4};
use windows::core::{GUID, Interface};

type Handle = *mut c_void;
type LogFn = unsafe extern "C" fn(*const c_char, i32, *mut c_void);

/// The switch: `2` asks for XeSS frame generation 2x for the run.
const SWITCH: &str = "PALMLINE_XESS_FG";

const SUCCESS: i32 = 0;
const INIT_INVERTED_DEPTH: u32 = 1 << 0;
const INIT_HIGH_RES_MV: u32 = 1 << 2;
const INIT_JITTERED_MV: u32 = 1 << 4;
const RES_HUDLESS_COLOR: u32 = 0;
const RES_DEPTH: u32 = 1;
const RES_MOTION_VECTOR: u32 = 2;
const RV_ONLY_NOW: u32 = 1;
const UI_MODE_BACKBUFFER_HUDLESS: u32 = 4;
const LOG_WARNING: i32 = 2;
const XELL_SIMULATION_START: u32 = 0;
const XELL_SIMULATION_END: u32 = 1;
const XELL_RENDERSUBMIT_START: u32 = 2;
const XELL_RENDERSUBMIT_END: u32 = 3;
const XELL_PRESENT_START: u32 = 4;
const XELL_PRESENT_END: u32 = 5;

/// One interpolated frame: 2x, the count Intel offers on every card maker's
/// card.
const INTERPOLATED: u32 = 1;

/// The two libraries, loaded in this order.
const XELL_LIBRARY: &str = "libxell.dll";
const FG_LIBRARY: &str = "libxess_fg.dll";

#[repr(C)]
struct InitParams {
    application_swap_chain: *mut c_void,
    init_flags: u32,
    max_interpolated_frames: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
    ui_mode: u32,
}

#[repr(C)]
struct ResourceData {
    kind: u32,
    validity: u32,
    base: [u32; 2],
    size: [u32; 2],
    resource: *mut c_void,
    incoming_state: i32,
}

#[repr(C)]
struct FrameConstants {
    view: [f32; 16],
    projection: [f32; 16],
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    reset_history: u32,
    frame_render_time: f32,
}

#[repr(C)]
#[derive(Default)]
struct PresentStatus {
    frames_presented: u32,
    frame_gen_result: i32,
    is_frame_gen_enabled: u32,
}

#[repr(C)]
#[derive(Default)]
struct Properties {
    required_descriptor_count: u32,
    temp_buffer_heap_size: u64,
    temp_texture_heap_size: u64,
    constant_buffer_size: u64,
    max_supported_interpolations: u32,
}

#[repr(C)]
#[derive(Default)]
struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    reserved: u16,
}

#[repr(C)]
struct SleepParams {
    minimum_interval_us: u32,
    /// `bLowLatencyMode` is bit 0.
    bits: u32,
}

// Layouts of xefg_swapchain_d3d12.h / xefg_swapchain.h / xell.h (pack 8, x64).
const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<InitParams>() == 72);
    assert!(offset_of!(InitParams, init_flags) == 8);
    assert!(offset_of!(InitParams, temp_buffer_heap) == 24);
    assert!(offset_of!(InitParams, pipeline_library) == 56);
    assert!(offset_of!(InitParams, ui_mode) == 64);
    assert!(size_of::<ResourceData>() == 40);
    assert!(offset_of!(ResourceData, resource) == 24);
    assert!(offset_of!(ResourceData, incoming_state) == 32);
    assert!(size_of::<FrameConstants>() == 152);
    assert!(offset_of!(FrameConstants, reset_history) == 144);
    assert!(size_of::<Properties>() == 40);
    assert!(offset_of!(Properties, max_supported_interpolations) == 32);
    assert!(size_of::<PresentStatus>() == 12);
    assert!(size_of::<SleepParams>() == 8);
};

struct Api {
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    set_logging: unsafe extern "C" fn(Handle, i32, LogFn, *mut c_void) -> i32,
    set_latency: unsafe extern "C" fn(Handle, Handle) -> i32,
    init_from_desc:
        unsafe extern "C" fn(Handle, HWND, *const DXGI_SWAP_CHAIN_DESC1, *const c_void, *mut c_void, *mut c_void, *const InitParams) -> i32,
    swap_chain_ptr: unsafe extern "C" fn(Handle, *const GUID, *mut *mut c_void) -> i32,
    properties: unsafe extern "C" fn(Handle, *mut Properties) -> i32,
    set_interpolated: unsafe extern "C" fn(Handle, u32) -> i32,
    set_enabled: unsafe extern "C" fn(Handle, u32) -> i32,
    tag_resource: unsafe extern "C" fn(Handle, *mut c_void, u32, *const ResourceData) -> i32,
    tag_constants: unsafe extern "C" fn(Handle, u32, *const FrameConstants) -> i32,
    set_present_id: unsafe extern "C" fn(Handle, u32) -> i32,
    last_status: unsafe extern "C" fn(Handle, *mut PresentStatus) -> i32,
    destroy: unsafe extern "C" fn(Handle) -> i32,
    xell_create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    xell_sleep_mode: unsafe extern "C" fn(Handle, *const SleepParams) -> i32,
    xell_sleep: unsafe extern "C" fn(Handle, u32) -> i32,
    xell_marker: unsafe extern "C" fn(Handle, u32, u32) -> i32,
    xell_destroy: unsafe extern "C" fn(Handle) -> i32,
    version: String,
    folder: PathBuf,
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// No new session for the rest of the run (a failed destroy, a failed load).
static REFUSED: AtomicBool = AtomicBool::new(false);
/// A session owns the swap chain (read without [`SESSION`]'s lock).
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// Held across `xellSleep` (never with [`SESSION`] or the presenter's lock
/// held), and by [`retire`] before XeLL is destroyed.
static SLEEPING: Mutex<()> = Mutex::new(());

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What `PALMLINE_XESS_FG` asks: `Some(true)` for 2x, `Some(false)` for
/// off (unset, empty, `0`, `off`), `None` for anything else (refused, said).
fn parse_request(value: Option<&str>) -> Option<bool> {
    match value.map(str::trim) {
        None | Some("" | "0" | "off" | "OFF" | "Off") => Some(false),
        Some("2" | "2x" | "2X" | "on" | "ON" | "On" | "1") => Some(true),
        Some(_) => None,
    }
}

/// XeSS frame generation was asked for this run (`PALMLINE_XESS_FG=2`), read
/// once and said.
fn asked() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let value = std::env::var(SWITCH).ok();
        match parse_request(value.as_deref()) {
            Some(true) => {
                tracing::warn!(
                    "XeSS frame generation 2x asked ({SWITCH}, experimental): Intel's swap chain presents; palmline's own \
                     frame generation, Anti-Lag 2 and Reflex stand aside while it does"
                );
                true
            }
            Some(false) => false,
            None => {
                tracing::warn!(
                    value = value.as_deref().unwrap_or(""),
                    "XeSS frame generation: {SWITCH} takes 2 (2x) or 0 (off); left off"
                );
                false
            }
        }
    })
}

/// XeSS FG was asked for this run and may still start.
pub(crate) fn wanted() -> bool {
    asked() && !REFUSED.load(Relaxed)
}

/// No new session for the rest of the run.
pub(crate) fn refuse() {
    REFUSED.store(true, Relaxed);
}

/// Intel's swap chain presents now.
#[inline]
pub(crate) fn active() -> bool {
    ACTIVE.load(Relaxed)
}

/// Swap chain formats XeSS FG takes: 8-bit SDR and HDR10. No FP16/scRGB.
pub(crate) fn supports(format: DXGI_FORMAT) -> bool {
    [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM].contains(&format)
}

/// The folder Intel's libraries are looked for in, the XeSS upscaler's
/// (`crate::xess`): `PALMLINE_XESS_PATH` (a folder, or a file in it), else
/// `xess` beside the executable.
fn folder_of(named: Option<&str>, beside_exe: Option<&Path>) -> Result<PathBuf, String> {
    match named.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) if p.to_ascii_lowercase().ends_with(".dll") => {
            Path::new(p).parent().map(Path::to_path_buf).ok_or_else(|| format!("{p} has no folder"))
        }
        Some(p) => Ok(PathBuf::from(p)),
        None => Ok(beside_exe.ok_or("the executable's folder is not known")?.join("xess")),
    }
}

fn folder() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().ok();
    folder_of(std::env::var("PALMLINE_XESS_PATH").ok().as_deref(), exe.as_deref().and_then(Path::parent))
}

fn load() -> Result<Api, String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };
    let dir = folder()?;
    let open = |name: &str| -> Result<_, String> {
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!("no {}", path.display()));
        }
        crate::xess::verify_signature(&path)?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a terminated full path; dependencies only from its folder
        // and System32.
        let module = unsafe {
            LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
        };
        if module.is_null() {
            return Err(format!("{} not loaded ({})", path.display(), std::io::Error::last_os_error()));
        }
        // The module mapped is the file checked (no earlier module of that
        // name stood in for it).
        let mut buf = vec![0u16; 32_768];
        // SAFETY: a loaded module and writable storage.
        let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let mapped = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len.min(buf.len())]));
        let same = mapped.canonicalize().ok().zip(path.canonicalize().ok()).is_some_and(|(a, b)| a == b);
        if !same {
            return Err(format!("{name} mapped from {}, not {}", mapped.display(), path.display()));
        }
        Ok(module)
    };
    let xell = open(XELL_LIBRARY)?;
    let fg = open(FG_LIBRARY)?;
    let find = |m, name: &CStr| -> Result<usize, String> {
        // SAFETY: a loaded module and a terminated name.
        unsafe { GetProcAddress(m, name.as_ptr().cast()) }
            .map(|f| f as usize)
            .ok_or_else(|| format!("no {}", name.to_string_lossy()))
    };
    macro_rules! f {
        ($m:expr, $n:literal) => {
            // SAFETY: the SDK export of the field's signature (headers above).
            unsafe { std::mem::transmute::<usize, _>(find($m, $n)?) }
        };
    }
    let get_version: unsafe extern "C" fn(*mut Version) -> i32 = f!(fg, c"xefgSwapChainGetVersion");
    let mut v = Version::default();
    // SAFETY: room for the answer.
    let version = if unsafe { get_version(&mut v) } == SUCCESS {
        format!("{}.{}.{}", v.major, v.minor, v.patch)
    } else {
        "unknown".into()
    };
    Ok(Api {
        create: f!(fg, c"xefgSwapChainD3D12CreateContext"),
        set_logging: f!(fg, c"xefgSwapChainSetLoggingCallback"),
        set_latency: f!(fg, c"xefgSwapChainSetLatencyReduction"),
        init_from_desc: f!(fg, c"xefgSwapChainD3D12InitFromSwapChainDesc"),
        swap_chain_ptr: f!(fg, c"xefgSwapChainD3D12GetSwapChainPtr"),
        properties: f!(fg, c"xefgSwapChainGetProperties"),
        set_interpolated: f!(fg, c"xefgSwapChainSetNumInterpolatedFrames"),
        set_enabled: f!(fg, c"xefgSwapChainSetEnabled"),
        tag_resource: f!(fg, c"xefgSwapChainD3D12TagFrameResource"),
        tag_constants: f!(fg, c"xefgSwapChainTagFrameConstants"),
        set_present_id: f!(fg, c"xefgSwapChainSetPresentId"),
        last_status: f!(fg, c"xefgSwapChainGetLastPresentStatus"),
        destroy: f!(fg, c"xefgSwapChainDestroy"),
        xell_create: f!(xell, c"xellD3D12CreateContext"),
        xell_sleep_mode: f!(xell, c"xellSetSleepMode"),
        xell_sleep: f!(xell, c"xellSleep"),
        xell_marker: f!(xell, c"xellAddMarkerData"),
        xell_destroy: f!(xell, c"xellDestroyContext"),
        version,
        folder: dir,
    })
}

fn api() -> Option<&'static Api> {
    match API.get_or_init(load) {
        Ok(api) => Some(api),
        Err(why) => {
            if !REFUSED.swap(true, Relaxed) {
                tracing::warn!(why, "XeSS frame generation: not loaded; frames are presented as they are");
            }
            None
        }
    }
}

unsafe extern "C" fn log(message: *const c_char, level: i32, _: *mut c_void) {
    if message.is_null() {
        return;
    }
    // SAFETY: the SDK passes a terminated message for the call.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    if level >= 3 {
        tracing::warn!(%text, "XeSS frame generation (Intel)");
    } else {
        tracing::info!(%text, "XeSS frame generation (Intel)");
    }
}

/// Why a present went without generation, counted for the 5 s line.
#[derive(Clone, Copy)]
enum Skip {
    NoSleep,
    NoInputs,
    Kind,
    Unordered,
    Hudless,
    TagFailed,
}

#[derive(Default)]
struct Meter {
    presents: u32,
    shown: u64,
    tagged: u32,
    generated: u32,
    failed: u32,
    skipped: [u32; 6],
    pauses: u32,
    sleep_ms: f64,
    sleep_longest_ms: f32,
    longest_ms: f32,
    over_50: u32,
    last: Option<Instant>,
    start: Option<Instant>,
}

impl Meter {
    fn presented(&mut self, shown: u32) {
        let now = Instant::now();
        let start = *self.start.get_or_insert(now);
        if let Some(last) = self.last {
            let ms = now.duration_since(last).as_secs_f32() * 1000.0;
            self.longest_ms = self.longest_ms.max(ms);
            self.over_50 += u32::from(ms > 50.0);
        }
        self.last = Some(now);
        self.presents += 1;
        self.shown += u64::from(shown.max(1));
        self.generated += u32::from(shown > 1);
        let secs = now.duration_since(start).as_secs_f64();
        if secs >= 5.0 {
            let s = self.skipped;
            tracing::info!(
                title_presents_per_s = format_args!("{:.1}", f64::from(self.presents) / secs),
                intel_shown_per_s = format_args!("{:.1}", self.shown as f64 / secs),
                tagged = self.tagged,
                generated = self.generated,
                failed = self.failed,
                pauses = self.pauses,
                no_sleep = s[0],
                no_inputs = s[1],
                other_kind = s[2],
                unordered = s[3],
                hudless_mismatch = s[4],
                tag_failed = s[5],
                longest_present_gap_ms = format_args!("{:.1}", self.longest_ms),
                gaps_over_50ms = self.over_50,
                xell_wait_ms_avg = format_args!("{:.2}", self.sleep_ms / f64::from(self.presents.max(1))),
                xell_wait_ms_max = format_args!("{:.1}", self.sleep_longest_ms),
                "XeSS frame generation: last 5 s (title presents are the frame rate; Intel's shown pictures are not counted in it)"
            );
            *self = Meter { last: self.last, start: Some(now), ..Meter::default() };
        }
    }
}

/// The running pair of contexts and the frame they carry.
struct Session {
    fg: Handle,
    xell: Handle,
    /// The proxy swap chain this session made (its address): every call is
    /// for the presenter holding exactly this one.
    chain: usize,
    flags: u32,
    /// The id of the frame being built: given to `xellSleep`, its markers,
    /// its tags and the present that shows it. Starts at 1.
    id: u32,
    /// `xellSleep` ran for `id`.
    slept: bool,
    /// Every tag and the constants of `id` succeeded.
    tagged: bool,
    enabled: bool,
    /// The next tagged frame starts a new history.
    reset: bool,
    /// `crate::queue::unmet_at_present` at the last present.
    unmet: u64,
    meter: Meter,
}

// SAFETY: the handles are Intel's thread-safe contexts, used under SESSION.
unsafe impl Send for Session {}

impl Session {
    fn skip(&mut self, api: &Api, why: Skip) {
        self.meter.skipped[why as usize] += 1;
        self.tagged = false;
        self.reset = true;
        self.set_enabled(api, false);
    }

    fn set_enabled(&mut self, api: &Api, on: bool) {
        if self.enabled == on {
            return;
        }
        // SAFETY: a live context.
        let code = unsafe { (api.set_enabled)(self.fg, u32::from(on)) };
        if code != SUCCESS {
            warn_some(format_args!("xefgSwapChainSetEnabled({on}) failed ({code}); generation paused"));
            self.enabled = false;
            self.reset = true;
            return;
        }
        self.enabled = on;
        if !on {
            self.meter.pauses += 1;
        }
    }
}

fn warn_some(what: std::fmt::Arguments<'_>) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 20 {
        tracing::warn!("XeSS frame generation: {what}");
    }
}

/// Undoes a partly made session in reverse order. Returns whether the XeFG
/// context is known gone (false: it may still own a swap chain).
///
/// # Safety
/// Handles made by `api` and not used by anything else; no proxy reference.
unsafe fn unwind(api: &Api, fg: Handle, xell: Handle) -> bool {
    let mut clean = true;
    if !fg.is_null() {
        // SAFETY: as the caller says.
        let code = unsafe { (api.destroy)(fg) };
        if code != SUCCESS {
            tracing::warn!(code, "XeSS frame generation: xefgSwapChainDestroy failed; its contexts are left as they are");
            return false;
        }
    }
    if !xell.is_null() {
        // SAFETY: as the caller says; XeFG is gone, so XeLL may go.
        let code = unsafe { (api.xell_destroy)(xell) };
        if code != SUCCESS {
            tracing::warn!(code, "XeSS frame generation: xellDestroyContext failed");
            clean = false;
        }
    }
    clean
}

/// What [`swap_chain`] answers.
pub(crate) enum Made {
    /// Not asked, refused, or unsupported here: the caller makes its own.
    No,
    /// Intel's proxy now owns the window's swap chain.
    Intel(IDXGISwapChain3),
    /// Made in part and not cleanly undone: the window may be owned. The
    /// caller must not make another swap chain for it.
    Unsafe,
}

/// Intel's proxy swap chain for `hwnd`, made in place of the caller's.
pub(crate) fn swap_chain(
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Made {
    if !wanted() {
        return Made::No;
    }
    if lock(&SESSION).is_some() {
        // An earlier session was not retired: never two owners.
        tracing::warn!("XeSS frame generation: an earlier session still stands; frames are presented as they are");
        REFUSED.store(true, Relaxed);
        return Made::No;
    }
    if !supports(desc.Format) {
        tracing::warn!(
            format = desc.Format.0,
            "XeSS frame generation: this swap chain format is not supported (FP16/scRGB); frames are presented as they are"
        );
        return Made::No;
    }
    let Some(api) = api() else { return Made::No };
    let mut xell = null_mut();
    let mut fg = null_mut();
    let fail = |what: &str, code: i32, fg: Handle, xell: Handle| {
        tracing::warn!(code, "XeSS frame generation: {what}; frames are presented as they are");
        REFUSED.store(true, Relaxed);
        // SAFETY: handles made here, no proxy reference taken.
        if unsafe { unwind(api, fg, xell) } { Made::No } else { Made::Unsafe }
    };
    // SAFETY: the host device and room for the handle.
    let code = unsafe { (api.xell_create)(device.as_raw(), &mut xell) };
    if code != SUCCESS || xell.is_null() {
        return fail("XeLL could not be made", code, null_mut(), null_mut());
    }
    // Latency reduction on (Intel generates nothing without it), no interval:
    // the title's own cap paces the real frames.
    // SAFETY: a made XeLL context.
    let code = unsafe { (api.xell_sleep_mode)(xell, &SleepParams { minimum_interval_us: 0, bits: 1 }) };
    if code != SUCCESS {
        return fail("XeLL's low latency mode was refused", code, null_mut(), xell);
    }
    // SAFETY: as above.
    let code = unsafe { (api.create)(device.as_raw(), &mut fg) };
    if code != SUCCESS || fg.is_null() {
        return fail("not supported on this device", code, null_mut(), xell);
    }
    let flags = INIT_INVERTED_DEPTH;
    let params = InitParams {
        application_swap_chain: null_mut(),
        init_flags: flags,
        max_interpolated_frames: INTERPOLATED,
        creation_node_mask: 0,
        visible_node_mask: 0,
        temp_buffer_heap: null_mut(),
        buffer_heap_offset: 0,
        temp_texture_heap: null_mut(),
        texture_heap_offset: 0,
        pipeline_library: null_mut(),
        ui_mode: UI_MODE_BACKBUFFER_HUDLESS,
    };
    // SAFETY: live handles.
    unsafe {
        (api.set_logging)(fg, LOG_WARNING, log, null_mut());
    }
    // SAFETY: as above.
    let code = unsafe { (api.set_latency)(fg, xell) };
    if code != SUCCESS {
        return fail("XeLL could not be attached", code, fg, xell);
    }
    // SAFETY: live handles; the description, factory and queue outlive the call.
    let code = unsafe { (api.init_from_desc)(fg, hwnd, desc, null(), queue.as_raw(), factory.as_raw(), &params) };
    if code != SUCCESS {
        return fail("its swap chain could not be made", code, fg, xell);
    }
    let mut props = Properties::default();
    // SAFETY: a made context and room for the answer.
    let code = unsafe { (api.properties)(fg, &mut props) };
    if code != SUCCESS || props.max_supported_interpolations < INTERPOLATED {
        return fail("2x is not offered here", code, fg, xell);
    }
    // SAFETY: as above.
    let code = unsafe { (api.set_interpolated)(fg, INTERPOLATED) };
    if code != SUCCESS {
        return fail("one interpolated frame was refused", code, fg, xell);
    }
    let mut raw = null_mut();
    // SAFETY: a made context and room for the pointer.
    let code = unsafe { (api.swap_chain_ptr)(fg, &IDXGISwapChain4::IID, &mut raw) };
    if code != SUCCESS || raw.is_null() {
        return fail("its swap chain could not be had", code, fg, xell);
    }
    // SAFETY: the SDK hands out an IDXGISwapChain4 with a reference for us.
    let chain = unsafe { IDXGISwapChain4::from_raw(raw) };
    let Ok(chain3) = chain.cast::<IDXGISwapChain3>() else {
        drop(chain);
        return fail("its swap chain is no IDXGISwapChain3", -1, fg, xell);
    };
    drop(chain);
    tracing::info!(
        version = api.version,
        from = %api.folder.display(),
        most = props.max_supported_interpolations + 1,
        format = desc.Format.0,
        width = desc.Width,
        height = desc.Height,
        "XeSS frame generation: Intel's swap chain presents (2x; generation starts with the first complete frame)"
    );
    *lock(&SESSION) = Some(Session {
        fg,
        xell,
        chain: chain3.as_raw() as usize,
        flags,
        id: 1,
        slept: false,
        tagged: false,
        enabled: false,
        reset: true,
        unmet: crate::queue::unmet_at_present(),
        meter: Meter::default(),
    });
    ACTIVE.store(true, Relaxed);
    Made::Intel(chain3)
}

fn flat(m: [[f32; 4]; 4]) -> [f32; 16] {
    let mut out = [0.0; 16];
    for (i, row) in m.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(row);
    }
    out
}

const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// The inputs of a frame are complete and usable as Intel's.
fn usable(i: &crate::dlssfg::XefgInputs) -> bool {
    fits_copies(depth_size(i), i.depth_extent, i.vectors_size, i.vectors_extent)
}

/// The part of the depth copy read: render size (motion vectors may be at
/// output size).
fn depth_size(i: &crate::dlssfg::XefgInputs) -> [u32; 2] {
    if i.vectors_at_output { i.render } else { i.vectors_size }
}

fn fits_copies(depth: [u32; 2], depth_extent: (u64, u32), vectors: [u32; 2], vectors_extent: (u64, u32)) -> bool {
    let fits = |size: [u32; 2], (w, h): (u64, u32)| size.iter().all(|&s| s > 0) && u64::from(size[0]) <= w && size[1] <= h;
    fits(depth, depth_extent) && fits(vectors, vectors_extent)
}

fn input_flags(depth_inverted: bool, vectors_jittered: bool, vectors_at_output: bool) -> u32 {
    (if depth_inverted { INIT_INVERTED_DEPTH } else { 0 })
        | (if vectors_jittered { INIT_JITTERED_MV } else { 0 })
        | (if vectors_at_output { INIT_HIGH_RES_MV } else { 0 })
}

/// What the present copy list must keep until it has run.
pub(crate) type Keep = Box<dyn std::any::Any + Send>;

/// Tags the frame about to be presented through `chain`, on `list` (the
/// present's copy list, open, graphics queue): its depth and motion vectors,
/// and `hudless` in `hudless_state` (the back buffer's or the interface-free
/// capture's size `size`, in the swap chain's format). Returns what the list
/// must hold until it has run (the back buffer never: `keep_hudless` false
/// for it); `None` with nothing tagged.
pub(crate) fn tag(
    chain: &IDXGISwapChain3,
    list: &ID3D12GraphicsCommandList,
    hudless: &ID3D12Resource,
    hudless_state: D3D12_RESOURCE_STATES,
    size: [u32; 2],
    keep_hudless: bool,
) -> Option<Keep> {
    let mut session = lock(&SESSION);
    let s = session.as_mut().filter(|s| s.chain == chain.as_raw() as usize)?;
    let api = api()?;
    s.tagged = false;
    // This present's frame, taken once whether or not it is tagged: a frame's
    // inputs never serve a later present.
    let input = crate::dlssfg::take_for_xefg();
    let unmet = crate::queue::unmet_at_present();
    let ordered = std::mem::replace(&mut s.unmet, unmet) == unmet;
    if !s.slept || s.id == u32::MAX {
        s.skip(api, Skip::NoSleep);
        return input.map(|i| i.keep);
    }
    let Some(input) = input.filter(usable) else {
        s.skip(api, Skip::NoInputs);
        return None;
    };
    if !ordered {
        // A queue ran past a title wait at this present: the producer's order
        // of these inputs is unknown.
        s.skip(api, Skip::Unordered);
        return Some(input.keep);
    }
    let kind = input_flags(input.depth_inverted, input.vectors_jittered, input.vectors_at_output);
    if kind != s.flags {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                made = s.flags,
                frame = kind,
                "XeSS frame generation: the frame's depth or motion vectors are of another kind; presented as they are (said once)"
            );
        }
        s.skip(api, Skip::Kind);
        return Some(input.keep);
    }
    // SAFETY: a live resource.
    let desc = unsafe { hudless.GetDesc() };
    if (desc.Width, desc.Height) != (u64::from(size[0]), size[1]) {
        s.skip(api, Skip::Hudless);
        return Some(input.keep);
    }
    let id = s.id;
    // SAFETY: a live XeLL context; markers of the frame's id after its sleep.
    unsafe {
        (api.xell_marker)(s.xell, id, XELL_SIMULATION_END);
        (api.xell_marker)(s.xell, id, XELL_RENDERSUBMIT_START);
    }
    let data = |kind: u32, res: &ID3D12Resource, size: [u32; 2], state: D3D12_RESOURCE_STATES| ResourceData {
        kind,
        validity: RV_ONLY_NOW,
        base: [0, 0],
        size,
        resource: res.as_raw(),
        incoming_state: state.0,
    };
    let rest = crate::dlssfg::XEFG_INPUT_STATE;
    let (view, projection) = input.camera.map_or((IDENTITY, IDENTITY), |(v, p)| (flat(v), flat(p)));
    let constants = FrameConstants {
        view,
        projection,
        jitter: input.jitter,
        motion_scale: input.vectors_scale,
        reset_history: u32::from(input.reset || s.reset || !s.enabled),
        frame_render_time: 0.0,
    };
    let depth_size = depth_size(&input);
    let raw = list.as_raw();
    // SAFETY: a live context and an open list; the resources are held by the
    // list until it has run (returned below), and Intel records its copies
    // of them into it (valid only now).
    let code = unsafe {
        let mut code = (api.tag_resource)(s.fg, raw, id, &data(RES_DEPTH, &input.depth, depth_size, rest));
        if code == SUCCESS {
            code = (api.tag_resource)(s.fg, raw, id, &data(RES_MOTION_VECTOR, &input.vectors, input.vectors_size, rest));
        }
        if code == SUCCESS {
            code = (api.tag_resource)(s.fg, raw, id, &data(RES_HUDLESS_COLOR, hudless, size, hudless_state));
        }
        if code == SUCCESS {
            code = (api.tag_constants)(s.fg, id, &constants);
        }
        code
    };
    let keep: Keep = Box::new((input.keep, keep_hudless.then(|| hudless.clone())));
    if code != SUCCESS {
        warn_some(format_args!("a frame could not be tagged ({code}); presented as it is"));
        s.skip(api, Skip::TagFailed);
        // Some may have been recorded into the list before the failure.
        return Some(keep);
    }
    s.tagged = true;
    s.meter.tagged += 1;
    s.set_enabled(api, true);
    if s.enabled {
        s.reset = false;
    }
    Some(keep)
}

/// A present through `chain` that is not tagged (a frame read back at once):
/// its frame's inputs are taken and let go, and generation pauses for it.
pub(crate) fn not_tagged(chain: &IDXGISwapChain3) {
    let mut session = lock(&SESSION);
    drop(crate::dlssfg::take_for_xefg());
    if let Some(s) = session.as_mut().filter(|s| s.chain == chain.as_raw() as usize) {
        s.tagged = false;
        s.reset = true;
    }
}

/// Right before `chain.Present`: the frame's id handed to Intel. A present
/// without a complete frame keeps generation off.
pub(crate) fn before_present(chain: &IDXGISwapChain3) {
    let mut session = lock(&SESSION);
    let Some(s) = session.as_mut().filter(|s| s.chain == chain.as_raw() as usize) else { return };
    let Some(api) = api() else { return };
    if !s.tagged {
        // Untagged (a capture, a frame stepped aside): passed through.
        s.set_enabled(api, false);
    }
    // SAFETY: live contexts.
    unsafe {
        if s.slept {
            (api.xell_marker)(s.xell, s.id, XELL_RENDERSUBMIT_END);
        }
        let code = (api.set_present_id)(s.fg, s.id);
        if code != SUCCESS {
            warn_some(format_args!("xefgSwapChainSetPresentId failed ({code}); generation paused"));
            s.skip(api, Skip::TagFailed);
        }
        if s.slept {
            (api.xell_marker)(s.xell, s.id, XELL_PRESENT_START);
        }
    }
}

/// Right after `chain.Present` returned (`ok`): what Intel showed.
pub(crate) fn after_present(chain: &IDXGISwapChain3, ok: bool) {
    let mut session = lock(&SESSION);
    let Some(s) = session.as_mut().filter(|s| s.chain == chain.as_raw() as usize) else { return };
    let Some(api) = api() else { return };
    let mut status = PresentStatus::default();
    // SAFETY: live contexts and room for the answer.
    let code = unsafe {
        if s.slept {
            (api.xell_marker)(s.xell, s.id, XELL_PRESENT_END);
        }
        (api.last_status)(s.fg, &mut status)
    };
    s.meter.presented(if code == SUCCESS && ok { status.frames_presented } else { 1 });
    let failed = !ok || code != SUCCESS || (s.tagged && status.frame_gen_result < 0);
    if failed {
        s.meter.failed += 1;
        warn_some(format_args!(
            "a present failed or generated nothing (present ok {ok}, status {code}, result {}); generation paused, history reset",
            status.frame_gen_result
        ));
        s.skip(api, Skip::TagFailed);
    }
    if s.id == u32::MAX - 1 {
        // Never wrap an id Intel has seen: generation stays off.
        tracing::warn!("XeSS frame generation: present ids used up; frames are presented as they are");
    }
    s.id = s.id.saturating_add(1);
    s.slept = false;
    s.tagged = false;
}

/// At the end of the title's present call, with no layer lock held: XeLL's
/// wait before the next frame, then that frame's simulation starts.
pub(crate) fn after_title_present() {
    if !active() {
        return;
    }
    let _sleeping = lock(&SLEEPING);
    let (xell, id) = {
        let session = lock(&SESSION);
        let Some(s) = session.as_ref().filter(|s| !s.slept && s.id < u32::MAX) else { return };
        (s.xell, s.id)
    };
    let Some(api) = api() else { return };
    let started = Instant::now();
    // SAFETY: a live XeLL context: [`retire`] takes SLEEPING before it is
    // destroyed.
    let code = unsafe { (api.xell_sleep)(xell, id) };
    let ms = started.elapsed().as_secs_f32() * 1000.0;
    let mut session = lock(&SESSION);
    if let Some(s) = session.as_mut().filter(|s| s.xell == xell && s.id == id) {
        s.meter.sleep_ms += f64::from(ms);
        s.meter.sleep_longest_ms = s.meter.sleep_longest_ms.max(ms);
        if code == SUCCESS {
            s.slept = true;
            // SAFETY: as above.
            unsafe { (api.xell_marker)(xell, id, XELL_SIMULATION_START) };
        } else {
            warn_some(format_args!("xellSleep failed ({code})"));
        }
    }
}

/// Before the session's swap chain is resized (the caller settled the card,
/// so the lists that tagged have run): the next frame starts a new history.
pub(crate) fn resizing() {
    let mut session = lock(&SESSION);
    if let (Some(s), Some(api)) = (session.as_mut(), api()) {
        s.set_enabled(api, false);
        s.reset = true;
    }
}

/// Ends the session after the caller settled the card (`idle`: everything
/// sent to the queue Intel was given has run) and dropped every reference to
/// the proxy swap chain (and its buffers). Bounded: waits for a running XeLL
/// sleep at most `wait`. A failed destroy leaves the contexts and refuses any
/// new session in this run.
pub(crate) fn retire(why: &str, wait: Duration, idle: bool) {
    let Some(mut s) = lock(&SESSION).take() else { return };
    ACTIVE.store(false, Relaxed);
    let Some(api) = API.get().and_then(|a| a.as_ref().ok()) else { return };
    if !idle {
        // Intel's work may still read what it would free.
        tracing::warn!(why, "XeSS frame generation: the graphics queue did not finish in time; its contexts are left as they are");
        REFUSED.store(true, Relaxed);
        return;
    }
    let deadline = Instant::now() + wait;
    let sleeping = loop {
        match SLEEPING.try_lock() {
            Ok(g) => break Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => break Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(std::sync::TryLockError::WouldBlock) => break None,
        }
    };
    if sleeping.is_none() {
        tracing::warn!(why, "XeSS frame generation: XeLL still waits; its contexts are left as they are");
        REFUSED.store(true, Relaxed);
        return;
    }
    s.set_enabled(api, false);
    // SAFETY: no tag, sleep or present uses the handles (the session is taken
    // and SLEEPING held); the caller released every proxy reference.
    let clean = unsafe { unwind(api, s.fg, s.xell) };
    if clean {
        tracing::info!(why, "XeSS frame generation: session ended (XeFG, then XeLL destroyed)");
    } else {
        tracing::warn!(why, "XeSS frame generation: session not cleanly ended; no new session in this run");
        REFUSED.store(true, Relaxed);
    }
}

/// At the end of the process: ends a session on its own thread, waiting at
/// most `limit` for it. Never holds the end up beyond that.
pub fn shutdown(limit: Duration) {
    if !active() {
        return;
    }
    let (done, wait) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("palmline-xefg-end".into()).spawn(move || {
        if let Some(host) = crate::host::host() {
            host.xefg_end(limit);
        }
        let _ = done.send(());
    });
    if spawned.is_ok() && wait.recv_timeout(limit).is_err() {
        tracing::warn!("XeSS frame generation: not ended in time at exit; the process ends anyway");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_must_fit_their_copies() {
        let render = (1280, 720);
        let output = (2560, 1440);
        assert!(fits_copies([1280, 720], render, [1280, 720], render));
        assert!(fits_copies([1280, 720], render, [2560, 1440], output));
        assert!(!fits_copies([0, 720], render, [1280, 720], render));
        assert!(!fits_copies([1280, 720], render, [2560, 1440], render));
    }

    #[test]
    fn only_formats_intel_documents_are_taken() {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;
        assert!(supports(DXGI_FORMAT_R10G10B10A2_UNORM));
        assert!(supports(DXGI_FORMAT_R8G8B8A8_UNORM));
        assert!(!supports(DXGI_FORMAT_R16G16B16A16_FLOAT));
    }

    /// Off unless asked; 2x asked by `2`; 3x and more are not offered on
    /// every card maker's card and are refused, never lowered.
    #[test]
    fn the_switch_asks_for_2x_or_nothing() {
        for off in [None, Some(""), Some("0"), Some("off"), Some(" 0 ")] {
            assert_eq!(parse_request(off), Some(false), "{off:?}");
        }
        for on in [Some("2"), Some(" 2 "), Some("2x"), Some("on"), Some("1")] {
            assert_eq!(parse_request(on), Some(true), "{on:?}");
        }
        for other in [Some("3"), Some("4x"), Some("yes please")] {
            assert_eq!(parse_request(other), None, "{other:?}");
        }
    }

    /// The libraries' folder: the one `PALMLINE_XESS_PATH` names (or the
    /// folder of the file it names), else `xess` beside the executable.
    #[test]
    fn the_libraries_are_looked_for_where_the_upscalers_is() {
        let exe = Path::new(r"D:\palmline");
        assert_eq!(folder_of(Some(r"E:\sdk\bin"), Some(exe)).unwrap(), PathBuf::from(r"E:\sdk\bin"));
        assert_eq!(folder_of(Some(r"E:\sdk\bin\libxess.dll"), Some(exe)).unwrap(), PathBuf::from(r"E:\sdk\bin"));
        assert_eq!(folder_of(Some("  "), Some(exe)).unwrap(), exe.join("xess"));
        assert_eq!(folder_of(None, Some(exe)).unwrap(), exe.join("xess"));
        assert!(folder_of(None, None).is_err());
    }

    #[test]
    fn the_init_flags_follow_the_inputs() {
        assert_eq!(input_flags(true, false, false), INIT_INVERTED_DEPTH);
        assert_eq!(input_flags(true, true, true), INIT_INVERTED_DEPTH | INIT_JITTERED_MV | INIT_HIGH_RES_MV);
        assert_eq!(input_flags(false, false, false), 0);
    }
}
