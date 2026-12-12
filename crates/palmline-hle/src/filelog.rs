//! `PALMLINE_FILE_LOG=1` (off by default): the files the title opens by
//! name, once each, to `logs\files.log` beside the program: when (ms from
//! the first) and the path as the title gave it. For finding which of the
//! title's archives a menu or a place reads (their tables of contents are
//! encrypted on disk), as a mod maker would. The hook: `apps/palmline`
//! `hooks::file_log`, on the title's device lookup that every file opened
//! by name passes.

use std::collections::HashSet;
use std::ffi::{CStr, c_char};
use std::io::Write;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

struct Log {
    seen: HashSet<Vec<u8>>,
    file: Option<std::fs::File>,
}

static LOG: LazyLock<Mutex<Log>> = LazyLock::new(|| {
    let file = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("logs")))
        .and_then(|dir| std::fs::create_dir_all(&dir).ok().map(|()| dir.join("files.log")))
        .and_then(|path| std::fs::File::create(path).ok());
    Mutex::new(Log { seen: HashSet::new(), file })
});
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// The longest path logged; past it the name is cut.
const LONGEST: usize = 512;

/// Whether the files are logged (`PALMLINE_FILE_LOG=1`).
pub fn on() -> bool {
    palmline_core::switch::on("PALMLINE_FILE_LOG")
}

/// The line for `path`, opened `ms` in.
fn line(ms: u128, path: &[u8]) -> String {
    format!("{ms}\t{}\n", String::from_utf8_lossy(path))
}

/// The title asks for the device of `path`: logged the first time it is seen.
///
/// # Safety
/// `path` is null or a NUL-terminated string the title passed.
pub unsafe fn opened(path: *const c_char) {
    if path.is_null() {
        return;
    }
    // SAFETY: the title's NUL-terminated path.
    let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
    let bytes = &bytes[..bytes.len().min(LONGEST)];
    let ms = EPOCH.elapsed().as_millis();
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if log.file.is_none() || log.seen.contains(bytes) {
        return;
    }
    log.seen.insert(bytes.to_vec());
    let text = line(ms, bytes);
    if let Some(f) = log.file.as_mut() {
        let _ = f.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_time_and_path() {
        assert_eq!(line(1234, b"platform:/data/ui/x.xml"), "1234\tplatform:/data/ui/x.xml\n");
    }

    #[test]
    fn a_null_path_is_passed_over() {
        // SAFETY: null is allowed.
        unsafe { opened(std::ptr::null()) };
    }
}
