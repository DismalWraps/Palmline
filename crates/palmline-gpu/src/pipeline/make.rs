//! Host pipelines are made by workers, from the start on: every pipeline
//! the list of an earlier run names ([`listed`], `super::created`) and
//! every one the title creates is queued at once, and the title is kept at
//! its menu until the queue is empty ([`holding_input`]), with the count
//! across the top of the picture ([`progress`]). Translating a shader and
//! the host driver's compile take from milliseconds to seconds each, and
//! the title draws with any of its 84,000 pipelines with no word before:
//! made at the first draw, each held the title's thread for its making
//! (one run: 1,050 first uses in 19 minutes of driving, 809 made by
//! title threads).
//!
//! A draw or dispatch whose pipeline is still not made (a first run has no
//! list, and the title creates its second batch 23 s before its world)
//! asks for it ahead of the queue and waits ([`ready`]).
//!
//! By default, a graphics pipeline made before any draw asked for it is released as
//! soon as it is made ([`Pending::make`]): what its making leaves is its
//! cached blob on disk (`super::blobs`), compiled if the host had none or
//! refused the one it had, and the first draw with it makes it again from
//! that blob, in milliseconds, on the thread that asks ([`claim`]). Kept
//! alive, each of the 95,000 held its own cache of the driver's code and
//! its SPIR-V in the host's memory for the whole run (11.7 GB resident in
//! one run, the size of the blobs on disk), for the few thousand a
//! session draws with. Those few thousand are noted where a draw first
//! asks for one in play (`super::created::note_played`): the next start
//! makes them from their blobs while the title is held and keeps them
//! ([`Pending::played`]), so that no draw in the world waits for a blob's
//! read from disk. Set `keep_graphics_pipelines = on` or
//! `PALMLINE_KEEP_GRAPHICS_PIPELINES=1` to retain every pipeline through first use.
//!
//! A compute pipeline is kept from its making on, as the title holds its
//! own: it creates each of its few thousand before its world. They are the
//! slowest to make again from a blob, a thread that dispatches with one not
//! made makes it itself, and a dispatch dropped meanwhile loses what later
//! passes and frames read ([`Pending::lasting`]). With `PALMLINE_DEFER_CACHED_COMPUTE=1`
//! and a supported title watchdog, an existing cached compute pipeline is
//! loaded on first dispatch. Newly compiled compute pipelines stay resident.
//!
//! This file holds what a pipeline is made from ([`Pending`]), its key and
//! what every part shares; the parts:
//!
//! - what is kept: [`residency`] (graphics pipelines kept or released, the
//!   commit guard)
//! - draws that ask: [`waits`] (a frame's budget, waits and their episodes),
//!   [`claims`] (a pipeline made on the asking thread, waits past the
//!   budget), [`watchdog`] (the title's heartbeat fed while it waits)
//! - what is queued: [`creation`] (the title's creations and the listed
//!   pipelines), [`world_load`] (creations kept for the world's load),
//!   [`hold`] (the title held at its menu, the progress panel, preload runs)
//! - the makers: [`workers`] (the queue and its workers), [`background`]
//!   (what the title does not need before its input, made after it),
//!   [`priority`]
//!   (workers raised for a waiting thread), [`leave_out`] (pipelines left
//!   out by hash or card), [`guard`] (the driver's compiler crashes and
//!   the warm-bad list)

use std::cell::RefCell;
#[cfg(test)]
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
#[cfg(any(test, feature = "diagnostics"))]
use std::sync::Mutex;
use std::sync::{Arc, OnceLock};
#[cfg(test)]
use std::time::{Duration, Instant};

use blake3::hazmat::{ChainingValue, HasherExt, Mode, left_subtree_len, merge_subtrees_non_root, merge_subtrees_root};

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::affinity;
use super::host::{GraphicsState, HostPipeline};

/// Sentinel for [`Pending::dropped_frame`] when no budgeted wait has missed yet.
const NO_DROPPED_FRAME: u64 = u64::MAX;
use super::Shader;

mod background;
mod claims;
mod contention;
mod creation;
pub(crate) mod frame_pace;
mod guard;
mod hold;
mod leave_out;
mod priority;
mod residency;
mod waits;
mod watchdog;
mod workers;
mod world_load;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod guard_and_glass_tests {
    use super::guard::{fault_access_kind, guard_for, guarded_access};
    use super::leave_out::glass_skipped;

    /// The compiler's faults the guard takes: reads, writes and (calls to
    /// null) executes of the first pages, and RDNA2's indexed null write;
    /// nothing else.
    #[test]
    fn low_page_accesses_and_the_rdna2_indexed_null_write_are_guarded() {
        assert!(guarded_access(1, 0), "null write");
        assert!(guarded_access(1, 0xffff), "last low-page write");
        assert!(guarded_access(0, 0), "null read");
        assert!(guarded_access(0, 8), "near-null read");
        assert!(guarded_access(0, 0xffff), "last low-page read");
        assert!(guarded_access(8, 0), "a call to null");
        assert!(guarded_access(1, 0x2000_000c), "RDNA2 indexed null write");

        assert!(!guarded_access(2, 8), "unknown access kind in the low pages");
        assert!(!guarded_access(0, 0x2000_000c), "read at the RDNA2 address");
        assert!(!guarded_access(8, 0x2000_000c), "execute at the RDNA2 address");
        assert!(!guarded_access(2, 0x2000_000c), "unknown access kind at the RDNA2 address");
        assert!(!guarded_access(1, 0x1_0000), "first address past the low pages");
        assert!(!guarded_access(0, 0x1_0000), "first read past the low pages");
        assert!(!guarded_access(1, 0x2000_0000), "page of the RDNA2 address");
        assert!(!guarded_access(1, 0x2000_000b), "byte before the RDNA2 address");
        assert!(!guarded_access(1, 0x2000_000d), "byte after the RDNA2 address");
        assert!(!guarded_access(1, 0x1234_5678), "a heap write");
        assert!(!guarded_access(0, 0x1234_5678), "a heap read");
        assert!(!guarded_access(1, usize::MAX), "a high write");
    }

    #[test]
    fn fault_access_kinds_are_named() {
        assert_eq!(fault_access_kind(0), "read");
        assert_eq!(fault_access_kind(1), "write");
        assert_eq!(fault_access_kind(8), "execute");
        assert_eq!(fault_access_kind(2), "unknown");
        assert_eq!(fault_access_kind(usize::MAX), "unknown");
    }

    /// The guard: on x86_64 only, as the variable says, else on.
    #[test]
    fn the_guard_follows_the_variable_else_is_on() {
        assert!(guard_for(Some(true), true));
        assert!(!guard_for(Some(false), true));
        assert!(guard_for(None, true));
        assert!(!guard_for(Some(true), false));
    }

    /// The glass prepass: an on word keeps it, an off word leaves it out,
    /// unset leaves it to where AMD's Windows compiler runs.
    #[test]
    fn the_glass_prepass_is_kept_by_an_on_word() {
        assert!(!glass_skipped(Some(true), || unreachable!()));
        assert!(glass_skipped(Some(false), || unreachable!()));
        assert!(glass_skipped(None, || true));
        assert!(!glass_skipped(None, || false));
    }
}

// What the rest of the crate takes from here (`crate::pipeline::make::...`).
pub(crate) use claims::making_now;
pub use guard::on_preload_exit;
pub(super) use guard::removed_after_driver_fault;

/// Whether the driver's compiler crashes and faults are caught or noted
/// (`PALMLINE_COMPILER_GUARD=0`: not; `super::blobs`' fault notes).
pub(super) fn compiler_guard_on() -> bool {
    guard::guard_on()
}
pub use hold::{input_given_at, preload_done};
pub use residency::configure_preload_threads;
pub(crate) use waits::{SinceReport, peek, since_report};
#[cfg(test)]
pub(crate) use waits::testing;
pub(crate) use creation::{created, shared};
pub use hold::{holding_input, wait_until_all_made};
pub(crate) use hold::{Batch, batch, grouped};
pub(crate) use leave_out::left_out;
pub use residency::configure_graphics_pipeline_residency;
pub(crate) use waits::{ready, take_waits_in_play, waiting};
pub(in crate::pipeline) use waits::{GAMEPLAY, prefetch};
pub(crate) use watchdog::{card_stall_feeds_until, feed_watchdog_at};
pub(crate) use workers::{memory_cap, total_ram_gib, wake_workers};
pub(crate) use world_load::{render_phases_begin, render_phases_built, render_phases_hooked};

// What this file uses of its parts itself.
use creation::quad_key;
#[cfg(test)]
use creation::{parse_quad_prewarm, queue_skips_warmed};
use guard::{SKIPPED_BAD, is_bad_key};
#[cfg(test)]
use guard::compiler_fault_at;
#[cfg(test)]
use guard::{append_line, fault_note, format_bad_entry, has_strike, is_hex, parse_bad_keys, strike_line, warm_fingerprint};
#[cfg(test)]
use hold::{PRELOAD_FLUSH_S, flush_limit_s, flushed, group_digits, preload_asked};
#[cfg(test)]
use hold::preload_exit_code;
#[cfg(test)]
use leave_out::{AMD_MESH_ASKED, AMD_MESH_RX9000, amd_leave_out_list, amd_rx9000};
#[cfg(test)]
use priority::{
    BOOSTABLE, BOOST_CHECKING, BOOST_NONE, BOOST_RAISED, after_made, boost_maker_in, boost_on_pop,
    boost_target, raise_marked, set_own_priority, worker_id,
};
use residency::{
    AMD_SKIPPED_UNASKED, DRAWN_COMMIT_CHECK_STRIDE, DRAWN_COMMIT_LOW, KEPT_COMPUTE, KEPT_FOR_DRAWS, KEPT_PLAYED,
    RELEASED, keep_drawn_pipeline, keep_graphics_pipelines, keeps_quad_variant,
    kept_at_start, kept_under_commit_guard, refresh_drawn_commit_guard, startup_card_room,
};
#[cfg(test)]
use residency::{
    DRAWN_LOW_COMMIT_HEADROOM_BYTES, SystemCommit, drawn_commit_headroom_low,
    parse_keep_drawn_pipelines,
};
use waits::{keep_compute, made_one, waits_for_all};
#[cfg(test)]
use waits::{
    BLOCKED_US, BudgetedWait, LONG_WAIT, budgeted_wait, long_in_play, parse_wait_budget,
    run_with_frame_budget, wait_budgeted,
};
use watchdog::HEARTBEAT;
use workers::{NOT_QUEUED, QUEUE};
#[cfg(test)]
use workers::{
    BACKGROUND, MAKING, Making, QUEUED, Queue, REQUESTED, default_workers_for, hold_workers_for, leaves,
    parse_raise_in_hold, raised_now, requested_workers,
};
use world_load::WORLD_LOAD_KEPT;
#[cfg(test)]
use world_load::{
    WORLD_LOAD_WINDOW_MS, in_world_load, parse_keep_world_load,
    world_load_may_mark, world_load_reads_commit,
};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Arc<GraphicsState>>,
    queue_state: AtomicU8,
    /// The worker making it now, as its index plus one; 0 while no worker
    /// is ([`Queue::pop`] sets it, the worker clears it when done): whose
    /// priority a thread that waits for it raises ([`boost_maker`]).
    maker: AtomicU32,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state).
    key: String,
    /// The frame a draw or dispatch first asked for it in ([`first_ask`]).
    asked: AtomicU64,
    /// It was made with nothing asking for it and released
    /// ([`Pending::make`]): the title's creation of it queues it no more
    /// ([`queue`]), the first draw or dispatch with it does.
    warmed: AtomicBool,
    /// A draw of an earlier run first asked for it in play
    /// (`super::created::played`): made with its blob while the
    /// title is held and kept, not passed over ([`Pending::make`]).
    played: AtomicBool,
    /// Created by the title during its world's load (after the menu's hold,
    /// before the render phases): made and kept, since the world draws it
    /// within seconds ([`created`]).
    world: AtomicBool,
    /// Holds one of the world load's places
    /// ([`world_load::mark_for_world_load`]). Set and cleared under
    /// [`QUEUE`], so a worker deciding to let the pipeline go sees a
    /// creation of the world's load that came while it was making it.
    world_place: AtomicBool,
    /// Draws and dispatches dropped while it was being made: how many, the
    /// first and the last frame ([`note_dropped`]).
    #[cfg(feature = "diagnostics")]
    dropped: Mutex<Option<(u64, u64, u64)>>,
    /// Latest title frame in which a budgeted wait (`PALMLINE_PIPELINE_WAIT_MS`)
    /// dropped a draw with this pipeline (`NO_DROPPED_FRAME` while never
    /// dropped). Tracking the latest missed frame instead of a boolean
    /// prevents same-frame repeats (including zero-budget returns and
    /// out-of-order concurrent misses) from escalating into an unbounded
    /// `wait_for` / inline `claim()` while a worker is building the PSO, while
    /// preserving strictly-later-frame full-wait protection (#335).
    dropped_frame: AtomicU64,
    /// An in-world wait for a worker making it ran past its limit, and its
    /// draws may be missed (`waits::world_wait_limit`, `PALMLINE_PSO_WAIT_LIMIT`;
    /// by default only those of scene geometry, [`Pending::loss_is_local`]): later draws and
    /// dispatches with it take only the frame's budget and leave it to its
    /// worker, dropped until it is made.
    slow: AtomicBool,
    /// A title thread waited for it (`waits::waiting_for`): its creation counts
    /// towards the in-play split, whichever thread made it
    /// ([`super::blobs::in_play`]).
    waited: AtomicBool,
    /// The quad mask variant of this one's pipeline ([`Pending::quad_of`]),
    /// made with its graphics state.
    base: Option<Arc<Pending>>,
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Arc<GraphicsState>>) -> Pending {
        let described = graphics.as_deref().map(GraphicsState::describe);
        let key = key_of_described(
            shaders.iter().map(|s| (s.stage, s.hash.as_str())),
            described.as_deref().unwrap_or(""),
        );
        Self::with_key(shaders, graphics, key)
    }

    /// [`Pending::new`] with the state's description already formatted
    /// (`None` without a state): the same key, hashed through `described`'s
    /// cache ([`Described::key`]).
    pub(crate) fn new_described(
        shaders: Vec<Arc<Shader>>,
        graphics: Option<Arc<GraphicsState>>,
        described: Option<&Described>,
    ) -> Pending {
        let named = shaders.iter().map(|s| (s.stage, s.hash.as_str()));
        let key = match described {
            Some(described) => described.key(named),
            None => key_of_described(named, ""),
        };
        Self::with_key(shaders, graphics, key)
    }

    fn with_key(shaders: Vec<Arc<Shader>>, graphics: Option<Arc<GraphicsState>>, key: String) -> Pending {
        Pending {
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            maker: AtomicU32::new(0),
            made: OnceLock::new(),
            key,
            asked: AtomicU64::new(u64::MAX),
            warmed: AtomicBool::new(false),
            played: AtomicBool::new(false),
            world: AtomicBool::new(false),
            world_place: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            dropped_frame: AtomicU64::new(NO_DROPPED_FRAME),
            slow: AtomicBool::new(false),
            waited: AtomicBool::new(false),
            base: None,
        }
    }

    /// What the quad mask variant of `base`'s host pipeline is made from
    /// (`super::quad_pipeline`): the same shaders and graphics state, and a key
    /// of its own.
    pub(crate) fn quad_of(base: &Arc<Pending>) -> Pending {
        Pending {
            shaders: base.shaders.clone(),
            graphics: None,
            queue_state: AtomicU8::new(NOT_QUEUED),
            maker: AtomicU32::new(0),
            made: OnceLock::new(),
            key: quad_key(&base.key),
            asked: AtomicU64::new(u64::MAX),
            warmed: AtomicBool::new(false),
            played: AtomicBool::new(false),
            world: AtomicBool::new(false),
            world_place: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            dropped_frame: AtomicU64::new(NO_DROPPED_FRAME),
            slow: AtomicBool::new(false),
            waited: AtomicBool::new(false),
            base: Some(base.clone()),
        }
    }

    /// What identifies it across runs ([`key_of`]).
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Makes the host pipeline, and keeps it if it is a compute pipeline,
    /// if a draw has asked for it or if it cannot be made (which is kept
    /// as the answer); a graphics pipeline nothing has asked for is
    /// released, its blob on disk, and stands as not queued again. That
    /// choice is made under the queue's lock, where a first ask queues it
    /// ([`start`]): an ask before the choice is seen by it, and one after
    /// finds the pipeline not queued.
    fn make(&self, worker_cpu: Option<usize>) {
        self.catch_make(|| self.make_inner(worker_cpu));
    }

    /// Runs `make` (this pipeline's making), and if it panics publishes the pipeline as not
    /// made and wakes those waiting for it. Unwound past here, the panic ended the worker
    /// thread (one fewer for the rest of the run) and left the pipeline unpublished: its
    /// waiters slept until their budget ran out at every draw, and the queued count the hold
    /// and the watchdog read ([`waits::WAITING`]) never came down. The caller accounts for the
    /// pipeline after this returns, as after a normal making.
    fn catch_make(&self, make: impl FnOnce()) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)).is_ok() {
            return;
        }
        // (made before the panic: what it holds stays)
        self.publish(None);
        let unavailable = matches!(self.made.get(), Some(None));
        let (lock, done) = &waits::DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
        tracing::error!(pipeline = %self.key, unavailable, "pipeline: making panicked");
    }

    fn make_inner(&self, worker_cpu: Option<usize>) {
        if self.made.get().is_some() {
            return;
        }
        // The driver's compiler crashed on this pipeline before: never made,
        // without waking a worker. Ported from RedHex, from eikkapine/jaxe
        // amd 09023980 (palmline #208: amdxc64.dll+0x861b9f).
        if is_bad_key(&self.key) {
            SKIPPED_BAD.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(pipeline = %self.key, shaders = ?self.shaders, "pipeline: not made, the driver's compiler crashed on it before (PALMLINE_WARM_BAD=0: the list is unread)");
            self.publish(None);
            made_one();
            return;
        }
        if let Some(why) = left_out(&self.shaders) {
            tracing::info!(pipeline = %self.key, reason = why, "pipeline: left out");
            self.publish(None);
            made_one();
            return;
        }
        // The title pipeline the driver's creation calls below make, for a fault of the
        // driver's code in one of them (`super::blobs::driver_faults`).
        let _key = super::blobs::key_while(&self.key);
        let host = || {
            // A worker of the NVIDIA preload runs on its own physical core
            // (`crate::affinity`) while the driver compiles; checked here, just
            // before the host work, since a draw can ask for it meanwhile.
            #[cfg(all(windows, target_arch = "x86_64"))]
            let _affinity = worker_cpu.and_then(|cpu| {
                affinity::pin(cpu, hold::warming_up(), self.asked.load(Ordering::Relaxed))
            });
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            let _ = worker_cpu;
            match &self.base {
                None => HostPipeline::new(&self.shaders, self.graphics.as_deref(), false),
                Some(base) => {
                    let made = HostPipeline::new(&self.shaders, base.graphics.as_deref(), true);
                    if let Some(p) = &made {
                        tracing::debug!(shaders = ?self.shaders, pixel_stage_added = p.quad_stage, "quad mask variant: made");
                        #[cfg(feature = "diagnostics")]
                        crate::draw::quad_variant_made(p.quad_stage);
                    }
                    made
                }
            }
        };
        // A graphics pipeline nothing has asked for is made only for its
        // blob (released below), so not at all when its blob is there
        // already (`super::blobs::unless_on_disk`): at a start after the
        // first, the listed ones were all read and created from their blobs
        // and released again, 102,687 in 43 to 47 s of the menu's hold
        // (two runs: 17 GB of blobs read). A draw asking for it
        // since makes it now; one asking later finds it released.
        // Only defer a cached compute pipeline when dispatch is guaranteed to wait.
        // The heartbeat may not yet be installed when the first warm-up workers start.
        static DEFER_COMPUTE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var("PALMLINE_DEFER_CACHED_COMPUTE").as_deref() == Ok("1")
        });
        // In resident mode an existing blob must still become a live D3D12
        // object during warmup, including for a quad-mask variant. Graphics
        // pipelines that draws asked for in earlier runs (`drawn-pipelines.txt`)
        // are also kept resident unless opted out or Windows commit headroom is low.
        let compute = self.computes();
        let defer_compute = compute && *DEFER_COMPUTE && HEARTBEAT.load(Ordering::Relaxed) != 0 && waits_for_all();
        let keep_drawn = !compute && keep_drawn_pipeline(&self.key);
        // A quad mask variant is kept once made, under the same commit
        // guard as the drawn ones: the runs list a few hundred
        // (`super::created::note_quad`) and make them while the title is
        // held; released there, each was made again at its first draw, and
        // drawn whole with its base pipeline until then ([`ready`]), which
        // shows (dithered clouds flickering).
        // While the title is held, they stop with the drawn ones at the
        // card's ceiling (`kept_at_start`); in play they are kept as before.
        let keep_quad = !compute
            && kept_at_start(
                keeps_quad_variant(self.base.is_some(), false),
                DRAWN_COMMIT_LOW.load(Ordering::Relaxed),
                || !hold::warming_up() || startup_card_room(),
            );
        // One the title created during its world's load (`PALMLINE_KEEP_WORLD_LOAD`)
        // is made and kept too, as if a draw had asked for it, under the same
        // commit guard as the drawn ones and the quad mask variants.
        let world = !compute
            && kept_under_commit_guard(self.world.load(Ordering::Relaxed), DRAWN_COMMIT_LOW.load(Ordering::Relaxed));
        // One a draw of an earlier run first asked for in play is made and
        // kept: else that draw reads its blob, on the title's thread, in the
        // world (one run: 925 such reads in 5 s, 7.8 s of waiting, a single
        // 8 KB read 291 ms; the creation from the blob under a millisecond).
        let played = self.played.load(Ordering::Relaxed);
        // One a background worker makes while the memory lets it keep them
        // (`background::keep_next`).
        let background = background::keeps_here();
        // (`PALMLINE_KEEP_COMPUTE=dispatched`) Only the compute pipelines earlier
        // runs dispatched, while dispatches wait for theirs ([`keep_compute`]).
        let keep_resident = (compute && !defer_compute && keep_compute(&self.key))
            || keep_quad
            || keep_graphics_pipelines()
            || keep_drawn
            || world
            || played
            || background;
        let warming = self.needs_blob_only(keep_resident);
        // On AMD under Windows an unasked graphics pipeline made only for its
        // blob is left for its first draw ([`skips_blob_only_on_amd`]).
        let amd_skip = skips_blob_only_on_amd(
            amd_blob_only_skip_here(),
            compute,
            self.base.is_some(),
            warming,
            preload_asked_env(),
        );
        // Counted in play when a title thread waited for it, read once it is
        // made (`waits::waiting_for`).
        let waited = || self.waited.load(Ordering::Relaxed);
        // A pipeline made only for its blob, whose blob the warm manifest
        // names and is on disk, is passed over without being described
        // (`super::manifest`): no translation, no root signature.
        let expected = if warming && !amd_skip { super::manifest::expected(&self.key) } else { None };
        let decision = super::manifest::warm_decision(
            super::manifest::mode(),
            warming,
            expected.is_some(),
            expected.as_deref().is_some_and(super::blobs::on_disk),
        );
        let skip = decision == super::manifest::Warm::Skip;
        let warmed = warm_or_make(
            skip || amd_skip,
            || {
                forget_described();
                let (made, passed) = super::blobs::in_play(waited, || super::blobs::unless_on_disk(warming, host));
                let name = super::blobs::take_last_name();
                let checked = match (decision, expected.as_deref()) {
                    (super::manifest::Warm::Verify, Some(expected)) => {
                        super::manifest::verified(&self.key, expected, name.as_deref())
                    }
                    _ => true,
                };
                if made.is_some() || passed {
                    super::manifest::note(&self.key, name, super::samplers::take_run_own());
                } else if !checked {
                    super::manifest::forget(&self.key);
                }
                (made, passed)
            },
            || self.release_if_unasked(keep_resident),
            || {
                forget_described();
                let made = super::blobs::in_play(waited, host);
                if made.is_some() {
                    let name = super::blobs::take_last_name();
                    super::manifest::note(&self.key, name, super::samplers::take_run_own());
                }
                made
            },
        );
        // Passed over and released: only now is it not made.
        let (passed_over, skipped) = passed_over_counted(skip, warmed.is_none());
        if amd_skip {
            // Released unmade; a draw that asked meanwhile is still made after all.
            if warmed.is_none() {
                AMD_SKIPPED_UNASKED.fetch_add(1, Ordering::Relaxed);
            }
        } else if passed_over {
            super::blobs::PASSED_OVER.fetch_add(1, Ordering::Relaxed);
        }
        if skipped && !amd_skip {
            super::manifest::SKIPPED.fetch_add(1, Ordering::Relaxed);
        }
        let Some(made) = warmed else {
            made_one();
            return;
        };
        if made.is_none() || !self.release_if_unasked(keep_resident) {
            let kept = if compute { &KEPT_COMPUTE } else { &KEPT_FOR_DRAWS };
            let prev = kept.fetch_add(u64::from(made.is_some()), Ordering::Relaxed);
            if (keep_drawn || keep_quad || world || background)
                && made.is_some()
                && (prev + 1).is_multiple_of(DRAWN_COMMIT_CHECK_STRIDE)
            {
                refresh_drawn_commit_guard();
            }
            if played && !compute {
                KEPT_PLAYED.fetch_add(u64::from(made.is_some()), Ordering::Relaxed);
            }
            self.publish(made);
        } else {
            RELEASED.fetch_add(1, Ordering::Relaxed);
            // Let go of on this worker, between presents on the driver
            // that needs it (`crate::host::release_warm_pipeline`).
            crate::host::release_warm_pipeline(made);
        }
        made_one();
        #[cfg(feature = "diagnostics")]
        if let Some((count, first, last)) = self.dropped.lock().unwrap_or_else(|e| e.into_inner()).take() {
            tracing::debug!(
                count,
                first,
                last,
                shaders = %self.named(),
                "pipeline: made after draws or dispatches with it were dropped while it was being made"
            );
        }
    }

    /// Publishes what making it gave, once. For a graphics pipeline, under
    /// [`QUEUE`]: one not made gives back its world-load place
    /// ([`world_load::return_world_place`]), so the cap counts only what can
    /// still be kept, and one made for the world's load is counted as kept.
    fn publish(&self, made: Option<HostPipeline>) {
        let available = made.is_some();
        if self.made.set(made).is_err() || self.computes() {
            return;
        }
        let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if !available {
            world_load::return_world_place(&world_load::WORLD_LOAD_MARKED, self);
        } else if self.world.load(Ordering::Relaxed) {
            WORLD_LOAD_KEPT.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Leaves a disk-warmed pipeline available to be queued by its first
    /// draw. An ask racing the warmup observes this change under QUEUE, and
    /// so does a creation of the world's load that marked it to keep
    /// ([`world_load::mark_for_world_load`]) after the worker had decided
    /// what to keep: it is kept (unless the commit guard is down), not let
    /// go with the world about to draw it.
    pub(super) fn release_if_unasked(&self, keep_resident: bool) -> bool {
        if keep_resident {
            return false;
        }
        let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if release_refused(
            self.asked.load(Ordering::Relaxed),
            self.world.load(Ordering::Relaxed),
            DRAWN_COMMIT_LOW.load(Ordering::Relaxed),
        ) {
            return false;
        }
        world_load::return_world_place(&world_load::WORLD_LOAD_MARKED, self);
        self.warmed.store(true, Ordering::Relaxed);
        self.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
        true
    }

    pub(super) fn needs_blob_only(&self, keep_resident: bool) -> bool {
        !keep_resident && self.asked.load(Ordering::Relaxed) == u64::MAX
    }

    /// Whether it is a compute pipeline.
    fn computes(&self) -> bool {
        matches!(self.shaders.as_slice(), [only] if only.stage == "compute")
    }

    /// What the host driver compiles for it, one key per shader ([`Queue::pop`]):
    /// the shared container (never freed), and the low bit for a quad mask
    /// variant's pixel stage, which is a program of its own.
    fn stage_keys(&self) -> impl Iterator<Item = usize> + '_ {
        let quad = self.base.is_some();
        self.shaders
            .iter()
            .map(move |s| Arc::as_ptr(s) as usize | usize::from(quad && s.stage == "pixel"))
    }


    /// Whether what a draw or dispatch with it would have written can be
    /// lost for good when it is dropped ([`wait_lasting`]): a dispatch's
    /// results are read by later passes and frames, and the title's
    /// decoration bake draws its characters' skin once, while it loads.
    fn lasting(&self) -> bool {
        self.computes()
            || self.shaders.iter().any(|s| crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str()))
    }

    /// Whether one of its programs is part of the title's culling chain
    /// (`crate::cullfirst`); a quad mask variant is not, as its base stands in for it.
    fn culls(&self) -> bool {
        self.base.is_none() && self.shaders.iter().any(|s| s.cull)
    }

    /// Whether its draws, missed for a moment, leave out only an object of the
    /// scene: a graphics pipeline that lays scene depth
    /// ([`GraphicsState::lays_scene_depth`]; a quad mask variant by its base's state),
    /// neither lasting nor of the culling chain. Lighting, light volumes,
    /// full-screen, post and compute passes are not: missed, the frame can be
    /// black or unlit (`waits::world_wait_limit`).
    fn loss_is_local(&self) -> bool {
        let graphics = match &self.base {
            Some(base) => base.graphics.as_deref(),
            None => self.graphics.as_deref(),
        };
        !self.lasting() && !self.culls() && graphics.is_some_and(GraphicsState::lays_scene_depth)
    }

    /// Its shaders with the title's names for them, from their containers
    /// (diagnostics).
    #[cfg(feature = "diagnostics")]
    fn named(&self) -> String {
        let named: Vec<String> = self
            .shaders
            .iter()
            .map(|s| format!("{} {} {}", s.stage, s.hash, entry_name(&s.container).unwrap_or("?")))
            .collect();
        named.join(", ")
    }
}

/// What identifies a title pipeline across runs: its shaders, by stage and
/// container hash, and a preformatted `GraphicsState::describe()` string.
pub(crate) fn key_of_described<'a>(
    shaders: impl Iterator<Item = (&'a str, &'a str)>,
    described: &str,
) -> String {
    let mut key = blake3::Hasher::new();
    for (stage, hash) in shaders {
        key.update(stage.as_bytes());
        key.update(hash.as_bytes());
    }
    key.update(described.as_bytes());
    key.finalize().to_hex()[..32].to_owned()
}

/// A `GraphicsState::describe()` text many pipelines share, with what of
/// [`key_of_described`]'s hash the text alone decides.
///
/// The key hashes the shaders' names and then the text. BLAKE3 hashes its
/// input as a tree of 1024-byte chunks, so every chunk but the first holds
/// text only, and what it and the subtrees above it hash to depends on the
/// text and on how many bytes of names precede it, not on the names. Those
/// subtree values are kept per length of names; a key then hashes its first
/// chunk and joins it with them. The keys are the ones `key_of_described`
/// gives, byte for byte.
pub(crate) struct Described {
    text: String,
    /// By length of the names before the text: the chaining values of the
    /// right subtrees on the way from the root to the first chunk, root first.
    tails: RefCell<Vec<(usize, Vec<ChainingValue>)>>,
}

impl Described {
    pub(crate) fn new(text: String) -> Described {
        Described { text, tails: RefCell::new(Vec::new()) }
    }

    /// [`key_of_described`] of `shaders` and this text.
    pub(crate) fn key<'a>(&self, shaders: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> String {
        let text = self.text.as_bytes();
        let names: usize = shaders.clone().map(|(stage, hash)| stage.len() + hash.len()).sum();
        // One chunk in all, or names that fill the first: nothing to share.
        if names >= blake3::CHUNK_LEN || names + text.len() <= blake3::CHUNK_LEN {
            return key_of_described(shaders, &self.text);
        }
        let mut tails = self.tails.borrow_mut();
        let at = tails.iter().position(|(n, _)| *n == names).unwrap_or_else(|| {
            tails.push((names, right_subtrees(names, text)));
            tails.len() - 1
        });
        let mut first = blake3::Hasher::new();
        for (stage, hash) in shaders {
            first.update(stage.as_bytes());
            first.update(hash.as_bytes());
        }
        first.update(&text[..blake3::CHUNK_LEN - names]);
        let mut left = first.finalize_non_root();
        let (root, below) = tails[at].1.split_first().expect("more than one chunk");
        for right in below.iter().rev() {
            left = merge_subtrees_non_root(&left, right, Mode::Hash);
        }
        merge_subtrees_root(&left, root, Mode::Hash).to_hex()[..32].to_owned()
    }
}

/// For an input of `names` bytes and then `text`, longer than one chunk: the
/// chaining value of each right subtree met going from the root down to the
/// first chunk, root first. None of them holds a byte of the names.
fn right_subtrees(names: usize, text: &[u8]) -> Vec<ChainingValue> {
    let mut rights = Vec::new();
    let mut len = names + text.len();
    while len > blake3::CHUNK_LEN {
        let left = left_subtree_len(len as u64) as usize;
        let mut right = blake3::Hasher::new();
        right.set_input_offset(left as u64);
        right.update(&text[left - names..len - names]);
        rights.push(right.finalize_non_root());
        len = left;
    }
    rights
}

/// What identifies a title pipeline across runs: its shaders, by stage and
/// container hash, and all its graphics state holds.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn key_of<'a>(shaders: impl Iterator<Item = (&'a str, &'a str)>, graphics: Option<&GraphicsState>) -> String {
    let described = graphics.map(GraphicsState::describe);
    key_of_described(shaders, described.as_deref().unwrap_or(""))
}

/// The title's name of a shader (`PS_<name>_<hash>_Wrapped`), as its
/// container holds it (diagnostics).
#[cfg(feature = "diagnostics")]
fn entry_name(container: &[u8]) -> Option<&str> {
    const END: &[u8] = b"_Wrapped";
    let end = container.windows(END.len()).position(|w| w == END)? + END.len();
    let start = container[..end]
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(0, |i| i + 1);
    std::str::from_utf8(&container[start..end]).ok()
}

/// A draw or dispatch with `p` was dropped while it was being made
/// (diagnostics): its first such drop is said at once, with the shaders'
/// names; how many there were, and in which frames, when it is made. (The
/// frame lines' counts of drops by reason cover one second in five.)
#[cfg(feature = "diagnostics")]
pub(crate) fn note_dropped(p: &Pending) {
    let frame = crate::frame::current();
    let mut dropped = p.dropped.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((count, _, last)) = dropped.as_mut() {
        *count += 1;
        *last = frame;
        return;
    }
    *dropped = Some((1, frame, frame));
    drop(dropped);
    tracing::debug!(
        frame,
        lasting = p.lasting(),
        shaders = %p.named(),
        "pipeline: a draw or dispatch dropped while it is being made (the first with this pipeline)"
    );
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// The host pipeline [`Pending::make`] ends with for a pipeline, or `None`
/// if it was passed over for its blob and released ([`Pending::release_if_unasked`]).
///
/// `skip`: the warm manifest passes it over (`super::manifest::Warm::Skip`)
/// without describing it; otherwise `describe` makes it, loads it or passes
/// it over for its blob on disk (`super::blobs::unless_on_disk`), returning
/// what it made and whether it passed it over. Passed over either way, it is
/// released only if nothing asked for it meanwhile: the warming decision was
/// taken before (`Pending::needs_blob_only`), and a draw that asked since
/// then, under the queue's lock, makes `release` refuse, so the pipeline is
/// made here (`host`) rather than left unmade for a draw waiting for it.
fn warm_or_make<T>(
    skip: bool,
    describe: impl FnOnce() -> (Option<T>, bool),
    release: impl FnOnce() -> bool,
    host: impl FnOnce() -> Option<T>,
) -> Option<Option<T>> {
    let (made, passed) = if skip { (None, true) } else { describe() };
    if !passed {
        return Some(made);
    }
    if release() {
        return None;
    }
    Some(host())
}

/// Whether [`Pending::release_if_unasked`] keeps a made pipeline after all,
/// read under [`QUEUE`]: a draw asked for it (`asked` is a frame), or the
/// world's load marked it to keep (`world`) while the commit guard is up.
fn release_refused(asked: u64, world: bool, commit_low: bool) -> bool {
    asked != u64::MAX || kept_under_commit_guard(world, commit_low)
}

/// Which counters a pipeline [`warm_or_make`] passed over adds to:
/// `super::blobs::PASSED_OVER`, and `super::manifest::SKIPPED` when the warm
/// manifest passed it over (`skip`). Neither unless it was `released`: one a
/// draw asked for meanwhile is made after all, and is counted as made.
fn passed_over_counted(skip: bool, released: bool) -> (bool, bool) {
    (released, released && skip)
}

/// Whether an unasked graphics pipeline made only for its blob is left for its
/// first draw: on AMD under Windows (`amd`) its blob is a key into the driver's
/// own cache (DxcCache), not code, and making the tens of thousands nothing
/// draws only for their blobs can fill that cache before the few the session
/// draws are in it, which then compile again at their draw. Compute pipelines
/// and quad mask variants keep their warm-up, and so does a preload run, which
/// makes every graphics pipeline.
fn skips_blob_only_on_amd(amd: bool, compute: bool, is_quad_variant: bool, warming: bool, preload: bool) -> bool {
    amd && warming && !compute && !is_quad_variant && !preload
}

/// Whether [`skips_blob_only_on_amd`] applies on this host: an AMD card under
/// Windows (not under Wine, where the driver's cache is another), unless
/// `PALMLINE_AMD_SKIP_UNASKED` is an off word (then every such pipeline is
/// made for its blob, as before). Read once; said once where it applies.
fn amd_blob_only_skip_here() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let windows_amd = guard::amd_host() && !crate::host::on_wine();
        if !windows_amd {
            return false;
        }
        let on = amd_skip_unasked_wanted(palmline_core::switch::asked("PALMLINE_AMD_SKIP_UNASKED"));
        if on {
            tracing::info!(
                "pipelines: AMD under Windows, graphics pipelines nothing has drawn are left for their first draw \
                 instead of made for their blob (PALMLINE_AMD_SKIP_UNASKED=0 makes them)"
            );
        }
        on
    })
}

/// `PALMLINE_AMD_SKIP_UNASKED` as read: on unless an off word.
fn amd_skip_unasked_wanted(asked: Option<bool>) -> bool {
    asked != Some(false)
}

/// `PALMLINE_PRELOAD` as [`hold::preload_asked`] reads it, read once: it is fixed for
/// the process, and [`Pending::make`] asks for every pipeline.
fn preload_asked_env() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| hold::preload_asked(std::env::var("PALMLINE_PRELOAD").ok().as_deref()))
}

/// Forgets what this thread's last description left for the warm manifest
/// (`super::blobs::take_last_name`, `super::samplers::take_run_own`), before
/// [`Pending::make`] describes a pipeline: what it notes is that pipeline's.
fn forget_described() {
    let _ = super::blobs::take_last_name();
    let _ = super::samplers::take_run_own();
}
