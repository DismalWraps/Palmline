//! Lists for the layer's copies and small uploads, the classes of copies, and the runs of
//! bytes a set of copies writes ([`copy_runs`]).

use crate::host::take_early_skips;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::failure::fail;
use super::reuse::{FastMap, KEEP_BYTES};
use super::scopes;

/// A list of ours sent ahead of a submission, open, and what it records
/// into.
pub(super) type Small = (Backing, ID3D12GraphicsCommandList);

/// What backs a [`Small`]: an allocator of the thread that opened it
/// (`crate::allocators`), or the slot of a list opened ahead ([`ready`]),
/// with an allocator of its own.
pub(super) enum Backing {
    Lease(crate::allocators::Lease),
    Ready(super::ready::Slot),
}

/// When a list sent may be recorded again: once submission `number` has
/// finished, and the copy queue's fence has reached `copies` (0 for a list
/// of another queue). A copy list needs both: the submission it is numbered
/// for goes behind its copies, but for those sent ahead of need
/// ([`Host::try_feed_early`]) a frame of frame generation's, which waits for
/// no copy, may take that number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct SentFor {
    pub(super) number: u64,
    pub(super) copies: u64,
}

impl SentFor {
    /// Sent with or ahead of submission `number`, to a host queue.
    pub(super) fn submission(number: u64) -> Self {
        Self { number, copies: 0 }
    }

    /// Whether it has run, with the submissions up to `finished` finished
    /// and the copy queue's fence at `copied`.
    pub(super) fn done(self, finished: u64, copied: u64) -> bool {
        self.number <= finished && self.copies <= copied
    }
}

/// A list of [`SMALL_LISTS`] or [`COPY_LISTS`]: what it was sent for, and
/// until that is done the lease of the allocator it was recorded from and
/// the copies it names; then those go back and the list is used again.
pub(super) struct Kept {
    sent: SentFor,
    lease: Option<crate::allocators::Lease>,
    list: ID3D12GraphicsCommandList,
    held: Vec<std::sync::Arc<crate::shadow::Shadow>>,
}

/// The graphics queue's lists of the layer's sends ([`Host::small_list`]:
/// readback objects' bytes up to their copies, [`Host::small_send`]; the
/// texture events' uploads; title lists' waits recorded anew).
pub(super) static SMALL_LISTS: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The copy queue's lists ([`Host::copy_send`]).
pub(super) static COPY_LISTS: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// Keeps `small`, closed and sent ahead of submission `number`, with the
/// copies it names ([`SMALL_LISTS`]).
pub(super) fn keep_small(number: u64, small: Small, held: Vec<std::sync::Arc<crate::shadow::Shadow>>) {
    keep_sent(&SMALL_LISTS, SentFor::submission(number), small, held);
}

/// Keeps `small`, closed and sent, until `sent` is done: in `pool`, or with
/// the lists opened ahead where it is one of them.
pub(super) fn keep_sent(pool: &Mutex<Vec<Kept>>, sent: SentFor, (backing, list): Small, held: Vec<std::sync::Arc<crate::shadow::Shadow>>) {
    match backing {
        Backing::Lease(lease) => {
            lease.closed();
            pool.lock().unwrap_or_else(|e| e.into_inner()).push(Kept { sent, lease: Some(lease), list, held });
        }
        Backing::Ready(slot) => slot.rest(sent, held),
    }
}

/// The lists of `pool` that have run give back what they hold, with `pool`
/// unlocked: the last lease of an allocator resets it.
pub(super) fn kept_give_back(pool: &Mutex<Vec<Kept>>, finished: u64, copied: u64) {
    let back: Vec<_> = {
        let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
        pool.iter_mut()
            .filter(|kept| kept.lease.is_some() && kept.sent.done(finished, copied))
            .map(|kept| (kept.lease.take(), std::mem::take(&mut kept.held)))
            .collect()
    };
    drop(back);
}

/// A list of `pool` that has run, taken out to be opened again.
pub(super) fn kept_take(pool: &Mutex<Vec<Kept>>, finished: u64, copied: u64) -> Option<ID3D12GraphicsCommandList> {
    kept_give_back(pool, finished, copied);
    let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
    let at = pool.iter().position(|kept| kept.lease.is_none())?;
    Some(pool.swap_remove(at).list)
}

/// What a submission sends to the graphics queue ahead of its own lists
/// (title bytes and textures), recorded into one list. Local to the
/// submission, and gone to the queue before it ends: in a call of its own
/// ([`Host::pre_send`]) or with the submission's lists, as the first of them
/// ([`joins_lists`]). Its sends leave every texture in the state the next
/// list finds it in, so either is the same to the lists.
#[derive(Default)]
pub(super) struct PreSend {
    /// Open, from the first thing recorded on.
    pub(super) list: Option<Small>,
    /// The copies its list names, held until the submission has finished.
    pub(super) held: Vec<std::sync::Arc<crate::shadow::Shadow>>,
    /// What its first send was (a `SEND_` place of `crate::queues`).
    pub(super) kind: Option<usize>,
    /// The title textures it writes, by host copy, and whether its first
    /// barrier of each waits for nothing and its last leaves nothing
    /// waiting, as [`Named::none`]: one of the submission's lists that names
    /// the texture may need a call of its own for it ([`scopes`]).
    pub(super) named: Vec<(usize, [bool; 2])>,
    /// The mip handles whose uploads it has, told once they are on the queue:
    /// from then on another thread may read the texture there
    /// (`crate::mips::level_image`).
    pub(super) handles: Vec<u64>,
}

/// Lists of [`PreSend`] since the last report: sent as the first of their
/// submission's, and in a call of their own.
pub(super) static PRE_SENDS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl PreSend {
    /// Whether the flight `t` names something it writes.
    pub(super) fn touched_by(&self, t: &super::flights::Touch) -> bool {
        self.named.iter().any(|(key, _)| t.textures.contains_key(key))
            || self.held.iter().any(|copy| t.names(std::sync::Arc::as_ptr(copy) as usize))
    }

    /// Its list, closed.
    pub(super) fn close(&self) -> Option<ID3D12CommandList> {
        let (_, list) = self.list.as_ref()?;
        // SAFETY: the open list of this submission; nothing records into it
        // from here on.
        if let Err(e) = crate::submitzones::host(|| unsafe { list.Close() }) {
            fail(format_args!("the list sent ahead of a submission did not close: a command recorded into it was invalid ({e})"));
        }
        Some(ID3D12CommandList::clone(list))
    }

    /// Its list is on the graphics queue: kept until submission `number`,
    /// with or ahead of whose lists it went, has finished.
    pub(super) fn sent(&mut self, number: u64) {
        let pre = std::mem::take(self);
        if let Some(small) = pre.list {
            keep_small(number, small, pre.held);
        }
        for handle in pre.handles {
            crate::mips::sent(handle);
        }
    }
}

/// Whether what is sent ahead of a submission may go in one call with its
/// lists, before them: they run on the graphics queue and are not waited for
/// (`late`), no list of the card's own copies went ahead (`card`, which the
/// compute queue's later lists must find a signal behind), and no compute
/// flight is on the card (`compute`), behind which both would have to wait.
pub(super) fn joins_lists(late: bool, queue: usize, card: bool, compute: bool) -> bool {
    late && queue == crate::queues::GRAPHICS && !card && !compute
}

/// [`scopes::fence_groups`] for the lists from place `first` on, with `ends`
/// and what `send` is told in places of all of `lists`.
pub(super) fn groups_from<T, E>(
    lists: &[T],
    first: usize,
    ends: &[usize],
    mut send: impl FnMut(&[T], usize, bool) -> Result<u64, E>,
) -> Result<(Vec<u64>, u64), E> {
    let ends: Vec<usize> = ends.iter().map(|end| end - first).collect();
    scopes::fence_groups(&lists[first..], &ends, |group, base, last| send(group, first + base, last))
}

#[cfg(test)]
mod pre_send_tests {
    use super::{groups_from, joins_lists};
    use super::super::scopes::Scopes;
    use crate::queues::{COMPUTE, GRAPHICS};

    #[test]
    fn it_joins_only_graphics_lists_with_nothing_else_to_order() {
        assert!(joins_lists(true, GRAPHICS, false, false));
        assert!(!joins_lists(false, GRAPHICS, false, false), "waited for");
        assert!(!joins_lists(true, COMPUTE, false, false), "another queue");
        assert!(!joins_lists(true, GRAPHICS, true, false), "card copies went ahead");
        assert!(!joins_lists(true, GRAPHICS, false, true), "a compute flight runs");
    }

    /// The calls and signals made of `lists`, whose place 0 is the list sent
    /// ahead, from `first` on; and the signals behind the closed groups.
    fn calls(scopes: &Scopes, lists: &[&str], first: usize, ends: &[usize]) -> (Vec<String>, Vec<u64>) {
        let mut out = Vec::new();
        let mut value = 0;
        let (marks, _) = groups_from(lists, first, ends, |group, base, _| {
            scopes.execute(group, base, |call| out.push(call.join("+")));
            value += 1;
            out.push(format!("signal {value}"));
            Ok::<_, std::convert::Infallible>(value)
        })
        .unwrap();
        (out, marks)
    }

    #[test]
    fn the_lists_are_grouped_the_same_with_it_or_without() {
        let lists = ["pre", "a", "b", "c"];
        let scopes = Scopes::default();
        assert_eq!(calls(&scopes, &lists, 0, &[3]), (vec!["pre+a+b".into(), "signal 1".into(), "c".into(), "signal 2".into()], vec![1]));
        assert_eq!(calls(&scopes, &lists, 1, &[3]), (vec!["a+b".into(), "signal 1".into(), "c".into(), "signal 2".into()], vec![1]));
        // Nothing but the signal where every list was left out.
        assert_eq!(calls(&scopes, &["pre"], 1, &[]), (vec!["signal 1".into()], vec![]));
        assert_eq!(calls(&scopes, &["pre"], 0, &[]), (vec!["pre".into(), "signal 1".into()], vec![]));
    }

    #[test]
    fn a_barrier_that_waits_for_nothing_ends_the_call_it_shares_with_it() {
        let mut scopes = Scopes::default();
        // It writes texture 7; the second list takes 7 from nothing.
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(8, [false; 2])]);
        scopes.title(2, [(7, [true, false])]);
        let lists = ["pre", "a", "b"];
        assert_eq!(calls(&scopes, &lists, 0, &[]).0, ["pre+a", "b", "signal 1"]);
    }

    #[test]
    fn sent_on_its_own_it_leaves_no_empty_call_behind() {
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(7, [true, false])]);
        assert_eq!(calls(&scopes, &["pre", "a"], 1, &[]).0, ["a", "signal 1"]);
        assert_eq!(calls(&scopes, &["pre", "a"], 0, &[]).0, ["pre", "a", "signal 1"]);
    }
}

/// Copies were sent to the copy queue ([`Host::copy_send`]) that its fence
/// is not yet signalled behind: signalled where the next host submission's
/// queue goes behind them ([`Host::behind_copies`]).
pub(super) static COPIES_UNSIGNALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Since the last frame line: host submissions whose queue was to go behind
/// copies of the copy queue it was not behind yet ([`Host::behind_copies`]),
/// and of them those for which the copy queue had not reached them (a wait
/// was put on the queue).
pub(super) static COPY_WAITS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// With `PALMLINE_CARD_TIMES`: what the copies sent to the copy queue since its
/// fence was last signalled carry ([`copy_wait_classes`] bits).
pub(crate) static COPY_PENDING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// With `PALMLINE_CARD_TIMES`: the copy queue's fence signals not yet seen
/// reached, oldest first (`(fence_value, class_bits)`). When uncompleted
/// signals exceed [`COPY_SIGNALLED_MOST`], evicted entries fold their highest
/// fence value into `dropped_up_to` and their class union into
/// `dropped_classes` until the fence reaches `dropped_up_to`.
pub(super) struct CopySignalled {
    entries: std::collections::VecDeque<(u64, u8)>,
    dropped_up_to: u64,
    dropped_classes: u8,
}

impl CopySignalled {
    const fn new() -> Self {
        Self { entries: std::collections::VecDeque::new(), dropped_up_to: 0, dropped_classes: 0 }
    }

    fn evict_to(&mut self, keep: usize) {
        while self.entries.len() > keep {
            if let Some((v, bits)) = self.entries.pop_front() {
                self.dropped_up_to = self.dropped_up_to.max(v);
                self.dropped_classes |= bits;
            }
        }
    }
}

/// Guarded copy-signal history for [`Host::behind_copies`], under the
/// submission lock as the signals are ([`Host::signal_copies`]).
pub(crate) static COPY_SIGNALLED: Mutex<CopySignalled> = Mutex::new(CopySignalled::new());

/// The bit of copies' class `class` in what a wait for the copy queue was
/// for (`crate::cardzones::behind_copies`).
const fn copy_wait_classes(class: usize) -> u8 {
    1 << class
}

/// Among the copies a wait was for: the copy queue was told to wait for
/// tile mappings on the graphics queue ahead of them
/// ([`Host::copies_behind_tiles`]).
pub(crate) const COPY_BEHIND_TILES: u8 = 1 << COPY_CLASSES;

/// Bit set when [`COPY_SIGNALLED`] evicted uncompleted signals above the
/// fence's completed value before this wait, so reported classes come from the
/// dropped summary combined with kept entries up to the waited value.
pub(crate) const COPY_WAIT_TRUNCATED: u8 = 1 << (COPY_CLASSES + 1);

/// Number of distinct bit combinations [`copy_wait_classes`],
/// [`COPY_BEHIND_TILES`], and [`COPY_WAIT_TRUNCATED`] span.
pub(crate) const COPY_WAIT_SETS: usize = 1 << (COPY_CLASSES + 2);

const _: () = assert!(COPY_CLASSES + 2 <= u8::BITS as usize);

/// Names what a wait for the copy queue was for, for the report:
/// [`copy_wait_classes`], [`COPY_BEHIND_TILES`], and
/// [`COPY_WAIT_TRUNCATED`] bits.
pub(crate) fn copy_wait_classes_name(bits: u8) -> String {
    const NAMES: [&str; COPY_CLASSES] = ["the fed graphics heap", "buffer objects", "taken buffers", "pieces"];
    let names: Vec<&str> = (0..COPY_CLASSES).filter(|&c| bits & copy_wait_classes(c) != 0).map(|c| NAMES[c]).collect();
    let truncated = bits & COPY_WAIT_TRUNCATED != 0;
    let mut name = if names.is_empty() {
        if truncated {
            "of unknown classes (signal history truncated)".to_owned()
        } else {
            "of no class seen not yet run".to_owned()
        }
    } else {
        let mut s = format!("of {}", names.join(" and "));
        if truncated {
            s.push_str(" (signal history truncated; classes incomplete)");
        }
        s
    };
    if bits & COPY_BEHIND_TILES != 0 {
        name.push_str(" (the copy queue behind tile mappings on the graphics queue)");
    }
    name
}

/// The most signals [`COPY_SIGNALLED`] keeps individually before folding
/// the oldest entries into `dropped_up_to` and `dropped_classes`.
const COPY_SIGNALLED_MOST: usize = 1024;

/// Of the copy queue's fence signals `signalled`, those up to `reached`
/// are dropped; returned, what those above it and up to `value` carried,
/// including any evicted uncompleted signals until `reached` catches up past
/// `dropped_up_to`.
pub(crate) fn classes_not_run(signalled: &mut CopySignalled, reached: u64, value: u64) -> u8 {
    while signalled.entries.front().is_some_and(|&(v, _)| v <= reached) {
        signalled.entries.pop_front();
    }
    if reached >= signalled.dropped_up_to {
        signalled.dropped_up_to = 0;
        signalled.dropped_classes = 0;
    }
    signalled.evict_to(COPY_SIGNALLED_MOST);
    if value <= reached {
        return 0;
    }
    let mut bits = if signalled.dropped_up_to > reached {
        signalled.dropped_classes | COPY_WAIT_TRUNCATED
    } else {
        0
    };
    for &(_, entry_bits) in signalled.entries.iter().take_while(|&&(v, _)| v <= value) {
        bits |= entry_bits;
    }
    bits
}

/// The copy queue's fence was signalled `value` for copies that carried
/// `bits`: kept in `signalled`, folding the oldest entries past
/// [`COPY_SIGNALLED_MOST`] into the dropped summary so memory stays bounded
/// without silently dropping uncompleted signal history.
pub(crate) fn copy_signalled(signalled: &mut CopySignalled, value: u64, bits: u8) {
    signalled.evict_to(COPY_SIGNALLED_MOST - 1);
    signalled.entries.push_back((value, bits));
}

fn copy_pending_bits(local: &[u64; 2 * COPY_CLASSES]) -> u8 {
    (0..COPY_CLASSES).filter(|&c| local[2 * c] != 0).fold(0, |b, c| b | copy_wait_classes(c))
}

/// With `PALMLINE_CARD_TIMES`: copies of the classes `local` counts
/// ([`COPY_COUNTS`] layout) were sent to the copy queue.
pub(crate) fn copy_pending(local: &[u64; 2 * COPY_CLASSES]) {
    if !crate::cardzones::times() {
        return;
    }
    let bits = copy_pending_bits(local);
    if bits != 0 {
        COPY_PENDING.fetch_or(bits, Ordering::Relaxed);
    }
}

/// Since the last frame line: per [`CopyClass`], the copies the copy queue
/// was sent and their bytes; then its lists (each an `ExecuteCommandLists`
/// call of its own) and its fence signals.
pub(super) static COPY_COUNTS: [std::sync::atomic::AtomicU64; 2 * COPY_CLASSES + 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2 * COPY_CLASSES + 2];
pub(super) const COPY_LIST_COUNT: usize = 2 * COPY_CLASSES;
pub(super) const COPY_SIGNAL_COUNT: usize = 2 * COPY_CLASSES + 1;

/// What a copy on the copy queue carries (for the counts only).
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum CopyClass {
    /// The fed graphics heap (`crate::heapfeed`).
    Heap = 0,
    /// A buffer object's bytes (`crate::bufobj`, `crate::shadow::owned_sends`).
    Object = 1,
    /// A taken buffer's bytes (`crate::wcheap`, `crate::shadow::owned_sends`).
    Taken = 2,
    /// Pieces' bytes (`crate::pieces`, [`Host::pieces_send`]).
    Pieces = 3,
}

/// How many [`CopyClass`]es there are.
pub(super) const COPY_CLASSES: usize = 4;

/// A copy the copy queue makes ([`Host::copy_send`]): `len` bytes from
/// `offset` of upload buffer `from` to offset `at` of buffer `to` in the
/// card's memory.
pub(crate) struct CopyUp {
    pub(crate) class: CopyClass,
    pub(crate) to: ID3D12Resource,
    pub(crate) from: ID3D12Resource,
    pub(crate) offset: u64,
    pub(crate) at: u64,
    pub(crate) len: u64,
}

/// The bytes of [`Host::zeros`].
pub(crate) const ZEROS_LEN: u64 = 1 << 16;

/// The copies from [`Host::zeros`] that fill `tail` bytes from offset `len`
/// of a buffer with zeros: where in the buffer, and how many bytes, each
/// [`ZEROS_LEN`] at most. None for no tail.
pub(crate) fn zero_pieces(len: u64, tail: u64) -> impl Iterator<Item = (u64, u64)> {
    (0..tail.div_ceil(ZEROS_LEN)).map(move |i| {
        let done = i * ZEROS_LEN;
        (len + done, (tail - done).min(ZEROS_LEN))
    })
}

/// Disjoint ranges `[from, to)` of one buffer by their start, those that
/// touch joined.
/// Borrowed equivalent of [`CopyUp`] so callers can submit without cloning
/// `ID3D12Resource` COM pointers per copy.
pub(crate) struct CopyRef<'a> {
    pub(crate) class: CopyClass,
    pub(crate) to: &'a ID3D12Resource,
    pub(crate) from: &'a ID3D12Resource,
    pub(crate) offset: u64,
    pub(crate) at: u64,
    pub(crate) len: u64,
}

#[derive(Default)]
struct Spans(std::collections::BTreeMap<u64, u64>);

impl Spans {
    /// Add the bytes only if later writes do not already cover all of them.
    /// Reuse the predecessor found by the coverage check. A touching range
    /// on the left can usually grow in place.
    fn add_if_uncovered(&mut self, from: u64, mut to: u64, scratch: &mut Vec<u64>) -> bool {
        use std::ops::Bound::{Excluded, Included};

        let mut extended = None;
        if let Some((&left, end)) = self.0.range_mut(..=from).next_back() {
            if *end >= to {
                return false;
            }
            if *end >= from {
                *end = to;
                extended = Some(left);
            }
        }
        // The predecessor already accounts for a key at `from`. Existing
        // spans never touch, so absorbing a successor cannot reach another.
        scratch.clear();
        scratch.extend(self.0.range((Excluded(from), Included(to))).map(|(&a, _)| a));
        if extended.is_some() && scratch.is_empty() {
            return true;
        }
        for &a in scratch.iter() {
            to = to.max(self.0.remove(&a).unwrap());
        }
        self.0.insert(extended.unwrap_or(from), to);
        true
    }

    /// A conflicting write starts a new run. Leave this run untouched on
    /// failure. Otherwise only the two immediate neighbours can touch.
    fn try_add_disjoint(&mut self, from: u64, mut to: u64) -> bool {
        let start = match self.0.range(..to).next_back() {
            Some((_, &end)) if end > from => return false,
            Some((&left, &end)) if end == from => left,
            _ => from,
        };
        if let Some(right) = self.0.remove(&to) {
            to = right;
        }
        self.0.insert(start, to);
        true
    }
}

// Keep the straightforward, independent operations for the reference planner.
#[cfg(test)]
impl Spans {
    /// Whether one range holds all of `[from, to)`.
    fn covers(&self, from: u64, to: u64) -> bool {
        self.0.range(..=from).next_back().is_some_and(|(_, &end)| end >= to)
    }

    /// Whether a range shares a byte with `[from, to)`.
    fn meets(&self, from: u64, to: u64) -> bool {
        self.0.range(..to).next_back().is_some_and(|(_, &end)| end > from)
    }

    fn add(&mut self, mut from: u64, mut to: u64, scratch: &mut Vec<u64>) {
        if let Some((&a, &b)) = self.0.range(..=from).next_back()
            && b >= from
        {
            from = a;
            to = to.max(b);
        }
        scratch.clear();
        scratch.extend(self.0.range(from..=to).map(|(&a, _)| a));
        for &a in scratch.iter() {
            if let Some(b) = self.0.remove(&a) {
                to = to.max(b);
            }
        }
        self.0.insert(from, to);
    }
}

/// The copies `copies` in the order they were taken, as the copy
/// queue's runs: indices into `copies`, in order. The same bytes are the
/// same offsets of the same buffer (the destinations are buffers of their
/// own: no two alias). A copy all of whose bytes later copies write is left
/// out (those hold later bytes); a copy that writes a byte an earlier copy
/// of the run writes begins the next run, which the queue runs after it.
pub(super) fn copy_runs(copies: &[CopyRef<'_>]) -> Vec<Vec<usize>> {
    copy_runs_core(copies.len(), |i| {
        let c = &copies[i];
        (c.to.as_raw() as usize, c.at, c.len)
    })
}

#[derive(Default)]
struct GenSpans {
    gen_id: u32,
    spans: Spans,
}

// Adapted from CNF-Palmline (72dadfb). Prove that each destination is written
// in ascending, disjoint spans. Different buffers may be interleaved.
// Bound the scan's per-item work and keep the existing planner for all
// other cases, including empty and overflowing spans.
fn ordered_copies(items: &[(usize, u64, u64, u32)]) -> bool {
    let mut ends = [(0usize, 0u64); 8];
    let mut used = 0;
    for &(id, at, end, _) in items {
        if end <= at || end == u64::MAX {
            return false;
        }
        if let Some((_, last)) = ends[..used].iter_mut().find(|(key, _)| *key == id) {
            if at < *last {
                return false;
            }
            *last = end;
        } else {
            if used == ends.len() {
                return false;
            }
            ends[used] = (id, end);
            used += 1;
        }
    }
    true
}

pub(super) fn copy_runs_core(n: usize, get: impl Fn(usize) -> (usize, u64, u64)) -> Vec<Vec<usize>> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![vec![0]];
    }
    thread_local! {
        static COPY_RUNS_SCRATCH: std::cell::RefCell<(
            Vec<(usize, u64, u64, u32)>,
            Vec<u8>,
            Spans,
            FastMap<usize, GenSpans>,
            Vec<u64>,
            u32,
        )> = std::cell::RefCell::new((
            Vec::new(),
            Vec::new(),
            Spans::default(),
            FastMap::default(),
            Vec::new(),
            0,
        ));
    }
    COPY_RUNS_SCRATCH.with(|cell| {
        let (items, state, cluster_spans, run_map, scratch, gen_ctr) = &mut *cell.borrow_mut();
        items.clear();
        if items.capacity() < n {
            items.reserve(n - items.capacity());
        }
        let mut any_zero = false;
        for i in 0..n {
            let (to, at, len) = get(i);
            if len == 0 {
                any_zero = true;
            }
            items.push((to, at, at.saturating_add(len), i as u32));
        }
        if n >= 16 && ordered_copies(items) {
            return vec![(0..n).collect()];
        }
        // Sort by (buffer, start offset) so overlapping intervals on the same
        // buffer are contiguous connected components.
        items.sort_unstable_by_key(|&(to, at, _, _)| (to, at));

        // 0 = dropped (covered by later copies), 1 = kept & disjoint, 2 = kept & clustered.
        state.clear();
        state.resize(n, 1);
        let mut any_clustered = false;
        let mut kept_count = n;

        let mut start = 0usize;
        while start < n {
            let to = items[start].0;
            let mut max_end = items[start].2;
            let mut end = start + 1;
            while end < n && items[end].0 == to {
                let cur_at = items[end].1;
                if cur_at < max_end || (any_zero && cur_at <= max_end) {
                    if items[end].2 > max_end {
                        max_end = items[end].2;
                    }
                    end += 1;
                } else {
                    break;
                }
            }
            let clen = end - start;
            if clen == 1 {
                // Singleton: cannot be covered by or conflict with any other copy.
            } else if clen == 2 && !any_zero {
                let mut a = items[start];
                let mut b = items[start + 1];
                if a.3 > b.3 {
                    std::mem::swap(&mut a, &mut b);
                }
                // `a` is earlier than `b`.
                if b.1 <= a.1 && b.2 >= a.2 {
                    state[a.3 as usize] = 0;
                    kept_count -= 1;
                    // `b` is now alone in this component; stays `1` (disjoint).
                } else {
                    state[a.3 as usize] = 2;
                    state[b.3 as usize] = 2;
                    any_clustered = true;
                }
            } else if !any_zero
                && items[start].1 == items[end - 1].1
                && max_end != u64::MAX
                && items[start..end].iter().all(|item| item.2 == max_end)
            {
                // Sorted starts agree at both ends, and every write ends at
                // max_end. Only the last input write survives. The sort is
                // unstable, so take the greatest original index explicitly.
                let mut last = 0;
                for &(_, _, _, idx) in &items[start..end] {
                    state[idx as usize] = 0;
                    last = last.max(idx as usize);
                }
                state[last] = 1;
                kept_count -= clen - 1;
            } else {
                let cluster = &mut items[start..end];
                cluster.sort_unstable_by(|a, b| b.3.cmp(&a.3));
                cluster_spans.0.clear();
                let mut survivors = 0usize;
                let mut last_survivor = 0usize;
                for &(_, at, end_at, idx) in cluster.iter() {
                    if cluster_spans.add_if_uncovered(at, end_at, scratch) {
                        survivors += 1;
                        last_survivor = idx as usize;
                    } else {
                        state[idx as usize] = 0;
                        kept_count -= 1;
                    }
                }
                if survivors >= 2 {
                    for &(_, _, _, idx) in cluster.iter() {
                        if state[idx as usize] != 0 {
                            state[idx as usize] = 2;
                        }
                    }
                    any_clustered = true;
                } else if survivors == 1 {
                    // Only one copy survived in this component: disjoint in pass 2.
                    state[last_survivor] = 1;
                }
            }
            start = end;
        }

        if kept_count == 0 {
            return Vec::new();
        }
        if !any_clustered {
            let mut only = Vec::with_capacity(kept_count);
            for (i, &st) in state.iter().enumerate() {
                if st != 0 {
                    only.push(i);
                }
            }
            return vec![only];
        }

        // General pass 2: only clustered copies (`state == 2`) touch `run_map`.
        // Generation tagging avoids freeing `BTreeMap`s on every run split.
        *gen_ctr = gen_ctr.wrapping_add(1);
        if *gen_ctr == 0 {
            run_map.clear();
            *gen_ctr = 1;
        }
        // At least one copy survived pass 1.
        let mut runs = vec![Vec::new()];
        for i in 0..n {
            let st = state[i];
            if st == 0 {
                continue;
            }
            if st == 2 {
                let (to, at, len) = get(i);
                let end_at = at.saturating_add(len);
                let entry = run_map.entry(to).or_default();
                if entry.gen_id != *gen_ctr {
                    entry.spans.0.clear();
                    entry.gen_id = *gen_ctr;
                }
                if !entry.spans.try_add_disjoint(at, end_at) {
                    runs.push(Vec::new());
                    *gen_ctr = gen_ctr.wrapping_add(1);
                    if *gen_ctr == 0 {
                        run_map.clear();
                        *gen_ctr = 1;
                    }
                    let first = run_map.entry(to).or_default();
                    first.gen_id = *gen_ctr;
                    first.spans.0.clear();
                    first.spans.0.insert(at, end_at);
                }
            }
            runs.last_mut().unwrap().push(i);
        }
        if run_map.capacity().saturating_mul(std::mem::size_of::<(usize, GenSpans)>()) > KEEP_BYTES {
            run_map.clear();
            run_map.shrink_to_fit();
        }
        runs
    })
}

#[cfg(test)]
mod oversized_generation_tests {
    use crate::host::present::fitting_size;
    use crate::host::present::generation_warning;
    use super::super::present::{downscaled, oversized_generation_warning};

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn an_output_larger_than_its_window_names_the_downscale() {
        // #2445: 4K frames in a 1440p window (a 1440p monitor's whole
        // screen, or a 1440p window on a 4K monitor): two thirds each way,
        // 56% more pixels made than shown.
        let (kw, kh, surplus) = downscaled((3840, 2160), (2560, 1440)).unwrap();
        assert!(close(kw, 2.0 / 3.0) && close(kh, 2.0 / 3.0) && close(surplus, 5.0 / 9.0));
        let said = oversized_generation_warning((3840, 2160), (2560, 1440), OFFERED).unwrap();
        assert!(
            said.starts_with(
                "frame generation is making 3840x2160 frames shown in a 2560x1440 window, which scales them down (to 67% of their width and 67% of their height): 56% of each generated frame's pixels"
            ),
            "{said}"
        );
        assert!(said.contains("PALMLINE_RESOLUTION=2560x1440"), "{said}");
        // 4K in a 1080p window: three quarters.
        assert!(close(
            downscaled((3840, 2160), (1920, 1080)).unwrap().2,
            0.75
        ));
    }

    /// The resolution setting's choices (`palmline_game::settings`).
    const OFFERED: &[(u32, u32)] =
        &[(3840, 2160), (5120, 1440), (3440, 1440), (2560, 1440), (1920, 1080), (1664, 936), (1280, 720)];

    #[test]
    fn the_advice_names_a_size_the_setting_takes_that_the_window_shows_whole() {
        // A framed window on a 1440p screen: the client is not a size the
        // setting takes, and 2560x1440 does not fit in it.
        let said = oversized_generation_warning((3840, 2160), (2560, 1377), OFFERED).unwrap();
        assert!(said.contains("PALMLINE_RESOLUTION=1920x1080 or the F1 Resolution row (#2445)"), "{said}");
        assert!(!said.contains("2560x1377 or"), "{said}");
        // A 1366x768 screen: 1280x720.
        let said = oversized_generation_warning((1920, 1080), (1366, 768), OFFERED).unwrap();
        assert!(said.contains("PALMLINE_RESOLUTION=1280x720"), "{said}");
        // An exact fit is named as it is.
        assert_eq!(fitting_size(OFFERED, (2560, 1440)), Some((2560, 1440)));
        // A wide client takes the widest that fits, by pixels.
        assert_eq!(fitting_size(OFFERED, (5120, 1440)), Some((5120, 1440)));
    }

    #[test]
    fn a_window_no_offered_size_fits_in_is_told_so() {
        let said = oversized_generation_warning((3840, 2160), (1000, 600), OFFERED).unwrap();
        assert!(said.contains("No output size the title offers fits in this window"), "{said}");
        assert!(!said.contains("PALMLINE_RESOLUTION="), "{said}");
        // Sizes not known yet: no number is named.
        let said = oversized_generation_warning((3840, 2160), (2560, 1377), &[]).unwrap();
        assert!(said.contains("a size no larger than the window: PALMLINE_RESOLUTION or"), "{said}");
    }

    #[test]
    fn a_stretched_window_scales_down_only_one_axis() {
        // 4K stretched across a 5120x1440 ultrawide client: scaled up across
        // (all its columns' samples shown), two thirds down.
        let (kw, kh, surplus) = downscaled((3840, 2160), (5120, 1440)).unwrap();
        assert!(close(kw, 1.0) && close(kh, 2.0 / 3.0) && close(surplus, 1.0 / 3.0));
        let said = oversized_generation_warning((3840, 2160), (5120, 1440), OFFERED).unwrap();
        assert!(
            said.contains("(to 100% of their width and 67% of their height): 33%"),
            "{said}"
        );
        // A 5120x1440 output in a 3440x1440 window: across only.
        let (kw, kh, _) = downscaled((5120, 1440), (3440, 1440)).unwrap();
        assert!(close(kw, 3440.0 / 5120.0) && close(kh, 1.0));
    }

    #[test]
    fn an_output_that_fits_its_window_or_an_unknown_size_says_nothing() {
        assert_eq!(downscaled((2560, 1440), (2560, 1440)), None);
        // A 1440p output in a 4K window is scaled up: nothing to say.
        assert_eq!(downscaled((2560, 1440), (3840, 2160)), None);
        assert_eq!(downscaled((3840, 2160), (0, 0)), None);
        assert_eq!(
            oversized_generation_warning((1920, 1080), (2560, 1440), OFFERED),
            None
        );

    }

    /// The gate `frames_generated` consults, with its inputs explicit
    /// (`hwnd`/`size` as the statics hold them, `client` as read from the
    /// window, `offered` as the setting offers): no window, no output size,
    /// an unreadable client, or an output the window shows whole all say
    /// nothing, and only an oversized output in a readable window warns.
    /// The generator-off and generator-supported states never reach the
    /// gate (no frame is generated there); this pins every distinction the
    /// gate itself makes, without writing the process-wide statics.
    #[test]
    fn the_generation_warning_gate_takes_explicit_inputs() {
        fn packed(w: u32, h: u32) -> u64 {
            (u64::from(w) << 32) | u64::from(h)
        }
        // No window yet: nothing to warn into.
        assert_eq!(generation_warning(0, packed(3840, 2160), Some((2560, 1440)), OFFERED), None);
        // A window, but the swap chain has no size yet.
        assert_eq!(generation_warning(1, 0, Some((2560, 1440)), OFFERED), None);
        // Window and size, but the client area cannot be read.
        assert_eq!(generation_warning(1, packed(3840, 2160), None, OFFERED), None);
        // An output the window shows whole (scaled up, or exact fit): the
        // supported case says nothing.
        assert_eq!(generation_warning(1, packed(2560, 1440), Some((3840, 2160)), OFFERED), None);
        assert_eq!(generation_warning(1, packed(2560, 1440), Some((2560, 1440)), OFFERED), None);
        // Oversized output in a readable window: the warning, naming the
        // largest offered size the window shows whole.
        let said = generation_warning(1, packed(3840, 2160), Some((2560, 1440)), OFFERED).unwrap();
        assert!(said.contains("PALMLINE_RESOLUTION=2560x1440"), "{said}");
    }
}

#[cfg(test)]
mod copy_wait_classes_tests {
    use super::*;

    #[test]
    fn a_wait_is_for_the_classes_of_the_signals_above_the_reached_value_and_up_to_its_own() {
        let heap = copy_wait_classes(CopyClass::Heap as usize);
        let pieces = copy_wait_classes(CopyClass::Pieces as usize);
        let objects = copy_wait_classes(CopyClass::Object as usize);
        let mut s = CopySignalled::new();
        for (v, bits) in [(1, objects), (2, heap), (3, pieces | COPY_BEHIND_TILES), (4, objects)] {
            copy_signalled(&mut s, v, bits);
        }
        // Reached 1: signals 2 and 3 not run for a wait at 3; 4 is above the wait.
        assert_eq!(classes_not_run(&mut s, 1, 3), heap | pieces | COPY_BEHIND_TILES);
        assert_eq!(s.entries.front().map(|&(v, _)| v), Some(2));
        // Everything reached: nothing not run, and the reached signals are dropped.
        assert_eq!(classes_not_run(&mut s, 4, 4), 0);
        assert!(s.entries.is_empty());
    }

    #[test]
    fn the_signals_kept_are_bounded() {
        let mut s = CopySignalled::new();
        s.entries = (1..=COPY_SIGNALLED_MOST as u64 + 10).map(|v| (v, 1)).collect();
        assert_eq!(classes_not_run(&mut s, 0, 0), 0);
        assert_eq!(s.entries.len(), COPY_SIGNALLED_MOST);
        assert_eq!(s.dropped_up_to, 10);
    }

    #[test]
    fn signals_never_waited_for_stay_bounded() {
        let mut s = CopySignalled::new();
        for v in 1..=3 * COPY_SIGNALLED_MOST as u64 {
            copy_signalled(&mut s, v, 1);
        }
        assert_eq!(s.entries.len(), COPY_SIGNALLED_MOST);
        // The newest are the ones kept.
        assert_eq!(s.entries.back().map(|&(v, _)| v), Some(3 * COPY_SIGNALLED_MOST as u64));
        assert_eq!(s.entries.front().map(|&(v, _)| v), Some(2 * COPY_SIGNALLED_MOST as u64 + 1));
        assert_eq!(s.dropped_up_to, 2 * COPY_SIGNALLED_MOST as u64);
    }

    #[test]
    fn uncompleted_signals_past_cap_preserve_dropped_classes_and_mark_truncation() {
        let heap = copy_wait_classes(CopyClass::Heap as usize);
        let pieces = copy_wait_classes(CopyClass::Pieces as usize);
        let objects = copy_wait_classes(CopyClass::Object as usize);
        let mut s = CopySignalled::new();

        let overflow = 12u64;
        let evicted = overflow + 1;
        let wait_at = COPY_SIGNALLED_MOST as u64 + overflow;
        for v in 1..=evicted {
            copy_signalled(&mut s, v, heap);
        }
        for v in (evicted + 1)..=wait_at {
            copy_signalled(&mut s, v, pieces);
        }
        copy_signalled(&mut s, wait_at + 1, objects);
        assert_eq!(s.dropped_up_to, evicted);

        // Wait beyond the oldest dropped value preserves evicted classes and marks truncation,
        // while ignoring signals above the waited value.
        let bits = classes_not_run(&mut s, 0, wait_at);
        assert_eq!(bits, heap | pieces | COPY_WAIT_TRUNCATED);
        assert_eq!(bits & objects, 0);
        let name = copy_wait_classes_name(bits);
        assert!(name.contains("fed graphics heap") && name.contains("pieces") && name.contains("truncated"), "{name}");

        // A wait whose fence falls inside the dropped horizon never returns empty.
        assert_eq!(classes_not_run(&mut s, 0, 5), heap | COPY_WAIT_TRUNCATED);

        // Once the fence completes past the dropped horizon, truncation clears cleanly.
        let exact = classes_not_run(&mut s, evicted, wait_at);
        assert_eq!(exact, pieces);

        // Overflow with zero class bits still marks truncation rather than claiming no classes.
        let mut empty = CopySignalled::new();
        for v in 1..=COPY_SIGNALLED_MOST as u64 + 50 {
            copy_signalled(&mut empty, v, 0);
        }
        let empty_bits = classes_not_run(&mut empty, 0, COPY_SIGNALLED_MOST as u64 + 50);
        assert_eq!(empty_bits, COPY_WAIT_TRUNCATED);
        let empty_name = copy_wait_classes_name(empty_bits);
        assert!(empty_name.contains("unknown classes") && empty_name.contains("truncated"), "{empty_name}");
    }

    #[test]
    fn copy_pending_bits_match_nonzero_copy_counts_only() {
        let mut local = [0u64; 2 * COPY_CLASSES];
        assert_eq!(copy_pending_bits(&local), 0);
        local[2 * CopyClass::Taken as usize + 1] = 4096;
        assert_eq!(copy_pending_bits(&local), 0);
        local[2 * CopyClass::Heap as usize] = 3;
        local[2 * CopyClass::Pieces as usize] = 1;
        assert_eq!(
            copy_pending_bits(&local),
            copy_wait_classes(CopyClass::Heap as usize) | copy_wait_classes(CopyClass::Pieces as usize)
        );
    }

    #[test]
    fn names_say_the_classes_and_the_tile_wait() {
        let heap = copy_wait_classes(CopyClass::Heap as usize);
        let bits = heap | copy_wait_classes(CopyClass::Pieces as usize);
        assert_eq!(copy_wait_classes_name(bits), "of the fed graphics heap and pieces");
        assert!(copy_wait_classes_name(bits | COPY_BEHIND_TILES).ends_with("tile mappings on the graphics queue)"));
        assert_eq!(copy_wait_classes_name(0), "of no class seen not yet run");
        assert_eq!(
            copy_wait_classes_name(COPY_WAIT_TRUNCATED),
            "of unknown classes (signal history truncated)"
        );
        assert_eq!(
            copy_wait_classes_name(heap | COPY_WAIT_TRUNCATED),
            "of the fed graphics heap (signal history truncated; classes incomplete)"
        );
    }
}

#[cfg(test)]
mod copy_runs_tests {
    use super::*;

    /// A tail's zeros come in pieces of the zeros' size at most, end to
    /// end from the upload's end, all of the tail and nothing past it.
    #[test]
    fn zero_pieces_cover_the_tail_and_nothing_else() {
        assert_eq!(zero_pieces(1024, 0).count(), 0);
        assert_eq!(zero_pieces(1024, 64_512).collect::<Vec<_>>(), [(1024, 64_512)]);
        assert_eq!(zero_pieces(0, ZEROS_LEN).collect::<Vec<_>>(), [(0, ZEROS_LEN)]);
        assert_eq!(
            zero_pieces(100, 2 * ZEROS_LEN + 7).collect::<Vec<_>>(),
            [(100, ZEROS_LEN), (100 + ZEROS_LEN, ZEROS_LEN), (100 + 2 * ZEROS_LEN, 7)]
        );
    }

    #[test]
    fn copy_spans_bridge_neighbours_and_reject_conflicts_without_mutating() {
        let mut spans = Spans::default();
        let mut scratch = Vec::new();
        for start in [0, 8, 16, 24] {
            assert!(spans.try_add_disjoint(start, start + 4));
        }
        assert!(spans.try_add_disjoint(4, 8));
        assert!(!spans.try_add_disjoint(11, 16));
        assert_eq!(spans.0, [(0, 12), (16, 20), (24, 28)].into());
        assert!(spans.add_if_uncovered(10, 24, &mut scratch));
        assert!(!spans.add_if_uncovered(0, 28, &mut scratch));
        assert_eq!(spans.0, [(0, 28)].into());
    }

    #[test]
    fn repeated_copy_spans_keep_the_last_input_index() {
        let mut batch = Vec::new();
        for _ in 0..32 {
            batch.extend([(1, 12, 7), (2, 12, 7), (1, 19, 7)]);
        }
        let runs = copy_runs_core(batch.len(), |i| batch[i]);
        assert_eq!(runs, vec![vec![93, 94, 95]]);
        assert_eq!(runs, copy_runs_ref(&batch));

        // A shorter write at the same start, a partial overlap, and
        // an empty span must retain the general planner's semantics.
        for tail in [(1, 12, 5), (1, 18, 3), (1, 19, 0)] {
            batch.push(tail);
            assert_eq!(copy_runs_core(batch.len(), |i| batch[i]), copy_runs_ref(&batch));
            batch.pop();
        }
    }

    fn copy_runs_ref(copies: &[(usize, u64, u64)]) -> Vec<Vec<usize>> {
        if copies.is_empty() {
            return Vec::new();
        }
        if copies.len() == 1 {
            return vec![vec![0]];
        }
        let mut later: std::collections::HashMap<usize, Spans> = std::collections::HashMap::new();
        let mut kept = vec![false; copies.len()];
        let mut scratch = Vec::new();
        for (i, &(to, at, len)) in copies.iter().enumerate().rev() {
            let later = later.entry(to).or_default();
            if !later.covers(at, at + len) {
                kept[i] = true;
                later.add(at, at + len, &mut scratch);
            }
        }
        let mut runs: Vec<Vec<usize>> = Vec::new();
        let mut run: std::collections::HashMap<usize, Spans> = std::collections::HashMap::new();
        for (i, &(to, at, len)) in copies.iter().enumerate().filter(|(i, _)| kept[*i]) {
            if runs.is_empty() || run.get(&to).is_some_and(|s| s.meets(at, at + len)) {
                runs.push(Vec::new());
                run.clear();
            }
            run.entry(to).or_default().add(at, at + len, &mut scratch);
            if let Some(last) = runs.last_mut() {
                last.push(i);
            }
        }
        runs
    }

    #[test]
    fn ordered_copies_preserve_interleaved_destinations_and_reject_ambiguity() {
        let mut batch: Vec<_> = (0..128u64).map(|i| ((i % 8) as usize, i / 8 * 4, 4)).collect();
        let check = |batch: &[(usize, u64, u64)], ordered| {
            let items: Vec<_> = batch.iter().enumerate()
                .map(|(i, &(id, at, len))| (id, at, at.saturating_add(len), i as u32))
                .collect();
            assert_eq!(ordered_copies(&items), ordered);
            assert_eq!(copy_runs_core(batch.len(), |i| batch[i]), copy_runs_ref(batch));
        };
        check(&batch, true);
        for tail in [(0, 63, 4), (0, 0, 4), (8, 64, 4), (0, 64, 0)] {
            batch.push(tail);
            check(&batch, false);
            batch.pop();
        }
        assert!(!ordered_copies(&[(0, u64::MAX - 1, u64::MAX, 0)]));
    }

    #[test]
    fn copy_runs_matches_reference_fuzz() {
        let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
        let mut next = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let fixed: Vec<Vec<(usize, u64, u64)>> = vec![
            vec![],
            vec![(1, 0, 16)],
            vec![(1, 0, 20), (1, 0, 10), (1, 10, 10)],
            vec![(1, 5, 10), (1, 0, 10), (1, 10, 10)],
            vec![(1, 0, 10), (1, 10, 10), (1, 5, 10)],
            vec![(1, 5, 0), (1, 0, 5), (1, 5, 10)],
            vec![(1, 0, 5), (1, 5, 0), (1, 5, 10)],
            vec![(1, 0, 10), (2, 0, 10), (1, 0, 10), (3, 0, 10)],
        ];
        for case in &fixed {
            let expected = copy_runs_ref(case);
            let actual = copy_runs_core(case.len(), |i| case[i]);
            assert_eq!(actual, expected, "fixed case failed: {case:?}");
        }
        for _ in 0..2000 {
            let n = (next() % 40) as usize;
            let bufs = 1 + (next() % 5) as usize;
            let max_off = 1 + (next() % 64);
            let mut case = Vec::with_capacity(n);
            for _ in 0..n {
                let to = 1 + (next() as usize % bufs);
                let at = next() % max_off;
                let len = if next() % 20 == 0 { 0 } else { 1 + (next() % 16) };
                case.push((to, at, len));
            }
            let expected = copy_runs_ref(&case);
            let actual = copy_runs_core(case.len(), |i| case[i]);
            assert_eq!(actual, expected, "fuzz case failed: {case:?}");
        }
    }
}

/// The report's line of the copy queue, per frame: copies and
/// megabytes by [`CopyClass`], lists and fence signals, and the host
/// submissions put behind it ([`Host::behind_copies`]) with those it had
/// not reached. Said only when there is something to say.
pub(crate) fn copy_line(frames: f64) {
    let c: [u64; 2 * COPY_CLASSES + 2] = std::array::from_fn(|i| COPY_COUNTS[i].swap(0, Ordering::Relaxed));
    let waits = COPY_WAITS.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    crate::record_stats::report(frames, &c[..2 * COPY_CLASSES]);
    let skips = take_early_skips();
    if c.iter().all(|&v| v == 0) && waits == [0, 0] && skips == [0, 0] {
        return;
    }
    let n = |v: u64| v as f64 / frames;
    let mb = |v: u64| v as f64 / 1e6 / frames;
    let class = |k: CopyClass| (n(c[2 * k as usize]), mb(c[2 * k as usize + 1]));
    let [h, o, t, w] = [CopyClass::Heap, CopyClass::Object, CopyClass::Taken, CopyClass::Pieces].map(class);
    // With `PALMLINE_CARD_TIMES` an INFO line: what the copy queue carries over the bus each frame.
    macro_rules! copy_say {
        ($($t:tt)*) => {
            if crate::cardzones::times() { tracing::info!($($t)*) } else { tracing::debug!($($t)*) }
        };
    }
    copy_say!(
        "the copy queue per frame: copies sent (MB) of the fed graphics heap {:.1} ({:.2}), of buffer objects {:.1} \
         ({:.2}), of taken buffers {:.1} ({:.2}), of pieces {:.1} ({:.2}); {:.1} lists, {:.1} fence \
         signals; host submissions put behind it {:.1}, of them {:.1} it had not reached; early feed skipped: busy {:.2}, live {:.2}",
        h.0,
        h.1,
        o.0,
        o.1,
        t.0,
        t.1,
        w.0,
        w.1,
        n(c[COPY_LIST_COUNT]),
        n(c[COPY_SIGNAL_COUNT]),
        n(waits[0]),
        n(waits[1]),
        n(skips[0]),
        n(skips[1]),
    );
}
