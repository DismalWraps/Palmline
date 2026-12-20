//! Pipelines the title creates during its world's load, kept resident up
//! to a cap, in a window that opens when the menu's hold ends or the title
//! begins to build its render phases, whichever comes first.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::Pending;
use super::residency::{
    SystemCommit,
    DRAWN_COMMIT_CHECK_STRIDE, DRAWN_COMMIT_LOW, kept_under_commit_guard,
    refresh_drawn_commit_guard,
};
use crate::pipeline::make::waits::parse_wait_budget_for;
use std::time::Duration;

/// Pipelines made and kept because the title created them during its
/// world's load ([`Pending::world`]).
pub(super) static WORLD_LOAD_KEPT: AtomicU64 = AtomicU64::new(0);

/// The fewest creations the world's load marks to keep, and the most when
/// the Windows commit headroom is under every one of [`WORLD_LOAD_TIERS`] or
/// unknown: the world's first second made 139 at their draws in one run, so
/// this covers the entry burst while bounding what an 8-12 GB card or a
/// 16-32 GB PC holds extra.
pub(super) const WORLD_LOAD_FLOOR: usize = 256;

/// The larger caps, the highest first: from this much Windows commit
/// headroom (bytes), at most this many creations.
pub(super) const WORLD_LOAD_TIERS: [(u64, usize); 2] = [(16 << 30, 1024), (8 << 30, 512)];

/// The most creations the world's load marks to keep, for the Windows commit
/// headroom when the menu's hold ended: the cap of the first of
/// [`WORLD_LOAD_TIERS`] it reaches, else (or unread) [`WORLD_LOAD_FLOOR`].
pub(super) fn world_load_cap(headroom_bytes: Option<u64>) -> usize {
    headroom_bytes
        .and_then(|headroom| WORLD_LOAD_TIERS.iter().find(|(from, _)| headroom >= *from))
        .map_or(WORLD_LOAD_FLOOR, |(_, cap)| *cap)
}

/// [`world_load_cap`] as read once, when the world-load window first opened
/// ([`note_hold_ended`]); the floor until then.
pub(super) static WORLD_LOAD_CAP: AtomicUsize = AtomicUsize::new(WORLD_LOAD_FLOOR);

/// The world load's places held now ([`mark_for_world_load`]), the
/// pipelines already made and kept among them: one not made, or let go
/// after all, gives its place back ([`return_world_place`]).
pub(super) static WORLD_LOAD_MARKED: AtomicU64 = AtomicU64::new(0);

/// Marks `p`, created in the world's load and not made yet, to keep: one
/// place of the world load's, if one is left under [`WORLD_LOAD_CAP`] and
/// the Windows commit headroom is not low (the same 4 GiB floor that pauses
/// drawn-pipeline retention). The place is taken under [`QUEUE`]
/// (`super::workers::QUEUE`), as a worker decides there to let a made
/// pipeline go ([`Pending::release_if_unasked`]): a creation that comes
/// while a worker makes the pipeline for its blob alone is seen, and the
/// pipeline kept. A second creation of one that holds a place takes none.
pub(super) fn mark_for_world_load(p: &Pending) {
    if p.made.get().is_some() {
        return;
    }
    // Only creations that would read the commit at a stride wait here, and
    // they hold it through their admission, so that one waiting sees the
    // count the first left before it decides to read the commit again. The
    // commit is read with no queue lock held: it can take milliseconds.
    static SAMPLE: Mutex<()> = Mutex::new(());
    let needs_sample = || {
        !p.world.load(Ordering::Relaxed)
            && world_load_reads_commit(WORLD_LOAD_MARKED.load(Ordering::Relaxed), WORLD_LOAD_CAP.load(Ordering::Relaxed))
    };
    loop {
        let sample = needs_sample().then(|| SAMPLE.lock().unwrap_or_else(|e| e.into_inner()));
        let sampled = sample.is_some() && p.made.get().is_none() && needs_sample();
        if sampled {
            refresh_drawn_commit_guard();
        }
        let _queue = super::workers::QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if p.made.get().is_some() || p.world.load(Ordering::Relaxed) {
            return;
        }
        let cap = WORLD_LOAD_CAP.load(Ordering::Relaxed);
        let marked = WORLD_LOAD_MARKED.load(Ordering::Relaxed);
        if !sampled && world_load_reads_commit(marked, cap) {
            // Another creation's place or a returned one brought the count
            // to a stride meanwhile: read the commit first, without the
            // queue lock.
            continue;
        }
        if world_load_may_mark(marked, cap, DRAWN_COMMIT_LOW.load(Ordering::Relaxed))
            && take_world_load_place(&WORLD_LOAD_MARKED, cap)
        {
            p.world_place.store(true, Ordering::Relaxed);
            p.world.store(true, Ordering::Relaxed);
        }
        return;
    }
}

/// Gives `p`'s world-load place back to `marked`, if it holds one: it was
/// not made, or is let go after all. It is then no longer kept for the
/// world's load. Called under [`QUEUE`] (`super::workers::QUEUE`).
pub(super) fn return_world_place(marked: &AtomicU64, p: &Pending) {
    if p.world_place.swap(false, Ordering::Relaxed) {
        p.world.store(false, Ordering::Relaxed);
        marked.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether [`mark_for_world_load`] reads the commit guard first: at every
/// [`DRAWN_COMMIT_CHECK_STRIDE`]th place, and not once the cap is reached.
/// Marking stops at the cap, and every cap is a multiple of the stride, so
/// from then on the count stands still on a multiple and every creation of
/// the world's load would read the system's commit, one at a time under the
/// guard's lock: about two minutes of black screen before the world at a cap
/// of 1024. A full load has nothing left to decide.
pub(super) fn world_load_reads_commit(marked: u64, cap: usize) -> bool {
    under_world_load_cap(marked, cap) && marked.is_multiple_of(DRAWN_COMMIT_CHECK_STRIDE)
}

/// Counts one more creation in `marked` if that leaves it within `cap`,
/// and says whether it did. Threads that ask at once for the last place
/// get it once: the count never passes the cap, so the end-of-load line's
/// `world_load_marked` is the number marked.
pub(super) fn take_world_load_place(marked: &AtomicU64, cap: usize) -> bool {
    marked
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| under_world_load_cap(n, cap).then_some(n + 1))
        .is_ok()
}

/// [`mark_for_world_load`] for `marked` places held, the cap and the
/// commit guard.
pub(super) fn world_load_may_mark(marked: u64, cap: usize, commit_low: bool) -> bool {
    kept_under_commit_guard(under_world_load_cap(marked, cap), commit_low)
}

/// Whether `marked` creations so far leave room for one more under `cap`.
pub(super) fn under_world_load_cap(marked: u64, cap: usize) -> bool {
    usize::try_from(marked).is_ok_and(|marked| marked < cap)
}

/// Whether `PALMLINE_KEEP_WORLD_LOAD` keeps the pipelines made for the world's
/// load, from its reading (`palmline_core::switch::asked`): on unless an off
/// word.
pub(super) fn parse_keep_world_load(asked: Option<bool>) -> bool {
    asked.unwrap_or(true)
}

pub(super) fn keep_world_load() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_keep_world_load(palmline_core::switch::asked("PALMLINE_KEEP_WORLD_LOAD")))
}

#[cfg(test)]
#[test]
pub(super) fn battlemage_defaults_apply_only_when_unset() {
    assert_eq!(parse_wait_budget_for(None, false), None);
    assert_eq!(parse_wait_budget_for(None, true), Some(Duration::from_millis(8)));
    assert_eq!(parse_wait_budget_for(Some(" "), true), Some(Duration::from_millis(8)));
    assert_eq!(parse_wait_budget_for(Some("0"), true), None);
    assert_eq!(parse_wait_budget_for(Some("12"), true), Some(Duration::from_millis(12)));
}

/// The detour of the title's render-phase build is placed
/// ([`render_phases_hooked`]): only then does [`wait_until_all_made`] run,
/// so only then can [`PHASES_DONE`] close the world-load window.
pub(super) static PHASES_HOOKED: AtomicBool = AtomicBool::new(false);

/// When (host ms) the world-load window first opened ([`note_hold_ended`]);
/// 0 while it has not.
pub(super) static HOLD_ENDED_MS: AtomicU64 = AtomicU64::new(0);

/// The longest the world-load window stays open after the hold while the
/// title sits at its menu, in case the render phases are never built. Once
/// their build begins ([`IN_PHASES_CREATE`]) the window is open until it
/// ends, however long the menu took.
pub(super) const WORLD_LOAD_WINDOW_MS: u64 = 600_000;

/// Opens the world-load window ([`in_world_load`]), once: sets the world
/// load's cap for the commit headroom now ([`world_load_cap`]) and the time
/// it opened. Called where the menu's hold ends, where the menu gets its
/// input early, and where the render phases' build begins
/// ([`render_phases_begin`]); the first wins, so the cap is written once
/// before any creation can see the window open. Neither unless
/// `PALMLINE_KEEP_WORLD_LOAD` is on.
pub(super) fn note_hold_ended() {
    if !keep_world_load() {
        return;
    }
    static OPEN: std::sync::Once = std::sync::Once::new();
    OPEN.call_once(|| {
        let cap = world_load_cap(SystemCommit::sample().map(|c| c.headroom()));
        WORLD_LOAD_CAP.store(cap, Ordering::Relaxed);
        // Release: pairs with the Acquire load in `world_load_now`, so a
        // creation that sees the window open sees this cap.
        HOLD_ENDED_MS.store(crate::host::now_ms().max(1), Ordering::Release);
    });
}

/// From the start of the title's render-phase build ([`render_phases_begin`])
/// until every pipeline it created is made ([`super::wait_until_all_made`]):
/// the world's load is on whether or not the hold has ended, and however
/// long ago it did.
pub(super) static IN_PHASES_CREATE: AtomicBool = AtomicBool::new(false);

/// Called as the title begins `frame_render_phases_create`, before it creates
/// the pipelines of its render phases: opens the world-load window if it is
/// not open yet ([`note_hold_ended`]) and keeps it open until the build is
/// over. Not [`crate::pipeline::begin_render_phases`], which is called at the
/// same place for the prefetch.
pub(crate) fn render_phases_begin() {
    note_hold_ended();
    // Release: pairs with the Acquire load in `world_load_now`, so every
    // creation in the build sees the cap `note_hold_ended` wrote.
    IN_PHASES_CREATE.store(true, Ordering::Release);
}

/// Called when the detour of the title's render-phase build is placed.
pub(crate) fn render_phases_hooked() {
    PHASES_HOOKED.store(true, Ordering::Release);
}

/// Whether the title's render phases are built ([`super::wait_until_all_made`]
/// returned), or their build is not hooked in this run and so cannot be
/// told: then this is true from the start, and nothing waits on it.
pub(crate) fn render_phases_built() -> bool {
    !PHASES_HOOKED.load(Ordering::Acquire) || super::hold::PHASES_DONE.load(Ordering::Relaxed)
}

/// Whether a creation made now is kept for the world's load: the switch is
/// on, it is no compute pipeline, and [`in_world_load`] holds now.
pub(super) fn world_load_now(computes: bool) -> bool {
    keep_world_load()
        && !computes
        && in_world_load(
            PHASES_HOOKED.load(Ordering::Relaxed),
            super::hold::holding_input(),
            // Acquire: pairs with the Release stores in `render_phases_begin`
            // and `note_hold_ended`, so the cap is seen before marking.
            IN_PHASES_CREATE.load(Ordering::Acquire),
            super::hold::PHASES_DONE.load(Ordering::Relaxed),
            HOLD_ENDED_MS.load(Ordering::Acquire),
            crate::host::now_ms(),
        )
}

/// Whether a creation now falls in the world's load: the render-phase
/// detour is placed, the phases are not built yet, and either their build
/// has begun (`in_phases_create`) or the hold is over and ended less than
/// [`WORLD_LOAD_WINDOW_MS`] ago. Without the detour nothing would close the
/// window, so it never opens.
pub(super) fn in_world_load(
    hooked: bool,
    hold: bool,
    in_phases_create: bool,
    phases_done: bool,
    hold_ended_ms: u64,
    now_ms: u64,
) -> bool {
    if !hooked || phases_done {
        return false;
    }
    in_phases_create
        || (!hold && hold_ended_ms != 0 && now_ms.saturating_sub(hold_ended_ms) < WORLD_LOAD_WINDOW_MS)
}
