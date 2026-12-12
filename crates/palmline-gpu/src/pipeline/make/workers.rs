//! The queue of pipelines to make and the workers that make them: how
//! many, their stacks, their makers' marks, and the line when they run out.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Pending;
use super::claims::{BUSY, KEPT, KEPT_MS, MADE_HERE, WORKERS};
use super::creation::CREATED;
use super::guard::{
    Compile, GUARD_CAUGHT, NEXT_SLOT, SKIPPED_BAD, WORKER_SLOT, amd_host, guard_start,
};
use super::hold::{finished, warming_up};
use super::priority::{
    BOOSTED, BOOSTS, BOOST_NONE, PRIORITY_LOCKS, after_made, boost_on_pop, keep_full_speed, register_worker,
    set_own_priority, set_own_thread_priority, worker_id,
};
use super::residency::{KEPT_COMPUTE, KEPT_FOR_DRAWS, RELEASED};
use super::waits::{SHORT, WAITING, blocked_ms};
use super::watchdog::FEEDS;

/// Where a pipeline stands with the makers.
pub(super) const NOT_QUEUED: u8 = 0;

/// Listed, or created by the title, and asked for by nothing yet.
pub(super) const QUEUED: u8 = 1;

/// A draw or dispatch asks for it now ([`ready`]): ahead of the queued.
pub(super) const REQUESTED: u8 = 2;

pub(super) const MAKING: u8 = 3;

/// How far into the graphics lane [`Queue::pop`] looks for a pipeline
/// whose new shaders no other worker is compiling: a material's variants
/// run to more than 64 in the world's load (a model of the queue over its
/// 22,882 pipelines left 441 such starts at 64, 4 at 256).
const GRAPHICS_SCAN: usize = 256;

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
}

impl Queue {
    pub(super) const fn new() -> Self {
        Self {
            compute_queued: VecDeque::new(),
            queued: VecDeque::new(),
            requested: VecDeque::new(),
            started: BTreeSet::new(),
            compiling: Vec::new(),
        }
    }

    /// Worker `worker` made what it popped last (or leaves, or is gone).
    pub(super) fn done(&mut self, worker: usize) {
        self.compiling.retain(|&(w, _)| w != worker);
    }

    /// Queues a pipeline, or puts a queued one among those asked for.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    pub(super) fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if p.computes() {
            self.compute_queued.push_back(p.clone());
        } else {
            self.queued.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    /// The next pipeline for worker `worker` to make, marked as being made
    /// by it ([`Pending::maker`]) under the queue's lock.
    pub(super) fn pop(&mut self, worker: usize) -> Option<Arc<Pending>> {
        self.done(worker);
        // A requested entry can have been claimed by a title thread ([`claim`]).
        let requested = std::iter::from_fn(|| self.requested.pop_front())
            .find(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED);
        // A queued entry can have been asked for since, and claimed.
        let p = requested
            .or_else(|| {
                std::iter::from_fn(|| self.compute_queued.pop_front())
                    .find(|p| p.queue_state.load(Ordering::Relaxed) == QUEUED)
            })
            .or_else(|| self.pop_graphics())?;
        for key in p.stage_keys() {
            if self.started.insert(key) {
                self.compiling.push((worker, key));
            }
        }
        p.queue_state.store(MAKING, Ordering::Relaxed);
        p.maker.store(worker_id(worker), Ordering::Release);
        Some(p)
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

static AVAILABLE: Condvar = Condvar::new();

/// Queues `p`, or puts it ahead of the queued for a draw that asks. Queue
/// changes and worker claims happen under the same lock.
pub(super) fn start(p: &Arc<Pending>, priority: u8) {
    // An ask looks under the lock ([`Queue::push`]): a worker may be about
    // to release the pipeline it is making ([`Pending::make`]).
    if priority != REQUESTED && p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            let waiting = WAITING.fetch_add(1, Ordering::Relaxed) + 1;
            PEAK.fetch_max(waiting, Ordering::Relaxed);
            HOLD_PEAK.fetch_max(waiting, Ordering::Relaxed);
        }
        AVAILABLE.notify_one();
    }
}

fn next(worker: usize) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop(worker) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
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
/// On AMD the default is capped at 8: the driver's compiler (amdxc64)
/// crashes under parallel load (palmline #208). An explicit
/// `PALMLINE_PRELOAD_THREADS` (or `PALMLINE_PRELOAD_CPU`) value still wins:
/// `low`, `medium`, `high`, `max` or a number.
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
    let asked = env_val.as_deref().and_then(|value| requested_workers(value, logical, ram_gib));
    let (mut workers, mut while_held) = asked.unwrap_or((default, hold_workers_for(logical, ram_gib)));
    if asked.is_none() && !crate::host::on_wine() && amd_host() {
        workers = workers.min(8);
        while_held = while_held.min(8);
        tracing::info!(
            workers,
            while_held,
            logical,
            "host pipeline workers: AMD default capped at 8 (amdxc64 compiler crashes, palmline #208; PALMLINE_PRELOAD_THREADS wins)"
        );
    }
    tracing::info!(workers, while_held, logical, ram_gib = ?ram_gib, "host pipeline workers: started");
    (workers, while_held)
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
/// ([`hold_workers_for`]), once the hold is over.
pub(super) fn leaves(index: usize, steady: usize, holding: bool) -> bool {
    index >= steady && !holding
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

/// Starts the workers ([`worker_count`]) on first use.
pub(super) fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        guard_start();
        let (steady, while_held) = worker_count();
        for i in 0..while_held {
            running |= spawn_worker_slot(Some((i, steady)));
        }
        running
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

fn spawn_worker_slot(hold_role: Option<(usize, usize)>) -> bool {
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
        let mut raised: Option<bool> = None;
        loop {
            if let Some((i, steady)) = hold_role
                && leaves(i, steady, warming_up())
            {
                QUEUE.lock().unwrap_or_else(|e| e.into_inner()).done(slot);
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
            let p = next(slot);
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
                let _making = Making::new(&p.maker, worker_id(slot));
                let _compile = Compile::begin(slot, &p);
                p.make();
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
