//! The trainer's way onto the game's task queue: the jobs (`super::jobs`)
//! run where the game's own cheats run, in phase 4 of its task queue
//! (`palmline_game::title_code::TASK_QUEUE`, `CHEAT_PHASE`), not right after
//! the in-game tick where the script commands run.
//!
//! [`hand`] gives the game's task-queue function a closure (four words:
//! its capture, the function to call, the capture's copy, its finish) whose
//! capture is a ticket number. The function runs it at once when the
//! calling thread has no task queues or is in that phase already, else it
//! puts it on the thread's phase-4 queue and the game runs it there; either
//! way [`entry`] then runs every job waiting (`super::run_jobs`). The same
//! closure shape and copy helpers as ReVictory's (`rv/cheats.rs`
//! `hand_to_game`); the jobs never take a lock the tick holds across this
//! call.
//!
//! One closure is out at a time; if the game has not run it after
//! [`STALE`], another is handed (a late one finds nothing to do). The first
//! closure run at once and the first run later are each logged with their
//! thread, so a run shows which way this game took.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use palmline_game::title_code as t;

/// How long a closure may be out before another is handed.
pub(crate) const STALE: Duration = Duration::from_secs(1);

/// A closure as the game's task queue takes it.
#[repr(C)]
struct Closure {
    data: *const u8,
    invoke: usize,
    manage: usize,
    finish: usize,
}

/// The task-queue function and the closure's helpers, checked at the start.
struct Queue {
    run_in_phase: usize,
    copy_u32: usize,
    nothing: usize,
}

static QUEUE: OnceLock<Queue> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
/// Milliseconds since [`START`] (plus one) when the closure out was handed; 0: none out.
static OUT_SINCE: AtomicU64 = AtomicU64::new(0);
static TICKET: AtomicU32 = AtomicU32::new(0);
static SAID_AT_ONCE: AtomicBool = AtomicBool::new(false);
static SAID_LATER: AtomicBool = AtomicBool::new(false);
static SAID_STALE: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// This thread is inside the task-queue function, handing a closure.
    static HANDING: Cell<bool> = const { Cell::new(false) };
}

/// Arms the hand-off with the checked addresses of the task-queue function,
/// the 4-byte capture copy and the empty finish.
pub(crate) fn arm(run_in_phase: usize, copy_u32: usize, nothing: usize) {
    let _ = START.set(Instant::now());
    let _ = QUEUE.set(Queue { run_in_phase, copy_u32, nothing });
}

fn millis() -> u64 {
    START.get().map_or(0, |s| s.elapsed().as_millis() as u64) + 1
}

/// Whether a closure should be handed now: none is out, or the one out is stale.
fn due(out_since: u64, now: u64) -> bool {
    out_since == 0 || now.saturating_sub(out_since) >= STALE.as_millis() as u64
}

/// Hands the waiting jobs to the game's task queue, unless a closure is out
/// already. On the title's update thread, with no trainer lock held: the
/// game may run the closure before this returns.
pub(crate) fn hand() {
    let Some(q) = QUEUE.get() else { return };
    let now = millis();
    let out = OUT_SINCE.load(Ordering::Acquire);
    if !due(out, now) {
        return;
    }
    if out != 0 && !SAID_STALE.swap(true, Ordering::Relaxed) {
        tracing::warn!("trainer: the game's task queue did not run the trainer's work within {} s; handed again", STALE.as_secs());
    }
    OUT_SINCE.store(now, Ordering::Release);
    let ticket = TICKET.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let closure = Closure { data: (&ticket as *const u32).cast(), invoke: entry as *const () as usize, manage: q.copy_u32, finish: q.nothing };
    type RunInPhase = unsafe extern "system" fn(i32, *const Closure);
    // SAFETY: the game's task-queue function, checked against this image at
    // the start, called as its own cheats call it: the phase and a closure
    // whose 4-byte capture it copies (with the checked copy) before it returns.
    let run_in_phase: RunInPhase = unsafe { std::mem::transmute::<usize, RunInPhase>(q.run_in_phase) };
    HANDING.with(|h| h.set(true));
    unsafe { run_in_phase(t::CHEAT_PHASE, &closure) };
    HANDING.with(|h| h.set(false));
}

/// What the game calls with the closure's capture.
extern "system" fn entry(ticket: *const u32) {
    let at_once = HANDING.with(Cell::get);
    // SAFETY: the capture the game copied from ours (or ours, run at once).
    let ticket = if ticket.is_null() { 0 } else { unsafe { ticket.read_unaligned() } };
    let said = if at_once { &SAID_AT_ONCE } else { &SAID_LATER };
    if !said.swap(true, Ordering::Relaxed) {
        tracing::info!(
            "trainer: the game's task queue ran the trainer's work (closure {ticket}) {} on thread {}",
            if at_once { "at once, inside the hand-off (this thread has no phase-4 queue or is in that phase)" } else { "from its phase-4 queue" },
            thread_id()
        );
    }
    OUT_SINCE.store(0, Ordering::Release);
    if std::panic::catch_unwind(super::run_jobs).is_err() {
        tracing::error!("trainer: a job panicked; the rest of this round is dropped");
    }
}

#[cfg(windows)]
fn thread_id() -> u32 {
    // SAFETY: no arguments, no state.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

#[cfg(not(windows))]
fn thread_id() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_closure_is_out_at_a_time_until_it_is_stale() {
        assert!(due(0, 5));
        assert!(!due(100, 100));
        assert!(!due(100, 100 + STALE.as_millis() as u64 - 1));
        assert!(due(100, 100 + STALE.as_millis() as u64));
    }

    #[test]
    fn the_closure_is_four_words() {
        assert_eq!(std::mem::size_of::<Closure>(), 32);
        assert_eq!(std::mem::align_of::<Closure>(), 8);
    }
}
