//! The title's creations of pipelines, one per key, and the pipelines the
//! list of earlier runs names, queued for the workers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Pending;
use super::residency::{DRAWN_COMMIT_LOW, drawn_before, drawn_set, keep_drawn_pipelines_enabled, peak_memory};
use super::hold::{HOLD, PHASES_DONE, give_input_early, holding_input, progress, warming_up};
use super::workers::start;
use super::world_load::{
    HOLD_ENDED_MS, PHASES_HOOKED, in_world_load, keep_world_load, mark_for_world_load,
};

/// The key of the quad mask variant of the pipeline with `key`.
pub(crate) fn quad_key(key: &str) -> String {
    blake3::hash(format!("{key} quad mask").as_bytes()).to_hex()[..32].to_owned()
}

/// Title pipelines by key: the title's creation of one the list named
/// gets the one queued or made already, and so does a second creation of
/// the same.
static SHARED: Mutex<Option<HashMap<String, Arc<Pending>>>> = Mutex::new(None);

/// The one pipeline with `p`'s key.
pub(crate) fn shared(p: Pending) -> Arc<Pending> {
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let shared = shared.get_or_insert_with(HashMap::new);
    // A key seen before is not copied only to be looked up.
    if let Some(one) = shared.get(&p.key) {
        return Arc::clone(one);
    }
    let one = Arc::new(p);
    shared.insert(one.key.clone(), Arc::clone(&one));
    one
}

/// Hands `p` to the workers unless it is queued or made, or one of its
/// shaders is skipped (`PALMLINE_SKIP_PIPELINES`): a graphics pipeline
/// listed or created before the title's world runs to the background
/// (`super::background::lane`), the rest to the queue the hold waits for.
/// A creation of the world's load (`world_load`) is first marked to keep
/// ([`mark_for_world_load`]); one that cannot be made takes no place.
pub(super) fn queue(p: &Arc<Pending>, world_load: bool) {
    if p.shaders.is_empty() || crate::pipeline::skipped_shader(&p.shaders).is_some() {
        return;
    }
    if world_load {
        mark_for_world_load(p);
    }
    // One made and released already has its blob: its first draw makes it,
    // unless the title created it during its world's load: a blob on disk
    // is not a live pipeline, so that one is made and kept now.
    if queue_skips_warmed(p.warmed.load(Ordering::Relaxed), p.world.load(Ordering::Relaxed)) {
        return;
    }
    let before_play = warming_up() || !super::world_load::render_phases_built();
    let lane =
        super::background::lane(super::background::on(), p.computes(), p.world.load(Ordering::Relaxed), before_play);
    start(p, lane);
}

/// Whether [`queue`] leaves a pipeline to its first draw: one warmed from
/// its blob and released, unless it is kept for the world's load.
pub(super) fn queue_skips_warmed(warmed: bool, world: bool) -> bool {
    warmed && !world
}

/// At the title's creation of a pipeline: the one with its key, queued for
/// the workers. The first creation starts the listed ones ([`listed`]).
pub(crate) fn created(p: Pending) -> Arc<Pending> {
    static LISTED: std::sync::Once = std::sync::Once::new();
    LISTED.call_once(listed);
    CREATED[usize::from(p.computes())].fetch_add(1, Ordering::Relaxed);
    let p = shared(p);
    // The world's load (after the menu's hold, before the render phases):
    // kept once made (`PALMLINE_KEEP_WORLD_LOAD`, on unless `0`). Otherwise these
    // are made and let go with nothing asking, and the world's first frames
    // make them again at their draws (139 in the first second of one run, a
    // 1.6 s frame).
    let world_load = keep_world_load()
        && !p.computes()
        && in_world_load(
            PHASES_HOOKED.load(Ordering::Relaxed),
            holding_input(),
            PHASES_DONE.load(Ordering::Relaxed),
            HOLD_ENDED_MS.load(Ordering::Relaxed),
            crate::host::now_ms(),
        );
    // A cold start: every graphics creation of the world's load is made
    // before the world begins and kept (`super::background::cold_world_load`).
    if super::background::cold_world_load(
        super::background::cold(),
        p.computes(),
        PHASES_HOOKED.load(Ordering::Acquire),
        warming_up(),
        PHASES_DONE.load(Ordering::Relaxed),
    ) {
        p.world.store(true, Ordering::Relaxed);
    }
    queue(&p, world_load);
    // `PALMLINE_QUAD_PREWARM`: a creation before the render phases (the menu's
    // set, the world's load) has its quad mask variant queued with it, so
    // that the hold and the load make both, and keep it (`keeps_quad_variant`,
    // under the commit guard). Without it, on a start with no list of
    // variants (a new install) each variant's first draw finds none: drawn
    // whole with its base pipeline until the workers have made it
    // (`BudgetedWait::SkipQuadVariant`, the dithered fade-in flickering), or
    // made on the draw thread with `PALMLINE_QUAD_VARIANT_WAIT=1`. `shared` and
    // the queue hand back the one already queued or made, so a variant is
    // never queued twice.
    if quad_prewarm()
        && !PHASES_DONE.load(Ordering::Relaxed)
        && let Some(g) = p.graphics.as_deref()
        && g.takes_quad_mask()
    {
        let q = shared(Pending::quad_of(&p));
        if q.made.get().is_none() {
            queue(&q, false);
            QUAD_AT_CREATION.fetch_add(1, Ordering::Relaxed);
        }
    }
    p
}

/// Queues every pipeline the list of earlier runs names
/// (`crate::pipeline::created`), on a thread of its own, and starts the progress
/// ([`progress`]). The title creates its first pipelines in its first
/// seconds, before its menu; from then the workers have the whole set, the
/// second batch included, which the title itself creates only when its
/// world loads.
///
/// `palmline warm` (`crate::pipeline::warm`) makes the same set before the start, and
/// the program's own map of pipelines besides, so that a start after it
/// finds every blob here and compiles none; this stays for a start without
/// it.
///
/// Prewarm quad mask variants ([`Pending::quad_of`]) only for pipeline
/// keys a previous draw requested. Many pipelines share render targets
/// with fading draws but never use the mask. A first request for a new
/// variant is handled by [`ready`], including its usual cache lookup.
/// `PALMLINE_QUAD_PREWARM=1` ([`quad_prewarm`]) adds the variant of every
/// pipeline that can take the mask.
pub(super) fn listed() {
    HOLD.store(true, Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("palmline-pipelines-listed".into()).spawn(|| {
        let began = Instant::now();
        // Before any listed pipeline is queued: those it names are then
        // passed over undescribed (`Pending::make`).
        crate::pipeline::manifest::load();
        let with_variant = crate::pipeline::created::quads();
        let played = crate::pipeline::created::played();
        // Drawn keys among the listed ones, only when that retention is on
        // (otherwise its list is never read).
        let count_drawn = keep_drawn_pipelines_enabled();
        let [mut queued, mut variants, mut kept_for_play, mut listed_drawn] = [0u64; 4];
        // What is read here is also what the first save of the list needs
        // of the files (`crate::pipeline::created::seed`), so that the blobs' writer
        // does not read and key them again; only when both read whole.
        let read = crate::pipeline::blobs::dir().map(|dir| crate::pipeline::created::read_listed(dir, |pending| {
            let p = shared(pending);
            if p.graphics.is_some() && played.contains(p.key()) {
                p.played.store(true, Ordering::Relaxed);
                kept_for_play += 1;
            }
            queue(&p, false);
            queued += 1;
            listed_drawn += u64::from(count_drawn && drawn_before(p.key()));
            // `PALMLINE_QUAD_PREWARM=1`: also every pipeline that can take the
            // quad sample mask (the title's dithered fade-in), not only those
            // an earlier run's draw asked a variant of. An unseen variant is
            // not ready at its first fade-in draw: since v1.2.1 that draw is
            // drawn whole with the base pipeline until the workers have made
            // it (by default), or waits for it to be compiled on the draw
            // thread, 0.3-1.8 s each (83 of one run's 93 in-play compiles),
            // with `PALMLINE_QUAD_VARIANT_WAIT=1`. Prewarmed, it is made here and
            // kept (`keeps_quad_variant`), so it is ready. Guessing is why it
            // is opt-in: #109 narrowed the startup prewarm to the variants
            // used before, as guessed ones caused real creations on warm
            // starts. `takes_quad_mask` keeps the guess to pipelines that can
            // take the mask at all.
            if let Some(g) = p.graphics.as_deref()
                && (with_variant.contains(p.key()) || (quad_prewarm() && g.takes_quad_mask()))
            {
                queue(&shared(Pending::quad_of(&p)), false);
                variants += 1;
            }
            p
        }));
        let (without_shader, catalog_bytes, catalog_mapped) = match read {
            Some(Ok(read)) => {
                let n = read.without_shader;
                let bytes = read.catalog_bytes;
                let mapped = read.catalog_mapped;
                crate::pipeline::created::seed(read);
                (n, bytes, mapped)
            }
            Some(Err(e)) => {
                tracing::warn!(error = %e, "pipelines: the listed creations could not be read");
                (0, 0, false)
            }
            None => (0, 0, false),
        };
        let (peak_private, peak_working) = peak_memory().unwrap_or((0, 0));
        tracing::info!(
            catalog_bytes,
            catalog_mmap = catalog_mapped,
            listed = queued + without_shader,
            queued,
            quad_mask_variants = variants,
            kept_for_play,
            without_a_stored_shader = without_shader,
            ms = began.elapsed().as_millis() as u64,
            peak_private_mib = peak_private >> 20,
            peak_working_mib = peak_working >> 20,
            "pipelines: those of the title's creations in earlier runs are queued"
        );
        if count_drawn {
            // Of the keys draws of earlier runs left: those the list names
            // are made by the hold, the others only if the title creates
            // them again. Whether each is then kept is the commit guard's
            // call when it is made, so this says the guard's state now, not
            // a count of kept ones.
            let drawn = u64::try_from(drawn_set().len()).unwrap_or(u64::MAX);
            tracing::info!(
                drawn,
                listed = listed_drawn,
                not_listed = drawn.saturating_sub(listed_drawn),
                paused_by_commit_guard = DRAWN_COMMIT_LOW.load(Ordering::Relaxed),
                "pipelines: of the graphics pipelines draws asked for in earlier runs, those the queued list names"
            );
        }
        give_input_early(PHASES_HOOKED.load(Ordering::Acquire));
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread to queue the listed ones");
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    }
    progress();
}

/// `PALMLINE_QUAD_PREWARM=1`: [`listed`] and [`created`] also prewarm the quad
/// mask variant of every pipeline that can take the mask
/// (`GraphicsState::takes_quad_mask`), not only those a draw asked for in an
/// earlier run. Opt-in: upstream's #109 narrowed the startup prewarm to
/// previously used variants because guessing caused real creations on warm
/// starts. Since v1.2.1 every quad mask variant made is kept resident while
/// the commit headroom holds (`keeps_quad_variant`), so the guessed ones cost
/// memory too; the drawn-pipeline commit guard pauses that.
pub(super) fn quad_prewarm() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_quad_prewarm(std::env::var("PALMLINE_QUAD_PREWARM").ok().as_deref());
        if on {
            tracing::info!("pipelines (PALMLINE_QUAD_PREWARM): quad mask variants of every depth-tested triangle pipeline are prewarmed");
        }
        on
    })
}

/// The value of `PALMLINE_QUAD_PREWARM`: on only for `1`.
pub(super) fn parse_quad_prewarm(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Quad mask variants queued with their pipeline's creation before the
/// render phases (`PALMLINE_QUAD_PREWARM`).
pub(super) static QUAD_AT_CREATION: AtomicU64 = AtomicU64::new(0);

/// Whether [`listed`] has queued all it had.
pub(super) static LISTED_QUEUED: AtomicBool = AtomicBool::new(false);

/// Title pipelines created (with shaders): graphics and mesh, compute.
pub(super) static CREATED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The frame a wait budget belongs to (none before the first wait) and what
/// was waited of it, or is taken by a thread waiting now.
pub(super) type FrameSpent = (Option<u64>, Duration);
