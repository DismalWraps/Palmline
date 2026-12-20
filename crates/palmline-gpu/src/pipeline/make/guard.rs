//! The driver's compiler crashes caught on the workers, the workers
//! replaced, and the warm-bad list of pipelines it crashed or hung on.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Pending;
use super::claims::{BUSY, WORKERS, making_now};
use super::hold::finished;
use super::waits::made_one;
use super::workers::spawn_worker;

/// Compiler crashes and hangs recorded by the runtime guard, one per line
/// (`warm-bad.txt` beside the pipeline blobs). Ported from RedHex's
/// `pipeline/known.rs`, from eikkapine/jaxe amd 09023980: recorded entries
/// use `<key> fp=<fingerprint> ...` so older binaries still see the key in
/// column one while translator updates retry them automatically; bare
/// `<key> ...` lines remain compatible and `#` begins a comment.
pub(crate) const WARM_BAD_FILE: &str = "warm-bad.txt";

/// Pipelines not made for being on the warm-bad list: the driver's compiler
/// crashed on them before.
pub(super) static SKIPPED_BAD: AtomicU64 = AtomicU64::new(0);

/// Workers the driver's compiler crashed under and `lost` replaced.
pub(super) static GUARD_CAUGHT: AtomicU64 = AtomicU64::new(0);

/// The keys of the pipelines the driver's compiler crashed or hung on.
/// Loaded on first use; `PALMLINE_WARM_BAD=0` leaves the file unread.
static BAD_KEYS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Whether `warm-bad.txt` is ignored (`PALMLINE_WARM_BAD=0`, or another off
/// word of [`palmline_core::switch`]; an empty or other value keeps it read).
fn warm_bad_disabled() -> bool {
    palmline_core::switch::asked("PALMLINE_WARM_BAD") == Some(false)
}

/// Whether the host GPU is an AMD card (read-only use of the existing host
/// detector; `host.rs` is untouched by this lane).
pub(super) fn amd_host() -> bool {
    static AMD: OnceLock<bool> = OnceLock::new();
    *AMD.get_or_init(|| crate::host::host().is_some_and(|h| h.is_amd()))
}

/// What a warm-bad entry depends on besides the title: the translator with
/// its settings, the crate build, the host vendor and its driver's version.
/// A translator or driver update retries guarded pipelines automatically;
/// bare-key lines apply regardless.
pub(super) fn warm_fingerprint() -> String {
    let mut h = blake3::Hasher::new();
    for source in palmline_shader::sources() {
        h.update(&(source.len() as u64).to_le_bytes());
        h.update(source.as_bytes());
    }
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update(&[u8::from(amd_host())]);
    h.update(&driver_version().to_le_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

/// The host adapter's user-mode driver version (DXGI's
/// `CheckInterfaceSupport`), 0 when it is not told.
fn driver_version() -> i64 {
    static VERSION: OnceLock<i64> = OnceLock::new();
    *VERSION.get_or_init(|| {
        use windows::Win32::Graphics::Dxgi::*;
        use windows::core::Interface;
        let Some(host) = crate::host::host() else {
            return 0;
        };
        // SAFETY: plain factory and adapter queries for a live device.
        unsafe {
            CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter1>(host.device.GetAdapterLuid()))
                .and_then(|adapter| adapter.CheckInterfaceSupport(&IDXGIDevice::IID))
                .unwrap_or(0)
        }
    })
}

pub(super) fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Formats a `warm-bad.txt` entry with the pipeline key in column one (so
/// older binaries still quarantine the key) and a tagged fingerprint so
/// translator updates retry it automatically.
pub(super) fn format_bad_entry(key: &str, fingerprint: &str, reason: &str) -> String {
    if reason.is_empty() {
        format!("{key} fp={fingerprint}")
    } else {
        format!("{key} fp={fingerprint} {reason}")
    }
}

/// Pipeline keys from `warm-bad.txt` that apply to `fingerprint`.
///
/// Blank lines and `#` comments are ignored. Entries tagged with a
/// fingerprint (`<key> fp=<16-hex-fingerprint> ...`, or
/// `<16-hex-fingerprint> <32-hex-key> ...`) apply only when their
/// fingerprint matches `fingerprint`, so a translator update
/// automatically retries them. Legacy or manually added bare-key lines
/// (`<key> ...`) continue to apply regardless of fingerprint.
pub(super) fn parse_bad_keys(text: &str, fingerprint: &str) -> HashSet<String> {
    let mut keys = HashSet::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if let Some(second) = parts.next() {
            if let Some(fp) = second.strip_prefix("fp=")
                && is_hex(fp, 16)
            {
                if fp == fingerprint {
                    keys.insert(first.to_owned());
                }
                continue;
            }
            if is_hex(first, 16) && is_hex(second, 32) {
                if first == fingerprint {
                    keys.insert(second.to_owned());
                }
                continue;
            }
        }
        keys.insert(first.to_owned());
    }
    keys
}

/// A first crash of `key`'s pipeline under `fingerprint`: a comment line, so
/// it leaves nothing out by itself ([`parse_bad_keys`] and older builds skip
/// `#` lines).
pub(super) fn strike_line(key: &str, fingerprint: &str, shaders: &str) -> String {
    format!("# strike {key} fp={fingerprint} ended the compiler once: {shaders}")
}

/// Whether `listed` holds a strike for `key` under `fingerprint`.
pub(super) fn has_strike(listed: &str, key: &str, fingerprint: &str) -> bool {
    let tag = format!("fp={fingerprint}");
    listed.lines().any(|line| {
        let mut parts = line.trim_start().strip_prefix("# strike ").into_iter().flat_map(str::split_whitespace);
        parts.next() == Some(key) && parts.next() == Some(tag.as_str())
    })
}

/// Appends `line` to the list at `path` as a line of its own, in one write.
/// A run that ended while it wrote (the guard notes a crash of the driver's
/// compiler, and the process may go down soon after) can leave the last line
/// without its end. The next line written would be joined onto it, and
/// joined onto a strike, which is a comment, an entry would be no entry: the
/// pipeline that crashed twice would be made again in every later run.
pub(super) fn append_line(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut file = std::fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    let mut last = *b"\n";
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    let before = if last == *b"\n" { "" } else { "\n" };
    // One write for the line and its end, so a cut can only shorten the
    // last line, never split an entry from the end it needs.
    file.write_all(format!("{before}{line}\n").as_bytes())
}

fn bad_keys<R>(f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
    let mut keys = BAD_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let keys = keys.get_or_insert_with(|| {
        if warm_bad_disabled() {
            return Default::default();
        }
        let listed = crate::pipeline::blobs::dir()
            .and_then(|d| std::fs::read_to_string(d.join(WARM_BAD_FILE)).ok())
            .unwrap_or_default();
        if listed.is_empty() {
            return Default::default();
        }
        parse_bad_keys(&listed, &warm_fingerprint())
    });
    f(keys)
}

pub(super) fn is_bad_key(key: &str) -> bool {
    bad_keys(|keys| keys.contains(key))
}

/// Whether the driver's compiler crashes are caught (on x86_64 only): unless
/// `PALMLINE_COMPILER_GUARD=0` says otherwise, on every card maker's (the
/// crashes seen were AMD's Windows driver's, `amdxc64.dll`, and Intel's).
pub(super) fn guard_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    // The handler tells the driver's faults by the faulting instruction's
    // address, which it reads on x86_64 only.
    *ON.get_or_init(|| {
        guard_for(
            palmline_core::switch::asked("PALMLINE_COMPILER_GUARD"),
            cfg!(target_arch = "x86_64"),
        )
    })
}

/// [`guard_on`]'s rule: on x86_64 (`x86_64`) as `asked` says, on when unset;
/// never elsewhere.
pub(super) fn guard_for(asked: Option<bool>, x86_64: bool) -> bool {
    x86_64 && asked.unwrap_or(true)
}

/// Worker threads that can be told apart by the guard, over the run.
const MAX_SLOTS: usize = 128;

/// Per worker slot: its compile crashed (set in the handler), how and where.
static CRASHED: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];

static FAULT_ACCESS: [AtomicUsize; MAX_SLOTS] = [const { AtomicUsize::new(0) }; MAX_SLOTS];

static FAULT_ADDR: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];

static FAULT_RIP: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];

pub(super) static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);

/// The event the handler signals (a Win32 handle).
static CRASH_EVENT: AtomicUsize = AtomicUsize::new(0);

/// What each slot's worker is making. Never locked by the handler.
static ACTIVE_JOBS: Mutex<Vec<Option<Arc<Pending>>>> = Mutex::new(Vec::new());

thread_local! {
    /// This worker's slot (`usize::MAX`: none).
    pub(super) static WORKER_SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// Whether this thread is inside the compile of a pipeline.
    static COMPILING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A worker's compile of `p`: noted for the guard while it lasts.
pub(super) struct Compile {
    pub(super) slot: usize,
}

impl Compile {
    pub(super) fn begin(slot: usize, p: &Arc<Pending>) -> Compile {
        if slot < MAX_SLOTS && guard_on() {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if jobs.len() < MAX_SLOTS {
                jobs.resize(MAX_SLOTS, None);
            }
            jobs[slot] = Some(p.clone());
            COMPILING.set(true);
        }
        Compile { slot }
    }
}

impl Drop for Compile {
    fn drop(&mut self) {
        if COMPILING.replace(false) && self.slot < MAX_SLOTS {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = jobs.get_mut(self.slot) {
                *job = None;
            }
        }
    }
}

/// Installs the handler for the driver's compiler crashing (AMD's does on an
/// RX 9070 XT, and not on the same pipelines in every run: an access of the
/// first pages in `amdxc64.dll`, palmline #208) and the thread that deals with
/// what it left. The handler does the least there is: it notes where,
/// signals, and leaves the worker asleep for good. No allocation, no lock,
/// no file: the crash may have been under any of them. The watcher puts the
/// pipeline on the list of those left out (`warm-bad.txt`), says it is not
/// made and starts another worker.
pub(super) fn guard_start() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    use windows_sys::Win32::System::Threading::CreateEventW;
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !guard_on() {
        return;
    }
    ONCE.call_once(|| {
        // Only AMD's D3D12 compiler is known to crash so (#208): with no
        // `amdxc64.dll` in the process (other vendors, Wine/vkd3d) nothing
        // is caught, and where it is loaded only faults inside it are.
        let Some((base, end)) = amdxc_range() else {
            tracing::info!("the driver's compiler guard is not installed: amdxc64.dll is not loaded (not an AMD D3D12 driver)");
            return;
        };
        AMDXC_BASE.store(base, Ordering::Relaxed);
        AMDXC_END.store(end, Ordering::Release);
        // SAFETY: an unnamed auto-reset event, no security attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            tracing::warn!("no event for the driver's compiler crashes: they are not caught");
            return;
        }
        CRASH_EVENT.store(event as usize, Ordering::Release);
        let spawned = std::thread::Builder::new().name("palmline-pipeline-watch".into()).spawn(watch);
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "no thread for the driver's compiler crashes: they are not caught");
            return;
        }
        // SAFETY: a handler that lives as long as the process.
        unsafe {
            AddVectoredExceptionHandler(1, Some(compiler_crashed));
        }
        tracing::info!("the driver's compiler crashing on a worker is caught (PALMLINE_COMPILER_GUARD is on)");
    });
}

/// Where `amdxc64.dll` is mapped, `[base, end)`: set once by [`guard_start`]
/// before the handler is added, read by the handler without a lock.
static AMDXC_BASE: AtomicU64 = AtomicU64::new(0);

static AMDXC_END: AtomicU64 = AtomicU64::new(0);

/// The range `amdxc64.dll` is mapped at, if it is loaded.
fn amdxc_range() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let name: Vec<u16> = "amdxc64.dll".encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated name; the module, if found, stays loaded with
    // the device, and the query only fills `info`.
    unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return None;
        }
        let mut info: MODULEINFO = std::mem::zeroed();
        if K32GetModuleInformation(GetCurrentProcess(), module, &mut info, std::mem::size_of::<MODULEINFO>() as u32) == 0 {
            return None;
        }
        let base = info.lpBaseOfDll as u64;
        Some((base, base + u64::from(info.SizeOfImage)))
    }
}

/// Where in `amdxc64.dll`, mapped at `[base, end)`, an access violation of
/// `kind` (`ExceptionInformation[0]`: 0 read, 1 write, 8 execute) at `rip`
/// lies: `rip` itself where it is inside; for an execute at one of the first
/// pages (an indirect call to null, `call rax` with `rax` 0, seen as
/// `amdxc64.dll+0x63028f -> 0x0`), the return address the call left at the
/// top of the stack `rsp` (read by `return_address`, only then) where that
/// is inside. `None`: the fault is not the compiler's.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(super) fn compiler_fault_at(rip: u64, kind: usize, rsp: u64, base: u64, end: u64, return_address: impl FnOnce() -> u64) -> Option<u64> {
    let inside = |at: u64| at >= base && at < end;
    if inside(rip) {
        return Some(rip);
    }
    // (a stack pointer that can be read: above the first pages and aligned)
    if rip < 0x10000 && kind == 8 && rsp >= 0x10000 && rsp & 7 == 0 {
        let caller = return_address();
        if inside(caller) {
            return Some(caller);
        }
    }
    None
}

/// `ExceptionInformation[0]` of an access violation: a read.
const ACCESS_VIOLATION_READ: usize = 0;
/// A write.
const ACCESS_VIOLATION_WRITE: usize = 1;
/// An execute (DEP, or a call to an address with nothing there).
const ACCESS_VIOLATION_EXECUTE: usize = 8;
/// The end of the first pages, whose accesses the guard takes.
const GUARD_LOW_PAGE_LIMIT: usize = 0x1_0000;
/// The address RDNA2's `amdxc64.dll` writes to through an indexed null
/// pointer.
const GUARD_RDNA2_INDEXED_NULL_WRITE_ADDR: usize = 0x2000_000c;

/// A name for an access violation's kind (`ExceptionInformation[0]`).
pub(super) fn fault_access_kind(access: usize) -> &'static str {
    match access {
        ACCESS_VIOLATION_READ => "read",
        ACCESS_VIOLATION_WRITE => "write",
        ACCESS_VIOLATION_EXECUTE => "execute",
        _ => "unknown",
    }
}

/// Whether an access violation of kind `access` at `address` is one the
/// guard takes from the compiler: a read, write or execute of the first
/// pages (an execute only reaches here as a call to null from the
/// compiler, [`compiler_fault_at`]), or a write at the address RDNA2's
/// compiler writes to through an indexed null pointer. Anything else goes
/// on to the next handler: parking a worker can strand the driver's locks.
pub(super) fn guarded_access(access: usize, address: usize) -> bool {
    let near_null = address < GUARD_LOW_PAGE_LIMIT
        && matches!(access, ACCESS_VIOLATION_READ | ACCESS_VIOLATION_WRITE | ACCESS_VIOLATION_EXECUTE);
    let rdna2_indexed_null_write = access == ACCESS_VIOLATION_WRITE && address == GUARD_RDNA2_INDEXED_NULL_WRITE_ADDR;
    near_null || rdna2_indexed_null_write
}

/// The handler: a worker inside a compile read, wrote or executed one of the
/// first pages, or wrote RDNA2's indexed null address ([`guarded_access`]),
/// at an instruction of `amdxc64.dll` (or, executing, called there from one:
/// [`compiler_fault_at`]). See [`guard_start`].
unsafe extern "system" fn compiler_crashed(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;
    use windows_sys::Win32::System::Threading::{SetEvent, Sleep};
    // SAFETY: the system passes a live record.
    unsafe {
        let record = &*(*info).ExceptionRecord;
        if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            || record.NumberParameters < 2
            || !guarded_access(record.ExceptionInformation[0], record.ExceptionInformation[1])
        {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if !COMPILING.try_with(|c| c.get()).unwrap_or(false) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // Only a fault of AMD's compiler itself: any other code's access
        // violation is left to its own handlers (or to end the run). An
        // indirect call to null from the compiler faults at address 0 with
        // `Rip` there, outside it: its return address names the compiler.
        #[cfg(target_arch = "x86_64")]
        let fault_rip = {
            let ctx = &*(*info).ContextRecord;
            let at = compiler_fault_at(
                ctx.Rip,
                record.ExceptionInformation[0],
                ctx.Rsp,
                AMDXC_BASE.load(Ordering::Relaxed),
                AMDXC_END.load(Ordering::Acquire),
                // SAFETY: the faulting worker's live, aligned stack pointer right after
                // the call, holding its return address.
                || *(ctx.Rsp as *const u64),
            );
            match at {
                Some(at) => at,
                None => return EXCEPTION_CONTINUE_SEARCH,
            }
        };
        let slot = WORKER_SLOT.try_with(|s| s.get()).unwrap_or(usize::MAX);
        if slot >= MAX_SLOTS {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let _ = COMPILING.try_with(|c| c.set(false));
        FAULT_ACCESS[slot].store(record.ExceptionInformation[0], Ordering::Relaxed);
        FAULT_ADDR[slot].store(record.ExceptionInformation[1] as u64, Ordering::Relaxed);
        // (for a call to null, the compiler's instruction after the call)
        #[cfg(target_arch = "x86_64")]
        FAULT_RIP[slot].store(fault_rip, Ordering::Relaxed);
        CRASHED[slot].store(true, Ordering::Release);
        let event = CRASH_EVENT.load(Ordering::Acquire);
        if event != 0 {
            // SAFETY: the event lives as long as the process.
            SetEvent(event as windows_sys::Win32::Foundation::HANDLE);
        }
        loop {
            // SAFETY: a plain sleep.
            Sleep(u32::MAX - 1);
        }
    }
}

/// How long pipelines may be in the making with none created by the driver
/// since its compiler crashed before the run is ended ([`watch`]). The
/// longest compiles seen took 14 s.
const STUCK_AFTER_CRASH: Duration = Duration::from_secs(120);

/// The thread that deals with the workers the compiler crashed under.
///
/// A crashed worker sleeps inside the driver, holding whatever the driver
/// held there: if that is a lock of its own, every later creation waits on
/// it for good and the title stands frozen. So after a crash, pipelines
/// in the making with none created or loaded by the driver for
/// [`STUCK_AFTER_CRASH`] end the run as a host failure: the pipeline is on
/// `warm-bad.txt` already, and the next run passes over it.
fn watch() {
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    let created = || crate::pipeline::blobs::MADE.load(Ordering::Relaxed) + crate::pipeline::blobs::LOADED.load(Ordering::Relaxed);
    // Since the last crash: when, and the driver's creations then.
    let mut since: Option<(Instant, u64)> = None;
    loop {
        let event = CRASH_EVENT.load(Ordering::Acquire);
        let wait = if since.is_some() { 5_000 } else { INFINITE };
        // SAFETY: the event lives as long as the process.
        unsafe { WaitForSingleObject(event as windows_sys::Win32::Foundation::HANDLE, wait) };
        for slot in 0..MAX_SLOTS {
            if CRASHED[slot].swap(false, Ordering::AcqRel) {
                lost(slot);
                since = Some((Instant::now(), created()));
            }
        }
        if let Some((at, then)) = since {
            // Disarmed only by the driver creating or loading a pipeline
            // again: `lost` already took the crashed worker out of the busy
            // count, so nothing in the making right after a crash says
            // nothing about the driver's state. While nothing is in the
            // making the clock restarts, so a later compile that never
            // returns (the crash left a driver lock held) still ends the run.
            if created() != then {
                since = None;
            } else if making_now() == 0 {
                since = Some((Instant::now(), then));
            } else if at.elapsed() >= STUCK_AFTER_CRASH {
                crate::host::fail(format_args!(
                    "pipelines: none created in {} s since the driver's compiler crashed, with {} in the making: \
                     the driver is stuck where the crash left it. The pipeline it crashed on is in warm-bad.txt, \
                     and the next run passes over it (PALMLINE_COMPILER_GUARD is on)",
                    STUCK_AFTER_CRASH.as_secs(),
                    making_now()
                ));
            }
        }
    }
}

/// The worker at `slot` is gone with the pipeline it was making.
fn lost(slot: usize) {
    // It never returns to give back its compile permit ([`CompilePermit`]
    // is not dropped on its thread): given back here, once, as a worker that
    // leaves gives its back, and the workers waiting for one are woken.
    super::workers::QUEUE.lock().unwrap_or_else(|e| e.into_inner()).done(slot);
    super::workers::AVAILABLE.notify_all();
    let job = {
        let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        jobs.get_mut(slot).and_then(Option::take)
    };
    let Some(p) = job else {
        return;
    };
    // (Its shaders are no longer being compiled by it either, by the
    // `done` above: its replacement has a slot of its own and never pops
    // for this one.)
    GUARD_CAUGHT.fetch_add(1, Ordering::Relaxed);
    let access = FAULT_ACCESS[slot].load(Ordering::Relaxed);
    tracing::error!(
        key = p.key,
        shaders = ?p.shaders,
        access = format_args!("{} ({access})", fault_access_kind(access)),
        rip = format_args!("{:#x}", FAULT_RIP[slot].load(Ordering::Relaxed)),
        address = format_args!("{:#x}", FAULT_ADDR[slot].load(Ordering::Relaxed)),
        "the driver's compiler crashed making a pipeline: it is left out, the worker is replaced (PALMLINE_COMPILER_GUARD is on)"
    );
    // Left out for the rest of this run either way.
    let known = bad_keys(|keys| !keys.insert(p.key.clone()));
    if !known
        && let Some(dir) = crate::pipeline::blobs::dir()
    {
        let path = dir.join(WARM_BAD_FILE);
        let fingerprint = warm_fingerprint();
        // These crashes depend on load and do not hit the same pipelines
        // every run, and a lasting pipeline left out stays broken in every
        // later run: the first crash is only a strike (a comment, which no
        // reader of the file takes as an entry); a second crash of the same
        // pipeline under the same fingerprint, in a later run, lists it.
        let listed = std::fs::read_to_string(&path).unwrap_or_default();
        let line = if has_strike(&listed, &p.key, &fingerprint) {
            format_bad_entry(&p.key, &fingerprint, &format!("ended the compiler in two runs: {:?}", p.shaders))
        } else {
            strike_line(&p.key, &fingerprint, &format!("{:?}", p.shaders))
        };
        if let Err(e) = append_line(&path, &line) {
            tracing::warn!(error = %e, path = %path.display(), "pipelines: the crash could not be noted for later runs");
        }
    }
    p.publish(None);
    std::sync::atomic::fence(Ordering::SeqCst);
    made_one();
    // The crashed worker never comes back from its compile: drop its busy
    // and worker counts before replacing it, and count its queue slot done.
    BUSY.fetch_sub(1, Ordering::Relaxed);
    WORKERS.fetch_sub(1, Ordering::Relaxed);
    // One of the background's counts there, and is replaced by one of its kind.
    let background = super::workers::is_background_slot(slot);
    if background {
        super::background::finished_one();
    } else {
        finished();
    }
    // Each crashed worker stays parked with what the driver allocated for
    // its compile (hundreds of MB), so replacements are bounded: past that
    // the run ends, saying so, rather than growing past the worker cap.
    let caught = GUARD_CAUGHT.load(Ordering::Relaxed);
    if caught > MAX_GUARD_REPLACEMENTS {
        crate::host::fail(format_args!(
            "pipelines: the driver's compiler crashed {caught} times in this run; each crash is noted in warm-bad.txt \
             and a pipeline that crashes it in two runs is left out from then on (PALMLINE_COMPILER_GUARD is on)"
        ));
    } else if !(if background { super::workers::spawn_background_worker() } else { spawn_worker() }) {
        if !background {
            // One fewer takes compile permits ([`super::workers::PermitState::worker_left`]).
            super::workers::QUEUE.lock().unwrap_or_else(|e| e.into_inner()).permits.worker_left();
            super::workers::AVAILABLE.notify_all();
        }
        tracing::warn!("no worker to take the place of the one the compiler crashed under");
    }
}

/// How long before a removal is found a creation call the driver's code faulted in may have
/// ended and still be taken for its cause ([`removed_after_driver_fault`]): Intel's compiler
/// faulted some 60 ms before its driver removed the device.
const FAULT_BEFORE_REMOVAL_US: u64 = 5_000_000;

/// At a device removal (`crate::host::log_removal_context`, once): a title pipeline whose
/// creation call the driver's code faulted in (an access violation outside our image on the
/// thread inside the call, `crate::pipeline::blobs::driver_faults`), still running or ended
/// within [`FAULT_BEFORE_REMOVAL_US`], gets a strike in `warm-bad.txt`, and an entry (left out
/// from the next run on) when it has a strike under the same fingerprint already, as a crash of
/// the compiler on a worker does ([`lost`]). Only that pipeline: the others in the making with
/// it are not struck. An Intel Arc B580's compiler (`igc-default64.dll`) faulted on one of four
/// threads making pipelines, and its driver removed the device 60 ms later.
/// `PALMLINE_COMPILER_GUARD=0` notes no fault; `PALMLINE_WARM_BAD=0` writes nothing.
pub(crate) fn removed_after_driver_fault() {
    if warm_bad_disabled() || !guard_on() {
        return;
    }
    let faults = crate::pipeline::blobs::driver_faults(FAULT_BEFORE_REMOVAL_US);
    if faults.is_empty() {
        return;
    }
    let fingerprint = warm_fingerprint();
    let path = crate::pipeline::blobs::dir().map(|d| d.join(WARM_BAD_FILE));
    for f in &faults {
        tracing::error!(
            thread = f.thread,
            at = %f.at,
            pipeline = %f.key,
            creation = %f.name,
            "pipelines: the driver faulted inside this pipeline's creation call before the device was removed; it is \
             struck in {WARM_BAD_FILE}, the others in the making are not (PALMLINE_COMPILER_GUARD=0: not noted)"
        );
        if f.key.is_empty() || bad_keys(|keys| !keys.insert(f.key.clone())) {
            continue;
        }
        let Some(path) = &path else { continue };
        let listed = std::fs::read_to_string(path).unwrap_or_default();
        if let Err(e) = append_line(path, &fault_note(&listed, &f.key, &fingerprint, &f.at, &f.name)) {
            tracing::warn!(error = %e, path = %path.display(), "pipelines: the fault could not be noted for later runs");
        }
    }
}

/// The `warm-bad.txt` line for `key`'s pipeline, whose creation the driver faulted in (`at`,
/// module+offset; `what`: its blob's name and shaders) before the device was removed: an entry
/// when `listed` holds a strike for it under `fingerprint` (a crash or fault in an earlier run),
/// else a strike ([`has_strike`]).
pub(super) fn fault_note(listed: &str, key: &str, fingerprint: &str, at: &str, what: &str) -> String {
    let why = format!("the driver faulted making it at {at} before the device was removed: {what}");
    if has_strike(listed, key, fingerprint) {
        format_bad_entry(key, fingerprint, &format!("{why} (struck before)"))
    } else {
        format!("# strike {key} fp={fingerprint} {why}")
    }
}

/// Workers [`lost`] replaces in one run before the run is ended.
const MAX_GUARD_REPLACEMENTS: u64 = 4;

pub(super) static PRELOAD_EXIT: OnceLock<fn()> = OnceLock::new();

/// Register the runner's orderly shutdown before starting preload workers.
pub fn on_preload_exit(hook: fn()) {
    let _ = PRELOAD_EXIT.set(hook);
}
