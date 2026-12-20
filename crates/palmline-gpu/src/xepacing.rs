//! Even pacing of XeSS frame generation's 3x and 4x off Intel cards, where
//! [`crate::xeunlock`] lifted `libxess_fg.dll`'s cap.
//!
//! Above 2x the library's present loop hands its generated frames to the
//! swap chain one right after the other and schedules only the last of each
//! burst: three or four pictures are counted, but they reach the screen as a
//! clump followed by a gap, and motion looks no smoother than without
//! generation. This puts each generated frame on a time slot of its own:
//! three 16-byte jump thunks of the known build (its present, its scheduler,
//! its deadline arithmetic) are pointed here.
//! - The present thunk sees the burst loop's presents (and the last frame's
//!   after the loop, told apart by the caller's return address). Each
//!   generated frame is handed to the library's own scheduler, which the loop
//!   leaves out; where that scheduler is dormant (its limiter on, or not
//!   enabled), the frame is held to its slot by the wall clock instead (the
//!   real frame's time, the median of the last 15 bursts, by the
//!   multiplier).
//! - The deadline thunk makes every frame of a burst step by the median real
//!   frame time by the multiplier, where the library anchors only the first.
//!
//! The real frame's time with the pacing's own waits taken out is handed to
//! the library as the frame's render time ([`render_time_ms`]). 2x never
//! enters the pacing: its bursts hold one frame, which the library schedules
//! itself. Installed only on the build [`crate::xeunlock`] knows, after its
//! patch took, and only where every thunk, function start and call site
//! holds the bytes below; else the library presents as it does by itself.
//! `PALMLINE_XESS_FG_PACING=0` leaves it out. Every 5 s the log says the
//! gaps the frames came at (`XeSS frame generation pacing:`).
//!
//! The pacing engine is OptiScaler / AMD-NR's XeFGPacing (Coldwood1026,
//! GPL-3.0) as written in Rust by HJY-hajiyang's VDL-FSR and VGLALALA's
//! vodka-rdna (GPL-3.0); see NOTICE.md.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::{self, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};

use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// The switch: `0` leaves the pacing out.
const SWITCH: &str = "PALMLINE_XESS_FG_PACING";

const PRESENT_THUNK_RVA: u32 = 0x25C0;
const NATIVE_PRESENT_RVA: u32 = 0x21F730;
const PACED_CALLER_RVA: u32 = 0x2202ED;
const LAST_FRAME_CALLER_RVA: u32 = 0x220467;
const LIMITER_ENABLED_OFFSET: usize = 0x340;
const BURST_LIMITER_FIELD: usize = 0x28;
const SCHED_THUNK_RVA: u32 = 0x3100;
const SCHED_FN_RVA: u32 = 0x21EE30;
const BURST_GATE_OFFSET: usize = 0xC0;
const SCHED_LIMITER_OFFSET: usize = 0x340;
const SCHED_ENABLE_OFFSET: usize = 0x341;
const RING_SNAPSHOT_FN_RVA: u32 = 0x224CF0;
const RING_OFFSET: usize = 0x168;
const TIMESTAMP_THUNK_RVA: u32 = 0x3430;
const TIMESTAMP_FN_RVA: u32 = 0x224B30;
const RING_MEASURED_OFFSET: usize = 0x1B8;

const THUNK_SIZE: usize = 16;

/// A thunk of the known build: `jmp rel32` to `target`, then `int3` to its
/// 16 bytes.
const fn thunk(at: u32, target: u32) -> [u8; THUNK_SIZE] {
    let rel = (target.wrapping_sub(at + 5)).to_le_bytes();
    let mut t = [0xCC; THUNK_SIZE];
    t[0] = 0xE9;
    t[1] = rel[0];
    t[2] = rel[1];
    t[3] = rel[2];
    t[4] = rel[3];
    t
}

const PRESENT_THUNK_EXPECTED: [u8; THUNK_SIZE] = thunk(PRESENT_THUNK_RVA, NATIVE_PRESENT_RVA);
const SCHED_THUNK_EXPECTED: [u8; THUNK_SIZE] = thunk(SCHED_THUNK_RVA, SCHED_FN_RVA);
const TIMESTAMP_THUNK_EXPECTED: [u8; THUNK_SIZE] = thunk(TIMESTAMP_THUNK_RVA, TIMESTAMP_FN_RVA);

/// The first bytes of the functions called here directly, as the known build
/// holds them (register saves to the shadow space: no address in them).
const NATIVE_PRESENT_START: &[u8] = &[0x4C, 0x89, 0x4C, 0x24, 0x20, 0x55, 0x53, 0x56];
const SCHED_FN_START: &[u8] = &[0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C];
const RING_SNAPSHOT_START: &[u8] = &[0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C];
const TIMESTAMP_FN_START: &[u8] = &[0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x7C];

const SAMPLE_COUNT: usize = 15;
const SCHED_LOG_LIMIT: i32 = 12;
const STATS_WINDOW_NS: i64 = 5_000_000_000;

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32, u64, *mut c_void, *mut c_void, u64) -> i64;
type SchedFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u8, *mut c_void, u32) -> u8;
type RingSnapshotFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void;
type TimestampFn = unsafe extern "system" fn(*mut c_void, *mut i64, *mut c_void, *mut c_void, u32, u32) -> *mut c_void;

/// Cross-thread values: the presenting thread reads the render estimate and
/// notes what it fed the library while the library's present thread updates
/// the estimate.
static RENDER_TIME_NS: AtomicI64 = AtomicI64::new(0);
static FED_FRAME_TIME_BITS: AtomicU64 = AtomicU64::new(0);

struct State {
    base: usize,
    native_present: Option<PresentFn>,
    enabled: bool,
    freq: i64,
    last_burst_qpc: i64,
    period_ns: i64,
    interval_qpc: i64,
    target_qpc: i64,
    samples: [i64; SAMPLE_COUNT],
    sample_count: i32,
    sample_pos: i32,
    paced_frames: i64,
    paced_bursts: i64,
    logged_first_burst: bool,
    sched_native: Option<SchedFn>,
    ring_snapshot: Option<RingSnapshotFn>,
    sched_logged: i32,
    sched_last_index: u64,
    sched_calls: i64,
    sched_refused: i64,
    sched_wait_qpc: i64,
    last_multiplier: i64,
    burst_block_qpc: i64,
    ts_native: Option<TimestampFn>,
    ring: *mut u8,
    next_deadline_ns: i64,
    burst_step_ns: i64,
    last_ts_index: u32,
    last_ts_count_plus1: u32,
    ts_calls: i64,
    ts_rebased: i64,
    ts_clamped: i64,
    last_paced_qpc: i64,
    gap_sum_qpc: i64,
    gap_min_qpc: i64,
    gap_max_qpc: i64,
    gap_count: i32,
    stats_deadline: i64,
}

impl State {
    const fn new() -> State {
        State {
            base: 0,
            native_present: None,
            enabled: false,
            freq: 0,
            last_burst_qpc: 0,
            period_ns: 0,
            interval_qpc: 0,
            target_qpc: 0,
            samples: [0; SAMPLE_COUNT],
            sample_count: 0,
            sample_pos: 0,
            paced_frames: 0,
            paced_bursts: 0,
            logged_first_burst: false,
            sched_native: None,
            ring_snapshot: None,
            sched_logged: 0,
            sched_last_index: u64::MAX,
            sched_calls: 0,
            sched_refused: 0,
            sched_wait_qpc: 0,
            last_multiplier: 0,
            burst_block_qpc: 0,
            ts_native: None,
            ring: null_mut(),
            next_deadline_ns: 0,
            burst_step_ns: 0,
            last_ts_index: 0,
            last_ts_count_plus1: 0,
            ts_calls: 0,
            ts_rebased: 0,
            ts_clamped: 0,
            last_paced_qpc: 0,
            gap_sum_qpc: 0,
            gap_min_qpc: 0,
            gap_max_qpc: 0,
            gap_count: 0,
            stats_deadline: 0,
        }
    }
}

struct SyncCell(UnsafeCell<State>);

// SAFETY: the library's present thread runs the pacing (its present and
// deadline calls come from it); the presenting thread only touches the
// atomics above; [`install`] writes it before any of that runs.
unsafe impl Sync for SyncCell {}

static STATE: SyncCell = SyncCell(UnsafeCell::new(State::new()));

fn state_ptr() -> *mut State {
    STATE.0.get()
}

/// `PALMLINE_XESS_FG_PACING`: off for `0`, `off`, `false`, `no`; else on.
fn switched_on(value: Option<&str>) -> bool {
    !matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("0" | "off" | "false" | "no"))
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switched_on(std::env::var(SWITCH).ok().as_deref()))
}

/// What the frames actually did, as opposed to what the pacing asked them to
/// do. Shared by both pacing paths so the numbers stay comparable.
fn record_gap(s: &mut State, end_qpc: i64) {
    if s.last_paced_qpc != 0 {
        let gap = end_qpc - s.last_paced_qpc;
        s.gap_sum_qpc += gap;
        if s.gap_count == 0 || gap < s.gap_min_qpc {
            s.gap_min_qpc = gap;
        }
        if gap > s.gap_max_qpc {
            s.gap_max_qpc = gap;
        }
        s.gap_count += 1;
    }
    s.last_paced_qpc = end_qpc;

    if s.stats_deadline == 0 {
        reset_stats(s, end_qpc);
    } else if end_qpc >= s.stats_deadline {
        report_stats(s);
        reset_stats(s, end_qpc);
    }
}

fn reset_stats(s: &mut State, now_qpc: i64) {
    s.gap_sum_qpc = 0;
    s.gap_min_qpc = 0;
    s.gap_max_qpc = 0;
    s.gap_count = 0;
    s.stats_deadline = now_qpc + qpc_from_ns(s.freq, STATS_WINDOW_NS);
}

fn report_stats(s: &State) {
    if s.gap_count <= 0 {
        return;
    }
    let fed = f64::from_bits(FED_FRAME_TIME_BITS.load(Relaxed));
    let period_ns = s.period_ns;
    tracing::info!(
        "XeSS frame generation pacing: {}x, real frame {:.2} ms ({:.1} fps), target {:.2} ms a picture; gap {:.2} avg / {:.2} min / {:.2} max ms over {} pictures; scheduler {} calls, {} refused, {:.2} ms avg inside; deadlines {} calls, {} rebased, {} clamped; render time {:.2} ms, given {:.2} ms",
        s.last_multiplier,
        period_ns as f64 / 1_000_000.0,
        if period_ns > 0 { 1e9 / period_ns as f64 } else { 0.0 },
        ms_from_qpc(s.freq, s.interval_qpc),
        ms_from_qpc(s.freq, s.gap_sum_qpc / i64::from(s.gap_count)),
        ms_from_qpc(s.freq, s.gap_min_qpc),
        ms_from_qpc(s.freq, s.gap_max_qpc),
        s.gap_count,
        s.sched_calls,
        s.sched_refused,
        if s.sched_calls > 0 { ms_from_qpc(s.freq, s.sched_wait_qpc / s.sched_calls) } else { 0.0 },
        s.ts_calls,
        s.ts_rebased,
        s.ts_clamped,
        RENDER_TIME_NS.load(Relaxed) as f64 / 1_000_000.0,
        fed,
    );
}

/// The median of the last [`SAMPLE_COUNT`] real frame times, `ns` the newest.
fn push_period(s: &mut State, ns: i64) {
    if ns <= 0 {
        return;
    }
    s.samples[s.sample_pos as usize] = ns;
    s.sample_pos = (s.sample_pos + 1) % SAMPLE_COUNT as i32;
    if s.sample_count < SAMPLE_COUNT as i32 {
        s.sample_count += 1;
    }
    let count = s.sample_count as usize;
    let mut sorted = [0i64; SAMPLE_COUNT];
    sorted[..count].copy_from_slice(&s.samples[..count]);
    sorted[..count].sort_unstable();
    s.period_ns = sorted[count / 2];
}

/// Burst bookkeeping, shared by both pacing paths: the gap between two burst
/// starts is one real frame, and the median of recent ones divided by the
/// multiplier is the interval they are both aiming at.
fn note_frame(s: &mut State, index: u64, count: u64, now_qpc: i64) {
    if index > 1 {
        return;
    }
    if s.last_burst_qpc != 0 {
        let period = ns_from_qpc(s.freq, now_qpc - s.last_burst_qpc);
        push_period(s, period);
    }
    if s.period_ns > 0 {
        let block_ns = ns_from_qpc(s.freq, s.burst_block_qpc);
        let render_ns = if s.period_ns > block_ns { s.period_ns - block_ns } else { 0 };
        RENDER_TIME_NS.store(render_ns, Relaxed);
    }
    s.burst_block_qpc = 0;
    s.last_burst_qpc = now_qpc;
    s.paced_bursts += 1;
    if s.period_ns > 0 && s.freq > 0 {
        s.interval_qpc = qpc_from_ns(s.freq, s.period_ns / (count as i64 + 1));
    }
}

fn wait_until(freq: i64, target_qpc: i64) {
    let mut now = now_qpc();
    let yield_below = qpc_from_ns(freq, 200_000);
    while now < target_qpc {
        if target_qpc - now > yield_below {
            std::thread::yield_now();
        } else {
            std::hint::spin_loop();
        }
        now = now_qpc();
    }
}

/// Wall-clock pacing, where the library's scheduler is dormant. `index` is
/// the frame's place in the burst (0 the real frame; the loop presents 1 to
/// `count - 1`) and `count` the generated frames.
fn pace_frame(index: u64, count: u64) {
    let multiplier = count as i64 + 1;
    // 2x is what the library already schedules correctly.
    if multiplier <= 2 {
        return;
    }

    let now = now_qpc();
    // SAFETY: the library's present thread alone (see [`SyncCell`]).
    let s = unsafe { &mut *state_ptr() };
    note_frame(s, index, count, now);

    if index <= 1 {
        // Nothing to pace against until a whole real frame has been seen.
        if s.period_ns <= 0 || s.interval_qpc <= 0 {
            return;
        }
        s.target_qpc = now + s.interval_qpc;
        if !s.logged_first_burst {
            s.logged_first_burst = true;
            tracing::info!(
                "XeSS frame generation pacing: {}x, real frame {:.3} ms -> {:.3} ms a picture",
                multiplier,
                s.period_ns as f64 / 1_000_000.0,
                (s.period_ns / multiplier) as f64 / 1_000_000.0,
            );
        }
    } else {
        if s.interval_qpc <= 0 {
            return;
        }
        s.target_qpc += s.interval_qpc;
    }

    // A hitch that already put us a whole frame behind: this burst is given
    // up rather than the present thread stalled catching up.
    let latest = now + qpc_from_ns(s.freq, s.period_ns);
    if s.target_qpc > latest {
        s.target_qpc = latest;
    }

    wait_until(s.freq, s.target_qpc);
    s.paced_frames += 1;
    record_gap(s, now_qpc());
}

/// Hands one generated frame to the library's own scheduler.
///
/// # Safety
/// `ctx` and `burst` are the library's live context and burst of the
/// present that is running.
unsafe fn schedule_frame(ctx: *mut c_void, burst: *const u8, index: u64) {
    // (The state is borrowed apart before and after each call into the
    // library, which may reach the deadline thunk, [`ts_detour`].)
    // SAFETY: the library's present thread alone (see [`SyncCell`]); inside
    // the live context (as the caller says).
    let (ring, freq, snapshot, sched) = unsafe {
        let s = &mut *state_ptr();
        s.ring = ctx.cast::<u8>().add(RING_OFFSET);
        (s.ring, s.freq, s.ring_snapshot, s.sched_native)
    };
    let (Some(snapshot), Some(sched)) = (snapshot, sched) else {
        return;
    };

    let mut timing = [0u8; 0x20];
    // SAFETY: the library's function of this signature (its start checked
    // at [`install`]) on its live ring, with room for the answer.
    unsafe { snapshot(ring.cast(), timing.as_mut_ptr().cast()) };

    // SAFETY: inside the live burst.
    let (gate, count) = unsafe { (*burst.add(BURST_GATE_OFFSET) & 1, read_unaligned(burst.add(8).cast::<u64>())) };
    let before = now_qpc();
    // SAFETY: as above.
    note_frame(unsafe { &mut *state_ptr() }, index, count, before);

    // SAFETY: the library's scheduler (its start checked at [`install`]) with
    // the arguments its own last-frame call gives it.
    let scheduled = unsafe { sched(ctx, burst.cast_mut().cast(), gate, timing.as_mut_ptr().cast(), index as u32) };
    let after = now_qpc();

    // SAFETY: as above.
    let s = unsafe { &mut *state_ptr() };
    s.sched_calls += 1;
    if scheduled == 0 {
        s.sched_refused += 1;
    }
    s.sched_wait_qpc += after - before;
    s.burst_block_qpc += after - before;

    if s.sched_logged < SCHED_LOG_LIMIT && index != s.sched_last_index {
        s.sched_last_index = index;
        s.sched_logged += 1;
        let ctx_bytes = ctx as *const u8;
        // SAFETY: inside the live context; the answer just written.
        let (limiter, enable, samples, median) = unsafe {
            (
                *ctx_bytes.add(SCHED_LIMITER_OFFSET),
                *ctx_bytes.add(SCHED_ENABLE_OFFSET),
                read_unaligned(timing.as_ptr().cast::<u64>()),
                read_unaligned(timing.as_ptr().add(8).cast::<i64>()),
            )
        };
        tracing::info!(
            "XeSS frame generation pacing: picture {}/{} {} in {:.3} ms (limiter {} enable {}, ring {} samples, median {})",
            index,
            count + 1,
            if scheduled != 0 { "scheduled" } else { "refused" },
            ms_from_qpc(freq, after - before),
            limiter,
            enable,
            samples,
            median,
        );
    }
    record_gap(s, after);
}

/// The library's limiter already holds the burst's last frame back under
/// these conditions, so it must not be held back a second time.
///
/// # Safety
/// As [`schedule_frame`].
unsafe fn library_paces_last_frame(ctx: *mut c_void, burst: *const u8, count: u64) -> bool {
    if count <= 2 {
        return false;
    }
    let ctx_bytes = ctx as *const u8;
    // SAFETY: both inside the live context and burst.
    unsafe {
        *ctx_bytes.add(LIMITER_ENABLED_OFFSET) != 0 && read_unaligned(burst.add(BURST_LIMITER_FIELD).cast::<u32>()) == 0
    }
}

/// # Safety
/// `ctx` is the library's live context.
unsafe fn scheduler_usable(ctx: *mut c_void) -> bool {
    let ctx_bytes = ctx as *const u8;
    // SAFETY: inside the live context.
    unsafe { *ctx_bytes.add(SCHED_LIMITER_OFFSET) == 0 && *ctx_bytes.add(SCHED_ENABLE_OFFSET) != 0 }
}

/// Called from the present thunk for the burst loop's presents and the last
/// frame's after it: paces them, leaving every other caller untouched.
///
/// # Safety
/// The arguments of the library's own present call.
unsafe fn try_pace(ctx: *mut c_void, arg5: *mut c_void, arg6: *mut c_void, arg7: u64, is_last: bool) {
    if ctx.is_null() || arg5.is_null() {
        return;
    }

    // arg7 is 1 for the loop's presents and 0 for the last one; anything
    // else is not a call this hook touches. Only the low byte is written.
    let flag = arg7 as u8;
    if (flag == 1) == is_last {
        return;
    }

    // SAFETY: the burst the present's fifth argument points into.
    let burst = unsafe { (arg5 as *const u8).offset(-0x38) };
    // SAFETY: inside the live burst.
    let count = unsafe { read_unaligned(burst.add(8).cast::<u64>()) };
    if !(1..=5).contains(&count) {
        return;
    }

    let mut index = count;
    if !is_last {
        // SAFETY: inside the live burst.
        let frames = unsafe { read_unaligned(burst.cast::<*const u8>()) };
        if frames.is_null() || (arg6 as usize) < (frames as usize) {
            return;
        }
        let offset = arg6 as usize - frames as usize;
        if !offset.is_multiple_of(8) {
            return;
        }
        index = (offset / 8) as u64;
        // The loop presents frames 1 to count - 1.
        if index < 1 || index >= count {
            return;
        }
    }

    // SAFETY: the library's present thread alone (see [`SyncCell`]).
    let scheduler = unsafe {
        let s = &mut *state_ptr();
        s.last_multiplier = count as i64 + 1;
        s.sched_native.is_some()
    };
    // SAFETY: the live context (as the caller says).
    if scheduler && unsafe { scheduler_usable(ctx) } {
        // The library's own call keeps the last frame; only the loop's
        // frames need the missing schedule call.
        if !is_last {
            // SAFETY: as the caller says.
            unsafe { schedule_frame(ctx, burst, index) };
        }
        return;
    }

    // SAFETY: as the caller says.
    if is_last && unsafe { library_paces_last_frame(ctx, burst, count) } {
        return;
    }
    pace_frame(index, count);
}

/// The library's deadline arithmetic (`0x3430 -> 0x224B30`). It anchors
/// only `index == 1` and clamps the step; this rewrites the answer so every
/// frame of a burst steps by `median / (count + 1)`.
unsafe extern "system" fn ts_detour(
    a1: *mut c_void,
    out: *mut i64,
    lookup: *mut c_void,
    timing: *mut c_void,
    index: u32,
    count_plus1: u32,
) -> *mut c_void {
    // SAFETY: written once by [`install`] before the thunk led here.
    let native = unsafe { (*state_ptr()).ts_native };
    let result = match native {
        // SAFETY: the library's own function, with its caller's arguments.
        Some(f) => unsafe { f(a1, out, lookup, timing, index, count_plus1) },
        None => return out.cast(),
    };

    if out.is_null() || timing.is_null() || index == 0 || index > 5 || count_plus1 < 2 {
        return result;
    }

    // SAFETY: the library's timing block of the call.
    let median = unsafe { read_unaligned((timing as *const u8).add(8).cast::<i64>()) };
    let unit = median / i64::from(count_plus1);
    if unit <= 0 {
        return result;
    }

    // SAFETY: the library's present thread alone (see [`SyncCell`]); no
    // other borrow of it is held across the call into the library above.
    let s = unsafe { &mut *state_ptr() };
    s.ts_calls += 1;
    let fresh = index == 1 || index <= s.last_ts_index || count_plus1 != s.last_ts_count_plus1;
    if fresh {
        let mut native_unit = unit;
        if !s.ring.is_null() {
            // SAFETY: inside the live context's ring (set by [`schedule_frame`]).
            let mut f = unsafe { read_unaligned(s.ring.add(RING_MEASURED_OFFSET).cast::<f32>()) };
            if !(0.125..=500.0).contains(&f) {
                f = 500.0;
            }
            let f_ns = (f * 1_000_000.0) as i64;
            let clamped_unit = f_ns / i64::from(count_plus1);
            if clamped_unit < native_unit {
                native_unit = clamped_unit;
                s.ts_clamped += 1;
            }
        }
        // SAFETY: the answer just written by the library.
        let native_out = unsafe { *out };
        s.next_deadline_ns = native_out + i64::from(index) * (unit - native_unit);
        s.burst_step_ns = unit;
        s.ts_rebased += 1;
    } else {
        s.next_deadline_ns += s.burst_step_ns;
    }

    s.last_ts_index = index;
    s.last_ts_count_plus1 = count_plus1;
    // SAFETY: the library's answer.
    unsafe { *out = s.next_deadline_ns };
    result
}

/// Naked wrapper: takes the return address before a prologue changes
/// `[rsp]`, then forwards every present argument and that caller to
/// [`present_detour_impl`]. The library reaches the thunk by a plain `call`,
/// so `[rsp]` at entry is the call site (`0x2202ED`, `0x220467`, or one of
/// two other callers).
#[unsafe(naked)]
unsafe extern "system" fn present_detour(
    _ctx: *mut c_void,
    _a2: u32,
    _a3: u32,
    _a4: u64,
    _arg5: *mut c_void,
    _arg6: *mut c_void,
    _arg7: u64,
) -> i64 {
    core::arch::naked_asm!(
        "sub rsp, 0x48",
        "mov r10, r9",
        "mov r11, r8",
        "mov rax, rdx",
        "mov rdx, rcx",
        "mov rcx, [rsp+0x48]",
        "mov r8, rax",
        "mov r9, r11",
        "mov [rsp+0x20], r10",
        "mov rax, [rsp+0x70]",
        "mov [rsp+0x28], rax",
        "mov rax, [rsp+0x78]",
        "mov [rsp+0x30], rax",
        "mov rax, [rsp+0x80]",
        "mov [rsp+0x38], rax",
        "call {helper}",
        "add rsp, 0x48",
        "ret",
        helper = sym present_detour_impl,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn present_detour_impl(
    caller: usize,
    ctx: *mut c_void,
    a2: u32,
    a3: u32,
    a4: u64,
    arg5: *mut c_void,
    arg6: *mut c_void,
    arg7: u64,
) -> i64 {
    // SAFETY: written once by [`install`] before the thunk led here.
    let (enabled, base, native) = unsafe {
        let s = &*state_ptr();
        (s.enabled, s.base, s.native_present)
    };
    if enabled {
        if caller == base.wrapping_add(PACED_CALLER_RVA as usize) {
            // SAFETY: the library's own present call.
            unsafe { try_pace(ctx, arg5, arg6, arg7, false) };
        } else if caller == base.wrapping_add(LAST_FRAME_CALLER_RVA as usize) {
            // SAFETY: as above.
            unsafe { try_pace(ctx, arg5, arg6, arg7, true) };
        }
    }
    match native {
        // SAFETY: the library's own present, with its caller's arguments.
        Some(f) => unsafe { f(ctx, a2, a3, a4, arg5, arg6, arg7) },
        None => 0,
    }
}

/// The 16 bytes written over a thunk: `jmp qword ptr [rip+0]` to `detour`,
/// then `int3`.
fn jump_to(detour: usize) -> [u8; THUNK_SIZE] {
    let mut replacement = [0xCCu8; THUNK_SIZE];
    replacement[0] = 0xFF;
    replacement[1] = 0x25;
    replacement[2..6].fill(0);
    replacement[6..14].copy_from_slice(&(detour as u64).to_le_bytes());
    replacement
}

/// The place at `rva` holds `expected`.
fn holds(base: *const u8, rva: u32, expected: &[u8]) -> bool {
    crate::xeunlock::read(base, rva, expected.len()).as_deref() == Some(expected)
}

/// A call (`call rel32`) to the present thunk ends right before `ret_rva`.
fn calls_present(base: *const u8, ret_rva: u32) -> bool {
    let mut call = [0u8; 5];
    call[0] = 0xE8;
    call[1..].copy_from_slice(&PRESENT_THUNK_RVA.wrapping_sub(ret_rva).to_le_bytes());
    holds(base, ret_rva - 5, &call)
}

/// Points the thunk at `rva` (checked to hold `expected`) at `detour`.
fn hook_thunk(base: *const u8, rva: u32, expected: &[u8; THUNK_SIZE], detour: usize) -> bool {
    if !holds(base, rva, expected) {
        tracing::warn!("XeSS frame generation pacing: the thunk at {rva:#x} holds other bytes; not hooked");
        return false;
    }
    match crate::xeunlock::write(base, rva, &jump_to(detour)) {
        Ok(()) => true,
        Err(why) => {
            tracing::warn!(why, "XeSS frame generation pacing: the thunk at {rva:#x} could not be written");
            // (Should the write have landed in part: the thunk as it was.)
            if !holds(base, rva, expected) {
                let _ = crate::xeunlock::write(base, rva, expected);
            }
            false
        }
    }
}

fn now_qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: a valid out pointer.
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

fn ns_from_qpc(freq: i64, delta: i64) -> i64 {
    if freq > 0 { ((i128::from(delta) * 1_000_000_000) / i128::from(freq)) as i64 } else { 0 }
}

fn qpc_from_ns(freq: i64, ns: i64) -> i64 {
    if freq > 0 { ((i128::from(ns) * i128::from(freq)) / 1_000_000_000) as i64 } else { 0 }
}

fn ms_from_qpc(freq: i64, qpc: i64) -> f64 {
    if freq > 0 { (qpc as f64 * 1000.0) / freq as f64 } else { 0.0 }
}

/// # Safety
/// `p` points at a readable `T`.
unsafe fn read_unaligned<T: Copy>(p: *const T) -> T {
    // SAFETY: as the caller says.
    unsafe { ptr::read_unaligned(p) }
}

/// Points the library's present, scheduler and deadline thunks here, on the
/// known build after [`crate::xeunlock::apply`] took and before its first
/// context is made. Once: a second call answers what the first did. Where a
/// byte does not match, the library presents as it does by itself.
pub(crate) fn install(module: *mut c_void) -> bool {
    static DONE: OnceLock<bool> = OnceLock::new();
    *DONE.get_or_init(|| install_once(module))
}

fn install_once(module: *mut c_void) -> bool {
    if !enabled() {
        tracing::info!("XeSS frame generation pacing: left out ({SWITCH}=0)");
        return false;
    }
    if let Err(why) = crate::xeunlock::known_build(module) {
        tracing::warn!(why, "XeSS frame generation pacing: not installed");
        return false;
    }
    let base = module.cast_const().cast::<u8>();
    let starts = [NATIVE_PRESENT_RVA, PACED_CALLER_RVA, LAST_FRAME_CALLER_RVA];
    if !holds(base, NATIVE_PRESENT_RVA, NATIVE_PRESENT_START)
        || !calls_present(base, PACED_CALLER_RVA)
        || !calls_present(base, LAST_FRAME_CALLER_RVA)
    {
        tracing::warn!(
            "XeSS frame generation pacing: the library's present or its callers ({starts:x?}) hold other bytes; not installed"
        );
        return false;
    }
    let mut freq = 0i64;
    // SAFETY: a valid out pointer.
    if unsafe { QueryPerformanceFrequency(&mut freq) } == 0 || freq <= 0 {
        tracing::warn!("XeSS frame generation pacing: no performance counter; not installed");
        return false;
    }
    // SAFETY: nothing of the library runs yet (no context is made), so
    // nothing else reaches the state.
    let s = unsafe { &mut *state_ptr() };
    *s = State::new();
    s.freq = freq;
    s.base = base as usize;
    // SAFETY: the library's present (its start checked above), of this
    // signature.
    s.native_present =
        Some(unsafe { std::mem::transmute::<*const u8, PresentFn>(base.add(NATIVE_PRESENT_RVA as usize)) });
    s.enabled = true;
    if !hook_thunk(base, PRESENT_THUNK_RVA, &PRESENT_THUNK_EXPECTED, present_detour as *const () as usize) {
        *s = State::new();
        return false;
    }

    // The scheduler is called directly: only where its thunk, its start and
    // the ring snapshot's are the known build's; else the wall clock paces.
    let scheduler = holds(base, SCHED_THUNK_RVA, &SCHED_THUNK_EXPECTED)
        && holds(base, SCHED_FN_RVA, SCHED_FN_START)
        && holds(base, RING_SNAPSHOT_FN_RVA, RING_SNAPSHOT_START);
    let mut deadlines = false;
    if scheduler {
        // SAFETY: the library's functions (their starts checked above), of
        // these signatures.
        unsafe {
            s.sched_native = Some(std::mem::transmute::<*const u8, SchedFn>(base.add(SCHED_FN_RVA as usize)));
            s.ring_snapshot =
                Some(std::mem::transmute::<*const u8, RingSnapshotFn>(base.add(RING_SNAPSHOT_FN_RVA as usize)));
        }
        if holds(base, TIMESTAMP_FN_RVA, TIMESTAMP_FN_START) {
            // SAFETY: as above.
            s.ts_native =
                Some(unsafe { std::mem::transmute::<*const u8, TimestampFn>(base.add(TIMESTAMP_FN_RVA as usize)) });
            deadlines = hook_thunk(base, TIMESTAMP_THUNK_RVA, &TIMESTAMP_THUNK_EXPECTED, ts_detour as *const () as usize);
            if !deadlines {
                s.ts_native = None;
            }
        }
    }
    tracing::info!(
        scheduler,
        deadlines,
        "XeSS frame generation pacing: each generated picture above 2x gets a time slot of its own ({})",
        if scheduler { "through the library's own scheduler" } else { "by the wall clock" }
    );
    true
}

/// Milliseconds of frame the title actually got to render: the measured
/// real frame time with the pacing's own waits taken out. Zero until a burst
/// has been measured, which leaves the measuring to the library.
pub(crate) fn render_time_ms() -> f64 {
    let ns = RENDER_TIME_NS.load(Relaxed);
    if ns > 0 { ns as f64 / 1_000_000.0 } else { 0.0 }
}

/// Notes the render time handed to the library, for the 5 s line.
pub(crate) fn note_fed_frame_time(ms: f64) {
    FED_FRAME_TIME_BITS.store(ms.to_bits(), Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize};

    static SAW_A2: AtomicU64 = AtomicU64::new(0);
    static SAW_A3: AtomicU64 = AtomicU64::new(0);
    static SAW_A4: AtomicU64 = AtomicU64::new(0);
    static SAW_ARG5: AtomicUsize = AtomicUsize::new(0);
    static SAW_ARG6: AtomicUsize = AtomicUsize::new(0);
    static SAW_ARG7: AtomicU64 = AtomicU64::new(0);

    unsafe extern "system" fn mock_present(
        _ctx: *mut c_void,
        a2: u32,
        a3: u32,
        a4: u64,
        arg5: *mut c_void,
        arg6: *mut c_void,
        arg7: u64,
    ) -> i64 {
        SAW_A2.store(u64::from(a2), Relaxed);
        SAW_A3.store(u64::from(a3), Relaxed);
        SAW_A4.store(a4, Relaxed);
        SAW_ARG5.store(arg5 as usize, Relaxed);
        SAW_ARG6.store(arg6 as usize, Relaxed);
        SAW_ARG7.store(arg7, Relaxed);
        0x1234
    }

    #[test]
    fn the_naked_present_forwards_every_argument() {
        // SAFETY: this test alone drives the state, and puts it back.
        unsafe {
            *state_ptr() = State::new();
            (*state_ptr()).native_present = Some(mock_present);
            let ret = present_detour(
                0x10 as *mut c_void,
                0x1111,
                0x2222,
                0x3333_4444_5555_6666,
                0x20 as *mut c_void,
                0x30 as *mut c_void,
                0x7777_8888_9999_aaaa,
            );
            *state_ptr() = State::new();
            assert_eq!(ret, 0x1234);
        }
        assert_eq!(SAW_A2.load(Relaxed), 0x1111);
        assert_eq!(SAW_A3.load(Relaxed), 0x2222);
        assert_eq!(SAW_A4.load(Relaxed), 0x3333_4444_5555_6666);
        assert_eq!(SAW_ARG5.load(Relaxed), 0x20);
        assert_eq!(SAW_ARG6.load(Relaxed), 0x30);
        assert_eq!(SAW_ARG7.load(Relaxed), 0x7777_8888_9999_aaaa);
    }

    /// The thunks as the known build holds them (read from it).
    #[test]
    fn the_thunks_are_the_known_builds() {
        let ending = [0xCC; 11];
        assert_eq!(PRESENT_THUNK_EXPECTED[..5], [0xE9, 0x6B, 0xD1, 0x21, 0x00]);
        assert_eq!(SCHED_THUNK_EXPECTED[..5], [0xE9, 0x2B, 0xBD, 0x21, 0x00]);
        assert_eq!(TIMESTAMP_THUNK_EXPECTED[..5], [0xE9, 0xFB, 0x16, 0x22, 0x00]);
        for t in [PRESENT_THUNK_EXPECTED, SCHED_THUNK_EXPECTED, TIMESTAMP_THUNK_EXPECTED] {
            assert_eq!(t[5..], ending);
        }
    }

    #[test]
    fn the_jump_fits_a_thunk() {
        let j = jump_to(0x1122_3344_5566_7788);
        assert_eq!(j[..6], [0xFF, 0x25, 0, 0, 0, 0]);
        assert_eq!(j[6..14], 0x1122_3344_5566_7788u64.to_le_bytes());
        assert_eq!(j[14..], [0xCC, 0xCC]);
    }

    #[test]
    fn the_switch_turns_it_off_only_when_asked() {
        for on in [None, Some(""), Some("1"), Some("on")] {
            assert!(switched_on(on), "{on:?}");
        }
        for off in [Some("0"), Some(" off "), Some("FALSE"), Some("no")] {
            assert!(!switched_on(off), "{off:?}");
        }
    }

    #[test]
    fn the_period_is_the_median_of_the_last_frames() {
        let mut s = State::new();
        for ns in [10, 30, 20] {
            push_period(&mut s, ns);
        }
        assert_eq!(s.period_ns, 20);
        push_period(&mut s, 0);
        assert_eq!(s.sample_count, 3);
        for _ in 0..SAMPLE_COUNT {
            push_period(&mut s, 50);
        }
        assert_eq!(s.period_ns, 50);
    }

    #[test]
    fn counter_conversions_round_trip() {
        let freq = 10_000_000i64;
        assert_eq!(ns_from_qpc(freq, 100), 10_000);
        assert_eq!(qpc_from_ns(freq, 10_000), 100);
        // No overflow over a long run.
        assert_eq!(ns_from_qpc(freq, 10_000_000 * 86_400 * 30), 1_000_000_000 * 86_400 * 30);
        assert_eq!(ns_from_qpc(0, 5), 0);
    }

    /// This test's own executable is no known build: nothing is hooked.
    #[test]
    fn another_image_is_not_hooked() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        // SAFETY: the calling process's own module.
        let own = unsafe { GetModuleHandleW(std::ptr::null()) };
        assert!(!install_once(own));
        assert!(!install_once(std::ptr::null_mut()));
    }
}
