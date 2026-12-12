//! The package is read-only, as on the console: a title cannot change the
//! folder it was installed to. Here that folder is the player's own copy of
//! the game, so every write the title asks for there (opening for writing,
//! creating, deleting, moving, renaming, copying onto, changing attributes
//! or times, making a folder) is refused with `ERROR_ACCESS_DENIED`
//! (`EACCES` for the C runtime) and logged, whether the title names it
//! through the package drive (`G:\..`) or by its host path. Reads are
//! unchanged. A folder of another mount that lies inside the package (a
//! data folder put there by `PALMLINE_DATA_DIR`) stays writable.
//!
//! `PALMLINE_PACKAGE_READONLY=0` lets the title write there as before.
//!
//! The checks run only on calls that would write: a read costs one flag
//! test, never a path lookup.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

use windows_sys::Win32::Foundation::SetLastError;
use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, GetFullPathNameW, GetShortPathNameW, INVALID_FILE_ATTRIBUTES};

/// The read-only host roots, full and upper-case, without trailing
/// separators: each in its long and, where the volume has them, short form.
static ROOTS: RwLock<Vec<String>> = RwLock::new(Vec::new());
/// Whether any root is protected: the one test a call pays when none is.
static ON: AtomicBool = AtomicBool::new(false);

const ERROR_ACCESS_DENIED: u32 = 5;
const EACCES: i32 = 13;

/// Whether `PALMLINE_PACKAGE_READONLY` of `value` keeps the package
/// read-only: anything but `0` (unset too).
fn wanted(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v.to_str().map(str::trim) != Some("0"))
}

/// Makes the host folder `root` read-only to the title, unless
/// `PALMLINE_PACKAGE_READONLY=0`.
pub fn protect(root: &Path) {
    if !wanted(std::env::var_os("PALMLINE_PACKAGE_READONLY").as_deref()) {
        tracing::info!(root = %root.display(), "the package folder is writable to the title (PALMLINE_PACKAGE_READONLY=0)");
        return;
    }
    protect_root(root);
    tracing::info!(root = %root.display(), "the package folder is read-only to the title");
}

/// [`protect`] without the switch.
fn protect_root(root: &Path) {
    use std::os::windows::ffi::OsStrExt;
    // (A title run by its file name alone: its folder is the current one.)
    let root = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut forms = Vec::new();
    if let Some(full) = full_path(&wide) {
        forms.push(full);
    }
    // SAFETY: a NUL-terminated path, a sizing call, then one with room.
    let short = unsafe {
        let n = GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0);
        let mut out = vec![0u16; n as usize];
        let m = if n == 0 { 0 } else { GetShortPathNameW(wide.as_ptr(), out.as_mut_ptr(), n) };
        (m > 0 && m < n).then(|| {
            out.truncate(m as usize);
            out
        })
    };
    if let Some(full) = short.and_then(|s| full_path(&s)) {
        forms.push(full);
    }
    let mut roots = ROOTS.write().unwrap_or_else(|e| e.into_inner());
    for f in forms {
        if !roots.contains(&f) {
            roots.push(f);
        }
    }
    ON.store(!roots.is_empty(), Ordering::Release);
}

/// `path` (UTF-16, NUL-terminated or not) made absolute by the host, `..`
/// resolved, upper-case, `\\?\` and trailing separators dropped.
fn full_path(path: &[u16]) -> Option<String> {
    let mut p: Vec<u16> = path.iter().copied().take_while(|&c| c != 0).collect();
    if p.is_empty() {
        return None;
    }
    p.push(0);
    // SAFETY: a NUL-terminated path, a sizing call, then one with room.
    let full = unsafe {
        let n = GetFullPathNameW(p.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut out = vec![0u16; n as usize];
        let m = GetFullPathNameW(p.as_ptr(), n, out.as_mut_ptr(), std::ptr::null_mut());
        if m == 0 || m >= n {
            return None;
        }
        out.truncate(m as usize);
        out
    };
    let s = String::from_utf16_lossy(&full).replace('/', "\\");
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(unc) => format!(r"\\{unc}"),
        None => s.strip_prefix(r"\\?\").map_or_else(|| s.clone(), str::to_owned),
    };
    let mut s = s.to_uppercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    Some(s)
}

/// Whether `full` is `root` or lies under it.
fn under(full: &str, root: &str) -> bool {
    full == root || full.strip_prefix(root).is_some_and(|rest| rest.starts_with('\\') || root.ends_with('\\'))
}

/// Whether the host path `path` lies in a read-only folder and in no
/// writable mount inside it.
pub(super) fn protected(path: &[u16]) -> bool {
    if !ON.load(Ordering::Acquire) {
        return false;
    }
    let Some(full) = full_path(path) else {
        return false;
    };
    let roots = ROOTS.read().unwrap_or_else(|e| e.into_inner());
    let Some(root) = roots.iter().find(|r| under(&full, r)) else {
        return false;
    };
    // A mount inside the package (not the package's own) is the title's
    // to write: such a folder is not the game's files.
    !super::mounted_roots()
        .iter()
        .filter_map(|m| full_path(m))
        .any(|m| m.len() > root.len() && under(&m, root) && under(&full, &m))
}

/// Whether the host path exists (a file or a folder).
fn exists(path: &[u16]) -> bool {
    let mut p: Vec<u16> = path.iter().copied().take_while(|&c| c != 0).collect();
    p.push(0);
    // SAFETY: a NUL-terminated path.
    unsafe { GetFileAttributesW(p.as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

/// Paths and calls refused so far, each logged once; at most this many
/// are kept, then only the count goes on.
const LOGGED: usize = 256;
static REFUSED: Mutex<Option<HashSet<(&'static str, String)>>> = Mutex::new(None);
static REFUSALS: AtomicU64 = AtomicU64::new(0);

/// Refuses `what` on `path`: the host's last error, and a warning the first
/// time this call is refused for this path.
pub(super) fn refuse(what: &'static str, path: &[u16]) {
    let n = REFUSALS.fetch_add(1, Ordering::Relaxed) + 1;
    let shown = String::from_utf16_lossy(&path.iter().copied().take_while(|&c| c != 0).collect::<Vec<_>>());
    let first = {
        let mut seen = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
        let seen = seen.get_or_insert_with(HashSet::new);
        seen.len() < LOGGED && seen.insert((what, shown.to_uppercase()))
    };
    if first {
        tracing::warn!(call = what, path = %shown, refused = n, "a write into the read-only package refused");
    } else if n.is_power_of_two() {
        tracing::warn!(refused = n, "writes into the read-only package refused, so far");
    }
    // SAFETY: plain thread error state.
    unsafe { SetLastError(ERROR_ACCESS_DENIED) };
}

/// Refuses a C runtime call: `errno` too.
pub(super) fn refuse_crt(what: &'static str, path: &[u16]) {
    refuse(what, path);
    let errno = super::host!("ucrtbase.dll", "_errno": extern "C" fn() -> *mut i32)();
    if !errno.is_null() {
        // SAFETY: the C runtime's thread errno.
        unsafe { *errno = EACCES };
    }
}

const GENERIC_READ: u32 = 0x8000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const OPEN_ALWAYS: u32 = 4;

/// `CreateFile*`: whether `access`, `disposition` or `flags` change what
/// lies at the path whatever is there. A missing file that `OPEN_ALWAYS`
/// would create is [`creates_if_missing`]; `MAXIMUM_ALLOWED` is
/// [`read_access`]'s.
pub(super) fn opens_for_writing(access: u32, disposition: u32, flags: u32) -> bool {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    // FILE_WRITE_DATA, FILE_APPEND_DATA, FILE_WRITE_EA, FILE_WRITE_ATTRIBUTES,
    // DELETE, WRITE_DAC, WRITE_OWNER.
    const WRITES: u32 = 0x2 | 0x4 | 0x10 | 0x100 | 0x1_0000 | 0x4_0000 | 0x8_0000;
    const CREATE_NEW: u32 = 1;
    const CREATE_ALWAYS: u32 = 2;
    const TRUNCATE_EXISTING: u32 = 5;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    access & (GENERIC_WRITE | GENERIC_ALL | WRITES) != 0
        || matches!(disposition, CREATE_NEW | CREATE_ALWAYS | TRUNCATE_EXISTING)
        || flags & FILE_FLAG_DELETE_ON_CLOSE != 0
}

/// Whether `disposition` makes a file where none is (`OPEN_ALWAYS`).
pub(super) fn creates_if_missing(disposition: u32) -> bool {
    disposition == OPEN_ALWAYS
}

/// Whether the `CreateFile*` call writes at `path` ([`opens_for_writing`],
/// or `OPEN_ALWAYS` of a missing file) and `path` is read-only: then it is
/// refused. The flag test comes first, so reads never look the path up.
pub(super) fn refuses_open(path: &[u16], access: u32, disposition: u32, flags: u32) -> bool {
    if !ON.load(Ordering::Acquire) {
        return false;
    }
    if opens_for_writing(access, disposition, flags) {
        return protected(path);
    }
    creates_if_missing(disposition) && protected(path) && !exists(path)
}

/// The access a `CreateFile*` call gets: `MAXIMUM_ALLOWED` in the package
/// is read access, as it is on the console's read-only package (on the
/// host's folder it would grant writing through the handle).
pub(super) fn read_access(path: &[u16], access: u32) -> u32 {
    if access & MAXIMUM_ALLOWED != 0 && ON.load(Ordering::Acquire) && protected(path) {
        access & !MAXIMUM_ALLOWED | GENERIC_READ
    } else {
        access
    }
}

/// Whether a `CreateFile*` call needs its path looked at: the package is
/// protected and the call may write ([`refuses_open`]) or asks for
/// `MAXIMUM_ALLOWED` ([`read_access`]). Flag tests alone: a plain read
/// never makes the host path.
pub(super) fn looks_at(access: u32, disposition: u32, flags: u32) -> bool {
    ON.load(Ordering::Acquire) && needs_path(access, disposition, flags)
}

/// [`looks_at`] once the package is protected.
fn needs_path(access: u32, disposition: u32, flags: u32) -> bool {
    opens_for_writing(access, disposition, flags) || creates_if_missing(disposition) || access & MAXIMUM_ALLOWED != 0
}

/// Whether the read-only package is on at all (a flag test), for calls that
/// always write.
pub(super) fn on() -> bool {
    ON.load(Ordering::Acquire)
}

/// A C runtime mode string (`"rb"`, `"w+"`, `"a, ccs=UTF-8"`), wide: whether
/// it writes.
pub(super) fn mode_writes(mode: &[u16]) -> bool {
    mode.iter().take_while(|&&c| c != 0 && c != u16::from(b',')).any(|&c| b"wa+".map(u16::from).contains(&c))
}

/// `_open` flags: whether they write (`_O_WRONLY`, `_O_RDWR`, `_O_APPEND`,
/// `_O_CREAT`, `_O_TRUNC`, `_O_TEMPORARY`).
pub(super) fn open_flags_write(flags: i32) -> bool {
    flags & (0x1 | 0x2 | 0x8 | 0x100 | 0x200 | 0x40) != 0
}

/// `std::ios_base::openmode`: whether it writes (`out`, `app`, `trunc`).
pub(super) fn openmode_writes(mode: i32) -> bool {
    mode & (0x2 | 0x8 | 0x10) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn the_switch_is_on_unless_zero() {
        use std::ffi::OsStr;
        assert!(wanted(None));
        assert!(wanted(Some(OsStr::new("1"))));
        assert!(wanted(Some(OsStr::new(""))));
        assert!(!wanted(Some(OsStr::new("0"))));
        assert!(!wanted(Some(OsStr::new(" 0 "))));
    }

    #[test]
    fn what_writes() {
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const OPEN_EXISTING: u32 = 3;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        assert!(!opens_for_writing(GENERIC_READ, OPEN_EXISTING, 0));
        assert!(!opens_for_writing(GENERIC_READ | FILE_READ_ATTRIBUTES, OPEN_EXISTING, 0x4000_0000));
        assert!(!opens_for_writing(MAXIMUM_ALLOWED, OPEN_EXISTING, 0));
        assert!(!opens_for_writing(GENERIC_READ, OPEN_ALWAYS, 0));
        assert!(opens_for_writing(GENERIC_WRITE, OPEN_EXISTING, 0));
        assert!(opens_for_writing(0x100, OPEN_EXISTING, 0), "FILE_WRITE_ATTRIBUTES");
        assert!(opens_for_writing(0x1_0000, OPEN_EXISTING, 0), "DELETE");
        assert!(opens_for_writing(GENERIC_READ, 2, 0), "CREATE_ALWAYS");
        assert!(opens_for_writing(GENERIC_READ, 5, 0), "TRUNCATE_EXISTING");
        assert!(opens_for_writing(GENERIC_READ, OPEN_EXISTING, 0x0400_0000), "DELETE_ON_CLOSE");
        assert!(creates_if_missing(OPEN_ALWAYS) && !creates_if_missing(OPEN_EXISTING));
        assert!(!needs_path(GENERIC_READ, OPEN_EXISTING, 0), "a plain read is not looked at");
        assert!(needs_path(GENERIC_READ, OPEN_ALWAYS, 0) && needs_path(MAXIMUM_ALLOWED, OPEN_EXISTING, 0));
        assert!(needs_path(GENERIC_WRITE, OPEN_EXISTING, 0));

        let mode = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        assert!(!mode_writes(&mode("rb")));
        assert!(!mode_writes(&mode("r, ccs=UTF-8")), "a mode's options after the comma are not its letters");
        assert!(mode_writes(&mode("wb")));
        assert!(mode_writes(&mode("r+")));
        assert!(mode_writes(&mode("a")));
        assert!(!open_flags_write(0x8000), "_O_BINARY alone reads");
        assert!(open_flags_write(0x1) && open_flags_write(0x100) && open_flags_write(0x40));
        assert!(!openmode_writes(0x1 | 0x20), "in | binary");
        assert!(openmode_writes(0x2) && openmode_writes(0x8) && openmode_writes(0x10));
    }

    #[test]
    fn under_a_root_by_whole_names() {
        assert!(under(r"C:\GAME", r"C:\GAME"));
        assert!(under(r"C:\GAME\DATA\A.RPF", r"C:\GAME"));
        assert!(!under(r"C:\GAME2\A.RPF", r"C:\GAME"));
        assert!(!under(r"C:\GAM", r"C:\GAME"));
        assert!(under(r"C:\ANY", r"C:\"));
    }

    /// Against a real folder: writes into it are refused (named through any
    /// spelling of its path), reads and other folders are not, and a mount
    /// inside it stays writable.
    #[test]
    fn the_package_refuses_writes_and_keeps_reads() {
        let base = std::env::temp_dir().join(format!("palmline-readonly-{}", std::process::id()));
        let root = base.join("Package");
        let inside = root.join("data");
        let island = root.join("palmline-data");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&island).unwrap();
        std::fs::write(inside.join("a.rpf"), b"x").unwrap();
        let sibling = base.join("Package2");
        std::fs::create_dir_all(&sibling).unwrap();
        protect_root(&root);
        super::super::mount_at('O', &island);

        let s = |p: &Path| w(&p.to_string_lossy());
        assert!(protected(&s(&root)));
        assert!(protected(&s(&inside.join("a.rpf"))));
        assert!(protected(&s(&inside.join("new.bin"))));
        assert!(protected(&w(&inside.join("a.rpf").to_string_lossy().to_lowercase())), "case");
        assert!(protected(&w(&format!("{}\\..\\data\\a.rpf", inside.display()))), "dot-dot");
        assert!(protected(&w(&format!("{}/a.rpf", inside.display().to_string().replace('\\', "/")))), "slashes");
        assert!(!protected(&s(&sibling.join("a.rpf"))), "a folder whose name starts the same");
        assert!(!protected(&s(&base.join("b.bin"))));
        assert!(!protected(&s(&island.join("save.bin"))), "a mount inside the package is writable");

        const GENERIC_WRITE: u32 = 0x4000_0000;
        const OPEN_EXISTING: u32 = 3;
        let file = s(&inside.join("a.rpf"));
        let missing = s(&inside.join("new.bin"));
        assert!(refuses_open(&file, GENERIC_WRITE, OPEN_EXISTING, 0));
        assert!(!refuses_open(&file, GENERIC_READ, OPEN_EXISTING, 0));
        assert!(!refuses_open(&file, GENERIC_READ, OPEN_ALWAYS, 0), "opens what is there");
        assert!(refuses_open(&missing, GENERIC_READ, OPEN_ALWAYS, 0), "would make a file");
        assert!(!refuses_open(&s(&sibling.join("a.rpf")), GENERIC_WRITE, 2, 0));
        assert_eq!(read_access(&file, MAXIMUM_ALLOWED), GENERIC_READ);
        assert_eq!(read_access(&s(&sibling.join("a.rpf")), MAXIMUM_ALLOWED), MAXIMUM_ALLOWED);
        assert_eq!(read_access(&file, GENERIC_READ), GENERIC_READ);

        // Through the title's calls.
        use super::super::{CreateDirectoryW, CreateFileW, DeleteFileW, MoveFileExW};
        let invalid = -1isize as *mut std::ffi::c_void;
        let null = std::ptr::null();
        let opened = CreateFileW(file.as_ptr(), GENERIC_WRITE, 0, null, OPEN_EXISTING, 0, std::ptr::null_mut());
        assert_eq!(opened, invalid);
        // SAFETY: no arguments.
        assert_eq!(unsafe { windows_sys::Win32::Foundation::GetLastError() }, ERROR_ACCESS_DENIED);
        let read = CreateFileW(file.as_ptr(), GENERIC_READ, 1, null, OPEN_EXISTING, 0, std::ptr::null_mut());
        assert_ne!(read, invalid);
        // SAFETY: a handle opened above.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(read) };
        assert_eq!(DeleteFileW(file.as_ptr()), 0);
        assert!(inside.join("a.rpf").exists());
        assert_eq!(MoveFileExW(file.as_ptr(), missing.as_ptr(), 0), 0);
        assert_eq!(MoveFileExW(s(&sibling.join("c.bin")).as_ptr(), missing.as_ptr(), 0), 0, "moving into it");
        assert_eq!(CreateDirectoryW(s(&inside.join("sub")).as_ptr(), null), 0);
        assert!(!inside.join("sub").exists());
        // The drive's own spelling of a path in it is the same path.
        super::super::mount_at('P', &root);
        let through_drive = w(r"P:\data\a.rpf");
        assert_eq!(DeleteFileW(through_drive.as_ptr()), 0);
        assert!(inside.join("a.rpf").exists());
        // A mount inside the package takes writes.
        let save = s(&island.join("save.bin"));
        let made = CreateFileW(save.as_ptr(), GENERIC_WRITE, 0, null, 2, 0, std::ptr::null_mut());
        assert_ne!(made, invalid);
        // SAFETY: a handle opened above.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(made) };

        // (No other test protects a folder.)
        ROOTS.write().unwrap().clear();
        ON.store(false, Ordering::Release);
        let _ = std::fs::remove_dir_all(&base);
    }
}
