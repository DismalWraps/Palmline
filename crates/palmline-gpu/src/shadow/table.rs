//! The table of title buffers ([`BUFFERS`]) and the answers a thread keeps
//! of it while it does not change ([`Kept`], [`Found`]).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use super::Shadow;
#[cfg(feature = "diagnostics")]
use super::lookup::LOST;

pub(super) struct Entry<S = Arc<Shadow>> {
    pub(super) end: u64,
    pub(super) shadow: Option<S>,
    /// A buffer of the write-combined heap the GPU owns (`crate::wcheap`):
    /// its copy is made in the card's memory, never from title memory.
    pub(super) taken: bool,
    /// Of such a buffer: title memory holds bytes the CPU wrote (initial
    /// data, a write lock closed) that go up to the copy once it is made.
    pub(super) upload: bool,
    /// A buffer object of `crate::bufobj`, in its class or not: while in
    /// the class its copy is [`Shadow::uploaded_copy`], made at its first
    /// use; once it has left the class, a mirrored copy.
    pub(super) object: Option<Arc<crate::bufobj::Object>>,
}

/// Title buffers by (start address, resource), with their copy once made.
/// Read by every lookup ([`find`]) of every recording thread; written where
/// an entry is registered, removed or reclassed, or its copy is made or let
/// go.
static BUFFERS: RwLock<BTreeMap<(u64, usize), Entry>> = RwLock::new(BTreeMap::new());

pub(super) type Buffers = BTreeMap<(u64, usize), Entry>;

pub(super) fn buffers() -> std::sync::RwLockReadGuard<'static, Buffers> {
    BUFFERS.read().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn buffers_mut() -> std::sync::RwLockWriteGuard<'static, Buffers> {
    let map = BUFFERS.write().unwrap_or_else(|e| e.into_inner());
    // Under the lock, before anything changes: an answer a thread kept
    // ([`Kept`]) is given no more.
    OPENED.fetch_add(1, Ordering::Release);
    map
}

/// How often the table of title buffers was opened for a change
/// ([`buffers_mut`]).
pub(super) static OPENED: AtomicU64 = AtomicU64::new(0);

/// An answer of [`lookup`] a thread keeps: while the table is as it was
/// (`opened`), every ask `[address, end)` with `from <= address < until` and
/// `end <= self.end` finds the same buffer, whose copy is `copy`, the fed
/// heap's.
///
/// The answer holds the copy (`copy`, counted on this thread alone): an ask
/// it answers takes a count of the thread's and writes nothing another
/// thread reads ([`Found`]). A copy the table has let go stays with the
/// thread until its next ask no answer meets ([`found`]): at most [`KEPT`]
/// copies, with a thread that asks no more.
///
/// Why the span answers alike ([`holding_span`]): the buffer that holds an
/// ask is the first, going down from the ask's address among the buffers
/// that start at or below it, that ends at or past the ask's end. From
/// `from` to `until` the buffers that start at or below the address are the
/// same ones in the same order, and those passed over before the holder end
/// at or below `from`, so they hold no ask that begins there.
pub(super) struct Kept {
    pub(super) opened: u64,
    pub(super) from: u64,
    pub(super) until: u64,
    pub(super) end: u64,
    pub(super) copy: std::rc::Rc<Arc<Shadow>>,
}

/// A copy [`found`] gives. One a thread's kept answer gives ([`Kept`]) is
/// counted on that thread alone: taking it and letting it go write nothing
/// the other recording threads read, where a count on the copy itself is
/// one line of memory all of them write at every view made and every
/// address looked up. [`Found::shared`] takes the copy's own count, for
/// what outlives the ask or leaves the thread.
pub(crate) enum Found {
    Kept(std::rc::Rc<Arc<Shadow>>),
    Shared(Arc<Shadow>),
}

impl std::ops::Deref for Found {
    type Target = Arc<Shadow>;

    fn deref(&self) -> &Arc<Shadow> {
        match self {
            Found::Kept(copy) => copy,
            Found::Shared(copy) => copy,
        }
    }
}

impl Found {
    /// The copy, counted on itself.
    pub(crate) fn shared(self) -> Arc<Shadow> {
        match self {
            Found::Kept(copy) => Arc::clone(&copy),
            Found::Shared(copy) => copy,
        }
    }
}

/// Answers a thread keeps at a time.
const KEPT: usize = 4;

thread_local! {
    /// The thread's kept answers and the place of the next one.
    pub(super) static KEPT_ANSWERS: std::cell::RefCell<(Vec<Kept>, usize)> = const { std::cell::RefCell::new((Vec::new(), 0)) };
}

/// Asks for the fed heap answered by a kept answer, and by the table
/// (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(super) static KEPT_ASKS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// [`OPENED`] at the last report.
#[cfg(feature = "diagnostics")]
static OPENED_SEEN: AtomicU64 = AtomicU64::new(0);

/// Diagnostics: mirrored copies placed in shared slabs (`[0]`) versus those
/// falling back to committed `Host::shared_buffer` (`[1]`, including
/// size-ineligible buffers over `ownedslab`'s limit) since the last report.
#[cfg(feature = "diagnostics")]
pub(super) static MIRRORED_SLAB_COUNTS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

#[cfg(any(feature = "diagnostics", test))]
pub(super) fn note_mirrored_slab_in(counts: &[AtomicU64; 2], placed: bool) {
    counts[usize::from(!placed)].fetch_add(1, Ordering::Relaxed);
}

#[cfg(any(feature = "diagnostics", test))]
fn take_mirrored_slab_in(counts: &[AtomicU64; 2]) -> (u64, u64) {
    (
        counts[0].swap(0, Ordering::Relaxed),
        counts[1].swap(0, Ordering::Relaxed),
    )
}

/// The diagnostics report's line of [`KEPT_ASKS`], [`LOST`], and
/// [`MIRRORED_SLAB_COUNTS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn kept_report(frames: f64) {
    let n = |k: usize| KEPT_ASKS[k].swap(0, Ordering::Relaxed) as f64 / frames;
    let opened = OPENED.load(Ordering::Relaxed);
    tracing::debug!(
        "the fed heap's copy found by address per frame: {:.0} by an answer the thread kept, {:.0} by the table \
         of title buffers; the table opened for a change {:.1} times a frame; copies made and let go, another \
         thread's stored first or the buffer changed, {:.2} a frame",
        n(0),
        n(1),
        opened.abs_diff(OPENED_SEEN.swap(opened, Ordering::Relaxed)) as f64 / frames,
        LOST.swap(0, Ordering::Relaxed) as f64 / frames
    );
    let (mirrored_placed, mirrored_fallbacks) = take_mirrored_slab_in(&MIRRORED_SLAB_COUNTS);
    tracing::debug!(
        "mirrored shared-slab copies since the last report: {mirrored_placed} placed, \
         {mirrored_fallbacks} committed fallbacks ({:.2} placed/frame, {:.2} fallbacks/frame)",
        mirrored_placed as f64 / frames,
        mirrored_fallbacks as f64 / frames,
    );
}

/// `f` of the copy a kept answer of the calling thread gives for `[address,
/// end)`, if one does.
pub(super) fn kept<R>(address: u64, end: u64, f: impl FnOnce(&std::rc::Rc<Arc<Shadow>>) -> R) -> Option<R> {
    let opened = OPENED.load(Ordering::Acquire);
    KEPT_ANSWERS.with_borrow(|(kept, _)| {
        kept.iter()
            .find(|k| k.opened == opened && k.from <= address && address < k.until && end <= k.end)
            .map(|k| f(&k.copy))
    })
}

/// The calling thread keeps `answer`, and lets go the answers the table's
/// change has ended, with their copies; with none ended and no place free,
/// in the place of the oldest.
pub(super) fn keep(answer: Kept) {
    KEPT_ANSWERS.with_borrow_mut(|(kept, next)| {
        kept.retain(|k| k.opened == answer.opened);
        if kept.len() < KEPT {
            kept.push(answer);
        } else {
            *next %= KEPT;
            kept[*next] = answer;
            *next = (*next + 1) % KEPT;
        }
    });
}

#[cfg(test)]
mod mirrored_slab_tests {
    use super::{AtomicU64, note_mirrored_slab_in, take_mirrored_slab_in};

    #[test]
    fn mirrored_slab_counter_tracks_placed_and_committed_fallbacks_per_interval() {
        let counts = [AtomicU64::new(0), AtomicU64::new(0)];
        assert_eq!(take_mirrored_slab_in(&counts), (0, 0));

        note_mirrored_slab_in(&counts, true);
        note_mirrored_slab_in(&counts, false);
        note_mirrored_slab_in(&counts, false);
        note_mirrored_slab_in(&counts, true);
        note_mirrored_slab_in(&counts, false);

        assert_eq!(take_mirrored_slab_in(&counts), (2, 3));
        assert_eq!(take_mirrored_slab_in(&counts), (0, 0));
    }
}
