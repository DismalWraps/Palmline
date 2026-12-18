//! The queue of pipelines to make and the workers that make them: how
//! many, their stacks, their makers' marks, and the line when they run out;
//! the background's lanes and workers (`super::background`).

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::affinity;

use super::Pending;
use super::claims::{BUSY, KEPT, KEPT_MS, MADE_HERE, WORKERS};
use super::creation::CREATED;
use super::guard::{
    guard_on, Compile, GUARD_CAUGHT, NEXT_SLOT, SKIPPED_BAD, WORKER_SLOT, amd_host, guard_start,
};
use super::hold::{finished, warming_up};
use super::priority::{
    BOOSTED, BOOSTS, BOOST_NONE, PRIORITY_LOCKS, after_made, boost_on_pop, keep_full_speed, register_worker,
    set_own_priority, set_own_thread_priority, worker_id,
};
use super::residency::{KEPT_COMPUTE, KEPT_FOR_DRAWS, RELEASED, configured_preload_threads};
use super::waits::{SHORT, WAITING, blocked_ms};
use super::watchdog::FEEDS;

/// Where a pipeline stands with the makers.
pub(super) const NOT_QUEUED: u8 = 0;

/// Listed, or created by the title before its world runs, not needed now:
/// made by the background's workers once the title has its input
/// (`super::background`). Below [`QUEUED`], so that a creation the hold
/// waits for or an ask moves it up ([`start`]).
pub(super) const BACKGROUND: u8 = 1;

/// Listed, or created by the title, and asked for by nothing yet.
pub(super) const QUEUED: u8 = 2;

/// A draw or dispatch asks for it now ([`ready`]): ahead of the queued.
pub(super) const REQUESTED: u8 = 3;

pub(super) const MAKING: u8 = 4;

/// How far into the graphics lane [`Queue::pop`] looks for a pipeline
/// whose new shaders no other worker is compiling: a material's variants
/// run to more than 64 in the world's load (a model of the queue over its
/// 22,882 pipelines left 441 such starts at 64, 4 at 256).
const GRAPHICS_SCAN: usize = 256;

/// Compile permits kept for what a draw or dispatch waits for (popped from
/// [`Queue::requested`] by a worker, or made on a title thread): queued work
/// never takes them, so a pipeline asked for starts while the queued ones
/// fill their share.
pub(super) const URGENT_RESERVE: usize = 2;

/// Whether title threads share the compile permit cap and defer compute
/// compiles to workers (`PALMLINE_TITLE_COMPILE_LIMIT=0` turns the title-thread
/// limit off and restores unbounded inline compilation).
pub(super) fn parse_title_compile_limit(asked: Option<bool>) -> bool {
    asked.unwrap_or(true)
}

pub(super) fn title_compile_limit() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_title_compile_limit(palmline_core::switch::asked("PALMLINE_TITLE_COMPILE_LIMIT")))
}

/// The lane a worker's compile permit is taken in ([`Queue::pop`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    /// Queued work nothing waits for yet: compute, then graphics.
    Background,
    /// A pipeline a draw or dispatch asked for ([`REQUESTED`]).
    Urgent,
}

/// How many compiles run at once, by workers and title threads together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PermitLimits {
    /// Compiles at once, in every lane: each holds a driver compile's memory.
    pub(super) total: usize,
    /// Of those, queued work ([`Lane::Background`]).
    pub(super) background: usize,
    /// Of those, title threads (`super::claims::claim`).
    pub(super) inline: usize,
}

impl PermitLimits {
    /// No limit: before the workers start ([`workers`]), and in tests of the
    /// queue's order alone.
    const UNBOUNDED: Self = Self {
        total: usize::MAX,
        background: usize::MAX,
        inline: usize::MAX,
    };

    /// The limits for `total` compiles at once (at least one): queued work
    /// leaves [`URGENT_RESERVE`] of them to asked-for work, but always has
    /// one. At most one title thread compiles inline at a time; for `total >= 3`
    /// ([`URGENT_RESERVE`] = 2), at least one reserve slot always stays free for
    /// a worker, and for `total == 2` [`PermitState::would_consume_last_urgent_worker_slot`]
    /// keeps the second slot open for an urgent worker whenever at least two
    /// workers are live while preserving `inline = 1` for idle pools and worker
    /// loss.
    pub(super) fn for_total(total: usize) -> Self {
        let total = total.max(1);
        let reserve = urgent_reserve(total);
        Self {
            total,
            background: total - reserve,
            inline: 1,
        }
    }

    /// These limits once only `workers` workers are left to take permits
    /// ([`Queue::leave`]): queued work's share shrinks so that
    /// [`URGENT_RESERVE`] of those workers stay free for asked-for work, as
    /// [`PermitLimits::for_total`] keeps for that many, but always has one.
    /// The total and the title threads' share stay intact so inline compilation
    /// remains available if all workers exit; live worker-reserve preservation
    /// is enforced dynamically by [`PermitState::would_consume_last_urgent_worker_slot`].
    fn for_workers(self, workers: usize) -> Self {
        let workers = workers.max(1);
        Self {
            background: self.background.min(workers - urgent_reserve(workers)),
            ..self
        }
    }
}

/// Of `n` compiles or workers (at least one), those kept for asked-for work:
/// [`URGENT_RESERVE`], never the last one.
fn urgent_reserve(n: usize) -> usize {
    URGENT_RESERVE.min(n.max(1) - 1)
}

/// The compile permits taken now, under the queue's lock ([`QUEUE`]), so a
/// worker waiting for work ([`next`]) wakes on [`AVAILABLE`] both when a
/// pipeline is queued and when a permit is given back.
pub(super) struct PermitState {
    pub(super) limits: PermitLimits,
    pub(super) active: usize,
    pub(super) background: usize,
    pub(super) inline: usize,
    /// The lane of the permit each worker slot holds, by slot: given back
    /// once, by whichever of [`Queue::done`]'s callers comes first (the
    /// worker's [`CompilePermit`], its next pop, or `super::guard::lost` for a worker
    /// the compiler crashed under, which never returns to give it back).
    workers: Vec<Option<Lane>>,
    /// Workers that take permits ([`workers`]): fewer once those only the
    /// hold has leave ([`Queue::leave`]). A replacement for a worker the
    /// compiler crashed under (`super::guard::lost`) takes its place, so it is not
    /// counted again.
    pub(super) live: usize,
}

impl PermitState {
    const fn new() -> Self {
        Self {
            limits: PermitLimits::UNBOUNDED,
            active: 0,
            background: 0,
            inline: 0,
            workers: Vec::new(),
            live: usize::MAX,
        }
    }

    /// Limits the compiles from now on, for `live` workers taking permits;
    /// those running keep their permits.
    pub(super) fn limit(&mut self, limits: PermitLimits, live: usize) {
        self.live = live;
        self.limits = limits.for_workers(live);
    }

    /// A worker leaves for good: queued work's share shrinks with the
    /// workers left ([`PermitLimits::for_workers`]).
    pub(super) fn worker_left(&mut self) {
        self.live = self.live.saturating_sub(1);
        self.limits = self.limits.for_workers(self.live);
    }

    /// The lane of the permit worker `worker` holds, if it holds one.
    #[cfg(test)]
    pub(super) fn lane(&self, worker: usize) -> Option<Lane> {
        self.workers.get(worker).copied().flatten()
    }

    /// Whether taking one non-urgent-worker permit (a background worker or an
    /// inline title thread) would consume the last permit in `total` while at
    /// least two workers are live and no worker is currently running an urgent
    /// compile. Keeping that last permit open ensures an urgent worker (e.g. a
    /// requested compute pipeline) cannot be locked out on two-worker pools
    /// (`PALMLINE_PRELOAD_THREADS=2`), while still allowing inline compiles on idle
    /// pools, on single-worker pools, and if all workers exit.
    fn would_consume_last_urgent_worker_slot(&self) -> bool {
        let urgent_workers = self.active.saturating_sub(self.background + self.inline);
        self.live >= 2
            && urgent_workers == 0
            && self.active.saturating_add(1) >= self.limits.total
    }

    /// Whether a worker may take a permit in `lane` now given the blob
    /// writers' pacing state `pace`. Urgent work is never paced; queued
    /// background work pauses during `WriterPace::Wait` and proceeds one
    /// pipeline at a time during `WriterPace::Stalled` so warmup and world
    /// entry cannot hang behind stalled disk writes.
    fn admits(&self, lane: Lane, pace: crate::pipeline::blobs::WriterPace) -> bool {
        if self.active >= self.limits.total {
            return false;
        }
        match lane {
            Lane::Urgent => true,
            Lane::Background => {
                if self.would_consume_last_urgent_worker_slot() {
                    return false;
                }
                let cap = match pace {
                    crate::pipeline::blobs::WriterPace::Open => self.limits.background,
                    crate::pipeline::blobs::WriterPace::Wait(_) => 0,
                    crate::pipeline::blobs::WriterPace::Stalled => self.limits.background.min(1),
                };
                self.background < cap
            }
        }
    }

    /// Whether a title thread may take a permit now.
    pub(super) fn admits_inline(&self) -> bool {
        self.active < self.limits.total
            && self.inline < self.limits.inline
            && !self.would_consume_last_urgent_worker_slot()
    }

    /// Worker `worker` takes a permit in `lane`, which [`PermitState::admits`]
    /// allowed, holding none: [`Queue::pop`] gives back its last one first.
    fn take(&mut self, worker: usize, lane: Lane) {
        if self.workers.len() <= worker {
            self.workers.resize(worker + 1, None);
        }
        debug_assert!(
            self.workers[worker].is_none(),
            "worker {worker} already holds a permit"
        );
        self.workers[worker] = Some(lane);
        self.active += 1;
        if lane == Lane::Background {
            self.background += 1;
        }
    }

    /// A title thread takes a permit, which [`PermitState::admits_inline`] allowed.
    pub(super) fn take_inline(&mut self) {
        self.active += 1;
        self.inline += 1;
    }

    /// Gives back worker `worker`'s permit, if it holds one: the lane it was in.
    pub(super) fn give_back(&mut self, worker: usize) -> Option<Lane> {
        let lane = self.workers.get_mut(worker)?.take()?;
        self.active = self.active.saturating_sub(1);
        if lane == Lane::Background {
            self.background = self.background.saturating_sub(1);
        }
        Some(lane)
    }

    /// Gives back a title thread's permit (from a drop: never panics).
    fn give_back_inline(&mut self) {
        self.active = self.active.saturating_sub(1);
        self.inline = self.inline.saturating_sub(1);
    }
}

/// Who holds a [`CompilePermit`].
#[derive(Clone, Copy, Debug)]
pub(super) enum Holder {
    /// The worker at this slot ([`WORKER_SLOT`]).
    Worker(usize),
    /// A title thread making the pipeline it waits for (`super::claims::claim`).
    TitleThread,
}

/// A compile permit, given back when dropped (on unwinding too) under the
/// queue's lock, which then wakes the workers waiting for one ([`next`]).
/// Never dropped with that lock held.
#[must_use]
pub(super) struct CompilePermit<'a> {
    pub(super) queue: &'a Mutex<Queue>,
    pub(super) available: &'a Condvar,
    pub(super) holder: Holder,
}

impl Drop for CompilePermit<'_> {
    fn drop(&mut self) {
        {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            match self.holder {
                // With `super::guard::lost` and the next pop: whichever comes first.
                Holder::Worker(worker) => queue.done(worker),
                Holder::TitleThread => queue.permits.give_back_inline(),
            }
        }
        // After the lock: a worker that looked before the permit came back
        // is in its wait by now, one that looks later finds it back.
        self.available.notify_all();
    }
}

/// What a title thread's claim (`super::claims::claim`) found.
pub(super) enum Claimed<'a> {
    /// It is this thread's to make, with this permit.
    Here(CompilePermit<'a>),
    /// No permit was free: it is left queued for a worker.
    NoPermit,
    /// Made, being made, or not queued: nothing to take.
    NotQueued,
}

/// Graphics pipelines a title thread left to the workers because no compile
/// permit was free (`super::claims::claim`), and compute pipelines a title
/// thread waited for a worker to make (`super::waits`): made on that thread
/// before.
pub(super) static LEFT_TO_WORKERS: AtomicU64 = AtomicU64::new(0);

pub(super) struct Queue {
    /// Compute pipelines, made ahead of the graphics variants: the slowest
    /// to make start with every worker free, not as the last few. (Each
    /// lane in the order queued: largest shaders first took a quarter
    /// longer, 2,164 s against 1,731 s for the whole set made anew.)
    compute_queued: VecDeque<Arc<Pending>>,
    queued: VecDeque<Arc<Pending>>,
    pub(super) requested: VecDeque<Arc<Pending>>,
    /// Every shader a popped pipeline had ([`Pending::stage_keys`]): the
    /// first pipeline with one has the driver compile it.
    started: BTreeSet<usize>,
    /// Of those, the ones the first pipeline is still being made with, and
    /// by which worker: until that worker pops again ([`Queue::done`]).
    compiling: Vec<(usize, usize)>,
    /// The background's lanes ([`BACKGROUND`]): the ones kept resident once
    /// made first (`super::background::kept_first`), then the rest. Only the
    /// background's workers take from them ([`Queue::pop_background`]).
    background_kept: VecDeque<Arc<Pending>>,
    background: VecDeque<Arc<Pending>>,
    /// The compiles running now, by workers and title threads, and how many
    /// may ([`workers`] sets the limits before any worker starts). The
    /// background's workers take none: they have their own lanes.
    pub(super) permits: PermitState,
}

impl Queue {
    pub(super) const fn new() -> Self {
        Self {
            compute_queued: VecDeque::new(),
            queued: VecDeque::new(),
            requested: VecDeque::new(),
            started: BTreeSet::new(),
            compiling: Vec::new(),
            background_kept: VecDeque::new(),
            background: VecDeque::new(),
            permits: PermitState::new(),
        }
    }

    /// How many are queued, by lane (asked for, compute, graphics), and
    /// how many shaders' first pipelines are being made: for the line of a
    /// stuck hold (`hold::progress`).
    pub(super) fn lanes(&self) -> ([usize; 3], usize) {
        ([self.requested.len(), self.compute_queued.len(), self.queued.len()], self.compiling.len())
    }

    /// Worker `worker` made what it popped last (or leaves, or is gone:
    /// `super::guard::lost`): its compile permit, if it still holds one, is
    /// given back. Waking the workers that wait for one is the caller's
    /// ([`CompilePermit`], `lost`).
    pub(super) fn done(&mut self, worker: usize) {
        self.compiling.retain(|&(w, _)| w != worker);
        self.permits.give_back(worker);
    }

    /// Worker `worker` leaves for good (one only the hold has, [`leaves`]):
    /// done as [`Queue::done`], and queued work's share shrinks with the
    /// workers left ([`PermitState::worker_left`]), so asked-for work in play
    /// still finds [`URGENT_RESERVE`] of them free.
    pub(super) fn leave(&mut self, worker: usize) {
        self.done(worker);
        self.permits.worker_left();
    }

    /// Queues a pipeline, or puts a queued one among those asked for.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    #[cfg(test)]
    pub(super) fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_lane(p, priority, false)
    }

    /// [`Queue::push`], into the background's first lane if `first` and
    /// `priority` is [`BACKGROUND`].
    pub(super) fn push_lane(&mut self, p: &Arc<Pending>, priority: u8, first: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == BACKGROUND {
            // Those with a mesh shader first: the one creation in play that
            // took 599 ms in the driver was one (bg-new2, 2026-12-13).
            let lane = if first { &mut self.background_kept } else { &mut self.background };
            if super::contention::has_mesh(p) {
                lane.push_front(p.clone());
            } else {
                lane.push_back(p.clone());
            }
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if p.computes() {
            self.compute_queued.push_back(p.clone());
        } else {
            self.queued.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    /// Orders the background's first lane by `rank` (lowest first; the
    /// order they came in where equal).
    pub(super) fn order_background_kept(&mut self, rank: impl Fn(&Pending) -> (usize, bool)) {
        self.background_kept.make_contiguous().sort_by_key(|p| rank(p));
    }

    /// Whether at least one still-queued background pipeline (compute or
    /// graphics) is waiting to be popped. Drops stale non-`QUEUED` entries
    /// from the queue fronts in amortized O(1).
    fn has_background(&mut self) -> bool {
        while self
            .compute_queued
            .front()
            .is_some_and(|p| p.queue_state.load(Ordering::Relaxed) != QUEUED)
        {
            self.compute_queued.pop_front();
        }
        if !self.compute_queued.is_empty() {
            return true;
        }
        while self
            .queued
            .front()
            .is_some_and(|p| p.queue_state.load(Ordering::Relaxed) != QUEUED)
        {
            self.queued.pop_front();
        }
        !self.queued.is_empty()
    }

    /// The next pipeline for worker `worker` to make under writer pacing state
    /// `pace`, marked as being made by it ([`Pending::maker`]) under the queue's
    /// lock, with a compile permit taken for it ([`PermitState::take`]): an
    /// asked-for one while any permit is free, queued work only while its share
    /// ([`PermitState::admits`]) allows one. `None` when there is nothing it
    /// may take: the worker waits then in [`next_paced_in`], holding no permit.
    pub(super) fn pop_with(&mut self, worker: usize, pace: crate::pipeline::blobs::WriterPace) -> Option<Arc<Pending>> {
        self.done(worker);
        // A requested entry can have been claimed by a title thread ([`claim`]).
        let requested = if self.permits.admits(Lane::Urgent, pace) {
            std::iter::from_fn(|| self.requested.pop_front())
                .find(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED)
        } else {
            None
        };
        let (p, lane) = match requested {
            Some(p) => (p, Lane::Urgent),
            // A queued entry can have been asked for since, and claimed.
            None if self.permits.admits(Lane::Background, pace) => {
                let compute = std::iter::from_fn(|| self.compute_queued.pop_front())
                    .find(|p| p.queue_state.load(Ordering::Relaxed) == QUEUED);
                let p = match compute {
                    Some(p) => p,
                    None => self.pop_graphics()?,
                };
                (p, Lane::Background)
            }
            None => return None,
        };
        self.permits.take(worker, lane);
        for key in p.stage_keys() {
            if self.started.insert(key) {
                self.compiling.push((worker, key));
            }
        }
        p.queue_state.store(MAKING, Ordering::Relaxed);
        p.maker.store(worker_id(worker), Ordering::Release);
        Some(p)
    }

    /// The next pipeline in the background for worker `worker` (one of the
    /// background's), its first lane first, marked as being made by it. One
    /// moved up since ([`start`], [`promote_kept`]) is passed over.
    pub(super) fn pop_background(&mut self, worker: usize) -> Option<Arc<Pending>> {
        self.done(worker);
        let in_background = |p: &Arc<Pending>| p.queue_state.load(Ordering::Relaxed) == BACKGROUND;
        let p = std::iter::from_fn(|| self.background_kept.pop_front())
            .find(in_background)
            .or_else(|| std::iter::from_fn(|| self.background.pop_front()).find(in_background))?;
        for key in p.stage_keys() {
            if self.started.insert(key) {
                self.compiling.push((worker, key));
            }
        }
        p.queue_state.store(MAKING, Ordering::Relaxed);
        p.maker.store(worker_id(worker), Ordering::Release);
        Some(p)
    }

    #[cfg(test)]
    pub(super) fn pop(&mut self, worker: usize) -> Option<Arc<Pending>> {
        self.pop_with(worker, crate::pipeline::blobs::WriterPace::Open)
    }

    /// The first queued graphics pipeline none of whose shaders another
    /// worker is compiling for the first time, within [`GRAPHICS_SCAN`] of
    /// the front; else the front one. The host driver compiles each new
    /// shader at the pipeline it first comes with and reuses it whatever
    /// the partner or state (NVIDIA, cold cache: 5.0 s for a pipeline with
    /// a new mesh and pixel shader, 37 ms with both compiled), and the title
    /// creates a material's variants one after another. Taken in order, 12
    /// workers started 5,943 of the world load's 22,882 pipelines while one
    /// of their shaders was being compiled elsewhere, and the driver compiled
    /// it again: 8,354 s of process time; 7 such starts and 7,164 s (-14 %)
    /// with this (2,000 of them: 1,151-1,177 s against 856-907 s).
    /// Only the order changes, never what is made. Ported from larpcity/larp
    /// 1243a7b (Dr.Jumbled, #4434).
    fn pop_graphics(&mut self) -> Option<Arc<Pending>> {
        // A queued entry can have been asked for since, and claimed.
        while self.queued.front().is_some_and(|p| p.queue_state.load(Ordering::Relaxed) != QUEUED) {
            self.queued.pop_front();
        }
        let compiling = &self.compiling;
        let at = if compiling.is_empty() {
            0
        } else {
            self.queued
                .iter()
                .take(GRAPHICS_SCAN)
                .position(|p| {
                    p.queue_state.load(Ordering::Relaxed) == QUEUED
                        && !p.stage_keys().any(|k| compiling.iter().any(|&(_, c)| c == k))
                })
                .unwrap_or(0)
        };
        self.queued.remove(at)
    }
}

pub(super) static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());

pub(super) static AVAILABLE: Condvar = Condvar::new();

/// Signalled when the background's lanes get one ([`BACKGROUND`]): only the
/// background's workers wait on it.
static BACKGROUND_AVAILABLE: Condvar = Condvar::new();

/// Queues `p`, or puts it ahead of the queued for a draw that asks. Queue
/// changes and worker claims happen under the same lock. One queued in the
/// background ([`BACKGROUND`]) is counted there (`super::background`), not
/// among those the hold and the render phases wait for ([`WAITING`]), until
/// a creation the hold waits for or an ask moves it up.
pub(super) fn start(p: &Arc<Pending>, priority: u8) {
    // An ask looks under the lock ([`Queue::push`]): a worker may be about
    // to release the pipeline it is making ([`Pending::make`]).
    if priority != REQUESTED && p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make(None);
        }
        return;
    }
    // (Read outside the queue's lock: the first look reads the drawn list.)
    let first = priority == BACKGROUND && super::background::kept_first(p);
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if push_counted(&mut queue, p, priority, first) {
        if priority == BACKGROUND {
            BACKGROUND_AVAILABLE.notify_one();
        } else {
            AVAILABLE.notify_one();
        }
    }
}

/// [`Queue::push_lane`] and the counts of what waits: whether it changed
/// anything.
fn push_counted(queue: &mut Queue, p: &Arc<Pending>, priority: u8, first: bool) -> bool {
    let prev = p.queue_state.load(Ordering::Relaxed);
    if queue.push_lane(p, priority, first).is_none() {
        return false;
    }
    if priority == BACKGROUND {
        super::background::queued_one();
        return true;
    }
    if prev == BACKGROUND {
        super::background::left_one();
    }
    if prev == NOT_QUEUED || prev == BACKGROUND {
        let waiting = WAITING.fetch_add(1, Ordering::Relaxed) + 1;
        PEAK.fetch_max(waiting, Ordering::Relaxed);
        HOLD_PEAK.fetch_max(waiting, Ordering::Relaxed);
    }
    true
}

/// Moves what is left of the background's first lane (the pipelines kept
/// resident once made) to the queue the title waits for: called where the
/// title builds its render phases, so that its world begins with them made
/// (`super::hold::wait_until_all_made`). How many it moved.
pub(super) fn promote_kept() -> u64 {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let kept = std::mem::take(&mut queue.background_kept);
    let mut moved = 0;
    for p in kept {
        if p.queue_state.load(Ordering::Relaxed) == BACKGROUND && push_counted(&mut queue, &p, QUEUED, false) {
            moved += 1;
        }
    }
    if moved > 0 {
        AVAILABLE.notify_all();
    }
    moved
}

/// Moves every pipeline left in the background's lanes to the queue the
/// title waits for, on a cold start (`super::background::cold`): called
/// where the title builds its render phases, so that its world begins with
/// everything it created made. One with a mesh stage is kept resident once
/// made (`Pending::world`, under the commit guard): made again from its
/// blob at its first draw it can take the driver hundreds of milliseconds.
/// How many it moved.
pub(super) fn promote_all() -> u64 {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let kept = std::mem::take(&mut queue.background_kept);
    let rest = std::mem::take(&mut queue.background);
    let mut moved = 0;
    for p in kept.into_iter().chain(rest) {
        if p.queue_state.load(Ordering::Relaxed) != BACKGROUND {
            continue;
        }
        if super::contention::has_mesh(&p) {
            p.world.store(true, Ordering::Relaxed);
        }
        if push_counted(&mut queue, &p, QUEUED, false) {
            moved += 1;
        }
    }
    if moved > 0 {
        AVAILABLE.notify_all();
    }
    moved
}

/// Wakes pipeline workers waiting in [`next`] after the blob writers drop
/// below the pacing threshold or shutdown releases pacing. Acquires and
/// releases [`QUEUE`] (never while holding `blobs::WriterQueue::state`) before
/// notifying so a room transition cannot fall between `next_paced_in`'s pace
/// check and `wait_timeout`.
pub(crate) fn wake_workers() {
    wake_workers_in(&QUEUE, &AVAILABLE);
}

pub(super) fn wake_workers_in(queue: &Mutex<Queue>, available: &Condvar) {
    let _held = queue.lock().unwrap_or_else(|e| e.into_inner());
    drop(_held);
    available.notify_all();
}

/// The next pipeline for worker `worker` to make, and its compile permit.
fn next(worker: usize) -> (Arc<Pending>, CompilePermit<'static>) {
    next_paced_in(
        &QUEUE,
        &AVAILABLE,
        worker,
        crate::pipeline::blobs::writer_pace,
        crate::pipeline::blobs::note_pace_wait,
        || false,
    )
    .expect("production queue never stops")
}

#[cfg(test)]
pub(super) fn next_in<'a>(
    queue: &'a Mutex<Queue>,
    available: &'a Condvar,
    worker: usize,
) -> (Arc<Pending>, CompilePermit<'a>) {
    next_paced_in(
        queue,
        available,
        worker,
        || crate::pipeline::blobs::WriterPace::Open,
        |_| {},
        || false,
    )
    .expect("open queue never stops")
}

/// [`next`] on `queue`, waiting on `available` while there is nothing worker
/// `worker` may take ([`Queue::pop_with`]). It holds no permit while it waits,
/// wakes immediately when a pipeline is queued or asked for ([`start`]), when
/// a permit is given back ([`CompilePermit`], `super::guard::lost`), or when blob writers
/// drop below the pacing threshold ([`wake_workers`]). During
/// `WriterPace::Wait` with queued background work, the worker waits with a
/// bounded timeout on `available` rather than parking on a separate condvar,
/// so every idle worker remains available for urgent work across membership
/// changes (including single-worker pools) and transitions cleanly to bounded
/// progress (`WriterPace::Stalled`) if disk writes stop.
pub(super) fn next_paced_in<'a>(
    queue: &'a Mutex<Queue>,
    available: &'a Condvar,
    worker: usize,
    mut pace: impl FnMut() -> crate::pipeline::blobs::WriterPace,
    mut on_pace_wait: impl FnMut(Duration),
    mut stop: impl FnMut() -> bool,
) -> Option<(Arc<Pending>, CompilePermit<'a>)> {
    let mut held = queue.lock().unwrap_or_else(|e| e.into_inner());
    let p = loop {
        if stop() {
            return None;
        }
        let writer_pace = pace();
        if let Some(p) = held.pop_with(worker, writer_pace) {
            break p;
        }
        match writer_pace {
            crate::pipeline::blobs::WriterPace::Wait(wait)
                if held.has_background() && held.permits.active < held.permits.limits.total =>
            {
                let began = Instant::now();
                let (next, _) = available
                    .wait_timeout(held, wait)
                    .unwrap_or_else(|e| e.into_inner());
                held = next;
                on_pace_wait(began.elapsed());
            }
            _ => {
                held = available.wait(held).unwrap_or_else(|e| e.into_inner());
            }
        }
    };
    // The guard takes the lock when dropped: built only once it is released.
    drop(held);
    let permit = CompilePermit {
        queue,
        available,
        holder: Holder::Worker(worker),
    };
    Some((p, permit))
}

/// The worker count one asked-for value names, on `logical` processors:
/// `low`, `medium`, `high`, `max` scale with them (the environment
/// variables' modes, see [`worker_count`]), a number is clamped to 1–32,
/// and anything else — including `default` — names no count.
pub(super) fn asked_workers(value: Option<&str>, logical: usize) -> Option<usize> {
    match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("low") => Some((logical / 4).max(1)),
        Some("medium" | "med") => Some((logical / 2).max(2)),
        Some("high") => Some((logical * 3 / 4).clamp(2, 24)),
        Some("max" | "full") => Some(logical.clamp(2, 32)),
        Some(n) => n.parse::<usize>().ok().map(|v| v.clamp(1, 32)),
        None => None,
    }
}

/// The asked-for worker count: the environment's value when it names one,
/// else the settings file's (`preload_threads`, set by `palmline run` before the
/// title starts; see [`configure_preload_threads`]).
pub(super) fn resolve_asked_workers(env: Option<&str>, setting: Option<&str>, logical: usize) -> Option<usize> {
    asked_workers(env, logical).or_else(|| asked_workers(setting, logical))
}

/// [`next`] for one of the background's workers ([`Queue::pop_background`]).
fn next_background(worker: usize) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop_background(worker) {
            return p;
        }
        queue = BACKGROUND_AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: three quarters of the logical
/// processors, 2 to 24. A worker is busy for the whole of a compile (the
/// driver's compiler runs on the calling thread), and the whole set is
/// made while the title stands at its menu ([`warming_up`]), where it
/// has little to do itself. On a 32-thread PC (16 cores) the
/// driver's compiles run side by side, at a cost each: the 176 compute
/// pipelines over 0.2 s that one run made one or two at a time took 344 s
/// there, 427 s with eight in flight (1.24 times as long each)
/// and 710 s with 24 (an offline warm of that time on an empty cache, our
/// translation on the same threads, 2.06 times): 8 / 1.24 = 6.5 and
/// 24 / 2.06 = 11.7 compiles' worth at once. Offline, 32 threads made the
/// 83,579 listed pipelines anew in 253 s.
///
/// Fewer on a PC with less memory ([`default_workers_for`]), and more
/// while the title is held at its menu ([`hold_workers_for`]): the second
/// count, of which those past the first leave when the hold ends.
/// On AMD under Windows, with the compiler guard asked for ([`guard_on`]),
/// the default is capped at 8: the driver's compiler (amdxc64) crashes
/// under parallel load. An explicit count still wins:
/// `PALMLINE_PRELOAD_THREADS` (or `PALMLINE_PRELOAD_CPU`) sets one count for both:
/// `low`, `medium`, `high`, `max` or a number; where neither variable names
/// a count, the settings file's `preload_threads` ([`resolve_asked_workers`])
/// does, and where that asks for none the counts above stand.
fn worker_count() -> (usize, usize) {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let ram_gib = total_ram_gib();
    let default = if crate::host::is_uma_if_ready() {
        default_workers_for(logical, ram_gib).min((logical / 4).clamp(2, 4))
    } else {
        default_workers_for(logical, ram_gib)
    };
    let env_val = std::env::var("PALMLINE_PRELOAD_THREADS")
        .or_else(|_| std::env::var("PALMLINE_PRELOAD_CPU"))
        .ok();
    // The environment's value as before (its modes within what the memory lets,
    // [`requested_workers`]), else the settings file's `preload_threads`.
    let asked = env_val
        .as_deref()
        .and_then(|value| requested_workers(value, logical, ram_gib))
        .or_else(|| resolve_asked_workers(None, configured_preload_threads(), logical).map(|n| (n, n)));
    let (mut workers, mut while_held) = asked.unwrap_or((default, hold_workers_for(logical, ram_gib)));
    if asked.is_none() && guard_on() && !crate::host::on_wine() && amd_host() {
        let capped = (workers.min(8), while_held.min(8));
        if capped != (workers, while_held) {
            (workers, while_held) = capped;
            tracing::info!(
                workers,
                while_held,
                logical,
                "host pipeline workers: AMD default capped at 8 (amdxc64 compiler crashes, palmline #208; a count \
                 from PALMLINE_PRELOAD_THREADS or the settings file's preload_threads wins)"
            );
        }
    }
    if asked.is_none() && caps_intel_workers(crate::host::host_vendor()) {
        let cap = intel_workers_for(ram_gib, crate::host_is_uma());
        let capped = (workers.min(cap), while_held.min(cap));
        if capped != (workers, while_held) {
            (workers, while_held) = capped;
            tracing::info!(
                workers,
                while_held,
                ram_gib = ?ram_gib,
                "host pipeline workers: Intel default capped by the PC's memory (each igc-default64 or Mesa ANV \
                 compile takes up to ~2 GB; a count from PALMLINE_PRELOAD_THREADS or the settings file's preload_threads wins)"
            );
        }
    }
    tracing::info!(workers, while_held, logical, ram_gib = ?ram_gib, "host pipeline workers: started");
    (workers, while_held)
}

/// Whether the pipeline workers are capped by the PC's memory ([`intel_workers_for`]) on a
/// host adapter of PCI vendor `vendor`: any Intel card, under Windows (igc-default64) or under
/// Wine on Mesa's ANV, whose compiler also grows by gigabytes while it works through a cold
/// cache (an A770 under Proton reached 20 GB with 4 workers).
pub(super) fn caps_intel_workers(vendor: u32) -> bool {
    vendor == crate::host::INTEL
}

/// The most pipeline workers on an Intel card under Windows for a PC with `ram_gib` of memory
/// (rounded down): 3 up to 16 GiB, 4 up to 24, 6 past that and when it is not known. Intel's
/// compiler takes up to ~2 GB of private memory a compile: six at once on a 16 GB PC paged a
/// B580 system to a standstill at its first world load, and an A580 aborted with 17 at once
/// (Arc VI's palmline-on-arc, `e6db6b4`).
///
/// An integrated Intel GPU (`uma`: Meteor Lake's Arc, sharing the PC's memory with the
/// compiler and the title) gets 2 at most: a Core Ultra 7 155H with 32 GB crashed in
/// `igc64.dll` (`0xC0000005`) with the default and built every pipeline with 2 (#6463).
pub(super) fn intel_workers_for(ram_gib: Option<u64>, uma: bool) -> usize {
    if uma {
        return 2;
    }
    match ram_gib {
        Some(g) if g <= 16 => 3,
        Some(g) if g <= 24 => 4,
        _ => 6,
    }
}

#[cfg(test)]
#[test]
pub(super) fn intel_workers_follow_the_pcs_memory() {
    assert_eq!(intel_workers_for(Some(15), false), 3);
    assert_eq!(intel_workers_for(Some(16), false), 3);
    assert_eq!(intel_workers_for(Some(23), false), 4);
    assert_eq!(intel_workers_for(Some(31), false), 6);
    assert_eq!(intel_workers_for(None, false), 6);
    assert_eq!(intel_workers_for(Some(31), true), 2);
    assert_eq!(intel_workers_for(Some(64), true), 2);
}

#[cfg(test)]
#[test]
pub(super) fn every_intel_adapter_caps_the_workers_and_no_other_vendor_does() {
    // PCI vendor ids: Intel (Windows' driver, or Mesa's ANV through vkd3d-proton, which
    // reports the Vulkan device's vendorID), NVIDIA, AMD, and none known yet.
    assert!(caps_intel_workers(0x8086));
    assert!(!caps_intel_workers(0x10de));
    assert!(!caps_intel_workers(0x1002));
    assert!(!caps_intel_workers(0));
}

/// Parses an explicit preload setting. Named presets respect the installed-RAM
/// cap ([`memory_cap`]); a numeric value is the deliberate escape hatch for
/// advanced overrides (vanya890, larpcity/larp e843821).
pub(super) fn requested_workers(value: &str, logical: usize, ram_gib: Option<u64>) -> Option<(usize, usize)> {
    let normalized = value.trim().to_ascii_lowercase();
    let preset = match normalized.as_str() {
        "low" => Some((logical / 4).max(1)),
        "medium" | "med" => Some((logical / 2).max(2)),
        "high" => Some((logical * 3 / 4).clamp(2, 24)),
        "max" | "full" => Some(logical.clamp(2, 32)),
        _ => None,
    };
    let workers = match preset {
        Some(n) => n.min(memory_cap(ram_gib)),
        None => normalized.parse::<usize>().ok()?.clamp(1, 32),
    };
    Some((workers, workers))
}

/// Installed physical RAM in GiB (rounded down), or `None` if unavailable.
pub(crate) fn total_ram_gib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `dwLength` is initialized to the struct's exact size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 && mem.ullTotalPhys > 0 {
        Some(mem.ullTotalPhys >> 30)
    } else {
        None
    }
}

/// Default pipeline compiler worker count: scaled to CPU threads AND capped by
/// physical RAM so concurrent D3D12 driver compiles (~400–600 MB working set each)
/// do not exhaust system memory or thrash the pagefile on 16–32 GiB PCs.
///
/// Measured on 12 threads with 32 GiB, the whole set made anew (83,961
/// pipelines, the driver's own cache empty): 8 workers 2,104 s and 9.9 GB
/// private at most, 9 workers 1,854 s and 9.5 GB, 12 workers 1,723 s and
/// 11.5 GB with 13 GB of the PC's memory still free.
pub(super) fn default_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    let cpu_target = (logical * 3 / 4).clamp(2, 24);
    cpu_target.min(memory_cap(ram_gib)).max(2)
}

/// The most workers a PC's memory lets compile at once.
pub(crate) fn memory_cap(ram_gib: Option<u64>) -> usize {
    // (A PC sold with n GiB reports a little under it: 31 for 32.)
    match ram_gib {
        Some(gb) if gb <= 16 => 4,
        Some(gb) if gb <= 24 => 6,
        Some(gb) if gb <= 32 => 12,
        Some(gb) if gb <= 64 => 16,
        Some(_) => 24,
        None => 8,
    }
}

/// How many workers make pipelines while the title is held at its menu
/// ([`warming_up`]): one for each logical processor, up to 24 and to what
/// the memory lets ([`memory_cap`]). The title draws its menu and nothing
/// else then, and the workers stay below its threads' priority.
pub(super) fn hold_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    logical.clamp(2, 24).min(memory_cap(ram_gib)).max(default_workers_for(logical, ram_gib))
}

/// Whether worker `index` leaves: one of those only the hold has
/// ([`hold_workers_for`]), once the hold is over (`holding` false; on a cold
/// start not before the world begins, [`hold_workers_stay`]).
pub(super) fn leaves(index: usize, steady: usize, holding: bool) -> bool {
    index >= steady && !holding
}

/// Whether the workers the hold has past the steady count stay after it:
/// on a cold start until the render phases are built, as the world's load
/// then compiles every pipeline the title creates in it
/// (`super::background::cold_world_load`).
fn hold_workers_stay() -> bool {
    super::background::cold() && !super::world_load::render_phases_built()
}

/// The pipeline workers' stack size, if not the default (2 MiB).
///
/// The host driver compiles on these threads: under Wine, vkd3d-proton's
/// DXIL to SPIR-V translation recurses deep enough to pass 2 MiB on some of
/// the title's programs (taken from the Darner fork, `0a7cc751e`).
/// `PALMLINE_WORKER_STACK_MB=<n>` sets it (`0`: the default); unset, 64 MiB
/// under Wine, the default elsewhere. Reserved, not committed: it costs
/// address space, not memory.
fn worker_stack() -> Option<usize> {
    let mb = std::env::var("PALMLINE_WORKER_STACK_MB").ok().and_then(|v| v.trim().parse::<usize>().ok());
    match mb {
        Some(0) => None,
        Some(mb) => Some(mb.min(1024) << 20),
        None => crate::host::on_wine().then_some(64 << 20),
    }
}

/// Reconciles `permits.live` and `limits.background` when fewer than `planned`
/// workers actually started (partial startup failure).
pub(super) fn finish_worker_startup_in(queue: &Mutex<Queue>, available: &Condvar, planned: usize, started: usize) {
    if started == 0 || started >= planned {
        return;
    }
    let mut held = queue.lock().unwrap_or_else(|e| e.into_inner());
    for _ in started..planned {
        held.permits.worker_left();
    }
    drop(held);
    available.notify_all();
}

/// Starts the workers ([`worker_count`]) on first use.
pub(super) fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut started = 0usize;
        guard_start();
        let (steady, while_held) = worker_count();
        // As many compiles at once as workers while the title is held, the
        // most the PC's memory lets run ([`hold_workers_for`]), workers and
        // title threads together; set before any worker pops.
        let limits = PermitLimits::for_total(while_held);
        QUEUE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .permits
            .limit(limits, while_held);
        if title_compile_limit() {
            tracing::info!(
                at_once = limits.total,
                queued_work_at_once = limits.background,
                title_threads_at_once = limits.inline,
                "host pipeline compiles: limited, by workers and title threads together (PALMLINE_TITLE_COMPILE_LIMIT=0 to disable)"
            );
        } else {
            tracing::info!(
                at_once = limits.total,
                queued_work_at_once = limits.background,
                title_threads_at_once = "unlimited",
                "host pipeline compiles: title-thread limit off (PALMLINE_TITLE_COMPILE_LIMIT=0); workers limited"
            );
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        let plan = affinity::plan(while_held);
        for index in 0..while_held {
            // Assign contiguous steady indices `0..started` so a partial
            // startup cannot leave only temporary (`index >= steady`) workers
            // that all retire when warmup ends.
            if spawn_worker_slot(Some(HoldRole {
                index: started,
                steady,
                #[cfg(all(windows, target_arch = "x86_64"))]
                mask: plan.get(index).copied(),
            })) {
                started += 1;
            }
        }
        finish_worker_startup_in(&QUEUE, &AVAILABLE, while_held, started);
        started > 0
    })
}

/// Workers that go on making pipelines however little memory is left.
pub(super) const MEMORY_KEEP_WORKERS: usize = 2;

/// How long a worker paused for memory waits before it looks again.
const MEMORY_PAUSE: Duration = Duration::from_millis(250);

/// The memory left under which the workers past the first
/// [`MEMORY_KEEP_WORKERS`] pause, when `PALMLINE_PIPELINE_RAM_FLOOR_MB` is not
/// set. A cold run on 16 GB had 822 to 907 MiB free at the end with 2,676 hard
/// page faults a second: each driver compile then paged the title out.
const DEFAULT_PIPELINE_RAM_FLOOR_MB: u64 = 1536;

/// `PALMLINE_PIPELINE_RAM_FLOOR_MB=<n>` in bytes: `0` never pauses; unset or
/// junk is the default.
pub(super) fn parse_pipeline_memory_floor(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_PIPELINE_RAM_FLOOR_MB)
        .saturating_mul(1 << 20)
}

fn pipeline_memory_floor() -> u64 {
    static FLOOR: OnceLock<u64> = OnceLock::new();
    *FLOOR.get_or_init(|| {
        let floor = parse_pipeline_memory_floor(std::env::var("PALMLINE_PIPELINE_RAM_FLOOR_MB").ok().as_deref());
        tracing::info!(
            floor_mb = floor >> 20,
            keep = MEMORY_KEEP_WORKERS,
            "host pipeline workers: those past the first two pause while free memory or commit headroom is under the floor (PALMLINE_PIPELINE_RAM_FLOOR_MB, 0: never)"
        );
        floor
    })
}

/// Whether worker `index` waits instead of taking a pipeline: it is past the
/// first [`MEMORY_KEEP_WORKERS`] and the memory left (`left`, unknown: go on)
/// is under `floor` (0: never).
pub(super) fn pauses_for_memory(index: usize, left: Option<u64>, floor: u64) -> bool {
    index >= MEMORY_KEEP_WORKERS && floor > 0 && left.is_some_and(|a| a < floor)
}

/// The lower of free physical RAM and Windows commit headroom (either alone
/// if the other cannot be read): with a small page file the commit runs out
/// first (two 16 GB logs froze 60 s on one compile with 2-3 GB of RAM free
/// and 908-1194 MiB of commit headroom). Sampled at most every 100 ms.
fn memory_left() -> Option<u64> {
    static LAST: Mutex<Option<(Instant, Option<u64>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, left)) = *last
        && at.elapsed() < Duration::from_millis(100)
    {
        return left;
    }
    let left = lower_known(
        crate::host::available_physical_ram(),
        super::residency::SystemCommit::sample().map(|c| c.headroom()),
    );
    *last = Some((Instant::now(), left));
    left
}

/// The lower of two amounts, either alone where the other is not known.
pub(super) fn lower_known(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Says once when the workers start pausing for memory and once when they
/// go on again.
fn note_memory_pause(paused: bool) {
    static PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if PAUSED.swap(paused, Ordering::Relaxed) != paused {
        let free_mb = crate::host::available_physical_ram().map(|a| a >> 20);
        let commit_headroom_mb = super::residency::SystemCommit::sample().map(|c| c.headroom() >> 20);
        if paused {
            tracing::info!(
                ?free_mb,
                ?commit_headroom_mb,
                "host pipeline workers: free memory or commit headroom under the floor, all but two paused"
            );
        } else {
            tracing::info!(?free_mb, ?commit_headroom_mb, "host pipeline workers: memory back over the floor, all working again");
        }
    }
}

/// Whether the workers run at normal priority while the title is held at
/// its menu ([`warming_up`]), and below normal only from then on.
/// `PALMLINE_PIPELINE_HOLD_PRIORITY=normal|below`.
fn raise_in_hold() -> bool {
    static RAISE: OnceLock<bool> = OnceLock::new();
    *RAISE.get_or_init(|| parse_raise_in_hold(std::env::var("PALMLINE_PIPELINE_HOLD_PRIORITY").ok().as_deref()))
}

pub(super) fn parse_raise_in_hold(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("normal" | "1") => true,
        Some("below" | "below_normal" | "0") => false,
        _ => RAISE_IN_HOLD_DEFAULT,
    }
}

const RAISE_IN_HOLD_DEFAULT: bool = false;

/// Whether a worker runs at normal priority for the pipeline it makes next.
pub(super) fn raised_now(holding: bool, raise_in_hold: bool) -> bool {
    holding && raise_in_hold
}

/// Gives up a pipeline's maker (`slot`, [`Pending::maker`]) when the worker
/// whose id it holds (`id`, [`worker_id`]) is done with it, however
/// [`Pending::make`] ends. Left to another worker that took it since: one
/// released unasked ([`Pending::release_if_unasked`]) can be asked for,
/// queued and taken again before the worker that released it gets here.
pub(super) struct Making<'a> {
    pub(super) slot: &'a AtomicU32,
    id: u32,
}

impl<'a> Making<'a> {
    pub(super) fn new(slot: &'a AtomicU32, id: u32) -> Self {
        Self { slot, id }
    }
}

impl Drop for Making<'_> {
    fn drop(&mut self) {
        // Sequentially consistent, before the worker looks at its mark
        // ([`raise_marked`]).
        let _ = self.slot.compare_exchange(self.id, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// Starts one pipeline worker. A worker the driver's compiler crashes under
/// never returns (see [`guard_start`]): `lost` replaces it with one of
/// these.
pub(super) fn spawn_worker() -> bool {
    spawn_worker_slot(None)
}

#[derive(Clone, Copy)]
pub(super) struct HoldRole {
    index: usize,
    steady: usize,
    #[cfg(all(windows, target_arch = "x86_64"))]
    mask: Option<usize>,
}

/// The slots of the background's workers, a bit each (slots past 63 are
/// not marked): `lost` replaces one with one of its kind
/// ([`is_background_slot`]).
static BACKGROUND_SLOTS: AtomicU64 = AtomicU64::new(0);

/// Whether the worker at `slot` is one of the background's.
pub(super) fn is_background_slot(slot: usize) -> bool {
    slot < 64 && BACKGROUND_SLOTS.load(Ordering::Relaxed) & (1 << slot) != 0
}

/// Sets the calling background worker's priority: normal for a pipeline a
/// draw asked for, else below normal, as the other workers in play. (At the
/// lowest the title's threads all but stopped them in its world.)
fn set_background_priority(normal: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL,
    };
    let priority = if normal { THREAD_PRIORITY_NORMAL } else { THREAD_PRIORITY_BELOW_NORMAL };
    // SAFETY: a plain call on our own thread's pseudo handle.
    unsafe {
        SetThreadPriority(GetCurrentThread(), priority);
    }
}

/// Starts one of the background's workers (`super::background`): it takes
/// only from the background's lanes, below normal priority but for a
/// pipeline a draw asked for (raised as the others are by a thread waiting
/// for the one it makes, [`super::priority::boost_maker`]), its reads at
/// background priority, and pauses for memory as the others do.
pub(super) fn spawn_background_worker() -> bool {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    if slot < 64 {
        BACKGROUND_SLOTS.fetch_or(1 << slot, Ordering::Relaxed);
    }
    let mut builder = std::thread::Builder::new().name(format!("palmline-pipelines-background-{slot}"));
    if let Some(stack) = worker_stack() {
        builder = builder.stack_size(stack);
    }
    let spawned = builder.spawn(move || {
        WORKER_SLOT.set(slot);
        register_worker(slot);
        let spare = (Mutex::new(()), AtomicU8::new(BOOST_NONE));
        let (lock, mark) = match (PRIORITY_LOCKS.get(slot), BOOSTED.get(slot)) {
            (Some(lock), Some(mark)) => (lock, mark),
            _ => (&spare.0, &spare.1),
        };
        let mut raised: Option<bool> = None;
        let mut io_low: Option<bool> = None;
        loop {
            // (Its slot is past the first two: it always pauses.)
            let paused = pauses_for_memory(slot.max(MEMORY_KEEP_WORKERS), memory_left(), pipeline_memory_floor());
            note_memory_pause(paused);
            if paused {
                std::thread::sleep(MEMORY_PAUSE);
                continue;
            }
            // While the title makes or waits for one, its queue has any, or
            // its world has just begun, no new one is started here.
            if super::contention::holds_back() {
                std::thread::sleep(super::contention::LOOK_AGAIN);
                super::contention::held_back(super::contention::LOOK_AGAIN);
                continue;
            }
            // Nor while the title's frames are under the line
            // (`PALMLINE_PIPELINE_BACKGROUND_MIN_FPS`, off by default).
            if !super::frame_pace::allows() {
                std::thread::sleep(super::frame_pace::LOOK_AGAIN);
                super::contention::held_back(super::frame_pace::LOOK_AGAIN);
                continue;
            }
            let p = next_background(slot);
            let asked = p.asked.load(Ordering::Relaxed) != u64::MAX;
            if boost_on_pop(lock, mark, &p, || {
                set_background_priority(true);
                true
            }) {
                BOOSTS.fetch_add(1, Ordering::Relaxed);
            }
            raised = set_own_priority(lock, mark, raised, asked, set_background_priority);
            if io_low != Some(!asked) {
                super::background::set_own_io_priority(!asked);
                io_low = Some(!asked);
            }
            super::background::keep_next(p.computes(), memory_left());
            BUSY.fetch_add(1, Ordering::Relaxed);
            super::contention::background_begins();
            {
                let _making = Making::new(&p.maker, worker_id(slot));
                let _compile = Compile::begin(slot, &p);
                crate::pipeline::spent::cpu_timed(|| p.make(None));
            }
            super::contention::background_ends(&p);
            BUSY.fetch_sub(1, Ordering::Relaxed);
            raised = after_made(lock, mark, raised);
            super::background::made(&p);
            super::background::finished_one();
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "host pipeline workers: one of the background's not started");
        false
    } else {
        WORKERS.fetch_add(1, Ordering::Relaxed);
        true
    }
}

fn spawn_worker_slot(hold_role: Option<HoldRole>) -> bool {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let mut builder = std::thread::Builder::new().name(format!("palmline-pipelines-{slot}"));
    if let Some(stack) = worker_stack() {
        builder = builder.stack_size(stack);
    }
    let spawned = builder.spawn(move || {
        WORKER_SLOT.set(slot);
        register_worker(slot);
        // Full speed while the game's window is in the background.
        keep_full_speed();
        // Its lock and mark ([`PRIORITY_LOCKS`], [`BOOSTED`]); a worker past
        // them (a replacement for one the compiler crashed under, [`lost`])
        // has its own, which no waiter raises by.
        let spare = (Mutex::new(()), AtomicU8::new(BOOST_NONE));
        let (lock, mark) = match (PRIORITY_LOCKS.get(slot), BOOSTED.get(slot)) {
            (Some(lock), Some(mark)) => (lock, mark),
            _ => (&spare.0, &spare.1),
        };
        #[cfg(all(windows, target_arch = "x86_64"))]
        let mask = hold_role
            .and_then(|role| role.mask)
            .filter(|_| affinity::unrestricted_thread());
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let mask = None;
        let mut raised: Option<bool> = None;
        loop {
            if let Some(role) = hold_role
                && leaves(role.index, role.steady, warming_up() || hold_workers_stay())
            {
                QUEUE.lock().unwrap_or_else(|e| e.into_inner()).leave(slot);
                WORKERS.fetch_sub(1, Ordering::Relaxed);
                return;
            }
            // Short of memory: all but the first workers wait, so that the
            // driver's compiles do not page the title out ([`pauses_for_memory`]).
            if slot >= MEMORY_KEEP_WORKERS {
                let paused = pauses_for_memory(slot, memory_left(), pipeline_memory_floor());
                note_memory_pause(paused);
                if paused {
                    std::thread::sleep(MEMORY_PAUSE);
                    continue;
                }
            }
            let asked = Instant::now();
            let (p, permit) = next(slot);
            // A draw asked for it before this worker took it: raised from the
            // start, and set back after it ([`after_made`]).
            if boost_on_pop(lock, mark, &p, || set_own_thread_priority(true)) {
                BOOSTS.fetch_add(1, Ordering::Relaxed);
            }
            // Below the title's own threads (loading, recording), but not
            // while it is held at its menu, where it has little to do
            // ([`raise_in_hold`]); not over a raise a waiter made meanwhile
            // ([`set_own_priority`]).
            let want = raised_now(warming_up(), raise_in_hold());
            raised = set_own_priority(lock, mark, raised, want, |normal| {
                set_own_thread_priority(normal);
            });
            let began = Instant::now();
            BUSY.fetch_add(1, Ordering::Relaxed);
            {
                // Cleared however `make` ends: no stale maker for a waiter
                // to raise. If the compiler crashes in here this thread never
                // returns: `lost` accounts for what follows for it.
                // Its permit too: given back by `lost` then, once.
                let _permit = permit;
                let _making = Making::new(&p.maker, worker_id(slot));
                let _compile = Compile::begin(slot, &p);
                crate::pipeline::spent::cpu_timed(|| p.make(mask));
            }
            BUSY.fetch_sub(1, Ordering::Relaxed);
            // Raised by a waiter: only the worker sets itself back, at its
            // next pipeline ([`after_made`]).
            raised = after_made(lock, mark, raised);
            let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
            WORKER_NS[0].fetch_add(ns(began - asked), Ordering::Relaxed);
            WORKER_NS[1].fetch_add(ns(began.elapsed()), Ordering::Relaxed);
            finished();
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "host pipeline workers: one not started");
        false
    } else {
        WORKERS.fetch_add(1, Ordering::Relaxed);
        true
    }
}

/// The workers' time since the start, in ns: waiting for a pipeline to
/// make, and making them (of which the translations' and the host's are
/// `TRANSLATION_NS` and the blobs' counts). Read by [`say_drained`].
pub(super) static WORKER_NS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The most pipelines waiting at once since the start: never reset, unlike
/// [`PEAK`] ([`say_drained`]); said when the hold ends ([`progress`]).
pub(super) static HOLD_PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: the "host pipelines: all made" line, after
/// a batch of 10 or more.
pub(super) fn say_drained() {
    use crate::pipeline::blobs::{LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        let (from_blob, compiled) = crate::pipeline::blobs::in_play_counts();
        tracing::debug!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed),
            left_to_workers_by_title_threads = LEFT_TO_WORKERS.load(Ordering::Relaxed),
            created_in_play = from_blob.n + compiled.n,
            created_in_play_from_blob = from_blob.n,
            from_blob_driver_ms = format_args!("{:.1}", from_blob.total_ms),
            from_blob_longest_ms = format_args!("{:.1}", from_blob.longest_ms),
            created_in_play_compiled = compiled.n,
            compiled_driver_ms = format_args!("{:.1}", compiled.total_ms),
            compiled_longest_ms = format_args!("{:.1}", compiled.longest_ms),
            blocked_ms_total = format_args!("{:.3}", blocked_ms()),
            kept_for_draws = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
            kept_compute = KEPT_COMPUTE.load(Ordering::Relaxed),
            released_unasked = RELEASED.load(Ordering::Relaxed),
            not_made_blob_on_disk = crate::pipeline::blobs::PASSED_OVER.load(Ordering::Relaxed),
            lasting_waits_kept = KEPT[0].load(Ordering::Relaxed),
            lasting_waits_lost = KEPT[1].load(Ordering::Relaxed),
            lasting_wait_ms = KEPT_MS.load(Ordering::Relaxed),
            created_graphics = CREATED[0].load(Ordering::Relaxed),
            created_compute = CREATED[1].load(Ordering::Relaxed),
            skipped_compiler_crash_list = SKIPPED_BAD.load(Ordering::Relaxed),
            workers_lost_to_compiler_crashes = GUARD_CAUGHT.load(Ordering::Relaxed),
            short_wait_episodes = SHORT[0].load(Ordering::Relaxed),
            short_wait_episode_ms = SHORT[1].load(Ordering::Relaxed),
            watchdog_feeds = FEEDS.load(Ordering::Relaxed),
            resident_gb = format_args!("{:.1}", crate::host::private_resident() as f64 / 1e9),
            workers_waiting_s = WORKER_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            workers_making_s = WORKER_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            translating_s = crate::pipeline::TRANSLATION_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            waiting_for_translations_s =
                crate::pipeline::TRANSLATION_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            "host pipelines: all made"
        );
    }
}
