//! The crash dump written from a second process.
//!
//! `MiniDumpWriteDump` called on its own process stops the process's other
//! threads while it reads them and takes the process's locks (the loader's,
//! the process heap's) as it goes. When a stopped thread holds one, the dump
//! never ends and nothing is resumed: the game stays frozen, not responding,
//! with an empty `crash-<process>.dmp`, and a crash looks like a hang.
//!
//! So the crashing thread starts this program once more, hidden and with no
//! handles inherited (`palmline crash-dump pid= thread= pointers= code= out=`,
//! [`crash_dump_helper`], dispatched in `main` before anything else), and
//! waits for it. The helper opens the crashed process, reads the exception
//! through pointers into it ([`Handed`], a copy that is never freed or
//! written again) and writes the dump with the same flags, to the same file,
//! as the process did. Its file is deleted when it closes unless the dump
//! was written, so a helper that fails or is ended leaves no half file.
//! Past [`LIMIT_MS`] the helper ends the crashed process with its exception's
//! code (its threads may be the ones the unfinished dump keeps stopped), and
//! then itself. It serves only the process that started it, running the
//! same program, and writes only that process's `crash-<pid>.dmp`.
//!
//! `PALMLINE_CRASH_DUMP_INSIDE=1`, Wine, or a helper that does not start
//! keep the dump inside the process, as before.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_TIMEOUT, GetLastError, HANDLE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, EXCEPTION_POINTERS, EXCEPTION_RECORD, MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE, MiniDumpNormal,
    MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules, MiniDumpWriteDump,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetExitCodeProcess,
    OpenProcess, PROCESS_DUP_HANDLE, PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION,
    PROCESS_TERMINATE, PROCESS_VM_READ, QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};

/// The helper's subcommand: `palmline crash-dump <words>`.
pub const CRASH_DUMP_SUBCOMMAND: &str = "crash-dump";

/// What the dump holds: every thread's stack and the loaded modules, no heap.
pub(crate) const FLAGS: MINIDUMP_TYPE = MiniDumpNormal | MiniDumpWithThreadInfo | MiniDumpWithUnloadedModules;

/// How long the helper's dump may take before it ends the crashed process.
const LIMIT_MS: u32 = 120_000;

/// How much longer than [`LIMIT_MS`] the crashing thread waits for the helper.
const SLACK_MS: u32 = 30_000;

/// The `CONTEXT_XSTATE` bit of `ContextFlags`: the copy has no extended area.
const CONTEXT_XSTATE_BIT: u32 = 0x40;

/// Whether the dump is written inside the process: `PALMLINE_CRASH_DUMP_INSIDE=1`, or Wine.
pub(crate) fn inside() -> bool {
    palmline_core::switch::on("PALMLINE_CRASH_DUMP_INSIDE") || palmline_core::wine::on_wine()
}

/// What the helper reads out of the crashed process: the exception's pair of
/// pointers and the two records they point at, copies of the faulting
/// thread's (the primary record, no nested ones; the fixed-size context, no
/// extended area). Never freed and never written again once handed over, so
/// what the helper reads stays the exception whenever the faulting thread's
/// wait ends.
#[repr(C)]
pub(crate) struct Handed {
    pointers: EXCEPTION_POINTERS,
    record: EXCEPTION_RECORD,
    context: CONTEXT,
}

/// The one [`Handed`] of a run (a dump is written once).
struct Slot(std::cell::UnsafeCell<std::mem::MaybeUninit<Handed>>);

// SAFETY: written once, by the one thread that writes the dump, before the
// helper that reads it is started; never written again.
unsafe impl Sync for Slot {}

static HANDED: Slot = Slot(std::cell::UnsafeCell::new(std::mem::MaybeUninit::uninit()));

/// Copies the exception at `info` into `slot`; the address of the copy's
/// pointers, or 0 when `info` names no record or no context.
///
/// # Safety
/// `info` is null or points at the exception being dispatched.
pub(crate) unsafe fn hand_over(slot: &mut std::mem::MaybeUninit<Handed>, info: *const EXCEPTION_POINTERS) -> usize {
    // SAFETY: as the caller says.
    let Some(info) = (unsafe { info.as_ref() }) else { return 0 };
    if info.ExceptionRecord.is_null() || info.ContextRecord.is_null() {
        return 0;
    }
    // SAFETY: both point at the exception's records.
    let (mut record, mut context) = unsafe { (*info.ExceptionRecord, *info.ContextRecord) };
    record.ExceptionRecord = std::ptr::null_mut();
    context.ContextFlags &= !CONTEXT_XSTATE_BIT;
    let handed = slot.write(Handed {
        pointers: EXCEPTION_POINTERS { ExceptionRecord: std::ptr::null_mut(), ContextRecord: std::ptr::null_mut() },
        record,
        context,
    });
    // Only once it is where it stays: it points into itself.
    handed.pointers = EXCEPTION_POINTERS {
        ExceptionRecord: &raw mut handed.record,
        ContextRecord: &raw mut handed.context,
    };
    &raw const handed.pointers as usize
}

/// How the helper's dump ended, for the crash log.
pub(crate) enum Outside {
    /// Written, at the path given.
    Written,
    /// The helper did not start: the dump is the process's to write.
    NotStarted(String),
    /// The helper started and wrote none (or none known whole): why.
    Failed(String),
}

/// Has a helper process write the dump of the exception at `info` into
/// `path` (`crash-<this process>.dmp`) and waits for it, at most
/// [`LIMIT_MS`] and [`SLACK_MS`]. Once a run.
///
/// # Safety
/// `info` is null or points at the exception being dispatched; called once.
pub(crate) unsafe fn from_helper(info: *const EXCEPTION_POINTERS, path: &Path) -> Outside {
    use std::os::windows::ffi::OsStrExt;
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return Outside::NotStarted(format!("this program's path: {e}")),
    };
    // SAFETY: the one slot, written once (the caller is called once), before
    // the helper that reads it starts; as the caller says of `info`.
    let pointers = unsafe { hand_over(&mut *HANDED.0.get(), info) };
    // SAFETY: as the caller says of `info`, and its record is the exception's.
    let code = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) }.map_or(0, |r| r.ExceptionCode as u32);
    // SAFETY: no arguments.
    let (pid, thread) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    let program: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut line: Vec<u16> =
        OsString::from(command_line(&exe, pid, thread, pointers, code, path)).encode_wide().chain([0]).collect();
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    // SAFETY: plain data, for which all zeros is a value.
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: NUL-terminated program and a writable NUL-terminated command
    // line; no handles inherited, no window.
    let ok = unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &raw const startup,
            &raw mut started,
        )
    } != 0;
    if !ok {
        return Outside::NotStarted(format!("Windows error {}", last_error()));
    }
    // SAFETY: the handles just made, each closed once.
    unsafe { CloseHandle(started.hThread) };
    let helper = Owned(started.hProcess);
    // SAFETY: the helper's process handle.
    let waited = unsafe { WaitForSingleObject(helper.0, LIMIT_MS + SLACK_MS) };
    if waited != WAIT_OBJECT_0 {
        return Outside::Failed(format!(
            "the helper process did not end within {} s (wait {waited:#x}); {} is deleted if it is not whole",
            (LIMIT_MS + SLACK_MS) / 1000,
            path.display()
        ));
    }
    let mut exit = 0;
    // SAFETY: the helper's process handle, ended.
    if unsafe { GetExitCodeProcess(helper.0, &mut exit) } == 0 {
        return Outside::Failed(format!("the helper's exit code could not be read (Windows error {})", last_error()));
    }
    settle(exit, std::fs::metadata(path).map(|m| m.len()), path)
}

/// What the crash log says of a helper that ended with `exit`, its file's
/// size `size` (the helper deletes a file it did not write whole).
fn settle(exit: u32, size: std::io::Result<u64>, path: &Path) -> Outside {
    match (exit, size) {
        (0, Ok(n)) if n > 0 => Outside::Written,
        (0, Ok(_)) => {
            let _ = std::fs::remove_file(path);
            Outside::Failed("the helper process wrote an empty file".to_owned())
        }
        (0, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            Outside::Failed("the helper process ended without a file".to_owned())
        }
        (0, Err(e)) => Outside::Failed(format!("{} is kept, but its size could not be read: {e}", path.display())),
        (code, _) => Outside::Failed(format!("the helper process ended with code {code}")),
    }
}

/// `arg` as one word of a Windows command line, as the C runtime and Rust's
/// `std::env::args` read it back.
fn quote(arg: &str, out: &mut String) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0B', '"']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
}

/// The helper's command line.
fn command_line(exe: &Path, pid: u32, thread: u32, pointers: usize, code: u32, out: &Path) -> String {
    let mut line = String::new();
    quote(&exe.to_string_lossy(), &mut line);
    line.push(' ');
    line.push_str(CRASH_DUMP_SUBCOMMAND);
    line.push_str(&format!(" pid={pid} thread={thread} pointers={pointers:#x} code={code:#x} "));
    quote(&format!("out={}", out.display()), &mut line);
    line
}

/// What a crashed process asks of the helper.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    pid: u32,
    thread: u32,
    /// The exception's pointers in the crashed process ([`Handed`]), or 0.
    pointers: usize,
    /// The exception's code, the crashed process's exit code past the limit.
    code: u32,
    out: PathBuf,
}

/// The helper's words, each `name=value` once; numbers decimal or `0x` hex.
fn parse_request(words: &[OsString]) -> Result<Request, String> {
    fn number(value: &str) -> Option<u64> {
        match value.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).ok(),
            None => value.parse().ok(),
        }
    }
    let (mut pid, mut thread, mut pointers, mut code, mut out) = (None, None, None, None, None);
    for word in words {
        let word = word.to_str().ok_or("a word that is not Unicode")?;
        let (name, value) = word.split_once('=').ok_or_else(|| format!("{word:?}: no name=value"))?;
        let bad = || format!("{word:?}: not a number");
        let slot_taken = match name {
            "pid" => pid.replace(u32::try_from(number(value).ok_or_else(bad)?).map_err(|_| bad())?).is_some(),
            "thread" => thread.replace(u32::try_from(number(value).ok_or_else(bad)?).map_err(|_| bad())?).is_some(),
            "pointers" => {
                pointers.replace(usize::try_from(number(value).ok_or_else(bad)?).map_err(|_| bad())?).is_some()
            }
            "code" => code.replace(u32::try_from(number(value).ok_or_else(bad)?).map_err(|_| bad())?).is_some(),
            "out" => out.replace(PathBuf::from(value)).is_some(),
            _ => return Err(format!("{word:?}: unknown")),
        };
        if slot_taken {
            return Err(format!("{name}= given twice"));
        }
    }
    Ok(Request {
        pid: pid.ok_or("no pid=")?,
        thread: thread.ok_or("no thread=")?,
        pointers: pointers.unwrap_or(0),
        code: code.unwrap_or(0),
        out: out.ok_or("no out=")?,
    })
}

/// `palmline crash-dump <words>`: writes the dump a crashing palmline asks
/// for (the module's documentation); 0, or the Windows error, as the exit code.
pub fn crash_dump_helper(words: &[OsString]) -> i32 {
    match parse_request(words) {
        // SAFETY: a request as the crashed process wrote it; `serve` checks
        // whose it is before it reads anything.
        Ok(request) => unsafe { serve(&request) as i32 },
        Err(why) => {
            eprintln!("palmline {CRASH_DUMP_SUBCOMMAND}: {why}");
            ERROR_INVALID_PARAMETER as i32
        }
    }
}

/// A uniquely owned Windows handle, closed when its owner is dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this wrapper uniquely owns the handle.
            unsafe { CloseHandle(self.0) };
        }
    }
}

// SAFETY: Windows handles may be used from any thread.
unsafe impl Send for Owned {}

/// The id of the process that started this one.
fn parent() -> Option<u32> {
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::System::Threading::PROCESS_BASIC_INFORMATION;
    // SAFETY: plain data, for which all zeros is a value.
    let mut info: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let mut len = 0;
    // SAFETY: this process's pseudo handle and a buffer of the size passed.
    let status = unsafe {
        NtQueryInformationProcess(
            GetCurrentProcess(),
            ProcessBasicInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            &mut len,
        )
    };
    (status >= 0).then_some(info.InheritedFromUniqueProcessId as u32)
}

/// Whether `request` is one to serve: it names the process that started
/// this one (`parent`), not this one, and the dump file of that process.
fn whose(request: &Request, own: u32, parent: Option<u32>) -> Result<(), u32> {
    if request.pid == own || parent != Some(request.pid) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let name = request.out.file_name().and_then(|n| n.to_str());
    if name != Some(format!("crash-{}.dmp", request.pid).as_str()) {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(())
}

/// Writes the dump `request` asks for; 0 or the Windows error.
///
/// # Safety
/// `request.pointers` is 0 or, in the process `request.pid` once it is
/// checked to be the one that started this one, the address of an
/// exception's pointers (they are read from there, not here).
unsafe fn serve(request: &Request) -> u32 {
    // SAFETY: no arguments.
    if let Err(e) = whose(request, unsafe { GetCurrentProcessId() }, parent()) {
        return e;
    }
    // SAFETY: a process id; null on failure.
    let process = Owned(unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE | PROCESS_TERMINATE,
            0,
            request.pid,
        )
    });
    if process.0.is_null() {
        return last_error().max(1);
    }
    // The same program: it reads and may end that process, which must not be
    // just any. Both paths as the system gives them for a process.
    // SAFETY: a handle with PROCESS_QUERY_INFORMATION, and our own.
    let (theirs, ours) = unsafe { (image_path(process.0), image_path(GetCurrentProcess())) };
    if !same_program(theirs.as_deref(), ours.as_deref()) {
        return ERROR_ACCESS_DENIED;
    }
    // SAFETY: as the caller says.
    unsafe { write_dump_of(&process, request) }
}

/// Writes the dump of `process` (`request.pid`) into `request.out`, under
/// the deadline ([`LIMIT_MS`]); 0 or the Windows error. The file is deleted
/// as it is closed unless the dump was written.
///
/// # Safety
/// `process` is a handle on `request.pid` with the access `serve` opens it
/// with; `request.pointers` is 0 or the address of an exception's pointers there.
unsafe fn write_dump_of(process: &Owned, request: &Request) -> u32 {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_WRITE};
    let file = match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .access_mode(FILE_GENERIC_WRITE | DELETE)
        .open(&request.out)
    {
        Ok(file) => file,
        Err(e) => return e.raw_os_error().map_or(1, |e| (e as u32).max(1)),
    };
    // Deleted as it is closed, also when this process is ended, until the dump is written.
    if let Err(e) = delete_on_close(&file, true) {
        return e;
    }
    // The deadline: past it, the crashed process is ended with its exception's
    // code (the end it was on its way to), and so is this one. Its threads may
    // be stopped by the dump that is not ending, and then nothing but this can
    // end it. So with no way to end it, no dump is started.
    let mut stop = std::ptr::null_mut();
    // SAFETY: our handle, copied for ending only.
    let ok = unsafe {
        let us = GetCurrentProcess();
        DuplicateHandle(us, process.0, us, &mut stop, PROCESS_TERMINATE, 0, 0)
    } != 0;
    if !ok {
        return last_error().max(1);
    }
    let stop = Owned(stop);
    let code = request.code;
    let (written, dump) = std::sync::mpsc::channel::<()>();
    let deadline = std::thread::Builder::new().name("palmline-dump-deadline".into()).spawn(move || {
        let stop = stop;
        if matches!(dump.recv_timeout(std::time::Duration::from_millis(LIMIT_MS.into())), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
            // SAFETY: our own handle; then this process.
            unsafe {
                TerminateProcess(stop.0, code);
                TerminateProcess(GetCurrentProcess(), ERROR_TIMEOUT);
            }
        }
    });
    if let Err(e) = deadline {
        return e.raw_os_error().map_or(1, |e| (e as u32).max(1));
    }
    let exception = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: request.thread,
        ExceptionPointers: request.pointers as *mut EXCEPTION_POINTERS,
        // The pointers are the crashed process's, read from there.
        ClientPointers: 1,
    };
    // SAFETY: a handle with the access the function asks for, a file open for
    // writing, and the exception's pointers in the dumped process, which the
    // caller vouches for.
    let ok = unsafe {
        MiniDumpWriteDump(
            process.0,
            request.pid,
            file.as_raw_handle(),
            FLAGS,
            if request.pointers == 0 { std::ptr::null() } else { &raw const exception },
            std::ptr::null(),
            std::ptr::null(),
        )
    } != 0;
    let error = last_error();
    // The dump ended: the deadline stands down.
    drop(written);
    if !ok {
        return error.max(1);
    }
    if let Err(e) = delete_on_close(&file, false) {
        return e;
    }
    0
}

/// Marks `file` to be deleted when its last handle closes, or not.
fn delete_on_close(file: &std::fs::File, delete: bool) -> Result<(), u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle};
    let info = FILE_DISPOSITION_INFO { DeleteFile: delete };
    // SAFETY: an open file with DELETE access and a record of the size passed.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
    } != 0;
    if ok { Ok(()) } else { Err(last_error().max(1)) }
}

/// The full path of `process`'s program.
///
/// # Safety
/// `process` has `PROCESS_QUERY_INFORMATION` (or the limited form).
unsafe fn image_path(process: HANDLE) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = vec![0u16; 32 * 1024];
    let mut len = buf.len() as u32;
    // SAFETY: a buffer of `len` units, its length passed in and out.
    let ok = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) } != 0;
    (ok && len > 0).then(|| PathBuf::from(OsString::from_wide(&buf[..(len as usize).min(buf.len())])))
}

/// Whether two programs' full paths name the same file, ignoring case; an
/// unknown path is never the same.
fn same_program(theirs: Option<&Path>, ours: Option<&Path>) -> bool {
    match (theirs.and_then(Path::to_str), ours.and_then(Path::to_str)) {
        (Some(a), Some(b)) => !a.is_empty() && a.to_lowercase() == b.to_lowercase(),
        _ => false,
    }
}

/// The calling thread's last Windows error.
fn last_error() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetLastError() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &[&str]) -> Vec<OsString> {
        line.iter().map(OsString::from).collect()
    }

    /// The words a crashing process writes are read back, each once.
    #[test]
    fn the_request_is_read_from_its_words() {
        let got = parse_request(&words(&["pid=4892", "thread=0x1c", "pointers=0x7ff6a0001000", "code=0xc0000005", r"out=E:\data\crash-4892.dmp"]));
        assert_eq!(
            got,
            Ok(Request {
                pid: 4892,
                thread: 28,
                pointers: 0x7ff6_a000_1000,
                code: 0xC000_0005,
                out: PathBuf::from(r"E:\data\crash-4892.dmp"),
            })
        );
        assert!(parse_request(&words(&["pid=1", "pid=2", "thread=3", "out=x"])).is_err(), "twice");
        assert!(parse_request(&words(&["pid=1", "thread=3"])).is_err(), "no out=");
        assert!(parse_request(&words(&["pid=1", "thread=3", "out=x", "kind=full"])).is_err(), "unknown");
        assert!(parse_request(&words(&["pid=-1", "thread=3", "out=x"])).is_err(), "no number");
        assert!(parse_request(&words(&["pid=0x100000000", "thread=3", "out=x"])).is_err(), "past u32");
    }

    /// The command line quotes the program and the file as the C runtime reads them.
    #[test]
    fn the_command_line_quotes_paths_with_spaces() {
        let line = command_line(Path::new(r"E:\Games\VI run\palmline.exe"), 7, 8, 0x10, 0x8000_0003, Path::new(r"E:\a b\crash-7.dmp"));
        assert_eq!(
            line,
            r#""E:\Games\VI run\palmline.exe" crash-dump pid=7 thread=8 pointers=0x10 code=0x80000003 "out=E:\a b\crash-7.dmp""#
        );
        let mut q = String::new();
        quote(r#"a\"b\"#, &mut q);
        assert_eq!(q, r#""a\\\"b\\""#);
        let mut plain = String::new();
        quote(r"C:\x\y.exe", &mut plain);
        assert_eq!(plain, r"C:\x\y.exe");
    }

    /// The helper serves only the process that started it, and only its dump file.
    #[test]
    fn the_helper_serves_only_its_parent() {
        let request = |pid: u32, out: &str| Request { pid, thread: 1, pointers: 0, code: 0, out: PathBuf::from(out) };
        assert_eq!(whose(&request(10, r"E:\x\crash-10.dmp"), 20, Some(10)), Ok(()));
        assert_eq!(whose(&request(20, r"E:\x\crash-20.dmp"), 20, Some(20)), Err(ERROR_ACCESS_DENIED), "itself");
        assert_eq!(whose(&request(10, r"E:\x\crash-10.dmp"), 20, Some(11)), Err(ERROR_ACCESS_DENIED), "not its parent");
        assert_eq!(whose(&request(10, r"E:\x\crash-10.dmp"), 20, None), Err(ERROR_ACCESS_DENIED));
        assert_eq!(whose(&request(10, r"E:\x\crash-11.dmp"), 20, Some(10)), Err(ERROR_ACCESS_DENIED), "another file");
        assert_eq!(whose(&request(10, r"E:\x\notes.txt"), 20, Some(10)), Err(ERROR_ACCESS_DENIED));
        // A request by hand from this test, for a process that is not its parent.
        // SAFETY: refused before anything is opened.
        assert_eq!(unsafe { serve(&request(4, r"E:\x\crash-4.dmp")) }, ERROR_ACCESS_DENIED);
    }

    #[test]
    fn programs_are_the_same_by_their_paths_case_ignored() {
        let a = Path::new(r"E:\VI\Palmline.exe");
        assert!(same_program(Some(a), Some(Path::new(r"e:\vi\palmline.EXE"))));
        assert!(!same_program(Some(a), Some(Path::new(r"E:\VI\other.exe"))));
        assert!(!same_program(None, Some(a)));
        assert!(!same_program(Some(Path::new("")), Some(Path::new(""))));
    }

    /// The copy the helper reads points into itself, holds the primary record
    /// and the context, and nothing of the faulting thread's.
    #[test]
    fn the_handed_exception_is_a_copy_of_its_own() {
        // SAFETY: plain data, for which all zeros is a value.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = 0xC000_0005_u32 as i32;
        let mut nested = record;
        record.ExceptionRecord = &raw mut nested;
        // SAFETY: as above.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        context.ContextFlags = 0x0010_0047;
        context.Rip = 0x1234;
        let info = EXCEPTION_POINTERS { ExceptionRecord: &raw mut record, ContextRecord: &raw mut context };
        let mut slot = Box::new(std::mem::MaybeUninit::<Handed>::uninit());
        // SAFETY: a whole exception.
        let at = unsafe { hand_over(&mut slot, &raw const info) };
        // The faulting thread's records change: the copy does not.
        // SAFETY: the records just copied, still alive.
        unsafe {
            (*info.ExceptionRecord).ExceptionCode = 0;
            (*info.ContextRecord).Rip = 0;
        }
        // SAFETY: just written.
        let handed = unsafe { slot.assume_init_ref() };
        assert_eq!(at, &raw const handed.pointers as usize);
        assert_eq!(handed.pointers.ExceptionRecord.cast_const(), &raw const handed.record);
        assert_eq!(handed.pointers.ContextRecord.cast_const(), &raw const handed.context);
        assert_eq!(handed.record.ExceptionCode as u32, 0xC000_0005);
        assert!(handed.record.ExceptionRecord.is_null(), "no nested record");
        assert_eq!(handed.context.Rip, 0x1234);
        assert_eq!(handed.context.ContextFlags, 0x0010_0007, "no extended area");
        // SAFETY: null, and pointers without records.
        assert_eq!(unsafe { hand_over(&mut slot, std::ptr::null()) }, 0);
        let empty = EXCEPTION_POINTERS { ExceptionRecord: std::ptr::null_mut(), ContextRecord: &raw mut context };
        // SAFETY: as above.
        assert_eq!(unsafe { hand_over(&mut slot, &raw const empty) }, 0);
    }

    /// What the crash log says for each way a helper ends.
    #[test]
    fn a_dump_is_written_only_with_exit_code_0_and_bytes() {
        let dir = std::env::current_exe().unwrap().parent().unwrap().join(format!("dump-settle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("crash-1.dmp");
        assert!(matches!(settle(0, Ok(10), &path), Outside::Written));
        std::fs::write(&path, b"").unwrap();
        assert!(matches!(settle(0, Ok(0), &path), Outside::Failed(_)));
        assert!(!path.exists(), "an empty file goes");
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(matches!(settle(0, Err(missing), &path), Outside::Failed(_)));
        std::fs::write(&path, b"x").unwrap();
        let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(matches!(settle(0, Err(other), &path), Outside::Failed(s) if s.contains("kept")));
        assert!(path.exists(), "a file whose size could not be read is kept");
        assert!(matches!(settle(5, Ok(10), &path), Outside::Failed(s) if s.contains("code 5")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The helper's own writing, from outside: a dump of another process (an
    /// idle child, not the game) into a file that is kept only when written.
    #[test]
    fn a_dump_of_another_process_is_written_from_outside() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("an idle child");
        let dir = std::env::current_exe().unwrap().parent().unwrap().join(format!("dump-outside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join(format!("crash-{}.dmp", child.id()));
        // SAFETY: a process id; null on failure.
        let process = Owned(unsafe {
            OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE | PROCESS_TERMINATE, 0, child.id())
        });
        assert!(!process.0.is_null());
        let request = Request { pid: child.id(), thread: 0, pointers: 0, code: 0, out: out.clone() };
        // SAFETY: the child's handle, no exception.
        let written = unsafe { write_dump_of(&process, &request) };
        let size = std::fs::metadata(&out).map(|m| m.len());
        // A file that cannot be written: kept nowhere, the error said.
        let blocked = Request { out: dir.join("no-such-folder").join("crash-1.dmp"), ..request };
        // SAFETY: as above.
        let refused = unsafe { write_dump_of(&process, &blocked) };
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(written, 0);
        assert!(size.unwrap() > 0, "the dump is kept");
        assert_ne!(refused, 0);
    }
}
