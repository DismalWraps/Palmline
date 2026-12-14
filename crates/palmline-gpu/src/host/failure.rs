//! Failures of the device: hooks the program sets for reports, and the text of a failure
//! with what DRED and vkd3d found.

use std::sync::{Mutex, OnceLock};

use super::{dred_any, host};
use super::notes::log_removal_context;

/// What the runtime does when the host GPU fails for good: report it like a
/// crash and end the run. The console has no such state, and carrying on
/// draws nothing at seconds per frame.
static ON_FAILURE: OnceLock<fn(&str) -> !> = OnceLock::new();

/// Sets what a host GPU failure does (the runtime's crash report).
pub fn on_failure(report: fn(&str) -> !) {
    let _ = ON_FAILURE.set(report);
}

/// What the runtime prints with the diagnostics report, after the GPU side's
/// lines (`palmline-hle`: the storage module's counts, the settings
/// manager's update), in the order they were added.
pub(super) static ON_REPORT: Mutex<Vec<fn()>> = Mutex::new(Vec::new());

/// Adds to what the runtime prints with each diagnostics report.
pub fn on_report(report: fn()) {
    ON_REPORT.lock().unwrap_or_else(|e| e.into_inner()).push(report);
}

/// What the runtime prints with each report in every build, release too
/// (`palmline-hle` gameinput's line).
pub(super) static ON_EVERY_REPORT: OnceLock<fn()> = OnceLock::new();

/// Sets what the runtime prints with each report, in every build.
pub fn on_every_report(report: fn()) {
    let _ = ON_EVERY_REPORT.set(report);
}

/// What each of the layer's threads that does a frame's work beside the
/// title's threads calls first (`palmline-hle`'s placement: binds it where
/// the title's threads run).
static ON_FRAME_THREAD: OnceLock<fn()> = OnceLock::new();

/// Sets what each of the layer's frame threads calls first.
pub fn on_frame_thread(start: fn()) {
    let _ = ON_FRAME_THREAD.set(start);
}

/// Called first by each of the layer's frame threads: the relay, its
/// helper and the lander, the memory value watcher, the shadow refresh
/// workers, the texture thread, the mip handles' thread that makes their
/// textures ahead, the frame pacer. The layer's other
/// threads (pipeline compiles, writers, watchers, the window) do not call
/// it. Each runs above normal ([`raise_frame_thread`]).
pub(crate) fn frame_thread() {
    raise_frame_thread();
    if let Some(start) = ON_FRAME_THREAD.get() {
        start();
    }
}

/// What a thread priority switch's variable (`PALMLINE_HELPER_PRIORITY`,
/// `PALMLINE_TITLE_PRIORITIES`) says: `Some(true)` for `1`, `Some(false)`
/// for another value, `None` while it is unset or empty. Unset is off; the
/// Palmline Launcher sets `1` on Intel cards.
pub fn priority_switch(name: &str) -> Option<bool> {
    priority_value(std::env::var(name).ok().as_deref())
}

/// [`priority_switch`] for the variable's value `value`. Pure, for testing.
fn priority_value(value: Option<&str>) -> Option<bool> {
    value.map(str::trim).filter(|v| !v.is_empty()).map(|v| v == "1")
}

/// `PALMLINE_HELPER_PRIORITY`: whether the layer's frame threads run above
/// normal. Off unless `1`: on this project's 8-core test PC the pair with
/// `PALMLINE_TITLE_PRIORITIES` cost about 3 fps and evened frames less
/// (runs pt-off/pt-on2/pt-off2, 2026-12-08). The Palmline Launcher sets
/// both to `1` on Intel cards.
fn frame_threads_raised() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| priority_switch("PALMLINE_HELPER_PRIORITY") == Some(true))
}

/// Puts the calling frame thread above normal, ahead of the title's
/// threads and of the threads that translate lists, with
/// `PALMLINE_HELPER_PRIORITY=1`. A frame waits for these threads: with
/// every processor busy with the title's threads and the translating ones,
/// a frame thread woken stood waiting to run. Measured in a tester's fork
/// on six cores (i5-12400F, Series S at 540p, in one run): 8.6 to 9.6 fps,
/// the wait for the heaps' records 6.2 to 2.5 ms a frame, the card idle
/// behind the submitting thread 24.7 to 13.2 ms. Above normal and not
/// highest: highest was for a thread with a core of its own there, which
/// nothing here gives one. The translating threads stay as they are
/// (lowered as well, each list call took about 5 % longer there). Ported
/// from that fork, with their consent.
fn raise_frame_thread() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    if !frame_threads_raised() {
        return;
    }
    // SAFETY: the calling thread's own priority.
    let set = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) } != 0;
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        if set {
            tracing::info!("frame threads: above normal (PALMLINE_HELPER_PRIORITY=1)");
        } else {
            tracing::warn!(error = %std::io::Error::last_os_error(), "frame threads: the host would not raise them");
        }
    });
}

/// Ends the run on a host GPU failure: what failed, the removal reason and
/// the debug layer's first error, if any (`PALMLINE_D3D12_DEBUG=1` names
/// the command, on a D3D12 that has the layer).
pub(crate) fn fail(what: std::fmt::Arguments) -> ! {
    let mut text = what.to_string();
    let mut removed = false;
    if let Some(host) = host() {
        // SAFETY: a plain query.
        if let Err(e) = unsafe { host.device.GetDeviceRemovedReason() } {
            removed = true;
            text.push_str(&format!("; device removed: {e}"));
            // A copy/upload/view thread can discover the removal before a
            // submitting thread does. Collect DRED here too, or that first
            // failure loses the fault address and command-list breadcrumbs.
            if dred_any() && !has_dred_report(&text) {
                text.push_str(&host.removal_data_in_line());
            }
            log_removal_context();
        }
        match host.log_messages() {
            Some(first) => text.push_str(&format!("; debug layer: {first}")),
            None if host.messages.is_none() => text.push_str(
                "; no debug layer messages (PALMLINE_D3D12_DEBUG=1, where the D3D12 has the layer; \
                 vkd3d-proton has none, and reports a fault in its own log with VKD3D_CONFIG=fault and \
                 VKD3D_DEBUG=err)",
            ),
            None => {}
        }
    }
    tracing::error!("{text}");
    // The card driver's dump of the fault, if Aftermath is on: written by
    // a thread of the driver's, which the end of the process would cut off.
    #[cfg(feature = "aftermath")]
    if removed {
        crate::aftermath::wait_dump();
    }
    // vkd3d-proton marks the device removed before it writes its fault
    // report (up to 5 s to see the loss, 1 s for the driver's report: its
    // `device.c`, `d3d12_device_report_fault`); ending the process at once
    // would cut the report off.
    if removed && let Some(config) = vkd3d_reports_faults() {
        tracing::error!("device removal: the process ends in 6 s, after vkd3d-proton's fault report (VKD3D_CONFIG={config})");
        std::thread::sleep(std::time::Duration::from_secs(6));
    }
    match ON_FAILURE.get() {
        Some(report) => report(&text),
        None => std::process::abort(),
    }
}

/// Whether the failure text already includes a DRED report from a submission path.
fn has_dred_report(text: &str) -> bool {
    [
        "; page fault",
        "; breadcrumbs",
        "; no device-removed data",
        "; no breadcrumbs",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

#[cfg(test)]
#[test]
fn failure_text_detects_existing_dred_report() {
    for report in [
        "; page fault at 0x1234",
        "; breadcrumbs (done/count, list) []",
        "; no device-removed data from this D3D12",
        "; no breadcrumbs (0x887A0004)",
    ] {
        assert!(has_dred_report(report), "{report}");
    }
    assert!(!has_dred_report("host GPU device removed after a submission"));
}

/// `VKD3D_CONFIG`, if it asks vkd3d-proton for its fault report or its
/// breadcrumbs (`fault`, `breadcrumbs`, `breadcrumbs_sync`,
/// `breadcrumbs_trace`: whole names between commas or semicolons, as it
/// reads them).
fn vkd3d_reports_faults() -> Option<String> {
    let config = std::env::var("VKD3D_CONFIG").ok()?;
    config
        .split([',', ';'])
        .any(|o| o == "fault" || o == "breadcrumbs" || o == "breadcrumbs_sync" || o == "breadcrumbs_trace")
        .then_some(config)
}

#[cfg(test)]
mod frame_thread_tests {
    /// A thread priority switch is on for `1` alone, off for another value,
    /// and unset when empty or missing.
    #[test]
    fn a_priority_switch_is_on_for_1_alone() {
        use super::priority_value;
        assert_eq!(priority_value(None), None);
        assert_eq!(priority_value(Some("")), None);
        assert_eq!(priority_value(Some("  ")), None);
        assert_eq!(priority_value(Some("1")), Some(true));
        assert_eq!(priority_value(Some(" 1 ")), Some(true));
        assert_eq!(priority_value(Some("0")), Some(false));
        assert_eq!(priority_value(Some("on")), Some(false));
    }

    /// A frame thread runs above normal with `PALMLINE_HELPER_PRIORITY=1`
    /// (normal otherwise), and asks the host for it itself, whatever
    /// started it.
    #[test]
    fn a_frame_thread_runs_above_normal() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
        };
        let priority = std::thread::spawn(|| {
            super::frame_thread();
            // SAFETY: the calling thread's own priority.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        })
        .join()
        .unwrap();
        let wanted = if super::frame_threads_raised() { THREAD_PRIORITY_ABOVE_NORMAL } else { THREAD_PRIORITY_NORMAL };
        assert_eq!(priority, wanted);
    }
}
