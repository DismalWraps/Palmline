//! The game clock's step: measured always, smoothed when asked
//! (`PALMLINE_SMOOTH_CLOCK`, off unless set to an on word).
//!
//! The title moves its world, and turns its camera with the mouse, by the
//! real time since its last game tick, read once a tick (`apps/palmline`
//! `run::switches` `title_clock`). Its update thread begins a tick when its
//! render thread has finished the frame before, and that one waits for the
//! submit thread's present, so the ticks come at the beat of the line of
//! submissions, which above the 30 cap is uneven.
//!
//! Measured on the house save (uncapped, Reflex on): each tick's own time
//! is within about 1.2 ms (median) of the time between the card's ends of
//! its frame and the one before, so the game already moves the world by
//! about what each frame stays on the screen. Smoothing makes the steps
//! even (their change from one to the next 95th percentile 1.0 ms against
//! 4.8) but sets them a little further from the frames' own spacing, so it
//! stays off by default; the judder above 30 is the frames' uneven spacing
//! itself, not the clock.
//!
//! What it does when on ([`Smoother`]): each tick is given the mean of the
//! last eight ticks' real times (without the longest and the shortest),
//! plus an eighth of what the steps given so far owe to real time; what
//! would be owed past two such means is let go, so the game's time keeps
//! to real time within a few frames. A tick far from that mean (a load, a
//! pause, a hitch) is given as it is and nothing is owed after it; two in a
//! row are a new pace, which the mean starts again from. The mouse camera
//! turns by the same share of its counts ([`MouseShare`]): a tick given
//! less time than it took holds the rest of its counts for the next, which
//! takes them when it is given more; it never gives counts the mouse has
//! not sent, and a hand-out with no new counts gives all that is held.
//!
//! What it measures, whether it smooths or not: the steps given and the
//! ticks' real times, for the frame meter's line (also set against the
//! times between presents, on every card), and the steps by frame number
//! for Reflex's line, which sets them against the times between the card's
//! ends of the frames (`crate::reflex`).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Ticks the mean is taken over.
const HISTORY: usize = 8;
/// Ticks seen before any is smoothed.
const LEAST_HISTORY: usize = 3;
/// What is owed is paid back by this share a tick.
const REPAY: f64 = 8.0;
/// A tick this many times the mean, and [`HITCH_LEAST`] seconds over it, is
/// given as it is.
const HITCH_SHARE: f64 = 2.5;
const HITCH_LEAST: f64 = 0.012;
/// What may be owed, in means.
const MOST_OWED: f64 = 2.0;
/// The shortest step given, in seconds.
const LEAST_STEP: f64 = 0.000_25;

/// `PALMLINE_SMOOTH_CLOCK`: off unless set to an on word.
pub fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::asked("PALMLINE_SMOOTH_CLOCK").unwrap_or(false);
        if on {
            tracing::info!(
                "game clock: each tick is given the recent ticks' mean time, what it owes real time paid back over the next ticks; \
                 the mouse camera turns by the same share (PALMLINE_SMOOTH_CLOCK=1)"
            );
        }
        on
    })
}

/// The steps given to the title's ticks.
#[derive(Debug)]
pub struct Smoother {
    recent: [f64; HISTORY],
    len: usize,
    next: usize,
    /// Real time not yet given (negative: given ahead of real time).
    owed: f64,
    /// Ticks in a row given as they were, being far from the mean.
    hitches: u32,
    /// Real time let go so far rather than paid back.
    #[cfg(test)]
    forgiven: f64,
}

impl Default for Smoother {
    fn default() -> Self {
        Self::new()
    }
}

impl Smoother {
    const fn new() -> Self {
        Self {
            recent: [0.0; HISTORY],
            len: 0,
            next: 0,
            owed: 0.0,
            hitches: 0,
            #[cfg(test)]
            forgiven: 0.0,
        }
    }

    /// The recent ticks forgotten: the mean starts again.
    fn restart(&mut self) {
        (self.recent, self.len, self.next, self.hitches) = ([0.0; HISTORY], 0, 0, 0);
    }

    /// The mean of the recent ticks, without the longest and the shortest
    /// once there are five; `None` before [`LEAST_HISTORY`].
    fn mean(&self) -> Option<f64> {
        if self.len < LEAST_HISTORY {
            return None;
        }
        let mut times = self.recent;
        let times = &mut times[..self.len];
        times.sort_by(f64::total_cmp);
        let kept = if times.len() >= 5 { &times[1..times.len() - 1] } else { &times[..] };
        Some(kept.iter().sum::<f64>() / kept.len() as f64)
    }

    fn push(&mut self, real: f64) {
        self.recent[self.next] = real;
        self.next = (self.next + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
    }

    /// The step to give a tick whose real time since the one before is
    /// `real` seconds.
    pub fn step(&mut self, real: f64) -> f64 {
        if !(real.is_finite() && real > 0.0) {
            self.restart();
            self.forgive(self.owed);
            self.owed = 0.0;
            return real;
        }
        let Some(mean) = self.mean() else {
            self.push(real);
            self.forgive(self.owed);
            self.owed = 0.0;
            return real;
        };
        let far = (real > mean * HITCH_SHARE && real - mean > HITCH_LEAST)
            || (real * HITCH_SHARE < mean && mean - real > HITCH_LEAST);
        if far {
            self.hitches += 1;
            if self.hitches >= 2 {
                // A new pace: the mean starts again from it.
                self.restart();
                self.push(real);
            }
            self.forgive(self.owed);
            self.owed = 0.0;
            return real;
        }
        self.hitches = 0;
        self.push(real);
        let owed = self.owed + real;
        let step = (mean + (owed - mean) / REPAY).max(LEAST_STEP);
        // What is owed past two means is let go rather than paid by steps
        // far from the mean.
        let most = mean * MOST_OWED;
        let left = owed - step;
        self.owed = left.clamp(-most, most);
        self.forgive(left - self.owed);
        step
    }

    #[cfg(test)]
    fn forgive(&mut self, secs: f64) {
        self.forgiven += secs;
    }

    #[cfg(not(test))]
    fn forgive(&mut self, _: f64) {}

    /// Real time not yet given, in seconds.
    #[cfg(test)]
    fn owed(&self) -> f64 {
        self.owed
    }
}

/// The mouse camera's counts, handed out by the share of its tick's real
/// time that the tick was given.
#[derive(Debug, Default)]
pub struct MouseShare {
    held: [f64; 2],
}

impl MouseShare {
    /// What to give of `counts` (new since the last hand-out) at `share`
    /// (the step given over the tick's real time), counts held before
    /// included.
    pub fn take(&mut self, counts: [i32; 2], share: f64) -> [i32; 2] {
        let share = if share.is_finite() && share > 0.0 { share } else { 1.0 };
        let mut out = [0; 2];
        for axis in 0..2 {
            let new = f64::from(counts[axis]);
            let pending = self.held[axis] + new;
            let give = if counts[axis] == 0 {
                pending
            } else {
                // In the direction of what is pending, never past it; at most
                // one tick's counts stay held.
                let (low, high) = if pending < 0.0 { (pending, 0.0) } else { (0.0, pending) };
                let give = (new * share).clamp(low, high);
                let room = new.abs();
                if (pending - give).abs() > room { pending - room.copysign(pending) } else { give }
            };
            let given = give.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX));
            out[axis] = given as i32;
            self.held[axis] = pending - given;
        }
        out
    }

    /// Lets go of what is held (the mouse went to a stick or a menu).
    pub fn clear(&mut self) {
        self.held = [0.0; 2];
    }
}

static SMOOTHER: Mutex<Smoother> = Mutex::new(Smoother::new());
static MOUSE: Mutex<MouseShare> = Mutex::new(MouseShare { held: [0.0; 2] });
/// The last tick's step over its real time, as `f64` bits (1.0 before any).
static SHARE: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000);

/// The most ticks kept for the meter's line between two lines.
const MOST_KEPT: usize = 4096;

/// The steps given and the ticks' real times since the meter last took
/// them, in microseconds.
static STEPS: Mutex<(Vec<u32>, Vec<u32>)> = Mutex::new((Vec::new(), Vec::new()));

fn micros(secs: f64) -> u32 {
    (secs * 1e6).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// The title's game tick reads its clock: `real` seconds since the tick
/// before. Gives the step the tick takes (`real` itself unless
/// `PALMLINE_SMOOTH_CLOCK` is on) and counts both.
pub fn step(real: f64) -> f64 {
    let given = if wanted() { SMOOTHER.lock().unwrap_or_else(PoisonError::into_inner).step(real) } else { real };
    let share = if real > 0.0 && given.is_finite() { given / real } else { 1.0 };
    SHARE.store(share.to_bits(), Relaxed);
    let (given_us, real_us) = (micros(given), micros(real));
    {
        let mut steps = STEPS.lock().unwrap_or_else(PoisonError::into_inner);
        if steps.0.len() < MOST_KEPT {
            steps.0.push(given_us);
            steps.1.push(real_us);
        }
    }
    crate::reflex::tick_step(given_us, real_us);
    given
}

/// The mouse camera's new `counts`, as the last tick's share gives them
/// (all of them unless `PALMLINE_SMOOTH_CLOCK` is on).
pub fn mouse_counts(counts: [i32; 2]) -> [i32; 2] {
    if !wanted() {
        return counts;
    }
    let share = f64::from_bits(SHARE.load(Relaxed));
    MOUSE.lock().unwrap_or_else(PoisonError::into_inner).take(counts, share)
}

/// The mouse camera's held counts let go.
pub fn mouse_clear() {
    MOUSE.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// The steps given and the ticks' real times since the last call, in
/// microseconds, in the ticks' order.
fn take() -> (Vec<u32>, Vec<u32>) {
    std::mem::take(&mut *STEPS.lock().unwrap_or_else(PoisonError::into_inner))
}

/// A run of times' median and 95th percentile, and those of the change from
/// one to the next with the largest change, in microseconds.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Spread {
    pub(crate) median: u32,
    pub(crate) p95: u32,
    pub(crate) change_median: u32,
    pub(crate) change_p95: u32,
    pub(crate) change_largest: u32,
}

/// The `share` percentile of `sorted` (not empty).
fn at(sorted: &[u32], share: f64) -> u32 {
    sorted[((sorted.len() - 1) as f64 * share).round() as usize]
}

impl Spread {
    /// Of `times` in their order; `None` for fewer than two.
    pub(crate) fn of(times: &[u32]) -> Option<Spread> {
        if times.len() < 2 {
            return None;
        }
        let mut changes: Vec<u32> = times.windows(2).map(|w| w[0].abs_diff(w[1])).collect();
        let mut sorted = times.to_vec();
        sorted.sort_unstable();
        changes.sort_unstable();
        Some(Spread {
            median: at(&sorted, 0.5),
            p95: at(&sorted, 0.95),
            change_median: at(&changes, 0.5),
            change_p95: at(&changes, 0.95),
            change_largest: *changes.last()?,
        })
    }

    /// The figures, in ms.
    fn text(&self) -> String {
        let ms = |us: u32| f64::from(us) / 1e3;
        format!(
            "median {:.1} ms, 95th percentile {:.1}; change from one to the next: median {:.1} ms, 95th percentile {:.1}, largest {:.1}",
            ms(self.median),
            ms(self.p95),
            ms(self.change_median),
            ms(self.change_p95),
            ms(self.change_largest)
        )
    }
}

/// Fewest pairs of a tick and a present [`off_shown`] reads anything from.
const LEAST_PAIRS: usize = 20;

/// The `share` percentile of `off` (sorted here; not empty), in ms.
fn off_at(off: &mut [u32], share: f64) -> f64 {
    off.sort_unstable();
    f64::from(at(off, share)) / 1e3
}

/// How far each tick's time is from the time between the presents of its
/// frame and the frame before, without the frames' numbers: the last of the
/// line's ticks and its presents are set side by side, the presents behind
/// the ticks by 0 to 3 frames (the frames on their way to the screen), and
/// the lag at which the ticks' `real` times come nearest (by the median) is
/// taken for the steps `given` too. `(lag, given median, given 95th, real
/// median, real 95th)` in ms; `None` with fewer than [`LEAST_PAIRS`].
fn off_shown(given: &[u32], real: &[u32], shown: &[u32]) -> Option<(usize, f64, f64, f64, f64)> {
    let pairs = |times: &[u32], lag: usize| -> Vec<u32> {
        let n = times.len().saturating_sub(lag);
        times[..n].iter().rev().zip(shown.iter().rev()).map(|(&t, &s)| t.abs_diff(s)).collect()
    };
    let lag = (0..=3)
        .filter(|&lag| real.len().saturating_sub(lag).min(shown.len()) >= LEAST_PAIRS)
        .min_by_key(|&lag| at(&{ let mut v = pairs(real, lag); v.sort_unstable(); v }, 0.5))?;
    let (mut g, mut r) = (pairs(given, lag), pairs(real, lag));
    Some((lag, off_at(&mut g, 0.5), off_at(&mut g, 0.95), off_at(&mut r, 0.5), off_at(&mut r, 0.95)))
}

/// The text of the meter's game clock line for `given` steps and the
/// ticks' `real` times, with the times between presents `shown` over the
/// same seconds; `None` for fewer than two ticks.
fn line_text(given: &[u32], real: &[u32], shown: &[u32], smoothing: bool) -> Option<String> {
    let (steps, ticks) = (Spread::of(given)?, Spread::of(real)?);
    let mut text = if smoothing {
        format!(
            "game clock: steps given over {} ticks: {}; the ticks' own times: {} (PALMLINE_SMOOTH_CLOCK=1)",
            given.len(),
            steps.text(),
            ticks.text()
        )
    } else {
        format!(
            "game clock: steps over {} ticks, each tick's own time: {} (PALMLINE_SMOOTH_CLOCK=1 smooths them)",
            given.len(),
            steps.text()
        )
    };
    if let Some((lag, given_median, given_p95, real_median, real_p95)) = off_shown(given, real, shown) {
        text += &format!(
            "; off the times between presents ({lag} frames behind): the steps given median {given_median:.1} ms, 95th \
             percentile {given_p95:.1}, the ticks' own times median {real_median:.1} ms, 95th percentile {real_p95:.1}"
        );
    }
    Some(text)
}

/// The meter's line of the game clock's steps since its last line, beside
/// its times between presents `shown` (in microseconds): how even the world
/// moves from frame to frame, and how far that is from the frames' own
/// times. Nothing without two ticks (the clock's hook not placed, a load).
pub(crate) fn line(shown: &[u32]) {
    let (given, real) = take();
    if let Some(text) = line_text(&given, &real, shown, wanted()) {
        tracing::info!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: f64 = 0.001;

    fn run(smoother: &mut Smoother, reals: impl IntoIterator<Item = f64>) -> Vec<f64> {
        reals.into_iter().map(|real| smoother.step(real)).collect()
    }

    #[test]
    fn an_even_beat_is_given_as_it_is() {
        let mut s = Smoother::new();
        for step in run(&mut s, std::iter::repeat_n(25.0 * MS, 100)) {
            assert!((step - 25.0 * MS).abs() < 1e-12, "{step}");
        }
        assert!(s.owed().abs() < 1e-12);
    }

    /// Ticks 13 and 37 ms apart in turn (the beat of presents above the 30
    /// cap): steps within a millisecond and a half of 25 ms once eight
    /// have been seen, where the ticks change by 24 ms.
    #[test]
    fn ticks_short_and_long_in_turn_are_given_nearly_even_steps() {
        let mut s = Smoother::new();
        let reals: Vec<f64> = (0..200).map(|i| if i % 2 == 0 { 13.0 * MS } else { 37.0 * MS }).collect();
        let steps = run(&mut s, reals.iter().copied());
        for (i, step) in steps.iter().enumerate().skip(16) {
            assert!((step - 25.0 * MS).abs() < 1.5 * MS, "tick {i}: {step}");
        }
        let changes: Vec<f64> = steps[16..].windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        assert!(changes.iter().all(|&c| c < 2.0 * MS), "{changes:?}");
    }

    /// The game's time keeps to real time: what is owed stays within two
    /// means at every tick, over a long run of uneven ticks, and nothing is
    /// let go while no tick is far from the mean.
    #[test]
    fn game_time_keeps_to_real_time() {
        let mut s = Smoother::new();
        // A fixed pseudo-random beat between 15 and 35 ms.
        let mut x: u32 = 12345;
        let (mut real_sum, mut given_sum) = (0.0, 0.0);
        for _ in 0..20_000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let real = (15.0 + f64::from((x >> 16) % 2000) / 100.0) * MS;
            real_sum += real;
            given_sum += s.step(real);
            assert!((real_sum - given_sum - s.forgiven).abs() <= 2.0 * 35.0 * MS + 1e-9, "{real_sum} {given_sum}");
            assert!((real_sum - given_sum - s.owed() - s.forgiven).abs() < 1e-6);
        }
        // Nothing let go: the game's time is real time.
        assert!(s.forgiven.abs() < 1e-6 * real_sum, "{} of {real_sum}", s.forgiven);
    }

    #[test]
    fn a_hitch_is_given_as_it_is_and_nothing_is_owed_after_it() {
        let mut s = Smoother::new();
        run(&mut s, std::iter::repeat_n(25.0 * MS, 20));
        assert_eq!(s.step(200.0 * MS), 200.0 * MS);
        assert_eq!(s.owed(), 0.0);
        let after = run(&mut s, std::iter::repeat_n(25.0 * MS, 5));
        assert!(after.iter().all(|step| (step - 25.0 * MS).abs() < 1e-12), "{after:?}");
    }

    /// A new pace (a menu at 100 ms a frame after play at 25): two long ticks
    /// in a row start the mean again, and the steps follow within a few
    /// ticks; nothing owed grows past two means of the new pace.
    #[test]
    fn a_new_pace_is_taken_up() {
        let mut s = Smoother::new();
        run(&mut s, std::iter::repeat_n(25.0 * MS, 20));
        let steps = run(&mut s, std::iter::repeat_n(100.0 * MS, 20));
        assert_eq!(steps[0], 100.0 * MS);
        assert_eq!(steps[1], 100.0 * MS);
        assert!(steps[5..].iter().all(|step| (step - 100.0 * MS).abs() < 1e-9), "{steps:?}");
        // Back to 25: two ticks far under the mean are a new pace too, and
        // no step goes far from the ticks on the way.
        let back = run(&mut s, std::iter::repeat_n(25.0 * MS, 40));
        assert!(back[5..].iter().all(|step| (step - 25.0 * MS).abs() < 1e-9), "{back:?}");
        assert!(back.iter().all(|step| (step - 25.0 * MS).abs() < 1e-9), "{back:?}");
    }

    #[test]
    fn nothing_is_smoothed_before_three_ticks_or_for_a_time_that_is_none() {
        let mut s = Smoother::new();
        assert_eq!(run(&mut s, [10.0 * MS, 40.0 * MS, 25.0 * MS]), [10.0 * MS, 40.0 * MS, 25.0 * MS]);
        assert!(s.step(f64::NAN).is_nan());
        assert_eq!(s.step(0.0), 0.0);
        assert_eq!(s.step(30.0 * MS), 30.0 * MS);
    }

    /// The mouse's counts by the share: steady motion over ticks 13 and 37
    /// ms apart, given about 25 ms each, comes out at about the same counts
    /// a tick, and every count is given in the end.
    #[test]
    fn the_mouse_turns_by_the_share_of_its_tick() {
        let mut s = Smoother::new();
        let mut m = MouseShare::default();
        let (mut sent, mut given) = (0i64, 0i64);
        let mut out = Vec::new();
        for i in 0..100 {
            let real = if i % 2 == 0 { 13.0 * MS } else { 37.0 * MS };
            let step = s.step(real);
            // Two counts a millisecond.
            let counts = (real / MS * 2.0).round() as i32;
            let [x, y] = m.take([counts, -counts], step / real);
            assert_eq!(x, -y);
            sent += i64::from(counts);
            given += i64::from(x);
            out.push(x);
        }
        assert!(out[20..].iter().all(|&x| (44..=56).contains(&x)), "{out:?}");
        // The rest comes out when the mouse stops.
        given += i64::from(m.take([0, 0], 1.0)[0]);
        assert_eq!(sent, given);
    }

    #[test]
    fn the_line_says_the_steps_and_the_ticks_own_times() {
        assert_eq!(line_text(&[25_000], &[25_000], &[], true), None);
        let spread = Spread::of(&[13_000, 37_000, 13_000, 37_000]).expect("four times");
        assert_eq!(
            spread,
            Spread { median: 37_000, p95: 37_000, change_median: 24_000, change_p95: 24_000, change_largest: 24_000 }
        );
        let text = line_text(&[24_000, 25_000, 24_000], &[13_000, 37_000, 13_000], &[], true).expect("three ticks");
        assert!(text.starts_with("game clock: steps given over 3 ticks: median 24.0 ms, 95th percentile 25.0; change from one to the next: median 1.0 ms"), "{text}");
        assert!(text.contains("; the ticks' own times: median 13.0 ms, 95th percentile 37.0; change from one to the next: median 24.0 ms"), "{text}");
        let off = line_text(&[13_000, 37_000], &[13_000, 37_000], &[], false).expect("two ticks");
        assert!(off.starts_with("game clock: steps over 2 ticks, each tick's own time: median "), "{off}");
        assert!(!off.contains("off the times between presents"), "{off}");
    }

    /// Presents that follow the ticks two frames behind: the lag found is 2,
    /// the ticks' own times are on time there, and even steps of the mean
    /// are as far off as the ticks change.
    #[test]
    fn the_steps_are_set_against_the_presents_at_the_lag_that_fits() {
        let real: Vec<u32> = (0..40).map(|i| if i % 3 == 0 { 15_000 } else { 30_000 }).collect();
        let given = vec![25_000; 40];
        // The presents of the frames before the last two ticks' frames.
        let shown: Vec<u32> = real[..38].to_vec();
        let (lag, given_median, _, real_median, real_p95) = off_shown(&given, &real, &shown).expect("38 pairs");
        assert_eq!((lag, real_median, real_p95), (2, 0.0, 0.0));
        assert_eq!(given_median, 5.0);
        assert_eq!(off_shown(&given[..10], &real[..10], &shown[..10]), None);
        let text = line_text(&given, &real, &shown, true).expect("ticks");
        assert!(text.ends_with("; off the times between presents (2 frames behind): the steps given median 5.0 ms, 95th percentile 10.0, the ticks' own times median 0.0 ms, 95th percentile 0.0"), "{text}");
    }

    #[test]
    fn the_mouse_share_never_gives_counts_not_sent_nor_holds_more_than_a_tick() {
        let mut m = MouseShare::default();
        // More than all: only what there is.
        assert_eq!(m.take([10, -10], 3.0), [10, -10]);
        // Less: the rest held, then all of it given with no new counts.
        assert_eq!(m.take([10, 0], 0.5), [5, 0]);
        assert_eq!(m.take([0, 0], 0.5), [5, 0]);
        assert_eq!(m.take([0, 0], 0.5), [0, 0]);
        // A turn back: nothing past what is pending, in its direction.
        assert_eq!(m.take([20, 0], 0.5), [10, 0]);
        assert_eq!(m.take([-4, 0], 1.0), [2, 0]);
        assert_eq!(m.take([0, 0], 1.0), [4, 0]);
        // At most one tick's counts stay held.
        let mut m = MouseShare::default();
        assert_eq!(m.take([10, 0], 0.01), [0, 0]);
        assert_eq!(m.take([10, 0], 0.01), [10, 0]);
        m.clear();
        assert_eq!(m.take([0, 0], 1.0), [0, 0]);
        // No share known: all of it.
        assert_eq!(m.take([7, 3], f64::NAN), [7, 3]);
    }
}
