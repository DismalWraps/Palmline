//! Buffers shaders pick from the view heap by an index they compute
//! (SM 6.6 dynamic resources): the pass over the heap's buffer views, what
//! it keeps per heap ([`Picks`]), and the tables of view shifts and strides.

use crate::draw::roots::Arg;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::core::Interface;

use crate::askwhy::{Ask, Who};
use crate::host::HostList;
use crate::object::This;

use super::State;

#[cfg(test)]
#[test]
#[ignore = "requires D3D12; two real shader-visible heaps, no title"]
fn every_rebound_stride_table_lives_until_the_list_is_released() {
    let list = crate::host::host().unwrap().new_list().unwrap();
    let heaps = [crate::descriptor::test_view_heap(), crate::descriptor::test_view_heap()];
    let mut state = Box::<State>::default();
    for heap in &heaps {
        state.set_heaps(&[std::ptr::from_ref(heap.as_ref()).cast()]);
        let host = heap.host().unwrap();
        assert_eq!(state.heap_buffers(&list), host.strides_gpu());
    }
    for heap in &heaps {
        assert!(list.kept_for_test(heap.host().unwrap().strides_buffer().unwrap()));
    }
    list.close();
    list.release();
    for heap in &heaps {
        assert!(!list.kept_for_test(heap.host().unwrap().strides_buffer().unwrap()));
    }
    let host_pointers: Vec<usize> = heaps
        .iter()
        .map(|heap| std::ptr::from_ref(heap.host().unwrap()) as usize)
        .collect();
    {
        let mut guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = guard.get_or_insert_with(Default::default);
        for &at in &host_pointers {
            picks.entry(at).or_insert_with(Picks::default);
        }
    }
    drop(heaps);
    let guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
    for &at in &host_pointers {
        assert!(
            !guard.as_ref().is_some_and(|picks| picks.contains_key(&at)),
            "a destroyed heap's picks must go"
        );
    }
}

/// Buffer views of the heap whose slot showed another host buffer than
/// the copy the pass brought up to date for them, since the start
/// (diagnostics; for the memory line). It stays 0 while the pass and the
/// slots agree.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_VIEWS_ELSEWHERE: AtomicU64 = AtomicU64::new(0);

/// Passes over the view heap's buffer views for shaders that pick them by
/// index ([`State::heap_buffers`]), and the microseconds they took.
pub(crate) static HEAP_BUFFER_PASSES: AtomicU64 = AtomicU64::new(0);

pub(crate) static HEAP_BUFFER_MICROS: AtomicU64 = AtomicU64::new(0);

/// Buffer views the pass looked at, and the host copies it refreshed.
pub(crate) static HEAP_PASS_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Of the views looked at, by what named them: the slot was written; a
/// release ended its view; the host copies of its memory changed; a pass
/// over every slot (a heap's first, or after more releases or changes than
/// their logs keep); in a diagnostics build, the sweep's share
/// (`SWEEP_PASSES`).
pub(crate) static HEAP_PASS_WHY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// What the sweep's looks found that none of the events had named
/// ([`Picks::unheard`]): a view that had ended; a view whose memory has no
/// copy any more; a copy where there was none; another copy; another range
/// of the same copy. While these stay 0 the events name every slot whose
/// answer changes, and the sweep finds nothing.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SWEEP_FOUND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Passes in which the sweep comes round to every buffer view of the heap
/// once.
#[cfg(feature = "diagnostics")]
const SWEEP_PASSES: usize = 16;

/// What the pass over the buffer views shaders pick by index
/// ([`State::heap_buffers`]) keeps of a title slot from pass to pass.
pub(super) struct Picked<T = crate::shadow::Shadow> {
    /// The host copy the slot's view reads and the range `[from, to)` it
    /// reads there; none while its memory has no copy.
    pub(super) copy: Option<(std::sync::Arc<T>, u64, u64)>,
    /// The title memory whose host copies decide `copy`
    /// (`descriptor::host::buffer_copy_watched`).
    pub(super) watch: (u64, u64),
    /// Loose windows depend on adjacent takes even while no copy is available.
    pub(super) window: bool,
    /// The view table's entry the slot's record names, if it names one.
    pub(super) entry: Option<u32>,
}

/// Joined once per pass, separately so ordinary writes only meet exact watches.
struct JoinedChanges {
    ranges: Vec<(u64, u64)>,
    taken: Vec<(u64, u64)>,
}

impl JoinedChanges {
    fn new(changes: crate::descriptor::stage::Changes) -> Self {
        Self { ranges: joined(changes.ranges), taken: joined(changes.taken) }
    }

    fn names(&self, watch: (u64, u64), window: bool) -> bool {
        meets(&self.ranges, watch)
            || (window && !self.taken.is_empty() && meets(&self.taken, crate::shadow::window_watch(watch)))
    }
}

impl<T> Picked<T> {
    /// Whether `other` names the same entry, watched memory, copy (the same
    /// one) and range: then nothing of the pass's books changes.
    fn same(&self, other: &Self) -> bool {
        self.window == other.window
            && self.entry == other.entry
            && self.watch == other.watch
            && match (&self.copy, &other.copy) {
                (None, None) => true,
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(&a.0, &b.0) && a.1 == b.1 && a.2 == b.2,
                _ => false,
            }
    }
}

/// Title ranges, each with the slot that watches it, apart by size: level
/// `n` holds those shorter than its blocks of 2^([`BySize::SMALL`] + n)
/// bytes, by the block they start in. A range that reaches a change starts
/// less than a block before it, so a change looks in few blocks of a level.
#[derive(Default)]
struct BySize(Vec<crate::host::FastMap<u64, std::collections::BTreeSet<(u64, u64, u32)>>>);

impl BySize {
    const SMALL: u32 = 16;

    fn level((start, end): (u64, u64)) -> usize {
        (u64::BITS - end.saturating_sub(start).leading_zeros()).saturating_sub(Self::SMALL) as usize
    }

    /// The block of `level` that holds `at`.
    fn block(level: usize, at: u64) -> u64 {
        // (The last level's one block is the whole address space.)
        at.checked_shr(Self::SMALL + level as u32).unwrap_or(0)
    }

    fn insert(&mut self, watch: (u64, u64), slot: u32) {
        let level = Self::level(watch);
        if self.0.len() <= level {
            self.0.resize_with(level + 1, Default::default);
        }
        self.0[level].entry(Self::block(level, watch.0)).or_default().insert((watch.0, watch.1, slot));
    }

    fn remove(&mut self, watch: (u64, u64), slot: u32) {
        use std::collections::hash_map::Entry;
        let level = Self::level(watch);
        if let Some(blocks) = self.0.get_mut(level)
            && let Entry::Occupied(mut block) = blocks.entry(Self::block(level, watch.0))
        {
            block.get_mut().remove(&(watch.0, watch.1, slot));
            if block.get().is_empty() {
                block.remove();
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.0.iter().all(|blocks| blocks.is_empty())
    }

    /// `look` at every range that can meet one of `changes`, each once; some
    /// meet none. The changes are in order by their starts and by their ends
    /// (they may overlap). Where they span more blocks of a level than have
    /// ranges, the level is walked whole: many or large changes cost no more
    /// than a look at every range.
    fn near(&self, changes: impl Iterator<Item = (u64, u64)> + Clone, mut look: impl FnMut((u64, u64), u32)) {
        for (level, blocks) in self.0.iter().enumerate() {
            if blocks.is_empty() {
                continue;
            }
            // (Saturating: bounds of a search, never an address that is read.)
            let reach = 1u64.checked_shl(Self::SMALL + level as u32).map_or(u64::MAX, |size| size - 1);
            // The first and last start each change looks at. A start belongs
            // to the first change that ends past it: if any change meets the
            // range, that one does.
            let mut from = 0;
            let starts = changes.clone().filter_map(move |(lo, hi)| {
                let first = from.max(lo.saturating_sub(reach));
                from = from.max(hi);
                // No change ends past the last address: a range that starts
                // there belongs to the change that ends at it.
                (first < hi).then(|| (first, if hi == u64::MAX { hi } else { hi - 1 }))
            });
            let mut spanned = 0u64;
            let walk = starts.clone().any(|(first, last)| {
                spanned = spanned.saturating_add(Self::block(level, last) - Self::block(level, first)).saturating_add(1);
                spanned >= blocks.len() as u64
            });
            if walk {
                blocks.values().flatten().for_each(|&(start, end, slot)| look((start, end), slot));
                continue;
            }
            for (first, last) in starts {
                for block in Self::block(level, first)..=Self::block(level, last) {
                    let Some(watches) = blocks.get(&block) else { continue };
                    for &(start, end, slot) in watches.range((first, 0, 0)..=(last, u64::MAX, u32::MAX)) {
                        look((start, end), slot);
                    }
                }
            }
        }
    }
}

/// What the slots of [`Picks`] watch: the slots whose loose window adjacent
/// takes can move ([`Picked::window`]) apart from the others.
#[derive(Default)]
struct Watches {
    exact: BySize,
    windows: BySize,
}

impl Watches {
    fn of(&mut self, window: bool) -> &mut BySize {
        if window { &mut self.windows } else { &mut self.exact }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.windows.is_empty()
    }

    /// Adds to `slots` the slots whose watch `changes` names
    /// ([`JoinedChanges::names`]), each once.
    fn named(&self, slots: &mut Vec<u32>, changes: &JoinedChanges) {
        let ranges = &changes.ranges;
        for watches in [&self.exact, &self.windows] {
            watches.near(ranges.iter().copied(), |watch, slot| {
                if meets(ranges, watch) {
                    slots.push(slot);
                }
            });
        }
        // A take anywhere in a watch's windows names it: those to look at meet
        // the windows around the take.
        let around = changes.taken.iter().map(|&range| crate::shadow::window_watch(range));
        self.windows.near(around, |watch, slot| {
            // (Those the ranges name are among `slots` already.)
            if !meets(ranges, watch) && changes.names(watch, true) {
                slots.push(slot);
            }
        });
    }
}

/// The pass's slots of one host heap, with what names the ones to look at
/// again: a release by the entry of the view it ends, a change of host
/// copies by the memory it is told for.
pub(super) struct Picks<T = crate::shadow::Shadow> {
    pub(super) passes: u64,
    /// The counts of copy changes (`descriptor::stage::seq`) and of ended
    /// views (`descriptor::ended_count`) the last pass began at.
    pub(super) seq: u64,
    ended: u64,
    /// Where the sweep's next share begins.
    #[cfg(feature = "diagnostics")]
    cursor: u32,
    pub(super) slots: crate::host::FastMap<u32, Picked<T>>,
    /// (entry, slot) of the slots whose record names a table entry.
    by_entry: std::collections::BTreeSet<(u32, u32)>,
    /// The slots by the memory they watch.
    by_watch: Watches,
    /// Backing changes blocked by an earlier list, distinct from title writes.
    retry: Vec<u32>,
    /// Per host copy that slots' views read (by the copy's address): what
    /// they read of it ([`Span`]). Kept as slots are taken and put: a pass
    /// refreshes each copy over the span its views cover, and working the
    /// spans out from every slot at every pass was most of the pass (some
    /// 80,000 slots for 6,400 copies, each hashed into a map made anew).
    spans: Spans<T>,
    /// The slots whose view reads a copy.
    pub(super) views: u32,
    /// What a pass refreshes, `(copy, lowest beginning, highest end)` for
    /// every entry of `spans`, made again only when it is `None` (a copy
    /// added or gone, or a span's outer bounds changed): no cloning of
    /// some 6,000 `Arc<Shadow>`s and walking of 12,000 maps every frame
    /// (larp #4178).
    published: Option<std::sync::Arc<[(std::sync::Arc<T>, u64, u64)]>>,
}

impl<T> Default for Picks<T> {
    fn default() -> Self {
        Self {
            passes: 0,
            seq: 0,
            ended: 0,
            #[cfg(feature = "diagnostics")]
            cursor: 0,
            slots: Default::default(),
            by_entry: Default::default(),
            by_watch: Default::default(),
            retry: Vec::new(),
            spans: Default::default(),
            views: 0,
            published: None,
        }
    }
}

/// The views of [`Picks`]' slots that read one host copy: where they begin
/// and end in title memory, each with the number of views there. The span
/// they cover is from the lowest beginning to the highest end.
pub(super) struct Span<T = crate::shadow::Shadow> {
    pub(super) shadow: std::sync::Arc<T>,
    pub(super) from: std::collections::BTreeMap<u64, u32>,
    to: std::collections::BTreeMap<u64, u32>,
    min_from: u64,
    max_to: u64,
}

impl<T> Span<T> {
    fn covers(&self) -> (u64, u64) {
        (self.min_from, self.max_to)
    }

    fn add(&mut self, from: u64, to: u64) {
        *self.from.entry(from).or_default() += 1;
        *self.to.entry(to).or_default() += 1;
        self.min_from = self.min_from.min(from);
        self.max_to = self.max_to.max(to);
    }

    /// The other ends are looked up only when the outermost goes.
    fn remove(&mut self, from: u64, to: u64) {
        if Self::uncount(&mut self.from, from)
            && from == self.min_from
            && let Some((&next, _)) = self.from.first_key_value()
        {
            self.min_from = next;
        }
        if Self::uncount(&mut self.to, to)
            && to == self.max_to
            && let Some((&next, _)) = self.to.last_key_value()
        {
            self.max_to = next;
        }
    }

    /// One view fewer has an end at `at`; whether none has now.
    fn uncount(ends: &mut std::collections::BTreeMap<u64, u32>, at: u64) -> bool {
        let Some(n) = ends.get_mut(&at) else { return false };
        *n -= 1;
        let none = *n == 0;
        if none {
            ends.remove(&at);
        }
        none
    }
}

/// By the address of the copy ([`Picks::spans`]).
type Spans<T> = crate::host::FastMap<usize, Span<T>>;

/// One more view reads `[from, to)` of `shadow`; whether what
/// [`Picks::published`] holds of the copy is no longer so.
fn join_span<T>(spans: &mut Spans<T>, (shadow, from, to): &(std::sync::Arc<T>, u64, u64)) -> bool {
    use std::collections::hash_map::Entry;
    match spans.entry(std::sync::Arc::as_ptr(shadow) as usize) {
        Entry::Occupied(span) => {
            let span = span.into_mut();
            let before = span.covers();
            span.add(*from, *to);
            span.covers() != before
        }
        Entry::Vacant(none) => {
            none.insert(Span {
                shadow: shadow.clone(),
                from: [(*from, 1)].into(),
                to: [(*to, 1)].into(),
                min_from: *from,
                max_to: *to,
            });
            true
        }
    }
}

/// One view of `[from, to)` of `shadow` fewer; as [`join_span`].
fn leave_span<T>(spans: &mut Spans<T>, (shadow, from, to): &(std::sync::Arc<T>, u64, u64)) -> bool {
    let key = std::sync::Arc::as_ptr(shadow) as usize;
    let Some(span) = spans.get_mut(&key) else { return false };
    let before = span.covers();
    span.remove(*from, *to);
    if span.from.is_empty() {
        spans.remove(&key);
        return true;
    }
    span.covers() != before
}

/// The once-a-frame pass of [`State::heap_buffers`], from its claim to its
/// end. Two stamps, each `0` while none was given and `frame + 1` for
/// `frame`, only ever raised, so recorders arriving out of order
/// (`11, 10, 11`) cannot take a stamp back and let a frame in again
/// (`saturating_add(1)` gives `u64::MAX - 1` and `u64::MAX` both the stamp
/// `u64::MAX`, let in once):
///
/// - `claimed`: the first recorder of a frame claims it with one atomic
///   step before it takes `WHOLE_PASS`, so the frame's other recording
///   threads go on at once instead of waiting on the lock while the pass
///   looks at the heap's buffer views and queues refreshes on the winner's
///   list;
/// - `completed`: given at the pass's end ([`HeapPass::finish`]). `WHOLE_PASS`
///   still lets one pass at a time through, so a later frame's cannot
///   overtake an earlier frame's copies (larp #4178), and an earlier frame
///   that gets the lock after a later one has ended skips.
///
/// From larpcity/larp f22954e (#5504) and 7605b88 (#5664), both yaro;
/// [`heap_pass_wait`] keeps VictoryX-dev 502778c's wait for the pass's end.
pub(super) struct HeapPass<'a> {
    completed: &'a AtomicU64,
    stamp: u64,
    _lock: std::sync::MutexGuard<'a, ()>,
}

impl<'a> HeapPass<'a> {
    /// The pass of `frame`, or `None` where another recorder claimed it or
    /// a later frame's pass ended first. With `wait`, a recorder that finds
    /// the frame claimed waits (a bounded time) until a pass of it or a
    /// later frame has ended.
    pub(super) fn begin(
        claimed: &AtomicU64,
        completed: &'a AtomicU64,
        lock: &'a Mutex<()>,
        frame: u64,
        wait: bool,
    ) -> Option<Self> {
        let stamp = frame.saturating_add(1);
        if claimed.load(Ordering::Acquire) >= stamp || claimed.fetch_max(stamp, Ordering::AcqRel) >= stamp {
            if wait {
                Self::wait_done(completed, lock, stamp);
            }
            return None;
        }
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        // A later frame may have claimed and ended while this one waited for
        // the lock: the earlier frame's pass is not run after it.
        (completed.load(Ordering::Relaxed) < stamp).then_some(Self { completed, stamp, _lock: guard })
    }

    /// Until `completed` reaches `stamp`, at most [`HEAP_PASS_WAIT_MS`]:
    /// the pass that claimed it may not hold the lock yet, so the lock is
    /// taken and given back in turns.
    fn wait_done(completed: &AtomicU64, lock: &Mutex<()>, stamp: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(HEAP_PASS_WAIT_MS);
        while completed.load(Ordering::Acquire) < stamp && std::time::Instant::now() < until {
            drop(lock.lock().unwrap_or_else(|e| e.into_inner()));
            if completed.load(Ordering::Acquire) < stamp {
                std::thread::yield_now();
            }
        }
    }

    /// The pass has made its views and queued its refreshes.
    pub(super) fn finish(self) {
        self.completed.fetch_max(self.stamp, Ordering::Release);
    }
}

/// The longest a recorder waits for another's heap pass with
/// [`heap_pass_wait`]: a pass takes milliseconds; a recorder that claimed
/// and never ends one does not hold the others for good.
const HEAP_PASS_WAIT_MS: u64 = 250;

/// `PALMLINE_HEAP_PASS_WAIT=1`: a frame's recorders that find its heap pass
/// claimed wait until it has ended, as VictoryX-dev 502778c has them (its
/// `DONE_FRAME`: no list recorded against buffer views the pass has yet to
/// make). Off by default: they go on at once ([`HeapPass`]); the views are
/// made on the CPU before the frame's lists are submitted in the usual
/// order, and a recorder arriving while a pass ran went on at once before
/// this too.
fn heap_pass_wait() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("PALMLINE_HEAP_PASS_WAIT")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"));
        if on {
            tracing::info!("view heap: recorders wait for the frame's heap pass to end (PALMLINE_HEAP_PASS_WAIT)");
        }
        on
    })
}

/// Per host view heap: what each slot's buffer view reads, kept from pass to
/// pass ([`Picks`]). A heap's entry is dropped with the heap
/// ([`forget_heap`]). Without that, entries for destroyed heaps outlive them
/// for the run, and a recycled `HostHeap` address would reuse stale passes,
/// slots, spans and copies — the stale state is the worse half of the bug.
pub(super) static HEAP_PICKS: std::sync::Mutex<Option<std::collections::HashMap<usize, Picks>>> =
    std::sync::Mutex::new(None);

/// Drops the per-heap buffer-view cache when a title descriptor heap's
/// `HostHeap` is destroyed (`crate::descriptor::Heap::drop`).
pub(crate) fn forget_heap(host: &crate::descriptor::host::HostHeap) {
    forget_heap_at(std::ptr::from_ref(host) as usize);
}

/// [`forget_heap`] by the address `heap_buffers` keys `Picks` by.
pub(super) fn forget_heap_at(host_ptr: usize) {
    // Take the entry out under the lock and drop it after: a large view
    // heap's `Picks` holds tens of thousands of entries and `Arc<Shadow>`s,
    // and every recording thread passes through this mutex.
    let gone = HEAP_PICKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|kept| kept.remove(&host_ptr));
    drop(gone);
}

impl Picks {
    fn resolve(
        &mut self,
        _host: &crate::descriptor::host::HostHeap,
        index: u32,
        installed: crate::descriptor::host::BufferPick,
    ) -> Option<Picked> {
        let ranges = installed.watch?;
        let watch = ranges.watch;
        if installed.retry {
            self.retry.push(index);
        }
        // A failed loose lookup has no Shadow to ask. Keep watching the
        // possible window until a successful lookup proves it registered.
        let window = installed.shadow.as_ref().is_none_or(|s| s.window());
        let copy = installed.shadow.and_then(|shadow| {
            let (address, len) = ranges.checked_read(|address| shadow.offset_in(address))?;
            Some((shadow, address, address + len))
        });
        #[cfg(feature = "diagnostics")]
        if let Some((shadow, _, _)) = &copy
            && _host.shows(index, &shadow.buffer) == Some(false)
        {
            HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
        }
        Some(Picked { window, copy, watch, entry: installed.entry })
    }
}

impl<T> Picks<T> {
    /// An untouched placed view over GPU-owned memory keeps its watch for the next
    /// change or release, but no copy for the heap pass to refresh.
    fn defer_taken(
        &mut self,
        slot: u32,
        written: bool,
        touches_taken: impl FnOnce(u64, u64) -> bool,
        has_registered: impl FnOnce(u64, u64) -> bool,
        live_table_placed: impl FnOnce() -> bool,
    ) -> bool {
        // A written slot is looked at whatever was kept of it.
        if written {
            return false;
        }
        let Some(pick) = self.slots.get(&slot) else { return false };
        let (from, to) = pick.watch;
        if !should_skip_stale_taken_slot(written, pick.watch, || touches_taken(from, to), || has_registered(from, to)) {
            return false;
        }
        // Large placed addresses can require a table entry. An ended entry or a
        // resource-backed view must still go through the ordinary mirror path.
        if pick.entry.is_some() && !live_table_placed() {
            return false;
        }
        if pick.copy.is_some() {
            self.update(slot, Some(Picked { window: pick.window, copy: None, watch: pick.watch, entry: pick.entry }));
        }
        true
    }

    /// Adds to `slots` those whose watch meets `changes`: the cost follows the
    /// changes and the watches near them, not the watches there are.
    fn name_changed(&self, slots: &mut Vec<u32>, changes: crate::descriptor::stage::Changes) {
        if changes.ranges.is_empty() {
            return;
        }
        self.by_watch.named(slots, &JoinedChanges::new(changes));
    }

    pub(super) fn take(&mut self, slot: u32) -> Option<Picked<T>> {
        let was = self.slots.remove(&slot)?;
        if let Some(entry) = was.entry {
            self.by_entry.remove(&(entry, slot));
        }
        if let Some(copy) = &was.copy {
            if leave_span(&mut self.spans, copy) {
                self.published = None;
            }
            self.views -= 1;
        }
        self.by_watch.of(was.window).remove(was.watch, slot);
        Some(was)
    }

    pub(super) fn put(&mut self, slot: u32, picked: Picked<T>) {
        if let Some(entry) = picked.entry {
            self.by_entry.insert((entry, slot));
        }
        if let Some(copy) = &picked.copy {
            if join_span(&mut self.spans, copy) {
                self.published = None;
            }
            self.views += 1;
        }
        self.by_watch.of(picked.window).insert(picked.watch, slot);
        self.slots.insert(slot, picked);
    }

    /// Updates `slot` to `now`. Only the indexes of what changed of the slot
    /// are touched: none when nothing did, and a slot whose copy alone is
    /// another keeps its places by entry and by watch.
    pub(super) fn update(&mut self, slot: u32, now: Option<Picked<T>>) {
        let Some(now) = now else {
            self.take(slot);
            return;
        };
        let Self { slots, by_entry, by_watch, spans, views, published, .. } = self;
        let Some(was) = slots.get_mut(&slot) else {
            self.put(slot, now);
            return;
        };
        if was.same(&now) {
            return;
        }
        if was.entry != now.entry {
            if let Some(entry) = was.entry {
                by_entry.remove(&(entry, slot));
            }
            if let Some(entry) = now.entry {
                by_entry.insert((entry, slot));
            }
        }
        if (was.watch, was.window) != (now.watch, now.window) {
            by_watch.of(was.window).remove(was.watch, slot);
            by_watch.of(now.window).insert(now.watch, slot);
        }
        let mut moved = false;
        match (&was.copy, &now.copy) {
            (Some(a), Some(b)) if std::sync::Arc::ptr_eq(&a.0, &b.0) => {
                if (a.1, a.2) != (b.1, b.2)
                    && let Some(span) = spans.get_mut(&(std::sync::Arc::as_ptr(&a.0) as usize))
                {
                    let before = span.covers();
                    span.add(b.1, b.2);
                    span.remove(a.1, a.2);
                    moved = span.covers() != before;
                }
            }
            (before, after) => {
                if let Some(copy) = before {
                    moved |= leave_span(spans, copy);
                    *views -= 1;
                }
                if let Some(copy) = after {
                    moved |= join_span(spans, copy);
                    *views += 1;
                }
            }
        }
        if moved {
            *published = None;
        }
        *was = now;
    }

    /// [`Picks::published`]: `(copy, lowest beginning, highest end)` for
    /// every copy in `spans`, made again only when a span was added, went or
    /// changed its outer bounds.
    pub(super) fn published_spans(&mut self) -> std::sync::Arc<[(std::sync::Arc<T>, u64, u64)]> {
        let snapshot = self.published.get_or_insert_with(|| {
            let built: Vec<_> =
                self.spans.values().map(|span| (span.shadow.clone(), span.min_from, span.max_to)).collect();
            std::sync::Arc::from(built)
        });
        snapshot.clone()
    }

    /// What a look at a slot no event named found changed, as an index of
    /// [`HEAP_SWEEP_FOUND`]: `before` and `now` what was kept of the slot
    /// and what is, `alive` whether its record names a view now.
    #[cfg(feature = "diagnostics")]
    fn unheard(before: Option<&Picked<T>>, alive: bool, now: Option<&Picked<T>>) -> Option<usize> {
        let had = before.and_then(|p| p.copy.as_ref());
        let has = now.and_then(|p| p.copy.as_ref());
        match (had, has) {
            (_, None) if before.is_some() && !alive => Some(0),
            (Some(_), None) => Some(1),
            (None, Some(_)) => Some(2),
            (Some(a), Some(b)) if !std::sync::Arc::ptr_eq(&a.0, &b.0) => Some(3),
            (Some(a), Some(b)) if (a.1, a.2) != (b.1, b.2) => Some(4),
            _ => None,
        }
    }
}

/// `ranges` in order, those that meet joined.
fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut write = 0;
    for read in 0..ranges.len() {
        let (start, end) = ranges[read];
        if write > 0 && start <= ranges[write - 1].1 {
            ranges[write - 1].1 = ranges[write - 1].1.max(end);
        } else {
            ranges[write] = (start, end);
            write += 1;
        }
    }
    ranges.truncate(write);
    ranges
}

/// Returns true when a heap-pass slot was NOT written since the last pass,
/// its previously watched range `[watch.0, watch.1)` now overlaps a GPU-owned
/// (`taken`) buffer (e.g. a newly sized UAV buffer after a renderer reset,
/// #3064), and no registered buffer covers that range. Skipping `host.mirror`
/// and `buffer_copy_watched` for such untouched pre-reset slots avoids
/// creating/refreshing stale 4 MiB loose windows over GPU-owned memory; if the
/// title writes the slot again (`was_written == true`), it mirrors normally.
fn should_skip_stale_taken_slot(
    was_written: bool,
    watch: (u64, u64),
    touches_taken: impl FnOnce() -> bool,
    has_registered: impl FnOnce() -> bool,
) -> bool {
    if was_written || watch.1 <= watch.0 {
        return false;
    }
    touches_taken() && !has_registered()
}

#[cfg(test)]
mod joined_in_place_tests {
    use super::joined;

    #[test]
    fn joins_overlapping_adjacent_and_nested_ranges_in_place() {
        let mut ranges = Vec::with_capacity(16);
        ranges.extend([
            (20, 30),
            (10, 20),
            (12, 15),
            (35, 40),
            (35, 38),
            (50, 60),
        ]);
        let capacity = ranges.capacity();

        let joined = joined(ranges);

        assert_eq!(joined, [(10, 30), (35, 40), (50, 60)]);
        assert_eq!(joined.capacity(), capacity);
    }

    #[test]
    fn joins_empty_ranges_without_allocating() {
        let ranges = Vec::new();
        let joined = joined(ranges);
        assert!(joined.is_empty());
    }
}

/// Whether one of the ranges of [`joined`] meets `[start, end)`.
pub(super) fn meets(joined: &[(u64, u64)], (start, end): (u64, u64)) -> bool {
    // The first that ends past `start`: they are apart, so in order by
    // their ends too.
    let k = joined.partition_point(|r| r.1 <= start);
    joined.get(k).is_some_and(|r| r.0 < end)
}

impl State {
    /// `PALMLINE_FAST_HEAP_TABLES=0` disables the early `(list.id(), heaps)` cache
    /// check in `heap_buffers` and `view_shifts` (default: on).
    #[inline]
    fn fast_heap_tables() -> bool {
        crate::perf_flags::fast_heap_tables()
    }

    /// For a shader that reads buffers through descriptors from tables or
    /// the view heap: the GPU address of the bound view heap's table of raw
    /// view shifts by host slot (`palmline_shader::emit::SLOT_SHIFTS`), held
    /// by `list`.
    pub(super) fn view_shifts(&mut self, list: &HostList) -> Option<u64> {
        let id = list.id();
        if Self::fast_heap_tables()
            && self.heap_tables[1].0 == id
            && self.heap_tables[1].1 == self.heaps
            && self.heap_tables[1].2 != 0
        {
            return Some(self.heap_tables[1].2);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.shifts_gpu()?;
        let asked = (id, self.heaps, gpu);
        if self.heap_tables[1] == asked {
            return Some(gpu);
        }
        self.heap_tables[1] = asked;
        // The list may outlive the title's heap object, which owns the table.
        if let Some(buffer) = host.shifts_buffer()
            && list.first_use(buffer.as_raw() as usize)
        {
            list.keep(buffer);
        }
        Some(gpu)
    }

    /// Binds the buffer of zeros of a view heap's tables
    /// (`crate::shadow::heap_table_zeros`) as the root SRV at `param`, for a
    /// shader that reads buffers through a view heap when none is set: every
    /// stride and shift reads 0 (no buffer). False if there is nothing to
    /// bind.
    pub(crate) fn bind_heap_table_zeros(&mut self, list: &HostList, param: u32, compute: bool) -> bool {
        let Some(gpu) = crate::shadow::heap_table_zeros() else {
            return false;
        };
        // SAFETY: an open list; the buffer of zeros lives as long as the process.
        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
        true
    }

    /// For a shader that picks buffers from the view heap by an index it
    /// computes (SM 6.6 dynamic resources): the GPU address of the heap's
    /// table of element strides, with every buffer view of the heap given
    /// its host slot and its memory brought up to date when `list` is
    /// submitted. Tables tell us which views a draw reads; nothing tells
    /// us which of the heap's a computed index names, so all of them are
    /// made ready, once per list.
    /// shortcut: the buffers are read, not written: what such a shader
    /// writes through a picked unordered access view stays in the host
    /// copy. A list refreshes them where it first runs such a shader;
    /// title writes recorded later in the same list are not seen.
    pub(super) fn heap_buffers(&mut self, list: &HostList) -> Option<u64> {
        let _zone = palmline_tracy::zone_fine!("draw: heap buffer views pass");
        let id = list.id();
        if Self::fast_heap_tables()
            && self.heap_tables[0].0 == id
            && self.heap_tables[0].1 == self.heaps
            && self.heap_tables[0].2 != 0
        {
            return Some(self.heap_tables[0].2);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        let asked = (id, self.heaps, gpu);
        if self.heap_tables[0] == asked {
            return Some(gpu);
        }
        self.heap_tables[0] = asked;
        let first = host.hold_buffers(list);
        // The sweep is once per list, but every bound table must live until
        // execution, including a second heap bound after the first sweep.
        if let Some(buffer) = host.strides_buffer() {
            list.keep(buffer);
        }
        // One key per list, as textures have: no title resource is there.
        const ONCE: usize = usize::MAX - 0x5e;
        let Some(buffers) = first else { return Some(gpu) };
        if !list.first_use(ONCE) {
            return Some(gpu);
        }
        // The pass itself once per frame: per list it ran up to 51 times a
        // frame over 81,000 views and 4,100 host copies, 18 s of every
        // frame.
        // shortcut: what the title writes into such buffers between lists
        // of one frame is seen a frame late.
        static CLAIMED: AtomicU64 = AtomicU64::new(0);
        static COMPLETED: AtomicU64 = AtomicU64::new(0);
        // One pass at a time through the refresh, so a later frame's cannot
        // overtake an earlier frame's copies (larp #4178); the frame is
        // claimed before it ([`HeapPass`]).
        static WHOLE_PASS: Mutex<()> = Mutex::new(());
        let frame = crate::frame::current();
        let Some(pass) = HeapPass::begin(&CLAIMED, &COMPLETED, &WHOLE_PASS, frame, heap_pass_wait()) else {
            return Some(gpu);
        };
        let started = std::time::Instant::now();
        // Diagnostics: the pass is a phase of its own (`crate::vmcalls`).
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::HeapPass);
        let setup_zone = palmline_tracy::zone_fine!("draw: heap buffer views, slots named");
        // Per host heap: what each slot's buffer view reads, kept from pass
        // to pass ([`Picks`]; to look at all 83,000 slots takes 0.1 s at
        // best). A pass looks again at the slots something named since the
        // last one: the title wrote the slot (`HostHeap::buffer_changes`),
        // a release ended its view (`descriptor::ended_in`), or the host
        // copies of its memory changed (`descriptor::stage::changes_in`).
        // At a heap's first pass, and after more releases or changes than
        // their logs keep, it looks at all of them.
        let mut kept = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = kept
            .get_or_insert_with(Default::default)
            .entry(std::ptr::from_ref(host) as usize)
            .or_default();
        // The counts before anything is resolved: what this pass finds
        // shows every change and release up to them, and a later one names
        // its slots at the next pass.
        let seq = crate::descriptor::stage::seq();
        let ended = crate::descriptor::ended_count();
        let changes = crate::descriptor::stage::changes_in(picks.seq, seq);
        let entries = crate::descriptor::ended_in(picks.ended, ended);
        let mut slots = host.buffer_changes();
        let mut written_slots = slots.clone();
        written_slots.sort_unstable();
        written_slots.dedup();
        let written = slots.len();
        slots.append(&mut picks.retry);
        let mut why = [0u64; 5];
        let all = match (picks.passes, changes, entries) {
            (1.., Some(changes), Some(entries)) => {
                let before_releases = slots.len();
                for entry in entries {
                    slots.extend(picks.by_entry.range((entry, 0)..=(entry, u32::MAX)).map(|&(_, slot)| slot));
                }
                let released = slots.len();
                picks.name_changed(&mut slots, changes);
                why[0] = written as u64;
                why[1] = (released - before_releases) as u64;
                why[2] = (slots.len() - released) as u64;
                false
            }
            _ => {
                slots.extend(host.buffer_slots());
                slots.extend(picks.slots.keys().copied());
                true
            }
        };
        slots.sort_unstable();
        slots.dedup();
        if all {
            why[3] = slots.len() as u64;
        }
        picks.seq = seq;
        picks.ended = ended;
        picks.passes += 1;
        // In a diagnostics build, the sweep: a share of the heap's buffer
        // slots at every pass, named or not, so that each is looked at once
        // in `SWEEP_PASSES` passes. It checks the events above: a slot it
        // finds changed that none of them named is counted and said
        // (`HEAP_SWEEP_FOUND`), and brought up to date as a named one is.
        // (One run: none found in 45 reports, 16,000 slots swept a frame.)
        // Without it a slot is looked at when an event names it, and at no
        // other time.
        #[cfg(feature = "diagnostics")]
        let named = slots.len();
        #[cfg(feature = "diagnostics")]
        if !all {
            let share = host.buffer_slot_count().div_ceil(SWEEP_PASSES);
            let swept = host.buffer_slots_from(picks.cursor, share);
            picks.cursor = match swept.last() {
                Some(&last) if swept.len() == share => last.saturating_add(1),
                _ => 0,
            };
            for slot in swept {
                if slots[..named].binary_search(&slot).is_err() {
                    slots.push(slot);
                }
            }
            why[4] = (slots.len() - named) as u64;
        }
        for (count, n) in HEAP_PASS_WHY.iter().zip(why) {
            count.fetch_add(n, Ordering::Relaxed);
        }
        drop(setup_zone);
        let slots_zone = palmline_tracy::zone_fine!("draw: heap buffer views, slots looked at");
        // Whether the device was there before the pass: a view that removes
        // it is named below.
        static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
        // Many slots the title wrote (a burst of views): made ahead on
        // helper threads and this one, so the loop below finds them made
        // instead of making each in turn under the pass's lock
        // (`crate::heappass`). Only those the loop makes as they are:
        // written ones (never deferred, `Picks::defer_taken`) that no hold
        // keeps.
        if alive && written_slots.len() >= crate::heappass::MIN_SLOTS {
            let ahead: Vec<u32> = written_slots.iter().copied().filter(|&i| !host.buffer_slot_held(i)).collect();
            crate::heappass::premake(heap, host, &ahead);
        }
        for (n, &index) in slots.iter().enumerate() {
            // A buffer view slot the title freed keeps what it reads until
            // the title's pool has it back (`HostHeap::buffer_slot_freeing`),
            // for lists in flight that pick it: so does its entry here, and
            // the slot is looked at when the hold ends, which names it.
            if host.buffer_slot_held(index) {
                continue;
            }
            // For a slot of the sweep's share: whether the title wrote it
            // since the pass began, and the counts now. Taken before the
            // look, which may make a copy itself.
            #[cfg(feature = "diagnostics")]
            let swept = (n >= named)
                .then(|| (host.buffer_changed(index), crate::descriptor::stage::seq(), crate::descriptor::ended_count()));
            let handle = heap.handle(index);
            let was_written = written_slots.binary_search(&index).is_ok();
            if picks.defer_taken(
                index,
                was_written,
                |from, to| crate::regions::touches_taken(from as usize, (to - from) as usize),
                |from, to| crate::shadow::keep_mirror(from, to - from),
                || {
                    matches!(
                        handle.and_then(crate::descriptor::view),
                        Some(crate::descriptor::View::Placed(_, resource, _)) if resource[0] == 1
                    )
                },
            ) {
                continue;
            }
            let (view, installed) = handle.map(|h| buffers.pick_buffer(index, h)).unwrap_or_default();
            if installed.held {
                // A free raced the pre-check. Returning the slot names it again.
                continue;
            }
            let now = match &view {
                Some(_) => {
                    // Every 64 views while the device lives (a cheap query).
                    if alive
                        && n % 64 == 63
                        && let Some(why) = crate::descriptor::host::device_removed()
                    {
                        alive = false;
                        GONE.store(true, Ordering::Relaxed);
                        let last: Vec<String> = slots[n - 63..=n]
                            .iter()
                            .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                            .map(|s| s.chars().take(200).collect())
                            .collect();
                        tracing::error!(why, slot = index, "host device: removed while buffer views of the heap were made; one of: {last:#?}");
                        crate::host::log_removal_context();
                    }
                    picks.resolve(host, index, installed)
                }
                _ => None,
            };
            #[cfg(feature = "diagnostics")]
            if let Some((written, seq_then, ended_then)) = swept
                && let before = picks.slots.get(&index)
                && let Some(what) = Picks::unheard(before, view.is_some(), now.as_ref())
                && !written
            {
                // Named since the pass began, for the next pass: by a
                // change of the copies of its memory, or by a release that
                // ended its view. (A log that lost some counts as naming.)
                let changed = crate::descriptor::stage::changes_in(seq, seq_then).is_none_or(|told| {
                    let told = JoinedChanges::new(told);
                    [before, now.as_ref()].into_iter().flatten().any(|p| told.names(p.watch, p.window))
                });
                let released = crate::descriptor::ended_in(ended, ended_then).is_none_or(|gone| {
                    before.and_then(|p| p.entry).is_some_and(|entry| gone.contains(&entry))
                });
                if !changed && !released {
                    HEAP_SWEEP_FOUND[what].fetch_add(1, Ordering::Relaxed);
                    static SAID: AtomicU64 = AtomicU64::new(0);
                    if SAID.fetch_add(1, Ordering::Relaxed) < 32 {
                        const WHAT: [&str; 5] = [
                            "its view had ended",
                            "its memory has no copy any more",
                            "its memory has a copy where it had none",
                            "its memory has another copy",
                            "its view reads another range of the same copy",
                        ];
                        let text: String =
                            view.as_ref().map(|v| format!("{v:?}")).unwrap_or_default().chars().take(200).collect();
                        tracing::warn!(
                            slot = index,
                            found = WHAT[what],
                            watched = ?before.map(|p| format!("{:#x}..{:#x}", p.watch.0, p.watch.1)),
                            entry = ?before.and_then(|p| p.entry),
                            view = %text,
                            "buffer views picked by index: the sweep found a slot changed that no event had named (the \
                             first 32 are said)"
                        );
                    }
                }
            }
            picks.update(index, now);
        }
        // Per host copy, the span its picked views cover ([`Picks`]' own).
        let views = picks.views;
        let spans = picks.published_spans();
        // A refresh can leave work on the list: a heap's destruction takes
        // HEAP_PICKS apart from that work.
        drop(kept);
        drop(slots_zone);
        let refresh_zone = palmline_tracy::zone_fine!("draw: heap buffer views, copies asked to refresh");
        // Memory that is not write-watched is copied whole by every refresh,
        // and refreshed every frame so that streamed geometry is never drawn
        // from stale buffers (once only every 120 frames, the garbage ended
        // runs: the card stopped answering 14-90 frames into the opening
        // cutscene). Each copy keeps the last frame it was refreshed whole
        // for (`Shadow::whole_due`): at most once a newer frame, with no map
        // of past copies' numbers (larp #4178).
        for (shadow, from, to) in spans.iter() {
            if shadow.unwatched() && !shadow.whole_due(frame) {
                continue;
            }
            shadow.refresh(list, *from, to - from, Ask::sized(Who::HeapViews, to - from));
        }
        drop(refresh_zone);
        pass.finish();
        HEAP_PASS_VIEWS[0].fetch_add(slots.len() as u64, Ordering::Relaxed);
        HEAP_PASS_VIEWS[1].fetch_add(spans.len() as u64, Ordering::Relaxed);
        HEAP_BUFFER_PASSES.fetch_add(1, Ordering::Relaxed);
        HEAP_BUFFER_MICROS.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        // The first pass and every growth of the set by half.
        let seen = LOGGED.load(Ordering::Relaxed);
        if u64::from(views) > seen + seen / 2 {
            LOGGED.store(u64::from(views), Ordering::Relaxed);
            tracing::debug!(
                slots = slots.len(),
                views,
                copies = spans.len(),
                mb = spans.iter().map(|s| s.2 - s.1).sum::<u64>() >> 20,
                ms = started.elapsed().as_millis(),
                "buffer views picked by index: those of the heap made ready"
            );
        }
        Some(gpu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_a_heap_drops_only_that_heaps_picks() {
        let (gone, kept) = (usize::MAX - 1, usize::MAX - 2);
        {
            let mut guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
            let picks = guard.get_or_insert_with(Default::default);
            picks.insert(gone, Picks::default());
            picks.insert(kept, Picks::default());
        }

        forget_heap_at(gone);

        let guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = guard.as_ref().expect("the cache is made");
        assert!(!picks.contains_key(&gone), "the destroyed heap's picks must go");
        assert!(picks.contains_key(&kept), "another heap's picks must stay");
        drop(guard);
        forget_heap_at(kept);
    }
}

#[cfg(test)]
mod picks_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use std::sync::Mutex;

    use super::{HeapPass, Picked, Picks};

    fn snap_sorted(picks: &mut Picks<u32>) -> Vec<(u32, u64, u64)> {
        let mut out: Vec<(u32, u64, u64)> =
            picks.published_spans().iter().map(|(s, from, to)| (**s, *from, *to)).collect();
        out.sort_unstable();
        out
    }

    fn expected_from_slots(picks: &Picks<u32>) -> Vec<(u32, u64, u64)> {
        let mut by_id: std::collections::BTreeMap<u32, (u64, u64)> = Default::default();
        for picked in picks.slots.values() {
            if let Some((shadow, from, to)) = &picked.copy {
                by_id
                    .entry(**shadow)
                    .and_modify(|(min_f, max_t)| {
                        *min_f = (*min_f).min(*from);
                        *max_t = (*max_t).max(*to);
                    })
                    .or_insert((*from, *to));
            }
        }
        by_id.into_iter().map(|(id, (f, t))| (id, f, t)).collect()
    }

    #[test]
    fn picks_cached_spans_skip_rebuild_on_unchanged_and_interior_updates() {
        let mut picks = Picks::<u32>::default();
        let a = Arc::new(1u32);
        let b = Arc::new(2u32);

        picks.update(0, Some(Picked { window: false, copy: Some((a.clone(), 100, 500)), watch: (100, 500), entry: Some(10) }));
        picks.update(1, Some(Picked { window: false, copy: Some((a.clone(), 200, 400)), watch: (200, 400), entry: Some(11) }));
        picks.update(2, Some(Picked { window: false, copy: Some((b.clone(), 0, 64)), watch: (0, 64), entry: None }));

        let first = picks.published_spans();
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
        assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500), (2, 0, 64)]);

        // Identical update is a complete no-op and keeps the exact same Arc.
        picks.update(0, Some(Picked { window: false, copy: Some((a.clone(), 100, 500)), watch: (100, 500), entry: Some(10) }));
        picks.update(99, None);
        let second = picks.published_spans();
        assert!(Arc::ptr_eq(&first, &second));

        // Interior range change inside [100, 500) does not invalidate the cached snapshot.
        picks.update(1, Some(Picked { window: false, copy: Some((a.clone(), 250, 350)), watch: (250, 350), entry: Some(11) }));
        let third = picks.published_spans();
        assert!(Arc::ptr_eq(&first, &third));
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));

        // Expanding the outer bound invalidates and updates the snapshot.
        picks.update(1, Some(Picked { window: false, copy: Some((a.clone(), 50, 600)), watch: (50, 600), entry: Some(11) }));
        let fourth = picks.published_spans();
        assert!(!Arc::ptr_eq(&first, &fourth));
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
        assert_eq!(snap_sorted(&mut picks), vec![(1, 50, 600), (2, 0, 64)]);

        // Removing the outer-bound slot shrinks the span back to slot 0's [100, 500).
        picks.update(1, None);
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
        assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500), (2, 0, 64)]);

        // Removing the last slot of copy `b` removes `b` from the snapshot.
        picks.update(2, None);
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
        assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500)]);
        assert_eq!(picks.views, 1);

        // Removing the last remaining slot yields an empty snapshot.
        picks.update(0, None);
        assert_eq!(snap_sorted(&mut picks), Vec::<(u32, u64, u64)>::new());
        assert_eq!(picks.views, 0);
        assert!(picks.by_entry.is_empty());
        assert!(picks.by_watch.is_empty());
    }

    #[test]
    fn picks_cached_spans_match_recomputation_across_churn() {
        let mut picks = Picks::<u32>::default();
        let copies: Vec<Arc<u32>> = (0..8u32).map(Arc::new).collect();
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            state >> 32
        };

        for _ in 0..2_000 {
            let slot = (next() % 64) as u32;
            let op = next() % 5;
            let now = if op == 0 {
                None
            } else if op == 1 {
                Some(Picked { window: false, copy: None, watch: (0x1000, 0x2000), entry: Some(slot % 16) })
            } else {
                let c = &copies[(next() % copies.len() as u64) as usize];
                let from = (next() % 16) * 64;
                let len = ((next() % 16) + 1) * 64;
                Some(Picked {
                    window: false,
                    copy: Some((c.clone(), from, from + len)),
                    watch: (from, from + len),
                    entry: (next() % 2 == 0).then_some(slot % 16),
                })
            };
            picks.update(slot, now);
            assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
        }
    }

    /// Eight recorders of one frame at once: one runs the pass, and the
    /// other seven have gone on before it ends (larpcity/larp 7605b88).
    #[test]
    fn heap_pass_eight_thread_burst_admits_exactly_one_without_blocking_siblings() {
        use std::sync::Barrier;
        use std::sync::atomic::AtomicUsize;

        const THREADS: usize = 8;
        let claimed = Arc::new(AtomicU64::new(0));
        let completed = Arc::new(AtomicU64::new(0));
        let lock = Arc::new(Mutex::new(()));
        let start = Arc::new(Barrier::new(THREADS));
        let winners = Arc::new(AtomicUsize::new(0));
        let skipped = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let (claimed, completed, lock, start, winners, skipped) = (
                Arc::clone(&claimed),
                Arc::clone(&completed),
                Arc::clone(&lock),
                Arc::clone(&start),
                Arc::clone(&winners),
                Arc::clone(&skipped),
            );
            handles.push(std::thread::spawn(move || {
                start.wait();
                if let Some(pass) = HeapPass::begin(&claimed, &completed, &lock, 42, false) {
                    winners.fetch_add(1, Ordering::Relaxed);
                    // The lock is held until every sibling has gone on: one
                    // that waited on it would never let this loop end.
                    while skipped.load(Ordering::Acquire) < THREADS - 1 {
                        std::thread::yield_now();
                    }
                    assert_eq!(claimed.load(Ordering::Acquire), 43);
                    assert_eq!(completed.load(Ordering::Acquire), 0);
                    pass.finish();
                } else {
                    skipped.fetch_add(1, Ordering::Release);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(winners.load(Ordering::Relaxed), 1);
        assert_eq!(skipped.load(Ordering::Relaxed), THREADS - 1);
        assert_eq!(completed.load(Ordering::Acquire), 43);
    }

    /// Passes of two frames one after the other; the siblings of both go
    /// on meanwhile; an earlier frame that gets the lock after a later one
    /// ended skips.
    #[test]
    fn heap_pass_serializes_overlapping_different_frames_and_skips_stale() {
        use std::sync::atomic::AtomicBool;

        let claimed = Arc::new(AtomicU64::new(0));
        let completed = Arc::new(AtomicU64::new(0));
        let lock = Arc::new(Mutex::new(()));
        let pass10 = HeapPass::begin(&claimed, &completed, &lock, 10, false).unwrap();
        assert_eq!(claimed.load(Ordering::Acquire), 11);
        assert_eq!(completed.load(Ordering::Acquire), 0);
        let entered = Arc::new(AtomicBool::new(false));
        let t2 = {
            let (claimed, completed, lock, entered) =
                (Arc::clone(&claimed), Arc::clone(&completed), Arc::clone(&lock), Arc::clone(&entered));
            std::thread::spawn(move || {
                let pass11 = HeapPass::begin(&claimed, &completed, &lock, 11, false).unwrap();
                assert_eq!(completed.load(Ordering::Acquire), 11);
                entered.store(true, Ordering::Release);
                pass11.finish();
            })
        };
        while claimed.load(Ordering::Acquire) < 12 {
            std::thread::yield_now();
        }
        assert!(HeapPass::begin(&claimed, &completed, &lock, 10, false).is_none());
        assert!(HeapPass::begin(&claimed, &completed, &lock, 11, false).is_none());
        assert!(!entered.load(Ordering::Acquire));
        pass10.finish();
        t2.join().unwrap();
        assert!(entered.load(Ordering::Acquire));
        assert_eq!(completed.load(Ordering::Acquire), 12);

        let stale_claimed = AtomicU64::new(10);
        let stale_completed = AtomicU64::new(12);
        let stale_lock = Mutex::new(());
        assert!(HeapPass::begin(&stale_claimed, &stale_completed, &stale_lock, 10, false).is_none());
        assert_eq!(stale_completed.load(Ordering::Acquire), 12);
    }

    /// `PALMLINE_HEAP_PASS_WAIT=1`: a sibling returns only once the pass
    /// has ended (VictoryX-dev 502778c), and does not wait past its bound
    /// for a pass that never ends.
    #[test]
    fn heap_pass_wait_returns_after_the_pass_ends() {
        use std::sync::atomic::AtomicBool;

        let claimed = Arc::new(AtomicU64::new(0));
        let completed = Arc::new(AtomicU64::new(0));
        let lock = Arc::new(Mutex::new(()));
        let pass = HeapPass::begin(&claimed, &completed, &lock, 5, true).unwrap();
        let back = Arc::new(AtomicBool::new(false));
        let sibling = {
            let (claimed, completed, lock, back) =
                (Arc::clone(&claimed), Arc::clone(&completed), Arc::clone(&lock), Arc::clone(&back));
            std::thread::spawn(move || {
                assert!(HeapPass::begin(&claimed, &completed, &lock, 5, true).is_none());
                assert_eq!(completed.load(Ordering::Acquire), 6, "back only after the pass ended");
                back.store(true, Ordering::Release);
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!back.load(Ordering::Acquire));
        pass.finish();
        sibling.join().unwrap();

        // Claimed, never ended: back after the bound.
        let (c, d, l) = (AtomicU64::new(8), AtomicU64::new(0), Mutex::new(()));
        let started = std::time::Instant::now();
        assert!(HeapPass::begin(&c, &d, &l, 7, true).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    fn run_heap_pass(claimed: &AtomicU64, completed: &AtomicU64, lock: &Mutex<()>, frame: u64) -> bool {
        let Some(pass) = HeapPass::begin(claimed, completed, lock, frame, false) else { return false };
        pass.finish();
        true
    }

    #[test]
    fn heap_pass_frame_gate_rejects_out_of_order_and_duplicate_frames() {
        let (claimed, completed, lock) = (AtomicU64::new(0), AtomicU64::new(0), Mutex::new(()));
        let frames = [0u64, 0, 11, 10, 11, 12];
        let admitted: Vec<bool> = frames.iter().map(|&f| run_heap_pass(&claimed, &completed, &lock, f)).collect();
        assert_eq!(admitted, vec![true, false, true, false, false, true]);
        assert_eq!(claimed.load(Ordering::Relaxed), 13);
        assert_eq!(completed.load(Ordering::Relaxed), 13);

        assert!(run_heap_pass(&claimed, &completed, &lock, u64::MAX - 2));
        assert_eq!(completed.load(Ordering::Acquire), u64::MAX - 1);
        assert!(run_heap_pass(&claimed, &completed, &lock, u64::MAX - 1));
        assert_eq!(completed.load(Ordering::Acquire), u64::MAX);
        assert!(!run_heap_pass(&claimed, &completed, &lock, u64::MAX));
        assert!(!run_heap_pass(&claimed, &completed, &lock, 0));
    }

    #[test]
    fn heap_pass_fast_path_and_gate_agree_at_saturation() {
        let (claimed, completed, lock) = (AtomicU64::new(0), AtomicU64::new(0), Mutex::new(()));
        let fast_path = |frame: u64| claimed.load(Ordering::Acquire) >= frame.saturating_add(1);

        assert!(!fast_path(u64::MAX - 2));
        assert!(run_heap_pass(&claimed, &completed, &lock, u64::MAX - 2));
        assert!(fast_path(u64::MAX - 2));

        // Both recorders miss the fast path. By the time the earlier frame
        // tries to claim, the later frame has claimed and ended.
        assert!(!fast_path(u64::MAX - 1));
        assert!(!fast_path(u64::MAX));
        assert!(run_heap_pass(&claimed, &completed, &lock, u64::MAX));
        assert!(!run_heap_pass(&claimed, &completed, &lock, u64::MAX - 1));

        assert!(fast_path(u64::MAX - 2));
        assert!(fast_path(u64::MAX - 1));
        assert!(fast_path(u64::MAX));
    }

    #[test]
    fn picked_same_and_unheard_check_slot_fields() {
        let a1 = Arc::new(1u32);
        let a2 = Arc::new(1u32);
        let base = Picked { window: false, copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x2000), entry: Some(7) };
        let identical = Picked { window: false, copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x2000), entry: Some(7) };
        let diff_entry = Picked { window: false, copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x2000), entry: Some(8) };
        let diff_watch = Picked { window: false, copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x3000), entry: Some(7) };
        let diff_arc = Picked { window: false, copy: Some((a2, 100, 200)), watch: (0x1000, 0x2000), entry: Some(7) };
        let diff_range = Picked { window: false, copy: Some((a1.clone(), 100, 256)), watch: (0x1000, 0x2000), entry: Some(7) };
        let no_copy = Picked { window: false, copy: None, watch: (0x1000, 0x2000), entry: Some(7) };

        assert!(base.same(&identical));
        assert!(!base.same(&diff_entry));
        assert!(!base.same(&diff_watch));
        assert!(!base.same(&diff_arc));
        assert!(!base.same(&diff_range));
        assert!(!base.same(&no_copy));

        let mut picks = Picks::<u32>::default();
        picks.update(3, Some(base));

        #[cfg(feature = "diagnostics")]
        {
            assert_eq!(Picks::unheard(picks.slots.get(&3), true, Some(&identical)), None);
            assert_eq!(Picks::unheard(picks.slots.get(&3), true, Some(&diff_arc)), Some(3));
            assert_eq!(Picks::unheard(picks.slots.get(&3), true, Some(&diff_range)), Some(4));
            assert_eq!(Picks::unheard(picks.slots.get(&3), true, Some(&no_copy)), Some(1));
            assert_eq!(Picks::unheard(picks.slots.get(&3), false, None), Some(0));
            assert_eq!(Picks::unheard(None, true, Some(&identical)), Some(2));
        }

        let snap = picks.published_spans();
        picks.update(3, Some(identical));
        assert!(Arc::ptr_eq(&snap, &picks.published_spans()));
        picks.update(3, Some(diff_entry));
        assert!(!picks.by_entry.contains(&(7, 3)));
        assert!(picks.by_entry.contains(&(8, 3)));
        let snap = picks.published_spans();
        picks.update(3, Some(diff_range));
        assert!(!Arc::ptr_eq(&snap, &picks.published_spans()));
    }

    fn watching(watch: (u64, u64), window: bool) -> Option<Picked<u32>> {
        Some(Picked { window, copy: None, watch, entry: None })
    }

    /// The slots a pass names, in order; a slot named twice stays twice.
    fn named(picks: &Picks<u32>, ranges: &[(u64, u64)], taken: &[(u64, u64)]) -> Vec<u32> {
        let mut slots = Vec::new();
        let changes = crate::descriptor::stage::Changes { ranges: ranges.to_vec(), taken: taken.to_vec() };
        picks.name_changed(&mut slots, changes);
        slots.sort_unstable();
        slots
    }

    /// Watches no change of the test meets, of the sizes the test's watches
    /// have, in so many blocks that a change is looked up and not every watch
    /// looked at. Slots from `DECOY` on.
    fn add_decoys(picks: &mut Picks<u32>, sizes: &[u64], window: bool) {
        for i in 0..1_024u32 {
            let start = DECOYS_AT + u64::from(i) * 0x1_0000;
            picks.update(DECOY + i, watching((start, start + sizes[i as usize % sizes.len()]), window));
        }
    }
    const DECOY: u32 = 100_000;
    const DECOYS_AT: u64 = 1 << 40;

    #[test]
    fn name_changed_names_overlaps_and_neither_neighbours_nor_decoys() {
        let mut picks = Picks::<u32>::default();
        add_decoys(&mut picks, &[0x100, 0x1000, 0x10_0000], false);
        for (slot, watch) in [
            (1, (0x1000, 0x2000)),
            (2, (0x1000, 0x2000)),
            (3, (0x2000, 0x3000)),
            (4, (0x1f00, 0x2000)),
            (5, (0x0, 0x10_0000)),
            (6, (0x20_0000, 0x20_0100)),
        ] {
            picks.update(slot, watching(watch, false));
        }
        // An overlap of one byte at either end, and changes that only touch.
        assert_eq!(named(&picks, &[(0x1fff, 0x2000)], &[]), [1, 2, 4, 5]);
        assert_eq!(named(&picks, &[(0x2000, 0x2001)], &[]), [3, 5]);
        assert_eq!(named(&picks, &[(0x3000, 0x4000)], &[]), [5]);
        assert_eq!(named(&picks, &[(0x10_0000, 0x20_0000)], &[]), [0u32; 0]);
        // Inside a watch, around several, and two that meet the same watch.
        assert_eq!(named(&picks, &[(0x1800, 0x1801)], &[]), [1, 2, 5]);
        assert_eq!(named(&picks, &[(0x0, 0x20_0001)], &[]), [1, 2, 3, 4, 5, 6]);
        assert_eq!(named(&picks, &[(0x2800, 0x2900), (0x1000, 0x1100)], &[]), [1, 2, 3, 5]);
        // A decoy answers for itself, so the lookups above did not pass by
        // finding nothing there.
        assert_eq!(named(&picks, &[(DECOYS_AT, DECOYS_AT + 1)], &[]), [DECOY]);
        assert_eq!(named(&picks, &[], &[]), [0u32; 0]);
    }

    #[test]
    fn name_changed_follows_a_slot_to_its_new_watch() {
        let mut picks = Picks::<u32>::default();
        let (old, new) = ((0x1000, 0x2000), (0x8000, 0xc000));
        picks.update(1, watching(old, false));
        picks.update(2, watching(old, false));
        assert_eq!(named(&picks, &[old], &[]), [1, 2]);
        picks.update(1, watching(new, false));
        assert_eq!(named(&picks, &[old], &[]), [2]);
        assert_eq!(named(&picks, &[new], &[]), [1]);
        // The same range, now as a window: a take beside it names it.
        let beside = (0x10_0000, 0x10_0001);
        assert_eq!(named(&picks, &[beside], &[beside]), [0u32; 0]);
        picks.update(1, watching(new, true));
        assert_eq!(named(&picks, &[beside], &[beside]), [1]);
        assert_eq!(named(&picks, &[new], &[]), [1]);
        picks.update(1, None);
        picks.update(2, None);
        assert_eq!(named(&picks, &[old, new, beside], &[beside]), [0u32; 0]);
        assert!(picks.by_watch.is_empty());
    }

    #[test]
    fn name_changed_reaches_both_ends_of_the_address_space() {
        for decoys in [false, true] {
            let mut picks = Picks::<u32>::default();
            if decoys {
                add_decoys(&mut picks, &[1, 0x10], false);
                add_decoys(&mut picks, &[1, 0x10], true);
            }
            picks.update(1, watching((0, 0x10), false));
            picks.update(2, watching((u64::MAX - 0x10, u64::MAX), false));
            picks.update(3, watching((u64::MAX - 1, u64::MAX), false));
            picks.update(4, watching((0, u64::MAX), false));
            picks.update(5, watching((u64::MAX - 0x10, u64::MAX), true));
            // What a view whose end saturates at its own start watches.
            picks.update(6, watching((u64::MAX, u64::MAX), true));
            assert_eq!(named(&picks, &[(0, 1)], &[]), [1, 4]);
            assert_eq!(named(&picks, &[(u64::MAX - 1, u64::MAX)], &[]), [2, 3, 4, 5]);
            assert_eq!(named(&picks, &[(u64::MAX - 0x20, u64::MAX - 0x10)], &[]), [4]);
            // A take elsewhere in the last window names the window alone.
            let take = (u64::MAX - 0x1000, u64::MAX - 0xfff);
            assert_eq!(named(&picks, &[take], &[take]), [4, 5, 6]);
        }
    }

    #[test]
    fn several_takes_around_one_window_name_its_slot_once() {
        const MIB: u64 = 1 << 20;
        let mut picks = Picks::<u32>::default();
        add_decoys(&mut picks, &[0x1000], true);
        // In the window 4..8 MiB, over the edge at 8 MiB, and in the next.
        picks.update(1, watching((5 * MIB, 5 * MIB + 0x1000), true));
        picks.update(2, watching((8 * MIB - 0x800, 8 * MIB + 0x800), true));
        picks.update(3, watching((13 * MIB, 13 * MIB + 0x1000), true));
        picks.update(4, watching((5 * MIB, 5 * MIB + 0x1000), false));
        let takes = [(4 * MIB, 4 * MIB + 1), (6 * MIB, 6 * MIB + 1), (9 * MIB, 9 * MIB + 1)];
        assert_eq!(named(&picks, &takes, &takes), [1, 2]);
        // Named by a write to its own bytes as well: still once.
        let write = (5 * MIB, 5 * MIB + 1);
        assert_eq!(named(&picks, &[takes[0], write, takes[1]], &takes[..2]), [1, 2, 4]);
        // The bytes that end one window and begin the next.
        assert_eq!(named(&picks, &[(4 * MIB - 1, 4 * MIB)], &[(4 * MIB - 1, 4 * MIB)]), [0u32; 0]);
        assert_eq!(named(&picks, &[(12 * MIB, 12 * MIB + 1)], &[(12 * MIB, 12 * MIB + 1)]), [3]);
    }

    /// Against the contract spelled out per watch: a change shares a byte
    /// with it, or, for a window, a take shares one with the 4 MiB blocks it
    /// lies in. Few and many changes, so that both the lookups and the walk
    /// over a whole level are met.
    #[test]
    fn name_changed_agrees_with_a_look_at_every_watch_across_churn() {
        const BLOCK: u64 = 4 << 20;
        let mut state: u64 = 0x0dd0_5eed_1234_5678;
        let mut next = |below: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 32) % below
        };
        let meet = |a: (u64, u64), b: (u64, u64)| a.0 < b.1 && b.0 < a.1;
        let mut picks = Picks::<u32>::default();
        let (mut hits, mut taken_hits) = (0, 0);
        for round in 0..200 {
            for _ in 0..200 {
                let slot = next(4_000) as u32;
                let now = if next(8) == 0 {
                    None
                } else {
                    let start = next(1 << 22) * 0x100;
                    let len = (next(0x100) + 1) << next(14);
                    watching((start, start + len), next(3) == 0)
                };
                picks.update(slot, now);
            }
            let count = if round % 4 == 0 { 400 } else { 1 + next(4) };
            let mut ranges = Vec::new();
            let mut taken = Vec::new();
            for _ in 0..count {
                let start = next(1 << 22) * 0x100;
                let range = (start, start + ((next(0x100) + 1) << next(10)));
                ranges.push(range);
                if next(4) == 0 {
                    taken.push(range);
                }
            }
            let mut expected = Vec::new();
            for (&slot, pick) in &picks.slots {
                let (start, end) = pick.watch;
                let blocks = (start / BLOCK * BLOCK, end.div_ceil(BLOCK) * BLOCK);
                let written = ranges.iter().any(|&r| meet(r, pick.watch));
                let beside = pick.window && taken.iter().any(|&r| meet(r, blocks));
                hits += u32::from(written);
                taken_hits += u32::from(beside && !written);
                if written || beside {
                    expected.push(slot);
                }
            }
            expected.sort_unstable();
            assert_eq!(named(&picks, &ranges, &taken), expected, "round {round}: {count} changes");
        }
        assert!(hits > 0 && taken_hits > 0, "the changes met nothing: {hits} written, {taken_hits} beside a take");
    }

    /// What every index of `picks` holds, in order.
    type Held = (
        Vec<(u32, u32)>,
        [Vec<(u64, u64, u32)>; 2],
        std::collections::BTreeMap<u32, (Vec<(u64, u32)>, Vec<(u64, u32)>, u64, u64)>,
        u32,
    );

    fn held(picks: &Picks<u32>) -> Held {
        let watches = [&picks.by_watch.exact, &picks.by_watch.windows].map(|by_size| {
            let mut all: Vec<_> = by_size.0.iter().flat_map(|blocks| blocks.values().flatten()).copied().collect();
            all.sort_unstable();
            all
        });
        let ends = |ends: &std::collections::BTreeMap<u64, u32>| ends.iter().map(|(&at, &n)| (at, n)).collect();
        let spans = picks
            .spans
            .values()
            .map(|span| (*span.shadow, (ends(&span.from), ends(&span.to), span.min_from, span.max_to)))
            .collect();
        (picks.by_entry.iter().copied().collect(), watches, spans, picks.views)
    }

    /// What the indexes must hold, worked out from the slots alone.
    fn held_by_slots(picks: &Picks<u32>) -> Held {
        let mut by_entry = Vec::new();
        let mut watches = [Vec::new(), Vec::new()];
        let mut reads: std::collections::BTreeMap<u32, [Vec<u64>; 2]> = Default::default();
        let mut views = 0;
        for (&slot, pick) in &picks.slots {
            by_entry.extend(pick.entry.map(|entry| (entry, slot)));
            watches[usize::from(pick.window)].push((pick.watch.0, pick.watch.1, slot));
            if let Some((shadow, from, to)) = &pick.copy {
                let [froms, tos] = reads.entry(**shadow).or_default();
                froms.push(*from);
                tos.push(*to);
                views += 1;
            }
        }
        by_entry.sort_unstable();
        watches.iter_mut().for_each(|all| all.sort_unstable());
        let counted = |mut ends: Vec<u64>| {
            ends.sort_unstable();
            ends.chunk_by(|a, b| a == b).map(|same| (same[0], same.len() as u32)).collect::<Vec<_>>()
        };
        let spans = reads
            .into_iter()
            .map(|(copy, [froms, tos])| {
                let (first, last) = (*froms.iter().min().unwrap(), *tos.iter().max().unwrap());
                (copy, (counted(froms), counted(tos), first, last))
            })
            .collect();
        (by_entry, watches, spans, views)
    }

    #[test]
    fn update_with_the_same_pick_leaves_every_index_and_the_snapshot_alone() {
        let mut picks = Picks::<u32>::default();
        let (a, b) = (Arc::new(1), Arc::new(2));
        let pick = |copy: &Arc<u32>| Picked {
            window: true,
            copy: Some((copy.clone(), 0x1000, 0x1800)),
            watch: (0x1000, 0x2000),
            entry: Some(9),
        };
        picks.update(3, Some(pick(&a)));
        picks.update(4, Some(Picked { window: false, copy: None, watch: (0x1000, 0x2000), entry: Some(9) }));
        let (before, snapshot, owners) = (held(&picks), picks.published_spans(), Arc::strong_count(&a));
        picks.update(3, Some(pick(&a)));
        assert_eq!(held(&picks), before);
        assert!(Arc::ptr_eq(&snapshot, &picks.published_spans()));
        assert_eq!(Arc::strong_count(&a), owners, "the pick offered again must not be kept as well");
        // The control: the same pick of another copy is a change.
        picks.update(3, Some(pick(&b)));
        assert_ne!(held(&picks), before);
        assert_eq!(*picks.published_spans()[0].0, 2);
    }

    #[test]
    fn update_lets_go_of_what_the_slot_showed_before() {
        let mut picks = Picks::<u32>::default();
        let old = Arc::new(1);
        let gone = Arc::downgrade(&old);
        let (old_watch, new_watch) = ((0x1000, 0x2000), (0x9000, 0xa000));
        picks.update(3, Some(Picked { window: true, copy: Some((old, 0x1000, 0x1100)), watch: old_watch, entry: Some(5) }));
        let _ = picks.published_spans();

        // Another copy of the same memory for the same record: the slot keeps
        // its places by entry and watch, and the copy before goes at once.
        let new = Arc::new(2);
        picks.update(3, Some(Picked { window: true, copy: Some((new.clone(), 0x1000, 0x1100)), watch: old_watch, entry: Some(5) }));
        assert_eq!(gone.strong_count(), 0);
        assert_eq!(snap_sorted(&mut picks), [(2, 0x1000, 0x1100)]);
        assert_eq!(named(&picks, &[old_watch], &[]), [3]);
        assert!(picks.by_entry.contains(&(5, 3)));

        // Another record: nothing names the slot by the one before.
        picks.update(3, Some(Picked { window: false, copy: Some((new, 0x9000, 0x9100)), watch: new_watch, entry: Some(6) }));
        assert_eq!(named(&picks, &[old_watch], &[]), [0u32; 0]);
        assert_eq!(named(&picks, &[new_watch], &[]), [3]);
        assert!(picks.by_entry.iter().eq([&(6, 3)]));
        assert_eq!(snap_sorted(&mut picks), [(2, 0x9000, 0x9100)]);
        assert_eq!(picks.views, 1);
    }

    /// Any part of a pick changed alone or with others leaves the indexes
    /// holding what the slots say.
    #[test]
    fn update_keeps_every_index_to_what_the_slots_hold_across_partial_changes() {
        let copies: Vec<Arc<u32>> = (0..6u32).map(Arc::new).collect();
        let mut state: u64 = 0xfeed_beef_0bad_cafe;
        let mut next = |below: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 32) % below
        };
        let mut picks = Picks::<u32>::default();
        for step in 0..4_000 {
            let slot = next(48) as u32;
            // From the slot's pick, so that single parts change too.
            let mut now = picks.slots.get(&slot).map_or(
                Picked { window: false, copy: None, watch: (0x1000, 0x2000), entry: None },
                |was| Picked { window: was.window, copy: was.copy.clone(), watch: was.watch, entry: was.entry },
            );
            let parts = next(32);
            if parts & 1 != 0 {
                now.window = !now.window;
            }
            if parts & 2 != 0 {
                let start = next(8) * 0x1000;
                now.watch = (start, start + ((next(4) + 1) << next(14)));
            }
            if parts & 4 != 0 {
                now.entry = (next(3) != 0).then(|| next(12) as u32);
            }
            if parts & 8 != 0 {
                let from = next(8) * 0x40;
                now.copy = (next(4) != 0)
                    .then(|| (copies[next(6) as usize].clone(), from, from + (next(4) + 1) * 0x40));
            }
            if parts & 16 != 0
                && let Some((_, from, to)) = &mut now.copy
            {
                *from = next(8) * 0x40;
                *to = *from + (next(4) + 1) * 0x40;
            }
            picks.update(slot, (next(10) != 0).then_some(now));
            assert_eq!(held(&picks), held_by_slots(&picks), "step {step}: slot {slot}, parts {parts:#b}");
            assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks), "step {step}");
        }
    }

    #[ignore = "microbenchmark"]
    #[test]
    fn bench_published_spans_vs_rebuild() {
        const SLOTS: u32 = 80_000;
        const COPIES: usize = 6_400;
        const PASSES: usize = 100;
        const UNCHANGED_UPDATES: usize = 1_000;

        let copies: Vec<Arc<u32>> = (0..COPIES as u32).map(Arc::new).collect();
        let mut picks = Picks::<u32>::default();
        for slot in 0..SLOTS {
            let copy_idx = (slot as usize) % COPIES;
            let slot_in_copy = u64::from(slot / COPIES as u32);
            let from = slot_in_copy * 256;
            let to = from + 1024;
            let watch_base = (copy_idx as u64) * 0x1_0000;
            picks.update(
                slot,
                Some(Picked {
                    window: false,
                    copy: Some((copies[copy_idx].clone(), from, to)),
                    watch: (watch_base, watch_base + 0x1_0000),
                    entry: Some(slot),
                }),
            );
        }
        let _ = picks.published_spans();

        let start_naive = std::time::Instant::now();
        for _ in 0..PASSES {
            let rebuilt: Vec<(Arc<u32>, u64, u64)> = picks
                .spans
                .values()
                .filter_map(|span| Some((span.shadow.clone(), *span.from.keys().next()?, *span.to.keys().next_back()?)))
                .collect();
            std::hint::black_box(&rebuilt);
        }
        let naive_spans_us = start_naive.elapsed().as_secs_f64() * 1e6 / PASSES as f64;

        let start_cached = std::time::Instant::now();
        for _ in 0..PASSES {
            let cached = picks.published_spans();
            std::hint::black_box(&cached);
        }
        let cached_spans_us = start_cached.elapsed().as_secs_f64() * 1e6 / PASSES as f64;

        let start_take_put = std::time::Instant::now();
        for _ in 0..PASSES {
            for slot in 0..UNCHANGED_UPDATES as u32 {
                let copy_idx = (slot as usize) % COPIES;
                let slot_in_copy = u64::from(slot / COPIES as u32);
                let from = slot_in_copy * 256;
                let to = from + 1024;
                let watch_base = (copy_idx as u64) * 0x1_0000;
                let took = picks.take(slot);
                std::hint::black_box(&took);
                picks.put(
                    slot,
                    Picked {
                        window: false,
                        copy: Some((copies[copy_idx].clone(), from, to)),
                        watch: (watch_base, watch_base + 0x1_0000),
                        entry: Some(slot),
                    },
                );
            }
        }
        let take_put_us = start_take_put.elapsed().as_secs_f64() * 1e6 / PASSES as f64;

        let before_snap = picks.published_spans();
        let start_update_noop = std::time::Instant::now();
        for _ in 0..PASSES {
            for slot in 0..UNCHANGED_UPDATES as u32 {
                let copy_idx = (slot as usize) % COPIES;
                let slot_in_copy = u64::from(slot / COPIES as u32);
                let from = slot_in_copy * 256;
                let to = from + 1024;
                let watch_base = (copy_idx as u64) * 0x1_0000;
                picks.update(
                    slot,
                    Some(Picked {
                        window: false,
                        copy: Some((copies[copy_idx].clone(), from, to)),
                        watch: (watch_base, watch_base + 0x1_0000),
                        entry: Some(slot),
                    }),
                );
            }
        }
        let update_noop_us = start_update_noop.elapsed().as_secs_f64() * 1e6 / PASSES as f64;
        assert!(Arc::ptr_eq(&before_snap, &picks.published_spans()));

        println!(
            "bench_published_spans_vs_rebuild (80k slots, 6.4k copies, {PASSES} passes): naive_spans={naive_spans_us:.2} us/pass, cached_spans={cached_spans_us:.2} us/pass, take_put_1k={take_put_us:.2} us/pass, update_noop_1k={update_noop_us:.2} us/pass"
        );
    }
}

#[cfg(test)]
mod table_word_tests {
    use crate::draw::built::PACKED_SHIFT_MASK;
    use crate::draw::built::PACKED_SLOT_MASK;
    use crate::draw::built::has_packed_shift;
    use crate::draw::built::pack_shift_into_word;
    use crate::draw::built::strip_table_word_shift;
    use crate::draw::built::strip_table_words_shifts;
    use crate::draw::built::table_word_slot;

    #[test]
    fn pack_table_word_packs_raw_shifts_and_preserves_heap_words() {
        let slot = 0x000A_BCDE;

        // Raw buffer view shifts {0, 4, 8, 12} pack into bits 28..29.
        assert_eq!(pack_shift_into_word(slot, 0), slot);
        assert_eq!(pack_shift_into_word(slot, 4), slot | (1 << 28));
        assert_eq!(pack_shift_into_word(slot, 8), slot | (2 << 28));
        assert_eq!(pack_shift_into_word(slot, 12), slot | (3 << 28));

        for shift in [0u32, 4, 8, 12] {
            let packed = pack_shift_into_word(slot, shift);
            assert_eq!(packed & palmline_shader::emit::BYTES_IN_HEAP, 0);
            assert_eq!(packed & (1 << 30), 0);
            assert_eq!(table_word_slot(packed), slot);
            assert_eq!(((packed & PACKED_SHIFT_MASK) >> 28) << 2, shift);
            // Idempotent when re-packed with the same shift.
            assert_eq!(pack_shift_into_word(packed, shift), packed);
        }

        // Never pack RTAS SHIFT_STRUCTURE (0x80), shifts > 12, or unaligned shifts.
        for shift in [1u32, 2, 3, 5, 6, 7, 9, 10, 11, 13, 16, 20, palmline_shader::emit::SHIFT_STRUCTURE, 255, 260] {
            let packed = pack_shift_into_word(slot, shift);
            assert_eq!(packed, slot, "unexpected shift bits packed for shift {shift}");
            assert_eq!(packed & PACKED_SHIFT_MASK, 0);
            assert_eq!(table_word_slot(packed), slot);
        }

        // BYTES_IN_HEAP / CONSTANTS_IN_HEAP words must NEVER be altered, even when bits 28..29 are set in units.
        let heap_word = palmline_shader::emit::BYTES_IN_HEAP | 0x3234_5678;
        assert_eq!(pack_shift_into_word(heap_word, 0), heap_word);
        assert_eq!(pack_shift_into_word(heap_word, 4), heap_word);
        assert_eq!(pack_shift_into_word(heap_word, 8), heap_word);
        assert_eq!(pack_shift_into_word(heap_word, 12), heap_word);
        assert_eq!(strip_table_word_shift(heap_word), heap_word);

        // Replacement-shader stripping clears bits 28..29 on slots only, leaving BYTES_IN_HEAP intact.
        let mut table = vec![
            pack_shift_into_word(123, 0),
            pack_shift_into_word(456, 4),
            pack_shift_into_word(789, 8),
            pack_shift_into_word(999_999, 12),
            heap_word,
        ];
        assert!(has_packed_shift(&table));
        strip_table_words_shifts(&mut table);
        assert!(!has_packed_shift(&table));
        assert_eq!(table, vec![123, 456, 789, 999_999, heap_word]);
        assert_eq!(table[3] & PACKED_SLOT_MASK, 999_999);

        // A table containing only shift-0 slots and BYTES_IN_HEAP words reports no packed shifts.
        assert!(!has_packed_shift(&[0, 123, 999_999, heap_word]));
    }
}

#[cfg(any(test, feature = "diagnostics"))]
fn dropped_root_heading(groups: Option<[u32; 3]>) -> String {
    groups.map_or_else(
        || "  its roots (indirect):".to_owned(),
        |[x, y, z]| format!("  its roots ({x}x{y}x{z}):"),
    )
}

#[test]
fn indirect_root_heading_does_not_invent_a_grid() {
    assert_eq!(dropped_root_heading(None), "  its roots (indirect):");
    assert_eq!(
        dropped_root_heading(Some([2, 0, 1])),
        "  its roots (2x0x1):"
    );
}

#[cfg(all(test, feature = "diagnostics"))]
#[test]
#[ignore = "set PALMLINE_CAPTURE to a fresh directory and PALMLINE_CAPTURE_FRAMES=1; run in isolation"]
fn indirect_compute_drop_records_the_list_and_its_roots() {
    let folder = crate::capture::folder().expect("set PALMLINE_CAPTURE");
    let path = folder.join("frame-1-ops.txt");
    assert!(!path.exists(), "use a fresh capture directory");
    let list = crate::host::host()
        .expect("D3D12 device")
        .new_list()
        .unwrap();
    let mut state = State::default();
    state.compute = vec![Root::Table(0x1234), Root::Constants(vec![0xbeef])];
    // No pipeline set: neither command can run. Only dispatch uses compute roots.
    assert!(state.execute_indirect(&list, (0, 16, 1), 0, None) == Prepare::Dropped);
    assert!(state.execute_indirect(&list, (2, 12, 1), 0, None) == Prepare::Dropped);
    let capture = std::fs::read_to_string(path).unwrap();
    let roots: Vec<_> = capture
        .lines()
        .filter(|line| line.contains("its roots"))
        .collect();
    assert_eq!(roots.len(), 1, "{capture}");
    assert!(roots[0].contains("its roots (indirect): 0=table 0x1234 1=constants [beef]"));
    assert!(
        roots[0].contains(&format!("{:#x}", &list as *const _ as usize)),
        "{capture}"
    );
}

#[cfg(test)]
mod rebind_tests {
    use std::sync::Arc;

    use super::{Picked, Picks};

    /// Runs `name` alone in a child of this test binary: the tests below
    /// change process-wide registries (buffers, takes, shader heaps).
    fn isolated(name: &str) -> bool {
        const CHILD: &str = "PALMLINE_TEST_HEAP_WATCH_CHILD";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            return true;
        }
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", &format!("draw::heap_views::rebind_tests::{name}"), "--include-ignored", "--nocapture"])
            .env(CHILD, name)
            .output()
            .expect("the test binary started again");
        let report = String::from_utf8_lossy(&out.stdout);
        // libtest captures eprintln! from a successful parent. Surface hardware
        // skips even when the caller runs the ignored tests without --nocapture.
        let notes = String::from_utf8_lossy(&out.stderr);
        if notes.lines().any(|line| line.starts_with("SKIPPED:")) {
            use std::io::Write;
            let _ = std::io::stderr().write_all(&out.stderr);
        } else {
            eprint!("{notes}");
        }
        assert!(
            out.status.success() && report.contains("test result: ok. 1 passed;"),
            "{report}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        false
    }

    fn hardware() -> Option<&'static crate::host::Host> {
        use windows::Win32::Graphics::Dxgi::*;
        let host = crate::host::host()?;
        // SAFETY: the live device supplies the adapter LUID. The factory
        // and adapter stay alive through their COM calls.
        let desc = unsafe {
            CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?
                .EnumAdapterByLuid::<IDXGIAdapter3>(host.device.GetAdapterLuid()).ok()?
                .GetDesc1().ok()?
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            return None;
        }
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        eprintln!("D3D12 hardware: {}", String::from_utf16_lossy(&desc.Description[..end]));
        Some(host)
    }

    #[test]
    fn window_changes_follow_the_backing_without_widening_the_view() {
        use crate::descriptor::stage::Changes;
        // A placed view straddles the boundary. An ordinary write at either
        // outer edge cannot move it. A take there can, even after deferral.
        let watch = (0x7f_ff00, 0x80_0100);
        let mut picks = Picks::<u32>::default();
        for (slot, window) in [(7, true), (8, false)] {
            picks.update(slot, Some(Picked { window, copy: Some((Arc::new(slot), watch.0, watch.1)), watch, entry: None }));
        }
        let mut slots = Vec::new();
        for range in [(0x40_0000, 0x40_0001), (0xbf_ffff, 0xc0_0000)] {
            picks.name_changed(&mut slots, Changes { ranges: vec![range], taken: vec![] });
            assert!(slots.is_empty());
            picks.name_changed(&mut slots, Changes { ranges: vec![range], taken: vec![range] });
            assert_eq!(slots, [7]);
            slots.clear();
            assert!(picks.defer_taken(7, false, |from, to| (from, to) == watch, |_, _| false, || false));
            assert!(picks.slots[&7].copy.is_none());
        }
        picks.name_changed(&mut slots, Changes { ranges: vec![watch], taken: vec![] });
        slots.sort_unstable();
        assert_eq!(slots, [7, 8]);
        picks.update(7, None);
        slots.clear();
        let adjacent = (0x40_0000, 0x40_0001);
        picks.name_changed(&mut slots, Changes { ranges: vec![adjacent], taken: vec![adjacent] });
        assert!(slots.is_empty());
    }

    #[test]
    fn only_a_take_or_release_names_an_adjacent_missing_window() {
        if !isolated("only_a_take_or_release_names_an_adjacent_missing_window") {
            return;
        }
        let base = 0x5771_0000_0000u64;
        let watch = (base + 0x20000, base + 0x20800);
        let adjacent = base + 0x40000;
        let mut picks = Picks::<u32>::default();
        picks.update(7, Some(Picked { window: true, copy: None, watch, entry: None }));
        picks.update(8, Some(Picked { window: false, copy: None, watch, entry: None }));
        let named = |seq| {
            let changes = crate::descriptor::stage::changes_in(seq, crate::descriptor::stage::seq()).unwrap();
            let mut slots = Vec::new();
            picks.name_changed(&mut slots, changes);
            slots
        };
        let seq = crate::descriptor::stage::seq();
        crate::descriptor::stage::changed(adjacent, adjacent + 1);
        crate::shadow::register(1, adjacent, 0x10000);
        assert!(named(seq).is_empty());
        crate::shadow::unregister(1, adjacent);
        let seq = crate::descriptor::stage::seq();
        crate::shadow::register_taken_for_test(2, adjacent, 0x10000);
        assert_eq!(named(seq), [7]);
        let seq = crate::descriptor::stage::seq();
        crate::wcheap::released(adjacent as usize, 0);
        assert_eq!(named(seq), [7]);
    }

    #[test]
    #[ignore = "requires a D3D12 device and a private buffer registry"]
    fn adjacent_ownership_changes_reselect_the_window_of_an_unchanged_slot() {
        if !isolated("adjacent_ownership_changes_reselect_the_window_of_an_unchanged_slot") {
            return;
        }
        let Some(device) = hardware() else {
            eprintln!("SKIPPED: no compatible D3D12 hardware for the slot handoff");
            return;
        };
        // A placed view and an unrelated buffer in the same loose window.
        // No draws are submitted and no title memory is read.
        let base = 0x5771_0000_0000u64;
        let watch = (base + 0x20000, base + 0x20800);
        let adjacent = (base + 0x40000) as usize;
        let lookup = || crate::shadow::find(watch.0, watch.1 - watch.0).expect("loose window");
        let host = crate::descriptor::host::HostHeap::new(false, 32).expect("a view heap");
        let mut record = [0u32; 8];
        let handle = record.as_mut_ptr() as u64;
        let resource = [1, 0, 0, 0, 2048, 0, 1, 65537, 0, 1, 0, 1, 0, 0];
        let mut desc = [10, 1, 5768, 0, 0, 0, 256, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        desc[10] = watch.0 as u32;
        desc[11] = (watch.0 >> 32) as u32;
        crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, handle);
        let old = device.new_list().unwrap();
        assert!(host.hold_buffers(&old).is_some());
        let original = lookup();
        host.mirror(7, handle, true).expect("live record");
        assert_eq!(host.kept_by(7).as_ref(), Some(&original.buffer));
        assert_eq!(host.buffer_changes(), [7]);
        let len = watch.1 - watch.0;
        old.defer_refresh(&original, watch.0 as usize, len as usize, super::Ask::sized(super::Who::HeapViews, len));

        // No previous Picked. Take between mirror and resolution, with an
        // open list that will refresh only A. Even a first pass must keep A.
        crate::shadow::register_taken_for_test(1, adjacent as u64, 0x10000);
        let clipped = lookup();
        assert!(!Arc::ptr_eq(&original, &clipped));
        let next = device.new_list().unwrap();
        let buffers = host.hold_buffers(&next).expect("first indexed use");
        assert!(host.hold_buffers(&next).is_none());
        let resolve = |picks: &mut Picks| {
            let (view, installed) = buffers.pick_buffer(7, handle);
            assert!(!installed.held);
            assert!(view.is_some());
            let now = picks.resolve(&host, 7, installed);
            picks.update(7, now);
        };
        let mut picks = Picks::default();
        resolve(&mut picks);
        assert_eq!(picks.retry, [7]);
        assert_eq!(host.kept_by(7).as_ref(), Some(&original.buffer));
        let first = picks.published_spans();
        assert!(Arc::ptr_eq(&first[0].0, &original));
        host.remake(7, handle, crate::descriptor::host::By::Write);
        assert_eq!(host.buffer_changes(), [7]);
        assert_eq!(host.kept_by(7).as_ref(), Some(&original.buffer));
        old.close();
        picks.retry.clear();
        resolve(&mut picks);
        assert_eq!(picks.retry, [7], "closing a list does not end its read");
        assert_eq!(host.kept_by(7).as_ref(), Some(&original.buffer));
        old.release();

        // A free between the pass pre-check and the stripe also forbids a
        // replacement. The return is the retry event in this case.
        host.buffer_slot_freeing(7);
        let (_, held) = buffers.pick_buffer(7, handle);
        assert!(held.held);
        assert_eq!(host.kept_by(7).as_ref(), Some(&original.buffer));
        host.buffer_slot_returning(7);
        assert_eq!(host.buffer_changes(), [7]);
        assert_eq!(picks.retry.pop(), Some(7));
        resolve(&mut picks);
        assert!(picks.retry.is_empty());
        assert_eq!(host.kept_by(7).as_ref(), Some(&clipped.buffer));
        assert!(Arc::ptr_eq(&picks.published_spans()[0].0, &clipped));
        assert!(Arc::ptr_eq(&first[0].0, &original));

        // Only a topology event should name the adjacent view. Collect the
        // events before another lookup can create its own window event.
        let changes = |seq| {
            crate::descriptor::stage::changes_in(seq, crate::descriptor::stage::seq()).unwrap()
        };
        let mut slots = Vec::new();
        let seq = crate::descriptor::stage::seq();
        crate::descriptor::stage::changed(adjacent as u64, adjacent as u64 + 1);
        picks.name_changed(&mut slots, changes(seq));
        assert!(slots.is_empty());
        for take in [false, true, false] {
            let seq = crate::descriptor::stage::seq();
            if take {
                crate::shadow::register_taken_for_test(1, adjacent as u64, 0x10000);
            } else {
                crate::wcheap::released(adjacent, 0);
            }
            slots.clear();
            picks.name_changed(&mut slots, changes(seq));
            assert_eq!(slots, [7]);
            resolve(&mut picks);
            let current = if take { &clipped } else { &original };
            assert_eq!(host.kept_by(7).as_ref(), Some(&current.buffer));
            assert!(host.buffer_changes().is_empty());
            let spans = picks.published_spans();
            assert_eq!(spans.len(), 1);
            assert!(Arc::ptr_eq(&spans[0].0, current));
        }
        next.close();
        next.release();
        assert_eq!(crate::shadow::taken_written(adjacent as u64), None);
    }

    #[test]
    #[ignore = "requires a D3D12 device and a private buffer registry"]
    fn overlapping_lists_refresh_the_rebound_slot_on_submission() {
        if !isolated("overlapping_lists_refresh_the_rebound_slot_on_submission") {
            return;
        }
        let Some(device) = hardware() else {
            eprintln!("SKIPPED: no compatible D3D12 hardware for overlapping lists");
            return;
        };
        let mut source = vec![0x31u8; 1 << 16];
        let base = source.as_mut_ptr() as u64;
        let heap = crate::descriptor::registered_test_view_heap();
        let host = heap.host().expect("a host view heap");
        let handle = heap.handle(7).unwrap();
        let resource = [1, 0, 0, 0, 2048, 0, 1, 65537, 0, 1, 0, 1, 0, 0];
        let mut desc = [10, 1, 5768, 0, 0, 0, 256, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        desc[10] = base as u32;
        desc[11] = (base >> 32) as u32;
        crate::shadow::register(1, base, source.len() as u64);
        crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, handle);
        let l1 = device.new_list().unwrap();
        let first = host.hold_buffers(&l1).unwrap().pick_buffer(7, handle).1;
        let a = first.shadow.unwrap();
        l1.close();
        crate::shadow::unregister(1, base);
        crate::shadow::register(2, base, source.len() as u64);
        let b = crate::shadow::find(base, 2048).unwrap();
        assert!(!Arc::ptr_eq(&a, &b));
        let l2 = device.new_list().unwrap();
        let held = host.hold_buffers(&l2).unwrap().pick_buffer(7, handle).1;
        let mut picks = Picks::default();
        let picked = picks.resolve(host, 7, held).unwrap();
        assert_eq!(picks.retry, [7]);
        assert!(Arc::ptr_eq(&picked.copy.unwrap().0, &a));
        l2.close();
        let l3 = device.new_list().unwrap();
        assert!(host.hold_buffers(&l3).is_some());
        assert_eq!(host.kept_by(7).as_ref(), Some(&a.buffer));
        device.execute(&[&l2]);
        assert_eq!(host.kept_by(7).as_ref(), Some(&b.buffer));
        assert!(l2.refresh_asked(&b, base as usize, 2048));
        assert!(!l3.refresh_asked(&b, base as usize, 2048));
        source.fill(0x5a);
        l3.close();
        device.execute(&[&l3]);
        assert!(l3.refresh_asked(&b, base as usize, 2048));
        let l4 = device.new_list().unwrap();
        let current = host.hold_buffers(&l4).unwrap().pick_buffer(7, handle).1;
        assert!(!current.retry);
        assert!(Arc::ptr_eq(&current.shadow.unwrap(), &b));
        l4.close();
        // A forced rewrite with no subsequent pick must also progress.
        // On repeat execution the previous submission's extra read goes.
        crate::shadow::unregister(2, base);
        crate::shadow::register(3, base, source.len() as u64);
        let c = crate::shadow::find(base, 2048).unwrap();
        host.remake(7, handle, crate::descriptor::host::By::Write);
        assert_eq!(host.kept_by(7).as_ref(), Some(&b.buffer));
        device.execute(&[&l3]);
        assert_eq!(host.kept_by(7).as_ref(), Some(&c.buffer));
        assert!(l3.refresh_asked(&c, base as usize, 2048));
        assert!(!l3.refresh_asked(&b, base as usize, 2048));
        for list in [&l1, &l2, &l3, &l4] {
            list.release();
        }
        crate::shadow::unregister(3, base);
    }

    fn placed_raw(handle: u64, base: u64, first: u32) {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;
        let resource = [1, 0, 0, 0, 16, 0, 1, 65537, 0, 1, 0, 1, 0, 0];
        let mut desc = [0, 1, 5768, 0, first, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        desc[0] = DXGI_FORMAT_R32_TYPELESS.0 as u32;
        desc[10] = base as u32;
        desc[11] = (base >> 32) as u32;
        crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, handle);
    }

    #[test]
    #[ignore = "requires a D3D12 device and a private buffer registry"]
    fn replay_releases_superseded_placed_copies() {
        if !isolated("replay_releases_superseded_placed_copies") {
            return;
        }
        let Some(device) = hardware() else {
            eprintln!("SKIPPED: no compatible D3D12 hardware for replay");
            return;
        };
        let base = 0x5772_0000_0000;
        let heap = crate::descriptor::registered_test_view_heap();
        let host = heap.host().unwrap();
        let handle = heap.handle(7).unwrap();
        crate::shadow::register_taken_for_test(1, base, 65536);
        placed_raw(handle, base, 0);
        let list = device.new_list().unwrap();
        let a = host.hold_buffers(&list).unwrap().pick_buffer(7, handle).1.shadow.unwrap();
        assert!(a.only_held());
        a.refresh(&list, base, 4, super::Ask::sized(super::Who::HeapViews, 4));
        let recorded = Arc::downgrade(&a);
        drop(a);
        list.close();
        let mut previous = None;
        for generation in 2..=9 {
            crate::wcheap::released(base as usize, 0);
            crate::shadow::register_taken_for_test(generation, base, 65536);
            let current = crate::shadow::find(base, 16).unwrap();
            assert!(current.only_held() && crate::poolheap::pooled(&current.buffer));
            host.remake(7, handle, crate::descriptor::host::By::Write);
            device.execute(&[&list]);
            assert_eq!(host.kept_by(7).as_ref(), Some(&current.buffer));
            assert!(recorded.upgrade().is_some(), "recorded hold lost");
            let held = list.held_copies_for_test();
            assert_eq!(held.len(), 2, "one recorded copy and one live slot at generation {generation}");
            assert!(held.contains(&(recorded.as_ptr() as usize)));
            assert!(held.contains(&(Arc::as_ptr(&current) as usize)));
            if let Some(old) = previous.replace(Arc::downgrade(&current)) {
                assert!(old.upgrade().is_none(), "retired copy still pinned");
            }
        }
        list.release();
        assert!(recorded.upgrade().is_none());
        crate::wcheap::released(base as usize, 0);
    }

    #[test]
    #[ignore = "requires a D3D12 device and a private buffer registry"]
    fn transient_alias_failure_retries_the_same_record_and_backing() {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32_FLOAT;
        if !isolated("transient_alias_failure_retries_the_same_record_and_backing") {
            return;
        }
        let Some(device) = hardware() else {
            eprintln!("SKIPPED: no compatible D3D12 hardware for typed buffer aliases");
            return;
        };
        static SOURCE: [u8; 65536] = [0; 65536];
        let base = SOURCE.as_ptr() as u64;
        let heap = crate::descriptor::registered_test_view_heap();
        let host = heap.host().unwrap();
        let list = device.new_list().unwrap();
        let pass = host.hold_buffers(&list).unwrap();
        let write = |slot, offset| {
            let address = base + offset;
            let handle = heap.handle(slot).unwrap();
            let resource = [1, 0, 0, 0, 16, 0, 1, 65537, 0, 1, 0, 1, 0, 0];
            let mut desc = [0, 1, 5768, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            desc[0] = DXGI_FORMAT_R32G32B32_FLOAT.0 as u32;
            desc[10] = address as u32;
            desc[11] = (address >> 32) as u32;
            crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, handle);
            handle
        };
        // Slot 8 starts on an element of its own buffer. Rebinding it to
        // the larger copy will require a different alias than slot 7.
        crate::shadow::register(2, base + 8, 16);
        let old = write(8, 8);
        assert!(pass.pick_buffer(8, old).1.shadow.is_some());
        crate::shadow::unregister(2, base + 8);
        let copy = crate::shadow::Shadow::register_test_fed(&SOURCE);
        let handle = write(7, 4);
        crate::host::FAIL_NEXT_PLACEMENT.set(true);
        let failed = pass.pick_buffer(7, handle).1;
        assert!(!crate::host::FAIL_NEXT_PLACEMENT.get(), "alias allocation was not attempted");
        assert!(failed.shadow.is_none() && host.kept_by(7).is_none());
        let made = pass.pick_buffer(7, handle).1;
        assert!(made.shadow.as_ref().is_some_and(|s| Arc::ptr_eq(s, &copy)), "retry suppressed");
        assert!(failed.retry && !made.retry);
        assert_ne!(host.kept_by(7).expect("retry installed a typed view"), copy.buffer);
        list.close();

        // With two readers only the drain may replace slot 8. Fail once
        // there, then let slot 9 create the alias before the next drain.
        let next = device.new_list().unwrap();
        let pass = host.hold_buffers(&next).unwrap();
        assert!(pass.pick_buffer(8, old).1.retry);
        let drain = || {
            let mut fresh = Vec::new();
            crate::descriptor::host::handoff(|| {}, || crate::descriptor::rebind_pending(&mut fresh));
            fresh
        };
        crate::host::FAIL_NEXT_PLACEMENT.set(true);
        assert!(drain().is_empty());
        assert!(!crate::host::FAIL_NEXT_PLACEMENT.get() && host.kept_by(8).is_none());
        assert!(pass.pick_buffer(9, write(9, 8)).1.shadow.is_some());
        let alias = host.kept_by(9).expect("another slot placed the alias");
        let fresh = drain();
        assert!(matches!(fresh.as_slice(), [(s, at, 12)] if Arc::ptr_eq(s, &copy) && *at == base + 8));
        assert_eq!(host.kept_by(8), Some(alias));
        assert!(!pass.pick_buffer(8, old).1.retry);
        crate::descriptor::host::handoff(|| panic!("successful retry queued again"), || unreachable!());
        next.close();
        next.release();
        list.release();
        crate::shadow::unregister(1, base);
    }

    #[test]
    #[ignore = "requires a D3D12 device and a private buffer registry"]
    fn refused_rebind_settles_once_per_record_and_backing() {
        if !isolated("refused_rebind_settles_once_per_record_and_backing") {
            return;
        }
        let Some(device) = hardware() else {
            eprintln!("SKIPPED: no compatible D3D12 hardware for refusal");
            return;
        };
        let mut source = vec![0u8; 131072];
        let base = source.as_mut_ptr() as u64;
        let heap = crate::descriptor::registered_test_view_heap();
        let host = heap.host().unwrap();
        let handle = heap.handle(7).unwrap();
        crate::shadow::register(1, base, 131072);
        // First dword beyond a 64 KiB allocation. Valid on the first backing.
        placed_raw(handle, base, 16384);
        let old = device.new_list().unwrap();
        assert!(host.hold_buffers(&old).unwrap().pick_buffer(7, handle).1.shadow.is_some());
        old.close();
        let list = device.new_list().unwrap();
        let pass = host.hold_buffers(&list).unwrap();
        for generation in 2..=3 {
            crate::shadow::unregister(generation - 1, base);
            crate::shadow::register(generation, base, 16);
            let wanted = crate::shadow::find(base, 16).unwrap();
            assert_eq!(wanted.host_shape().0, 65536);
            let mut settles = 0;
            for attempt in 0..5 {
                let pick = pass.pick_buffer(7, handle).1;
                assert_eq!(pick.retry, attempt == 0);
                let mut fresh = Vec::new();
                crate::descriptor::host::handoff(|| settles += 1, || crate::descriptor::rebind_pending(&mut fresh));
                assert!(fresh.is_empty());
                assert!(host.kept_by(7).is_none());
                host.remake(7, handle, crate::descriptor::host::By::Write);
            }
            assert_eq!(settles, 1);
        }
        placed_raw(handle, base, 0);
        let accepted = pass.pick_buffer(7, handle).1;
        assert!(!accepted.retry && accepted.shadow.is_some(), "new record must be made");
        list.close();
        list.release();
        old.release();
        crate::shadow::unregister(3, base);
    }

    #[test]
    #[ignore = "requires a D3D12 device and a private buffer registry"]
    fn padded_srv_retains_its_watch_until_the_buffer_expands() {
        if !isolated("padded_srv_retains_its_watch_until_the_buffer_expands") {
            return;
        }
        let Some(device) = hardware() else {
            eprintln!("SKIPPED: no compatible D3D12 hardware for padded views");
            return;
        };
        let mut source = [0x31u8; 64];
        let base = source.as_mut_ptr() as u64;
        let heap = crate::descriptor::registered_test_view_heap();
        let host = heap.host().unwrap();
        let handle = heap.handle(7).unwrap();
        crate::shadow::register(1, base, 64);
        placed_raw(handle, base, 8);
        let old = device.new_list().unwrap();
        assert!(host.hold_buffers(&old).unwrap().pick_buffer(7, handle).1.shadow.is_some());
        old.close();
        let list = device.new_list().unwrap();
        let pass = host.hold_buffers(&list).unwrap();
        let mut picks = Picks::default();
        let replace = |id, size| {
            crate::shadow::unregister(id - 1, base);
            crate::shadow::register(id, base, size);
            assert!(pass.pick_buffer(7, handle).1.retry);
            device.execute(&[&old]);
            let installed = pass.pick_buffer(7, handle).1;
            let copy = installed.shadow.as_ref().unwrap();
            assert_eq!(copy.span(), (base, size));
            assert_eq!(host.kept_by(7).as_ref(), Some(&copy.buffer));
            installed
        };
        let short = replace(2, 16);
        let copy = short.shadow.clone().unwrap();
        let picked = picks.resolve(host, 7, short);
        picks.update(7, picked);
        assert_eq!(picks.slots[&7].watch, (base, base + 36));
        assert!(picks.published_spans().is_empty());
        assert!(!old.refresh_asked(&copy, base as usize + 32, 4));
        let ask = || super::Ask::sized(super::Who::HeapViews, 4);
        copy.refresh(&list, base + 32, 4, ask());
        assert!(!list.refresh_asked(&copy, base as usize + 32, 4));
        let seq = crate::descriptor::stage::seq();
        let expanded = replace(3, 64);
        let mut slots = Vec::new();
        picks.name_changed(&mut slots, crate::descriptor::stage::changes_in(seq, crate::descriptor::stage::seq()).unwrap());
        assert_eq!(slots, [7]);
        let picked = picks.resolve(host, 7, expanded);
        picks.update(7, picked);
        let spans = picks.published_spans();
        assert_eq!(spans.len(), 1);
        let (copy, from, to) = &spans[0];
        assert_eq!((*from, *to), (base + 32, base + 36));
        assert!(old.refresh_asked(copy, *from as usize, 4));
        copy.refresh(&list, *from, to - from, ask());
        assert!(list.refresh_asked(copy, *from as usize, 4));
        list.close();
        list.release();
        old.release();
        crate::shadow::unregister(3, base);
    }
}
