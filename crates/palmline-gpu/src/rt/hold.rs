//! Holding back the first frames that trace ([`held`]): the dispatches that trace rays are
//! dropped for a number of frames from the first one that traces, and again after a stretch
//! without any (a loading screen).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Frames without a dispatch that traces after which [`held`] holds the next ones back again.
const HOLD_GAP: u64 = 30;

/// Frames held back on an AMD card when `PALMLINE_RT_HOLD_FRAMES` is unset.
const AMD_FRAMES: u64 = 60;

/// `PALMLINE_RT_HOLD_FRAMES`: a number of frames (`0` turns it off); unset or not a number,
/// [`AMD_FRAMES`] on an AMD card and 0 on every other.
fn frames_wanted(set: Option<&str>, amd: bool) -> u64 {
    set.and_then(|v| v.trim().parse().ok()).unwrap_or(if amd { AMD_FRAMES } else { 0 })
}

/// From the frame of the last dispatch that traced (`last`, `None` before the first) and the
/// start of the current hold (`start`), at frame `now`: the start of the hold `now` belongs to
/// (a new one at the first dispatch that traces, or the first after more than [`HOLD_GAP`]
/// frames without), and whether `now` is within `frames` of it.
fn hold_at(last: Option<u64>, start: u64, now: u64, frames: u64) -> (u64, bool) {
    let start = match last {
        Some(last) if now <= last.saturating_add(HOLD_GAP) => start,
        _ => now,
    };
    (start, now < start.saturating_add(frames))
}

/// Whether the dispatches that trace are held back now: dropped, as before the host side is
/// ready, for `PALMLINE_RT_HOLD_FRAMES` frames (60 on an AMD card, else none) from the first
/// frame that traces, and again from the first after [`HOLD_GAP`] frames with none. Asked by
/// a dispatch that traces, with ray tracing on (a host structure or the empty top level
/// bound) and off alike (the empty top level bound to every view).
///
/// On an RX 7600 the device hung (`DXGI_ERROR_DEVICE_HUNG`) at the first frames that traced
/// on entering the world, with built structures and with every program tracing an empty top
/// level alike, so dropping the dispatches over unbuilt structures (`PALMLINE_DROP_UNBUILT_RT`)
/// does not cover it: it is the first tracing frames meeting the world's loading, not what
/// they trace. Held back, 8 boots of 8 kept the device, and the lighting was the same once
/// they ran. A held dispatch leaves its outputs as they were for those frames (old light, as
/// before the host side is ready), no worse.
pub(super) fn held() -> bool {
    static FRAMES: OnceLock<u64> = OnceLock::new();
    let frames = *FRAMES.get_or_init(|| {
        let amd = crate::host::host().is_some_and(|h| h.is_amd());
        let n = frames_wanted(std::env::var("PALMLINE_RT_HOLD_FRAMES").ok().as_deref(), amd);
        if n > 0 {
            tracing::info!(
                frames = n,
                gap = HOLD_GAP,
                "host ray tracing: the first frames that trace, and the first after a stretch without, are held back \
                 (PALMLINE_RT_HOLD_FRAMES; 0 turns it off)"
            );
        }
        n
    });
    if frames == 0 {
        return false;
    }
    static START: AtomicU64 = AtomicU64::new(0);
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    let now = crate::frame::current();
    let last = LAST.swap(now, Ordering::Relaxed);
    let before = START.load(Ordering::Relaxed);
    let (start, held) = hold_at((last != u64::MAX).then_some(last), before, now, frames);
    if start != before || last == u64::MAX {
        START.store(start, Ordering::Relaxed);
        tracing::info!(frame = now, frames, "host ray tracing: the dispatches that trace are held back (PALMLINE_RT_HOLD_FRAMES)");
    }
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hold_switch() {
        assert_eq!(frames_wanted(None, true), 60);
        assert_eq!(frames_wanted(None, false), 0);
        assert_eq!(frames_wanted(Some("0"), true), 0);
        assert_eq!(frames_wanted(Some(" 90 "), false), 90);
        assert_eq!(frames_wanted(Some("x"), true), 60);
    }

    #[test]
    fn held_from_the_first_frame_and_again_after_a_gap() {
        // The first dispatch that traces, at frame 100: held until 160.
        assert_eq!(hold_at(None, 0, 100, 60), (100, true));
        assert_eq!(hold_at(Some(158), 100, 159, 60), (100, true));
        assert_eq!(hold_at(Some(159), 100, 160, 60), (100, false));
        // Within the gap the hold does not start again.
        assert_eq!(hold_at(Some(160), 100, 190, 60), (100, false));
        // After more than 30 frames without: held again from there.
        assert_eq!(hold_at(Some(190), 100, 221, 60), (221, true));
        // Off.
        assert_eq!(hold_at(None, 0, 5, 0), (5, false));
    }
}
