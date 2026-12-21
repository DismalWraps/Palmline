//! Failures of the device: hooks the program sets for reports, and the text of a failure
//! with what DRED and vkd3d found.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use super::{Host, HostList, dred_any, host, host_if_initialized, last_notes};
use super::moments::thread_id;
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

/// Calls of [`removed_reason`] begun (0) and ended (1): one that stays
/// begun is a thread held inside the query (`crate::stall`'s card watch).
static REMOVAL_QUERIES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Set once [`removed_reason`] has answered that the device is removed.
static REMOVAL_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The device's removal reason, counted ([`removal_queries`], [`removal_seen`]).
///
/// The query can hold its caller while the host takes the device away: in a
/// tester's runs on RDNA 3 a card wait ended 12.6 to 14.6 s into a stall,
/// the relay then stood inside this query with the title waiting behind it,
/// and one of them was told "device removed" 17 s later; the other two were
/// ended by the title's watchdog first. A call that stays begun is seen as a
/// removal under way, during which the watchdog is fed (`crate::stall`).
pub(crate) fn removed_reason(device: &windows::Win32::Graphics::Direct3D12::ID3D12Device) -> windows::core::Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    REMOVAL_QUERIES[0].fetch_add(1, Relaxed);
    // SAFETY: a plain query of a live device.
    let reason = unsafe { device.GetDeviceRemovedReason() };
    REMOVAL_QUERIES[1].fetch_add(1, Relaxed);
    if reason.is_err() {
        REMOVAL_SEEN.store(true, Relaxed);
    }
    reason
}

/// Calls of [`removed_reason`] begun and ended so far.
pub(crate) fn removal_queries() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    // Ended first: a call that begins and ends between the two loads is then
    // counted as begun and not yet ended, never as ended without having begun.
    let ended = REMOVAL_QUERIES[1].load(Relaxed);
    (REMOVAL_QUERIES[0].load(Relaxed), ended)
}

/// Whether [`removed_reason`] has answered that the device is removed.
pub(crate) fn removal_seen() -> bool {
    REMOVAL_SEEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// The graphics queue's fence: what the card has finished (`u64::MAX` once
/// the device is removed) and the last value signalled on the queue. No call
/// that waits: a fence's value is read, not the device's state.
pub(crate) fn graphics_fence_look() -> Option<(u64, u64)> {
    let host = host_if_initialized()?;
    let g = crate::queues::GRAPHICS;
    let sent = host.signalled[g].load(std::sync::atomic::Ordering::Acquire);
    Some((crate::completion::read(&host.fences[g]), sent))
}

/// Ends the run on a host GPU failure: what failed, the removal reason and
/// the debug layer's first error, if any (`PALMLINE_D3D12_DEBUG=1` names
/// the command, on a D3D12 that has the layer). On a removed device DRED
/// names the lists still in the line ([`fail_after`]).
pub(crate) fn fail(what: std::fmt::Arguments) -> ! {
    fail_after(what.to_string(), None)
}

/// [`fail`] for a failure found on the submission of `runs`; `None` for one
/// found outside a submission (a copy, upload or view thread can see the
/// removal first), whose DRED report, with device-removed data on, names the
/// lists still in the line ([`Host::removal_data_in_line`]). On a removed
/// device the text says what failed, DRED, the lists' last notes and then the
/// removal reason, last before the debug layer's messages, for the launcher
/// to find. Only one failing thread walks DRED ([`DredGate`]).
pub(super) fn fail_after(text: String, runs: Option<&[&HostList]>) -> ! {
    // Never start, nor wait for, the device's creation from a failure.
    let Some(host) = host_if_initialized() else {
        report_failure(None, text, false)
    };
    let Err(reason) = removed_reason(&host.device) else {
        // A submission that failed on a live device (its fence never came)
        // keeps its lists' account.
        let text = match runs {
            Some(runs) => format!("{text}{}{}", host.removal_data(runs), last_notes(runs)),
            None => text,
        };
        report_failure(Some(host), text, false)
    };
    // Said first: long dumps or secondary failures on the suspended device
    // follow.
    tracing::error!(reason = %reason, "D3D12 device removal reason");
    static DRED: DredGate = DredGate::new();
    let collect = || match runs {
        Some(runs) => host.removal_data(runs),
        None if dred_any() => host.removal_data_in_line(),
        None => String::new(),
    };
    DRED.report(DRED_WAIT, collect, |data| {
        let notes = runs.map_or_else(String::new, last_notes);
        let text = removal_text(text, &data, &notes, &reason.to_string());
        log_removal_context();
        report_failure(Some(host), text, true)
    })
}

/// One process-wide host, and only one thread walks DRED. A removed device
/// usually fails several threads at once; each walked DRED on its own, and a
/// second failing thread could go on to the failure report, which writes the
/// crash log and ends the process, before the first was done: the crash log
/// lost its breadcrumbs and page fault. The first failing thread now walks
/// DRED and keeps the gate through the failure report; another waits for
/// that (bounded, [`DRED_WAIT`]) instead of ending the process with the walk
/// half done. Unwinding releases the others too.
struct DredGate {
    owner: AtomicU32,
    finished: AtomicBool,
}

/// How long a second failing thread waits for the one that walks DRED.
const DRED_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);

impl DredGate {
    const fn new() -> Self {
        Self { owner: AtomicU32::new(0), finished: AtomicBool::new(false) }
    }

    /// `finish` with what `collect` found (on the first thread here), or
    /// with a note of why another thread's report stands for it.
    fn report<T>(
        &self,
        timeout: std::time::Duration,
        collect: impl FnOnce() -> String,
        finish: impl FnOnce(String) -> T,
    ) -> T {
        let thread = thread_id();
        // Claimed with one atomic operation: no lock on the failure path.
        let Err(owner) = self.owner.compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed) else {
            struct Writer<'a>(&'a AtomicBool);
            impl Drop for Writer<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let _writer = Writer(&self.finished);
            let data = collect();
            // Said before other diagnostics or waits for driver dumps.
            if !data.is_empty() {
                tracing::error!("device removal: DRED{data}");
            }
            return finish(data);
        };
        // A failing thread may hold a lock the driver's query needs: never
        // wait without end, nor on this thread's own report.
        let start = std::time::Instant::now();
        while !self.finished.load(Ordering::Acquire) {
            if owner == thread {
                return finish("; DRED already in progress on this thread".into());
            }
            if start.elapsed() >= timeout {
                return finish("; timed out waiting for DRED on another thread".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        finish("; another thread handled DRED".into())
    }
}

/// A removal's text: what failed, DRED, the lists' notes, then the reason,
/// last before the debug layer's messages, for the launcher to find.
fn removal_text(mut text: String, data: &str, notes: &str, reason: &str) -> String {
    text.push_str(data);
    text.push_str(notes);
    text.push_str(&format!("; device removed: {reason}"));
    text
}

/// Writes the failure and ends the run: the debug layer's first message, the
/// card driver's dump and vkd3d-proton's fault report are waited for first.
fn report_failure(host: Option<&Host>, mut text: String, removed: bool) -> ! {
    // An Arc card without GPU_UPLOAD heaps: the likely cause and its fix (`crate::arc`).
    text.push_str(&crate::arc::failure_hint());
    if let Some(host) = host {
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
    if !removed {
        // (of a removal it is in the context said with it, `log_removal_context`)
        tracing::error!("at the failure: {}", crate::cardmem::failure_note());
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

#[cfg(test)]
mod dred_gate_tests {
    use super::*;

    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn the_removal_reason_follows_dred_and_notes_for_first_and_second_thread() {
        let gate = DredGate::new();
        let report = |reason: &str, collect: fn() -> String| {
            gate.report(DRED_WAIT, collect, |data| {
                removal_text("signal failed".into(), &data, "; list 0 notes unavailable", reason)
            })
        };
        let first = report("Hung (0x887A0006)", || "; breadcrumbs".into());
        assert_eq!(first, "signal failed; breadcrumbs; list 0 notes unavailable; device removed: Hung (0x887A0006)");
        let second = report("Reset (0x887A0007)", || panic!("collected twice"));
        assert_eq!(
            second,
            "signal failed; another thread handled DRED; list 0 notes unavailable; device removed: Reset (0x887A0007)"
        );
    }

    #[test]
    fn a_second_thread_waits_through_the_crash_log_write() {
        let gate = DredGate::new();
        let written = AtomicBool::new(false);
        let (started, entering) = mpsc::sync_channel(0);
        let (exit, exiting) = mpsc::channel();
        std::thread::scope(|scope| {
            gate.report(DRED_WAIT, || "; breadcrumbs".into(), |data| {
                assert_eq!(data, "; breadcrumbs");
                scope.spawn(|| {
                    started.send(()).unwrap();
                    gate.report(DRED_WAIT, || panic!("collected twice"), |note| {
                        exit.send((written.load(Ordering::Relaxed), note)).unwrap();
                    });
                });
                entering.recv().unwrap();
                // The DRED walk is over, but the crash callback is still writing.
                assert_eq!(exiting.recv_timeout(Duration::from_millis(50)), Err(mpsc::RecvTimeoutError::Timeout));
                written.store(true, Ordering::Relaxed);
            });
            let (logged, note) = exiting.recv_timeout(DRED_WAIT).unwrap();
            assert!(logged);
            assert!(note.contains("another thread"));
        });
    }

    #[test]
    fn a_second_thread_can_end_while_the_driver_is_stalled() {
        let gate = DredGate::new();
        let (exit, exiting) = mpsc::channel();
        std::thread::scope(|scope| {
            gate.report(
                DRED_WAIT,
                || {
                    scope.spawn(|| {
                        let timeout = Duration::from_millis(50);
                        let start = Instant::now();
                        gate.report(timeout, || panic!("collected twice"), |note| {
                            assert!(start.elapsed() >= timeout);
                            exit.send(note).unwrap();
                        });
                    });
                    // A driver call waiting for a lock the second thread holds.
                    assert!(exiting.recv_timeout(Duration::from_secs(2)).unwrap().contains("timed out"));
                    "; breadcrumbs".into()
                },
                |_| {},
            );
        });
    }

    #[test]
    fn a_report_inside_its_own_walk_never_waits_on_itself() {
        let gate = DredGate::new();
        gate.report(
            DRED_WAIT,
            || {
                let start = Instant::now();
                let note = gate.report(DRED_WAIT, || panic!("collected twice"), |note| note);
                assert!(note.contains("this thread"));
                assert!(start.elapsed() < DRED_WAIT);
                "; breadcrumbs".into()
            },
            |_| {},
        );
    }

    #[test]
    fn unwinding_releases_the_other_reporters() {
        let gate = DredGate::new();
        let result = std::panic::catch_unwind(|| {
            gate.report(DRED_WAIT, String::new, |_| panic!("crash logger failed"));
        });
        assert!(result.is_err());
        std::thread::scope(|scope| {
            let note = scope.spawn(|| gate.report(Duration::ZERO, || panic!("collected twice"), |note| note));
            assert!(note.join().unwrap().contains("another thread"));
        });
    }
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

/// Set once a creation found the host device removed ([`creation_lost`]): from then on the
/// creations that look at it ([`lost`]) make no call to the device. Before it, a removal seen
/// only by creations went on for a second: a placed buffer refused with 0x887A0005 fell back to
/// a committed one, a 32 MB upload buffer was tried 54 times and pipelines and root signatures
/// kept being made from the queue for about 0.9 s, until the driver itself crashed on two
/// threads, and the run never said "host GPU failure" (AMD).
static LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a creation found the host device removed ([`creation_lost`]).
pub(crate) fn lost() -> bool {
    LOST.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether `e`, a creation's failure, means the device is gone, by the pipelines' rule
/// (`crate::pipeline::creation_failure`): a loss code, or any other code while the device's
/// removal reason (`removed`, asked only then) is one. Out of memory on a healthy device is not.
fn loss_of(e: &windows::core::Error, removed: impl FnOnce() -> windows::core::Result<()>) -> bool {
    crate::pipeline::device_lost(crate::pipeline::creation_failure(e.clone(), removed).code())
}

/// Whether the creation of `what` failed with `e` because the host device is gone. The first
/// thread to find it ends the run ([`fail`]: "host GPU failure: <what> on a removed device");
/// the others, and every creation after it, are only told so, and return without a further
/// call to the device. The report is made on a thread of its own: the caller may hold a lock
/// of its own (a heap of views being made, a list's upload), and it lets go of it on the way
/// back with nothing made; everything gated on [`lost`] makes nothing more meanwhile. Should no
/// thread be had, the report is made in place: with `LOST` set and no report, nothing would
/// ever end the run.
pub(crate) fn creation_lost(e: &windows::core::Error, what: &str) -> bool {
    if lost() {
        return true;
    }
    let removed = || host_if_initialized().map_or(Ok(()), |host| removed_reason(&host.device));
    if !loss_of(e, removed) {
        return false;
    }
    if !LOST.swap(true, std::sync::atomic::Ordering::AcqRel) {
        let text = format!("host GPU failure: {what} on a removed device: {e}");
        let inline = text.clone();
        if std::thread::Builder::new().name("palmline-device-lost".into()).spawn(move || fail(format_args!("{text}"))).is_err() {
            fail(format_args!("{inline}"));
        }
    }
    true
}

#[cfg(test)]
#[test]
fn a_creation_on_a_removed_device_is_a_loss_and_out_of_memory_on_a_healthy_one_is_not() {
    use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    };
    // A healthy device: the creation's own error, out of memory included, is no loss.
    for code in [E_INVALIDARG, E_OUTOFMEMORY, E_FAIL] {
        assert!(!loss_of(&code.into(), || Ok(())), "{code:?}");
    }
    // A plain failure (out of memory, as the allocator answers) on a hung or removed device is one.
    assert!(loss_of(&E_FAIL.into(), || Err(DXGI_ERROR_DEVICE_HUNG.into())));
    assert!(loss_of(&E_OUTOFMEMORY.into(), || Err(DXGI_ERROR_DEVICE_REMOVED.into())));
    // A loss reported by the creation itself is not asked about again.
    for code in [DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DRIVER_INTERNAL_ERROR] {
        assert!(loss_of(&code.into(), || panic!("not asked")), "{code:?}");
    }
}

/// `PALMLINE_TEST_REMOVE_DEVICE=<seconds>`, a test of the end of a run on a removed device,
/// off unless set and never for play: the host device is removed
/// (`ID3D12Device5::RemoveDevice`) that many seconds after it was made. Nothing else is changed.
pub(super) fn remove_device_for_test() {
    if cfg!(test) {
        return;
    }
    let Some(seconds) = std::env::var("PALMLINE_TEST_REMOVE_DEVICE")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s > 0)
    else {
        return;
    };
    tracing::warn!("PALMLINE_TEST_REMOVE_DEVICE: a test, the host device is removed {seconds} s from now");
    let spawned = std::thread::Builder::new().name("palmline-test-device-removal".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        let Some(host) = host() else { return };
        match windows::core::Interface::cast::<windows::Win32::Graphics::Direct3D12::ID3D12Device5>(&host.device) {
            Ok(device) => {
                tracing::warn!("PALMLINE_TEST_REMOVE_DEVICE: the host device is removed now");
                // SAFETY: a plain call on the live device; what it does is the test.
                unsafe { device.RemoveDevice() };
            }
            Err(e) => tracing::warn!(error = %e, "PALMLINE_TEST_REMOVE_DEVICE: no ID3D12Device5, the device is not removed"),
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "PALMLINE_TEST_REMOVE_DEVICE: no thread for it, the device is not removed");
    }
}
