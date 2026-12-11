//! No console window of our own (the owner, 2026-12-06: "kein zweites
//! Fenster"): the program is built for the Windows subsystem, so starting it
//! opens the title's window and nothing beside it.
//!
//! Where its output goes then:
//! - Started with its output handed somewhere (a launcher's pipe, a script's
//!   redirection): there, as before.
//! - Started from a console for a command that answers there (`config`,
//!   `shader-info`, `translate`, ...): that console, which it attaches to.
//! - Otherwise (a run started from Explorer or a launcher that keeps no
//!   output): a log file of its own, `logs\palmline-<date>-<time>.log` beside
//!   the program; the newest [`KEPT`] are kept.

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    /// Log files of runs kept beside the program.
    const KEPT: usize = 10;

    fn usable(h: HANDLE) -> bool {
        !h.is_null() && h != INVALID_HANDLE_VALUE
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Opens `path` for writing (`CREATE_ALWAYS`) or the console's output
    /// (`CONOUT$`, `OPEN_EXISTING`).
    fn open(path: &str, create: bool) -> Option<HANDLE> {
        let name = wide(path);
        // SAFETY: a terminated name; no security attributes or template.
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                if create { CREATE_ALWAYS } else { OPEN_EXISTING },
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        usable(h).then_some(h)
    }

    /// Sets both output handles to `h`, where they are not usable already.
    fn hand_to(h: HANDLE) {
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: plain queries and a handle of ours.
            unsafe {
                if !usable(GetStdHandle(which)) {
                    SetStdHandle(which, h);
                }
            }
        }
    }

    /// The log file for this start, the oldest beyond [`KEPT`] removed.
    fn log_file() -> Option<PathBuf> {
        let dir = std::env::current_exe().ok()?.parent()?.join("logs");
        std::fs::create_dir_all(&dir).ok()?;
        let mut old: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("palmline-") && n.ends_with(".log")))
            .collect();
        old.sort();
        while old.len() >= KEPT {
            let _ = std::fs::remove_file(old.remove(0));
        }
        // SAFETY: a plain out structure.
        let t = unsafe {
            let mut t = std::mem::zeroed();
            GetLocalTime(&mut t);
            t
        };
        Some(dir.join(format!(
            "palmline-{:04}{:02}{:02}-{:02}{:02}{:02}.log",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )))
    }

    /// Gives the output a place before anything is written: kept where it
    /// was handed, else the console it was started from (for `answers`, a
    /// command that answers there), else a log file.
    pub fn place_output(answers: bool) {
        // SAFETY: plain queries.
        let handed = unsafe { usable(GetStdHandle(STD_ERROR_HANDLE)) && usable(GetStdHandle(STD_OUTPUT_HANDLE)) };
        if handed {
            return;
        }
        // SAFETY: attaches to the parent's console if it has one.
        if answers && unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
            if let Some(h) = open("CONOUT$", false) {
                hand_to(h);
                return;
            }
        }
        if let Some(path) = log_file()
            && let Some(h) = path.to_str().and_then(|p| open(p, true))
        {
            hand_to(h);
        }
    }
}

#[cfg(windows)]
pub use imp::place_output;

/// Elsewhere the output stays where the program was started.
#[cfg(not(windows))]
pub fn place_output(_answers: bool) {}
