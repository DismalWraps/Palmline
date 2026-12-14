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
    /// The view table's entry the slot's record names, if it names one.
    pub(super) entry: Option<u32>,
}

impl<T> Picked<T> {
    /// Whether `other` names the same entry, watched memory, copy (the same
    /// one) and range: then nothing of the pass's books changes.
    fn same(&self, other: &Self) -> bool {
        self.entry == other.entry
            && self.watch == other.watch
            && match (&self.copy, &other.copy) {
                (None, None) => true,
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(&a.0, &b.0) && a.1 == b.1 && a.2 == b.2,
                _ => false,
            }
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
    /// The slots of each watched range.
    by_watch: crate::host::FastMap<(u64, u64), std::collections::BTreeSet<u32>>,
    /// Per host copy that slots' views read (by the copy's address): what
    /// they read of it ([`Span`]). Kept as slots are taken and put: a pass
    /// refreshes each copy over the span its views cover, and working the
    /// spans out from every slot at every pass was most of the pass (some
    /// 80,000 slots for 6,400 copies, each hashed into a map made anew).
    spans: crate::host::FastMap<usize, Span<T>>,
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
            self.update(slot, Some(Picked { copy: None, watch: pick.watch, entry: pick.entry }));
        }
        true
    }

    fn name_changed(&self, slots: &mut Vec<u32>, changes: Vec<(u64, u64)>) {
        if changes.is_empty() {
            return;
        }
        let changes = joined(changes);
        for (watch, at) in &self.by_watch {
            if meets(&changes, *watch) {
                slots.extend(at.iter().copied());
            }
        }
    }

    pub(super) fn take(&mut self, slot: u32) -> Option<Picked<T>> {
        let was = self.slots.remove(&slot)?;
        if let Some(entry) = was.entry {
            self.by_entry.remove(&(entry, slot));
        }
        if let Some((shadow, from, to)) = &was.copy {
            let key = std::sync::Arc::as_ptr(shadow) as usize;
            if let Some(span) = self.spans.get_mut(&key) {
                let mut from_removed = false;
                if let Some(n) = span.from.get_mut(from) {
                    *n -= 1;
                    if *n == 0 {
                        span.from.remove(from);
                        from_removed = true;
                    }
                }
                let mut to_removed = false;
                if let Some(n) = span.to.get_mut(to) {
                    *n -= 1;
                    if *n == 0 {
                        span.to.remove(to);
                        to_removed = true;
                    }
                }
                if span.from.is_empty() {
                    self.spans.remove(&key);
                    self.published = None;
                } else {
                    if from_removed && *from == span.min_from {
                        span.min_from = *span.from.keys().next().unwrap();
                        self.published = None;
                    }
                    if to_removed && *to == span.max_to {
                        span.max_to = *span.to.keys().next_back().unwrap();
                        self.published = None;
                    }
                }
                self.views -= 1;
            }
        }
        if let Some(at) = self.by_watch.get_mut(&was.watch) {
            at.remove(&slot);
            if at.is_empty() {
                self.by_watch.remove(&was.watch);
            }
        }
        Some(was)
    }

    pub(super) fn put(&mut self, slot: u32, picked: Picked<T>) {
        if let Some(entry) = picked.entry {
            self.by_entry.insert((entry, slot));
        }
        if let Some((shadow, from, to)) = &picked.copy {
            let key = std::sync::Arc::as_ptr(shadow) as usize;
            if let Some(span) = self.spans.get_mut(&key) {
                *span.from.entry(*from).or_default() += 1;
                *span.to.entry(*to).or_default() += 1;
                if *from < span.min_from {
                    span.min_from = *from;
                    self.published = None;
                }
                if *to > span.max_to {
                    span.max_to = *to;
                    self.published = None;
                }
            } else {
                let mut from_map = std::collections::BTreeMap::new();
                from_map.insert(*from, 1);
                let mut to_map = std::collections::BTreeMap::new();
                to_map.insert(*to, 1);
                self.spans.insert(
                    key,
                    Span { shadow: shadow.clone(), from: from_map, to: to_map, min_from: *from, max_to: *to },
                );
                self.published = None;
            }
            self.views += 1;
        }
        self.by_watch.entry(picked.watch).or_default().insert(slot);
        self.slots.insert(slot, picked);
    }

    /// Puts `now` for `slot`, with no change to the books where it is what
    /// the slot had.
    pub(super) fn update(&mut self, slot: u32, now: Option<Picked<T>>) {
        match (self.slots.get(&slot), now.as_ref()) {
            (None, None) => return,
            (Some(was), Some(next)) if was.same(next) => return,
            _ => {}
        }
        self.take(slot);
        if let Some(now) = now {
            self.put(slot, now);
        }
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
        // The sweep is once per list, but every bound table must live until
        // execution, including a second heap bound after the first sweep.
        if let Some(buffer) = host.strides_buffer() {
            list.keep(buffer);
        }
        // One key per list, as textures have: no title resource is there.
        const ONCE: usize = usize::MAX - 0x5e;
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
        let mut why = [0u64; 5];
        let all = match (picks.passes, changes, entries) {
            (1.., Some(changes), Some(entries)) => {
                let written = slots.len();
                for entry in entries {
                    slots.extend(picks.by_entry.range((entry, 0)..=(entry, u32::MAX)).map(|&(_, slot)| slot));
                }
                let released = slots.len();
                picks.name_changed(&mut slots, changes);
                why[0] = written as u64;
                why[1] = (released - written) as u64;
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
        // Whether the device was there before the pass: a view that removes
        // it is named below.
        static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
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
            let view = handle.and_then(|handle| host.mirror(index, handle, true));
            // (Freed and held since the look above: the making left it.)
            if view.is_none() && host.buffer_slot_held(index) {
                continue;
            }
            let now = match (&view, handle) {
                (Some(view), Some(handle)) => {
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
                    // The copy the slot shows (`buffer_copy`), not the one
                    // the view's range alone would find.
                    crate::descriptor::host::buffer_copy_watched(view).map(|(found, watch)| {
                        let copy = found.map(|((shadow, address, len), _)| {
                            #[cfg(feature = "diagnostics")]
                            if host.shows(index, &shadow.buffer) == Some(false) {
                                HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
                            }
                            (shadow.shared(), address, address + len)
                        });
                        Picked { copy, watch, entry: crate::descriptor::entry_at(handle) }
                    })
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
                let watches = [before.map(|p| p.watch), now.as_ref().map(|p| p.watch)];
                let changed = crate::descriptor::stage::changes_in(seq, seq_then).is_none_or(|told| {
                    let told = joined(told);
                    watches.iter().flatten().any(|watch| meets(&told, *watch))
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

        picks.update(0, Some(Picked { copy: Some((a.clone(), 100, 500)), watch: (100, 500), entry: Some(10) }));
        picks.update(1, Some(Picked { copy: Some((a.clone(), 200, 400)), watch: (200, 400), entry: Some(11) }));
        picks.update(2, Some(Picked { copy: Some((b.clone(), 0, 64)), watch: (0, 64), entry: None }));

        let first = picks.published_spans();
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));
        assert_eq!(snap_sorted(&mut picks), vec![(1, 100, 500), (2, 0, 64)]);

        // Identical update is a complete no-op and keeps the exact same Arc.
        picks.update(0, Some(Picked { copy: Some((a.clone(), 100, 500)), watch: (100, 500), entry: Some(10) }));
        picks.update(99, None);
        let second = picks.published_spans();
        assert!(Arc::ptr_eq(&first, &second));

        // Interior range change inside [100, 500) does not invalidate the cached snapshot.
        picks.update(1, Some(Picked { copy: Some((a.clone(), 250, 350)), watch: (250, 350), entry: Some(11) }));
        let third = picks.published_spans();
        assert!(Arc::ptr_eq(&first, &third));
        assert_eq!(snap_sorted(&mut picks), expected_from_slots(&picks));

        // Expanding the outer bound invalidates and updates the snapshot.
        picks.update(1, Some(Picked { copy: Some((a.clone(), 50, 600)), watch: (50, 600), entry: Some(11) }));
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
                Some(Picked { copy: None, watch: (0x1000, 0x2000), entry: Some(slot % 16) })
            } else {
                let c = &copies[(next() % copies.len() as u64) as usize];
                let from = (next() % 16) * 64;
                let len = ((next() % 16) + 1) * 64;
                Some(Picked {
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
        let base = Picked { copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x2000), entry: Some(7) };
        let identical = Picked { copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x2000), entry: Some(7) };
        let diff_entry = Picked { copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x2000), entry: Some(8) };
        let diff_watch = Picked { copy: Some((a1.clone(), 100, 200)), watch: (0x1000, 0x3000), entry: Some(7) };
        let diff_arc = Picked { copy: Some((a2, 100, 200)), watch: (0x1000, 0x2000), entry: Some(7) };
        let diff_range = Picked { copy: Some((a1.clone(), 100, 256)), watch: (0x1000, 0x2000), entry: Some(7) };
        let no_copy = Picked { copy: None, watch: (0x1000, 0x2000), entry: Some(7) };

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
