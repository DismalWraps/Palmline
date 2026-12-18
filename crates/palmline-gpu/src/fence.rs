//! Fences: a 64-bit value and the events waiting for it. Nothing runs on a
//! GPU yet, so only signals (the title's, later our queues') move one.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::object::{self, FENCE, HRESULT, Iid, Object, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

pub(crate) const FENCE_IIDS: [Iid; 4] = [
    guid(
        0x0a753dcf,
        0xc4d8,
        0x4b91,
        [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Fence {
    object: Object,
    /// Titles also read it straight from memory, at the fence's GPU
    /// address.
    value: AtomicU64,
    flags: u32,
    /// Events to set once the value reaches theirs (handles as integers),
    /// and queue or null-event waits to mark reached. Registration and the
    /// publication of each signal share this lock.
    waiters: Mutex<Vec<(u64, Completion)>>,
    /// Signalled whenever [`set`] publishes a new fence value so null-event
    /// blocking callers of `SetEventOnCompletion` wake without lost signals.
    changed: Condvar,
    /// Null-event callers inside the wait on `changed`, so tests can tell
    /// when a waiter has blocked. Changed only while holding `waiters`.
    #[cfg(test)]
    blocked: std::sync::atomic::AtomicUsize,
}

/// What waits on a fence's value.
enum Completion {
    /// A Win32 event to set (a handle as an integer).
    Event(usize),
    /// A wait that remembers its value was reached: several signals may be
    /// published before the waiting queue or thread looks again, and a
    /// later one that moves the value back (the title's CPU signal) must
    /// not undo an earlier one that reached it.
    Threshold(Arc<OnceLock<()>>),
}

/// One pending queue or null-event wait, keeping its fence alive until it is
/// let go.
pub(crate) struct FenceWait {
    /// The fence, whose value a list may also write straight to memory.
    pub(crate) fence: FenceRef,
    /// The value the wait asks for.
    pub(crate) target: u64,
    reached: Arc<OnceLock<()>>,
}

impl FenceWait {
    /// Registers a wait for `target` before anything settles or drains. A
    /// wait behind queued work (`behind_work`) takes its place in line even
    /// if the value is already there; else None for a value reached.
    pub(crate) fn register(this: This, target: u64, behind_work: bool) -> Option<Self> {
        let fence = fence(this);
        let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
        // Acquire pairs with the Release (or AcqRel) of a store.
        if !behind_work && fence.value.load(Ordering::Acquire) >= target {
            return None;
        }
        let reached = Arc::new(OnceLock::new());
        waiters.push((target, Completion::Threshold(Arc::clone(&reached))));
        Some(Self { fence: FenceRef::retain(this), target, reached })
    }

    /// A signal reached the target since the wait was registered, or the
    /// value (also a bottom-of-pipe write) meets it now.
    pub(crate) fn met(&self) -> bool {
        value(self.fence.as_this()) >= self.target || self.reached.get().is_some()
    }
}

impl Drop for FenceWait {
    fn drop(&mut self) {
        // A signal takes its own registrations off the list; a direct write,
        // a present that passes the wait or the queue's release can end a
        // wait without one.
        if self.reached.get().is_none() {
            let fence = fence(self.fence.as_this());
            let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
            waiters.retain(|(_, w)| !matches!(w, Completion::Threshold(r) if Arc::ptr_eq(r, &self.reached)));
        }
    }
}

fn fence<'a>(this: This) -> &'a Fence {
    // SAFETY: called from fence methods only.
    unsafe { &*this.cast::<Fence>() }
}

pub(crate) extern "system" fn create(
    _: This,
    initial: u64,
    flags: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    tracing::debug!(initial, flags, "fence: made");
    let fence = Box::new(Fence {
        object: Object::new(&FUNCTIONS),
        value: AtomicU64::new(initial),
        flags,
        waiters: Mutex::new(Vec::new()),
        changed: Condvar::new(),
        #[cfg(test)]
        blocked: std::sync::atomic::AtomicUsize::new(0),
    });
    if frame_wait_on() {
        values().insert((&raw const fence.value) as usize);
    }
    object::hand_out(FENCE, fence, iid, &FENCE_IIDS, out)
}

impl Drop for Fence {
    fn drop(&mut self) {
        if frame_wait_on() {
            values().remove(&((&raw const self.value) as usize));
        }
    }
}

/// `PALMLINE_FRAME_WAIT=1` (off by default): the title's frame wait sleeps
/// on its fence's value until a signal moves it, instead of spinning.
///
/// The title's frame wait (1.0.2.1: a function at `+0x4FB0AD0`, its loop at
/// `+0x4FB0C03`) reads the value of a fence (the address `gpu_address`
/// gives), and loops `monitorx; read; mwaitx; read; Sleep(0)` until it
/// reaches the target or is all ones (a lost device). On a processor whose
/// `mwaitx` is a `pause` (replaced by the loader where it faults, Intel) or
/// one that waits little, that is a busy spin on a core: in a tester's fork
/// 44 % of the busiest title thread's samples in the `mwaitx` and 23 % in
/// the `Sleep(0)`. With the switch on, the loop's call of `Sleep(0)` calls
/// [`frame_wait`] instead (placed before the title runs, its bytes checked
/// first: `apps/palmline` `hooks::frame_wait`), which waits on the value with
/// `WaitOnAddress` for 4 ms at most; [`set`] and a list's bottom-of-pipe
/// write wake it. The loop's own checks run as before. Never measured;
/// ported from that fork, with their consent, for an A/B on a PC with few
/// cores.
pub fn frame_wait_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PALMLINE_FRAME_WAIT").is_ok_and(|v| v.trim() == "1"))
}

/// The addresses of the values of live fences, while [`frame_wait_on`].
fn values() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<usize>> {
    static VALUES: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());
    VALUES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wakes the threads in [`frame_wait`] on the value at `at`, if any.
pub(crate) fn wake_value(at: *const u8) {
    if frame_wait_on() {
        // SAFETY: an address; only compared by the waits.
        unsafe { windows_sys::Win32::System::Threading::WakeByAddressAll(at.cast()) };
    }
}

/// Since the start: waits on a fence's value, of them those a write woke
/// before the time ran out, and `Sleep(0)`s for values that are no fence.
static FRAME_WAITS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// What the title's frame wait calls in place of `Sleep(0)` (see
/// [`frame_wait_on`]): the value's address and the target. Waits on the
/// value for 4 ms at most while it is neither at the target nor all ones;
/// an address that is no fence of ours gets the `Sleep(0)` it had.
pub extern "system" fn frame_wait(at: *const u64, target: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    use windows_sys::Win32::System::Threading::{Sleep, WaitOnAddress};
    let now = {
        let values = values();
        if !values.contains(&(at as usize)) {
            drop(values);
            FRAME_WAITS[2].fetch_add(1, Relaxed);
            // SAFETY: what the call did before.
            unsafe { Sleep(0) };
            return;
        }
        // SAFETY: a live fence's value (taken off the list as it is freed).
        unsafe { AtomicU64::from_ptr(at.cast_mut()) }.load(Ordering::Acquire)
    };
    if now == u64::MAX || now.wrapping_sub(target) & (1 << 55) == 0 {
        return;
    }
    let waits = FRAME_WAITS[0].fetch_add(1, Relaxed) + 1;
    // SAFETY: the value's address and a copy of what it held.
    if unsafe { WaitOnAddress(at.cast(), (&raw const now).cast(), size_of::<u64>(), 4) } != 0 {
        FRAME_WAITS[1].fetch_add(1, Relaxed);
    }
    if waits >= 1024 && waits.is_power_of_two() {
        tracing::info!(
            waits,
            woken = FRAME_WAITS[1].load(Relaxed),
            not_fences = FRAME_WAITS[2].load(Relaxed),
            "frame wait (PALMLINE_FRAME_WAIT=1): the title's waits on fence values, since the start"
        );
    }
}

fn set_event(event: usize) {
    // SAFETY: the title passed an event handle.
    unsafe { windows_sys::Win32::System::Threading::SetEvent(event as *mut c_void) };
}

type WakeAddress = unsafe extern "system" fn(*const c_void);
type WaitAddress = unsafe extern "system" fn(*const c_void, *const c_void, usize, u32) -> i32;

struct AddressWait {
    wake: Option<WakeAddress>,
    wait: Option<WaitAddress>,
}

fn address_wait() -> &'static AddressWait {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};

    static API: OnceLock<AddressWait> = OnceLock::new();
    API.get_or_init(|| {
        let name = windows::core::w!("api-ms-win-core-synch-l1-2-0.dll");
        // SAFETY: NUL-terminated library and procedure names. A loaded
        // API set remains available for the life of the process.
        unsafe {
            let mut module = GetModuleHandleW(name.as_ptr());
            if module.is_null() {
                module = LoadLibraryW(name.as_ptr());
            }
            if module.is_null() {
                return AddressWait { wake: None, wait: None };
            }
            type Procedure = unsafe extern "system" fn() -> isize;
            AddressWait {
                wake: GetProcAddress(module, c"WakeByAddressAll".as_ptr().cast())
                    .map(|proc| std::mem::transmute::<Procedure, WakeAddress>(proc)),
                wait: GetProcAddress(module, c"WaitOnAddress".as_ptr().cast())
                    .map(|proc| std::mem::transmute::<Procedure, WaitAddress>(proc)),
            }
        }
    })
}

pub(crate) fn wake_address(addr: *const c_void) {
    if let Some(wake) = address_wait().wake {
        // SAFETY: the live address is a key for waking blocked threads.
        unsafe { wake(addr) };
    }
}

/// Wait for a value change, or the timeout if address waits are unavailable.
///
/// # Safety
///
/// `addr` and `cmp` must be valid, readable, and properly aligned for `size`
/// bytes for the full duration of the call, and `size` must be one of the
/// widths accepted by `WaitOnAddress` (1, 2, 4, or 8 bytes).
pub unsafe fn wait_on_address(addr: *const c_void, cmp: *const c_void, size: usize, timeout_ms: u32) -> bool {
    if let Some(wait) = address_wait().wait {
        // SAFETY: the caller passes live equally sized values.
        unsafe { wait(addr, cmp, size, timeout_ms) != 0 }
    } else {
        std::thread::sleep(std::time::Duration::from_millis(u64::from(timeout_ms)));
        false
    }
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        FENCE,
        iid,
        object::is(iid, &FENCE_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Fence>(this)
}

/// An owned COM reference to a [`Fence`], keeping it alive while a queue holds
/// a wait or signal (or a deferred late signal) against it even if the title
/// releases its own reference first.
pub(crate) struct FenceRef(usize);

impl FenceRef {
    /// Retains an additional COM reference to `this` (a live [`Fence`]).
    pub(crate) fn retain(this: This) -> Self {
        object::add_ref(this);
        Self(this as usize)
    }

    pub(crate) fn as_this(&self) -> This {
        self.0 as This
    }

    pub(crate) fn addr(&self) -> usize {
        self.0
    }
}

impl Drop for FenceRef {
    fn drop(&mut self) {
        release(self.as_this());
    }
}
/// The title's call: the value.
extern "system" fn completed(this: This) -> u64 {
    let _zone = palmline_tracy::zone_fine!("fence: completed value");
    fence(this).value.load(Ordering::Acquire)
}
/// The value, for the layer's own looks.
pub(crate) fn value(this: This) -> u64 {
    fence(this).value.load(Ordering::Acquire)
}
/// Blocks until the fence `this` reaches at least `target`
/// (`SetEventOnCompletion` with a null event handle), or a signal reached
/// it since the wait began. The wait is registered before `settle` runs
/// (without `waiters` held), as settling can reach the value and a later
/// signal move it back; then it waits on `changed` under `waiters`, so no
/// signal from [`set`] is lost.
fn wait_null_event_with(this: This, target: u64, settle: impl FnOnce()) -> HRESULT {
    if value(this) >= target {
        return S_OK;
    }
    let Some(wait) = FenceWait::register(this, target, false) else {
        return S_OK;
    };
    settle();
    let fence = fence(this);
    let waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    fence.blocked.fetch_add(1, Ordering::Relaxed);
    let waiters = fence.changed.wait_while(waiters, |_| !wait.met()).unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    fence.blocked.fetch_sub(1, Ordering::Relaxed);
    drop(waiters);
    S_OK
}

extern "system" fn set_event_on_completion(this: This, value: u64, event: *mut c_void) -> HRESULT {
    let _zone = palmline_tracy::zone!("fence: SetEventOnCompletion");
    if event.is_null() {
        return wait_null_event_with(this, value, || {
            // With submissions sent to the card and not waited for
            // (`crate::host::late`) the signal may be behind them: settle
            // them without holding `fence.waiters` before blocking.
            if crate::host::late() {
                crate::host::settle_for_fence();
            }
        });
    }
    let fence = fence(this);
    // A value already reached needs no place on the list: the event is set
    // at once, without the lock every signal of this fence takes. Read again
    // under the lock on a miss ([`set`]).
    if fence.value.load(Ordering::Acquire) >= value {
        set_event(event as usize);
        return S_OK;
    }
    let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    if fence.value.load(Ordering::Acquire) >= value {
        set_event(event as usize);
        return S_OK;
    }
    waiters.push((value, Completion::Event(event as usize)));
    #[cfg(feature = "diagnostics")]
    crate::copystat::fence_asked(event as usize);
    S_OK
}
/// Moves the fence to `value` and sets the events that waited for it.
///
/// The events reached are taken off the list under the lock and set after
/// it is let go (no system call under it). None is lost or set twice: the
/// value is published and the list cut under the same lock, and
/// [`set_event_on_completion`] reads the value under that lock before it
/// adds an event, so an event is either on the list when the value is
/// published, and taken off by this call alone, or added after it and set
/// at once by its caller. Until this call sets them a waiter on such an
/// event may see the new value before its event, as it could before (the
/// value is read without the lock) and as on the console.
///
/// A queue's signal never moves the value back. Two title queues may signal
/// out of order (6 from one, then 5 from another, as held and late signals
/// settle); the value stays at the greater one, and waiters are woken
/// against the value the fence then has, not the caller's.
pub(crate) fn set(this: This, value: u64) {
    store(this, value, false);
}
/// Moves the fence to `value` as [`set`] does; with `may_rewind` (the
/// title's own `ID3D12Fence::Signal` from the CPU, which D3D12 lets move the
/// value back) the value is stored as given.
fn store(this: This, value: u64, may_rewind: bool) {
    let fence = fence(this);
    let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    let reached = publish_locked(this, value, may_rewind, &mut waiters);
    drop(waiters);
    for event in reached {
        set_event(event);
        #[cfg(feature = "diagnostics")]
        crate::copystat::fence_set(event);
    }
    fence.changed.notify_all();
    wake_value((&raw const fence.value).cast());
}
/// Publishes `value` as [`store`] does, with the fence's `waiters` held by
/// the caller until it is done: the waits it reaches are marked and taken
/// off the list, and the events it reaches are taken off and returned, to
/// be set after the lock is let go.
fn publish_locked(this: This, value: u64, may_rewind: bool, waiters: &mut Vec<(u64, Completion)>) -> Vec<usize> {
    let fence = fence(this);
    // `fetch_max` reads and writes, so it cannot be a bare `Release`;
    // `AcqRel` keeps the publish the `Acquire` loads of the value rely on.
    let value = if may_rewind {
        fence.value.store(value, Ordering::Release);
        value
    } else {
        fence.value.fetch_max(value, Ordering::AcqRel).max(value)
    };
    wake_address((&raw const fence.value).cast());
    crate::framewaits::reached(this as usize, value);
    let mut reached = Vec::new();
    waiters.retain(|(wanted, completion)| {
        if *wanted > value {
            return true;
        }
        match completion {
            Completion::Event(event) => reached.push(*event),
            Completion::Threshold(at) => {
                let _ = at.set(());
            }
        }
        false
    });
    reached
}
/// Tests: moves the fence to `value` as the title's CPU signal does (back
/// too), without draining the queues.
#[cfg(test)]
pub(crate) fn rewind_for_test(this: This, value: u64) {
    store(this, value, true);
}
/// A queue's signal sent straight on: never moves the value back.
pub(crate) fn queue_signal(this: This, value: u64) -> HRESULT {
    set(this, value);
    // A queue may have waited for it: what it held runs now.
    crate::queue::release_held(crate::queue::Releaser::Fence);
    S_OK
}
/// `ID3D12Fence::Signal`, the title's signal from the CPU: may move the
/// value back, as D3D12 allows.
extern "system" fn signal(this: This, value: u64) -> HRESULT {
    store(this, value, true);
    // A queue may have waited for it: what it held runs now.
    crate::queue::release_held(crate::queue::Releaser::Fence);
    S_OK
}

extern "system" fn creation_flags(this: This) -> u32 {
    fence(this).flags
}
/// Where the value lives (GPU addresses are CPU addresses).
extern "system" fn gpu_address(this: This) -> u64 {
    (&raw const fence(this).value) as u64
}

/// IUnknown 3, object 4, device child 1, fence 3, fence 1 (2, a console
/// one among them).
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<FENCE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = completed as *const (); // 0x40
    f[9] = set_event_on_completion as *const (); // 0x48
    f[10] = signal as *const (); // 0x50
    f[11] = creation_flags as *const (); // 0x58
    f[12] = gpu_address as *const (); // 0x60
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    /// The frame wait: a value at its target or lost returns at once, one
    /// short of it waits (woken by a write, or after 4 ms), and an address
    /// that is no fence's gets the `Sleep(0)` the title called.
    #[test]
    fn the_frame_wait_waits_only_on_a_fence_short_of_its_target() {
        use std::sync::atomic::Ordering::Relaxed;
        let value = Box::new(AtomicU64::new(5));
        let at = (&raw const *value).cast::<u64>();
        values().insert(at as usize);
        let counts = || [0, 1, 2].map(|i| FRAME_WAITS[i].load(Relaxed));
        let before = counts();
        frame_wait(at, 5);
        frame_wait(at, 3);
        value.store(u64::MAX, Ordering::Release);
        frame_wait(at, 9);
        assert_eq!(counts(), before, "reached or lost: no wait");
        value.store(5, Ordering::Release);
        let started = std::time::Instant::now();
        frame_wait(at, 6);
        assert_eq!(counts()[0], before[0] + 1, "one wait");
        assert!(started.elapsed() < Duration::from_millis(500));
        let other = AtomicU64::new(0);
        frame_wait((&raw const other).cast(), 1);
        assert_eq!(counts()[2], before[2] + 1, "no fence: Sleep(0)");
        values().remove(&(at as usize));
    }

    struct TestFence(This);
    // SAFETY: `Fence` synchronizes all mutable fields via atomics, `Mutex`, and `Condvar`.
    unsafe impl Send for TestFence {}
    unsafe impl Sync for TestFence {}

    impl TestFence {
        fn new(initial: u64) -> Self {
            let mut out: This = std::ptr::null();
            let hr = create(std::ptr::null(), initial, 0, &FENCE_IIDS[0], &mut out);
            assert_eq!(hr, S_OK);
            assert!(!out.is_null());
            Self(out)
        }

        fn ptr(&self) -> This {
            self.0
        }

        /// Waits until exactly `count` null-event callers are blocked in the
        /// fence's wait. Read under `waiters`, which a caller holds from
        /// counting itself until the wait releases it, so each one counted
        /// is waiting on `changed`. The first such call makes the host
        /// device first (see [`HANG_GUARD`]).
        fn wait_until_blocked(&self, count: usize) {
            let fence = fence(self.0);
            let start = std::time::Instant::now();
            loop {
                let waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
                let blocked = fence.blocked.load(Ordering::Relaxed);
                drop(waiters);
                if blocked == count {
                    return;
                }
                assert!(
                    start.elapsed() < HANG_GUARD,
                    "{blocked} waiters blocked after {HANG_GUARD:?}, wanted {count}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl Drop for TestFence {
        fn drop(&mut self) {
            release(self.0);
        }
    }

    /// How long a waiter may take to return once its value is reached
    /// before the test calls it hung. Only a guard against a hang: the
    /// first null-event wait in the process makes the host device
    /// (`crate::host::settle_for_fence`), which a loaded runner has taken
    /// seconds for, so no test asserts how soon a waiter returns.
    const HANG_GUARD: Duration = Duration::from_secs(120);

    /// A thread blocked in `SetEventOnCompletion(target, NULL)`.
    struct Waiter {
        target: u64,
        returned: mpsc::Receiver<HRESULT>,
    }

    impl Waiter {
        fn spawn(f: &Arc<TestFence>, target: u64) -> Self {
            let f = Arc::clone(f);
            let (send, returned) = mpsc::channel();
            std::thread::spawn(move || {
                let hr = set_event_on_completion(f.ptr(), target, std::ptr::null_mut());
                let _ = send.send(hr);
            });
            Self { target, returned }
        }

        /// The call has not returned. Only meaningful once the waiter has
        /// blocked ([`TestFence::wait_until_blocked`]): before that it
        /// passes whatever the fence does. A fence that woke it early may
        /// not have returned yet; [`Self::short_while`] gives it the chance.
        fn assert_blocked(&self) {
            assert!(
                matches!(self.returned.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "the waiter for {} returned before the fence reached it",
                self.target
            );
        }

        /// The call returns S_OK; waits for it.
        fn assert_returns_ok(&self) {
            match self.returned.recv_timeout(HANG_GUARD) {
                Ok(hr) => assert_eq!(hr, S_OK),
                Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                    "the waiter for {} still blocked {HANG_GUARD:?} after the fence reached it",
                    self.target
                ),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("the waiter for {} panicked", self.target)
                }
            }
        }

        /// Time for a waiter woken too early to return, before
        /// [`Self::assert_blocked`]. A fence that wakes no one early never
        /// fails on it, however long a thread is held up.
        fn short_while() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A later, smaller queue signal leaves the value where it is and sets
    /// no event again; the title's own signal from the CPU still moves it
    /// back.
    #[test]
    fn a_queue_signal_never_moves_the_value_back() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = TestFence::new(0);
        // SAFETY: creating an unnamed auto-reset Win32 event, so each time
        // it is set is taken by one wait.
        let ev = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert!(!ev.is_null());
        assert_eq!(set_event_on_completion(f.ptr(), 6, ev), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(ev, 0) }, WAIT_TIMEOUT);

        set(f.ptr(), 6);
        assert_eq!(unsafe { WaitForSingleObject(ev, 1000) }, WAIT_OBJECT_0);
        assert_eq!(completed(f.ptr()), 6);

        set(f.ptr(), 5);
        assert_eq!(completed(f.ptr()), 6);
        assert_eq!(value(f.ptr()), 6);
        assert_eq!(unsafe { WaitForSingleObject(ev, 0) }, WAIT_TIMEOUT);

        // The title's CPU signal stores what it is given.
        assert_eq!(signal(f.ptr(), 2), S_OK);
        assert_eq!(completed(f.ptr()), 2);
        // SAFETY: our own event.
        unsafe { CloseHandle(ev) };
    }

    #[test]
    fn null_event_returns_immediately_when_value_already_reached() {
        let f = TestFence::new(5);
        assert_eq!(set_event_on_completion(f.ptr(), 5, std::ptr::null_mut()), S_OK);
        assert_eq!(set_event_on_completion(f.ptr(), 3, std::ptr::null_mut()), S_OK);
    }

    #[test]
    fn null_event_blocks_until_set_reaches_target_value() {
        let f = Arc::new(TestFence::new(0));
        let waiter = Waiter::spawn(&f, 5);
        f.wait_until_blocked(1);

        // Intermediate value below target must not unblock the waiter.
        set(f.ptr(), 3);
        Waiter::short_while();
        waiter.assert_blocked();

        set(f.ptr(), 5);
        waiter.assert_returns_ok();
    }

    #[test]
    fn null_event_wakes_multiple_waiters_at_their_respective_thresholds() {
        let f = Arc::new(TestFence::new(0));
        let w3 = Waiter::spawn(&f, 3);
        let w5a = Waiter::spawn(&f, 5);
        let w5b = Waiter::spawn(&f, 5);
        f.wait_until_blocked(3);

        set(f.ptr(), 3);
        w3.assert_returns_ok();
        Waiter::short_while();
        w5a.assert_blocked();
        w5b.assert_blocked();

        set(f.ptr(), 5);
        w5a.assert_returns_ok();
        w5b.assert_returns_ok();
    }

    #[test]
    fn null_event_does_not_lose_signal_between_initial_check_and_wait() {
        // Exercises the window between the initial unlocked check and entering
        // `Condvar::wait` (including confirming `settle` runs without holding
        // `waiters`, so calling `set` inside or concurrently with `settle`
        // cannot deadlock or lose the wakeup).
        let f = Arc::new(TestFence::new(0));
        let settle_calls = AtomicUsize::new(0);
        let ptr = f.ptr();
        let hr = wait_null_event_with(ptr, 7, || {
            settle_calls.fetch_add(1, Ordering::Relaxed);
            set(ptr, 7);
        });
        assert_eq!(hr, S_OK);
        assert_eq!(settle_calls.load(Ordering::Relaxed), 1);

        // Repeated concurrent check-to-wait stress rounds: signaller races
        // directly against the waiter entering `wait_null_event_with`.
        for round in 1..=64u64 {
            let target = 10 + round;
            let f_s = Arc::clone(&f);
            let signaller = std::thread::spawn(move || {
                set(f_s.ptr(), target);
            });
            let hr = wait_null_event_with(f.ptr(), target, || {
                std::thread::yield_now();
            });
            assert_eq!(hr, S_OK);
            signaller.join().unwrap();
        }
    }

    /// A wait whose value was reached by one signal and moved back by the
    /// title's CPU signal before the waiter looked again still returns; a
    /// new wait for the same value settles again.
    #[test]
    fn null_event_remembers_a_threshold_reached_before_rewind() {
        let (send, returned) = mpsc::channel();
        std::thread::spawn(move || {
            let f = TestFence::new(0);
            let ptr = f.ptr();
            let hr = wait_null_event_with(ptr, 10, || {
                // Both signals land before the waiter can check again.
                set(ptr, 10);
                store(ptr, 5, true);
            });
            assert_eq!(hr, S_OK);
            assert_eq!(completed(ptr), 5);

            // A new wait for the same threshold must settle again.
            let mut settled = false;
            let hr = wait_null_event_with(ptr, 10, || {
                settled = true;
                set(ptr, 10);
            });
            let _ = send.send((hr, settled));
        });
        assert_eq!(returned.recv_timeout(HANG_GUARD), Ok((S_OK, true)));
    }

    #[test]
    fn sleeping_null_event_remembers_a_threshold_reached_before_rewind() {
        let f = Arc::new(TestFence::new(0));
        let waiting = Arc::clone(&f);
        let (send, returned) = mpsc::channel();
        std::thread::spawn(move || {
            let hr = wait_null_event_with(waiting.ptr(), 10, || {});
            let _ = send.send(hr);
        });
        f.wait_until_blocked(1);

        let fence = fence(f.ptr());
        {
            // Hold the predicate lock across both publications so even a
            // spurious wake cannot let the waiter see the passing 10.
            let mut waiters = fence.waiters.lock().unwrap();
            assert!(publish_locked(f.ptr(), 10, true, &mut waiters).is_empty());
            assert!(publish_locked(f.ptr(), 5, true, &mut waiters).is_empty());
        }
        fence.changed.notify_all();
        assert_eq!(returned.recv_timeout(HANG_GUARD), Ok(S_OK));
        assert_eq!(completed(f.ptr()), 5);
    }

    #[test]
    fn cancelling_a_wait_keeps_its_peer_and_direct_writes_still_count() {
        let f = TestFence::new(0);
        let register = |target| FenceWait::register(f.ptr(), target, false).expect("fence below target");
        let first = register(10);
        let peer = register(10);
        let higher = register(11);
        drop(first);
        let fence = fence(f.ptr());
        assert_eq!(fence.waiters.lock().unwrap().len(), 2);
        set(f.ptr(), 10);
        store(f.ptr(), 5, true);
        assert!(peer.met());
        assert!(!higher.met());
        // A list writing the value without a call to set.
        // Release pairs with the Acquire load in value.
        fence.value.store(11, Ordering::Release);
        assert!(higher.met());
        drop(higher);
        assert!(fence.waiters.lock().unwrap().is_empty());
    }

    #[test]
    fn non_null_event_registration_and_signal_behavior_unchanged() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = TestFence::new(1);
        // SAFETY: creating an unnamed manual-reset Win32 event.
        let ev_already = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        let ev_later = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!ev_already.is_null() && !ev_later.is_null());

        assert_eq!(set_event_on_completion(f.ptr(), 1, ev_already), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(ev_already, 0) }, WAIT_OBJECT_0);

        assert_eq!(set_event_on_completion(f.ptr(), 4, ev_later), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(ev_later, 0) }, WAIT_TIMEOUT);

        set(f.ptr(), 4);
        store(f.ptr(), 1, true);
        assert_eq!(completed(f.ptr()), 1);
        assert_eq!(unsafe { WaitForSingleObject(ev_later, 1000) }, WAIT_OBJECT_0);

        unsafe {
            CloseHandle(ev_already);
            CloseHandle(ev_later);
        }
    }

    /// An event added while another thread moves the fence to its value is
    /// set either way (events are set after the lock is let go), and only
    /// the events reached leave the list.
    #[test]
    fn events_added_while_the_fence_moves_are_never_lost() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = Arc::new(TestFence::new(0));
        // SAFETY: creating an unnamed manual-reset Win32 event.
        let far = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!far.is_null());
        assert_eq!(set_event_on_completion(f.ptr(), u64::MAX, far), S_OK);
        for value in 1..=300u64 {
            // SAFETY: creating an unnamed manual-reset Win32 event.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            assert!(!event.is_null());
            let mover = {
                let f = Arc::clone(&f);
                std::thread::spawn(move || set(f.ptr(), value))
            };
            assert_eq!(set_event_on_completion(f.ptr(), value, event), S_OK);
            mover.join().unwrap();
            assert_eq!(unsafe { WaitForSingleObject(event, 5000) }, WAIT_OBJECT_0, "value {value}: event lost");
            // SAFETY: our own event, waited for.
            unsafe { CloseHandle(event) };
        }
        let left: Vec<u64> = fence(f.ptr()).waiters.lock().unwrap().iter().map(|w| w.0).collect();
        assert_eq!(left, [u64::MAX], "only the event not reached is left");
        assert_eq!(unsafe { WaitForSingleObject(far, 0) }, WAIT_TIMEOUT);
        set(f.ptr(), u64::MAX);
        assert_eq!(unsafe { WaitForSingleObject(far, 0) }, WAIT_OBJECT_0);
        assert!(fence(f.ptr()).waiters.lock().unwrap().is_empty());
        // SAFETY: our own event, set.
        unsafe { CloseHandle(far) };
    }
}
