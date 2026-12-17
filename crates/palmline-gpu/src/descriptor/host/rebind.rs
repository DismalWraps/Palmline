//! Buffer view slots whose host copy changed while lists that may read them
//! are still open: the copy each slot shows ([`Installed`], under the slot's
//! making stripe), the lists reading a heap ([`BufferUsers`], [`BufferRead`])
//! and the slots made again at a submission ([`handoff`], [`Pending`]), whose
//! reads earlier lists replay at their submission ([`BufferRead::refreshes`]).

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Condvar, Mutex, Weak};

use crate::descriptor::View;
use crate::shadow::Shadow;

#[cfg(feature = "diagnostics")]
use super::drawstat;
use super::buffer_views::BufferWatch;
use super::mirror::Again;
use super::{By, HostHeap};

/// The copies the buffer slots of one making stripe show, kept under that
/// stripe's lock with the slots' record keys, slots first mirrored outside
/// a pass included.
pub(super) struct Installed<T> {
    pub(super) shown: crate::host::FastMap<u32, Arc<T>>,
    /// A weak identity keeps an address from being reused without keeping
    /// a refused copy alive.
    pub(super) refused: crate::host::FastMap<u32, (u64, Weak<T>)>,
}

impl<T> Default for Installed<T> {
    fn default() -> Self {
        Self { shown: Default::default(), refused: Default::default() }
    }
}

impl<T> Installed<T> {
    /// Whether slot `index` was refused for record `key` on the copy
    /// `wanted` (still alive); a refusal of anything else is forgotten.
    pub(super) fn refused(&mut self, index: u32, key: u64, wanted: Option<*const T>) -> bool {
        let Some((record, backing)) = self.refused.get(&index) else { return false };
        if *record == key && wanted == Some(backing.as_ptr()) && backing.strong_count() != 0 {
            return true;
        }
        self.refused.remove(&index);
        false
    }

    /// Whether slot `index` shows `wanted` already, or was refused it.
    pub(super) fn current(&mut self, index: u32, key: u64, wanted: Option<&Arc<T>>) -> bool {
        let wanted = wanted.map(Arc::as_ptr);
        self.refused(index, key, wanted) || self.shown.get(&index).map(Arc::as_ptr) == wanted
    }
}

/// A hint only: the pending slots are put and taken under their own lock.
/// Cleared before they are taken, so a slot put meanwhile always gets
/// another turn.
pub(super) static HAS_PENDING_REBINDS: AtomicBool = AtomicBool::new(false);

/// At a submission with slots pending: `settle` (before any heap or stripe
/// lock is taken), then `drain` them. A submission of no lists leaves them
/// to the next, which can refresh the new copies.
pub(crate) fn handoff(settle: impl FnOnce(), drain: impl FnOnce()) {
    handoff_if(&HAS_PENDING_REBINDS, settle, drain);
}

fn handoff_if(pending: &AtomicBool, settle: impl FnOnce(), drain: impl FnOnce()) {
    if pending.load(Relaxed) {
        pending.store(false, Relaxed);
        settle();
        drain();
    }
}

/// A slot to make again at the next submission: the record it was found
/// with and what its view reads.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    pub(super) key: u64,
    pub(super) watch: BufferWatch,
}

/// One refresh outstanding per slot. A newer swap takes the older one's
/// place: even a list recorded before both can see only the last
/// descriptor.
struct Swap<T> {
    generation: u64,
    shadow: Arc<T>,
    read: (u64, u64),
}

/// Reads checked at a submission, as (installed copy, title address, bytes).
pub(crate) type Refreshes<T = Shadow> = Vec<(Arc<T>, u64, u64)>;

struct Access<T> {
    lists: usize,
    replacing: bool,
    readers: BTreeMap<u64, usize>,
    swaps: BTreeMap<u32, Swap<T>>,
}

/// The lists that read a heap's buffer slots, and the swaps they have not
/// seen yet.
pub(super) struct BufferUsers<T = Shadow> {
    state: Mutex<Access<T>>,
    ready: Condvar,
    pending_rebinds: Mutex<BTreeMap<u32, Pending>>,
    swap_gen: AtomicU64,
    live_swaps: AtomicBool,
    #[cfg(test)]
    write_state_locks: AtomicU64,
}

impl<T> Default for BufferUsers<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(Access {
                lists: 0,
                replacing: false,
                readers: BTreeMap::new(),
                swaps: BTreeMap::new(),
            }),
            ready: Condvar::new(),
            pending_rebinds: Mutex::default(),
            swap_gen: AtomicU64::new(0),
            live_swaps: AtomicBool::new(false),
            #[cfg(test)]
            write_state_locks: AtomicU64::new(0),
        }
    }
}

/// A list's read of a heap's buffer slots: it keeps its first generation
/// until it is reset, submitted again or not.
pub(crate) struct BufferRead<T = Shadow> {
    users: Arc<BufferUsers<T>>,
    generation: u64,
}

/// Leave to replace a slot's copy: no other list reads the slots meanwhile.
pub(super) struct Replacement<'a, T>(&'a BufferUsers<T>);

pub(super) enum Selection<'a, T> {
    Keep { shadow: Option<Arc<T>>, retry: bool },
    Replace(Replacement<'a, T>, Option<Arc<T>>),
}

impl<T> BufferUsers<T> {
    pub(super) fn read(self: &Arc<Self>) -> BufferRead<T> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Only a lone recorder's short write on the CPU closes admission. A
        // submission never closes it, even while it waits for the card.
        let mut state = self.ready.wait_while(state, |s| s.replacing).unwrap_or_else(|e| e.into_inner());
        let generation = self.swap_gen.load(Relaxed);
        *state.readers.entry(generation).or_default() += 1;
        state.lists += 1;
        BufferRead { users: self.clone(), generation }
    }

    fn select<'a>(&'a self, installed: Option<&Arc<T>>, wanted: Option<Arc<T>>) -> Selection<'a, T> {
        let changed = installed.map(Arc::as_ptr) != wanted.as_ref().map(Arc::as_ptr);
        if changed && let Some(permit) = self.try_replace(1) {
            return Selection::Replace(permit, wanted);
        }
        Selection::Keep { shadow: installed.cloned(), retry: changed }
    }

    pub(super) fn try_replace(&self, own_reads: usize) -> Option<Replacement<'_, T>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.lists != own_reads || state.replacing {
            return None;
        }
        state.replacing = true;
        Some(Replacement(self))
    }

    pub(super) fn queue(&self, index: u32, pending: Pending, flag: &AtomicBool) {
        let mut queued = self.pending_rebinds.lock().unwrap_or_else(|e| e.into_inner());
        if queued.insert(index, pending).is_some() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::REBIND_QUEUED, 1);
        flag.store(true, Relaxed);
    }

    pub(super) fn pick(
        &self,
        installed: &mut Installed<T>,
        index: u32,
        pending: Pending,
        wanted: Option<Arc<T>>,
        flag: &AtomicBool,
    ) -> Selection<'_, T> {
        if installed.refused(index, pending.key, wanted.as_ref().map(Arc::as_ptr)) {
            return Selection::Keep { shadow: None, retry: false };
        }
        let selection = self.select(installed.shown.get(&index), wanted);
        if matches!(selection, Selection::Keep { retry: true, .. }) {
            self.queue(index, pending, flag);
        }
        selection
    }

    pub(super) fn pending(&self) -> BTreeMap<u32, Pending> {
        let pending = std::mem::take(&mut *self.pending_rebinds.lock().unwrap_or_else(|e| e.into_inner()));
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::REBIND_DRAINED, pending.len() as u64);
        pending
    }

    fn has_swaps(&self) -> bool {
        // Acquire pairs with note_swaps. The making stripe has writers of
        // the same slot take turns. Only By::Drain inserts into swaps, under
        // the submission lock refreshes() shares, so it misses no insert.
        self.live_swaps.load(Acquire)
    }

    fn note_swaps(&self, state: &Access<T>) {
        // Release under state pairs with has_swaps. The map stays locked
        // for every access, the pruning by the last older reader included.
        self.live_swaps.store(!state.swaps.is_empty(), Release);
    }

    /// Slot `index` shows `shown` now; with `batch` (a submission's drain)
    /// its read `read` is refreshed by the lists submitted, and by open
    /// lists that sampled the heap before, at their submission.
    // Lock order: submitted -> making stripe -> state. The generation and
    // the log are published together under state. The atomic is only a fast
    // refusal at a submission, which `submitted` has take turns with swaps.
    pub(super) fn publish(
        &self,
        installed: &mut Installed<T>,
        index: u32,
        shown: Option<Arc<T>>,
        batch: Option<&mut Refreshes<T>>,
        read: Option<(u64, u64)>,
    ) {
        installed.refused.remove(&index);
        let old = match shown {
            Some(shadow) => installed.shown.insert(index, shadow),
            None => installed.shown.remove(&index),
        };
        let Some(batch) = batch else {
            // A later write of the title's replaces the logged descriptor too.
            if old.is_some() && self.has_swaps() {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                #[cfg(test)]
                self.write_state_locks.fetch_add(1, Relaxed);
                state.swaps.remove(&index);
                self.note_swaps(&state);
            }
            return;
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.swap_gen.fetch_add(1, Relaxed) + 1;
        state.swaps.remove(&index);
        if let (Some(shadow), Some(read)) = (installed.shown.get(&index), read) {
            batch.push((shadow.clone(), read.0, read.1));
            if state.lists != 0 {
                state.swaps.insert(index, Swap { generation, shadow: shadow.clone(), read });
            }
        }
        self.note_swaps(&state);
    }
}

impl<T> BufferRead<T> {
    /// Appends the slots swapped after this recording sampled the heap.
    pub(crate) fn refreshes(&self, out: &mut Refreshes<T>) {
        if self.generation == self.users.swap_gen.load(Relaxed) || !self.users.has_swaps() {
            return;
        }
        let state = self.users.state.lock().unwrap_or_else(|e| e.into_inner());
        for swap in state.swaps.values().filter(|s| s.generation > self.generation) {
            out.push((swap.shadow.clone(), swap.read.0, swap.read.1));
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::SWAP_REPLAYED, 1);
        }
    }
}

impl<T> Drop for Replacement<'_, T> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).replacing = false;
        self.0.ready.notify_all();
    }
}

impl<T> Drop for BufferRead<T> {
    fn drop(&mut self) {
        let mut state = self.users.state.lock().unwrap_or_else(|e| e.into_inner());
        state.lists -= 1;
        if let Some(count) = state.readers.get_mut(&self.generation) {
            *count -= 1;
            if *count == 0 {
                state.readers.remove(&self.generation);
                let oldest = state.readers.keys().next().copied().unwrap_or(u64::MAX);
                state.swaps.retain(|_, swap| swap.generation > oldest);
                self.users.note_swaps(&state);
            }
        }
    }
}

impl Pending {
    /// The view to make at a submission: the ordinary placed buffer view,
    /// so that no object of the title's that may be released already is
    /// read. Its descriptor words are the same, and the address and width
    /// come from the same record.
    pub(super) fn for_submit(self, view: View) -> Option<View> {
        let unordered = matches!(view, View::Unordered(..));
        let words = match view {
            View::Placed(_, resource, _) if resource[0] == 1 => return Some(view),
            View::Shader(_, Some(words)) | View::Unordered(_, _, Some(words)) => words,
            _ => return None,
        };
        let (base, width) = self.watch.extent?;
        let mut resource = [0; 14];
        resource[0] = 1;
        resource[4] = width as u32;
        resource[5] = (width >> 32) as u32;
        let mut desc = [0; 16];
        desc[..10].copy_from_slice(&words);
        desc[10] = base as u32;
        desc[11] = (base >> 32) as u32;
        Some(View::Placed(unordered, resource, desc))
    }
}

/// A list's first use of a heap, before its first indexed draw
/// ([`HostHeap::hold_buffers`]).
pub(crate) struct BufferPass<'a>(pub(super) &'a HostHeap);

impl BufferPass<'_> {
    /// Slot `index` made from the record at `handle` for the pass: the
    /// record, the copy installed and whether to try again are one look.
    pub(crate) fn pick_buffer(&self, index: u32, handle: u64) -> (Option<View>, BufferPick) {
        let mut pick = BufferPick::default();
        let view = self.0.make_from(index, handle, By::Draw, Again::Pick(&mut pick));
        (view, pick)
    }
}

/// What the title's slot shows, read under its making stripe. A null
/// descriptor has no copy even where the lookup found one.
#[derive(Default)]
pub(crate) struct BufferPick {
    pub(crate) shadow: Option<Arc<crate::shadow::Shadow>>,
    pub(crate) watch: Option<BufferWatch>,
    pub(crate) entry: Option<u32>,
    pub(crate) retry: bool,
    pub(crate) held: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::MadeStripe;

    #[test]
    fn first_pick_compares_with_the_mirrored_slot_even_without_a_cached_pick() {
        let users = Arc::new(BufferUsers::default());
        let _pass = users.read();
        let a = Arc::new(1);
        let b = Arc::new(2);
        // The mirror chose A just before an adjacent take made the lookup return B.
        match users.select(Some(&a), Some(b.clone())) {
            Selection::Replace(_permit, Some(selected)) => assert!(Arc::ptr_eq(&selected, &b)),
            _ => panic!("a first pass must replace the stale mirror"),
        }
        assert!(matches!(users.select(Some(&b), Some(b.clone())), Selection::Keep { retry: false, .. }));
        assert!(matches!(users.select(Some(&b), None), Selection::Replace(_, None)));
    }

    #[test]
    fn deferred_refresh_pins_the_slot_until_the_old_list_is_released() {
        let users = Arc::new(BufferUsers::default());
        let (old, _) = crate::host::pix_test_support::mock_host_list();
        let a = Arc::new(1);
        let b = Arc::new(2);
        old.hold(Box::new(users.read()));
        let _next = users.read();
        for wanted in [Some(b.clone()), None] {
            match users.select(Some(&a), wanted) {
                Selection::Keep { shadow: Some(shown), retry: true } => assert!(Arc::ptr_eq(&shown, &a)),
                _ => panic!("an earlier list can still fetch A through this slot"),
            }
        }
        assert!(matches!(users.select(None, Some(b.clone())), Selection::Keep { shadow: None, retry: true }));
        old.release();
        assert!(matches!(users.select(Some(&a), Some(b)), Selection::Replace(_, Some(_))));
    }

    fn retry_view() -> Pending {
        Pending {
            key: 42,
            watch: BufferWatch { read: (0x1020, 8), extent: Some((0x1000, 64)), watch: (0x1000, 0x1040) },
        }
    }

    #[test]
    fn overlapping_readers_handoff_before_the_next_batch_and_replay_on_open_lists() {
        let users = Arc::new(BufferUsers::default());
        let flag = AtomicBool::new(false);
        let stripe = MadeStripe(Mutex::default());
        let a = Arc::new(1);
        let b = Arc::new(2);
        let l1 = users.read();
        let l2 = users.read();
        {
            let mut slot = stripe.0.lock().unwrap();
            users.publish(&mut slot, 7, Some(a.clone()), None, None);
            for _ in 0..2 {
                match users.pick(&mut slot, 7, retry_view(), Some(b.clone()), &flag) {
                    Selection::Keep { shadow: Some(old), retry: true } => assert!(Arc::ptr_eq(&old, &a)),
                    _ => panic!("a live slot must queue a retry"),
                }
            }
        }
        let l3 = users.read();
        let settled = std::cell::Cell::new(false);
        let mut batch = Vec::new();
        handoff_if(&flag, || {
            assert!(stripe.0.try_lock().is_ok());
            assert!(users.pending_rebinds.try_lock().is_ok());
            drop(l1);
            settled.set(true);
        }, || {
            assert!(settled.get());
            assert_eq!(users.state.lock().unwrap().lists, 2);
            let pending = users.pending();
            assert_eq!(pending.len(), 1);
            let mut slot = stripe.0.lock().unwrap();
            assert_eq!(*slot.shown[&7], 1);
            let remake = Again::Rebind(pending[&7], &mut batch);
            users.publish(&mut slot, 7, Some(b.clone()), remake.batch(By::Drain), Some(pending[&7].watch.read));
        });
        assert_eq!(batch, [(b.clone(), 0x1020, 8)]);
        handoff_if(&flag, || panic!("idle submission settled"), || unreachable!());
        for reader in [&l2, &l3, &l3] {
            let mut refresh = Vec::new();
            reader.refreshes(&mut refresh);
            assert_eq!(refresh, batch);
        }
        let l4 = users.read();
        let mut refresh = Vec::new();
        l4.refreshes(&mut refresh);
        assert!(refresh.is_empty());
        let mut slot = stripe.0.lock().unwrap();
        assert!(matches!(users.pick(&mut slot, 7, retry_view(), Some(b.clone()), &flag),
            Selection::Keep { shadow: Some(shown), retry: false } if Arc::ptr_eq(&shown, &b)));
        assert!(!flag.load(Relaxed));
        drop((l2, l3));
        assert!(users.state.lock().unwrap().swaps.is_empty());
    }

    #[test]
    fn pruned_swaps_restore_the_lock_free_write_path() {
        let users = Arc::new(BufferUsers::default());
        let mut installed = Installed::default();
        let old = users.read();
        let mut batch = Vec::new();
        for index in [7, 8] {
            users.publish(&mut installed, index, Some(Arc::new(index)), Some(&mut batch), Some((0x1000, 4)));
        }
        users.publish(&mut installed, 8, None, None, None);
        assert_eq!(users.write_state_locks.load(Relaxed), 1);
        assert!(users.has_swaps());
        let current = users.read();
        drop(old);
        assert!(users.state.lock().unwrap().swaps.is_empty());
        assert!(!users.has_swaps(), "a past generation must not force a state lock");
        users.publish(&mut installed, 7, None, None, None);
        assert!(installed.shown.is_empty());
        assert_eq!(users.write_state_locks.load(Relaxed), 1, "idle title write locked state");
        drop(current);
    }

    #[test]
    fn placed_drain_refreshes_older_lists_and_only_the_current_backing() {
        let users = Arc::new(BufferUsers::default());
        let old = users.read();
        let mut installed = Installed::default();
        let mut batch = Vec::new();
        assert!(Again::<i32>::No.batch(By::Drain).is_none());
        assert!(Again::Placed(&[1], &mut batch).batch(By::Write).is_none());
        let mut drain = |slot, copy| {
            batch.clear();
            let placed = Again::Placed(&[1], &mut batch);
            users.publish(&mut installed, slot, Some(Arc::new(copy)), placed.batch(By::Drain), Some((0x1020, 8)));
            assert_eq!(batch, [(Arc::new(copy), 0x1020, 8)]);
        };
        drain(7, 2);
        let newer = users.read();
        let mut refresh = Vec::new();
        newer.refreshes(&mut refresh);
        assert!(refresh.is_empty());
        old.refreshes(&mut refresh);
        assert_eq!(refresh, [(Arc::new(2), 0x1020, 8)]);
        for copy in 3..=128 {
            drain(7, copy);
        }
        assert_eq!(users.state.lock().unwrap().swaps.len(), 1);
        for reader in [&old, &newer] {
            refresh.clear();
            reader.refreshes(&mut refresh);
            assert_eq!(refresh, [(Arc::new(128), 0x1020, 8)]);
        }
        users.publish(&mut installed, 7, None, None, None);
        refresh.clear();
        old.refreshes(&mut refresh);
        assert!(refresh.is_empty());
    }

    #[test]
    fn stripe_publishes_actual_make_and_retries_a_missing_or_changed_backing() {
        let users = Arc::new(BufferUsers::default());
        let stripe = MadeStripe(Mutex::default());
        let flag = AtomicBool::new(false);
        let (_old, _next) = (users.read(), users.read());
        let b = Arc::new(2);
        let mut slot = stripe.0.lock().unwrap();
        users.publish(&mut slot, 7, Some(Arc::new(1)), None, None);
        users.publish(&mut slot, 8, Some(Arc::new(3)), None, None);
        users.publish(&mut slot, 7, None, None, None);
        assert!(matches!(users.pick(&mut slot, 7, retry_view(), Some(b.clone()), &flag),
            Selection::Keep { shadow: None, retry: true }));
        assert_eq!(users.pending()[&7].key, 42);
        users.publish(&mut slot, 7, Some(b.clone()), None, None);
        assert!(matches!(users.pick(&mut slot, 7, retry_view(), Some(b.clone()), &flag),
            Selection::Keep { shadow: Some(shown), retry: false } if Arc::ptr_eq(&shown, &b)));
        assert!(users.pending().is_empty());
        assert_eq!(*slot.shown[&8], 3);
    }

    #[test]
    fn refusal_is_weak_and_expires_on_either_identity_change() {
        let users = Arc::new(BufferUsers::default());
        let flag = AtomicBool::new(false);
        let (_old, _next) = (users.read(), users.read());
        let mut installed = Installed::default();
        let pending = retry_view();
        let copy = Arc::new(1);
        for (key, wanted) in [(pending.key + 1, copy.clone()), (pending.key, Arc::new(2))] {
            installed.refused.insert(7, (pending.key, Arc::downgrade(&copy)));
            for _ in 0..4 {
                assert!(matches!(users.pick(&mut installed, 7, pending, Some(copy.clone()), &flag),
                    Selection::Keep { shadow: None, retry: false }));
                handoff_if(&flag, || panic!("unchanged refusal settled"), || unreachable!());
            }
            let changed = Pending { key, ..pending };
            assert!(matches!(users.pick(&mut installed, 7, changed, Some(wanted), &flag),
                Selection::Keep { shadow: None, retry: true }));
            assert!(installed.refused.is_empty());
            handoff_if(&flag, || {}, || assert_eq!(users.pending()[&7].key, key));
            assert!(users.pending().is_empty());
        }
        let weak = Arc::downgrade(&copy);
        installed.refused.insert(7, (pending.key, weak.clone()));
        drop(copy);
        assert!(weak.upgrade().is_none());
        // A Weak keeps the allocation, so the saved address is compared
        // directly: liveness is tried without the allocator reusing it.
        assert!(!installed.refused(7, pending.key, Some(weak.as_ptr())));
        assert!(installed.refused.is_empty());
        let fresh = Arc::new(1);
        installed.refused.insert(7, (pending.key, weak.clone()));
        assert!(!installed.current(7, pending.key, Some(&fresh)));
        assert!(installed.refused.is_empty());
        installed.refused.insert(7, (pending.key, weak));
        assert!(matches!(users.pick(&mut installed, 7, pending, Some(fresh), &flag),
            Selection::Keep { shadow: None, retry: true }));
        assert!(installed.refused.is_empty());
        assert_eq!(users.pending()[&7].key, pending.key);
    }
}
