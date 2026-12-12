//! Presents shown at an even pace (`PALMLINE_PRESENT_PACE=1`; off: shown as
//! they come): one that is ready early is held back, by a thread of its own,
//! until the frames' mean time since the one shown before it has passed.
//!
//! Why. The title presents on an even beat, but its threads submit the next
//! frame's lists while a present stands, and how much of them lies ahead of
//! the present in the line of submissions alternates from frame to frame.
//! The host's present is called when the line reaches it, so it comes early
//! after little work and late after much: frames of some 30 and 50 ms in
//! turn at a mean of 37 ms in the source's measurement. A frame-rate cap
//! does not help: it paces the title, which is paced already. The console
//! shows each frame at a refresh, whenever its present was called.
//!
//! What it does. The frame's copy into the back buffer is recorded and sent
//! where it was, in the frame's place among the submissions; only the call
//! that shows it waits. The thread that serves the line goes on with the
//! next submissions meanwhile. A present that finds the one before it still
//! held shows that one first, at once, so at most one is ever held and the
//! back buffers keep their turn. The frame meter counts a held frame when it
//! is shown.
//!
//! What it does not touch: a present while frame generation runs (Palmline's
//! own, Streamline's or Intel's: their generated frames are never counted
//! here, and their inputs are read when the present is called), a present
//! through a swap chain that is not Palmline's own, a present while Reflex
//! marks the frames (its markers are around the call), and a present read
//! back at once. Those are shown as they come, and the pace starts again
//! from nothing after them.
//!
//! What the source measured (Ryzen 7 9800X3D, RTX 4090, 2560x1440, no frame
//! generation, on and off every 12 s of one drive): frames 10 ms or more from
//! the one before 16 % against 76 %, the 95th hundredth 46.7 against 64.2 ms,
//! the mean 37.5 against 37.3 ms. What it costs: a frame held is shown up to
//! three fifths of a frame later than it could have been. Off by default
//! until a run here shows the same.

use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Host;

/// `PALMLINE_PRESENT_PACE=1`: presents held for an even pace.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = switched_on(std::env::var("PALMLINE_PRESENT_PACE").ok().as_deref());
        if on {
            tracing::info!("presents: shown at an even pace (PALMLINE_PRESENT_PACE=1)");
        }
        on
    })
}

/// Whether `PALMLINE_PRESENT_PACE` of `value` turns it on: `1` only.
fn switched_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// A longer time between two presents is no frame (a load, a pause).
const NO_FRAME_NS: f64 = 250e6;
/// Presents the mean time between them is smoothed over.
const SMOOTH: f64 = 8.0;
/// The share of the mean that must have passed since the last one shown: a
/// little under all of it, so that what is held never adds up.
const SHARE: f64 = 0.97;
/// The most a present is held, as a share of the mean.
const HOLD_MOST: f64 = 0.6;
/// Less than this is not worth a thread's waking.
const LEAST_NS: f64 = 1e6;

/// How long a present that is ready now is held, in nanoseconds (0: shown
/// at once). `gap`: since the present before it was ready; `ago`: since one
/// was last shown; `mean`: the mean of the gaps, brought up to date here.
fn hold(mean: &mut f64, gap: Option<f64>, ago: Option<f64>) -> f64 {
    match gap {
        Some(gap) if gap > 0.0 && gap < NO_FRAME_NS => {
            *mean = if *mean == 0.0 { gap } else { *mean + (gap - *mean) / SMOOTH }
        }
        _ => {
            *mean = 0.0;
            return 0.0;
        }
    }
    let Some(ago) = ago else {
        return 0.0;
    };
    let hold = (*mean * SHARE - ago).min(*mean * HOLD_MOST);
    if hold < LEAST_NS { 0.0 } else { hold }
}

/// A present held back: its frame, when it is due, and its copy's
/// submission and the presents in the air with it (for the present-ahead
/// figures, `super::card_clock::present_ahead`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Held {
    pub(super) frame: u64,
    pub(super) due: Instant,
    pub(super) flown: u64,
    pub(super) air: u64,
}

/// What a swap chain's presents keep for their pace.
#[derive(Default)]
pub(super) struct Pace {
    /// When the last present was ready, and when one was last shown.
    ready: Option<Instant>,
    shown: Option<Instant>,
    /// The mean time between presents being ready, in nanoseconds.
    mean: f64,
    /// The present held, if one is.
    held: Option<Held>,
    /// Since the last line: presents, those held, the time they were held
    /// in nanoseconds, and those shown early because the next one came.
    stats: [u64; 4],
    said: Option<Instant>,
}

impl Pace {
    /// A present is ready at `now`: when it is to be shown, if later.
    pub(super) fn ready(&mut self, now: Instant) -> Option<Instant> {
        let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at).as_nanos() as f64);
        let hold = hold(&mut self.mean, since(self.ready.replace(now)), since(self.shown));
        self.stats[0] += 1;
        (hold > 0.0).then(|| now + Duration::from_nanos(hold as u64))
    }

    /// A present that is not paced (frame generation, a frame read back at
    /// once): the pace starts again from nothing after it.
    pub(super) fn forget(&mut self) {
        self.ready = None;
        self.mean = 0.0;
    }

    /// `held`'s present is held until its time.
    pub(super) fn hold(&mut self, held: Held, now: Instant) {
        self.held = Some(held);
        self.stats[1] += 1;
        self.stats[2] += held.due.saturating_duration_since(now).as_nanos() as u64;
    }

    /// When the held present is due, if one is.
    pub(super) fn due(&self) -> Option<Instant> {
        self.held.map(|h| h.due)
    }

    /// The held present, if there is one: to be shown now, `early` if the
    /// next one came before it was due.
    pub(super) fn take(&mut self, early: bool) -> Option<Held> {
        let held = self.held.take()?;
        self.stats[3] += u64::from(early);
        Some(held)
    }

    /// A present was called at `now`.
    pub(super) fn shown(&mut self, now: Instant) {
        self.shown = Some(now);
        let said = *self.said.get_or_insert(now);
        if now.saturating_duration_since(said) < Duration::from_secs(5) || self.stats[0] == 0 {
            return;
        }
        let [all, held, ns, early] = std::mem::take(&mut self.stats);
        self.said = Some(now);
        tracing::info!(
            "presents shown at an even pace in the last 5 s: {held} of {all} held back, {:.1} ms each in the mean, \
             {early} of them shown when the next one came; the presents were ready {:.1} ms apart in the mean",
            if held == 0 { 0.0 } else { ns as f64 / held as f64 / 1e6 },
            self.mean / 1e6,
        );
    }
}

/// When the thread that shows held presents is to look, if it is.
static DUE: (Mutex<Option<Instant>>, Condvar) = (Mutex::new(None), Condvar::new());

/// The thread that shows held presents looks at `due`; `false` if there is
/// no such thread (the present is then shown at once, as without this).
pub(super) fn wake_at(due: Instant) -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    let started = *STARTED.get_or_init(|| std::thread::Builder::new().name("palmline-pace".into()).spawn(serve).is_ok());
    if started {
        *DUE.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(due);
        DUE.1.notify_one();
    }
    started
}

/// Shows each held present when it is due, for as long as the process runs.
fn serve() {
    let (lock, moved) = &DUE;
    loop {
        let due = {
            let mut due = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match due.take() {
                    Some(due) => break due,
                    None => due = moved.wait(due).unwrap_or_else(|e| e.into_inner()),
                }
            }
        };
        // (`sleep`, not the condition's time-out: it wakes within half a
        // millisecond, the other at the system timer's next tick.)
        let wait = due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        // Held again meanwhile, for later (the one this was for was shown
        // when the next came): looked at again then.
        if let Some(later) = super::host().and_then(Host::show_held) {
            let mut due = lock.lock().unwrap_or_else(|e| e.into_inner());
            if due.is_none() {
                *due = Some(later);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_unless_one() {
        assert!(!switched_on(None));
        assert!(!switched_on(Some("0")));
        assert!(!switched_on(Some("")));
        assert!(!switched_on(Some("yes")));
        assert!(switched_on(Some("1")));
        assert!(switched_on(Some(" 1 ")));
    }

    #[test]
    fn nothing_is_held_without_a_mean_or_after_a_pause() {
        let ms = 1e6;
        let mut mean = 0.0;
        // The first present, and the first after it: shown as they come.
        assert_eq!(hold(&mut mean, None, None), 0.0);
        assert_eq!(hold(&mut mean, Some(30.0 * ms), None), 0.0);
        assert_eq!(mean, 30.0 * ms);
        // A pause forgets the mean.
        assert_eq!(hold(&mut mean, Some(400.0 * ms), Some(400.0 * ms)), 0.0);
        assert_eq!(mean, 0.0);
        // So does a gap of nothing (two presents at one instant).
        mean = 30.0 * ms;
        assert_eq!(hold(&mut mean, Some(0.0), Some(1.0 * ms)), 0.0);
        assert_eq!(mean, 0.0);
    }

    #[test]
    fn an_early_present_is_held_and_a_late_one_is_not() {
        let ms = 1e6;
        let mut mean = 40.0 * ms;
        // Ready 20 ms after the last was shown: held to 97 % of the mean.
        let held = hold(&mut mean, Some(40.0 * ms), Some(20.0 * ms));
        assert!((held - 18.8 * ms).abs() < 0.01 * ms, "{held}");
        // Ready when the mean has passed: at once. Just short of it: at once too.
        assert_eq!(hold(&mut mean, Some(40.0 * ms), Some(41.0 * ms)), 0.0);
        assert_eq!(hold(&mut mean, Some(40.0 * ms), Some(38.5 * ms)), 0.0);
        // Never longer than three fifths of the mean.
        assert_eq!(hold(&mut mean, Some(40.0 * ms), Some(2.0 * ms)), 24.0 * ms);
    }

    /// The mean follows the gaps by an eighth of each difference.
    #[test]
    fn the_mean_is_smoothed_over_eight() {
        let ms = 1e6;
        let mut mean = 40.0 * ms;
        hold(&mut mean, Some(48.0 * ms), None);
        assert!((mean - 41.0 * ms).abs() < 1.0, "{mean}");
        hold(&mut mean, Some(33.0 * ms), None);
        assert!((mean - 40.0 * ms).abs() < 1.0, "{mean}");
    }

    /// Presents ready 25 and 50 ms apart in turn are shown some 37 ms apart,
    /// and none later than three fifths of a frame after it was ready.
    #[test]
    fn frames_ready_in_turn_early_and_late_are_shown_evenly() {
        let ms = 1e6;
        let (mut mean, mut now, mut ready, mut shown) = (0.0, 0.0, None::<f64>, None::<f64>);
        let mut gaps = Vec::new();
        for n in 0..200 {
            now += if n % 2 == 0 { 25.0 * ms } else { 50.0 * ms };
            let held = hold(&mut mean, ready.map(|at| now - at), shown.map(|at| now - at));
            ready = Some(now);
            // (Of the mean as it stands, which swings a little about 37.5 ms.)
            assert!(held <= 0.6 * mean + 1.0, "{held} {mean}");
            let at = now + held;
            if let Some(before) = shown
                && n >= 40
            {
                gaps.push(at - before);
            }
            shown = Some(at);
        }
        let (least, most) = gaps.iter().fold((f64::MAX, 0.0f64), |(lo, hi), &g| (lo.min(g), hi.max(g)));
        assert!(least > 35.0 * ms && most < 40.0 * ms, "{least} {most}");
    }

    /// Presents that come evenly are never held: pacing adds nothing to a
    /// steady stream.
    #[test]
    fn even_presents_are_never_held() {
        let ms = 1e6;
        let (mut mean, mut now, mut ready) = (0.0, 0.0, None::<f64>);
        for _ in 0..100 {
            now += 33.3 * ms;
            let held = hold(&mut mean, ready.map(|at| now - at), ready.map(|at| now - at));
            assert_eq!(held, 0.0);
            ready = Some(now);
        }
    }

    /// The pace's book: one held at most, taken once, counted early or not;
    /// forgetting starts the mean again.
    #[test]
    fn a_held_present_is_taken_once() {
        let t0 = Instant::now();
        let mut pace = Pace::default();
        assert_eq!(pace.ready(t0), None, "the first present");
        pace.shown(t0);
        assert_eq!(pace.ready(t0 + Duration::from_millis(40)), None, "the mean is one gap: due already");
        pace.shown(t0 + Duration::from_millis(40));
        // Ready 10 ms after the last shown, at a mean of 40 ms: held.
        let now = t0 + Duration::from_millis(50);
        let due = pace.ready(now).expect("held");
        assert!(due > now && due <= now + Duration::from_millis(24), "{:?}", due - now);
        let held = Held { frame: 7, due, flown: 3, air: 1 };
        pace.hold(held, now);
        assert_eq!(pace.due(), Some(due));
        assert_eq!(pace.take(true), Some(held));
        assert_eq!(pace.take(false), None);
        assert_eq!(pace.stats, [3, 1, (due - now).as_nanos() as u64, 1]);
        pace.forget();
        assert_eq!(pace.ready(now + Duration::from_millis(1)), None, "no gap after forgetting");
    }
}
