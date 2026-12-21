//! Reflex (NVIDIA's low latency mode): the driver holds the title's update
//! thread at the start of a game tick until the card can take the frame that
//! tick makes, so the frame's input is read as late as it can be and no
//! frame waits in the queue behind another.
//!
//! The driver needs two things from an application: a call in which it may
//! sleep, just before a frame's simulation reads its input, and markers that
//! say where a frame's simulation, its submission and its present begin and
//! end, each with the frame's number. The title has neither (a console has
//! no such driver), so the layer gives both from what it knows of the
//! title's frame:
//!
//! - The sleep and the simulation's markers stand around the title's
//!   in-game tick (`palmline_game::hooks::Hooks::ingame_tick`), on its update
//!   thread: the tick runs the job graph that reads the pads, updates the
//!   game, then waits for the render thread and builds the frame's draws.
//! - The submission begins where the title's submit thread begins a frame
//!   (the origin event, [`crate::frame`]) and ends at its present; the
//!   present's markers stand around the layer's present of it. With frame
//!   generation that is where the frame is handed over: the driver puts the
//!   number on the swap chain's next present, whichever picture that shows.
//!
//! A frame's number is given at its tick and has to stand on its present,
//! which another thread makes a tick or two later. It goes there with the
//! frame, by the three places where the title hands a frame on:
//!
//! - The update thread flips the frame heaps once in the tick, when the
//!   render thread has finished the frame before and before it is let into
//!   this one ([`frame_built`]): the tick's number waits there for the
//!   render thread. A number still waiting from an earlier flip is of a
//!   frame the render thread never began.
//! - The render thread begins a frame by posting its token item to the
//!   submit thread ([`frame_posted`], `Hooks::post_frame_token`): the
//!   number joins a queue in the items' order, or with no number waiting
//!   (a frame no tick built: the loading screen) a new one does.
//! - The submit thread runs that item as the origin event and takes the
//!   queue's oldest number; the present that follows carries it.
//!
//! A tick that builds no frame (a change of the game's state) marks a
//! simulation whose number no present takes.
//!
//! The calls are NVAPI's (`nvapi64.dll`): the driver's own on Windows, and
//! under Proton dxvk-nvapi's, which hands them to vkd3d-proton's low latency
//! device (`VK_NV_low_latency2`). dxvk-nvapi numbers the frames anew in the
//! order it first sees each; vkd3d-proton takes the number 0 as none,
//! expects the presents' numbers to rise, and gives each submission the
//! lowest number of a simulation start above the last present's end. Numbers
//! from one counter, first marked at their ticks and presented in the ticks'
//! order, meet all of it; where frames of ticks and frames of none mix (into
//! and out of the loading screen) a present can come out of order, and
//! vkd3d-proton then leaves it without a number.
//!
//! The mode is asked for ([`set`]: off, on, or on with boost, which also
//! holds the card at its highest clock whatever the load) by the layer's
//! settings, at the start and from its menu while the title runs. What is
//! asked for is given to the driver by the title's thread that next comes
//! to a tick, an origin event or a present, so NVAPI is first called where
//! the host device is sure to be there, and is not loaded at all while the
//! mode stays off.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};
use std::mem::offset_of;
use std::time::{Duration, Instant};

use windows::core::Interface;

/// NVAPI's functions, by their numbers for `nvapi_QueryInterface`.
const INITIALIZE: u32 = 0x0150_E828;
const SET_SLEEP_MODE: u32 = 0xAC1C_A9E0;
const SLEEP: u32 = 0x852C_D1D2;
const SET_LATENCY_MARKER: u32 = 0xD998_4C05;
const GET_LATENCY: u32 = 0x1A58_7F9C;

/// `NV_SET_SLEEP_MODE_PARAMS_V1`.
#[repr(C)]
struct SleepMode {
    version: u32,
    low_latency: u8,
    boost: u8,
    /// The shortest frame the driver's sleep allows, 0 for no limit.
    minimum_interval_us: u32,
    use_markers: u8,
    use_min_queue_time: u8,
    reserved: [u8; 30],
}

/// `NV_LATENCY_MARKER_PARAMS_V1`.
#[repr(C)]
struct Marker {
    version: u32,
    frame: u64,
    kind: u32,
    reserved0: u64,
    reserved: [u8; 56],
}

const _: () = assert!(size_of::<SleepMode>() == 44 && size_of::<Marker>() == 88);

/// NVAPI's `NV_LATENCY_RESULT_PARAMS_V1` and its inline FrameReport.
#[repr(C)]
struct NvLatencyResult {
    version: u32,
    frame_report: [NvFrameReport; crate::slfg::abi::REFLEX_FRAME_REPORT_COUNT],
    reserved: [u8; 32],
}

#[repr(C)]
struct NvFrameReport {
    timing: FrameTiming,
    gpu_active_render_time_us: u32,
    gpu_frame_time_us: u32,
    camera_constructed_time: u64,
    cross_adapter_copy_time_us: u32,
    ai_frame_time_us: u32,
    reserved: [u8; 104],
}

type GetLatency = unsafe extern "C" fn(*mut c_void, *mut NvLatencyResult) -> i32;

const _: () = {
    assert!(size_of::<FrameTiming>() == 112);
    assert!(offset_of!(FrameTiming, frame_id) == 0);
    assert!(offset_of!(FrameTiming, input) == 8);
    assert!(offset_of!(FrameTiming, sim) == 16);
    assert!(offset_of!(FrameTiming, submit) == 32);
    assert!(offset_of!(FrameTiming, present) == 48);
    assert!(offset_of!(FrameTiming, driver) == 64);
    assert!(offset_of!(FrameTiming, os_queue) == 80);
    assert!(offset_of!(FrameTiming, gpu) == 96);
    assert!(size_of::<NvFrameReport>() == 240);
    assert!(offset_of!(NvFrameReport, timing) == 0);
    assert!(offset_of!(NvFrameReport, gpu_active_render_time_us) == 112);
    assert!(offset_of!(NvFrameReport, gpu_frame_time_us) == 116);
    assert!(offset_of!(NvFrameReport, camera_constructed_time) == 120);
    assert!(offset_of!(NvFrameReport, cross_adapter_copy_time_us) == 128);
    assert!(offset_of!(NvFrameReport, ai_frame_time_us) == 132);
    assert!(offset_of!(NvFrameReport, reserved) == 136);
    assert!(size_of::<NvLatencyResult>() == 15_400);
    assert!(offset_of!(NvLatencyResult, version) == 0);
    assert!(offset_of!(NvLatencyResult, frame_report) == 8);
    assert!(offset_of!(NvLatencyResult, reserved) == 15_368);
};

/// A structure's version word: its size, and version 1 above it.
const fn version<T>() -> u32 {
    size_of::<T>() as u32 | 1 << 16
}

/// `NV_LATENCY_MARKER_TYPE`.
#[derive(Clone, Copy)]
#[repr(u32)]
enum Kind {
    SimulationStart = 0,
    SimulationEnd = 1,
    SubmitStart = 2,
    SubmitEnd = 3,
    PresentStart = 4,
    PresentEnd = 5,
}

struct Api {
    /// Through Streamline (`crate::slfg`, whose frame generation needs its
    /// Reflex): the NVAPI fields are not used.
    streamline: bool,
    /// The host device (it lives as long as the process), as NVAPI takes it.
    device: usize,
    set_sleep_mode: unsafe extern "C" fn(*mut c_void, *mut SleepMode) -> i32,
    sleep: unsafe extern "C" fn(*mut c_void) -> i32,
    marker: unsafe extern "C" fn(*mut c_void, *mut Marker) -> i32,
    get_latency: Option<GetLatency>,
}

/// What the driver's low latency mode is asked to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Mode {
    Off = 0,
    On = 1,
    /// On, and the card held at its highest clock.
    Boost = 2,
}

/// NVAPI's calls, or why there are none; looked for when the mode is first
/// asked to be on.
static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// The mode asked for, the one last given to the driver (`NONE` before the
/// first), and whether the driver has the mode on.
static WANTED: AtomicU8 = AtomicU8::new(Mode::On as u8);
static GIVEN: AtomicU8 = AtomicU8::new(NONE);
static ACTIVE: AtomicBool = AtomicBool::new(false);
const NONE: u8 = u8::MAX;

/// Asks for `mode`, from any thread at any time.
pub fn set(mode: Mode) {
    WANTED.store(mode as u8, Relaxed);
}

/// For the settings menu: why Reflex cannot run in this run (no NVIDIA
/// driver's low-latency interface), once it was looked for; `None` else.
pub fn unavailable() -> Option<String> {
    match API.get() {
        Some(Err(why)) => Some(why.clone()),
        _ => None,
    }
}

/// For the settings menu: how the mode stands now.
pub fn status() -> String {
    let wanted = wanted_now();
    if GIVEN.load(Relaxed) != wanted {
        return palmline_core::i18n::text("status.reflex_next_frame").to_owned();
    }
    match API.get() {
        Some(Err(why)) if wanted != Mode::Off as u8 => palmline_core::i18n::format("status.not_there", &[why]),
        _ if wanted != Mode::Off as u8 && !ACTIVE.load(Relaxed) => {
            palmline_core::i18n::text("status.reflex_refused").to_owned()
        }
        _ => String::new(),
    }
}

/// The calls while the mode is on. A change of what is asked for is given
/// to the driver first.
/// The mode asked for; at least on while Streamline generates frames,
/// which needs Reflex.
fn wanted_now() -> u8 {
    // Intel's XeLL paces the frames while its swap chain presents
    // (`crate::xefg`): one latency provider at a time.
    if crate::xefg::active() {
        return Mode::Off as u8;
    }
    let wanted = WANTED.load(Relaxed);
    if wanted == Mode::Off as u8 && crate::slfg::live() && crate::dlssfg::asked_count() != 0 { Mode::On as u8 } else { wanted }
}

fn api() -> Option<&'static Api> {
    let wanted = wanted_now();
    if GIVEN.load(Relaxed) != wanted {
        give(wanted);
    }
    if ACTIVE.load(Relaxed) { API.get()?.as_ref().ok() } else { None }
}

/// Gives the mode asked for to the driver: one thread at a time.
#[cold]
fn give(wanted: u8) {
    static GIVING: Mutex<()> = Mutex::new(());
    let _one = GIVING.lock().unwrap_or_else(PoisonError::into_inner);
    if GIVEN.load(Relaxed) == wanted {
        return;
    }
    let on = wanted != Mode::Off as u8;
    // Off with NVAPI never loaded: nothing to tell the driver.
    let api = if on { Some(API.get_or_init(load)) } else { API.get() };
    let active = match api {
        None => false,
        Some(Err(why)) => {
            if on {
                tracing::info!("Reflex: not available: {why}");
            }
            false
        }
        Some(Ok(api)) => {
            let boost = wanted == Mode::Boost as u8;
            let mut mode = SleepMode {
                version: version::<SleepMode>(),
                low_latency: u8::from(on),
                boost: u8::from(boost),
                minimum_interval_us: 0,
                use_markers: 1,
                use_min_queue_time: 0,
                reserved: [0; 30],
            };
            // SAFETY: the host device and a structure of the version it
            // names. The mode is the device's: a swap chain made later
            // takes it.
            let status = if api.streamline {
                crate::slfg::reflex_set(u32::from(on) + u32::from(boost))
            } else {
                unsafe { (api.set_sleep_mode)(api.device as *mut c_void, &mut mode) }
            };
            if status != 0 {
                tracing::warn!(status, "Reflex: NvAPI_D3D_SetSleepMode refused the low latency mode (status -3: the driver has none)");
                false
            } else if on {
                tracing::info!(
                    boost,
                    "Reflex: low latency mode on; the update thread sleeps before each game tick for as long as the driver says"
                );
                true
            } else {
                tracing::info!("Reflex: low latency mode off");
                false
            }
        }
    };
    // A mode set anew is a new chance for the driver's sleep.
    *sleep_guard() = SleepGuard::default();
    ACTIVE.store(active, Relaxed);
    GIVEN.store(wanted, Relaxed);
}

fn load() -> Result<Api, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let host = crate::host::host().ok_or("no host device")?;
    if crate::slfg::reflex_ready() {
        unsafe extern "C" fn unused_mode(_: *mut c_void, _: *mut SleepMode) -> i32 {
            -1
        }
        unsafe extern "C" fn unused_sleep(_: *mut c_void) -> i32 {
            -1
        }
        unsafe extern "C" fn unused_marker(_: *mut c_void, _: *mut Marker) -> i32 {
            -1
        }
        tracing::info!("Reflex: through Streamline (its frame generation needs Streamline's Reflex and PCL markers)");
        return Ok(Api {
            streamline: true,
            device: 0,
            set_sleep_mode: unused_mode,
            sleep: unused_sleep,
            marker: unused_marker,
            get_latency: None,
        });
    }
    let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
    // SAFETY: a terminated name.
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    if module.is_null() {
        return Err("no nvapi64.dll: the card's driver is not NVIDIA's".into());
    }
    // SAFETY: a loaded module and a terminated name.
    let query = unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) }
        .ok_or("nvapi64.dll has no nvapi_QueryInterface")?;
    // SAFETY: NVAPI's one export, which takes a function's number and
    // returns the function or null.
    let query: unsafe extern "C" fn(u32) -> *mut c_void = unsafe { std::mem::transmute(query) };
    let find = |id: u32, name: &str| {
        // SAFETY: as above.
        let f = unsafe { query(id) };
        if f.is_null() { Err(format!("NVAPI has no {name}")) } else { Ok(f) }
    };
    // SAFETY: each is NVAPI's function of that number, with its signature
    // from NVAPI's header.
    let (initialize, set_sleep_mode, sleep, marker) = unsafe {
        (
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(find(INITIALIZE, "NvAPI_Initialize")?),
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut SleepMode) -> i32>(find(
                SET_SLEEP_MODE,
                "NvAPI_D3D_SetSleepMode",
            )?),
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(find(SLEEP, "NvAPI_D3D_Sleep")?),
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut Marker) -> i32>(find(
                SET_LATENCY_MARKER,
                "NvAPI_D3D_SetLatencyMarker",
            )?),
        )
    };
    // SAFETY: NVAPI's initialisation, which takes nothing.
    let status = unsafe { initialize() };
    if status != 0 {
        return Err(format!("NvAPI_Initialize: status {status}"));
    }
    let get_latency = find(GET_LATENCY, "NvAPI_D3D_GetLatency").ok().map(|f| {
        // SAFETY: find returned the non-null NVAPI entry with this header signature.
        unsafe { std::mem::transmute::<*mut c_void, GetLatency>(f) }
    });
    Ok(Api { streamline: false, device: host.device.as_raw() as usize, set_sleep_mode, sleep, marker, get_latency })
}

/// The counter the frames' numbers come from (the first is 1).
static LAST: AtomicU64 = AtomicU64::new(0);

fn number() -> u64 {
    LAST.fetch_add(1, Relaxed) + 1
}

/// The frame of the tick being run (only the update thread ticks), and the
/// last one whose heaps flipped.
static TICK: AtomicU64 = AtomicU64::new(0);
static FLIPPED: AtomicU64 = AtomicU64::new(0);

/// The frame the update thread has built and the render thread has not
/// begun, 0 for none.
static BUILT: AtomicU64 = AtomicU64::new(0);

/// A frame's number (0: none, a frame no tick built, without Streamline),
/// and whether a tick gave it.
type Frame = (u64, bool);

/// The frame the submit thread began whose submission has not started yet
/// ([`submit_begin`]): its start is marked at its first work sent to the
/// host queues ([`work_sent`]), or right before its end where it sent none
/// before its present. 0 for none.
static UNSTARTED: AtomicU64 = AtomicU64::new(0);

/// Frames whose token item the render thread has posted and the submit
/// thread has not run, oldest first, and the frame the submit thread is in.
#[derive(Default)]
struct Submitting {
    posted: VecDeque<Frame>,
    current: Option<Frame>,
}

/// The render thread ends a frame only when the submit thread has made the
/// present before last (one present is in flight), so more posted frames
/// than this are of items that did not come to the origin event.
const POSTED: usize = 4;

fn submitting() -> std::sync::MutexGuard<'static, Submitting> {
    static SUBMITTING: OnceLock<Mutex<Submitting>> = OnceLock::new();
    SUBMITTING.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Since the last line: sleeps, their microseconds and the longest; presents
/// that carried a tick's number and those that carried their own; built
/// frames the render thread did not begin and posted ones the submit thread
/// did not; calls NVAPI refused.
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static SLEPT_US: AtomicU64 = AtomicU64::new(0);
static LONGEST_US: AtomicU64 = AtomicU64::new(0);
static OF_A_TICK: AtomicU64 = AtomicU64::new(0);
static OF_THEIR_OWN: AtomicU64 = AtomicU64::new(0);
static NOT_BEGUN: AtomicU64 = AtomicU64::new(0);
static NOT_RUN: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

fn mark(api: &Api, frame: u64, kind: Kind) {
    if api.streamline {
        if crate::slfg::pcl_marker(frame, kind as u32) != 0 {
            REFUSED.fetch_add(1, Relaxed);
        }
        return;
    }
    let mut marker = Marker { version: version::<Marker>(), frame, kind: kind as u32, reserved0: 0, reserved: [0; 56] };
    // SAFETY: the host device and a structure of the version it names.
    if unsafe { (api.marker)(api.device as *mut c_void, &mut marker) } != 0 {
        REFUSED.fetch_add(1, Relaxed);
    }
}

fn parse_sleep_enabled(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Whether [`tick_begin`] invokes the driver's pre-tick sleep (`PALMLINE_REFLEX_SLEEP`,
/// default `1`). Setting `PALMLINE_REFLEX_SLEEP=0` keeps Reflex initialized and all
/// Streamline PCL frame markers active (required by DLSS Frame Generation) while
/// allowing one queued frame ahead so copy-queue work can overlap with graphics
/// work instead of waiting behind the pre-tick sleep.
fn sleep_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_sleep_enabled(std::env::var("PALMLINE_REFLEX_SLEEP").ok().as_deref());
        if !on {
            tracing::info!(
                "Reflex: pre-tick CPU sleep disabled (PALMLINE_REFLEX_SLEEP=0); Streamline Reflex & PCL markers remain active for frame generation"
            );
        }
        on
    })
}

/// A sleep longer than this is not pacing any more: the driver sleeps for a part of a frame, and
/// this is the whole of one at 4 fps.
const LONG_SLEEP: Duration = Duration::from_millis(250);
/// So many long sleeps in a row and the driver is taken to hang. One alone, or a few with others
/// between them, also comes of a loading screen or a window being moved.
const LONG_SLEEPS: u32 = 5;

/// Looks after the driver's sleep: where it holds the title's update thread for long again and
/// again, the game is better off without it. (A sleep that never returns cannot be helped here:
/// its thread is in the driver.)
#[derive(Debug, Default, PartialEq, Eq)]
struct SleepGuard {
    /// Long sleeps since the last that was not.
    long: u32,
    /// No sleeps any more, until the mode changes or they are asked for anew.
    given_up: bool,
    /// Whether frame generation was on when the sleeps were last asked for.
    generating: bool,
}

impl SleepGuard {
    /// A sleep of `took` is over. True for the one that has the sleeps given up.
    fn slept(&mut self, took: Duration) -> bool {
        self.long = if took > LONG_SLEEP { self.long + 1 } else { 0 };
        let give_up = !self.given_up && self.long >= LONG_SLEEPS;
        self.given_up |= give_up;
        give_up
    }

    /// Whether the driver may sleep now. Sleeps nobody asks for are over: the next ones are a new
    /// chance. So are those after frame generation (`generating`) was turned on or off: its pacer
    /// sleeps for reasons of its own.
    fn may_sleep(&mut self, asked: bool, generating: bool) -> bool {
        if !asked || generating != self.generating {
            *self = Self { generating, ..Self::default() };
        }
        asked && !self.given_up
    }
}

fn sleep_guard() -> std::sync::MutexGuard<'static, SleepGuard> {
    static GUARD: Mutex<SleepGuard> = Mutex::new(SleepGuard { long: 0, given_up: false, generating: false });
    GUARD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether frame generation is asked for or runs, by whichever generator: the player turned it on
/// or off when this changes.
fn generation_asked() -> bool {
    crate::dlssfg::asked_count() != 0 || crate::xefg::active()
}

/// The title's update thread is about to run a game tick: the driver's
/// sleep, then the simulation of a new frame begins.
///
/// Through NVAPI the tick's number is drawn behind the sleep, next to its
/// simulation's start, and only ticks draw numbers ([`frame_posted`]): the
/// ticks' numbers have no gaps, and those that reach presents rise.
/// Streamline's sleep takes the frame's number, so there it is drawn first;
/// Streamline keeps a number on every present, which its frame generation
/// needs.
pub fn tick_begin() {
    let Some(api) = api() else { return };
    let mut frame = if api.streamline { number() } else { 0 };
    if sleep_guard().may_sleep(sleep_enabled(), generation_asked()) {
        let _zone = palmline_tracy::zone!("Reflex: the driver's sleep before the game tick");
        let before = Instant::now();
        let refused = if api.streamline {
            crate::slfg::reflex_sleep(frame) != 0
        } else {
            // SAFETY: the host device.
            unsafe { (api.sleep)(api.device as *mut c_void) != 0 }
        };
        if refused {
            REFUSED.fetch_add(1, Relaxed);
        }
        let took = before.elapsed();
        slept(took.as_micros() as u64);
        if sleep_guard().slept(took) {
            tracing::warn!(
                through_streamline = api.streamline,
                "Reflex: the driver held the update thread for more than {} ms {LONG_SLEEPS} times in a row (the last \
                 for {:.0} ms); no more sleeps before a game tick until the mode or frame generation changes, the \
                 markers go on",
                LONG_SLEEP.as_millis(),
                took.as_secs_f64() * 1e3,
            );
        }
    }
    if frame == 0 {
        frame = number();
    }
    TICK.store(frame, Relaxed);
    mark(api, frame, Kind::SimulationStart);
}

/// Counts a sleep before a game tick of `us` microseconds, for [`line`].
fn slept(us: u64) {
    SLEEPS.fetch_add(1, Relaxed);
    SLEPT_US.fetch_add(us, Relaxed);
    LONGEST_US.fetch_max(us, Relaxed);
}

/// The game clock's steps of the last ticks by their frame number, for the
/// pacing line ([`pacing_text`]): the frame, the step given and the tick's
/// own real time, in microseconds.
static STEPS: Mutex<VecDeque<(u64, u32, u32)>> = Mutex::new(VecDeque::new());
/// More than the driver's report holds (64 frames).
const STEPS_KEPT: usize = 256;

/// The tick [`tick_begin`] opened read the game clock (`crate::gameclock`):
/// its step, given and real, kept by its frame number while the mode is on.
pub(crate) fn tick_step(given_us: u32, real_us: u32) {
    let frame = TICK.load(Relaxed);
    if frame == 0 || !ACTIVE.load(Relaxed) {
        return;
    }
    let mut steps = STEPS.lock().unwrap_or_else(PoisonError::into_inner);
    steps.push_back((frame, given_us, real_us));
    while steps.len() > STEPS_KEPT {
        steps.pop_front();
    }
}

/// The game tick [`tick_begin`] opened has returned.
pub fn tick_end() {
    let frame = TICK.swap(0, Relaxed);
    if frame != 0
        && let Some(api) = api()
    {
        mark(api, frame, Kind::SimulationEnd);
    }
}

/// The update thread flips the frame heaps: the tick it is in has a frame
/// for the render thread. Outside a tick (the title's start and end) and at
/// a tick's second flip, nothing.
pub fn frame_built() {
    let frame = TICK.load(Relaxed);
    if frame != 0 && FLIPPED.swap(frame, Relaxed) != frame && BUILT.swap(frame, Relaxed) != 0 {
        NOT_BEGUN.fetch_add(1, Relaxed);
    }
}

/// The render thread posts a frame's token item, with the token the frame's
/// record has: 0 for a new frame, whose item the submit thread runs as the
/// origin event. A record that has its token is shown again with no origin
/// event; its present takes a number of its own through Streamline and goes
/// without markers through NVAPI, as does a frame no tick built (the loading
/// screen): a number whose simulation never starts would leave a gap.
pub fn frame_posted(token: u64) {
    let built = BUILT.swap(0, Relaxed);
    if token != 0 {
        NOT_BEGUN.fetch_add(u64::from(built != 0), Relaxed);
        return;
    }
    if !ACTIVE.load(Relaxed) {
        return;
    }
    let frame = if built != 0 { (built, true) } else { (own_number(), false) };
    let mut submitting = submitting();
    submitting.posted.push_back(frame);
    while submitting.posted.len() > POSTED {
        submitting.posted.pop_front();
        NOT_RUN.fetch_add(1, Relaxed);
    }
}

/// A number for a present no tick gave one: Streamline's, which needs one
/// on every present; none (0) through NVAPI.
fn own_number() -> u64 {
    if api().is_some_and(|api| api.streamline) { number() } else { 0 }
}

/// The title's submit thread begins a frame at the origin event: the oldest
/// posted one, or with none posted one of its own. Its submission's start
/// is marked at its first work ([`work_sent`]): the waits for work in
/// flight ahead of that are no submitting time of the title's, which the
/// driver paces by.
pub(crate) fn submit_begin() {
    if api().is_none() {
        return;
    }
    let frame = {
        let mut submitting = submitting();
        let frame = submitting.posted.pop_front().unwrap_or_else(|| (own_number(), false));
        submitting.current = Some(frame);
        frame.0
    };
    UNSTARTED.store(frame, Relaxed);
}

/// Lists are about to be sent to a host queue: the first of the frame
/// [`submit_begin`] began marks its submission's start. One atomic load
/// otherwise.
pub(crate) fn work_sent() {
    if UNSTARTED.load(Relaxed) == 0 {
        return;
    }
    let frame = UNSTARTED.swap(0, Relaxed);
    if frame != 0
        && let Some(api) = api()
    {
        mark(api, frame, Kind::SubmitStart);
    }
}

/// The title presents: the frame its submission ends and its present
/// begins with, for [`present_end`]; 0 without the mode, and for a frame
/// with no number ([`frame_posted`]). A frame whose only work is its last
/// list is marked started right before its end.
pub(crate) fn present_begin() -> u64 {
    let Some(api) = api() else { return 0 };
    let (frame, ticked) = submitting().current.take().unwrap_or_else(|| (own_number(), false));
    if ticked { &OF_A_TICK } else { &OF_THEIR_OWN }.fetch_add(1, Relaxed);
    if frame == 0 {
        PRESENTING.store(0, Relaxed);
        return 0;
    }
    if UNSTARTED.compare_exchange(frame, 0, Relaxed, Relaxed).is_ok() {
        mark(api, frame, Kind::SubmitStart);
    }
    mark(api, frame, Kind::SubmitEnd);
    mark(api, frame, Kind::PresentStart);
    PRESENTING.store(frame, Relaxed);
    frame
}

/// The number of the frame being presented (0: none, Reflex inactive), for
/// Streamline's tags of it (`crate::slfg`).
static PRESENTING: AtomicU64 = AtomicU64::new(0);

pub(crate) fn presenting() -> u64 {
    if ACTIVE.load(Relaxed) { PRESENTING.load(Relaxed) } else { 0 }
}

/// Whether the driver has a Reflex mode from us: the title's presents are
/// paced by it, numbered or not ([`present_begin`]).
pub(crate) fn active() -> bool {
    ACTIVE.load(Relaxed)
}

/// The present [`present_begin`] opened has been made.
pub(crate) fn present_end(frame: u64) {
    if frame != 0
        && let Some(api) = api()
    {
        mark(api, frame, Kind::PresentEnd);
    }
}

/// The timestamp prefix of NVAPI's FrameReport, in microseconds.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct FrameTiming {
    frame_id: u64,
    input: u64,
    sim: [u64; 2],
    submit: [u64; 2],
    present: [u64; 2],
    driver: [u64; 2],
    os_queue: [u64; 2],
    gpu: [u64; 2],
}

impl From<&crate::slfg::abi::ReflexReport> for FrameTiming {
    fn from(r: &crate::slfg::abi::ReflexReport) -> Self {
        Self {
            frame_id: r.frame_id,
            input: r.input_sample_time,
            sim: [r.sim_start_time, r.sim_end_time],
            submit: [r.render_submit_start_time, r.render_submit_end_time],
            present: [r.present_start_time, r.present_end_time],
            driver: [r.driver_start_time, r.driver_end_time],
            os_queue: [r.os_render_queue_start_time, r.os_render_queue_end_time],
            gpu: [r.gpu_render_start_time, r.gpu_render_end_time],
        }
    }
}

impl NvLatencyResult {
    fn new() -> Box<Self> {
        // SAFETY: this layout contains only integers. Allocate the whole
        // result directly on the heap even in a debug build.
        unsafe { Box::<Self>::new_zeroed().assume_init() }
    }

    fn reports(&mut self, query: impl FnOnce(&mut Self) -> i32) -> Option<Vec<FrameTiming>> {
        // SAFETY: exclusive access to an integer-only output buffer. Clear
        // stale rows and reserved fields before restoring the version word.
        unsafe { std::ptr::write_bytes(self, 0, 1) };
        self.version = version::<Self>();
        (query(self) == 0).then(|| self.frame_report.iter().map(|r| r.timing).collect())
    }
}

fn latency_reports(api: &Api) -> Option<Vec<FrameTiming>> {
    if api.streamline {
        return crate::slfg::reflex_latency_reports();
    }
    static BUFFER: LazyLock<Mutex<Box<NvLatencyResult>>> = LazyLock::new(|| Mutex::new(NvLatencyResult::new()));
    let get = api.get_latency?;
    BUFFER.try_lock().ok()?.reports(|result| {
        // SAFETY: the process-lifetime host device and exclusive v1 output
        // storage are valid for the duration of this synchronous call.
        unsafe { get(api.device as *mut c_void, result) }
    })
}

#[derive(Default)]
struct Stage {
    count: usize,
    sum_us: u128,
    max_us: u64,
}

impl Stage {
    // Each stage needs its own nonzero, strictly increasing timestamps.
    fn add(&mut self, [start, end]: [u64; 2]) -> bool {
        let us = end.saturating_sub(start);
        if start == 0 || us == 0 {
            return false;
        }
        self.count += 1;
        self.sum_us += u128::from(us);
        self.max_us = self.max_us.max(us);
        true
    }

    fn millis(&self) -> Option<(usize, f64, f64)> {
        (self.count != 0).then(|| {
            (self.count, self.sum_us as f64 / self.count as f64 / 1e3, self.max_us as f64 / 1e3)
        })
    }
}

#[derive(Default)]
struct Latency {
    frames: usize,
    sim: Stage,
    submit: Stage,
    driver_present: Stage,
    queue: Stage,
    gpu: Stage,
    total: Stage,
}

// The meter can miss frames between snapshots. Count only the new rows
// the driver actually returned, even if the ring wrapped or repeated a row.
fn latency(reports: &mut [FrameTiming], last_frame_id: &mut u64) -> Option<Latency> {
    reports.sort_unstable_by_key(|r| r.frame_id);
    let mut stats = Latency::default();
    for r in reports {
        if r.frame_id <= *last_frame_id {
            continue;
        }
        let mut valid = stats.sim.add(r.sim);
        valid |= stats.submit.add(r.submit);
        // One interval per frame: driver start to end when valid, otherwise
        // Present start to end. These intervals can overlap; never sum them.
        valid |= stats.driver_present.add(r.driver) || stats.driver_present.add(r.present);
        valid |= stats.queue.add(r.os_queue);
        valid |= stats.gpu.add(r.gpu);
        // gpuActiveRenderTimeUs is a duration excluding idle time. Only
        // gpuRenderEndTime is an endpoint on the input sample's clock.
        valid |= stats.total.add([r.input, r.gpu[1]]);
        if valid {
            stats.frames += 1;
            *last_frame_id = r.frame_id;
        }
    }
    (stats.frames != 0).then_some(stats)
}

impl std::fmt::Display for Latency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "frames={}", self.frames)?;
        for (name, stage) in [
            ("sim", &self.sim),
            ("submit", &self.submit),
            ("driver_present", &self.driver_present),
            ("queue", &self.queue),
            ("gpu", &self.gpu),
            ("total", &self.total),
        ] {
            if let Some((count, avg, max)) = stage.millis() {
                write!(f, ", {name} n={count} avg={avg:.2} ms max={max:.2} ms")?;
            }
        }
        Ok(())
    }
}

/// Format a supplied snapshot with the meter's aggregation and frame cursor.
#[cfg(test)]
pub(crate) fn latency_line_for_test(reports: &mut [FrameTiming], last: &mut u64) -> Option<String> {
    latency(reports, last).map(|stats| stats.to_string())
}

/// How even the frames reach the screen against how the world moves: the
/// times between the card's ends of consecutive frames of `reports` (sorted
/// by number) newer than `after`, and how far each frame's game step
/// (`steps`, by frame number) is from its time; the same for the ticks' own
/// real times. `None` without two such frames with a step.
fn pacing_text(reports: &[FrameTiming], after: u64, steps: &VecDeque<(u64, u32, u32)>) -> Option<String> {
    let (mut shown, mut off_given, mut off_real) = (Vec::new(), Vec::new(), Vec::new());
    for pair in reports.windows(2) {
        let (before, this) = (&pair[0], &pair[1]);
        if this.frame_id <= after || this.frame_id != before.frame_id + 1 || before.gpu[1] == 0 || this.gpu[1] <= before.gpu[1] {
            continue;
        }
        let Some(&(_, given, real)) = steps.iter().find(|s| s.0 == this.frame_id) else { continue };
        let apart = u32::try_from(this.gpu[1] - before.gpu[1]).unwrap_or(u32::MAX);
        shown.push(apart);
        off_given.push(given.abs_diff(apart));
        off_real.push(real.abs_diff(apart));
    }
    let spread = crate::gameclock::Spread::of(&shown)?;
    let off = |v: &mut Vec<u32>| {
        v.sort_unstable();
        let at = |share: f64| f64::from(v[((v.len() - 1) as f64 * share).round() as usize]) / 1e3;
        (at(0.5), at(0.95))
    };
    let ((given_median, given_p95), (real_median, real_p95)) = (off(&mut off_given), off(&mut off_real));
    let ms = |us: u32| f64::from(us) / 1e3;
    Some(format!(
        "frames={}, the card's ends of the frames apart: median {:.1} ms, 95th percentile {:.1}, change from one to the next 95th \
         percentile {:.1}; the game steps given off them: median {given_median:.1} ms, 95th percentile {given_p95:.1}; the ticks' own \
         times off them: median {real_median:.1} ms, 95th percentile {real_p95:.1}",
        shown.len(),
        ms(spread.median),
        ms(spread.p95),
        ms(spread.change_p95),
    ))
}

/// The driver's figures since the last line, and its pacing line.
fn latency_since_line() -> Option<(Option<Latency>, Option<String>)> {
    static LAST: Mutex<u64> = Mutex::new(0);
    let mut reports = latency_reports(API.get()?.as_ref().ok()?)?;
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    reports.sort_unstable_by_key(|r| r.frame_id);
    let pacing = pacing_text(&reports, *last, &STEPS.lock().unwrap_or_else(PoisonError::into_inner));
    Some((latency(&mut reports, &mut last), pacing))
}

/// The log's lines of what was counted since the last, while the mode is
/// on, right after the frame line (`crate::host`'s meter): the sleeps for a
/// release build too, indented as that line's continuation, where there
/// were any (none with `PALMLINE_REFLEX_SLEEP=0` or without a game tick).
/// New driver samples get a separate latency line even without sleeps.
pub(crate) fn line() {
    // Taken while the mode is off too: sleeps from before it went off are
    // not of the time since the last line once it is on again.
    let sleeps = SLEEPS.swap(0, Relaxed);
    let slept = SLEPT_US.swap(0, Relaxed);
    let longest = LONGEST_US.swap(0, Relaxed);
    if !ACTIVE.load(Relaxed) {
        return;
    }
    if sleeps != 0 {
        tracing::info!(
            "  Reflex: {} sleeps before a game tick since the last line, {:.1} ms on average, the longest {:.1} ms",
            sleeps,
            slept as f64 / 1e3 / sleeps as f64,
            longest as f64 / 1e3,
        );
    }
    if let Some((stats, pacing)) = latency_since_line() {
        if let Some(stats) = stats {
            tracing::info!("  Reflex latency: {stats}");
        }
        if let Some(pacing) = pacing {
            tracing::info!("  Reflex pacing: {pacing}");
        }
    }
    tracing::debug!(
        "Reflex since the last line: {} sleeps before a game tick, {:.1} ms on average, the longest {:.1} ms; presents with a tick's frame number {} and with one of their own {}; built frames the render thread did not begin {} and posted ones the submit thread did not {}; calls refused {}",
        sleeps,
        slept as f64 / 1e3 / sleeps.max(1) as f64,
        longest as f64 / 1e3,
        OF_A_TICK.swap(0, Relaxed),
        OF_THEIR_OWN.swap(0, Relaxed),
        NOT_BEGUN.swap(0, Relaxed),
        NOT_RUN.swap(0, Relaxed),
        REFUSED.swap(0, Relaxed),
    );
}

/// For tests of [`line`] through the frame meter (`crate::host`'s
/// `meter_tests`, under their lock: the mode and the counts are
/// process-wide).
#[cfg(test)]
pub(crate) mod testing {
    use super::{ACTIVE, LONGEST_US, Relaxed, SLEEPS, SLEPT_US};

    /// The mode on, as if the driver had taken it, until dropped; then off
    /// with no sleeps counted.
    pub(crate) struct On;

    impl On {
        pub(crate) fn new() -> Self {
            ACTIVE.store(true, Relaxed);
            On
        }
    }

    impl Drop for On {
        fn drop(&mut self) {
            ACTIVE.store(false, Relaxed);
            for count in [&SLEEPS, &SLEPT_US, &LONGEST_US] {
                count.store(0, Relaxed);
            }
        }
    }

    /// A sleep before a game tick of `us` microseconds, counted as
    /// `tick_begin` counts the driver's.
    pub(crate) fn slept(us: u64) {
        super::slept(us);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_sleep_enabled;
    use super::*;

    #[test]
    fn only_a_sleep_that_hangs_again_and_again_is_given_up() {
        let mut guard = SleepGuard::default();
        // Pacing, also that of generated frames and at a low frame rate, for an hour and more.
        for i in 0..500_000u64 {
            assert!(!guard.slept(Duration::from_micros(i % 250_001)));
        }
        assert_eq!(guard, SleepGuard::default());
        // Single long ones, and rows one short of it.
        for _ in 0..100 {
            for _ in 1..LONG_SLEEPS {
                assert!(!guard.slept(Duration::from_secs(2)));
            }
            assert!(!guard.slept(LONG_SLEEP), "the limit itself is not over it");
            assert!(!guard.given_up);
        }
        // A row of them: given up, and said once.
        let said: Vec<bool> = (0..LONG_SLEEPS + 2).map(|_| guard.slept(Duration::from_millis(251))).collect();
        assert_eq!(said.iter().position(|&s| s), Some(LONG_SLEEPS as usize - 1));
        assert_eq!(said.iter().filter(|&&s| s).count(), 1);
        assert!(guard.given_up);
        // A short one after it changes nothing; a change of the mode (`give`) starts anew.
        assert!(!guard.slept(Duration::ZERO) && guard.given_up);
        guard = SleepGuard::default();
        assert!(!guard.slept(Duration::from_secs(1)) && !guard.given_up);
    }

    #[test]
    fn sleeps_asked_for_anew_or_with_frame_generation_changed_are_a_new_chance() {
        let mut guard = SleepGuard::default();
        assert!(guard.may_sleep(true, true) && !guard.may_sleep(false, true));
        let hang = |guard: &mut SleepGuard, generating| {
            for _ in 0..LONG_SLEEPS {
                assert!(guard.may_sleep(true, generating));
                guard.slept(Duration::from_secs(1));
            }
            assert!(!guard.may_sleep(true, generating) && !guard.may_sleep(true, generating), "for as long as they are asked for");
        };
        // Not asked for: the next ones are a new chance.
        hang(&mut guard, true);
        assert!(!guard.may_sleep(false, false));
        assert!(guard.may_sleep(true, true));
        // Frame generation turned off, and on again: a new chance each time.
        hang(&mut guard, true);
        assert!(guard.may_sleep(true, false));
        hang(&mut guard, false);
        assert!(guard.may_sleep(true, true));
        // The row of long ones begins anew with it.
        for _ in 1..LONG_SLEEPS {
            assert!(!guard.slept(Duration::from_secs(1)));
        }
        assert!(guard.may_sleep(true, false));
        assert!(!guard.slept(Duration::from_secs(1)) && guard.may_sleep(true, false));
    }

    #[test]
    fn nvapi_latency_v1_resets_previous_results_and_ignores_failed_queries() {
        assert_eq!(size_of::<NvLatencyResult>(), 15_400);
        assert_eq!(offset_of!(NvLatencyResult, frame_report), 8);
        assert_eq!(offset_of!(NvLatencyResult, reserved), 15_368);
        assert_eq!(size_of::<NvFrameReport>(), 240);
        assert_eq!(offset_of!(NvFrameReport, gpu_active_render_time_us), 112);
        let mut result = NvLatencyResult::new();
        let rejected = result.reports(|out| {
            assert_eq!(out.version, 0x0001_3c28);
            out.frame_report[63].timing.frame_id = 90;
            out.frame_report[63].timing.gpu = [1_000, 1_500];
            out.reserved.fill(255);
            -1
        });
        assert!(rejected.is_none());
        let mut reports = result.reports(|out| {
            assert_eq!(out.frame_report[63].timing.frame_id, 0);
            assert_eq!(out.reserved, [0; 32]);
            out.frame_report[0].timing.frame_id = 91;
            out.frame_report[0].timing.gpu = [3_000, 4_250];
            0
        }).unwrap();
        let mut last = 0;
        let summary = latency(&mut reports, &mut last).unwrap();
        assert_eq!(last, 91);
        assert_eq!(summary.gpu.millis(), Some((1, 1.25, 1.25)));
    }

    fn nvapi_reports(rows: &[FrameTiming]) -> Vec<FrameTiming> {
        NvLatencyResult::new().reports(|out| {
            for (report, row) in out.frame_report.iter_mut().zip(rows) {
                report.timing = *row;
            }
            0
        }).expect("successful NVAPI query")
    }

    fn streamline_reports(rows: &[FrameTiming]) -> Vec<FrameTiming> {
        rows.iter().map(|row| FrameTiming::from(&crate::slfg::abi::ReflexReport {
            frame_id: row.frame_id,
            os_render_queue_start_time: row.os_queue[0],
            os_render_queue_end_time: row.os_queue[1],
            gpu_render_start_time: row.gpu[0],
            gpu_render_end_time: row.gpu[1],
            ..Default::default()
        })).collect()
    }

    fn check_queue_only(convert: fn(&[FrameTiming]) -> Vec<FrameTiming>) {
        let mut last = 0;
        let mut invalid = convert(&[[0, 7_500], [5_000, 5_000], [7_500, 5_000]].map(|os_queue| {
            FrameTiming { frame_id: 1, os_queue, ..Default::default() }
        }));
        assert!(latency_line_for_test(&mut invalid, &mut last).is_none());
        assert_eq!(last, 0);

        let frame = FrameTiming { frame_id: 1, os_queue: [5_000, 7_500], ..Default::default() };
        let mut reports = convert(&[frame, frame]);
        let line = latency_line_for_test(&mut reports, &mut last);
        assert_eq!(line.as_deref(), Some("frames=1, queue n=1 avg=2.50 ms max=2.50 ms"));
        assert_eq!(last, 1);
        assert!(latency_line_for_test(&mut reports, &mut last).is_none());
    }

    fn check_mixed_queue(convert: fn(&[FrameTiming]) -> Vec<FrameTiming>) {
        let frame = |frame_id, os_queue| FrameTiming {
            frame_id,
            os_queue,
            gpu: [8_000, 9_000],
            ..Default::default()
        };
        let mut reports = convert(&[frame(1, [5_000, 7_500]), frame(2, [6_000, 7_500]), frame(3, [0, 7_500])]);
        let mut last = 0;
        let line = latency_line_for_test(&mut reports, &mut last);
        assert_eq!(
            line.as_deref(),
            Some("frames=3, queue n=2 avg=2.00 ms max=2.50 ms, gpu n=3 avg=1.00 ms max=1.00 ms")
        );
        assert_eq!(last, 3);
    }

    /// Frames the card ends 25 ms apart, from ticks 13 and 37 ms apart in
    /// turn that were given 25 ms steps: the given steps are on time, the
    /// ticks' own times 12 ms off. Frames older than the cursor, out of
    /// turn or without a step are not counted.
    #[test]
    fn the_pacing_line_sets_the_steps_against_the_card_ends() {
        let frame = |frame_id: u64, end: u64| FrameTiming { frame_id, gpu: [end - 20_000, end], ..Default::default() };
        let reports: Vec<FrameTiming> = (1..=9).map(|i| frame(i, 100_000 + 25_000 * i)).collect();
        let steps: VecDeque<(u64, u32, u32)> =
            (2..=8).map(|i| (i, 25_000, if i % 2 == 0 { 13_000 } else { 37_000 })).collect();
        let line = pacing_text(&reports, 2, &steps).expect("frames 3 to 8 have steps");
        assert_eq!(
            line,
            "frames=6, the card's ends of the frames apart: median 25.0 ms, 95th percentile 25.0, change from one to the next \
             95th percentile 0.0; the game steps given off them: median 0.0 ms, 95th percentile 0.0; the ticks' own times off \
             them: median 12.0 ms, 95th percentile 12.0"
        );
        assert_eq!(pacing_text(&reports, 9, &steps), None);
        assert_eq!(pacing_text(&reports[..1], 0, &steps), None);
    }

    #[test]
    fn nvapi_queue_only() {
        check_queue_only(nvapi_reports);
    }

    #[test]
    fn streamline_queue_only() {
        check_queue_only(streamline_reports);
    }

    #[test]
    fn nvapi_mixed_queue() {
        check_mixed_queue(nvapi_reports);
    }

    #[test]
    fn streamline_mixed_queue() {
        check_mixed_queue(streamline_reports);
    }

    #[test]
    fn latency_snapshots_count_only_new_frames_in_any_ring_order() {
        let frame = |id| FrameTiming {
            frame_id: id,
            gpu: [1_000, 2_000],
            ..Default::default()
        };
        let mut last = 0;
        let mut first: [_; 64] = std::array::from_fn(|i| frame(64 - i as u64));
        let mut next: [_; 64] = std::array::from_fn(|i| frame(33 + i as u64));
        next.rotate_right(12);
        assert_eq!(latency(&mut first, &mut last).unwrap().frames, 64);
        assert_eq!(last, 64);
        let summary = latency(&mut next, &mut last).unwrap();
        assert_eq!((summary.frames, last), (32, 96));
        assert_eq!(summary.gpu.millis(), Some((32, 1.0, 1.0)));
        assert!(latency(&mut next, &mut last).is_none());
        assert!(latency(&mut first, &mut last).is_none());
        assert_eq!(last, 96);
    }

    #[test]
    fn latency_uses_only_valid_pairs_and_each_stages_own_count() {
        let mut reports = [
            FrameTiming {
                frame_id: 7,
                input: 500,
                sim: [1_000, 2_500],
                submit: [3_000, 4_000],
                present: [5_000, 5_250],
                gpu: [6_000, 9_000],
                ..Default::default()
            },
            FrameTiming {
                frame_id: 8,
                input: 0,
                sim: [3_500, 7_000],
                submit: [0, u64::MAX],
                driver: [8_000, 8_750],
                gpu: [9_000, 10_000],
                ..Default::default()
            },
            FrameTiming {
                frame_id: 9,
                input: u64::MAX,
                sim: [1, 1],
                submit: [4, 3],
                present: [5, 0],
                gpu: [10, 9],
                ..Default::default()
            },
        ];
        let mut last = 0;
        let summary = latency(&mut reports, &mut last).unwrap();
        assert_eq!((summary.frames, last), (2, 8));
        assert_eq!(summary.sim.millis(), Some((2, 2.5, 3.5)));
        assert_eq!(summary.submit.millis(), Some((1, 1.0, 1.0)));
        assert_eq!(summary.driver_present.millis(), Some((2, 0.5, 0.75)));
        assert_eq!(summary.gpu.millis(), Some((2, 2.0, 3.0)));
        assert_eq!(summary.total.millis(), Some((1, 8.5, 8.5)));
        assert!(latency(&mut reports, &mut last).is_none());
    }

    #[test]
    fn latency_line_needs_a_valid_new_sample() {
        let mut last = 0;
        let mut reports = [FrameTiming::default(); 64];
        reports[1].frame_id = 1;
        reports[2].gpu = [1, 21];
        assert!(latency(&mut reports, &mut last).is_none());
        assert_eq!(last, 0);
        let completed = FrameTiming { frame_id: 1, gpu: [1, 21], ..Default::default() };
        let mut reports = [completed, completed];
        let summary = latency(&mut reports, &mut last).unwrap();
        assert_eq!(summary.frames, 1);
        assert_eq!(summary.gpu.millis(), Some((1, 0.02, 0.02)));
        assert_eq!(summary.total.millis(), None);
        assert_eq!(summary.to_string(), "frames=1, gpu n=1 avg=0.02 ms max=0.02 ms");
        assert!(latency(&mut reports, &mut last).is_none());
    }

    #[test]
    fn streamline_latency_uses_timestamps_only_and_prefers_the_driver_pair() {
        let report = crate::slfg::abi::ReflexReport {
            frame_id: 5,
            input_sample_time: 1_000,
            sim_start_time: 2_000,
            sim_end_time: 3_000,
            render_submit_start_time: 3_000,
            render_submit_end_time: 5_000,
            present_start_time: 5_000,
            present_end_time: 5_125,
            driver_start_time: 6_000,
            driver_end_time: 9_000,
            gpu_render_start_time: 10_000,
            gpu_render_end_time: 14_000,
            gpu_active_render_time_us: 2_500,
            ..Default::default()
        };
        let mut last = 0;
        let stats = latency(&mut [FrameTiming::from(&report)], &mut last).unwrap();
        assert_eq!(last, 5);
        assert_eq!(stats.sim.millis(), Some((1, 1.0, 1.0)));
        assert_eq!(stats.submit.millis(), Some((1, 2.0, 2.0)));
        assert_eq!(stats.driver_present.millis(), Some((1, 3.0, 3.0)));
        assert_eq!(stats.gpu.millis(), Some((1, 4.0, 4.0)));
        assert_eq!(stats.total.millis(), Some((1, 13.0, 13.0)));
    }

    #[test]
    fn reflex_sleep_defaults_on_and_honors_disable_values() {
        assert!(parse_sleep_enabled(None));
        assert!(parse_sleep_enabled(Some("")));
        assert!(parse_sleep_enabled(Some("1")));
        assert!(parse_sleep_enabled(Some("true")));
        assert!(!parse_sleep_enabled(Some("0")));
        assert!(!parse_sleep_enabled(Some("off")));
        assert!(!parse_sleep_enabled(Some("FALSE")));
        assert!(!parse_sleep_enabled(Some(" no ")));
    }
}
