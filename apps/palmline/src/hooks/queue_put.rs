//! The title's put of an entry into one of its queues (+0x2425D0 in the
//! retail build): the threads that put go one at a time behind a lock,
//! asleep while they wait, instead of spinning for their place
//! (`PALMLINE_QUEUE_PUT_LOCK`, on unless `0`).
//!
//! The put hands out places with one counter and opens them in the same
//! order with a second; a thread whose place is not next tries again at
//! once, without a pause. When the thread ahead of it loses its core, every
//! other thread that puts spins at the same priority and the one they all
//! wait for does not run: a freeze of a third of a second had eight workers
//! in that loop for most of it. Behind the lock only one thread at a time
//! takes a place, so the one ahead is never kept from its core by the
//! others. A put made inside another on the same thread (an entry whose put
//! puts another) takes no lock of its own.
//!
//! On unless turned off ([`ON_BY_DEFAULT`]): at the house, two runs a side,
//! the frame rate was the same with it (48.8 and 49.8 fps against 47.9 and
//! 48.2 without).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, TryLockError};

const SWITCH: &str = "PALMLINE_QUEUE_PUT_LOCK";

/// Whether the lock is placed when [`SWITCH`] is unset.
const ON_BY_DEFAULT: bool = true;

/// The put as it was.
static QUEUE_PUT: AtomicUsize = AtomicUsize::new(0);

/// The turn: held by the one thread that puts.
static TURN: Mutex<()> = Mutex::new(());

/// Puts through the lock, and those of them that found another thread
/// holding it.
static PUTS: AtomicU64 = AtomicU64::new(0);
static WAITED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// This thread holds the turn (a put inside its own put).
    static HAS_TURN: Cell<bool> = const { Cell::new(false) };
}

/// `put` run with this thread's turn: at once if the thread has it already,
/// else once the lock is free.
fn in_turn<R>(put: impl FnOnce() -> R) -> R {
    if HAS_TURN.get() {
        return put();
    }
    let held = match TURN.try_lock() {
        Ok(held) => held,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            let waited = WAITED.fetch_add(1, Ordering::Relaxed) + 1;
            if waited.is_power_of_two() {
                tracing::debug!(
                    "queue put: found another thread putting {waited} times so far, of {} puts",
                    PUTS.load(Ordering::Relaxed) + 1
                );
            }
            TURN.lock().unwrap_or_else(|e| e.into_inner())
        }
    };
    PUTS.fetch_add(1, Ordering::Relaxed);
    /// Gives the turn back however `put` ends.
    struct Turn;
    impl Drop for Turn {
        fn drop(&mut self) {
            HAS_TURN.set(false);
        }
    }
    HAS_TURN.set(true);
    let turn = Turn;
    let result = put();
    drop(turn);
    drop(held);
    result
}

/// In place of the put: the function as it was, in this thread's turn. Its
/// four argument registers are passed on as they come (it takes two), so
/// nothing of the call is lost whatever it reads; `rax` comes back as it
/// returns it.
extern "system" fn queue_putting(queue: u64, entry: u64, r8: u64, r9: u64) -> u64 {
    // SAFETY: the function as it was, with integer arguments in the four
    // argument registers.
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(QUEUE_PUT.load(Ordering::Acquire)) };
    in_turn(|| original(queue, entry, r8, r9))
}

/// Detours the title's queue put in the image at `base`, if it is a build we
/// have it for and [`SWITCH`] does not turn it off, so that the threads that put take
/// their places one at a time. Call before the title runs.
pub fn queue_put(blake3_hex: &str, base: usize) {
    if !palmline_core::switch::asked(SWITCH).unwrap_or(ON_BY_DEFAULT) {
        tracing::info!("queue put: the title's own ({SWITCH}=0)");
        return;
    }
    let Some(put) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.queue_put) else {
        tracing::warn!("hook: none for this build (queue put): threads putting entries in spin for their turn");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`; the displaced bytes are compared first, and no title code runs
    // yet.
    match unsafe {
        palmline_loader::detour(base + put.rva, put.entry, put.rip_relative, queue_putting as *const () as usize, &QUEUE_PUT)
    } {
        Ok(()) => tracing::info!(
            "hook: threads putting entries in a queue of the title take their turns behind a lock (title+{:#x}, {SWITCH})",
            put.rva
        ),
        Err(e) => tracing::warn!("hook: queue put at title+{:#x} not placed: {e}; its threads spin for their turn", put.rva),
    }
}

#[cfg(test)]
mod tests {
    use super::in_turn;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// However many threads put, one at a time is inside.
    #[test]
    fn one_thread_at_a_time_puts() {
        let inside = AtomicUsize::new(0);
        let puts = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..2000 {
                        in_turn(|| {
                            assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                            puts.fetch_add(1, Ordering::Relaxed);
                            inside.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                });
            }
        });
        assert_eq!(puts.load(Ordering::Relaxed), 8 * 2000);
    }

    /// A put inside a put on the same thread does not wait for itself, and
    /// the turn is given back after the outer one.
    #[test]
    fn a_put_inside_a_put_does_not_wait_for_itself() {
        assert_eq!(in_turn(|| in_turn(|| 1) + 1), 2);
        let other = std::thread::spawn(|| in_turn(|| 3));
        assert_eq!(other.join().unwrap(), 3);
        assert!(!super::HAS_TURN.get());
    }
}
