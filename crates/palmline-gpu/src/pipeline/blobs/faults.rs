//! Faults of the driver's code inside a pipeline creation call, noted for the
//! report of a device removal that follows (`super::super::make` guard
//! `removed_after_driver_fault`).
//!
//! Intel's shader compiler (`igc-default64.dll`) was seen to fault on one of
//! four threads inside `CreatePipelineState`; the driver caught it and removed
//! the device some 60 ms later. A vectored handler added last, after every
//! handler of ours, notes such an access violation (outside our own image, on
//! a thread inside a creation call) and handles nothing: the driver's own
//! handler goes on as before. The creation call it was in names the title
//! pipeline it was making, so the removal can be laid on that pipeline alone.
//!
//! The handler takes no lock and allocates nothing; a creation call sets two
//! thread-local cells and clears them. Nothing of this runs per frame or per
//! draw.

use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

thread_local! {
    /// The title pipeline key (`Pending::key`) this thread is making; empty for a pipeline of
    /// ours.
    static KEY: RefCell<String> = const { RefCell::new(String::new()) };
    /// This thread is inside a driver creation call (`super::call`).
    static IN_CALL: Cell<bool> = const { Cell::new(false) };
    /// Where the driver faulted inside this thread's creation call; 0: it did not.
    static FAULTED_AT: Cell<u64> = const { Cell::new(0) };
}

/// Gives the key back that [`key_while`] took the place of when dropped (none, mostly): a
/// creation of ours made later on the same thread is not taken for the title's pipeline, and one
/// made inside another's making does not take the outer one's key away.
pub(crate) struct KeyNoted(String);

impl Drop for KeyNoted {
    fn drop(&mut self) {
        let before = std::mem::take(&mut self.0);
        let _ = KEY.try_with(|k| *k.borrow_mut() = before);
    }
}

/// Notes `key` as the title pipeline this thread makes until what this returns is dropped.
pub(crate) fn key_while(key: &str) -> KeyNoted {
    KeyNoted(KEY.with(|k| std::mem::replace(&mut *k.borrow_mut(), key.to_owned())))
}

/// The key [`key_while`] noted on this thread, empty for none.
pub(super) fn key_now() -> String {
    KEY.try_with(|k| k.borrow().clone()).unwrap_or_default()
}

/// A creation call begins on this thread (`super::call`): the handler is installed once
/// ([`observe`]) and the thread's cells are set.
pub(super) fn call_begins() {
    observe();
    let _ = FAULTED_AT.try_with(|f| f.set(0));
    let _ = IN_CALL.try_with(|c| c.set(true));
}

/// The creation call of `thread` that made `key`'s pipeline (`name`: its blob's name and
/// shaders) ended: if the driver faulted in it, that is kept ([`ENDED`]).
pub(super) fn call_ends(thread: u32, key: String, name: String) {
    let _ = IN_CALL.try_with(|c| c.set(false));
    let faulted_at = FAULTED_AT.try_with(|f| f.replace(0)).unwrap_or(0);
    if faulted_at == 0 {
        return;
    }
    forget_fault_of(thread);
    let fault = DriverFault { thread, key, name, at: locate(faulted_at as usize), when: crate::host::now_us() };
    let mut ended = ENDED.lock().unwrap_or_else(|e| e.into_inner());
    if ended.len() >= ENDED_KEPT {
        ended.remove(0);
    }
    ended.push(fault);
}

/// A driver creation call the driver faulted in (an access violation of code outside ours on
/// the thread inside the call), whether or not the driver went on after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DriverFault {
    /// The thread the call ran on.
    pub(crate) thread: u32,
    /// The title pipeline it made (`Pending::key`); empty for a pipeline of ours.
    pub(crate) key: String,
    /// Its blob's name and shaders, as `super::removal_note` says them.
    pub(crate) name: String,
    /// Where the fault was (module+offset).
    pub(crate) at: String,
    /// `crate::host::now_us` when the call ended; 0 while it runs.
    pub(crate) when: u64,
}

/// How many ended calls with a fault are kept.
const ENDED_KEPT: usize = 16;

/// Creation calls that ended after the driver faulted in them, the last [`ENDED_KEPT`].
static ENDED: Mutex<Vec<DriverFault>> = Mutex::new(Vec::new());

/// The threads the driver faulted on inside a creation call that has not ended yet, and where,
/// stored by [`driver_fault_seen`] with no lock (0: a free slot).
const FAULT_SLOTS: usize = 8;
static FAULT_THREADS: [AtomicU32; FAULT_SLOTS] = [const { AtomicU32::new(0) }; FAULT_SLOTS];
static FAULT_RIPS: [AtomicU64; FAULT_SLOTS] = [const { AtomicU64::new(0) }; FAULT_SLOTS];
static FAULT_NEXT: AtomicUsize = AtomicUsize::new(0);

/// Where our own image is mapped, `[base, end)`: a fault there is not the driver's.
static OWN_IMAGE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The slots of `thread` freed: its faulting call has ended.
fn forget_fault_of(thread: u32) {
    for slot in &FAULT_THREADS {
        let _ = slot.compare_exchange(thread, 0, Relaxed, Relaxed);
    }
}

/// The calls the driver faulted in: those still running (`running(thread)` gives the key and
/// name of the call on `thread`, `super::CALLS`), and those that ended within `within_us` of now
/// (`crate::host::now_us`). Each thread and key once.
pub(super) fn driver_faults(within_us: u64, running: impl Fn(u32) -> Option<(String, String)>) -> Vec<DriverFault> {
    let now = crate::host::now_us();
    let mut faults: Vec<DriverFault> = ENDED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|f| now.saturating_sub(f.when) <= within_us)
        .cloned()
        .collect();
    for (thread, rip) in FAULT_THREADS.iter().zip(&FAULT_RIPS).map(|(t, r)| (t.load(Relaxed), r.load(Relaxed))) {
        if thread == 0 {
            continue;
        }
        if let Some((key, name)) = running(thread) {
            faults.push(DriverFault { thread, key, name, at: locate(rip as usize), when: 0 });
        }
    }
    faults.sort_by(|a, b| (a.thread, &a.key).cmp(&(b.thread, &b.key)));
    faults.dedup_by(|a, b| a.thread == b.thread && a.key == b.key);
    faults
}

/// Installs [`driver_fault_seen`], once, unless `PALMLINE_COMPILER_GUARD=0`.
fn observe() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !super::super::make::compiler_guard_on() {
            return;
        }
        use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: our own image's handle and a query that fills `info`; the handler lives as long
        // as the process and is added last, after the handlers that may take the exception.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let mut info: MODULEINFO = std::mem::zeroed();
            if !module.is_null()
                && K32GetModuleInformation(GetCurrentProcess(), module, &mut info, size_of::<MODULEINFO>() as u32) != 0
            {
                let base = info.lpBaseOfDll as u64;
                OWN_IMAGE[0].store(base, Relaxed);
                OWN_IMAGE[1].store(base + u64::from(info.SizeOfImage), Relaxed);
            }
            AddVectoredExceptionHandler(0, Some(driver_fault_seen));
        }
    });
}

/// The handler [`observe`] adds: an access violation at an instruction outside our image, on a
/// thread inside a creation call, is noted (the thread and where, in [`FAULT_THREADS`] and the
/// thread's [`FAULTED_AT`]) and left to the handlers after it. No lock, no allocation.
pub(super) unsafe extern "system" fn driver_fault_seen(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;
    // SAFETY: the system passes live pointers; both are checked for null first.
    unsafe {
        if info.is_null() || (*info).ExceptionRecord.is_null() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let record = &*(*info).ExceptionRecord;
        if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if !IN_CALL.try_with(Cell::get).unwrap_or(false) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let rip = record.ExceptionAddress as u64;
        if (OWN_IMAGE[0].load(Relaxed)..OWN_IMAGE[1].load(Relaxed)).contains(&rip) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let first = FAULTED_AT
            .try_with(|f| {
                let first = f.get() == 0;
                if first {
                    f.set(rip.max(1));
                }
                first
            })
            .unwrap_or(false);
        if first {
            let slot = FAULT_NEXT.fetch_add(1, Relaxed) % FAULT_SLOTS;
            FAULT_RIPS[slot].store(rip, Relaxed);
            FAULT_THREADS[slot].store(windows_sys::Win32::System::Threading::GetCurrentThreadId(), Relaxed);
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// Where `address` lies, as `module+offset`, or the bare address outside every module.
fn locate(address: usize) -> String {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: asks for the module holding `address`, its count unchanged.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return format!("{address:#x}");
    }
    let mut path = [0u16; 260];
    // SAFETY: a loaded module and the buffer's length.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or(&path);
    format!("{name}+{:#x}", address.saturating_sub(module as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An access violation outside our image on a thread inside a creation call names that
    /// call's title pipeline, while the call runs and after it ended; a thread outside a call
    /// notes nothing.
    #[test]
    fn a_driver_fault_inside_a_creation_call_names_its_pipeline() {
        use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
        use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_POINTERS, EXCEPTION_RECORD};
        const KEY: &str = "4bcf1876a1e6ad513b11de8b495e6abc";
        const NAME: &str = "faulted-blob [vertex 0260409b066ffdbe, pixel 3035313d3adefa69]";
        // SAFETY: plain data, zeroed; the handler only reads the record and this thread's cells.
        let fault = || unsafe {
            let mut record: EXCEPTION_RECORD = std::mem::zeroed();
            record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION as NTSTATUS;
            record.NumberParameters = 2;
            record.ExceptionInformation[1] = 8;
            record.ExceptionAddress = 0x1000 as *mut std::ffi::c_void;
            let mut context: Box<CONTEXT> = Box::new(std::mem::zeroed());
            let mut pointers = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut *context };
            driver_fault_seen(&mut pointers)
        };
        let thread = crate::host::thread_id();
        let running = |t: u32| (t == thread).then(|| (KEY.to_owned(), NAME.to_owned()));
        // Outside a creation call: nothing.
        fault();
        assert!(!driver_faults(u64::MAX, running).iter().any(|f| f.thread == thread));
        {
            let _key = key_while(KEY);
            assert_eq!(key_now(), KEY);
            // One made inside its making gives the outer key back.
            drop(key_while("inner"));
            assert_eq!(key_now(), KEY);
            let _ = IN_CALL.try_with(|c| c.set(true));
            fault();
            let now = driver_faults(0, running);
            let f = now.iter().find(|f| f.thread == thread).expect("the running call is named");
            assert_eq!((f.key.as_str(), f.when, f.at.as_str()), (KEY, 0, "0x1000"));
            call_ends(thread, key_now(), NAME.to_owned());
        }
        // The key is forgotten with its scope.
        assert!(key_now().is_empty());
        assert!(!FAULT_THREADS.iter().any(|t| t.load(Relaxed) == thread), "its slot is freed when the call ends");
        let ended = driver_faults(u64::MAX, |_| None);
        let f = ended.iter().find(|f| f.thread == thread && f.key == KEY).expect("the ended call is kept");
        assert!(f.when != 0 && f.name == NAME, "{f:?}");
        // A later call on the thread with no fault adds nothing.
        let _ = IN_CALL.try_with(|c| c.set(true));
        call_ends(thread, String::new(), "ours".to_owned());
        assert!(!driver_faults(u64::MAX, |_| None).iter().any(|f| f.name == "ours"));
    }
}
