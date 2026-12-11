//! A run ended from outside, named in the log.
//!
//! A run ended through its console (the console window closed, Ctrl+C,
//! Ctrl+Break) or by the end of the Windows session (log-off, shut-down,
//! restart) leaves no crash report and no Windows event: the system ends the
//! process a few seconds after it was told. Such a run stops mid-log with
//! nothing anywhere, which reads like a silent crash. This names the case in
//! the run's log and in `crashes.log`, so an outside close can be told from
//! a fault.
//!
//! Two ways in: a console control handler ([`watch`]), which a run with a
//! console gets (started from one, or under Wine from a terminal), and the
//! title window's `WM_ENDSESSION` ([`session_ending`], from
//! `crate::modules::lifecycle`'s window procedure), which is how Windows tells
//! a program with a window, as `palmline run` is, that the session ends. A
//! user closing the window is the title's own end (`lifecycle`'s
//! `end_title`, logged there) and not this.
//!
//! From ByBogdy's victory-bogdy (GPL-3.0-or-later), `apps/bogdy/src/console_ctrl.rs`;
//! the session's end through the window is ours.

/// What a console control event is called in the log.
fn event_name(ctrl: u32) -> &'static str {
    match ctrl {
        0 => "Ctrl+C",
        1 => "Ctrl+Break",
        2 => "the console window closed",
        5 => "the user logged off",
        6 => "the system shutting down",
        _ => "an unknown console event",
    }
}

/// What `WM_ENDSESSION`'s `lParam` says of the session's end.
fn session_end_name(lparam: isize) -> &'static str {
    // ENDSESSION_CLOSEAPP, ENDSESSION_CRITICAL, ENDSESSION_LOGOFF.
    let flags = lparam as u32;
    if flags & 0x8000_0000 != 0 {
        "the user logging off"
    } else if flags & 0x1 != 0 {
        "an installer or the restart manager closing programs"
    } else if flags & 0x4000_0000 != 0 {
        "a forced shut-down"
    } else {
        "the system shutting down or restarting"
    }
}

/// Says that the run is ended from outside: a warning in the run's log and
/// an entry in `crashes.log` (with the title's last output).
fn said(what: &str) {
    tracing::warn!("process: ended from outside ({what}); not a crash");
    palmline_loader::log_crash(&format!("palmline: the process is ended from outside ({what}); not a crash"));
}

#[cfg(windows)]
unsafe extern "system" fn on_ctrl(ctrl: u32) -> i32 {
    said(&format!("through the console: {}, event {ctrl}", event_name(ctrl)));
    // Not handled: the next handler (the pads' release,
    // `crate::modules::gameinput`) and the system's own then run as before.
    0
}

/// Installs the console control handler, once per run. Call before the
/// title starts, after the crash log is named
/// (`palmline_loader::log_crashes_to`).
pub fn watch() {
    #[cfg(windows)]
    {
        static INSTALLED: std::sync::Once = std::sync::Once::new();
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
        }
        INSTALLED.call_once(|| {
            // SAFETY: a handler for the process' lifetime that only logs and
            // passes the event on.
            if unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) } == 0 {
                tracing::debug!("process: no console control handler (a close through the console is not named)");
            }
        });
    }
}

/// The title's window got `WM_ENDSESSION` with `wParam` true: the session
/// ends, and the process with it. Said once.
pub(crate) fn session_ending(lparam: isize) {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SAID.swap(true, std::sync::atomic::Ordering::AcqRel) {
        said(&format!("the Windows session ends: {}", session_end_name(lparam)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_events_and_session_ends_are_named() {
        assert_eq!(event_name(0), "Ctrl+C");
        assert_eq!(event_name(2), "the console window closed");
        assert_eq!(event_name(42), "an unknown console event");
        assert_eq!(session_end_name(0x8000_0000_u32 as i32 as isize), "the user logging off");
        assert_eq!(session_end_name(0x1), "an installer or the restart manager closing programs");
        assert_eq!(session_end_name(0x4000_0000), "a forced shut-down");
        assert_eq!(session_end_name(0), "the system shutting down or restarting");
    }
}
