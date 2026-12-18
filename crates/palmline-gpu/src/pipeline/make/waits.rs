//! A draw or dispatch whose pipeline is not made: [`ready`], the frame's
//! wait budget, the waits and their episodes in the log.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::pipeline::host::HostPipeline;

use super::{NO_DROPPED_FRAME, Pending};
use super::creation::FrameSpent;
use super::claims::{
    BUSY, HERE_NOW, MADE_HERE, WORKERS, bump, claim, claim_unbounded, make_here, make_here_or_bump, until_made,
    wait_lasting,
};
use super::hold::warming_up;
use super::priority::boost_maker;
use super::watchdog::{HEARTBEAT, feeder};
use super::workers::{
    Claimed, CompilePermit, LEFT_TO_WORKERS, NOT_QUEUED, QUEUED, REQUESTED, start, title_compile_limit, workers,
};

/// Signalled whenever a worker has made a pipeline.
pub(super) static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Tells those waiting on [`DONE`] that a pipeline left the makers.
pub(super) fn made_one() {
    let (lock, done) = &DONE;
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    done.notify_all();
}

/// Waiting allowed per title frame, over all threads.
const WAIT_BUDGET: Duration = Duration::from_millis(500);

/// Non-blocking peek of `p`'s host pipeline: returns `Some` only if already
/// made, without queuing, waiting, or updating drop state.
pub(crate) fn peek(p: &Pending) -> Option<&HostPipeline> {
    p.made.get()?.as_ref()
}

/// Pipelines queued and not made yet.
pub(super) static WAITING: AtomicU64 = AtomicU64::new(0);

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    let frame = crate::frame::current();
    if p.asked.load(Ordering::Relaxed) == u64::MAX
        && p.asked.compare_exchange(u64::MAX, frame, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        match &p.base {
            // The next start makes the variant with its pipeline ([`listed`]).
            Some(base) => crate::pipeline::created::note_quad(&base.key),
            // The next start makes it and keeps it while the title is held
            // (`Pending::played`), as it is drawn with in play.
            None if p.graphics.is_some() && !warming_up() && p.made.get().is_none() => {
                crate::pipeline::created::note_played(&p.key)
            }
            None => {}
        }
        if !p.computes() {
            // The next start keeps it resident once made ([`drawn_before`]).
            crate::pipeline::created::note_drawn(&p.key);
        } else {
            // The next start keeps it resident under `PALMLINE_KEEP_COMPUTE=dispatched` ([`keep_compute`]).
            crate::pipeline::created::note_dispatched(&p.key);
        }
    }
    if p.made.get().is_none() {
        start(p, REQUESTED);
        // Each wait below marks it waited for only once it actually waits
        // ([`waiting_for`]): a frame's budget used up returns without.
        // When worker spawning failed (`!workers()`), `start` already built `p`
        // synchronously; re-check before applying any budget/wait path.
        if p.made.get().is_none() {
            // (`PALMLINE_CULL_FIRST`) The title's culling chain is waited for however
            // long it takes, as a lasting pipeline is and past any frame's budget.
            let cull = p.culls() && crate::cullfirst::on();
            match run_budgeted_wait(
                p.lasting() || cull,
                p.base.is_some(),
                &p.dropped_frame,
                frame,
                pipeline_wait_budget(),
                quad_variant_waits(),
                |budget| wait_budgeted(p, frame, budget),
                || p.made.get().is_some(),
            ) {
                BudgetedWait::SkipQuadVariant => {
                    // `quad_mask` variant: `draw::State::quad_pipeline` seamlessly falls
                    // back to the already-compiled `base` pipeline while workers compile
                    // this variant in the background. Spend 0 ms of the frame's wait
                    // budget so normal pipelines keep the full budget.
                }
                BudgetedWait::SkipInFlight => {
                    // Already queued and dropped earlier in this frame: return `None`
                    // immediately (0 us) without spending more frame budget or
                    // escalating into a same-frame `wait_for` / inline `claim()`.
                }
                BudgetedWait::Wait(_) => {
                    // `run_budgeted_wait` already ran `wait_budgeted` and recorded
                    // `dropped_frame` if `p.made` is still empty.
                }
                BudgetedWait::DefaultPath => {
                    // One whose in-world wait ran past its limit takes the frame's budget
                    // only and is left to its worker ([`world_wait_limit`]).
                    let slow = !cull && p.slow.load(Ordering::Relaxed);
                    if !slow && (waits_for_all() || cull) {
                        wait_for(p, frame);
                    } else {
                        wait(p, frame);
                        if !slow
                            && p.made.get().is_none()
                            && p.lasting()
                            && p.asked.load(Ordering::Relaxed) == frame
                        {
                            wait_lasting(p, frame);
                        }
                    }
                }
            }
        }
    }
    p.made.get()?.as_ref()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BudgetedWait {
    SkipQuadVariant,
    SkipInFlight,
    Wait(Duration),
    DefaultPath,
}

/// Wait policy for pipelines not yet ready in [`ready`]:
///
/// - `lasting` pipelines (compute + `BAKE_PIXEL_SHADERS`, including lasting
///   quad mask variants) always use `DefaultPath`.
/// - Non-lasting quad mask variants are never waited for unless
///   `PALMLINE_QUAD_VARIANT_WAIT=1` ([`quad_variant_waits`], #1640) — and even then
///   skip the budget under `PALMLINE_PIPELINE_WAIT_MS` (#1277) because
///   `draw::State::quad_pipeline` falls back to the base pipeline.
/// - Without `PALMLINE_PIPELINE_WAIT_MS` (unset or `0`), all other pipelines use
///   `DefaultPath`.
/// - Under `PALMLINE_PIPELINE_WAIT_MS > 0`:
///   - First miss (`dropped_frame == NO_DROPPED_FRAME`) spends up to `budget`
///     so fast PSOs still complete in-frame.
///   - Same-frame repeats (`frame <= dropped_frame`, also covering any earlier
///     concurrent frame when a newer frame already missed) take `SkipInFlight`
///     instead of escalating to same-frame `wait_for` / inline `claim()`.
///   - Strictly later frames (`frame > dropped_frame`) fall back to
///     `DefaultPath` to preserve Issue #335 cross-frame protection for unknown
///     one-time passes.
pub(super) fn budgeted_wait(
    lasting: bool,
    is_quad_variant: bool,
    dropped_frame: u64,
    frame: u64,
    budget: Option<Duration>,
    quad_variant_waits: bool,
) -> BudgetedWait {
    if lasting {
        return BudgetedWait::DefaultPath;
    }
    if is_quad_variant && !quad_variant_waits {
        return BudgetedWait::SkipQuadVariant;
    }
    match budget {
        Some(_) if is_quad_variant => BudgetedWait::SkipQuadVariant,
        Some(d) if dropped_frame == NO_DROPPED_FRAME => BudgetedWait::Wait(d),
        Some(_) if frame <= dropped_frame => BudgetedWait::SkipInFlight,
        _ => BudgetedWait::DefaultPath,
    }
}

/// Whether a draw waits for its quad mask variant (`Pending::quad_of`)
/// being made, `PALMLINE_QUAD_VARIANT_WAIT=1` (the earlier behaviour). By
/// default it does not: a variant not made yet is made on the thread that
/// waits for it, the title's, a graphics compile of up to 2.7 s in one run
/// at sea with the whole frame held. Drawn with its base pipeline meanwhile,
/// the draw covers the pixels the mask would leave out, for the frames until
/// the workers have made the variant.
fn quad_variant_waits() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_quad_variant_wait(std::env::var("PALMLINE_QUAD_VARIANT_WAIT").ok().as_deref());
        if on {
            tracing::info!("pipelines: draws wait for their quad mask variant being made (PALMLINE_QUAD_VARIANT_WAIT)");
        }
        on
    })
}

/// Records the latest frame in which a pipeline missed its budgeted wait.
/// Uses a monotonic CAS (`fetch_update`) from `NO_DROPPED_FRAME` to the
/// highest missed frame so out-of-order concurrent misses cannot regress the
/// marker to an earlier frame and re-expose a later already-dropped frame to
/// same-frame `DefaultPath` escalation. Because [`budgeted_wait`] only returns
/// `Wait` while `dropped_frame == NO_DROPPED_FRAME`, only threads already
/// inside a budgeted wait before the first miss publishes can call this; once
/// those in-flight misses settle at `F_max`, every strictly later frame
/// (`frame > F_max`) escalates to `DefaultPath` (#335).
pub(super) fn record_budget_miss(dropped_frame: &AtomicU64, frame: u64) {
    // Clamp below the sentinel so a pathological `u64::MAX` frame can never
    // re-open `BudgetedWait::Wait`.
    let recorded = frame.min(NO_DROPPED_FRAME - 1);
    let _ = dropped_frame.fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
        if cur == NO_DROPPED_FRAME || recorded > cur {
            Some(recorded)
        } else {
            None
        }
    });
}

/// Evaluates [`budgeted_wait`] against a pipeline's `dropped_frame` atomic,
/// invokes `wait_fn` on `BudgetedWait::Wait`, and records the miss via
/// [`record_budget_miss`] if `is_ready()` is still false afterward.
pub(super) fn run_budgeted_wait(
    lasting: bool,
    is_quad_variant: bool,
    dropped_frame: &AtomicU64,
    frame: u64,
    budget: Option<Duration>,
    quad_variant_waits: bool,
    wait_fn: impl FnOnce(Duration),
    is_ready: impl FnOnce() -> bool,
) -> BudgetedWait {
    let action = budgeted_wait(
        lasting,
        is_quad_variant,
        dropped_frame.load(Ordering::Acquire),
        frame,
        budget,
        quad_variant_waits,
    );
    if let BudgetedWait::Wait(d) = action {
        wait_fn(d);
        if !is_ready() {
            record_budget_miss(dropped_frame, frame);
        }
    }
    action
}

/// The value of `PALMLINE_QUAD_VARIANT_WAIT`: on only for `1`, the spaces around
/// it gone (cmd keeps the space after `set PALMLINE_QUAD_VARIANT_WAIT=1 && ...`,
/// which kept it off). Unset, or not text, is off, as before.
pub(super) fn parse_quad_variant_wait(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

pub(super) fn parse_wait_budget(raw: Option<&str>) -> Option<Duration> {
    let ms = raw?.trim().parse::<u64>().ok()?;
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// `PALMLINE_PIPELINE_WAIT_MS` with the default for a Battlemage card: unset, 8 ms there
/// (#5055, for #4685's multi-second freezes on a B580) and none elsewhere; a value set wins,
/// `0` the unbounded wait.
pub(super) fn parse_wait_budget_for(raw: Option<&str>, battlemage: bool) -> Option<Duration> {
    match raw.map(str::trim) {
        Some(v) if !v.is_empty() => parse_wait_budget(Some(v)),
        _ => battlemage.then_some(Duration::from_millis(8)),
    }
}

/// Per-frame wait budget (`PALMLINE_PIPELINE_WAIT_MS=<ms>`) for non-lasting graphics pipelines:
/// 8 ms by default on an Intel Battlemage card under Windows ([`parse_wait_budget_for`]),
/// opt-in elsewhere. Unset or 0 elsewhere keeps the default wait path.
fn pipeline_wait_budget() -> Option<Duration> {
    static BUDGET: OnceLock<Option<Duration>> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let budget = parse_wait_budget_for(
            std::env::var("PALMLINE_PIPELINE_WAIT_MS").ok().as_deref(),
            crate::host::is_intel_battlemage(),
        );
        if let Some(d) = budget {
            tracing::info!(
                budget_ms = d.as_millis() as u64,
                "pipelines: graphics pipelines use opt-in per-frame wait budget (PALMLINE_PIPELINE_WAIT_MS)"
            );
        }
        budget
    })
}

/// How compute pipelines are retained after being made (`PALMLINE_KEEP_COMPUTE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeepCompute {
    /// Keep every compute pipeline resident once made (the default).
    All,
    /// Keep only compute pipelines dispatched in earlier runs (`created::dispatched`).
    Dispatched,
}

/// The words `PALMLINE_KEEP_COMPUTE` takes.
const KEEP_COMPUTE_WORDS: [&str; 2] = ["all", "dispatched"];

/// Parses `PALMLINE_KEEP_COMPUTE`: `dispatched` selects selective retention;
/// unset, empty, `all`, or any unknown value (with a warning via
/// `palmline_core::switch::word_in`) keeps every compute pipeline.
fn parse_keep_compute(value: Option<&std::ffi::OsStr>) -> KeepCompute {
    match palmline_core::switch::word_in("PALMLINE_KEEP_COMPUTE", value, &KEEP_COMPUTE_WORDS) {
        Some("dispatched") => KeepCompute::Dispatched,
        _ => KeepCompute::All,
    }
}

/// Whether a compute pipeline with `key` is kept resident once made, given the
/// parsed `PALMLINE_KEEP_COMPUTE` mode, whether dispatches wait in full
/// ([`waits_for_all`]), and the keys of compute pipelines dispatched in earlier
/// runs (`listed`).
///
/// Falls back to keeping every compute pipeline when `mode` is `All`, when
/// full waits are disabled, or when `listed` is empty (first run, or missing,
/// unreadable, or corrupt history).
fn keep_compute_for(mode: KeepCompute, waits_for_all: bool, listed: &HashSet<String>, key: &str) -> bool {
    match mode {
        KeepCompute::All => true,
        KeepCompute::Dispatched => !waits_for_all || listed.is_empty() || listed.contains(key),
    }
}

/// Whether a compute pipeline is kept from its making on. Every one, unless
/// `PALMLINE_KEEP_COMPUTE=dispatched`: then only the ones dispatches of earlier
/// runs asked for (`created::dispatched`), every one while none is listed, and
/// only while a dispatch waits for a pipeline being made ([`waits_for_all`]).
/// The rest are made for their blob and released, or passed over where the blob
/// is on disk; a dispatch that asks for one waits while it is made again from
/// its blob (dispatches are [`Pending::lasting`]) and lists it for the next
/// start.
pub(super) fn keep_compute(key: &str) -> bool {
    static MODE: OnceLock<KeepCompute> = OnceLock::new();
    static LISTED: OnceLock<HashSet<String>> = OnceLock::new();
    let mode = *MODE.get_or_init(|| {
        let mode = parse_keep_compute(std::env::var_os("PALMLINE_KEEP_COMPUTE").as_deref());
        if mode == KeepCompute::Dispatched {
            tracing::info!(
                waits = waits_for_all(),
                "pipelines: only compute pipelines dispatched in earlier runs are kept once made, while dispatches wait \
                 for theirs (PALMLINE_KEEP_COMPUTE=dispatched)"
            );
        }
        mode
    });
    if mode == KeepCompute::All || !waits_for_all() {
        return true;
    }
    let listed = LISTED.get_or_init(|| {
        let listed = crate::pipeline::created::dispatched();
        tracing::info!(
            count = listed.len(),
            "pipelines: compute pipelines dispatched in earlier runs (PALMLINE_KEEP_COMPUTE)"
        );
        listed
    });
    keep_compute_for(mode, true, listed, key)
}

/// Whether the world is being played (`PALMLINE_ASYNC_PIPELINES`): 120
/// title frames in a row of 500 draws or more since the render phases
/// were last built; a rebuild of the phases or a frame of fewer draws
/// starts the count again. Apart from `PHASES_DONE`, which is set once.
/// The count and the loading mark share one atomic, so a frame cannot
/// overwrite a reset that came meanwhile (all accesses `SeqCst`: one order
/// across the phase-building and present threads).
pub(in crate::pipeline) struct Gameplay(AtomicU8);
pub(in crate::pipeline) static GAMEPLAY: Gameplay = Gameplay::new();

impl Gameplay {
    const LOADING: u8 = u8::MAX;
    const READY: u8 = 120;

    const fn new() -> Self {
        Self(AtomicU8::new(Self::LOADING))
    }

    pub(in crate::pipeline) fn begin_load(&self) {
        self.0.store(Self::LOADING, Ordering::SeqCst);
    }

    pub(super) fn finish_load(&self) {
        self.0.store(0, Ordering::SeqCst);
    }

    fn next_state(n: u8, draws: u64) -> Option<u8> {
        match n {
            Self::LOADING => None,
            _ if draws < 500 => (n != 0).then_some(0),
            Self::READY => None,
            _ => Some(n + 1),
        }
    }

    pub(in crate::pipeline) fn note_frame(&self, draws: u64) {
        self.note_frame_from(self.0.load(Ordering::SeqCst), draws);
    }

    /// From a value read before: an exchange that finds a reset made
    /// meanwhile leaves it.
    #[inline]
    fn note_frame_from(&self, mut current: u8, draws: u64) {
        loop {
            let Some(next) = Self::next_state(current, draws) else {
                return;
            };
            match self.0.compare_exchange(
                current,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }

    fn loaded(&self) -> bool {
        self.0.load(Ordering::SeqCst) == Self::READY
    }
}

/// With `PALMLINE_ASYNC_PIPELINES` on and the world being played
/// ([`Gameplay`]): a pipeline not made yet is queued for the workers at
/// its first bind, before a draw asks for it. A bind may come to no draw:
/// what was asked, the draw history and keeping it stay `ready`'s, which
/// also raises a queued pipeline's priority when a draw asks.
pub(in crate::pipeline) fn prefetch(p: &Arc<Pending>) {
    static ON: OnceLock<bool> = OnceLock::new();
    let on = || {
        let on = palmline_core::switch::asked("PALMLINE_ASYNC_PIPELINES").unwrap_or(false);
        if on {
            tracing::info!("pipelines: in the world, a pipeline not made yet is queued at its first bind (PALMLINE_ASYNC_PIPELINES=1)");
        }
        on
    };
    if GAMEPLAY.loaded() && *ON.get_or_init(on) {
        prefetch_with(p, workers, start);
    }
}

pub(super) fn prefetch_with(p: &Arc<Pending>, running: impl FnOnce() -> bool, enqueue: impl FnOnce(&Arc<Pending>, u8)) {
    if p.made.get().is_none()
        && p.queue_state.load(Ordering::Relaxed) == NOT_QUEUED
        && p.base.is_none()
        && !p.shaders.is_empty()
        && !p.lasting()
        && crate::pipeline::skipped_shader(&p.shaders).is_none()
        // Never made on this thread (`start` without workers) for a bind.
        && running()
    {
        enqueue(p, QUEUED);
    }
}

#[cfg(test)]
mod gameplay_tests {
    use super::Gameplay;

    #[test]
    fn world_loaded_resets_across_menu_and_world_reload() {
        let play = Gameplay::new();
        for _ in 0..2 {
            for _ in 0..150 {
                play.note_frame(600);
            }
            assert!(!play.loaded());
            play.finish_load();
            for _ in 0..119 {
                play.note_frame(500);
            }
            assert!(!play.loaded());
            play.note_frame(500);
            assert!(play.loaded());
            play.note_frame(499);
            assert!(!play.loaded());
            for _ in 0..120 {
                play.note_frame(500);
            }
            assert!(play.loaded());
            play.begin_load();
            assert!(!play.loaded());
        }
    }

    #[test]
    fn stale_frame_sample_cannot_overwrite_a_phase_reset() {
        let play = Gameplay::new();
        play.finish_load();
        let sampled = play.0.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(sampled, 0);

        // Force the dangerous interleaving: the frame samples 0, the phase
        // reset stores LOADING, and only then does the frame attempt its CAS.
        play.begin_load();
        play.note_frame_from(sampled, 500);

        assert_eq!(
            play.0.load(std::sync::atomic::Ordering::SeqCst),
            Gameplay::LOADING
        );
    }
}

/// Whether a draw or dispatch whose pipeline is being made waits for it,
/// however long that takes: nothing is dropped for a pipeline that is
/// being made. On where the title's watchdog can be fed
/// ([`feed_watchdog_at`]: this build of the title); otherwise the frame's
/// budget ([`wait`]) and the waits past it ([`wait_lasting`]).
///
/// Two cold runs dropped the first frames of work the title
/// sets up once and then carries from frame to frame (hair strands, the
/// sky's and the lights' caches), and stayed wrong minutes after every
/// pipeline was made (hair broken, the scene darker); a warm run,
/// same build, dropped almost nothing and was right. A warm run's late
/// pipeline is rare (18 first drops in all of it) and costs one load or
/// compile (a tenth of a second mostly; graphics ones are made on the
/// waiting thread), so it is waited for too.
///
/// Read once: the runner tells the heartbeat ([`feed_watchdog_at`]) after
/// loading the title's image and before the title runs, so no draw or
/// dispatch reads it before. Told after a first read, the waits would stay
/// those of a build whose watchdog is not fed.
pub(super) fn waits_for_all() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = HEARTBEAT.load(Ordering::Relaxed) != 0;
        tracing::info!(
            on,
            "pipelines: draws and dispatches wait for every pipeline being made, however long (where the title's \
             watchdog is fed)"
        );
        on
    })
}

/// Title threads waiting in [`wait_for`] now.
pub(super) static IN_WAIT: AtomicU64 = AtomicU64::new(0);

/// Waits in [`wait_for`] once the title has its input, short ones as well,
/// and their microseconds, since the last [`take_waits_in_play`].
static IN_PLAY: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Waits for pipelines in play and their milliseconds since the last call
/// (the host's line of times between presents).
pub(crate) fn take_waits_in_play() -> (u64, u64) {
    (IN_PLAY[0].swap(0, Ordering::Relaxed), IN_PLAY[1].swap(0, Ordering::Relaxed) / 1000)
}

/// A stretch of time in which title threads waited for pipelines
/// ([`wait_for`]), from the first wait to the last one's end with less
/// than a second between waits.
pub(super) struct Episode {
    began: Instant,
    pub(super) frame: u64,
    /// Library loads and compiles so far when it began, and those made by
    /// title threads ([`MADE_HERE`]).
    pub(super) made: u64,
    here: u64,
    waits: u64,
    longest: Duration,
    /// When the last wait ended (`None` while one is under way).
    ended: Option<Instant>,
    /// When it was last said while under way ([`tell_episode`]).
    told: Option<Instant>,
}

static EPISODE: Mutex<Option<Episode>> = Mutex::new(None);

/// Library loads and compiles so far.
fn made_so_far() -> u64 {
    crate::pipeline::blobs::MADE.load(Ordering::Relaxed) + crate::pipeline::blobs::LOADED.load(Ordering::Relaxed)
}

/// Episodes under a second, and their milliseconds (said in the
/// "host pipelines: all made" line).
pub(super) static SHORT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A title thread's waits for a pipeline a draw or dispatch needs
/// ([`ready`]), for the stats line ([`since_report`]): in full
/// ([`wait_for`], the default) or within a frame's budget ([`wait`],
/// [`wait_budgeted`], [`wait_lasting`]). Those under way, of them those
/// making the pipeline themselves ([`make_here`] runs only in these waits),
/// and those ended since the last report with their microseconds and the
/// longest one's. Each title thread's wait is one: several threads waiting
/// for the same pipeline are several waits and their times add up (each
/// thread stood still that long). All of it moves under one lock
/// ([`WAITS`]), so a report takes each wait whole: under way, or ended with
/// its time, never its count in one line and its time in the next.
///
/// The counters beside these that are read without a lock stay as they
/// are ([`IN_WAIT`], [`HERE_NOW`], [`BLOCKED_US`]): the watchdog's feeder
/// reads `IN_WAIT` every half second ([`feeder`]), the first and last
/// waiter begin and end an episode by it, and [`making_now`] and
/// [`blocked_ms`] serve other lines; none of them should wait on this lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Waits {
    under_way: u64,
    making: u64,
    ended: u64,
    us: u64,
    longest_us: u64,
}

impl Waits {
    pub(super) fn begin(&mut self) {
        self.under_way += 1;
    }

    /// One under way makes its pipeline itself ([`make_here`]) or is done.
    fn making(&mut self, begins: bool) {
        self.making = if begins { self.making + 1 } else { self.making.saturating_sub(1) };
    }

    /// One under way ended after `us` microseconds.
    pub(super) fn end(&mut self, us: u64) {
        self.under_way = self.under_way.saturating_sub(1);
        self.ended += 1;
        self.us = self.us.saturating_add(us);
        self.longest_us = self.longest_us.max(us);
    }

    /// The ended ones since the last take (none are left) and those under
    /// way.
    fn take(&mut self) -> Waits {
        let (under_way, making) = (self.under_way, self.making);
        std::mem::replace(self, Waits { under_way, making, ..Waits::default() })
    }
}

pub(super) static WAITS: Mutex<Waits> =
    Mutex::new(Waits { under_way: 0, making: 0, ended: 0, us: 0, longest_us: 0 });

pub(super) fn waits() -> std::sync::MutexGuard<'static, Waits> {
    WAITS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Library loads and compiles at the last [`since_report`].
pub(super) static MADE_AT_REPORT: AtomicU64 = AtomicU64::new(0);

/// The in-play creations (`crate::pipeline::blobs::in_play_counts`) at the last
/// [`since_report`].
pub(super) static IN_PLAY_AT_REPORT: Mutex<InPlaySplit> = Mutex::new(InPlaySplit::ZERO);

/// The creations a title thread waited for (`crate::pipeline::blobs::in_play`), from
/// their blob and compiled without one, and the microseconds in the driver's
/// creation call of each kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct InPlaySplit {
    pub(super) from_blob: u64,
    pub(super) from_blob_us: u64,
    pub(super) compiled: u64,
    pub(super) compiled_us: u64,
}

impl InPlaySplit {
    const ZERO: InPlaySplit = InPlaySplit { from_blob: 0, from_blob_us: 0, compiled: 0, compiled_us: 0 };

    /// The counts as `crate::pipeline::blobs::in_play_counts` gives them. Its
    /// milliseconds are whole microseconds divided by 1000; rounding gives
    /// the microseconds back for the totals a run reaches (hours of them).
    pub(super) fn of((from_blob, compiled): (crate::pipeline::blobs::InPlay, crate::pipeline::blobs::InPlay)) -> Self {
        let us = |ms: f64| (ms * 1e3).round() as u64;
        Self {
            from_blob: from_blob.n,
            from_blob_us: us(from_blob.total_ms),
            compiled: compiled.n,
            compiled_us: us(compiled.total_ms),
        }
    }

    /// What was added between `before` and `self`, two readings of running
    /// totals.
    pub(super) fn since(self, before: Self) -> Self {
        Self {
            from_blob: self.from_blob.saturating_sub(before.from_blob),
            from_blob_us: self.from_blob_us.saturating_sub(before.from_blob_us),
            compiled: self.compiled.saturating_sub(before.compiled),
            compiled_us: self.compiled_us.saturating_sub(before.compiled_us),
        }
    }
}

/// What [`since_report`] returns, for the stats line every 5 s. The
/// pipelines made (loaded or compiled) and the title threads' waits for them
/// ([`Waits`]) that ended since the last call, with their microseconds and
/// the longest; then, as they are at this call, what is under way. A wait or a make counts
/// when it ends: one that spans the call is not among the ended ones yet
/// (a compile can take many seconds), so the ones under way are said beside
/// them, and once it ends its whole time is counted in that later stretch,
/// none in the earlier one. Waits are per title thread ([`Waits`]): two
/// threads waiting for the same pipeline are two waits, not one stall.
/// The counts say whether pipelines were made or waited for in the stretch,
/// not which frame a wait made long: the "waited for its pipeline in play"
/// records ([`long_in_play`]) say that.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SinceReport {
    pub(crate) made: u64,
    pub(crate) waits: u64,
    pub(crate) waited_us: u64,
    pub(crate) longest_us: u64,
    /// Title threads waiting for a pipeline now, taken with the ended waits
    /// ([`Waits`]).
    pub(crate) waiting_now: u64,
    /// Of those, the ones making it themselves now ([`make_here`]).
    pub(crate) making_now: u64,
    /// Workers making one now ([`BUSY`]), read at the call: compiling that
    /// goes on whether or not a title thread waits for it.
    pub(crate) workers_making: u64,
    /// Pipelines queued and not made yet ([`waiting`]).
    pub(crate) queued: u64,
    /// Creations in the stretch that a title thread waited for
    /// (`crate::pipeline::blobs::in_play`): from their blob, and the microseconds in
    /// the driver's creation call for them. The count and the microseconds
    /// are two running totals read one after the other, not as a pair: a
    /// creation that ends during the read can have its count in this
    /// stretch and its time in the next. Summed over stretches both are
    /// exact.
    pub(crate) in_play_from_blob: u64,
    pub(crate) in_play_from_blob_us: u64,
    /// The same, compiled without a blob.
    pub(crate) in_play_compiled: u64,
    pub(crate) in_play_compiled_us: u64,
}

/// The pipelines made and the ended waits since the last call, and what is
/// under way now ([`SinceReport`]).
pub(crate) fn since_report() -> SinceReport {
    let made = made_so_far();
    let before = MADE_AT_REPORT.swap(made, Ordering::Relaxed);
    let taken = waits().take();
    let in_play = {
        let now = InPlaySplit::of(crate::pipeline::blobs::in_play_counts());
        let mut at = IN_PLAY_AT_REPORT.lock().unwrap_or_else(|e| e.into_inner());
        now.since(std::mem::replace(&mut *at, now))
    };
    SinceReport {
        made: made.saturating_sub(before),
        waits: taken.ended,
        waited_us: taken.us,
        longest_us: taken.longest_us,
        waiting_now: taken.under_way,
        making_now: taken.making,
        workers_making: BUSY.load(Ordering::Relaxed),
        queued: WAITING.load(Ordering::Relaxed),
        in_play_from_blob: in_play.from_blob,
        in_play_from_blob_us: in_play.from_blob_us,
        in_play_compiled: in_play.compiled,
        in_play_compiled_us: in_play.compiled_us,
    }
}

/// Every microsecond a title thread spent in a pipeline wait scope, sampled
/// or not, including time in a compile past the frame's budget. Sequential
/// waits for one draw add up; the scopes do not nest.
pub(super) static BLOCKED_US: AtomicU64 = AtomicU64::new(0);

/// [`BLOCKED_US`] in ms, for the log.
pub(super) fn blocked_ms() -> f64 {
    BLOCKED_US.load(Ordering::Relaxed) as f64 / 1e3
}

/// Waits for `p` until it is made: on this thread if no worker has taken
/// it and [`claim`] gives this thread a compile permit, else until a worker
/// has made it. The watchdog is fed meanwhile ([`feeder`]).
///
/// A compute pipeline goes to the workers while there are any, at the
/// front of the queue ([`bump`]): one can take a driver many seconds, and
/// only a worker's compile runs under the compiler guard ([`guard_start`]).
/// The permits kept for asked-for work ([`URGENT_RESERVE`]) let a worker
/// start it while queued work fills its share.
fn wait_for(p: &Arc<Pending>, frame: u64) {
    let _zone = palmline_tracy::zone!("pipeline: wait until made");
    waiting_for(p);
    feeder();
    waits().begin();
    if IN_WAIT.fetch_add(1, Ordering::Relaxed) == 0 {
        let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
        match episode.as_mut() {
            Some(e) => e.ended = None,
            None => {
                *episode = Some(Episode {
                    began: Instant::now(),
                    frame,
                    made: made_so_far(),
                    here: MADE_HERE.load(Ordering::Relaxed),
                    waits: 0,
                    longest: Duration::ZERO,
                    ended: None,
                    told: None,
                })
            }
        }
    }
    let started = Instant::now();
    // Made here unless it is compute and a worker can make it; with no
    // worker left (none started, or the last one lost) it is made here.
    // With a single worker (`PALMLINE_PRELOAD_THREADS=1`) no permit is kept
    // for asked-for work: a compute wait queues behind that worker's compile
    // (the one compile at a time asked for).
    let limited = title_compile_limit();
    let inline = || !limited || !p.computes() || WORKERS.load(Ordering::Relaxed) == 0;
    let mut here = false;
    let mut permit = None;
    if inline() {
        if !limited {
            here = claim_unbounded(p);
        } else {
            match claim(p) {
                Claimed::Here(taken) => {
                    here = true;
                    permit = Some(taken);
                }
                Claimed::NoPermit => {
                    LEFT_TO_WORKERS.fetch_add(1, Ordering::Relaxed);
                }
                Claimed::NotQueued => {}
            }
        }
    } else if matches!(p.queue_state.load(Ordering::Relaxed), QUEUED | REQUESTED) {
        // Not taken by a worker yet: made on this thread before.
        LEFT_TO_WORKERS.fetch_add(1, Ordering::Relaxed);
    }
    if !here {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineWait, frame);
        let maker = p.maker.load(Ordering::Acquire);
        // Still asked for and not taken: next for a worker with a permit.
        bump(p);
        let limit = world_wait_limit(p, in_world(), world_wait_mode());
        // A permit given back meanwhile, and still not taken by a worker:
        // this thread's after all. `queue_state` first, so that a wake for
        // another pipeline does not take `QUEUE` once a worker has this one.
        let claim_late = || {
            if limited
                && inline()
                && matches!(p.queue_state.load(Ordering::Relaxed), QUEUED | REQUESTED)
                && let Claimed::Here(taken) = claim(p)
            {
                return Some(taken);
            }
            None
        };
        permit = wait_for_worker(p, frame, started, limit, claim_late);
        here = permit.is_some();
        super::contention::title_waited(started.elapsed(), maker);
    }
    if here {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineMake, frame);
        let _ = crate::pipeline::spent::take();
        make_here(p, permit);
    }
    let waited = started.elapsed();
    // Where this thread's time went if it made the pipeline (`crate::pipeline::spent`).
    let [translating, reading, loading, making, ..] =
        if here { crate::pipeline::spent::take() } else { [0; crate::pipeline::spent::PARTS] };
    let holding = warming_up();
    if !holding {
        IN_PLAY[0].fetch_add(1, Ordering::Relaxed);
        IN_PLAY[1].fetch_add(u64::try_from(waited.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }
    BLOCKED_US.fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
    waits().end(waited.as_micros() as u64);
    if long_in_play(waited, holding) {
        // Said for the first 16 and then at each power of two: which pipeline
        // a frame of the world stood for, whether this thread made it, and how
        // its time was spent.
        static SAID: AtomicU64 = AtomicU64::new(0);
        let nth = SAID.fetch_add(1, Ordering::Relaxed) + 1;
        if nth <= 16 || nth.is_power_of_two() {
            let (from_blob, compiled) = crate::pipeline::blobs::in_play_counts();
            tracing::info!(
                ms = waited.as_millis() as u64,
                made_by_this_thread = here,
                translating_ms = translating,
                reading_blob_ms = reading,
                created_with_blob_ms = loading,
                created_without_ms = making,
                compute = p.computes(),
                lasting = p.lasting(),
                shaders = ?p.shaders,
                nth,
                frame,
                pso = %p.key(),
                quad = p.base.is_some(),
                base_pso = p.base.as_ref().map(|base| base.key()),
                created_in_play = from_blob.n + compiled.n,
                created_in_play_from_blob = from_blob.n,
                from_blob_driver_ms = format_args!("{:.1}", from_blob.total_ms),
                from_blob_longest_ms = format_args!("{:.1}", from_blob.longest_ms),
                created_in_play_compiled = compiled.n,
                compiled_driver_ms = format_args!("{:.1}", compiled.total_ms),
                compiled_longest_ms = format_args!("{:.1}", compiled.longest_ms),
                blocked_ms_total = format_args!("{:.3}", blocked_ms()),
                "pipeline: a draw or dispatch waited for its pipeline in play"
            );
        }
    }
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = episode.as_mut() {
        e.waits += 1;
        e.longest = e.longest.max(waited);
        if IN_WAIT.fetch_sub(1, Ordering::Relaxed) == 1 {
            e.ended = Some(Instant::now());
        }
    } else {
        IN_WAIT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the title is in its world: past the menu's hold and its render phases built
/// (`super::world_load::render_phases_built`). Before, every wait stays unbounded.
fn in_world() -> bool {
    !warming_up() && super::world_load::render_phases_built()
}

/// `PALMLINE_PSO_WAIT_LIMIT`: which in-world waits for a worker making a pipeline end at
/// their limit and miss the draw ([`world_wait_limit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitLimit {
    /// `0`/`off`: every wait lasts until the pipeline is made.
    Off,
    /// The default (unset, `1`, `on`, `scene`): only draws whose loss leaves out an object of
    /// the scene ([`Pending::loss_is_local`]) are missed past the limit; every other wait
    /// goes on, said once past it. A lighting, light volume, full-screen or compute pass
    /// missed blacked or unlit the whole frame for seconds (a tunnel at night, 12.20).
    Scene,
    /// `all`: every wait but the culling chain's misses its draw past the limit.
    All,
}

/// [`WaitLimit`] by the variable's value; any other value is the default.
fn parse_wait_limit(value: Option<&str>) -> WaitLimit {
    match value.map(str::trim) {
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => WaitLimit::Off,
        Some(v) if v.eq_ignore_ascii_case("all") => WaitLimit::All,
        _ => WaitLimit::Scene,
    }
}

/// [`parse_wait_limit`] of the variable, read once and said.
fn world_wait_mode() -> WaitLimit {
    static MODE: OnceLock<WaitLimit> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_wait_limit(std::env::var("PALMLINE_PSO_WAIT_LIMIT").ok().as_deref());
        tracing::info!(
            mode = ?mode,
            "pipelines: in-world waits for a worker making a pipeline pass their limit after 4 s (10 s for compute \
             and bakes); past it only scene geometry's draws are missed until made, lighting, full-screen and \
             compute passes wait on; culling and the start wait however long (PALMLINE_PSO_WAIT_LIMIT=all: every \
             draw missed past the limit, 0: no limit)"
        );
        mode
    })
}

/// An in-world wait's limit ([`world_wait_limit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limit {
    /// How long the wait lasts before it is past its limit.
    after: Duration,
    /// Past it, the draw or dispatch is missed and the pipeline marked [`Pending::slow`];
    /// else the wait goes on, said once.
    misses: bool,
}

/// How long a title thread in the world waits for a worker making `p` ([`wait_for`]) before
/// it is past its limit: 4 s, 10 s for one whose loss lasts ([`Pending::lasting`]: compute
/// and the decoration bake); none at the start (`world` false), for the title's culling
/// chain (a cull missed leaves indirect draws reading another frame's counts) and with the
/// switch off. A wait for a pipeline the driver compiles without its cache froze the world
/// 4 to 12 s; a draw missed in its place is only a gap where its loss is an object of the
/// scene ([`Pending::loss_is_local`]), so other waits go on unless the switch says `all`.
fn world_wait_limit(p: &Pending, world: bool, mode: WaitLimit) -> Option<Limit> {
    if !world || mode == WaitLimit::Off || p.culls() {
        return None;
    }
    Some(Limit {
        after: Duration::from_secs(if p.lasting() { 10 } else { 4 }),
        misses: mode == WaitLimit::All || p.loss_is_local(),
    })
}

/// Waits for the worker making `p` until it is made, or until past `limit` since `started`
/// for one whose draws may be missed (none: however long, said every doubling of a minute).
/// Past a limit that misses, `p` is marked [`Pending::slow`], said once, and the draw or
/// dispatch is dropped; past one that does not, that is said once and the wait goes on. At
/// each wake the worker making it is raised ([`boost_maker`], outside `DONE`'s lock), and
/// `claim_late` may give this thread a compile permit given back meanwhile: then `p` is this
/// thread's to make, with that permit (returned).
fn wait_for_worker<'a>(
    p: &Pending,
    frame: u64,
    started: Instant,
    limit: Option<Limit>,
    mut claim_late: impl FnMut() -> Option<CompilePermit<'a>>,
) -> Option<CompilePermit<'a>> {
    let (lock, done) = &DONE;
    let mut said = Duration::from_secs(60);
    let mut said_past = false;
    let mut tell_past = None;
    loop {
        // A worker that took it ([`Queue::pop_with`] sets its maker under the
        // queue's lock) runs below normal, this thread does not, so it is
        // raised for as long as it makes it.
        boost_maker(p);
        {
            let held = lock.lock().unwrap_or_else(|e| e.into_inner());
            if p.made.get().is_some() {
                return None;
            }
            let elapsed = started.elapsed();
            if let Some(Limit { after, misses: true }) = limit
                && elapsed >= after
            {
                drop(held);
                if !p.slow.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        s = elapsed.as_secs(),
                        frame,
                        lasting = p.lasting(),
                        pso = %p.key(),
                        shaders = ?p.shaders,
                        "pipeline: world wait expired (PALMLINE_PSO_WAIT_LIMIT); its draws are dropped until a worker \
                         has made it"
                    );
                }
                return None;
            }
            if let Some(Limit { after, misses: false }) = limit
                && elapsed >= after
                && !said_past
            {
                said_past = true;
                tell_past = Some(elapsed);
            }
            let step = match limit {
                Some(Limit { after, .. }) if !said_past => after.saturating_sub(elapsed).min(Duration::from_secs(1)),
                _ => Duration::from_secs(1),
            };
            let _ = done.wait_timeout(held, step).unwrap_or_else(|e| e.into_inner());
        }
        // Said outside `DONE`'s lock, which a worker takes to tell it made one.
        if let Some(elapsed) = tell_past.take() {
            said_past_limit(p, elapsed, frame);
        }
        if p.made.get().is_some() {
            return None;
        }
        if started.elapsed() >= said {
            said *= 2;
            tracing::warn!(
                s = started.elapsed().as_secs(),
                being_made = waiting(),
                shaders = ?p.shaders,
                "pipeline: a draw or dispatch is still waiting for it"
            );
        }
        if let Some(permit) = claim_late() {
            return Some(permit);
        }
    }
}

/// A wait past its limit that goes on, as its draws' loss would black or unlight the frame
/// ([`world_wait_limit`]): said for the first 16 and then at each power of two.
fn said_past_limit(p: &Pending, waited: Duration, frame: u64) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    let nth = SAID.fetch_add(1, Ordering::Relaxed) + 1;
    if nth <= 16 || nth.is_power_of_two() {
        tracing::warn!(
            s = waited.as_secs(),
            frame,
            lasting = p.lasting(),
            compute = p.computes(),
            pso = %p.key(),
            shaders = ?p.shaders,
            nth,
            "pipeline: world wait past its limit (PALMLINE_PSO_WAIT_LIMIT); still waiting, as missing this pass could \
             black or unlight the frame (PALMLINE_PSO_WAIT_LIMIT=all drops it instead)"
        );
    }
}

/// A wait for a pipeline long enough to be seen as a hitch.
pub(super) const LONG_WAIT: Duration = Duration::from_millis(250);

/// Whether a wait of `waited` is said in the log ([`wait_for`]): a long one
/// once the title has its input (while it is held at its menu every draw
/// waits for the pipelines being made, and the count across the top says so).
pub(super) fn long_in_play(waited: Duration, holding: bool) -> bool {
    !holding && waited >= LONG_WAIT
}

/// Ends the episode if no wait is under way and the last ended a second
/// ago or more: said in a line if it took a second or more.
pub(super) fn end_episode() {
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_ref() else { return };
    let Some(ended) = e.ended else { return };
    if IN_WAIT.load(Ordering::Relaxed) != 0 || ended.elapsed() < Duration::from_secs(1) {
        return;
    }
    let took = ended.duration_since(e.began);
    if took >= Duration::from_secs(1) {
        let (from_blob, compiled) = crate::pipeline::blobs::in_play_counts();
        tracing::debug!(
            frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
            first_frame = e.frame,
            s = format_args!("{:.1}", took.as_secs_f64()),
            pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
            created_in_play = from_blob.n + compiled.n,
            created_in_play_from_blob = from_blob.n,
            from_blob_driver_ms = format_args!("{:.1}", from_blob.total_ms),
            from_blob_longest_ms = format_args!("{:.1}", from_blob.longest_ms),
            created_in_play_compiled = compiled.n,
            compiled_driver_ms = format_args!("{:.1}", compiled.total_ms),
            compiled_longest_ms = format_args!("{:.1}", compiled.longest_ms),
            blocked_ms_total = format_args!("{:.3}", blocked_ms()),
            waits = e.waits,
            longest_s = format_args!("{:.1}", e.longest.as_secs_f64()),
            still_being_made = waiting(),
            "pipelines: title threads waited for pipelines being made"
        );
    } else {
        SHORT[0].fetch_add(1, Ordering::Relaxed);
        SHORT[1].fetch_add(took.as_millis() as u64, Ordering::Relaxed);
    }
    *episode = None;
}

/// Says an episode under way every 30 s (its end is said by
/// [`end_episode`]; in one run it never ended, and no single wait reached
/// the minute that [`wait_for`] warns at): how long so far, the pipelines
/// made meanwhile (by anyone: loaded or compiled), and who is making what.
pub(super) fn tell_episode() {
    const EVERY: Duration = Duration::from_secs(30);
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_mut() else { return };
    if e.told.unwrap_or(e.began).elapsed() < EVERY {
        return;
    }
    e.told = Some(Instant::now());
    let workers = WORKERS.load(Ordering::Relaxed);
    let busy = BUSY.load(Ordering::Relaxed);
    tracing::debug!(
        s = e.began.elapsed().as_secs(),
        first_frame = e.frame,
        frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
        pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
        made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
        waits_ended = e.waits,
        title_threads_waiting = IN_WAIT.load(Ordering::Relaxed),
        title_threads_making = HERE_NOW.load(Ordering::Relaxed),
        workers_making = busy,
        workers_idle = workers.saturating_sub(busy),
        being_made = waiting(),
        "pipelines: title threads are waiting for pipelines being made (every 30 s while it lasts)"
    );
}

/// Waits for `p` while frame `frame` has budget left ([`WAIT_BUDGET`]).
///
/// The frame's budget is one for all threads together: a thread that
/// waits takes what is left of it and gives back what it did not use.
/// Counted only when a wait had ended, the budget was one per thread: each
/// of the title's five recording threads began its first wait of a frame
/// with nothing counted yet and waited the whole half second, 2.5 s of
/// waiting in every frame in which pipelines were being made (several runs:
/// "2504 ms waiting for pipelines" in each such frame).
///
/// The budget is the newest frame's: a thread still recording an older
/// frame when a newer one has begun gets nothing. Reset for it, the count
/// went back to that older frame, the next thread on the newer frame reset
/// it again, and each of them waited a whole budget (#4270).
pub(super) fn run_with_frame_budget(
    spent_lock: &Mutex<FrameSpent>,
    budget: Duration,
    frame: u64,
    f: impl FnOnce(Duration),
) {
    let left = {
        let mut spent = spent_lock.lock().unwrap_or_else(|e| e.into_inner());
        match spent.0 {
            Some(newest) if frame < newest => Duration::ZERO,
            Some(newest) if frame == newest => {
                let left = budget.saturating_sub(spent.1);
                spent.1 += left;
                left
            }
            // No frame yet, or a newer one: its budget begins, taken whole.
            _ => {
                *spent = (Some(frame), budget);
                budget
            }
        }
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    waits().begin();
    f(left);
    let whole = started.elapsed();
    BLOCKED_US.fetch_add(whole.as_micros() as u64, Ordering::Relaxed);
    waits().end(whole.as_micros() as u64);
    let waited = whole.min(left);
    {
        let mut spent = spent_lock.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == Some(frame) {
            spent.1 = spent.1.saturating_sub(left - waited);
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::PipelineWaitUs, whole.as_micros() as u64);
}

pub(super) fn wait(p: &Arc<Pending>, frame: u64) {
    let _zone = palmline_tracy::zone!("pipeline: wait in the frame's budget");
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now).
    static SPENT: Mutex<FrameSpent> = Mutex::new((None, Duration::ZERO));
    run_with_frame_budget(&SPENT, WAIT_BUDGET, frame, |left| {
        waiting_for(p);
        // (A graphics pipeline takes a driver well under the budget mostly;
        // one made here can take longer, and the frame's budget is spent then.
        // One whose world wait expired stays with its worker.)
        if p.slow.load(Ordering::Relaxed) || !make_here_or_bump(p) {
            until_made(p, left);
        }
    });
}

/// Waits up to `budget` per title frame (shared across all threads) for a
/// worker to finish `p`, never calling `make_here()` on the title thread.
pub(super) fn wait_budgeted(p: &Pending, frame: u64, budget: Duration) {
    let _zone = palmline_tracy::zone!("pipeline: budgeted worker wait");
    #[cfg(not(test))]
    static SPENT: Mutex<FrameSpent> = Mutex::new((None, Duration::ZERO));
    // Tests: a budget of each test's own thread, as a newer frame of one
    // test would leave another's frames none ([`run_with_frame_budget`]).
    #[cfg(test)]
    thread_local! {
        static SPENT_HERE: &'static Mutex<FrameSpent> = Box::leak(Box::new(Mutex::new((None, Duration::ZERO))));
    }
    #[cfg(test)]
    let spent: &Mutex<FrameSpent> = SPENT_HERE.with(|s| *s);
    #[cfg(not(test))]
    let spent = &SPENT;
    run_with_frame_budget(spent, budget, frame, |left| {
        waiting_for(p);
        until_made(p, left);
    });
}

/// A title thread is about to block on `p` (or make it itself): its
/// creation counts towards the in-play split, whichever thread makes it
/// (`crate::pipeline::blobs::in_play`). Set before the wait, so a worker
/// already in the driver's call counts too; not set by a wait that returns
/// at once because the frame's budget is used up ([`run_with_frame_budget`]),
/// which adds nothing to [`BLOCKED_US`] either.
pub(super) fn waiting_for(p: &Pending) {
    p.waited.store(true, Ordering::Relaxed);
}

/// For tests of [`since_report`] through the frame meter (`crate::host`'s
/// `meter_tests`, under their lock: the counts are process-wide).
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Held by a test for as long as it runs a wait that [`since_report`]
    /// counts or reads those counts: under the parallel runner a wait in
    /// one test would land in another's report. The host's meter tests
    /// take it beside their own lock.
    pub(crate) fn counted_waits() -> std::sync::MutexGuard<'static, ()> {
        static COUNTED: Mutex<()> = Mutex::new(());
        COUNTED.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A title thread's wait in [`wait_for`] beginning, as `wait_for` counts
    /// it, with no pipeline behind it.
    pub(crate) fn wait_begins() {
        waits().begin();
    }

    /// One begun with [`wait_begins`] ending after `us` microseconds.
    pub(crate) fn wait_ends(us: u64) {
        waits().end(us);
    }

    /// `threads` title threads wait in [`wait_for`] for one pipeline that is
    /// not made until all of them wait; `meanwhile` runs then, and what it
    /// returns is returned once their waits have ended.
    pub(crate) fn threads_wait_for_one_pipeline<T>(
        threads: u64,
        meanwhile: impl FnOnce() -> T,
    ) -> T {
        let p = Arc::new(Pending::new(Vec::new(), None));
        let waiting: Vec<_> = (0..threads)
            .map(|_| {
                let p = p.clone();
                std::thread::spawn(move || wait_for(&p, 0))
            })
            .collect();
        let began = Instant::now();
        while waits().under_way < threads {
            assert!(began.elapsed() < Duration::from_secs(30), "the threads never all waited");
            std::thread::yield_now();
        }
        let seen = meanwhile();
        let (lock, done) = &DONE;
        let held = lock.lock().unwrap_or_else(|e| e.into_inner());
        assert!(p.made.set(None).is_ok(), "nothing else makes it");
        drop(held);
        done.notify_all();
        for t in waiting {
            t.join().expect("a waiting thread panicked");
        }
        seen
    }

    /// A draw's wait within a frame's budget of `budget` ([`wait_budgeted`],
    /// `PALMLINE_PIPELINE_WAIT_MS`) for a pipeline nothing makes: it ends when
    /// the budget is spent.
    pub(crate) fn budgeted_wait_for_one_never_made(budget: Duration) {
        let frames = budget_frames();
        wait_budgeted(&Pending::new(Vec::new(), None), frames.nth(0), budget);
    }

    /// The frames a test passes to [`wait_budgeted`], held for as long as it
    /// calls it ([`budget_frames`]).
    pub(crate) struct BudgetFrames {
        first: u64,
        _held: std::sync::MutexGuard<'static, u64>,
    }

    impl BudgetFrames {
        /// How many frames each holder is given.
        const EACH: u64 = 16;

        /// The holder's frame `n`: a higher `n` is a newer frame.
        pub(crate) fn nth(&self, n: u64) -> u64 {
            assert!(n < Self::EACH, "frame {n} of the {} a test is given", Self::EACH);
            self.first + n
        }
    }

    /// Frames for one test's calls of [`wait_budgeted`], newer than any given
    /// out before, and the lock on that wait until the result is dropped.
    ///
    /// `wait_budgeted` keeps one budget for the whole process, the newest
    /// frame's: a frame older than one it has seen gets nothing and does not
    /// wait ([`run_with_frame_budget`]). With a fixed frame number in each
    /// test, the one that ran after a test with higher numbers found no
    /// budget and failed its check that the pipeline was waited for (three CI
    /// runs). The lock keeps another test's waits from falling between this
    /// one's, which would take the same budget away.
    pub(crate) fn budget_frames() -> BudgetFrames {
        // Far above the frames a device test's draws are in
        // (`crate::frame::current`), and below `NO_DROPPED_FRAME`.
        static NEXT: Mutex<u64> = Mutex::new(1 << 62);
        // A test that failed holding it leaves the count as it should be.
        let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
        let first = *next;
        assert!(first < NO_DROPPED_FRAME - BudgetFrames::EACH, "out of frames below NO_DROPPED_FRAME");
        *next = first + BudgetFrames::EACH;
        BudgetFrames { first, _held: next }
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    fn named(stage: &'static str, container: &[u8]) -> Arc<crate::pipeline::Shader> {
        crate::pipeline::standalone(stage, container)
    }

    #[test]
    fn the_limit_misses_scene_geometry_only_unless_switched() {
        for value in [None, Some("1"), Some("on"), Some(" scene "), Some("anything")] {
            assert_eq!(parse_wait_limit(value), WaitLimit::Scene, "{value:?}");
        }
        assert_eq!(parse_wait_limit(Some("0")), WaitLimit::Off);
        assert_eq!(parse_wait_limit(Some(" off ")), WaitLimit::Off);
        assert_eq!(parse_wait_limit(Some("ALL")), WaitLimit::All);
    }

    fn drawn(writes_depth: bool) -> Pending {
        Pending::new(
            vec![named("vertex", b"VS_Mesh_0123abcd_Wrapped"), named("pixel", b"PS_Gbuffer_0123abcd_Wrapped")],
            Some(Arc::new(crate::pipeline::host::GraphicsState::depth_tested(writes_depth))),
        )
    }

    fn limit(after: u64, misses: bool) -> Option<Limit> {
        Some(Limit { after: Duration::from_secs(after), misses })
    }

    #[test]
    fn world_waits_are_bounded_and_culls_and_the_start_are_not() {
        let fullscreen = Pending::new(
            vec![named("vertex", b"VS_Quad_0123abcd_Wrapped"), named("pixel", b"PS_Tonemap_0123abcd_Wrapped")],
            None,
        );
        let compute = Pending::new(vec![named("compute", b"g:CS_Tonemap_0123abcd_Wrapped")], None);
        let cull = Pending::new(vec![named("compute", b"g:CS_Tree_BatchCull_0123abcd_Wrapped")], None);
        let geometry = drawn(true);
        let light_volume = drawn(false);
        for mode in [WaitLimit::Scene, WaitLimit::All] {
            let all = mode == WaitLimit::All;
            assert_eq!(world_wait_limit(&geometry, true, mode), limit(4, true), "{mode:?}");
            assert_eq!(world_wait_limit(&light_volume, true, mode), limit(4, all), "{mode:?}");
            assert_eq!(world_wait_limit(&fullscreen, true, mode), limit(4, all), "{mode:?}");
            assert_eq!(world_wait_limit(&compute, true, mode), limit(10, all), "{mode:?}");
            assert_eq!(world_wait_limit(&cull, true, mode), None, "{mode:?}");
            assert_eq!(world_wait_limit(&geometry, false, mode), None, "the start waits however long");
        }
        assert_eq!(world_wait_limit(&geometry, true, WaitLimit::Off), None, "switched off");
        assert_eq!(world_wait_limit(&compute, true, WaitLimit::Off), None, "switched off");
    }

    /// Only a draw whose state lays scene depth is one whose loss is local; a
    /// quad mask variant goes by its base's state.
    #[test]
    fn scene_geometry_alone_may_be_missed() {
        assert!(drawn(true).loss_is_local());
        assert!(!drawn(false).loss_is_local());
        assert!(!Pending::new(vec![named("compute", b"g:CS_Light_0123abcd_Wrapped")], None).loss_is_local());
        let base = Arc::new(drawn(true));
        assert!(Pending::quad_of(&base).loss_is_local());
        let base = Arc::new(drawn(false));
        assert!(!Pending::quad_of(&base).loss_is_local());
    }

    #[test]
    fn an_expired_wait_marks_the_pipeline_slow() {
        let p = Pending::new(Vec::new(), None);
        let started = Instant::now();
        let limit = Some(Limit { after: Duration::from_millis(50), misses: true });
        let _ = wait_for_worker(&p, 7, started, limit, || None);
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(p.slow.load(Ordering::Relaxed));
        assert!(p.made.get().is_none());
    }

    /// Past a limit that does not miss, the wait goes on until the pipeline is
    /// made, and the pipeline is not marked slow.
    #[test]
    fn a_wait_past_a_limit_that_does_not_miss_lasts_until_made() {
        let p = Pending::new(Vec::new(), None);
        let limit = Some(Limit { after: Duration::from_millis(20), misses: false });
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| wait_for_worker(&p, 7, Instant::now(), limit, || None).is_none());
            std::thread::sleep(Duration::from_millis(120));
            assert!(!waiter.is_finished(), "past the limit the wait goes on");
            assert!(p.made.set(None).is_ok());
            made_one();
            assert!(waiter.join().unwrap());
        });
        assert!(!p.slow.load(Ordering::Relaxed));
    }

    #[test]
    fn an_unbounded_wait_lasts_until_made() {
        let p = Pending::new(Vec::new(), None);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| wait_for_worker(&p, 7, Instant::now(), None, || None).is_none());
            std::thread::sleep(Duration::from_millis(50));
            made_one();
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waiter.is_finished(), "a wake without the pipeline made ends no wait");
            assert!(p.made.set(None).is_ok());
            made_one();
            waiter.join().unwrap();
        });
        assert!(!p.slow.load(Ordering::Relaxed));
    }
}

#[cfg(test)]
mod keep_compute_tests {
    use super::{HashSet, KeepCompute, keep_compute_for, parse_keep_compute};

    #[test]
    fn keep_compute_switch_parsing_defaults_to_all_and_accepts_dispatched() {
        use std::ffi::OsStr;
        let parse = |v: Option<&str>| parse_keep_compute(v.map(OsStr::new));

        for all in [None, Some(""), Some("  "), Some("all"), Some(" ALL "), Some("0"), Some("1"), Some("bogus")] {
            assert_eq!(parse(all), KeepCompute::All, "{all:?} must keep all compute pipelines");
        }
        for dispatched in ["dispatched", "DISPATCHED", " dispatched ", "Dispatched\r"] {
            assert_eq!(parse(Some(dispatched)), KeepCompute::Dispatched, "{dispatched:?} must enable selective compute retention");
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let non_utf16 = std::ffi::OsString::from_wide(&[0x64, 0xD800]);
            assert_eq!(parse_keep_compute(Some(&non_utf16)), KeepCompute::All);
        }
    }

    #[test]
    fn keep_compute_falls_back_to_all_when_history_empty_or_full_wait_disabled() {
        let empty = HashSet::new();
        let populated = HashSet::from(["aa11".to_owned()]);
        assert!(keep_compute_for(KeepCompute::All, true, &populated, "aa11"));
        assert!(keep_compute_for(KeepCompute::All, true, &populated, "unseen"));
        assert!(keep_compute_for(KeepCompute::All, false, &populated, "unseen"));
        assert!(keep_compute_for(KeepCompute::Dispatched, true, &empty, "unseen"));
        assert!(keep_compute_for(KeepCompute::Dispatched, false, &populated, "aa11"));
        assert!(keep_compute_for(KeepCompute::Dispatched, false, &populated, "unseen"));
        assert!(keep_compute_for(KeepCompute::Dispatched, true, &populated, "aa11"));
        assert!(!keep_compute_for(KeepCompute::Dispatched, true, &populated, "unseen"));
    }
}
