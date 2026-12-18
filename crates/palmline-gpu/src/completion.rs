//! What a host fence's completed value says. After the D3D12 device is
//! removed, `ID3D12Fence::GetCompletedValue` reads `u64::MAX` on every
//! fence: the device is lost, the card did not run anything more. A test
//! of the form `completed >= target` counts that as done, and what it
//! guards (landing a flight's results, reusing a list or a buffer, leaving
//! out a queue wait) would go ahead on a dead device. The layer's fences
//! count up from 0 one signal at a time and never reach `u64::MAX`, so the
//! value is told apart here: [`reached`] is never true for it, and
//! [`progress`] reads it as nothing completed. The place that waits for the
//! card then sees the removal and ends the run with its report
//! (`host::failure::fail`).

use windows::Win32::Graphics::Direct3D12::ID3D12Fence;

/// The completed value of every fence of a removed device.
pub(crate) const LOST: u64 = u64::MAX;

/// Whether a fence whose completed value is `completed` has passed
/// `target`: never for [`LOST`].
pub(crate) fn reached(completed: u64, target: u64) -> bool {
    completed != LOST && completed >= target
}

/// `completed` as progress: [`LOST`] is no progress (0).
pub(crate) fn progress(completed: u64) -> u64 {
    if completed == LOST { 0 } else { completed }
}

/// The fence's completed value as D3D12 reads it ([`LOST`] included).
pub(crate) fn read(fence: &ID3D12Fence) -> u64 {
    // SAFETY: a plain query of a live fence.
    unsafe { fence.GetCompletedValue() }
}

/// How a bounded wait for a fence to reach a value ended. Only
/// [`Drained::Reached`] lets what the work behind the fence names go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum Drained {
    Reached,
    TimedOut,
    /// The fence reads [`LOST`]: the device was removed, and nothing says
    /// the work finished.
    DeviceRemoved,
    /// The wait could not be set up or failed.
    Failed,
}

/// [`reached`] for `fence` now.
pub(crate) fn fence_reached(fence: &ID3D12Fence, target: u64) -> bool {
    reached(read(fence), target)
}

/// [`progress`] for `fence` now.
pub(crate) fn fence_progress(fence: &ID3D12Fence) -> u64 {
    progress(read(fence))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_removal_value_is_never_reached() {
        assert!(!reached(LOST, 0));
        assert!(!reached(LOST, 1));
        assert!(!reached(LOST, LOST - 1));
        assert!(reached(5, 5));
        assert!(reached(6, 5));
        assert!(!reached(4, 5));
        assert!(reached(0, 0));
    }

    #[test]
    fn the_removal_value_is_no_progress() {
        assert_eq!(progress(LOST), 0);
        assert_eq!(progress(0), 0);
        assert_eq!(progress(41), 41);
        assert_eq!(progress(LOST - 1), LOST - 1);
    }
}
