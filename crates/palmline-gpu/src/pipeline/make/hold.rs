//! The title held at its menu until the queue is empty, the progress
//! panel across the top of the picture, and preload runs.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::claims::WORKERS;
use super::creation::{LISTED_QUEUED, QUAD_AT_CREATION, quad_prewarm};
use super::priority::BOOSTS;
use super::residency::{
    COMMIT_SAMPLE_INTERVAL, KEPT_FOR_DRAWS, KEPT_PLAYED, LOW_COMMIT_HEADROOM_BYTES, SystemCommit,
    drawn_commit_headroom_low, keep_drawn_pipelines_enabled, keep_graphics_pipelines,
    refresh_drawn_commit_guard,
};
use super::waits::WAITING;
use super::watchdog::feeder;
use super::workers::{HOLD_PEAK, WORKER_NS, say_drained};
use super::world_load::{WORLD_LOAD_KEPT, WORLD_LOAD_MARKED, keep_world_load, note_hold_ended};

/// Whether the title is kept at its menu ([`holding_input`]).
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
        tracing::info!(
            waiting = WAITING.load(Ordering::Relaxed),
            "pipelines (PALMLINE_MENU_INPUT_EARLY): the menu takes input during the warm-up; the render phases still wait for every queued pipeline"
        );
    }
}

const HOLD_EMPTY: Duration = Duration::from_secs(3);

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
    let waiting = WAITING.load(Ordering::Relaxed);
    feeder();
    AT_PHASES.store(true, Ordering::Relaxed);
    while WAITING.load(Ordering::Relaxed) > 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    AT_PHASES.store(false, Ordering::Relaxed);
    PHASES_DONE.store(true, Ordering::Relaxed);
    tracing::info!(
        queued_at_its_start = waiting,
        ms = began.elapsed().as_millis() as u64,
        "pipelines: the title's render phases are built, it was held until every queued pipeline was made"
    );
    if keep_world_load() {
        tracing::info!(
            world_load_kept = WORLD_LOAD_KEPT.load(Ordering::Relaxed),
            world_load_marked = WORLD_LOAD_MARKED.load(Ordering::Relaxed),
            "pipelines (PALMLINE_KEEP_WORLD_LOAD): the world's load is over"
        );
    }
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
        let mut empty_since: Option<Instant> = None;
        let mut shown: Option<Batch> = None;
        let began = Instant::now();
        let mut said_at = began;
        let mut last_commit_sample = Instant::now();
        let mut commit_warning_active = false;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            if (keep_graphics_pipelines() || keep_drawn_pipelines_enabled())
                && last_commit_sample.elapsed() >= COMMIT_SAMPLE_INTERVAL
            {
                last_commit_sample = Instant::now();
                if let Some(commit) = SystemCommit::sample() {
                    if keep_graphics_pipelines() {
                        let low = commit.headroom() < LOW_COMMIT_HEADROOM_BYTES;
                        if low && !commit_warning_active {
                            commit.report(LOW_COMMIT_HEADROOM_BYTES, "running");
                        }
                        commit_warning_active = low;
                    }
                    if keep_drawn_pipelines_enabled() && drawn_commit_headroom_low(commit.headroom()) {
                        refresh_drawn_commit_guard();
                    }
                }
            }
            let waiting = WAITING.load(Ordering::Relaxed);
            let now = batch();
            let (made, of) = (now.finished, now.of);
            let hold = HOLD.load(Ordering::Relaxed);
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
                    "pipelines: holding; phases: {}",
                    crate::pipeline::spent::line([0; crate::pipeline::spent::PARTS], WORKER_NS[1].load(Ordering::Relaxed) / 1000)
                );
            }
            if waiting == 0 {
                let since = *empty_since.get_or_insert_with(Instant::now);
                if hold && LISTED_QUEUED.load(Ordering::Relaxed) && since.elapsed() >= HOLD_EMPTY {
                    note_hold_ended();
                    HOLD.store(false, Ordering::Relaxed);
                    let (shader_cache_hits, shader_cache_misses) = crate::shader_cache::counts();
                    // The `_s` times are thread-seconds summed over every
                    // thread since the start, as in the "host pipelines: all
                    // made" line: they run past the wall time with workers
                    // side by side.
                    let secs = |ns: &AtomicU64| ns.load(Ordering::Relaxed) as f64 / 1e9;
                    tracing::info!(
                        made,
                        resident_graphics = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
                        loaded_with_blob = crate::pipeline::blobs::LOADED.load(Ordering::Relaxed),
                        skipped_with_blob = crate::pipeline::blobs::PASSED_OVER.load(Ordering::Relaxed),
                        kept_for_play = KEPT_PLAYED.load(Ordering::Relaxed),
                        created_without_blob = crate::pipeline::blobs::MADE.load(Ordering::Relaxed),
                        waited_for_a_twin = crate::pipeline::blobs::TWINS.load(Ordering::Relaxed),
                        manifest_skipped = crate::pipeline::manifest::SKIPPED.load(Ordering::Relaxed),
                        translating_s = format_args!("{:.1}", secs(&crate::pipeline::TRANSLATION_NS[0])),
                        waiting_for_translations_s = format_args!("{:.1}", secs(&crate::pipeline::TRANSLATION_NS[1])),
                        workers_making_s = format_args!("{:.1}", secs(&WORKER_NS[1])),
                        pipeline_queue_peak = HOLD_PEAK.load(Ordering::Relaxed),
                        blob_writer_queue_peak = crate::pipeline::blobs::queue_peak(),
                        shader_cache_hits,
                        shader_cache_misses,
                        worker_priority_boosts = BOOSTS.load(Ordering::Relaxed),
                        "pipelines: every queued one is made, the title gets its input"
                    );
                    // Where the workers' time went (`crate::pipeline::spent`), as `palmline warm` says it.
                    tracing::info!(
                        workers = WORKERS.load(Ordering::Relaxed),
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
    }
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
fn preload_done(made: u64) {
    crate::pipeline::blobs::save_created();
    // The blobs are written by their own thread: until it has none left.
    let limit = Duration::from_secs(flush_limit_s(std::env::var("PALMLINE_PRELOAD_FLUSH_S").ok().as_deref()));
    let began = Instant::now();
    while !flushed(crate::pipeline::blobs::queued_writes(), began.elapsed(), limit) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let not_written = crate::pipeline::blobs::queued_writes();
    tracing::info!(made, blobs_not_written = not_written, "pipelines: preload done, leaving");
    std::process::exit(0);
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
