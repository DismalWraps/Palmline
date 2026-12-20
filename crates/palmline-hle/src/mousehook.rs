//! Direct 1:1 mouse camera (`PALMLINE_MOUSE_CAMERA=direct`, default on when MnK is
//! active), for build 1.0.2.1 (RVAs from the preferred base `0x140000000`). Set
//! `PALMLINE_MOUSE_CAMERA=stick` (or `0`/`off`) to restore emulated right-stick
//! camera control (`gameinput::mouse`).
//!
//! Ported from Darner (`crates/darner-hle/src/mousehook.rs`, GPL-3.0,
//! TrustNo1, TrustNo1's Darner): the look hook and the radial
//! wheel check.
//!
//! Hooks `look_pull` (`0x140e4e3d0`), the one consumer that fills the
//! `LookInputBlock` `(dHeading, dPitch)` radian deltas for both of the
//! title's look cameras. When it returns, the raw mouse motion since the last
//! call, times the sensitivity and the title's own zoom scale (`[block +
//! 0x30]`, `[block + 0x34]`), is added to the deltas `[block + 0x00]`
//! (heading) and `[block + 0x04]` (pitch): no stick, no dead zone, no
//! smoothing, no acceleration. While the weapon / radio wheel is open, or
//! the title has not asked for the camera lately (menus, the map), the mouse
//! goes to the right stick as before. Nothing is hooked unless the hook's
//! prologue matches that build's bytes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use palmline_loader::callhook::{self, Regs};

use crate::modules::gameinput::mouse;

const PREFERRED: usize = 0x1_4000_0000;
const LOOK_PULL: usize = 0x00e4_e3d0;
const LOOK_PULL_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

const ENGINE_TIME_MS: usize = 0x0abb_ef40;
const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;
const UI_HUD_MGR: usize = 0x0999_abd8;
const HUD_STD_STATE_VFN: usize = 0x04df_8430;

/// The weapon / equipment / radio wheel.
const HUD_QUICK_SELECT: u32 = crate::namehash::joaat("hud_quick_select");
const HUD_PAUSE_MENU: u32 = crate::namehash::joaat("pause_menu");
const HUD_SHOP_MENU: u32 = crate::namehash::joaat("shop_menu");

/// Radians per mouse count at `sensitivity = 1.0` (Darner's default).
const DEFAULT_CAMERA_SENS: f32 = 0.0015;
/// The camera counts as live while the title asked for it this recently.
const LIVE_US: u64 = 100_000;
/// A second look camera that asks within this time gets the same motion.
const BLEND_US: u64 = 1_500;
/// Maximum age of the cached radial-wheel hint before falling back to a live HUD check.
const RADIAL_HINT_MAX_AGE_US: u64 = 50_000;

/// The mapped title image once its build-1.0.2.1 prologue matched (0: not matched).
/// Populated whenever MnK is enabled so HUD/wheel queries work under both
/// `PALMLINE_MOUSE_CAMERA=direct` and `PALMLINE_MOUSE_CAMERA=stick`.
static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
/// The image, once the look hook is in (0: not hooked).
static BASE: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);
/// Cached radial-wheel flag refreshed on the 8 ms poll so `look_returned` avoids
/// walking the HUD table on the camera thread.
static RADIAL_WHEEL_CACHED: AtomicBool = AtomicBool::new(false);
static RADIAL_WHEEL_CACHED_US: AtomicU64 = AtomicU64::new(0);
/// Mouse counts not yet given to the camera.
static CAM_DX: AtomicI32 = AtomicI32::new(0);
static CAM_DY: AtomicI32 = AtomicI32::new(0);
/// When the title last asked for the camera (µs since [`START`]; 0: never).
static LAST_LOOK_US: AtomicU64 = AtomicU64::new(0);
/// When `look_pull` last returned, whatever the hook then did (µs since
/// [`START`]; 0: never). [`LAST_LOOK_US`] stands still while the mouse is on a
/// stick, so it cannot tell whether the title still asks for the camera.
static LAST_PULL_US: AtomicU64 = AtomicU64::new(0);
/// `(block, when, dx, dy)` of the last hand-out, for the second camera.
static BLEND_LATCH: Mutex<(usize, u64, i32, i32)> = Mutex::new((0, 0, 0, 0));
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn parse_direct_camera(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()) {
        None => true,
        Some(v) if v.is_empty() => true,
        Some(v) => !matches!(v.as_str(), "0" | "off" | "false" | "no" | "stick" | "emulated"),
    }
}

/// Direct 1:1 mouse camera is on by default when mouse and keyboard are active,
/// unless opted out via `PALMLINE_MOUSE_CAMERA=stick|0|off|false|emulated`.
static WANTED: LazyLock<bool> = LazyLock::new(|| {
    mouse::mnk_enabled() && parse_direct_camera(std::env::var("PALMLINE_MOUSE_CAMERA").ok().as_deref())
});
/// Radians per count at `sensitivity = 1.0` (`PALMLINE_MOUSE_CAMERA_SENS`).
static CAMERA_SENS: LazyLock<f32> = LazyLock::new(|| {
    std::env::var("PALMLINE_MOUSE_CAMERA_SENS")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && (0.00005..=0.05).contains(v))
        .unwrap_or(DEFAULT_CAMERA_SENS)
});

thread_local! {
    /// Calls of `look_pull` under way on this thread: `(real_ret, block)`.
    static LOOK_CALLS: RefCell<Vec<(u64, u64)>> = const { RefCell::new(Vec::new()) };
}

fn now_us() -> u64 {
    START.elapsed().as_micros() as u64 + 1
}

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

/// The mapped image's size, from its headers.
fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers: `e_lfanew` at 0x3c, and the
    // 64-bit optional header's `SizeOfImage` at NT headers + 0x50.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

fn bytes(base: usize, rva: usize, n: usize) -> Vec<u8> {
    if rva.saturating_add(n) > image_size(base) {
        return Vec::new();
    }
    // SAFETY: inside the mapped image, whose headers gave its size.
    unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) }.to_vec()
}

/// Whether the direct 1:1 mouse camera hook is installed (`PALMLINE_MOUSE_CAMERA=direct`).
pub fn active() -> bool {
    BASE.load(Ordering::Acquire) != 0
}

/// Whether a screen of the title was up at the last 8 ms poll
/// ([`refresh_radial_wheel_cache`]): see [`hud_now`].
static SCREEN_CACHED: AtomicBool = AtomicBool::new(false);

/// Refreshes the cached radial-wheel state from the 8 ms input poll thread,
/// and with it whether a screen of the title is up ([`title_screen_open`]).
pub fn refresh_radial_wheel_cache() -> bool {
    let (screen, open) = hud_now();
    SCREEN_CACHED.store(screen, Ordering::Relaxed);
    RADIAL_WHEEL_CACHED.store(open, Ordering::Relaxed);
    RADIAL_WHEEL_CACHED_US.store(now_us(), Ordering::Release);
    open
}

/// Whether a screen of the title was up at the last input poll: its front
/// end, a pause, its pause or shop menu, or no player (loading). False
/// where the build is not the known one, which alone is read.
pub fn title_screen_open() -> bool {
    SCREEN_CACHED.load(Ordering::Relaxed)
}

fn cached_radial_wheel_active() -> bool {
    let last = RADIAL_WHEEL_CACHED_US.load(Ordering::Acquire);
    if last != 0 && now_us().saturating_sub(last) <= RADIAL_HINT_MAX_AGE_US {
        RADIAL_WHEEL_CACHED.load(Ordering::Relaxed)
    } else {
        is_radial_wheel_active()
    }
}

/// Raw mouse motion (counts), from `WM_INPUT` while the mouse is captured.
pub fn add_motion(dx: i32, dy: i32) {
    if BASE.load(Ordering::Relaxed) != 0 {
        CAM_DX.fetch_add(dx, Ordering::Relaxed);
        CAM_DY.fetch_add(dy, Ordering::Relaxed);
    }
}

/// Drops motion not yet given to the camera (the mouse was let go), with
/// the counts the game clock's share held back.
pub fn clear_motion() {
    CAM_DX.store(0, Ordering::Relaxed);
    CAM_DY.store(0, Ordering::Relaxed);
    palmline_gpu::gameclock::mouse_clear();
}

/// Whether the mouse turns the camera directly now: the hook is in, the
/// title asked for the camera lately, and no weapon / radio wheel is open.
/// Otherwise the mouse goes to the right stick.
pub fn camera_live() -> bool {
    if BASE.load(Ordering::Relaxed) == 0 || mouse::right_stick_mouse_active() {
        return false;
    }
    let last = LAST_LOOK_US.load(Ordering::Relaxed);
    last != 0 && now_us().saturating_sub(last) < LIVE_US && !cached_radial_wheel_active()
}

/// The motion since the last hand-out; repeated for the second camera that
/// asks within [`BLEND_US`]. Motion gathered while the camera was not asked
/// for (menus, the map) is dropped, so the view does not jump afterwards.
/// The camera turns by the share of its counts the game clock gives the
/// tick (`palmline_gpu::gameclock`, `PALMLINE_SMOOTH_CLOCK`): a tick given
/// less time than it took holds the rest for the next, so the view turns
/// as evenly as the world moves.
fn take_motion(block: usize) -> (i32, i32) {
    let now = now_us();
    let last = LAST_LOOK_US.swap(now, Ordering::Relaxed);
    let mut latch = BLEND_LATCH.lock().unwrap_or_else(|e| e.into_inner());
    let (last_block, last_us, last_dx, last_dy) = *latch;
    if block != last_block && last_block != 0 && now.saturating_sub(last_us) < BLEND_US {
        return (last_dx, last_dy);
    }
    let dx = CAM_DX.swap(0, Ordering::AcqRel);
    let dy = CAM_DY.swap(0, Ordering::AcqRel);
    let (dx, dy) = if last == 0 || now.saturating_sub(last) >= LIVE_US {
        palmline_gpu::gameclock::mouse_clear();
        (0, 0)
    } else {
        let [dx, dy] = palmline_gpu::gameclock::mouse_counts([dx, dy]);
        (dx, dy)
    };
    *latch = (block, now, dx, dy);
    (dx, dy)
}

unsafe extern "C" fn look_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let block = regs.rcx;
    if !ptr_ok(block) {
        return;
    }
    LOOK_CALLS.with(|c| c.borrow_mut().push((regs.ret, block)));
    regs.ret = AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn look_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, block)) = LOOK_CALLS.with(|c| c.borrow_mut().pop()) else {
        crate::hook_return_lost("the mouse look hook (mousehook)");
    };
    // SAFETY: `after_code`'s return-address slot on the stack.
    unsafe { *slot = ret };
    LAST_PULL_US.store(now_us(), Ordering::Relaxed);

    if !mouse::mouse_captured() {
        clear_motion();
        LAST_LOOK_US.store(now_us(), Ordering::Relaxed);
        return;
    }
    if cached_radial_wheel_active() || mouse::right_stick_mouse_active() {
        clear_motion();
        // Keep `LAST_LOOK_US` fresh while the title is actively calling `look_pull`
        // so releasing Alt / drag / radial wheel hands back directly to `camera_live()`
        // without a 1-poll fallback into `smooth_mouse_stick`.
        LAST_LOOK_US.store(now_us(), Ordering::Relaxed);
        return;
    }
    let (dx, dy) = take_motion(block as usize);
    if dx == 0 && dy == 0 {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let base = BASE.load(Ordering::Relaxed);
        let sens = *CAMERA_SENS * mouse::camera_look_sensitivity();
        let invert_y = mouse::look_invert_y();
        // SAFETY: `block` is the live `LookInputBlock` whose callee just
        // filled `+0x00..+0x38`; `base + ENGINE_TIME_MS` lies inside mapped `.data`.
        unsafe {
            let zoom_x = (block as *const u8).add(0x30).cast::<f32>().read_unaligned();
            let zoom_y = (block as *const u8).add(0x34).cast::<f32>().read_unaligned();
            let sx = if zoom_x.is_finite() && (0.02..=2.0).contains(&zoom_x) { zoom_x } else { 1.0 };
            let sy = if zoom_y.is_finite() && (0.02..=2.0).contains(&zoom_y) { zoom_y } else { 1.0 };
            // Z up, right handed: the mouse right (+dx) turns clockwise
            // (-heading), the mouse up (-dy) raises the pitch.
            let dh = -(dx as f32) * sens * sx;
            let dp = if invert_y { dy as f32 } else { -(dy as f32) } * sens * sy;
            let heading_ptr = (block as *mut u8).cast::<f32>();
            let pitch_ptr = (block as *mut u8).add(0x04).cast::<f32>();
            let cur_h = heading_ptr.read_unaligned();
            let cur_p = pitch_ptr.read_unaligned();
            heading_ptr.write_unaligned(if cur_h.is_finite() { cur_h + dh } else { dh });
            pitch_ptr.write_unaligned(if cur_p.is_finite() { cur_p + dp } else { dp });
            // The block's "looked lately" fields, as a stick that moved.
            let now_ms = ((base + ENGINE_TIME_MS) as *const u32).read_unaligned();
            (block as *mut u8).add(0x8c).cast::<f32>().write_unaligned(1.0);
            (block as *mut u8).add(0x90).cast::<u32>().write_unaligned(now_ms);
            (block as *mut u8).add(0x94).write(1);
        }
    });
}

/// Whether the HUD component `hash` is shown, from the HUD manager's sorted
/// table (`count` entries at `entries`).
unsafe fn hud_comp_visible(base: usize, entries: u64, count: usize, hash: u32) -> bool {
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let entry = entries + (mid * 16) as u64;
        // SAFETY: the caller checked `entries` points at a table of `count` entries.
        let entry_hash = unsafe { (entry as *const u32).read_unaligned() };
        match entry_hash.cmp(&hash) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                // SAFETY: the caller's; `entry` is inside its table.
                return unsafe { hud_entry_visible(base, entry) };
            }
        }
    }
    false
}

/// Whether the HUD table's entry at `entry` (`hash: u32`, then the
/// component at `+8`) is a standard component that is shown.
///
/// # Safety
/// `entry` is an entry of the table [`hud_table`] gave.
unsafe fn hud_entry_visible(base: usize, entry: u64) -> bool {
    // SAFETY: each pointer is checked before it is read through.
    unsafe {
        let comp = ((entry + 8) as *const u64).read_unaligned();
        if !ptr_ok(comp) {
            return false;
        }
        let vtbl = (comp as *const u64).read_unaligned();
        if !ptr_ok(vtbl)
            || ((vtbl + 0x28) as *const u64).read_unaligned() != (base + HUD_STD_STATE_VFN) as u64
        {
            return false;
        }
        if ((comp + 0x3a) as *const u8).read() != 2 || ((comp + 0x38) as *const u16).read_unaligned() != 0 {
            return false;
        }
        let vis = ((comp + 0x34) as *const u32).read_unaligned();
        (vis & 2) != 0 || (vis & 1) == 0
    }
}

/// The hashes of every HUD component shown now, in the table's (sorted)
/// order, by the test [`hud_comp_visible`] makes; none without the table.
fn visible_hud_components(base: usize) -> Vec<u32> {
    // SAFETY: `base` is the known build's image (`BASE`); the table is
    // checked by `hud_table`, each entry lies inside it.
    unsafe {
        let Some((entries, count)) = hud_table(base) else {
            return Vec::new();
        };
        (0..count)
            .map(|i| entries + (i * 16) as u64)
            .filter(|&entry| hud_entry_visible(base, entry))
            .map(|entry| (entry as *const u32).read_unaligned())
            .collect()
    }
}

/// The HUD table, when it is there: `(entries, count)`.
unsafe fn hud_table(base: usize) -> Option<(u64, usize)> {
    // SAFETY: `base + UI_HUD_MGR` lies in the known build's `.data`; the
    // manager is checked before it is read through.
    unsafe {
        let mgr = ((base + UI_HUD_MGR) as *const u64).read_unaligned();
        if !ptr_ok(mgr) {
            return None;
        }
        let entries = ((mgr + 0x20) as *const u64).read_unaligned();
        let count = ((mgr + 0x28) as *const u16).read_unaligned() as usize;
        ((1..=4096).contains(&count) && ptr_ok(entries)).then_some((entries, count))
    }
}

/// Returns the verified build-1.0.2.1 title image base for read-only HUD queries,
/// independent of whether the direct look hook (`BASE`) is installed.
fn hud_query_base() -> usize {
    IMAGE_BASE.load(Ordering::Acquire)
}

/// Whether the title shows its weapon / equipment / radio wheel
/// (`hud_quick_select`), and no pause or shop menu.
pub fn is_radial_wheel_active() -> bool {
    hud_now().1
}

/// What the title shows now, `(screen, wheel)`: `screen` its front end, a
/// pause, its pause or shop menu, or no player (loading); `wheel` its weapon
/// / equipment / radio wheel (`hud_quick_select`) with no such screen. Both
/// false where the build is not the known one.
fn hud_now() -> (bool, bool) {
    let base = hud_query_base();
    if base == 0 {
        return (false, false);
    }
    // SAFETY: `IMAGE_BASE` is set only for the known build; the RVAs lie in its `.data`.
    unsafe {
        if *((base + UI_FRONTEND_ACTIVE) as *const u8) != 0
            || *((base + USER_PAUSE) as *const u8) != 0
            || *((base + MENU_PAUSE) as *const u8) != 0
            || *((base + SYS_PAUSE) as *const u8) != 0
            || ((base + LOCAL_PLAYER) as *const u64).read_unaligned() == 0
        {
            return (true, false);
        }
        if let Some((entries, count)) = hud_table(base) {
            if hud_comp_visible(base, entries, count, HUD_PAUSE_MENU)
                || hud_comp_visible(base, entries, count, HUD_SHOP_MENU)
            {
                return (true, false);
            }
            return (false, hud_comp_visible(base, entries, count, HUD_QUICK_SELECT));
        }
    }
    (false, false)
}

// --- Stick puzzles (hot-wiring and the like) ---------------------------------
//
// A puzzle reads the right stick, which the direct camera does not move (the
// mouse turns the camera itself). The puzzle drag (`right_stick_drag`,
// `gameinput::mouse`) puts the stick where the mouse leaves it; here is what
// tells that a puzzle is on screen, so the drag can engage with no key held,
// and a probe that logs the candidate signals for an in-game run.

/// HUD components (joaat of the component's name) that the title shows only
/// while a stick puzzle is on screen. None is known yet: a run of the probe
/// (`PALMLINE_PUZZLE_PROBE=1`) through a hot-wire is to name one.
const PUZZLE_HUD: &[u32] = &[];

/// How the puzzle drag engages with no key held (`puzzle_auto` in the
/// controls file, else `PALMLINE_PUZZLE_AUTO`). Experimental: off by default
/// until the probe has named a signal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PuzzleAuto {
    /// Only the drag keys move the stick.
    #[default]
    Off = 0,
    /// While a component of [`PUZZLE_HUD`] is shown.
    Hud = 1,
    /// As `Hud`, and also while the player sits at a vehicle's wheel, a
    /// camera other than the gameplay or cinematic cameras is shown, and the
    /// title has not asked for the look camera for longer than [`LIVE_US`].
    On = 2,
}

impl PuzzleAuto {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" => Some(Self::Off),
            "hud" => Some(Self::Hud),
            "1" | "on" | "true" | "yes" => Some(Self::On),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Hud,
            2 => Self::On,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Hud => "hud",
            Self::On => "on",
        }
    }
}

/// What the puzzle detector reads at a poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PuzzleSignals {
    /// How long the title has not asked for the look camera (µs; `u64::MAX`:
    /// never). `None` without the look hook, which alone sees it.
    look_quiet_us: Option<u64>,
    /// The player sits at a road vehicle's wheel.
    driver: bool,
    /// The camera shown is not the gameplay director's and not a cinematic
    /// one (`vehicle::camera_director` is `non_gameplay`).
    non_gameplay: bool,
    /// A component of [`PUZZLE_HUD`] is shown.
    hud: bool,
    /// The weapon / radio wheel is open.
    wheel: bool,
}

/// Whether `signals` show a stick puzzle in `mode`. Off: never.
fn puzzle_detected(mode: PuzzleAuto, signals: PuzzleSignals) -> bool {
    if signals.wheel {
        return false;
    }
    let quiet = signals.look_quiet_us.is_some_and(|us| us > LIVE_US);
    match mode {
        PuzzleAuto::Off => false,
        PuzzleAuto::Hud => signals.hud,
        PuzzleAuto::On => signals.hud || (signals.driver && signals.non_gameplay && quiet),
    }
}

/// How long the title has not asked for the look camera at `now` (µs;
/// `u64::MAX`: never), whatever the hook did with its asks; `None` without
/// the hook.
fn look_quiet_us(now: u64) -> Option<u64> {
    if BASE.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let last = LAST_PULL_US.load(Ordering::Relaxed);
    Some(if last == 0 { u64::MAX } else { now.saturating_sub(last) })
}

/// Whether one of the HUD components `hashes` is shown; reads nothing for none.
fn any_hud_shown(hashes: &[u32]) -> bool {
    let base = BASE.load(Ordering::Acquire);
    if hashes.is_empty() || base == 0 {
        return false;
    }
    // SAFETY: `BASE` is set only for the known build; the table is checked.
    unsafe {
        hud_table(base).is_some_and(|(entries, count)| {
            hashes.iter().any(|&hash| hud_comp_visible(base, entries, count, hash))
        })
    }
}

/// The signals as they are now; for `Off`, none is read.
fn puzzle_signals(mode: PuzzleAuto, wheel_open: bool) -> PuzzleSignals {
    let full = mode == PuzzleAuto::On;
    let driver = full && crate::vehicle::seat() == crate::vehicle::Seat::Driver;
    PuzzleSignals {
        look_quiet_us: if driver { look_quiet_us(now_us()) } else { None },
        driver,
        non_gameplay: driver && crate::vehicle::camera_director() == "non_gameplay",
        hud: mode != PuzzleAuto::Off && any_hud_shown(PUZZLE_HUD),
        wheel: wheel_open,
    }
}

/// The detector's answer at the last poll ([`refresh_puzzle_cache`]).
static PUZZLE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether a stick puzzle is on screen, as the last 8 ms input poll found:
/// the puzzle drag then moves the right stick with no key held, and the
/// look hook leaves the mouse alone. Always false while `puzzle_auto` is off
/// (the default).
pub fn stick_puzzle_active() -> bool {
    PUZZLE_ACTIVE.load(Ordering::Relaxed)
}

/// Runs the puzzle detector for `mode` and keeps its answer for
/// [`stick_puzzle_active`]. Called from the 8 ms input poll (`mnk_pad`),
/// never from the camera's thread; with `mode` off it reads nothing.
pub fn refresh_puzzle_cache(mode: PuzzleAuto, wheel_open: bool) -> bool {
    let active = mode != PuzzleAuto::Off && puzzle_detected(mode, puzzle_signals(mode, wheel_open));
    if PUZZLE_ACTIVE.swap(active, Ordering::Relaxed) != active {
        tracing::info!(
            mode = mode.as_str(),
            "stick puzzle: automatic drag {} (experimental)",
            if active { "on" } else { "off" }
        );
    }
    active
}

/// Whether the puzzle probe or detector reads the seat and the camera
/// (`vehicle::install` turns its reads on for them).
pub fn puzzle_reads_wanted() -> bool {
    probe_wanted() || mouse::puzzle_auto() != PuzzleAuto::Off
}

/// The probe's file, in `PALMLINE_DATA_DIR`.
const PROBE_FILE: &str = "puzzle-probe.log";
/// The probe writes a line at least this often (µs), and at every change.
const PROBE_EVERY_US: u64 = 250_000;

/// `PALMLINE_PUZZLE_PROBE=1`: log the puzzle signals (no change to input).
static PROBE_WANTED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("PALMLINE_PUZZLE_PROBE")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
});

/// Whether `PALMLINE_PUZZLE_PROBE` asks for the probe.
pub fn probe_wanted() -> bool {
    *PROBE_WANTED
}

/// What the input poll (`mnk_pad`) hands the probe: the sticks it made.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProbeInput {
    /// A left-stick drag is on.
    pub left_drag: bool,
    /// A right-stick drag is on.
    pub right_drag: bool,
    /// The right-stick drag is on with no drag key held (the detector's).
    pub right_auto: bool,
    /// The right stick given to the title.
    pub right_stick: (f32, f32),
}

/// What a probe line is written for when it changes.
#[derive(Clone, Debug, PartialEq)]
struct ProbeKey {
    /// The title asked for the look camera within [`LIVE_US`]; `None`
    /// without the look hook.
    look_live: Option<bool>,
    seat: crate::vehicle::Seat,
    director: &'static str,
    /// The HUD components shown, by hash, sorted.
    hud: Vec<u32>,
    left_drag: bool,
    right_drag: bool,
    right_auto: bool,
    puzzle: bool,
}

#[derive(Default)]
struct ProbeState {
    last_line_us: u64,
    last: Option<ProbeKey>,
}

struct Probe {
    lines: std::sync::mpsc::Sender<String>,
    state: Mutex<ProbeState>,
}

/// The probe, when asked for and its file opens: a thread of its own writes
/// the lines, so the poll never waits on the disk.
static PROBE: LazyLock<Option<Probe>> = LazyLock::new(open_probe);

fn open_probe() -> Option<Probe> {
    use std::io::Write;
    if !probe_wanted() {
        return None;
    }
    let Some(dir) = std::env::var_os("PALMLINE_DATA_DIR").filter(|d| !d.is_empty()) else {
        tracing::warn!(
            "stick puzzle probe: PALMLINE_DATA_DIR is not set, so the probe writes nothing (set it to a folder for {PROBE_FILE})"
        );
        return None;
    };
    let path = std::path::Path::new(&dir).join(PROBE_FILE);
    let file = match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "stick puzzle probe: file not opened, the probe is off");
            return None;
        }
    };
    let (lines, received) = std::sync::mpsc::channel::<String>();
    let spawned = std::thread::Builder::new().name("puzzle-probe".into()).spawn(move || {
        let mut out = std::io::BufWriter::new(file);
        while let Ok(line) = received.recv() {
            let _ = writeln!(out, "{line}");
            while let Ok(more) = received.try_recv() {
                let _ = writeln!(out, "{more}");
            }
            let _ = out.flush();
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "stick puzzle probe: no writer thread, the probe is off");
        return None;
    }
    tracing::info!(path = %path.display(), "stick puzzle probe: on, a line every 250 ms and at each change");
    let _ = lines.send(format!(
        "# stick puzzle probe started (palmline {}); look_pull_age_ms: since the title last asked for the look camera",
        env!("CARGO_PKG_VERSION")
    ));
    Some(Probe { lines, state: Mutex::new(ProbeState::default()) })
}

/// Hex hashes, space-separated.
fn hashes(list: &[u32]) -> String {
    list.iter().map(|h| format!("{h:#010x}")).collect::<Vec<_>>().join(" ")
}

/// One probe line.
fn probe_line(
    at_us: u64,
    quiet_us: Option<u64>,
    key: &ProbeKey,
    input: &ProbeInput,
    why: &str,
    previous_hud: Option<&[u32]>,
) -> String {
    let age = match quiet_us {
        None => "no_hook".to_owned(),
        Some(u64::MAX) => "never".to_owned(),
        Some(us) => (us / 1000).to_string(),
    };
    let drag = match (key.left_drag, key.right_drag, key.right_auto) {
        (false, false, _) => "-",
        (true, false, _) => "left",
        (false, true, false) => "right",
        (false, true, true) => "right(auto)",
        (true, true, false) => "left+right",
        (true, true, true) => "left+right(auto)",
    };
    let (added, removed): (Vec<u32>, Vec<u32>) = match previous_hud {
        Some(before) => (
            key.hud.iter().filter(|h| !before.contains(h)).copied().collect(),
            before.iter().filter(|h| !key.hud.contains(h)).copied().collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let (rx, ry) = input.right_stick;
    format!(
        "t_ms={} why={why} look_pull_age_ms={age} seat={:?} director={} drag={drag} puzzle={} rs={rx:+.3},{ry:+.3} hud_added=[{}] hud_removed=[{}] hud_n={} hud=[{}]",
        at_us / 1000,
        key.seat,
        key.director,
        u8::from(key.puzzle),
        hashes(&added),
        hashes(&removed),
        key.hud.len(),
        hashes(&key.hud),
    )
}

/// The probe's poll (`PALMLINE_PUZZLE_PROBE=1`): from the 8 ms input poll,
/// after the pad is made. Writes a line every 250 ms and when one of the
/// signals changes: the look camera's last ask, the seat, the camera
/// director, the HUD components shown, the drags, and the right stick given
/// to the title. Changes no input; reads nothing without the probe.
pub fn probe_tick(input: ProbeInput) {
    let Some(probe) = PROBE.as_ref() else {
        return;
    };
    let now = now_us();
    let base = BASE.load(Ordering::Acquire);
    let quiet = look_quiet_us(now);
    let key = ProbeKey {
        look_live: quiet.map(|us| us < LIVE_US),
        seat: crate::vehicle::seat(),
        director: crate::vehicle::camera_director(),
        hud: if base != 0 { visible_hud_components(base) } else { Vec::new() },
        left_drag: input.left_drag,
        right_drag: input.right_drag,
        right_auto: input.right_auto,
        puzzle: stick_puzzle_active(),
    };
    let mut state = probe.state.lock().unwrap_or_else(|e| e.into_inner());
    let changed = state.last.as_ref() != Some(&key);
    if !changed && now.saturating_sub(state.last_line_us) < PROBE_EVERY_US {
        return;
    }
    let why = if changed { "change" } else { "tick" };
    let line = probe_line(now, quiet, &key, &input, why, state.last.as_ref().map(|k| k.hud.as_slice()));
    state.last = Some(key);
    state.last_line_us = now;
    let _ = probe.lines.send(line);
}

/// Places the look hook when `PALMLINE_MOUSE_CAMERA=direct` and the image is
/// build 1.0.2.1 (its hook's prologue matches).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !mouse::mnk_enabled() {
        return;
    }
    let found = bytes(base, LOOK_PULL, LOOK_PULL_PROLOGUE.len());
    if found != LOOK_PULL_PROLOGUE {
        if *WANTED {
            tracing::warn!(
                ?found,
                "mouse camera: the title's look function differs (another build?): the mouse stays on the right stick"
            );
        }
        return;
    }
    IMAGE_BASE.store(base, Ordering::Release);
    if !*WANTED {
        return;
    }
    let stub = match callhook::after_stub(look_returned) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "mouse camera: no direct camera (after_stub failed)");
            return;
        }
    };
    AFTER.store(stub, Ordering::Relaxed);
    BASE.store(base, Ordering::Release);
    // SAFETY: the caller's promise; `hook_entry` checks the 8-byte prologue again.
    match unsafe { callhook::hook_entry(base + LOOK_PULL, &LOOK_PULL_PROLOGUE, look_entered) } {
        Ok(()) => tracing::info!(
            at = format_args!("{:#x}", PREFERRED + LOOK_PULL),
            radians_per_count = *CAMERA_SENS,
            "mouse camera: direct 1:1 camera hook installed (PALMLINE_MOUSE_CAMERA=direct)"
        ),
        Err(e) => {
            BASE.store(0, Ordering::Release);
            tracing::warn!(error = %e, "mouse camera: hook not placed; the mouse stays on the right stick");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LIVE_US, PUZZLE_HUD, ProbeInput, ProbeKey, PuzzleAuto, PuzzleSignals, any_hud_shown, parse_direct_camera,
        probe_line, puzzle_detected, refresh_puzzle_cache, stick_puzzle_active,
    };

    #[test]
    fn puzzle_auto_is_off_unless_asked() {
        assert_eq!(PuzzleAuto::default(), PuzzleAuto::Off);
        for (text, mode) in [
            ("0", PuzzleAuto::Off),
            (" off ", PuzzleAuto::Off),
            ("no", PuzzleAuto::Off),
            ("HUD", PuzzleAuto::Hud),
            ("1", PuzzleAuto::On),
            ("on", PuzzleAuto::On),
            ("true", PuzzleAuto::On),
        ] {
            assert_eq!(PuzzleAuto::parse(text), Some(mode), "{text}");
            assert_eq!(PuzzleAuto::from_u8(mode as u8), mode);
            assert_eq!(PuzzleAuto::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(PuzzleAuto::parse("maybe"), None);
        assert_eq!(PuzzleAuto::from_u8(9), PuzzleAuto::Off);
    }

    #[test]
    fn the_puzzle_detector_is_off_by_default_and_conservative_when_on() {
        let quiet = Some(LIVE_US + 1);
        let all = PuzzleSignals { look_quiet_us: quiet, driver: true, non_gameplay: true, hud: true, wheel: false };
        // Off (the default): nothing turns it on.
        assert!(!puzzle_detected(PuzzleAuto::Off, all));
        assert!(!refresh_puzzle_cache(PuzzleAuto::Off, false));
        assert!(!stick_puzzle_active());
        // No puzzle HUD component is known yet: the HUD signal reads nothing.
        assert!(PUZZLE_HUD.is_empty());
        assert!(!any_hud_shown(PUZZLE_HUD));
        // `hud`: the HUD list only.
        let hud_only = PuzzleSignals { hud: true, ..PuzzleSignals::default() };
        assert!(puzzle_detected(PuzzleAuto::Hud, hud_only));
        let no_hud = PuzzleSignals { hud: false, ..all };
        assert!(!puzzle_detected(PuzzleAuto::Hud, no_hud));
        // `on`: the HUD list, or all three of the fallback's signals.
        assert!(puzzle_detected(PuzzleAuto::On, hud_only));
        assert!(puzzle_detected(PuzzleAuto::On, no_hud));
        for one_missing in [
            PuzzleSignals { driver: false, ..no_hud },
            PuzzleSignals { non_gameplay: false, ..no_hud },
            PuzzleSignals { look_quiet_us: Some(LIVE_US), ..no_hud },
            PuzzleSignals { look_quiet_us: None, ..no_hud },
        ] {
            assert!(!puzzle_detected(PuzzleAuto::On, one_missing), "{one_missing:?}");
        }
        // Normal driving: the look camera asked for, the gameplay camera.
        let driving = PuzzleSignals { look_quiet_us: Some(8_000), driver: true, ..PuzzleSignals::default() };
        assert!(!puzzle_detected(PuzzleAuto::On, driving));
        // A cutscene at the wheel that still asks for the look camera.
        assert!(!puzzle_detected(PuzzleAuto::On, PuzzleSignals { non_gameplay: true, ..driving }));
        // Never with the weapon / radio wheel open.
        assert!(!puzzle_detected(PuzzleAuto::On, PuzzleSignals { wheel: true, ..all }));
    }

    #[test]
    fn a_probe_line_names_every_signal() {
        let key = ProbeKey {
            look_live: Some(false),
            seat: crate::vehicle::Seat::Driver,
            director: "non_gameplay",
            hud: vec![0x01c4_6ad2, 0x2c79_0e9c],
            left_drag: false,
            right_drag: true,
            right_auto: true,
            puzzle: true,
        };
        let input = ProbeInput { left_drag: false, right_drag: true, right_auto: true, right_stick: (0.5, -0.25) };
        let line = probe_line(12_345_678, Some(150_000), &key, &input, "change", Some(&[0x01c4_6ad2, 0x1234_5678]));
        assert_eq!(
            line,
            "t_ms=12345 why=change look_pull_age_ms=150 seat=Driver director=non_gameplay drag=right(auto) puzzle=1 \
             rs=+0.500,-0.250 hud_added=[0x2c790e9c] hud_removed=[0x12345678] hud_n=2 hud=[0x01c46ad2 0x2c790e9c]"
        );
        let first = probe_line(1_000, None, &key, &input, "change", None);
        assert!(first.contains("look_pull_age_ms=no_hook") && first.contains("hud_added=[]"));
        assert!(probe_line(1_000, Some(u64::MAX), &key, &input, "tick", None).contains("look_pull_age_ms=never"));
    }

    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    use super::{BASE, IMAGE_BASE, active, camera_live, hud_query_base};

    static TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

    /// The HUD names hash to the values the title's HUD manager keys by.
    #[test]
    fn hud_names_hash_to_the_titles_keys() {
        assert_eq!(super::HUD_QUICK_SELECT, 0x2c79_0e9c);
        assert_eq!(super::HUD_PAUSE_MENU, 0x01c4_6ad2);
        assert_eq!(super::HUD_SHOP_MENU, 0x4ce0_2008);
    }

    #[test]
    fn direct_camera_defaults_on_with_stick_opt_out() {
        assert!(parse_direct_camera(None));
        assert!(parse_direct_camera(Some("")));
        assert!(parse_direct_camera(Some("direct")));
        assert!(parse_direct_camera(Some("1")));
        assert!(parse_direct_camera(Some("native")));
        assert!(!parse_direct_camera(Some("stick")));
        assert!(!parse_direct_camera(Some("emulated")));
        assert!(!parse_direct_camera(Some("0")));
        assert!(!parse_direct_camera(Some("off")));
        assert!(!parse_direct_camera(Some("false")));
        assert!(!parse_direct_camera(Some(" OFF ")));
    }

    #[test]
    fn camera_live_is_true_immediately_after_fresh_last_look() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_base = super::BASE.swap(0x1000, std::sync::atomic::Ordering::SeqCst);
        let prev_last = super::LAST_LOOK_US.swap(super::now_us(), std::sync::atomic::Ordering::SeqCst);
        let prev_wheel = super::RADIAL_WHEEL_CACHED.swap(false, std::sync::atomic::Ordering::SeqCst);
        let prev_wheel_us = super::RADIAL_WHEEL_CACHED_US.swap(super::now_us(), std::sync::atomic::Ordering::SeqCst);
        let live = super::camera_live();
        super::BASE.store(prev_base, std::sync::atomic::Ordering::SeqCst);
        super::LAST_LOOK_US.store(prev_last, std::sync::atomic::Ordering::SeqCst);
        super::RADIAL_WHEEL_CACHED.store(prev_wheel, std::sync::atomic::Ordering::SeqCst);
        super::RADIAL_WHEEL_CACHED_US.store(prev_wheel_us, std::sync::atomic::Ordering::SeqCst);
        assert!(live);
    }

    #[test]
    fn radial_wheel_hud_query_base_is_independent_of_direct_hook() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_base = BASE.swap(0, Ordering::AcqRel);
        let prev_img = IMAGE_BASE.swap(0x14000_0000, Ordering::AcqRel);
        assert_eq!(hud_query_base(), 0x14000_0000);
        assert!(!active(), "direct look hook must still report inactive when BASE == 0");
        assert!(!camera_live(), "direct camera must remain inactive when BASE == 0");
        IMAGE_BASE.store(prev_img, Ordering::Release);
        BASE.store(prev_base, Ordering::Release);
    }
}
