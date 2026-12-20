//! Frame pacing: the title sets a frame interval and waits for each frame
//! to begin. Ours is a clock started by the first interval set, ticking
//! once per interval; the token is the frame number. Each event kind
//! (origin, vblank, flip) happens once per tick, so two waits for the same
//! kind never end on the same tick: the title polls the origin
//! with "token on time-out" (starting its next frame at once) and is paced
//! by a blocking wait for the flip before each present.
//!
//! shortcut: event offsets are ignored (every event is at the tick); tie
//! the clock to presentation if a title paces by them.
//!
//! The title's frame-rate cap (its settings' `frameRateLimit`, the menu's
//! `frame_rate`, `PALMLINE_FRAME_RATE`) gives the interval it asks for from
//! a table of its 60 Hz display (`+0x247ab10`, table `+0x61ece60`): 33.3 ms
//! at 30, 16.7 ms at 40 and 60, and 16.7 ms too for a cap above the
//! display's and for its "no limit" (0). Where that is not the cap's own
//! the clock takes the cap's instead ([`rate_asked`]): 25 ms at 40, 8.3 ms
//! at 120, no wait at all uncapped. (The game clock steps by each frame's
//! real time at every cap, `apps/palmline` `title_frame_rate`.) Ported from VIctory-RT's `VICTORY_FRAME_INTERVAL_MS`
//! (`victory-gpu` `frame`), here following the setting.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);

struct Clock {
    start: Instant,
    interval: Duration,
    /// The interval the title asked for last (`interval` unless the cap
    /// gives one of its own).
    title: Duration,
    /// The tick number at `start` (ticks go on across interval changes).
    first: u64,
}

static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);
static FRAME: AtomicU64 = AtomicU64::new(0);
/// The title's frame-rate cap as it last made its settings current
/// ([`rate_asked`]); `u32::MAX` before that.
static RATE: AtomicU32 = AtomicU32::new(u32::MAX);

/// When the last frame began, for even pacing ([`even_pacing`]).
static LAST_BEGIN: Mutex<Option<Instant>> = Mutex::new(None);

/// `PALMLINE_EVEN_PACING=1`: frames begin at least one interval apart, never
/// sooner to catch up (see [`wait`]). Off unless set. (Zelbrad/VIda-PALMLINE 6426a77.)
fn even_pacing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::on("PALMLINE_EVEN_PACING");
        if on {
            tracing::info!("frame pacing: even (a frame begins at least one interval after the last, never sooner to catch up)");
        }
        on
    })
}

fn clock() -> std::sync::MutexGuard<'static, Option<Clock>> {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the title last asked of [`set_interval`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Asked {
    interval: Duration,
    period: u32,
    flags: u32,
}

static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

/// Keeps `now` in `last`; whether it differs from what was there.
fn asked_anew(last: &mut Option<Asked>, now: Asked) -> bool {
    last.replace(now) != Some(now)
}

/// The interval of the clock's own for a frame-rate cap of `rate` frames a
/// second, where the title's table gives another: 40 (the table's is 60's)
/// and the others between 30 and 60, above 60 (up to its 1000) the cap's,
/// uncapped (0) none at all. `None` where the title's interval is the
/// cap's (30, 60) or for no cap known.
fn cap_interval(rate: u32) -> Option<Duration> {
    match rate {
        0 => Some(Duration::ZERO),
        31..=59 | 61..=1000 => Some(Duration::from_nanos((1e9 / f64::from(rate)).round() as u64)),
        _ => None,
    }
}

/// Starts the clock anew from now at `interval` (after the last tick
/// handed out), the title's last being `title`.
fn restart(c: &mut Option<Clock>, interval: Duration, title: Duration) {
    let first = LAST
        .iter()
        .map(|t| t.load(Ordering::Relaxed))
        .max()
        .unwrap_or(0);
    *c = Some(Clock {
        start: Instant::now(),
        interval,
        title,
        first,
    });
}

/// The frame-rate cap the title is about to make current (its settings'
/// apply, `palmline_hle::settings`). At 40, above 60 and uncapped the clock ticks
/// at the cap's interval in place of the one the title asks for; a change
/// back gives the title's again. Said in the log when it changes.
pub fn rate_asked(rate: u32) {
    if RATE.swap(rate, Ordering::Relaxed) == rate {
        return;
    }
    let mut c = clock();
    let Some(title) = c.as_ref().map(|c| c.title) else {
        // Before the title's first interval: `set_interval` takes it.
        if let Some(ours) = cap_interval(rate) {
            tracing::info!(rate, interval = ?ours, "frame interval: the frame-rate cap's own, from the title's first interval on");
        }
        return;
    };
    let interval = cap_interval(rate).unwrap_or(title);
    if c.as_ref().is_some_and(|c| c.interval == interval) {
        return;
    }
    tracing::info!(rate, ?interval, title = ?title, "frame interval: the frame-rate cap changed");
    restart(&mut c, interval, title);
}

/// Device method: a frame every `length` microseconds. The period is how
/// many intervals a frame may take to reach the display (pipeline depth),
/// not part of the rate.
pub(crate) extern "system" fn set_interval(
    _: This,
    _output: This,
    length: u32,
    period: u32,
    flags: u32,
) -> HRESULT {
    let title = match length {
        0 => SIXTIETH,
        us => Duration::from_micros(u64::from(us)),
    };
    let rate = RATE.load(Ordering::Relaxed);
    // Said only when something of what the title asks changes.
    let asked = Asked { interval: title, period, flags };
    if asked_anew(&mut ASKED.lock().unwrap_or_else(|e| e.into_inner()), asked) {
        match cap_interval(rate) {
            Some(ours) => tracing::info!(
                interval = ?ours,
                title = ?title,
                rate,
                period,
                flags = format_args!("{flags:#x}"),
                "frame interval: the frame-rate cap's own in place of the title's (its table is its 60 Hz display's; \
                 period: the intervals a frame may take to the display)"
            ),
            None => tracing::info!(
                interval = ?title,
                period,
                flags = format_args!("{flags:#x}"),
                "frame interval: asked by the title (period: the intervals a frame may take to the display)"
            ),
        }
    }
    // A new interval starts from now, after the last tick handed out.
    restart(&mut clock(), cap_interval(rate).unwrap_or(title), title);
    S_OK
}

/// The interval the clock paces frames at, once the title set one; `None`
/// before that and uncapped (no wait). For the panel's cap.
pub fn pace() -> Option<Duration> {
    clock().as_ref().map(|c| c.interval).filter(|i| !i.is_zero())
}

/// The clock's interval now (a sixtieth before the title set one), for even
/// pacing ([`even_pacing`]).
fn clock_interval() -> Duration {
    clock().as_ref().map_or(SIXTIETH, |c| c.interval)
}

/// Device method: events are scheduled at every tick.
pub(crate) extern "system" fn schedule(
    _: This,
    _kind: u32,
    _offset: u32,
    _list: *const u8,
    _flags: u32,
) -> HRESULT {
    S_OK
}

/// Draws run on the host so far (input routes tell the world's start by
/// their rate).
pub fn draws_so_far() -> u64 {
    crate::draw::drawn()
}

/// Frames begun so far (frame waits that ended).
pub fn current() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// Per event kind (origin, vblank, flip and later kinds): the last tick a
/// wait for it ended on.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn last(kind: u32) -> &'static AtomicU64 {
    &LAST[(kind as usize).min(LAST.len() - 1)]
}

/// The next tick after now and after the last one a wait for `kind` ended
/// on (an event happens once per tick: a wait woken a little early must not
/// let the next one end on the same tick), how long until it from the clock's
/// sample (the instant last), and the interval.
fn next_tick(kind: u32) -> (u64, Duration, Duration, Instant) {
    let mut clock = clock();
    let c = clock.get_or_insert_with(|| Clock {
        start: Instant::now(),
        interval: SIXTIETH,
        title: SIXTIETH,
        first: 0,
    });
    let sampled = Instant::now();
    let elapsed = sampled.duration_since(c.start).as_nanos();
    let interval = c.interval;
    let interval_ns = interval.as_nanos().max(1);
    let tick =
        (c.first + (elapsed / interval_ns + 1) as u64).max(last(kind).load(Ordering::Relaxed) + 1);
    let at = u128::from(tick - c.first) * interval_ns;
    (
        tick,
        Duration::from_nanos(at.saturating_sub(elapsed) as u64),
        interval,
        sampled,
    )
}

/// The last stretch of a wait to a tick that is spun rather than slept: a
/// sleep overshoots by up to a millisecond or two even at the 1 ms timer
/// resolution (`timeBeginPeriod`, `palmline-hle` `runtime`), and a frame let
/// go late by a varying amount stutters at a cap. 1.5 ms holds the overshoot
/// (0.25 ms was tried elsewhere and stuttered again).
///
/// Its cost: the waiting title thread keeps one CPU thread busy for up to
/// this long per wait that sleeps, about one per frame: at most 4.5 % of one
/// CPU thread at 30 frames a second and 9 % at 60. On a machine short of
/// cores that is time the title's other threads do not get.
const SPIN_MARGIN: Duration = Duration::from_micros(1500);

/// The part of `wait` slept and the part spun.
fn sleep_spin_split(wait: Duration) -> (Duration, Duration) {
    if wait > SPIN_MARGIN { (wait - SPIN_MARGIN, SPIN_MARGIN) } else { (Duration::ZERO, wait) }
}

/// Waits until `wait` after `from`: sleeps all but [`SPIN_MARGIN`] of what is
/// left of it, then spins to the deadline. What was spent since `from` (the
/// clock's sample: the frame-wait bookkeeping, a lock, a preemption) is not
/// waited again.
/// The sleep of a wait that times out: none for a poll (a zero time-out),
/// where Windows would give the thread's turn away on `sleep(0)`.
fn sleep_for_timeout(limit: Duration, sleep: impl FnOnce(Duration)) {
    if !limit.is_zero() {
        sleep(limit);
    }
}

fn sleep_then_spin(from: Instant, wait: Duration) {
    if wait.is_zero() {
        return;
    }
    let Some(deadline) = from.checked_add(wait) else {
        return;
    };
    let (sleep, _) = sleep_spin_split(deadline.saturating_duration_since(Instant::now()));
    if !sleep.is_zero() {
        std::thread::sleep(sleep);
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}
/// Device method: blocks until the next tick (or the time-out); an origin
/// wait then hands out the new frame's token. Other events keep the token
/// the title passes. Ticks are absolute (start plus whole intervals), so
/// lateness never accumulates.
pub(crate) extern "system" fn wait(
    _: This,
    kind: u32,
    timeout_ms: u32,
    _list: *const u8,
    flags: u32,
    token: *mut u64,
) -> HRESULT {
    palmline_tracy::title_thread_name("title: waits for frame events");
    let _zones = crate::submitzones::enter(crate::submitzones::Place::FrameWait);
    let origin = kind == ORIGIN;
    let (mut tick, mut wait, interval, mut from) = next_tick(kind);
    let limit = Duration::from_millis(u64::from(timeout_ms));
    // A poll: its time is up before the clock's next tick can come.
    let _timed = crate::framewaits::call(if limit < interval {
        crate::framewaits::Call::EventPoll
    } else {
        crate::framewaits::Call::EventWait
    });
    // A blocking wait for an event that has happened since the last wait
    // for it ended (a frame took longer than a tick) ends at once, on the
    // tick that passed: sleeping on to the next one cost 17 ms of every
    // 730 ms frame (one run: "2.0 frame waits sleeping 16.8 ms"). Polls (a
    // time-out shorter than a tick) answer as before.
    let even = origin && even_pacing() && limit >= clock_interval();
    if even {
        // Even pacing (`PALMLINE_EVEN_PACING=1`): a frame begins one interval after the last one
        // began, or at once if it is late, but never sooner. On the grid a late frame is
        // followed by one begun at once to catch up (presents 14 ms apart after 45 ms ones at a
        // 33 ms cap), which frame generation shows as a judder.
        let begun = *LAST_BEGIN.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        wait = begun.map_or(Duration::ZERO, |b| (b + clock_interval()).saturating_duration_since(now));
        from = now;
    } else if limit >= wait
        && tick > last(kind).load(Ordering::Relaxed) + 1
    {
        tick -= 1;
        wait = Duration::ZERO;
    }
    crate::framewaits::slept(wait.min(limit).as_micros() as u64);
    let hr = if wait > limit {
        sleep_for_timeout(limit, std::thread::sleep);
        TIMEOUT
    } else {
        sleep_then_spin(from, wait);
        last(kind).fetch_max(tick, Ordering::Relaxed);
        if even {
            // The begin kept on the even schedule when on time (the sleep's few hundred
            // microseconds over do not add up), moved to now when late.
            let now = Instant::now();
            let mut begun = LAST_BEGIN.lock().unwrap_or_else(|e| e.into_inner());
            let target = begun.map_or(now, |b| b + clock_interval());
            *begun = Some(if now.saturating_duration_since(target) < Duration::from_millis(2) { target } else { now });
        }
        S_OK
    };
    #[cfg(feature = "diagnostics")]
    {
        use crate::copystat::{C, add};
        add(C::PaceWaits, 1);
        add(C::PaceUs, wait.min(limit).as_micros() as u64);
    }
    // A frame begun on a time-out takes no tick: its flip still does.
    if origin && (hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0) {
        // Tokens count frames (consecutive), not ticks.
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        // The title's frame as it begins one: the origin event's new token.
        palmline_tracy::frame_mark_named!("title frame (origin event)");
        crate::host::tick();
        crate::cardmem::pressure_tick(frame);
        crate::stall::start();
        crate::reflex::submit_begin();
        if !token.is_null() {
            // SAFETY: checked non-null; the title passes its token.
            unsafe { token.write(frame) };
        }
    }
    #[cfg(feature = "diagnostics")]
    tracing::trace!(
        kind,
        timeout_ms,
        flags,
        hr,
        tick,
        wait_us = wait.as_micros() as u64,
        frame = current(),
        "frame wait: returned"
    );
    hr
}

/// Device method: no statistics are kept. The GDK reports unavailable records with S_FALSE.
pub(crate) extern "system" fn statistics(
    _: This,
    _token: u64,
    _kinds: u32,
    count: *mut u32,
    _out: *mut u8,
) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_frame_statistics_are_unavailable_and_leave_output_untouched() {
        let mut count = 1;
        let mut out = [0xa5; 64];
        let status = statistics(std::ptr::null(), 1, 0x11100, &mut count, out.as_mut_ptr());
        assert_eq!(status, S_FALSE);
        assert_eq!(count, 0);
        assert_eq!(out, [0xa5; 64]);
    }

    /// A poll times out without sleeping; a longer time-out sleeps it out.
    #[test]
    fn a_zero_timeout_does_not_sleep() {
        sleep_for_timeout(Duration::ZERO, |_| panic!("a poll must not sleep"));
        let limit = Duration::from_millis(5);
        let mut slept = None;
        sleep_for_timeout(limit, |duration| slept = Some(duration));
        assert_eq!(slept, Some(limit));
    }
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    /// The title's table has 30, 40 and 60 (40 and its "no limit" as 60);
    /// the clock's own interval is for 40, 120 and uncapped.
    #[test]
    fn the_cap_gives_an_interval_only_where_the_titles_table_has_none() {
        assert_eq!(cap_interval(30), None);
        assert_eq!(cap_interval(40), Some(Duration::from_millis(25)));
        assert_eq!(cap_interval(60), None);
        assert_eq!(cap_interval(u32::MAX), None);
        assert_eq!(cap_interval(120), Some(Duration::from_nanos(8_333_333)));
        assert_eq!(cap_interval(1000), Some(Duration::from_millis(1)));
        assert_eq!(cap_interval(0), Some(Duration::ZERO));
    }

    #[test]
    fn an_interval_asked_for_is_new_only_when_something_of_it_changed() {
        let first = Asked { interval: SIXTIETH, period: 2, flags: 0 };
        let mut last = None;
        assert!(asked_anew(&mut last, first));
        assert!(!asked_anew(&mut last, first));
        for changed in [
            Asked { interval: 2 * SIXTIETH, ..first },
            Asked { period: 3, ..first },
            Asked { flags: 1, ..first },
        ] {
            assert!(asked_anew(&mut last, changed), "{changed:?}");
            assert!(!asked_anew(&mut last, changed), "{changed:?}");
            assert!(asked_anew(&mut last, first), "back from {changed:?}");
        }
    }

    /// A wait sleeps all but the spin margin and spins the rest, to a deadline
    /// counted from the clock's sample: time spent since is not waited again.
    #[test]
    fn a_wait_sleeps_all_but_the_margin_and_spins_to_its_deadline() {
        assert_eq!(sleep_spin_split(Duration::ZERO), (Duration::ZERO, Duration::ZERO));
        assert_eq!(sleep_spin_split(Duration::from_micros(800)), (Duration::ZERO, Duration::from_micros(800)));
        assert_eq!(sleep_spin_split(Duration::from_micros(16_667)), (Duration::from_micros(15_167), SPIN_MARGIN));
        let start = Instant::now();
        sleep_then_spin(start, Duration::from_millis(5));
        assert!(start.elapsed() >= Duration::from_millis(5));
        // A deadline already passed: no wait at all.
        let sampled = Instant::now();
        std::thread::sleep(Duration::from_millis(30));
        let late = Instant::now();
        sleep_then_spin(sampled, Duration::from_millis(20));
        assert!(late.elapsed() < Duration::from_millis(20));
    }
}
