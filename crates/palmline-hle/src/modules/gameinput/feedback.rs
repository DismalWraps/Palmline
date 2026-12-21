//! In-game "Vibration & Haptics Strength" gate.
//!
//! The title scales its own rumble, adaptive trigger, and `PadHaptics` levels
//! for positions 1..=10, but at 0 it can still submit nonzero GameInput rumble,
//! trigger effects, and `PadHaptics` audio. Mute all three at 0 on the PlayStation pads and discard any
//! queued audio/trigger/motor requests without applying a second gain curve at
//! positions 1..=10.
use std::sync::atomic::{AtomicU32, Ordering};

use super::{haptics, playstation};

/// Even generations are audible; odd generations are muted. Incrementing on
/// every edge prevents stale queued requests from replaying after a mute/unmute
/// cycle between worker ticks.
static GENERATION: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Feedback(u32);

impl Feedback {
    pub(super) fn current() -> Self {
        Self(GENERATION.load(Ordering::Acquire))
    }

    pub(super) fn enabled(self) -> bool {
        self.0 & 1 == 0
    }

    pub(super) fn allows(self) -> bool {
        self.enabled() && self == Self::current()
    }

    fn with_strength(self, strength: u32) -> Self {
        if strength <= 10 && (strength != 0) != self.enabled() {
            Self(self.0.wrapping_add(1))
        } else {
            self
        }
    }
}

/// Called from `settings::applying` when the title applies its settings block
/// (in-game "Vibration & Haptics Strength" slider, `0..=10` at `block+0x230`).
/// Hardware I/O stays on the output threads even if the title stops issuing
/// new rumble/effect requests.
pub(crate) fn set_feedback_strength(strength: u32) {
    let previous = Feedback::current();
    let next = previous.with_strength(strength);
    if previous != next {
        GENERATION.store(next.0, Ordering::Release);
        if !next.enabled() {
            playstation::clear_triggers();
            haptics::clear_pending();
        }
        tracing::info!(
            strength,
            muted = !next.enabled(),
            "controller feedback: applied in-game Vibration & Haptics Strength"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonzero_strength_keeps_feedback_on_and_invalid_values_do_nothing() {
        let initial = Feedback::default();
        assert!(initial.enabled());
        for strength in 1..=10 {
            assert_eq!(initial.with_strength(strength), initial);
        }
        let muted = initial.with_strength(0);
        assert!(!muted.enabled());
        assert_eq!(muted.with_strength(0), muted);
        assert_eq!(muted.with_strength(11), muted);
        assert_eq!(initial.with_strength(u32::MAX), initial);
    }

    #[test]
    fn a_mute_and_unmute_leaves_earlier_requests_stale() {
        let initial = Feedback::default();
        let muted = initial.with_strength(0);
        let resumed = muted.with_strength(1);
        assert!(resumed.enabled());
        assert_ne!(resumed, initial);
        assert_eq!(resumed.with_strength(10), resumed);
    }
}
