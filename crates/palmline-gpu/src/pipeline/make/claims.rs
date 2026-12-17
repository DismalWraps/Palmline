//! A pipeline claimed by the thread that waits for it and made there, and
//! the waits on past the frame's budget for what a draw would write.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::Pending;
use super::hold::finished;
use super::priority::boost_maker;
use super::waits::{BLOCKED_US, DONE, waiting_for, waits};
use super::workers::{
    AVAILABLE, Claimed, CompilePermit, Holder, LEFT_TO_WORKERS, MAKING, QUEUE, QUEUED, Queue, REQUESTED,
    title_compile_limit,
};

/// The waits past the frame's budget ([`wait_lasting`]) go only to work
/// the title asks for once (as first made they did not):
///
/// - Only in the frame a pipeline is first asked for. A program the title
///   runs every frame asks again in the next one and loses one frame's
///   output; one it runs once has no next frame. At world entry in one cold run
///   753 pipelines' lasting work and 562 others
///   were dropped in one frame; "made after drops" showed most of them
///   running every frame (CS_ComputeImposterTransform: 16,294 dispatches
///   dropped over 54 frames), and 15 of the 17 waits were lost, at
///   4 s a frame, until the 60 s the run had were gone.
/// - The pipeline waited for goes to the front of the queue: it waited
///   behind the 1,145 asked for before it, which a 4 s wait cannot outlast.
/// - In place of 60 s per run: waits bank a quarter of the time that
///   passes, up to this, so later once-work (a character baked as it
///   streams in) still finds some, and frames are held for no more than a
///   quarter of any long stretch.
const LASTING_BANK: Duration = Duration::from_secs(8);

/// Puts `p`, asked for and not taken by a worker yet, at the front of the queue.
pub(super) fn bump(p: &Arc<Pending>) {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if p.queue_state.load(Ordering::Relaxed) == REQUESTED {
        // The entry further back is passed over once a worker has taken it.
        queue.requested.push_front(p.clone());
    }
}

/// A draw or dispatch keeps what it would write when its pipeline is still
/// being made:
///
/// - A graphics pipeline no worker has taken yet is made by the title's
///   thread that waits for it, within the frame's wait ([`wait`]), not
///   behind the queued ones, while a compile permit is free for it. In one
///   run the workers were
///   at the compute programs a change had made new (1,757 queued), and the
///   decoration bake's first draw (`PS_BakeDecorations`) waited
///   its 500 ms for one of them to come free and was dropped: its pipeline
///   was made 0.8 s after its first bind, the driver's part in 11 ms.
///   Graphics pipelines took a driver at most 2.1 s in those runs
///   (90% under 0.45 s); compute pipelines up to 14 s (90% under 2.6 s),
///   and are left to the workers.
/// - A draw or dispatch whose loss lasts ([`Pending::lasting`]) waits on
///   past the frame's wait ([`wait_lasting`]).
///
/// Takes `p` from the queue for the calling thread to make, if it is queued,
/// no worker has taken it (`Queue::pop_with` passes it over then) and a title
/// thread's compile permit is free (`PermitLimits::inline`): each compile
/// beside the workers' holds driver memory of its own and slows the others.
/// Without a permit it stays queued, asked for, for a worker.
pub(super) fn claim(p: &Pending) -> Claimed<'static> {
    claim_in(&QUEUE, &AVAILABLE, p)
}

/// [`claim`] on `queue`; the permit wakes `available`'s waiters when given back.
pub(super) fn claim_in<'a>(queue: &'a Mutex<Queue>, available: &'a Condvar, p: &Pending) -> Claimed<'a> {
    {
        let mut held = queue.lock().unwrap_or_else(|e| e.into_inner());
        let state = p.queue_state.load(Ordering::Relaxed);
        if state != QUEUED && state != REQUESTED {
            return Claimed::NotQueued;
        }
        if !held.permits.admits_inline() {
            return Claimed::NoPermit;
        }
        held.permits.take_inline();
        p.queue_state.store(MAKING, Ordering::Relaxed);
    }
    Claimed::Here(CompilePermit {
        queue,
        available,
        holder: Holder::TitleThread,
    })
}

/// Takes `p` from the queue without a compile permit when
/// `PALMLINE_TITLE_COMPILE_LIMIT=0`, restoring unbounded inline compilation.
pub(super) fn claim_unbounded(p: &Pending) -> bool {
    claim_unbounded_in(&QUEUE, p)
}

pub(super) fn claim_unbounded_in(queue: &Mutex<Queue>, p: &Pending) -> bool {
    let _held = queue.lock().unwrap_or_else(|e| e.into_inner());
    let state = p.queue_state.load(Ordering::Relaxed);
    if state != QUEUED && state != REQUESTED {
        return false;
    }
    p.queue_state.store(MAKING, Ordering::Relaxed);
    true
}

/// Makes `p` on this thread (under `permit` when `PALMLINE_TITLE_COMPILE_LIMIT` is
/// on, given back once made): counted as a worker counts it,
/// and the last one made says the queue ran out as a worker would (in one run
/// title threads made the last ones of world entry, and the "all
/// made" line after it never came).
///
/// Its creation counts towards the in-play split as a worker's does: the
/// wait that called it marked it waited for first (`waiting_for`,
/// [`crate::pipeline::blobs::in_play`]).
pub(super) fn make_here(p: &Pending, permit: Option<CompilePermit<'_>>) {
    HERE_NOW.fetch_add(1, Ordering::Relaxed);
    let began = super::contention::title_begins();
    crate::pipeline::spent::cpu_timed(|| p.make(None));
    drop(permit);
    super::contention::title_ends(p, began);
    HERE_NOW.fetch_sub(1, Ordering::Relaxed);
    MADE_HERE.fetch_add(1, Ordering::Relaxed);
    finished();
}

/// Makes graphics pipeline `p` on this thread if [`claim`] gives it to it (or
/// without a permit when `PALMLINE_TITLE_COMPILE_LIMIT=0`); else, or for a
/// compute pipeline, puts it at the front of the queue, for the next worker
/// with a permit. Whether it made it.
pub(super) fn make_here_or_bump(p: &Arc<Pending>) -> bool {
    if !p.computes() {
        if !title_compile_limit() {
            if claim_unbounded(p) {
                make_here(p, None);
                return true;
            }
        } else {
            match claim(p) {
                Claimed::Here(permit) => {
                    make_here(p, Some(permit));
                    return true;
                }
                Claimed::NoPermit => {
                    LEFT_TO_WORKERS.fetch_add(1, Ordering::Relaxed);
                }
                Claimed::NotQueued => {}
            }
        }
    }
    bump(p);
    false
}

/// Pipelines made by the title's threads that waited for them ([`claim`]).
pub(super) static MADE_HERE: AtomicU64 = AtomicU64::new(0);

/// Title threads making a pipeline now ([`make_here`]), workers making one
/// now, and workers started ([`workers`]).
pub(super) static HERE_NOW: AtomicU64 = AtomicU64::new(0);

pub(super) static BUSY: AtomicU64 = AtomicU64::new(0);

pub(super) static WORKERS: AtomicU64 = AtomicU64::new(0);

/// Pipelines being made now, by workers and by title threads.
pub(crate) fn making_now() -> u64 {
    BUSY.load(Ordering::Relaxed) + HERE_NOW.load(Ordering::Relaxed)
}

/// What all of a frame's waits past its budget may take ([`wait_lasting`]).
const LASTING_FRAME: Duration = Duration::from_secs(4);

/// Waits on for `p` after the frame's budget ([`wait`]) when what its draw
/// or dispatch writes would be lost for good: up to [`LASTING_FRAME`] for
/// all of a frame's such waits together, and what is banked
/// ([`LASTING_BANK`]), so no frame is held anywhere near the title's watchdog (about 30 s
/// without its main thread advancing, `palmline-loader` `hooks`). A compute
/// pipeline is waited for, not made here: one can take a driver many
/// seconds, and a wait can end.
pub(super) fn wait_lasting(p: &Arc<Pending>, frame: u64) {
    let _zone = palmline_tracy::zone!("pipeline: wait past the frame's budget");
    /// The frame `frame_spent` is of; what was taken of it; what is
    /// banked ([`LASTING_BANK`]) and when that was last counted.
    struct Spent {
        frame: u64,
        frame_spent: Duration,
        bank: Option<(Duration, Instant)>,
    }
    static SPENT: Mutex<Spent> = Mutex::new(Spent {
        frame: u64::MAX,
        frame_spent: Duration::ZERO,
        bank: None,
    });
    let left = {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame != frame {
            (spent.frame, spent.frame_spent) = (frame, Duration::ZERO);
        }
        let now = Instant::now();
        let (banked, at) = spent.bank.unwrap_or((LASTING_BANK, now));
        let room = (banked + now.duration_since(at) / 4).min(LASTING_BANK);
        spent.bank = Some((room, now));
        let left = LASTING_FRAME.saturating_sub(spent.frame_spent).min(room);
        spent.frame_spent += left;
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = banked.saturating_sub(left);
        }
        left
    };
    if left.is_zero() {
        return;
    }
    waiting_for(p);
    let started = Instant::now();
    waits().begin();
    if !make_here_or_bump(p) {
        until_made(p, left);
    }
    let whole = started.elapsed();
    BLOCKED_US.fetch_add(whole.as_micros() as u64, Ordering::Relaxed);
    waits().end(whole.as_micros() as u64);
    let waited = whole.min(left);
    {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame == frame {
            spent.frame_spent = spent.frame_spent.saturating_sub(left - waited);
        }
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = (*banked + (left - waited)).min(LASTING_BANK);
        }
    }
    let kept = p.made.get().is_some();
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::debug!(
            frame,
            ms = waited.as_millis() as u64,
            kept,
            "pipeline: a draw or dispatch whose loss would last waited for it past the frame's budget (the first)"
        );
    });
    KEPT[usize::from(!kept)].fetch_add(1, Ordering::Relaxed);
    KEPT_MS.fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
}

/// Waits past the frames' budgets ([`wait_lasting`]) that ended with the
/// pipeline made, and those that did not; and their milliseconds.
pub(super) static KEPT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(super) static KEPT_MS: AtomicU64 = AtomicU64::new(0);

/// Waits until `p` is made or `left` has passed. At each wake the worker
/// making it, once one has taken it, is raised to normal priority
/// ([`boost_maker`]), outside `DONE`'s lock; `made` is looked at under the
/// lock before each wait, and set before the lock is taken to notify, so no
/// notification is missed. A pipeline still queued when the wait begins has
/// no maker to raise, and the next wake may be its own completion: the
/// worker that takes it raises itself then, the ask being made before
/// ([`boost_on_pop`]).
pub(super) fn until_made(p: &Pending, left: Duration) {
    let started = Instant::now();
    let (lock, done) = &DONE;
    loop {
        boost_maker(p);
        let held = lock.lock().unwrap_or_else(|e| e.into_inner());
        if p.made.get().is_some() {
            break;
        }
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        let _ = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner());
    }
}
