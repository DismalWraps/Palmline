//! The midframe pacer for 2x frame generation on one graphics queue
//! (`PALMLINE_FG_MIDFRAME=1`, off by default): the title's own picture is
//! shown when the next frame's graphics lists cross a point of its card
//! work, not at a CPU timer step, and that point is moved until the
//! generated and the title's pictures are made at even steps.
//!
//! On a driver with a single graphics queue the title's lists and our
//! presents run in one line: a present at a timer step waits behind
//! whatever lists were sent before it, so the generated and the title's
//! pictures come out in pairs. Here the title's picture is sent between
//! the next frame's lists instead ([`graphics_submitted`]), after a share
//! of them ([`Midframe::split`]) that the card's completion times of the
//! two presents correct ([`Midframe::record`]).

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::ID3D12Fence;

use crate::host::Host;

use super::asking::{generated_each, held};
use super::presenting::{PRESENTING, WAITING};

/// Graphics lists sent since the last generated picture was shown.
pub(super) static LISTS: AtomicUsize = AtomicUsize::new(0);
/// The count of [`LISTS`] at which the title's picture is shown; 0 when
/// not armed.
pub(super) static TARGET: AtomicUsize = AtomicUsize::new(0);

/// `PALMLINE_FG_MIDFRAME=1` (off by default).
pub(super) fn midframe_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::on("PALMLINE_FG_MIDFRAME");
        if on {
            tracing::info!("frame generation (PALMLINE_FG_MIDFRAME): the title's picture is shown halfway through the next frame's card work at 2x");
        }
        on
    })
}

/// Disarms the midframe point (the title's picture shown otherwise, or
/// nothing to show).
pub(super) fn disarm() {
    TARGET.store(0, Release);
}

/// A present the card has not completed in this long is no sample (a
/// stalled queue, a fence that will not get there): [`Midframe::drain_at`]
/// lets it go, and the pacer stops looking every 500 us for it.
const OBSERVE_STALE: Duration = Duration::from_secs(1);

/// The midframe pacer's state, under the presenting lock.
pub(super) struct Midframe {
    /// The smoothed count of graphics lists a frame.
    lists: f64,
    /// The share of a frame's lists after which the title's picture is shown.
    split: f64,
    /// The card made the last generated picture in under half a step: a
    /// short queue (a frame cap, bound by the CPU, a menu). The next present
    /// does not arm the point ([`Midframe::target_for_present`]), so that a
    /// batch of lists cannot take the title's picture ahead of the pacer.
    shallow: bool,
    /// Presents whose card completion is still to be seen: our fence's
    /// value, when it went onto the queue, whether generated, whether shown
    /// at the midframe point.
    pub(super) observe: VecDeque<(u64, Instant, bool, bool)>,
    last_generated: Option<Instant>,
    last_kept: Option<Instant>,
    /// Milliseconds from a generated picture to the title's, and whether
    /// the title's was shown at the midframe point.
    generated_to_kept: Option<(f64, bool)>,
}

impl Midframe {
    pub(super) fn new() -> Self {
        Self {
            lists: 0.0,
            split: 0.50,
            shallow: false,
            observe: VecDeque::new(),
            last_generated: None,
            last_kept: None,
            generated_to_kept: None,
        }
    }

    /// Takes the last frame's count of graphics lists `last` into the
    /// smoothed count and gives the next frame's point (0: not armed; only
    /// at 2x, `each` of 1, with 4 lists a frame or more).
    pub(super) fn arm(&mut self, last: usize, each: u32) -> usize {
        if last > 0 {
            self.lists = if self.lists == 0.0 { last as f64 } else { self.lists * 0.85 + last as f64 * 0.15 };
        }
        if each == 1 && self.lists >= 4.0 {
            (self.lists * self.split).round().clamp(1.0, self.lists) as usize
        } else {
            0
        }
    }

    /// The point the present arms: `target`, or 0 while the queue is short.
    pub(super) fn target_for_present(&self, target: usize) -> usize {
        if self.shallow { 0 } else { target }
    }

    /// The card made a generated picture `took` after it went onto the
    /// queue, at steps of `step`: under half a step is a short queue.
    pub(super) fn note_queue_depth(&mut self, took: Duration, step: Duration) {
        self.shallow = took < step / 2;
    }

    /// A present whose card completion is to be seen (the last 12), sent to
    /// the queue at `sent`.
    pub(super) fn watch(&mut self, value: u64, sent: Instant, generated: bool, midframe: bool) {
        if self.observe.len() >= 12 {
            self.observe.pop_front();
        }
        self.observe.push_back((value, sent, generated, midframe));
    }

    /// What the presents watched so far say goes with a change of the count
    /// or of the generator: the samples, the queue's depth, the times.
    pub(super) fn forget(&mut self) {
        self.observe.clear();
        self.shallow = false;
        self.last_generated = None;
        self.last_kept = None;
        self.generated_to_kept = None;
    }

    /// A present the card completed at `now`: when the title's picture was
    /// shown at the midframe point, the share moves by a tenth of how far
    /// generated-to-title is from half the time between generated ones.
    fn record(&mut self, now: Instant, generated: bool, midframe: bool) {
        if generated {
            if let Some(kept) = self.last_kept {
                let second = now.saturating_duration_since(kept).as_secs_f64() * 1e3;
                if (0.1..=150.0).contains(&second)
                    && let Some((first, at_midframe)) = self.generated_to_kept.take()
                    && at_midframe
                {
                    let total = first + second;
                    if (4.0..=150.0).contains(&total) {
                        let off = (first / total - 0.50).clamp(-0.20, 0.20);
                        self.split = (self.split - 0.10 * off).clamp(0.10, 0.90);
                    }
                }
            }
            self.last_generated = Some(now);
        } else {
            if let Some(generated) = self.last_generated {
                let first = now.saturating_duration_since(generated).as_secs_f64() * 1e3;
                if (0.1..=150.0).contains(&first) {
                    self.generated_to_kept = Some((first, midframe));
                }
            }
            self.last_kept = Some(now);
        }
    }

    /// Records the presents `fence` has passed, at steps of `step`.
    pub(super) fn drain(&mut self, fence: &ID3D12Fence, step: Duration) {
        // (A removed device's fence records nothing.)
        let done = crate::completion::fence_progress(fence);
        self.drain_at(done, Instant::now(), step);
    }

    /// [`Midframe::drain`] with the fence at `done` at `now`.
    fn drain_at(&mut self, done: u64, now: Instant, step: Duration) {
        while let Some(&(value, sent, generated, midframe)) = self.observe.front() {
            if done < value {
                // Not completed. One that waited [`OBSERVE_STALE`] is let go
                // unrecorded and the next looked at; a later completion does
                // not pair with it (`record` takes no gap over 150 ms).
                if now.saturating_duration_since(sent) >= OBSERVE_STALE {
                    self.observe.pop_front();
                    continue;
                }
                break;
            }
            self.observe.pop_front();
            if generated {
                self.note_queue_depth(now.saturating_duration_since(sent), step);
            }
            self.record(now, generated, midframe);
        }
    }
}

/// What the batch that crosses the midframe point does with the title's
/// picture that waits ([`crossing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Crossing {
    /// A deep queue: the picture goes onto the queue now.
    Show,
    /// A short queue: disarmed, the pacer's timer shows the picture.
    Short,
    /// Too early to tell: armed still, for the next batch or the pacer.
    Wait,
}

/// The pacer judges a frame's queue by how long the card took to make the
/// generated picture (under half a step: short, the card is idle, and a
/// picture put on the queue now lands at once, right behind the generated
/// one). A batch can cross the point before the pacer has looked: `judged`
/// is then `Some((made, since the picture went onto the queue))`, and the
/// same rule is applied here, so the order of the two threads does not
/// change what is shown. `None`: the pacer has looked and left the point
/// armed, or no wait was started (`PALMLINE_FG_PACE_MADE=0`).
fn crossing(judged: Option<(bool, Duration)>, step: Duration) -> Crossing {
    match judged {
        None => Crossing::Show,
        // Half a step gone with the picture not made, or only just: deep.
        Some((_, took)) if took >= step / 2 => Crossing::Show,
        Some((true, _)) => Crossing::Short,
        Some((false, _)) => Crossing::Wait,
    }
}

/// After `lists` graphics lists of the title's were sent (no host lock
/// held): when the midframe point is armed and crossed, the title's
/// picture that waits is shown now, on the graphics queue behind them.
pub(crate) fn graphics_submitted(host: &Host, lists: usize) {
    if !midframe_on() || lists == 0 {
        return;
    }
    let total = LISTS.fetch_add(lists, Relaxed) + lists;
    let target = TARGET.load(Acquire);
    if target == 0 || total < target {
        return;
    }
    let mut presenting = held(&PRESENTING);
    let Some(p) = presenting.as_mut() else {
        disarm();
        return;
    };
    let target = TARGET.load(Acquire);
    if target == 0 || total < target {
        return;
    }
    // The pacer may not have judged this frame's queue yet (the anchor is
    // still there): the batch does not take the title's picture ahead of
    // that judgement.
    let judged = p.anchor.map(|anchor| {
        let made = crate::completion::reached(crate::completion::read(&p.fence), anchor.value);
        (made, anchor.sent.elapsed())
    });
    let each = (p.waiting.len() as u32).max(generated_each()).max(1);
    let step = p.interval / (each + 1);
    match crossing(judged, step) {
        Crossing::Show => {}
        Crossing::Short => {
            // The pacer times it from the processor's clock, as unarmed.
            disarm();
            if let Some((_, took)) = judged {
                p.mid.note_queue_depth(took, step);
            }
            drop(presenting);
            WAITING.notify_one();
            return;
        }
        // Armed still: the next batch looks again, and the pacer's own
        // judgement or its safety time shows the picture if none comes.
        Crossing::Wait => return,
    }
    disarm();
    if let Some((_, shown)) = p.waiting.pop_front() {
        p.let_go_of_anchor();
        let before = p.sent;
        p.show(host, shown);
        if p.sent > before {
            p.mid.watch(p.sent, Instant::now(), false, true);
        }
        drop(presenting);
        WAITING.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Crossing, Midframe, OBSERVE_STALE, crossing};

    #[test]
    fn the_split_moves_earlier_when_the_title_picture_lands_late_and_later_when_early() {
        let mut mid = Midframe::new();
        let mut t = Instant::now();
        mid.record(t, true, false);
        // The title's picture 20 ms after the generated one, 5 ms before the next.
        for _ in 0..10 {
            t += Duration::from_millis(20);
            mid.record(t, false, true);
            t += Duration::from_millis(5);
            mid.record(t, true, false);
        }
        assert!(mid.split < 0.35, "{}", mid.split);
        assert!(mid.split >= 0.10);
        // 4 ms after, 21 ms before.
        let before = mid.split;
        for _ in 0..40 {
            t += Duration::from_millis(4);
            mid.record(t, false, true);
            t += Duration::from_millis(21);
            mid.record(t, true, false);
        }
        assert!(mid.split > before + 0.30, "{}", mid.split);
        assert!(mid.split <= 0.90);
    }

    #[test]
    fn pictures_shown_at_timer_steps_leave_the_split() {
        let mut mid = Midframe::new();
        let mut t = Instant::now();
        mid.record(t, true, false);
        for _ in 0..10 {
            t += Duration::from_millis(22);
            mid.record(t, false, false);
            t += Duration::from_millis(3);
            mid.record(t, true, false);
        }
        assert_eq!(mid.split, 0.50);
    }

    #[test]
    fn it_arms_only_at_2x_with_enough_lists() {
        let mut mid = Midframe::new();
        assert_eq!(mid.arm(2, 1), 0);
        assert_eq!(mid.arm(200, 2), 0);
        let target = mid.arm(200, 1);
        assert!(target > 0 && target <= 200, "{target}");
    }

    #[test]
    fn only_the_last_twelve_presents_are_watched() {
        let mut mid = Midframe::new();
        let t = Instant::now();
        for value in 0..20 {
            mid.watch(value, t, value % 2 == 0, false);
        }
        assert_eq!(mid.observe.len(), 12);
        assert_eq!(mid.observe.front().map(|o| o.0), Some(8));
    }

    /// A 32 ms title frame at 2x (16 ms steps): the card made the generated
    /// picture 1 ms after it was sent, and the batch that crosses the point
    /// comes at 2 ms, before the pacer has looked. The title's picture does
    /// not follow the generated one by 2 ms.
    #[test]
    fn a_crossing_before_the_pacer_looks_leaves_a_short_queue_alone() {
        let ms = Duration::from_millis;
        let step = ms(16);
        assert_eq!(crossing(Some((true, ms(2))), step), Crossing::Short);
        // Not made yet, 2 ms in: a short queue's picture may be made the
        // next moment, a deep one's not for half a step. Nothing is shown.
        assert_eq!(crossing(Some((false, ms(2))), step), Crossing::Wait);
        // Half a step gone: deep, as the pacer has it.
        assert_eq!(crossing(Some((false, ms(8))), step), Crossing::Show);
        assert_eq!(crossing(Some((true, ms(9))), step), Crossing::Show);
        // The pacer looked first and left the point armed: deep.
        assert_eq!(crossing(None, step), Crossing::Show);
    }

    /// What the card has not completed in a second is let go unrecorded, so
    /// the pacer does not look for it every 500 us, and a completion behind
    /// it is still taken.
    #[test]
    fn a_present_the_card_never_completes_is_let_go() {
        let ms = Duration::from_millis;
        let step = ms(16);
        let t0 = Instant::now();
        let mut mid = Midframe::new();
        mid.watch(10, t0, true, false);
        mid.watch(11, t0 + ms(8), false, true);
        // Not completed and young: both stay.
        mid.drain_at(9, t0 + OBSERVE_STALE - ms(1), step);
        assert_eq!(mid.observe.len(), 2);
        // The first is a second old: let go. The second is 8 ms younger.
        mid.drain_at(9, t0 + OBSERVE_STALE, step);
        assert_eq!(mid.observe.len(), 1);
        assert!(mid.last_generated.is_none(), "not recorded as a completion");
        assert!(!mid.shallow, "and no judgement of the queue from it");
        mid.drain_at(9, t0 + OBSERVE_STALE + ms(8), step);
        assert!(mid.observe.is_empty());
        assert!(mid.last_kept.is_none());
        // A stale one in front of a completed one: the completed is recorded.
        mid.watch(12, t0, true, false);
        mid.watch(13, t0 + OBSERVE_STALE, false, false);
        let now = t0 + OBSERVE_STALE + ms(5);
        mid.drain_at(11, now, step);
        assert_eq!(mid.observe.len(), 1, "12 let go, 13 not completed yet");
        mid.drain_at(13, now + ms(1), step);
        assert!(mid.observe.is_empty());
        assert_eq!(mid.last_kept, Some(now + ms(1)));
    }

    /// A short queue leaves the next present's point unarmed; a deep one
    /// arms it again, from the pacer's judgement or from a completion
    /// drained; a change of the count forgets the samples and the depth.
    #[test]
    fn a_short_queue_disarms_and_a_deep_one_arms_again() {
        let mut mid = Midframe::new();
        let target = mid.arm(200, 1);
        assert!(target > 0);
        assert_eq!(mid.target_for_present(target), target);
        // A 30 fps cap: the generated picture made in 3.5 ms, under half a
        // step of 16.7 ms.
        let step = Duration::from_micros(16_667);
        mid.note_queue_depth(Duration::from_micros(3_500), step);
        assert_eq!(mid.target_for_present(target), 0);
        // Bound by the card: 12 ms.
        mid.note_queue_depth(Duration::from_millis(12), step);
        assert_eq!(mid.target_for_present(target), target);
        // From the completions drained, with no anchor (`PALMLINE_FG_PACE_MADE=0`).
        let t0 = Instant::now();
        mid.watch(10, t0, true, false);
        mid.drain_at(10, t0 + Duration::from_millis(2), step);
        assert_eq!(mid.target_for_present(target), 0);
        mid.watch(11, t0 + Duration::from_millis(20), true, false);
        mid.drain_at(11, t0 + Duration::from_millis(32), step);
        assert_eq!(mid.target_for_present(target), target);
        mid.watch(12, t0 + Duration::from_millis(40), true, false);
        mid.note_queue_depth(Duration::from_millis(1), step);
        mid.forget();
        assert!(mid.observe.is_empty());
        assert_eq!(mid.target_for_present(target), target);
    }
}
