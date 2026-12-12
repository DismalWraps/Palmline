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
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::ID3D12Fence;

use crate::host::Host;

use super::asking::held;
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

/// The midframe pacer's state, under the presenting lock.
pub(super) struct Midframe {
    /// The smoothed count of graphics lists a frame.
    lists: f64,
    /// The share of a frame's lists after which the title's picture is shown.
    split: f64,
    /// Presents whose card completion is still to be seen: our fence's
    /// value, whether generated, whether shown at the midframe point.
    pub(super) observe: VecDeque<(u64, bool, bool)>,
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

    /// A present whose card completion is to be seen (the last 12).
    pub(super) fn watch(&mut self, value: u64, generated: bool, midframe: bool) {
        if self.observe.len() >= 12 {
            self.observe.pop_front();
        }
        self.observe.push_back((value, generated, midframe));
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

    /// Records the presents `fence` has passed.
    pub(super) fn drain(&mut self, fence: &ID3D12Fence) {
        // (A removed device's fence records nothing.)
        let done = crate::completion::fence_progress(fence);
        let now = Instant::now();
        while let Some(&(value, generated, midframe)) = self.observe.front() {
            if done < value {
                break;
            }
            self.observe.pop_front();
            self.record(now, generated, midframe);
        }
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
    disarm();
    if let Some((_, shown)) = p.waiting.pop_front() {
        p.anchor = None;
        let before = p.sent;
        p.show(host, shown);
        if p.sent > before {
            p.mid.watch(p.sent, false, true);
        }
        drop(presenting);
        WAITING.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::Midframe;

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
        for value in 0..20 {
            mid.watch(value, value % 2 == 0, false);
        }
        assert_eq!(mid.observe.len(), 12);
        assert_eq!(mid.observe.front().map(|o| o.0), Some(8));
    }
}
