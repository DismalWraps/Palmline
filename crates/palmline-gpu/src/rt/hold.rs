//! Holding back the first frames that trace ([`held`]): the dispatches that trace rays are
//! dropped for a number of frames from the first one that traces, once a run.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Frames held back on an AMD card when `PALMLINE_RT_HOLD_FRAMES` is unset.
const AMD_FRAMES: u64 = 60;

/// `PALMLINE_RT_HOLD_FRAMES`: a number of frames (`0` turns it off); unset or not a number,
/// [`AMD_FRAMES`] on an AMD card and 0 on every other.
fn frames_wanted(set: Option<&str>, amd: bool) -> u64 {
    set.and_then(|v| v.trim().parse().ok()).unwrap_or(if amd { AMD_FRAMES } else { 0 })
}

/// From the frame of the run's first dispatch that traced (`first`, `None` before it), at
/// frame `now`: the frame the hold starts (`now` for the first), and whether `now` is within
/// `frames` of it. Once a run: a stretch without tracing (a pause, the map, a loading screen)
/// starts no new hold.
fn hold_at(first: Option<u64>, now: u64, frames: u64) -> (u64, bool) {
    let start = first.unwrap_or(now);
    (start, now < start.saturating_add(frames))
}

/// Whether the dispatches that trace are held back now: dropped, as before the host side is
/// ready, for `PALMLINE_RT_HOLD_FRAMES` frames (60 on an AMD card, else none) from the first
/// frame that traces, once a run. Asked by a dispatch that traces, with ray tracing on (a host
/// structure or the empty top level bound) and off alike (the empty top level bound to every
/// view).
///
/// On an RX 7600 the device hung (`DXGI_ERROR_DEVICE_HUNG`) at the first frames that traced
/// on entering the world, with built structures and with every program tracing an empty top
/// level alike, so dropping the dispatches over unbuilt structures (`PALMLINE_DROP_UNBUILT_RT`)
/// does not cover it: it is the first tracing frames meeting the world's loading, not what
/// they trace. Held back, 8 boots of 8 kept the device, and the lighting was the same once
/// they ran. A held dispatch leaves its outputs as they were for those frames (old light, as
/// before the host side is ready), no worse there. The hold used to start again after every
/// 30 frames without a trace (a pause, the map, the phone, a loading screen: 8 times in 7
/// minutes of one run); the dropped traces then left the ray-traced light's buffers unwritten
/// mid-game, and the title's temporal accumulation kept them as coloured grain over the whole
/// picture after unpausing (RX 6750 XT). So it holds at the first trace only.
pub(super) fn held() -> bool {
    static FRAMES: OnceLock<u64> = OnceLock::new();
    let frames = *FRAMES.get_or_init(|| {
        let amd = crate::host::host().is_some_and(|h| h.is_amd());
        let n = frames_wanted(std::env::var("PALMLINE_RT_HOLD_FRAMES").ok().as_deref(), amd);
        if n > 0 {
            tracing::info!(
                frames = n,
                "host ray tracing: the first frames that trace are held back, once a run \
                 (PALMLINE_RT_HOLD_FRAMES; 0 turns it off)"
            );
        }
        n
    });
    if frames == 0 {
        return false;
    }
    static FIRST: AtomicU64 = AtomicU64::new(u64::MAX);
    let now = crate::frame::current();
    let first = match FIRST.compare_exchange(u64::MAX, now, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            tracing::info!(frame = now, frames, "host ray tracing: the dispatches that trace are held back (PALMLINE_RT_HOLD_FRAMES)");
            None
        }
        Err(first) => Some(first),
    };
    hold_at(first, now, frames).1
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
    fn held_from_the_first_frame_and_never_again() {
        // The first dispatch that traces, at frame 100: held until 160.
        assert_eq!(hold_at(None, 100, 60), (100, true));
        assert_eq!(hold_at(Some(100), 159, 60), (100, true));
        assert_eq!(hold_at(Some(100), 160, 60), (100, false));
        // A pause, the map or a loading screen (frames without a trace) holds nothing.
        assert_eq!(hold_at(Some(100), 221, 60), (100, false));
        assert_eq!(hold_at(Some(100), 5000, 60), (100, false));
        // Off.
        assert_eq!(hold_at(None, 5, 0), (5, false));
    }
}
