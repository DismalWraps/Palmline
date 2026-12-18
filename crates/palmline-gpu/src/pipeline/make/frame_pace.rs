//! The background's workers stay back while the title's frames are slow.
//!
//! `PALMLINE_PIPELINE_BACKGROUND_MIN_FPS=<fps>` (off unless a number over
//! 0): once a second the host's meter gives the title's frames of the
//! second just counted ([`second`]; frame generation's own frames are not
//! among them). A second under the line makes the background's workers
//! start no new pipeline ([`allows`]); three seconds in a row at or over it
//! let them go on. What a worker is making it finishes, and a draw that
//! needs a pipeline still queued in the background makes it on its own
//! thread as before, so only work made ahead of need waits. With nothing
//! counted (before the first frame, or while no frame comes) the gate keeps
//! what it last decided.
//!
//! Off by default: whether it helps a slow card more than the pipelines it
//! leaves for later cost is not yet measured.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// How long the frames must be at or over the line before the background
/// goes on again.
const RESUME: Duration = Duration::from_secs(3);

/// How long a background worker that stays back for it sleeps before it
/// looks again.
pub(super) const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// `PALMLINE_PIPELINE_BACKGROUND_MIN_FPS`: a finite number over 0, else 0
/// (off).
pub(super) fn parse_min(value: Option<&str>) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0)
}

fn min_fps() -> f64 {
    static MIN: OnceLock<f64> = OnceLock::new();
    *MIN.get_or_init(|| {
        let min = parse_min(std::env::var("PALMLINE_PIPELINE_BACKGROUND_MIN_FPS").ok().as_deref());
        if min > 0.0 {
            tracing::info!(
                min_fps = min,
                resume_s = RESUME.as_secs(),
                "pipelines: the background starts no new pipeline after a second of the title's frames under the line, \
                 until three seconds at or over it (PALMLINE_PIPELINE_BACKGROUND_MIN_FPS)"
            );
        }
        min
    })
}

/// A change of [`Pace::slow`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Change {
    None,
    /// A second came in under the line, at this rate.
    Slowed(f64),
    /// [`RESUME`] at or over it, the last second at this rate.
    Recovered(f64),
}

/// Whether the title counts as slow, from its counted seconds.
#[derive(Debug, Default)]
pub(super) struct Pace {
    pub(super) slow: bool,
    /// Time at or over the line since the frames were last under it.
    fast_for: Duration,
}

impl Pace {
    /// A counted second (`took` long) of `fps` against the line `min`
    /// (0: off, never slow).
    pub(super) fn sample(&mut self, fps: f64, took: Duration, min: f64) -> Change {
        if min <= 0.0 {
            return Change::None;
        }
        if fps < min {
            self.fast_for = Duration::ZERO;
            if !self.slow {
                self.slow = true;
                return Change::Slowed(fps);
            }
        } else if self.slow {
            self.fast_for += took;
            if self.fast_for >= RESUME {
                self.slow = false;
                self.fast_for = Duration::ZERO;
                return Change::Recovered(fps);
            }
        }
        Change::None
    }
}

static PACE: Mutex<Pace> = Mutex::new(Pace { slow: false, fast_for: Duration::ZERO });
static SLOW: AtomicBool = AtomicBool::new(false);

/// The host's meter counted a second (`took` long) of the title's frames at
/// `fps`.
pub(crate) fn second(fps: f64, took: Duration) {
    let min = min_fps();
    if min <= 0.0 {
        return;
    }
    let mut pace = PACE.lock().unwrap_or_else(|e| e.into_inner());
    match pace.sample(fps, took, min) {
        Change::None => {}
        Change::Slowed(fps) => tracing::debug!(fps, min, "pipelines: the title's frames are slow; the background stays back"),
        Change::Recovered(fps) => tracing::debug!(fps, min, "pipelines: the title's frames are fast again; the background goes on"),
    }
    SLOW.store(pace.slow, Ordering::Relaxed);
}

/// Whether a background worker may start a new pipeline as far as the
/// title's frame rate goes: always with the switch off.
pub(super) fn allows() -> bool {
    !SLOW.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn only_a_finite_number_over_zero_switches_it_on() {
        for value in [None, Some(""), Some("NaN"), Some("inf"), Some("-1"), Some("0"), Some("fast")] {
            assert_eq!(parse_min(value), 0.0, "{value:?}");
        }
        assert_eq!(parse_min(Some(" 25 ")), 25.0);
    }

    #[test]
    fn a_slow_second_holds_back_and_three_fast_seconds_let_go() {
        let mut pace = Pace::default();
        assert_eq!(pace.sample(30.0, S, 25.0), Change::None);
        assert_eq!(pace.sample(20.0, S, 25.0), Change::Slowed(20.0));
        assert_eq!(pace.sample(30.0, S, 25.0), Change::None);
        assert_eq!(pace.sample(30.0, S, 25.0), Change::None);
        assert!(pace.slow);
        assert_eq!(pace.sample(30.0, S, 25.0), Change::Recovered(30.0));
        assert!(!pace.slow);
    }

    #[test]
    fn a_slow_second_between_fast_ones_starts_the_three_again() {
        let mut pace = Pace::default();
        pace.sample(10.0, S, 25.0);
        pace.sample(30.0, S, 25.0);
        pace.sample(30.0, S, 25.0);
        assert_eq!(pace.sample(24.0, S, 25.0), Change::None);
        pace.sample(30.0, S, 25.0);
        pace.sample(30.0, S, 25.0);
        assert!(pace.slow);
        assert_eq!(pace.sample(30.0, S, 25.0), Change::Recovered(30.0));
    }

    /// The meter's second after a stall is long and its rate low: it holds
    /// back, and one long fast second counts for its length.
    #[test]
    fn a_long_counted_second_counts_for_its_length() {
        let mut pace = Pace::default();
        assert_eq!(pace.sample(0.5, 4 * S, 25.0), Change::Slowed(0.5));
        assert_eq!(pace.sample(40.0, 3 * S, 25.0), Change::Recovered(40.0));
    }

    #[test]
    fn off_it_never_holds_back() {
        let mut pace = Pace::default();
        for _ in 0..10 {
            assert_eq!(pace.sample(1.0, S, 0.0), Change::None);
        }
        assert!(!pace.slow);
    }
}
