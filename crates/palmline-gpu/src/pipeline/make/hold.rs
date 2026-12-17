//! The title held at its menu until the queue is empty, the progress
//! panel across the top of the picture, and preload runs.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::claims::{BUSY, HERE_NOW, WORKERS};
use super::creation::{LISTED_QUEUED, QUAD_AT_CREATION, quad_prewarm};
use super::priority::BOOSTS;
use super::guard::PRELOAD_EXIT;
use super::residency::{
    PRESSURE_SAMPLE_INTERVAL, note_commit_pressure,
    DRAWN_COMMIT_LOW, DXIL_EVICTION_ASKED, GUARD_REFRESH, apply_drawn_commit_guard, commit_sample_wanted,
    COMMIT_SAMPLE_INTERVAL, KEPT_FOR_DRAWS, KEPT_PLAYED, LOW_COMMIT_HEADROOM_BYTES, SystemCommit,
    drawn_commit_headroom_low, keep_drawn_pipelines_enabled, keep_graphics_pipelines,
    refresh_drawn_commit_guard,
};
use super::waits::WAITING;
use super::watchdog::feeder;
use super::workers::{HOLD_PEAK, QUEUE, WORKER_NS, say_drained};
use super::world_load::{WORLD_LOAD_CAP, WORLD_LOAD_KEPT, WORLD_LOAD_MARKED, keep_world_load, note_hold_ended};

/// Startup worker burst, independent of whether the menu takes input.
pub(super) static HOLD: AtomicBool = AtomicBool::new(false);

/// Whether the title gets no input yet: from its first creation of a
/// pipeline until the workers' queue has been empty for [`HOLD_EMPTY`]
/// with the listed pipelines queued. The title's menu shows and its world
/// does not start; the menu's own first batch is created within 4 s of
/// the first creation (58,003 graphics pipelines), far
/// faster than the workers make it, so a queue that long empty has no
/// more coming before a button is pressed. Held once: the pipelines the title creates
/// later (the second batch of a first run, with no list; tens in play)
/// are made beside the title.
///
/// With `PALMLINE_MENU_INPUT_EARLY=1` the menu takes input once the listed
/// pipelines are queued ([`give_input_early`]); the workers keep their
/// warm-up ([`warming_up`]) and the render-phase build still waits for
/// every queued pipeline ([`wait_until_all_made`]).
pub fn holding_input() -> bool {
    HOLD.load(Ordering::Relaxed) && !INPUT_EARLY.load(Ordering::Relaxed)
}

/// Whether the workers' warm-up runs: from the title's first creation of a
/// pipeline until the queue has been empty for [`HOLD_EMPTY`] with the
/// listed pipelines queued; [`holding_input`] unless the menu got its input
/// early.
pub(super) fn warming_up() -> bool {
    HOLD.load(Ordering::Relaxed)
}

/// The script clock starts at the first input release, once per process.
pub(super) struct MenuInput(OnceLock<Instant>);

impl MenuInput {
    fn release(&self) -> bool {
        self.0.set(Instant::now()).is_ok()
    }
}

pub(super) static INPUT: MenuInput = MenuInput(OnceLock::new());

/// The menu got its input before the warm-up ended ([`give_input_early`]).
static INPUT_EARLY: AtomicBool = AtomicBool::new(false);

/// Whether the menu may take input during the warm-up: asked for
/// (`PALMLINE_MENU_INPUT_EARLY=1`), the render-phase detour placed (the
/// barrier that keeps the world's load behind every queued pipeline), and
/// not a preload run.
pub(super) fn input_early_allowed(asked: bool, hooked: bool, preload: bool) -> bool {
    asked && hooked && !preload
}

/// Called once the listed pipelines are queued: gives the menu its input
/// if [`input_early_allowed`]. Opens the world-load window then too
/// ([`note_hold_ended`]), as a start can now come before the warm-up ends.
pub(super) fn give_input_early(hooked: bool) {
    let asked = palmline_core::switch::on("PALMLINE_MENU_INPUT_EARLY");
    let preload = preload_asked(std::env::var("PALMLINE_PRELOAD").ok().as_deref());
    if input_early_allowed(asked, hooked, preload) && !INPUT_EARLY.swap(true, Ordering::Relaxed) {
        note_hold_ended();
        INPUT.release();
        tracing::info!(
            waiting = WAITING.load(Ordering::Relaxed),
            "pipelines (PALMLINE_MENU_INPUT_EARLY): the menu takes input during the warm-up; the render phases still wait for every queued pipeline"
        );
    }
}

const HOLD_EMPTY: Duration = Duration::from_secs(3);

/// Once `Some`, [`holding_input`] reads `false` even during the worker burst.
pub fn input_given_at() -> Option<Instant> {
    INPUT.0.get().copied()
}

/// [`HOLD_EMPTY`] with the background on (`super::background`): what the
/// title creates at its menu goes there, not to the queue the hold waits
/// for, so a second of it empty is enough.
const HOLD_EMPTY_BACKGROUND: Duration = Duration::from_secs(1);

/// How long the queue is empty before the hold ends.
fn hold_empty() -> Duration {
    if super::background::on() { HOLD_EMPTY_BACKGROUND } else { HOLD_EMPTY }
}

/// With pipelines waiting and none made for this long, the title is held
/// for them no more ([`progress`], [`wait_until_all_made`]): both waits had
/// no limit, so anything that kept a pipeline from being made (a worker
/// that waits for good, a compile that never returns) kept the title at its
/// menu or its loading screen for good, the count a few short of its end,
/// with nothing in the log. `PALMLINE_HOLD_STUCK_S=<s>` sets it, `0` waits
/// with no limit as before. Nothing is stopped: the workers go on, and a
/// pipeline made later is taken as one made in play.
const HOLD_STUCK_DEFAULT_S: u64 = 180;

/// [`HOLD_STUCK_DEFAULT_S`] or `PALMLINE_HOLD_STUCK_S`; None: no limit.
fn hold_stuck() -> Option<Duration> {
    static LIMIT: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| hold_stuck_from(std::env::var("PALMLINE_HOLD_STUCK_S").ok().as_deref()))
}

/// [`hold_stuck`] for the variable's value: unset or not a number, the
/// default; `0`, no limit.
pub(super) fn hold_stuck_from(value: Option<&str>) -> Option<Duration> {
    let s = value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(HOLD_STUCK_DEFAULT_S);
    (s != 0).then(|| Duration::from_secs(s))
}

/// Whether the hold is stuck: pipelines are waiting, none was made for
/// `still` (since the count of those made last changed), and that is at
/// least the `limit`.
pub(super) fn hold_is_stuck(waiting: u64, still: Duration, limit: Option<Duration>) -> bool {
    waiting > 0 && limit.is_some_and(|limit| still >= limit)
}

/// None was made for [`hold_stuck`] with some waiting, and none has been
/// since: the hold and the render-phase wait end ([`progress`]).
static STUCK: AtomicBool = AtomicBool::new(false);

/// Whether the title went on without the pipelines still waiting ([`STUCK`]).
pub(super) fn stuck() -> bool {
    STUCK.load(Ordering::Relaxed)
}

/// How often the hold says how far it is ([`progress`]).
const HOLD_PHASES_EVERY: Duration = Duration::from_secs(30);

/// The title's render phases are built ([`wait_until_all_made`] returned):
/// its creations from then are in play.
pub(super) static PHASES_DONE: AtomicBool = AtomicBool::new(false);

/// Whether the title stands in [`wait_until_all_made`] (its watchdog is
/// fed meanwhile, [`feeder`]).
pub(super) static AT_PHASES: AtomicBool = AtomicBool::new(false);

/// Returns when no pipeline is queued or being made: called on the
/// title's thread where the title itself waits for all its pipeline jobs,
/// at the end of the routine that builds its render phases
/// (`frame_render_phases_create`).
/// That routine's constructors create the
/// title's second batch, some 23,500 pipelines, after the start is
/// pressed, and then wait with no limit for the console's compiles; here
/// a creation returns at once, so that wait is over at once and the world
/// started 23 s later with the batch still being made. In a run whose
/// list named the batch ([`listed`]) the queue is empty by then, and this
/// returns at once; in a first run the title stands on its loading screen
/// until the batch is made, the count at the top ([`progress`]).
pub fn wait_until_all_made() {
    let began = Instant::now();
    // The background's pipelines kept resident once made: the world's first
    // frames draw with them, so the title waits for them here, on its
    // loading screen, made by every worker (`super::background`).
    // On a cold start every one left there (`super::background::cold`).
    if super::background::on() {
        if super::background::cold() {
            let moved = super::workers::promote_all();
            tracing::info!(
                moved,
                waiting = WAITING.load(Ordering::Relaxed),
                kept_for_the_world = super::world_load::WORLD_LOAD_KEPT.load(Ordering::Relaxed),
                "pipelines: a cold start; every pipeline the title created is made before the world"
            );
        } else {
            let moved = super::workers::promote_kept();
            tracing::info!(
                moved,
                in_the_background = super::background::waiting(),
                "pipelines: the background's resident ones not made yet are made before the world"
            );
        }
    }
    let waiting = WAITING.load(Ordering::Relaxed);
    feeder();
    AT_PHASES.store(true, Ordering::Relaxed);
    while WAITING.load(Ordering::Relaxed) > 0 && !STUCK.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Still on the loading screen, the watchdog fed: the driver's cache mapped now rather
    // than at the world's first uncached pipeline (`crate::drivercache`).
    crate::drivercache::warm_at_startup();
    AT_PHASES.store(false, Ordering::Relaxed);
    let still_waiting = WAITING.load(Ordering::Relaxed);
    if still_waiting > 0 {
        tracing::warn!(
            still_waiting,
            ms = began.elapsed().as_millis() as u64,
            "pipelines: the title's render phases are built with pipelines still waiting that are not being made \
             (said by the progress thread, PALMLINE_HOLD_STUCK_S); the title goes on without them"
        );
    }
    PHASES_DONE.store(true, Ordering::Relaxed);
    super::waits::GAMEPLAY.finish_load();
    super::contention::world_began();
    tracing::info!(
        queued_at_its_start = waiting,
        ms = began.elapsed().as_millis() as u64,
        cold = super::background::cold(),
        cpu = %cpu_line(),
        kinds = %crate::pipeline::blobs::kinds_line(),
        since_the_hold = %since_the_hold(),
        "pipelines: the title's render phases are built, it was held until every queued pipeline was made"
    );
    if keep_world_load() {
        tracing::info!(
            world_load_kept = WORLD_LOAD_KEPT.load(Ordering::Relaxed),
            world_load_marked = WORLD_LOAD_MARKED.load(Ordering::Relaxed),
            world_load_cap = WORLD_LOAD_CAP.load(Ordering::Relaxed),
            "pipelines: the world's load is over, no more of its pipelines are marked to keep (PALMLINE_KEEP_WORLD_LOAD=0 to disable)"
        );
    }
}

/// The parts' totals and the workers' making time when the hold ended
/// ([`since_the_hold`]).
static AT_HOLD_END: std::sync::Mutex<Option<([u64; crate::pipeline::spent::PARTS], u64)>> = std::sync::Mutex::new(None);

fn note_hold_end_parts() {
    let now = (crate::pipeline::spent::totals(), WORKER_NS[1].load(Ordering::Relaxed) / 1000);
    *AT_HOLD_END.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
}

/// Where the workers' time went since the hold ended (`crate::pipeline::spent`):
/// on a cold start, the world's load.
fn since_the_hold() -> String {
    let Some((from, busy)) = *AT_HOLD_END.lock().unwrap_or_else(|e| e.into_inner()) else {
        return "the hold has not ended".into();
    };
    crate::pipeline::spent::line(from, (WORKER_NS[1].load(Ordering::Relaxed) / 1000).saturating_sub(busy))
}

/// Pipelines made of those ever queued (by workers and by title threads).
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// One left the queue made.
pub(super) fn finished() {
    FINISHED.fetch_add(1, Ordering::Relaxed);
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        say_drained();
    }
}

/// Starts the thread that shows the queue's progress across the top of
/// the picture while pipelines are being made, a bar and "made / of" for
/// the batch since the queue was last empty (while the title is held, and
/// later for a batch of [`SHOWN_FROM`] or more), and that ends the hold.
pub(super) fn progress() {
    /// A batch smaller than this after the hold is not shown: a handful
    /// made in play would flash the bar.
    const SHOWN_FROM: u64 = 10;
    let spawned = std::thread::Builder::new().name("palmline-pipelines-progress".into()).spawn(|| {
        // The batch counts from now ([`batch`]); since when the queue is empty.
        begin_batch();
        let _ = cpu_line();
        let mut empty_since: Option<Instant> = None;
        let mut shown: Option<Batch> = None;
        let began = Instant::now();
        let mut said_at = began;
        let mut last_commit_sample = Instant::now();
        let mut last_pressure_sample = Instant::now();
        let mut commit_warning_active = false;
        // All that was made when one was last made, and when that was
        // ([`hold_stuck`]).
        let mut still = (FINISHED.load(Ordering::Relaxed), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(250));
            super::background::tick();
            super::contention::tick();
            let finished_now = FINISHED.load(Ordering::Relaxed);
            let waiting_now = WAITING.load(Ordering::Relaxed);
            if finished_now != still.0 || waiting_now == 0 {
                still = (finished_now, Instant::now());
                STUCK.store(false, Ordering::Relaxed);
            } else if !STUCK.load(Ordering::Relaxed) && hold_is_stuck(waiting_now, still.1.elapsed(), hold_stuck()) {
                let (lanes, first_compiles) = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).lanes();
                tracing::warn!(
                    waiting = waiting_now,
                    s = still.1.elapsed().as_secs(),
                    workers_busy = BUSY.load(Ordering::Relaxed),
                    title_threads_making = HERE_NOW.load(Ordering::Relaxed),
                    queued_requested_compute_graphics = ?lanes,
                    first_compiles_in_flight = first_compiles,
                    held = HOLD.load(Ordering::Relaxed),
                    "pipelines: none was made for this long with these still waiting; the title is held for them no \
                     more and goes on (PALMLINE_HOLD_STUCK_S; nothing is stopped, they are taken when made)"
                );
                STUCK.store(true, Ordering::Relaxed);
                super::background::decide_cold();
                if HOLD.swap(false, Ordering::Relaxed) {
                    note_hold_ended();
                    super::background::start();
                }
                if shown.take().is_some() {
                    crate::overlay::hide_top();
                }
            }
            if STUCK.load(Ordering::Relaxed) {
                continue;
            }
            let paused = DRAWN_COMMIT_LOW.load(Ordering::Relaxed);
            let guard_due = commit_sample_wanted(keep_graphics_pipelines(), keep_drawn_pipelines_enabled(), paused)
                && last_commit_sample.elapsed() >= COMMIT_SAMPLE_INTERVAL;
            // Whatever the retention settings and whether pipelines are being
            // made, when commit pressure is enabled: this thread runs for the
            // whole session, so the level follows play.
            let pressure_due = crate::commit_pressure::enabled()
                && last_pressure_sample.elapsed() >= PRESSURE_SAMPLE_INTERVAL;
            if guard_due || pressure_due {
                // One reading for both when both are due.
                let commit = {
                    // The guard's reading is taken under its lock
                    // ([`refresh_drawn_commit_guard`]); the pressure's alone
                    // needs none.
                    let _one = guard_due.then(|| GUARD_REFRESH.lock().unwrap_or_else(|e| e.into_inner()));
                    let commit = SystemCommit::sample();
                    if guard_due {
                        last_commit_sample = Instant::now();
                        if let Some(commit) = &commit {
                            if keep_graphics_pipelines() {
                                let low = commit.headroom() < LOW_COMMIT_HEADROOM_BYTES;
                                if low && !commit_warning_active {
                                    commit.report(LOW_COMMIT_HEADROOM_BYTES, "running");
                                }
                                commit_warning_active = low;
                            }
                            // Every sample, not only a low one: a pause ends
                            // once the headroom is back (#2446). A paused
                            // guard is looked at whatever the settings: a
                            // quad mask variant's worker pauses it with
                            // drawn-pipeline retention off.
                            if keep_drawn_pipelines_enabled() || DRAWN_COMMIT_LOW.load(Ordering::Relaxed) {
                                apply_drawn_commit_guard(commit, true);
                            }
                        }
                    }
                    commit
                };
                // The guard's lock is released: a rise of the level takes
                // the mip handles' lock (`crate::mips::trim_kept`).
                if pressure_due {
                    last_pressure_sample = Instant::now();
                    if let Some(commit) = &commit {
                        note_commit_pressure(commit);
                    }
                }
            }
            // With `GUARD_REFRESH` released: the pause was seen here or elsewhere.
            if DXIL_EVICTION_ASKED.swap(false, Ordering::Relaxed) {
                crate::pipeline::evict_dxil();
            }
            crate::pipeline::blobs::report_writer_warnings();
            let waiting = WAITING.load(Ordering::Relaxed);
            let now = batch();
            let (made, of) = (now.finished, now.of);
            let hold = HOLD.load(Ordering::Relaxed);
            if !hold && AT_PHASES.load(Ordering::Relaxed) && said_at.elapsed() >= HOLD_PHASES_EVERY {
                // How far the loading screen's wait is (a cold start makes the
                // world's load there, minutes of it).
                said_at = Instant::now();
                tracing::info!(
                    made,
                    of,
                    workers_busy = BUSY.load(Ordering::Relaxed),
                    title_threads_making = HERE_NOW.load(Ordering::Relaxed),
                    cpu = %cpu_line(),
                    kinds = %crate::pipeline::blobs::kinds_line(),
                    "pipelines: the render phases wait"
                );
            }
            if hold && said_at.elapsed() >= HOLD_PHASES_EVERY && made > 0 {
                // How far the hold is, and where the workers' time went
                // (`crate::pipeline::spent`): for a run ended before the hold.
                said_at = Instant::now();
                tracing::info!(
                    made,
                    of,
                    created_without_blob = crate::pipeline::blobs::MADE.load(Ordering::Relaxed),
                    loaded_with_blob = crate::pipeline::blobs::LOADED.load(Ordering::Relaxed),
                    waited_for_a_twin = crate::pipeline::blobs::TWINS.load(Ordering::Relaxed),
                    s = began.elapsed().as_secs(),
                    workers_busy = BUSY.load(Ordering::Relaxed),
                    title_threads_making = HERE_NOW.load(Ordering::Relaxed),
                    cpu = %cpu_line(),
                    kinds = %crate::pipeline::blobs::kinds_line(),
                    "pipelines: holding; phases: {}",
                    crate::pipeline::spent::line([0; crate::pipeline::spent::PARTS], WORKER_NS[1].load(Ordering::Relaxed) / 1000)
                );
            }
            if waiting == 0 {
                let since = *empty_since.get_or_insert_with(Instant::now);
                if hold && LISTED_QUEUED.load(Ordering::Relaxed) && since.elapsed() >= hold_empty() {
                    note_hold_ended();
                    note_hold_end_parts();
                    super::background::decide_cold();
                    HOLD.store(false, Ordering::Relaxed);
                    // False when the menu got its input early.
                    let released = INPUT.release();
                    super::background::start();
                    let (shader_cache_hits, shader_cache_misses) = crate::shader_cache::counts();
                    // The `_s` times are thread-seconds summed over every
                    // thread since the start, as in the "host pipelines: all
                    // made" line: they run past the wall time with workers
                    // side by side.
                    let secs = |ns: &AtomicU64| ns.load(Ordering::Relaxed) as f64 / 1e9;
                    let loaded = crate::pipeline::blobs::LOADED.load(Ordering::Relaxed);
                    let passed_over = crate::pipeline::blobs::PASSED_OVER.load(Ordering::Relaxed);
                    let compiled = crate::pipeline::blobs::MADE.load(Ordering::Relaxed);
                    tracing::info!(
                        made,
                        hold_s = format_args!("{:.1}", began.elapsed().as_secs_f64()),
                        blobs = start_kind(loaded, passed_over, compiled),
                        resident_graphics = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
                        loaded_with_blob = loaded,
                        skipped_with_blob = passed_over,
                        kept_for_play = KEPT_PLAYED.load(Ordering::Relaxed),
                        preload_card_stopped = super::residency::PRELOAD_CARD_STOPPED.load(Ordering::Relaxed),
                        created_without_blob = compiled,
                        waited_for_a_twin = crate::pipeline::blobs::TWINS.load(Ordering::Relaxed),
                        manifest_skipped = crate::pipeline::manifest::SKIPPED.load(Ordering::Relaxed),
                        amd_skipped_unasked = super::residency::AMD_SKIPPED_UNASKED.load(Ordering::Relaxed),
                        in_the_background = super::background::waiting(),
                        translating_s = format_args!("{:.1}", secs(&crate::pipeline::TRANSLATION_NS[0])),
                        waiting_for_translations_s = format_args!("{:.1}", secs(&crate::pipeline::TRANSLATION_NS[1])),
                        workers_making_s = format_args!("{:.1}", secs(&WORKER_NS[1])),
                        pipeline_queue_peak = HOLD_PEAK.load(Ordering::Relaxed),
                        blob_writer_queue_peak = crate::pipeline::blobs::queue_peak(),
                        blob_writer_skipped_full = crate::pipeline::blobs::skipped_full(),
                        shader_cache_hits,
                        shader_cache_misses,
                        worker_priority_boosts = BOOSTS.load(Ordering::Relaxed),
                        "pipelines: every queued one is made, {}",
                        if released { "the title gets its input" } else { "startup warmup complete" }
                    );
                    // Where the workers' time went (`crate::pipeline::spent`), as `palmline warm` says it.
                    tracing::info!(
                        workers = WORKERS.load(Ordering::Relaxed),
                        cpu = %cpu_line(),
                        kinds = %crate::pipeline::blobs::kinds_line(),
                        "pipelines: the hold's phases: {}",
                        crate::pipeline::spent::line(
                            [0; crate::pipeline::spent::PARTS],
                            WORKER_NS[1].load(Ordering::Relaxed) / 1000
                        )
                    );
                    if quad_prewarm() {
                        tracing::info!(
                            quad_variants_at_creation = QUAD_AT_CREATION.load(Ordering::Relaxed),
                            "pipelines (PALMLINE_QUAD_PREWARM): quad mask variants queued with their pipeline's creation"
                        );
                    }
                    if preload_asked(std::env::var("PALMLINE_PRELOAD").ok().as_deref()) {
                        preload_done(made);
                    }
                    // The warmup's translations' code is read again only by a
                    // pipeline made later, which translates it again.
                    crate::pipeline::evict_dxil();
                }
                if !HOLD.load(Ordering::Relaxed) {
                    begin_batch();
                    if shown.take().is_some() {
                        crate::overlay::hide_top();
                    }
                    continue;
                }
            } else {
                empty_since = None;
            }
            // (Palmline builds the pipelines in its launcher: the window only with
            // PALMLINE_PIPELINE_WINDOW=1; the performance card says the same counts meanwhile.)
            if window_asked() && (hold || of >= SHOWN_FROM) && shown != Some(now) {
                shown = Some(now);
                crate::overlay::show_at_top(progress_panel(now));
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread for their progress, the title is not held at its menu");
        note_hold_ended();
        HOLD.store(false, Ordering::Relaxed);
        INPUT.release();
        super::background::start();
    }
}

/// The process's processor time since the hold's progress thread began and
/// the makers' (workers and title threads) in their makings, with the
/// workers' wall time in them: "process 5129 s (12.7 processors), makers
/// 4571 s in workers' makings of 6363 s" (a cold start's hold: the driver's
/// compiles work, they do not wait).
fn cpu_line() -> String {
    static START: std::sync::OnceLock<(Instant, u64)> = std::sync::OnceLock::new();
    let (start, cpu_then) = *START.get_or_init(|| (Instant::now(), crate::pipeline::spent::process_cpu_us()));
    let process = crate::pipeline::spent::process_cpu_us().saturating_sub(cpu_then) as f64 / 1e6;
    let makers = crate::pipeline::spent::making_cpu_us() as f64 / 1e6;
    let busy = WORKER_NS[1].load(Ordering::Relaxed) as f64 / 1e9;
    let wall = start.elapsed().as_secs_f64().max(1e-3);
    format!(
        "process {process:.0} s ({:.1} processors), makers {makers:.0} s in workers' makings of {busy:.0} s",
        process / wall
    )
}

/// Whether the pipelines' progress window is asked for (`PALMLINE_PIPELINE_WINDOW=1`):
/// off in Palmline, whose launcher builds the pipelines before the start.
fn window_asked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PALMLINE_PIPELINE_WINDOW").is_ok_and(|v| v.trim() == "1"))
}

/// The batch of pipelines the progress counts ([`progress`]), since the
/// queue was last empty: those finished, of how many (finished and still
/// queued); of the finished, those that came from their blobs on disk
/// (created from it, or passed over because it is there) and those the
/// driver compiled. The two are told apart on the screen: a start after
/// `palmline warm` compiles next to none, and a count of all as
/// "compiling" read as tens of thousands of compiles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Batch {
    pub(crate) finished: u64,
    pub(crate) of: u64,
    pub(crate) loaded: u64,
    pub(crate) built: u64,
}

/// [`FINISHED`], `blobs::MADE`, `blobs::LOADED` and `blobs::PASSED_OVER`
/// when the batch began.
static BATCH_FROM: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn batch_now() -> [u64; 4] {
    use crate::pipeline::blobs::{LOADED, MADE, PASSED_OVER};
    [&FINISHED, &MADE, &LOADED, &PASSED_OVER].map(|c| c.load(Ordering::Relaxed))
}

/// A new batch counts from now.
fn begin_batch() {
    for (from, now) in BATCH_FROM.iter().zip(batch_now()) {
        from.store(now, Ordering::Relaxed);
    }
}

/// The batch so far.
pub(crate) fn batch() -> Batch {
    let from = BATCH_FROM.each_ref().map(|f| f.load(Ordering::Relaxed));
    let [finished, built, loaded, passed] = batch_now();
    let finished = finished.saturating_sub(from[0]);
    Batch {
        finished,
        of: finished + WAITING.load(Ordering::Relaxed),
        loaded: loaded.saturating_sub(from[2]) + passed.saturating_sub(from[3]),
        built: built.saturating_sub(from[1]),
    }
}

/// `n` with its thousands grouped as the language writes them
/// (`number.group`: "37.000", "37,000").
pub(crate) fn grouped(n: u64) -> String {
    let mark = palmline_core::i18n::text("number.group");
    group_digits(n, if mark == "number.group" { "," } else { mark })
}

/// What a start did with the pipelines' blobs, for the hold's last line:
/// whether it reused the blobs an earlier start left (`loaded` from them, or
/// `passed_over` with them on disk, the warm manifest's included) or
/// compiled most anew (`compiled`). Reuse once a quarter or more of what
/// was made came from a blob; a start that made nothing because every
/// listed pipeline's blob was on disk is the warmest of all (after
/// larpcity/larp 77482fb1, #2993, KelboLive, GPL-3.0).
pub(super) fn start_kind(loaded: u64, passed_over: u64, compiled: u64) -> &'static str {
    match (loaded, compiled) {
        (0, 0) if passed_over > 0 => "reused: every listed pipeline's blob was on disk, none made",
        (0, 0) => "none: no pipeline was listed or made",
        _ if loaded.saturating_mul(3) >= compiled => "reused: a quarter or more were made from their blobs",
        _ => "not reused: most were compiled anew",
    }
}

pub(super) fn group_digits(n: u64, mark: &str) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(mark);
        }
        out.push(c);
    }
    out
}

/// The progress panel: those loaded from their blobs of all in the batch,
/// those compiled, and a bar under them.
fn progress_panel(b: Batch) -> crate::overlay::Panel {
    use crate::overlay::{Band, Panel, Row, Span, Tone};
    use palmline_core::i18n::{display_width, text};
    const COLUMNS: u16 = 34;
    let row = |label: &str, value: String| {
        let w = display_width(&value) as u16;
        Row {
            band: Band::Plain,
            spans: vec![
                Span { column: 0, text: label.into(), tone: Tone::Dim },
                Span { column: COLUMNS.saturating_sub(w), text: value, tone: Tone::Value },
            ],
        }
    };
    let filled = if b.of == 0 { u16::MAX } else { (b.finished.min(b.of) * u64::from(u16::MAX) / b.of) as u16 };
    Panel {
        columns: COLUMNS,
        rows: vec![
            row(text("perf.pipelines_loaded"), format!("{} / {}", grouped(b.loaded), grouped(b.of))),
            row(text("perf.pipelines_built"), grouped(b.built)),
            Row { band: Band::Meter { parts: vec![(filled, [0xff, 0x3d, 0x9a])], mark: None, thick: 3 }, spans: Vec::new() },
        ],
    }
    .fit(COLUMNS)
}

/// `PALMLINE_PRELOAD=1` (off unless set): the run only makes the pipelines the
/// list of earlier runs names, then leaves before any input, once the
/// list and the blobs are on disk; the next start finds them all and its
/// hold at the menu is short. `PALMLINE_PRELOAD_FLUSH_S` (default 120): how long
/// it waits at most for the blob writer before leaving.
pub fn preload_done(made: u64) -> ! {
    crate::pipeline::blobs::save_created();
    // The blobs are written by their own thread: until it has none left.
    let limit = Duration::from_secs(flush_limit_s(std::env::var("PALMLINE_PRELOAD_FLUSH_S").ok().as_deref()));
    let began = Instant::now();
    while !flushed(crate::pipeline::blobs::queued_writes(), began.elapsed(), limit) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let not_written = crate::pipeline::blobs::queued_writes();
    let code = preload_exit_code(not_written);
    crate::pipeline::blobs::report_writer_warnings();
    tracing::info!(
        made,
        blobs_not_written = not_written,
        blobs_skipped_full = crate::pipeline::blobs::skipped_full(),
        exit_code = code,
        "pipelines: preload done, leaving"
    );
    // This exit skips the runner's cleanup after run() returns.
    if let Some(hook) = PRELOAD_EXIT.get() {
        hook();
    }
    palmline_core::logging::flush();
    std::process::exit(code);
}

/// The preload run's exit status: 1 when it left at its limit with blobs
/// still queued for writing (a script chaining it with `&&` stops), else 0.
pub(super) fn preload_exit_code(not_written: u64) -> i32 {
    i32::from(not_written != 0)
}

pub(super) const PRELOAD_FLUSH_S: u64 = 120;

/// Whether `PALMLINE_PRELOAD`'s value asks for a preload run, which leaves
/// before any input: only `1` (or `on`, `true`, `yes`), case and
/// surrounding whitespace ignored. Anything else, empty and `0 ` (cmd
/// keeps the space in `set PALMLINE_PRELOAD=0 && ...`) among them, is a
/// normal run.
pub(super) fn preload_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// `PALMLINE_PRELOAD_FLUSH_S`'s value in seconds, [`PRELOAD_FLUSH_S`] when unset or not a number.
pub(super) fn flush_limit_s(value: Option<&str>) -> u64 {
    value.and_then(|s| s.trim().parse().ok()).unwrap_or(PRELOAD_FLUSH_S)
}

/// Whether a preload run leaves: the blob writer has none queued, or
/// `limit` has passed. With a fixed wait of 10 s a run of 12 workers left
/// 5,722 of 74,632 blobs unwritten.
///
/// No moment is given for the last blobs to be queued: a pipeline's blob
/// is counted (`blobs::keep`, from the making on the worker's own thread)
/// before the making returns and the pipeline counts finished, and the run
/// gets here only after the queue of pipelines was empty for `HOLD_EMPTY`.
/// The second it used to wait was most of a short preload process's time
/// (Darner, TrustNo1, c795c486: three processes of 40 pipelines took about
/// 1.5 s each, 0.3 s of it making them).
pub(super) fn flushed(queued: u64, waited: Duration, limit: Duration) -> bool {
    waited >= limit || queued == 0
}

#[cfg(test)]
mod stuck_tests {
    use super::{hold_is_stuck, hold_stuck_from};
    use std::time::Duration;

    #[test]
    fn the_stuck_limit_is_three_minutes_unless_set_and_0_is_none() {
        assert_eq!(hold_stuck_from(None), Some(Duration::from_secs(180)));
        assert_eq!(hold_stuck_from(Some("not a number")), Some(Duration::from_secs(180)));
        assert_eq!(hold_stuck_from(Some(" 600 ")), Some(Duration::from_secs(600)));
        assert_eq!(hold_stuck_from(Some("0")), None);
    }

    #[test]
    fn a_hold_is_stuck_only_with_some_waiting_and_none_made_for_the_limit() {
        let limit = Some(Duration::from_secs(180));
        assert!(!hold_is_stuck(5, Duration::from_secs(179), limit));
        assert!(hold_is_stuck(5, Duration::from_secs(180), limit));
        assert!(!hold_is_stuck(0, Duration::from_secs(600), limit));
        assert!(!hold_is_stuck(5, Duration::from_secs(3600), None));
    }
}
