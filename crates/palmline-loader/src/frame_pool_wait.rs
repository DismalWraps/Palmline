//! The title's frame pools, asked before their set-up wrote them: the
//! allocation waits for the set-up instead of stopping the start.
//!
//! The title's frame pools (six) hand out memory between a low and a high
//! mark held in one word a pool, which the pools' set-up writes first and
//! each frame's start writes again. An allocation reads its pool's word once
//! (`r14`, the pool's number in `r12`); with no room between the marks it
//! logs, breaks with an `int3` (`0x80000003`, fatal without a debugger) and
//! compares the same two numbers again, so a debugger that continues it never
//! gets it further.
//!
//! At the start a thread can bind a global table, which allocates there,
//! before the set-up on another thread has written the word: it reads 0, no
//! pool at all, and the start ends at that break (about one start in 22 on
//! the PC this was found on, with the stack of players' "Game Init, frame 0"
//! stops). For exactly that, the word read as 0 at that break with a pool
//! number the title has, the handler here waits until the word is written,
//! 1 ms at a time for at most [`WAIT_MOST`], and has the allocation go on
//! from behind its read with the word as it is then. A pool that is set up
//! and full (its word read as written) is left to the title as before, and
//! so is a word still 0 after the wait.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{EXCEPTION_BREAKPOINT, GetLastError, NTSTATUS};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    PVECTORED_EXCEPTION_HANDLER,
};

use crate::frame_batch_take::LastErrorOnExit;

/// How long an allocation that found its pool never set up waits for the
/// set-up. It runs on another thread at the start and takes milliseconds.
pub const WAIT_MOST: Duration = Duration::from_secs(10);

/// Where the allocation breaks and where it goes on, as addresses in the
/// mapped image (`palmline_game::hooks::FramePoolWait`).
#[derive(Debug, Clone, Copy)]
pub struct PoolWait {
    /// The `int3` of the allocation's "no room".
    pub breaks: usize,
    /// Behind the read of the pool's word and the test of a flag set on the
    /// way to the break: the allocation goes on there with the word in `r14`.
    pub goes_on: usize,
    /// The pools' words (u64 each, by pool number), and how many pools there
    /// are.
    pub states: usize,
    pub pools: u64,
}

impl PoolWait {
    /// Whether a breakpoint at `at` with these registers is the allocation's
    /// with a pool that was never set up: the word read as 0 (`r14`), a pool
    /// number the title has (`r12`).
    fn never_set_up(&self, at: usize, r12: u64, r14: u64) -> bool {
        (at == self.breaks || at == self.breaks + 1) && r14 == 0 && r12 < self.pools
    }

    /// The address of pool `pool`'s word.
    fn word(&self, pool: u64) -> usize {
        self.states + pool as usize * 8
    }
}

/// The word `state` gives once it is written (not 0), looked at a
/// millisecond apart for at most `most`; `None` when it stays 0 that long.
fn wait_for_word(state: impl Fn() -> u64, most: Duration) -> (Duration, Option<u64>) {
    let start = Instant::now();
    loop {
        let now = state();
        if now != 0 {
            return (start.elapsed(), Some(now));
        }
        let waited = start.elapsed();
        if waited >= most {
            return (waited, None);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The break the handler acts for: set before the handler is registered,
/// taken back when the registration fails. Null: none.
static WAIT: AtomicPtr<PoolWait> = AtomicPtr::new(null_mut());
/// Allocations sent on so far.
static CAUGHT: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn on_break(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: passed on as the system gave it.
    unsafe { on_break_within(info, WAIT_MOST) }
}

/// [`on_break`], waiting at most `most`.
///
/// # Safety
/// `info` is an exception being dispatched, as a handler is given it.
unsafe fn on_break_within(info: *mut EXCEPTION_POINTERS, most: Duration) -> i32 {
    // SAFETY: the system passes the exception being dispatched; the record
    // first, so that any other exception reads nothing more.
    let record = unsafe { &*(*info).ExceptionRecord };
    if record.ExceptionCode != EXCEPTION_BREAKPOINT as NTSTATUS {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let wait = WAIT.load(Ordering::Acquire);
    if wait.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: a wait stored in WAIT is never freed while a handler is
    // registered (`install_with` frees it only when the registration failed).
    let wait = unsafe { &*wait };
    // SAFETY: the context of the thread that raised the exception.
    let context = unsafe { &mut *(*info).ContextRecord };
    if !wait.never_set_up(record.ExceptionAddress as usize, context.R12, context.R14) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // The wait and the log lines run between two of the title's
    // instructions: the thread's last error is put back as it was.
    // SAFETY: plain reads and writes of the calling thread's own value.
    let _last_error = unsafe { LastErrorOnExit(GetLastError()) };
    let word = wait.word(context.R12);
    // SAFETY: the pools' words lie in the image's data, aligned (`install`'s
    // contract); the set-up writes them from another thread.
    let state = || unsafe { (*(word as *const AtomicU64)).load(Ordering::Acquire) };
    let (waited, written) = wait_for_word(state, most);
    let Some(written) = written else {
        tracing::error!(
            pool = context.R12,
            "frame pools: an allocation asked a pool that was never set up, and it still is not after {} ms; \
             the title's stop stands",
            most.as_millis()
        );
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if CAUGHT.fetch_add(1, Ordering::Relaxed) < 8 {
        tracing::warn!(
            pool = context.R12,
            waited_ms = waited.as_millis() as u64,
            "frame pools: an allocation asked a pool before its set-up had written it; it waited for the set-up and goes on"
        );
    }
    context.R14 = written;
    context.Rip = wait.goes_on as u64;
    EXCEPTION_CONTINUE_EXECUTION
}

/// What [`install`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    /// The handler is registered.
    Done,
    /// A handler was registered before; nothing changed.
    AlreadyInstalled,
    /// The system did not register the handler: the start still stops there.
    RegistrationFailed,
}

/// Serializes installs: the wait is published before the system registers
/// the handler, and a registration that fails takes it back. The exception
/// path never takes this lock.
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

/// Puts the handler in, once.
///
/// # Safety
/// `wait` is for the mapped image: `breaks` the allocation's `int3`, from
/// whose function `goes_on` lies behind the read of `r14` (the pool's word,
/// by `r12`) with nothing from there to the break that `goes_on` does not
/// make again, and `states` the pools' words in its data.
pub unsafe fn install(wait: PoolWait) -> Install {
    install_with(wait, |handler| {
        // Ahead of the crash report's handler, which reports this breakpoint
        // as a first-chance exception.
        // SAFETY: the handler reads the record and the pools' words, and
        // changes the context only of the one breakpoint it knows.
        unsafe { AddVectoredExceptionHandler(1, handler) }
    })
}

fn install_with(wait: PoolWait, register: impl FnOnce(PVECTORED_EXCEPTION_HANDLER) -> *mut c_void) -> Install {
    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let fresh = Box::into_raw(Box::new(wait));
    if WAIT.compare_exchange(null_mut(), fresh, Ordering::AcqRel, Ordering::Acquire).is_err() {
        // SAFETY: ours, never stored.
        drop(unsafe { Box::from_raw(fresh) });
        return Install::AlreadyInstalled;
    }
    if register(Some(on_break)).is_null() {
        WAIT.store(null_mut(), Ordering::Release);
        // SAFETY: ours, and no longer stored.
        drop(unsafe { Box::from_raw(fresh) });
        return Install::RegistrationFailed;
    }
    Install::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests of the process-wide `WAIT` take turns.
    static TEST_WAIT_LOCK: Mutex<()> = Mutex::new(());

    const AT: usize = 0x1_4003_1F50;

    fn pool_wait(states: usize) -> PoolWait {
        PoolWait { breaks: AT, goes_on: 0x1_4003_1EF4, states, pools: 6 }
    }

    #[test]
    fn only_the_break_with_a_pool_read_as_never_set_up_is_taken() {
        let w = pool_wait(0);
        assert!(w.never_set_up(AT, 1, 0));
        assert!(w.never_set_up(AT + 1, 5, 0), "reported just past the int3");
        assert!(!w.never_set_up(AT, 1, 0x0040_0000_0000_0000), "a pool set up and full");
        assert!(!w.never_set_up(AT, 6, 0), "a pool number the title has none of");
        assert!(!w.never_set_up(AT + 2, 1, 0), "another int3");
        assert!(!w.never_set_up(0x1_4000_1000, 1, 0), "a breakpoint elsewhere");
        assert_eq!(w.word(2) - w.states, 16);
    }

    #[test]
    fn a_word_written_already_is_taken_at_once() {
        let looks = std::cell::Cell::new(0);
        let (_, written) = wait_for_word(
            || {
                looks.set(looks.get() + 1);
                0x4000_0000_0000_0000
            },
            Duration::ZERO,
        );
        assert_eq!((written, looks.get()), (Some(0x4000_0000_0000_0000), 1));
    }

    #[test]
    fn a_word_written_by_another_thread_is_waited_for() {
        let word = std::sync::Arc::new(AtomicU64::new(0));
        let writer = {
            let word = word.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                word.store(0x0010_0000_0000_0000, Ordering::Release);
            })
        };
        let (waited, written) = wait_for_word(|| word.load(Ordering::Acquire), Duration::from_secs(5));
        writer.join().unwrap();
        assert_eq!(written, Some(0x0010_0000_0000_0000));
        assert!(waited >= Duration::from_millis(15), "{waited:?}");
    }

    #[test]
    fn a_word_never_written_is_given_up_after_the_most_and_not_before() {
        let most = Duration::from_millis(30);
        let (waited, written) = wait_for_word(|| 0, most);
        assert_eq!(written, None);
        assert!(waited >= most, "{waited:?}");
    }

    /// `on_break_within` with a fabricated exception: what it returns and
    /// the `rip` and `r14` it leaves.
    fn break_within(code: NTSTATUS, at: usize, r12: u64, r14: u64, most: Duration) -> (i32, u64, u64) {
        use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};
        // SAFETY: plain data; zero is a valid value for every field used.
        let (mut record, mut context): (EXCEPTION_RECORD, CONTEXT) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
        record.ExceptionCode = code;
        record.ExceptionAddress = at as *mut c_void;
        context.R12 = r12;
        context.R14 = r14;
        context.Rip = at as u64;
        let mut info = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut context };
        // SAFETY: the record and context live across the call.
        let returned = unsafe { on_break_within(&mut info, most) };
        (returned, context.Rip, context.R14)
    }

    /// The registration and the handler in one test: both use the one
    /// global the handler reads.
    #[test]
    fn the_handler_sends_on_only_the_allocation_of_a_pool_never_set_up_once_it_is() {
        let _serial = TEST_WAIT_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        WAIT.store(null_mut(), Ordering::Release);
        // The six words, pool 1's written, pool 2's not.
        let words: &'static [AtomicU64; 6] = Box::leak(Box::new(std::array::from_fn(|_| AtomicU64::new(0))));
        words[1].store(0x0040_0000_0000_0000, Ordering::Release);
        let w = pool_wait(words.as_ptr() as usize);
        assert_eq!(install_with(w, |_| null_mut()), Install::RegistrationFailed);
        assert!(WAIT.load(Ordering::Acquire).is_null(), "a failed registration takes the wait back");
        assert_eq!(install_with(w, |_| std::ptr::dangling_mut::<c_void>()), Install::Done);
        assert_eq!(install_with(w, |_| unreachable!()), Install::AlreadyInstalled);
        let short = Duration::from_millis(5);
        // Pool 1 read as 0 and written since: on behind the read, with the word.
        assert_eq!(
            break_within(EXCEPTION_BREAKPOINT as NTSTATUS, AT, 1, 0, short),
            (EXCEPTION_CONTINUE_EXECUTION, w.goes_on as u64, 0x0040_0000_0000_0000)
        );
        // Pool 2 still 0 after the wait: the stop stands, nothing changed.
        assert_eq!(break_within(EXCEPTION_BREAKPOINT as NTSTATUS, AT, 2, 0, short), (EXCEPTION_CONTINUE_SEARCH, AT as u64, 0));
        // A full pool, another place, another exception: not touched.
        assert_eq!(break_within(EXCEPTION_BREAKPOINT as NTSTATUS, AT, 1, 7, short), (EXCEPTION_CONTINUE_SEARCH, AT as u64, 7));
        assert_eq!(break_within(EXCEPTION_BREAKPOINT as NTSTATUS, AT + 8, 1, 0, short), (EXCEPTION_CONTINUE_SEARCH, (AT + 8) as u64, 0));
        assert_eq!(break_within(0xC000_0005_u32 as NTSTATUS, AT, 1, 0, short), (EXCEPTION_CONTINUE_SEARCH, AT as u64, 0));
        WAIT.store(null_mut(), Ordering::Release);
    }
}
