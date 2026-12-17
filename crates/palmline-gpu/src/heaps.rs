//! Host buffers cut from heaps of ours, for the buffers a frame makes and
//! lets go.
//!
//! A committed buffer is an allocation of the graphics kernel's on
//! Microsoft's runtime (`crate::made`): made and freed every frame by the
//! hundred, they keep the card at paging work. A placed buffer is a piece of
//! a heap that stays: making one maps nothing, and letting it go gives its
//! piece back for the next. vkd3d-proton cuts its buffers so by itself.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a
//! buffer on; it is given back when the host destroys the buffer, by a
//! private-data object of the buffer's that the host releases then (as
//! `crate::host`'s `Gone`). The layer lets a buffer go only once the
//! submissions that name it have finished (`crate::host::retire`, a list's
//! reset), so a piece is never taken again while the card may use it.
//!
//! What a piece holds when it is taken again is what the buffer before it
//! held: a committed buffer starts zeroed, a placed one does not. So only
//! buffers whose taker writes every byte it reads later are cut here: upload
//! memory the CPU fills, read-back buffers a copy fills, ray tracing's
//! structures, scratch, decoded inputs, instance arrays and compacted sizes
//! (zeroed by their maker), a list's indirect arguments, and buffer objects'
//! uploaded copies, whose every byte of the object goes up before their
//! first use (`crate::shadow`'s `Shadow::uploaded_copy`). Other host copies
//! of title memory, which are read where nothing was written, stay committed
//! (the fed graphics heap's is placed over a heap of its own, new and
//! zeroed: `Host::uav_buffer_in_heap`).
//!
//! A piece may also be taken with no buffer in it ([`Tiles`]): the memory
//! that tiles of a reserved buffer are mapped to, ray tracing's structure
//! memory and positions' pool (`crate::sparse`), whose takers write every
//! byte before it is read too.
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. A heap
//! with every piece free is released, but for one spare of each kind kept
//! empty for the next buffers: made and let go every frame, they would
//! otherwise make and release a heap at the boundary, also while the card's
//! use is past the layer's target, where it stays on a small card. So
//! memory the reserved buffers give back is the card's again, but for one
//! heap. On a small card whose use is at or past the layer's target, a spare
//! of the card's memory that stayed empty for [`SPARE_IDLE`] goes back too
//! ([`trim_idle_card_spare`]). A heap's number stays its own while it lives
//! (pieces name it); a released
//! one's number is taken by the next heap made. Releasing is safe once every
//! piece is free: a buffer's piece is given back when the host destroys the
//! buffer, and a [`Tiles`] only once no tile is mapped to it and no
//! submission may use it.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made with no lock held; the heap is
//! installed under the lock afterwards, its number looked for again there
//! ([`take`]). A heap is released after the lock is let go ([`put_back`]).
//!
//! The opt-in RT split and timed spare release are adapted under GPL-3.0-or-later
//! from sousanamain/palmline (91ab133c). Only the Brief spare expires here.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// A heap's default size, and the largest buffer cut from one (larger ones are
/// committed, as before).
const HEAP: u64 = 128 << 20;
const MOST: u64 = 32 << 20;
const CARD_HEAP_MIN_MB: u64 = 16;
const CARD_HEAP_MAX_MB: u64 = 128;

/// Parses optional `PALMLINE_CARD_HEAP_MB` into `(heap_bytes, most_bytes, overridden)`.
/// Unset, empty, or invalid values keep `(128 MiB, 32 MiB, false)`.
/// Valid values clamp to `16..=128` MiB and cap `most` to `min(32 MiB, heap / 2)`
/// so at least two max-sized buffers fit per heap and larger buffers fall back to
/// committed allocations.
fn parse_card_heap_mb(raw: Option<&str>) -> (u64, u64, bool) {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (HEAP, MOST, false);
    };
    let Ok(mb) = s.parse::<u64>() else {
        tracing::warn!("PALMLINE_CARD_HEAP_MB: {s:?} is not a positive integer MB; keeping default {} MB", HEAP >> 20);
        return (HEAP, MOST, false);
    };
    if mb == 0 {
        tracing::warn!("PALMLINE_CARD_HEAP_MB: 0 is invalid; keeping default {} MB", HEAP >> 20);
        return (HEAP, MOST, false);
    }
    let clamped = mb.clamp(CARD_HEAP_MIN_MB, CARD_HEAP_MAX_MB);
    if clamped != mb {
        tracing::warn!(
            requested_mb = mb,
            clamped_mb = clamped,
            "PALMLINE_CARD_HEAP_MB: {mb} is out of range ({CARD_HEAP_MIN_MB}..={CARD_HEAP_MAX_MB} MiB); clamping to {clamped} MiB"
        );
    }
    let heap = clamped << 20;
    let most = MOST.min(heap / 2);
    (heap, most, true)
}

fn card_heap_sizes() -> (u64, u64) {
    static SIZES: OnceLock<(u64, u64)> = OnceLock::new();
    *SIZES.get_or_init(|| {
        let (heap, most, overridden) = parse_card_heap_mb(std::env::var("PALMLINE_CARD_HEAP_MB").ok().as_deref());
        if overridden && (heap, most) != (HEAP, MOST) {
            let most_whole = most >> 20;
            let most_half = (most & ((1 << 20) - 1)) != 0;
            tracing::info!(
                heap_mb = heap >> 20,
                most_mb = format_args!("{most_whole}{}", if most_half { ".5" } else { "" }),
                "placed buffers: Kind::Card heap size overridden via PALMLINE_CARD_HEAP_MB"
            );
        }
        (heap, most)
    })
}

fn heap_bytes(kind: Kind) -> u64 {
    if kind == Kind::Card { card_heap_sizes().0 } else { HEAP }
}

fn most_bytes(kind: Kind) -> u64 {
    if kind == Kind::Card { card_heap_sizes().1 } else { MOST }
}

#[cfg(test)]
pub(crate) fn largest_card_piece() -> u64 {
    most_bytes(Kind::Card)
}

/// The piece a buffer of `size` bytes takes (whole 64 KiB steps) given a `most` cap;
/// `None` where it is larger than `most` (the caller commits it).
fn piece_len_for(size: u64, most: u64) -> Option<u64> {
    let len = size.max(1).next_multiple_of(STEP);
    (len <= most).then_some(len)
}

/// The piece a buffer of `size` bytes takes for `kind` (whole 64 KiB steps); `None`
/// where it is larger than `most_bytes(kind)` (the caller commits it).
fn piece_len(kind: Kind, size: u64) -> Option<u64> {
    piece_len_for(size, most_bytes(kind))
}
/// What a buffer is placed on (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;

/// Where a buffer's memory is and how it is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Kind {
    /// The card's memory; shaders may write it.
    Card = 0,
    /// Upload memory, mapped for writing.
    Upload = 1,
    /// Read-back memory.
    ReadBack = 2,
    /// System memory the CPU maps (write-back) and shaders read and write
    /// (`Host::shared_buffer`'s).
    Shared = 3,
    /// Device-local scratch, decoded inputs and instance arrays held by RT lists.
    Brief = 4,
}

const KINDS: usize = Kind::Brief as usize + 1;
const BRIEF_IDLE: Duration = Duration::from_secs(30);
static CARD_SPLIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn card_split_in(value: Option<&std::ffi::OsStr>) -> bool {
    palmline_core::switch::word_in("PALMLINE_CARD_SPLIT", value, &["0", "1"]) == Some("1")
}

/// Whether RT lists get their own pool for transient device-local buffers.
pub(crate) fn card_split() -> bool {
    *CARD_SPLIT.get_or_init(|| card_split_in(std::env::var_os("PALMLINE_CARD_SPLIT").as_deref()))
}

impl Kind {
    /// Where its heaps lie, for `crate::hostmem`.
    fn place(self) -> crate::hostmem::Place {
        match self {
            Kind::Card | Kind::Brief => crate::hostmem::Place::Card,
            _ => crate::hostmem::Place::Pc,
        }
    }
}

struct Heap<T = ID3D12Heap> {
    heap: T,
    size: u64,
    free: Free,
    /// Since when it is empty, for a heap of the card's memory; `None` while
    /// a piece of it is taken.
    empty_since: Option<std::time::Instant>,
}

impl<T> Heap<T> {
    fn empty(&self) -> bool {
        self.free.empty(self.size)
    }
}

/// A heap's free pieces, apart from the heap (no device needed to test them).
struct Free {
    /// Offset to length, none touching another.
    pieces: BTreeMap<u64, u64>,
    /// Their bytes.
    bytes: u64,
}

impl Free {
    /// A new heap of `size` bytes whose first piece, `len` bytes at 0, is taken.
    fn first_taken(size: u64, len: u64) -> Free {
        let mut pieces = BTreeMap::new();
        if size > len {
            pieces.insert(len, size - len);
        }
        Free {
            pieces,
            bytes: size - len,
        }
    }

    /// The first free piece at least `len` long: its offset and length.
    fn fit(&self, len: u64) -> Option<(u64, u64)> {
        self.pieces
            .iter()
            .find(|&(_, &n)| n >= len)
            .map(|(&at, &n)| (at, n))
    }

    /// `len` bytes taken from the front of the free piece of `n` at `at` ([`Free::fit`]'s).
    fn take(&mut self, at: u64, n: u64, len: u64) {
        self.pieces.remove(&at);
        if n > len {
            self.pieces.insert(at + len, n - len);
        }
        self.bytes -= len;
    }

    /// A piece free again: joined with the free pieces beside it.
    fn give_back(&mut self, mut at: u64, mut len: u64) {
        self.bytes += len;
        if let Some((&before, &n)) = self.pieces.range(..at).next_back()
            && before + n == at
        {
            self.pieces.remove(&before);
            at = before;
            len += n;
        }
        if let Some(&n) = self.pieces.get(&(at + len)) {
            self.pieces.remove(&(at + len));
            len += n;
        }
        self.pieces.insert(at, len);
    }

    /// Every piece of a heap of `size` bytes is free.
    fn empty(&self, size: u64) -> bool {
        self.bytes == size
    }
}

/// How long memory pressure is given to ease before another heap is asked
/// for after one could not be made for lack of memory.
const HEAP_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Whether heaps of a kind may be made. Out of memory pauses creation for
/// [`HEAP_RETRY_DELAY`] and then lets one retry through at a time; any other
/// failure stops it for good. Before, one failure stopped it for good
/// whatever it was: after a single moment of memory pressure every later
/// buffer of that kind was committed for the rest of the run, so the card's
/// memory was used differently from the first minutes on.
///
/// The number is the attempt's epoch: an attempt begun before a failure
/// cannot move the deadline or reopen creation, whichever order the
/// outstanding ones finish in.
enum HeapCreation {
    Ready(u64),
    Cooling(u64, Instant),
    Retrying(u64),
    Refused,
}

/// What a failed creation has to say, once per change of state.
#[derive(Debug, PartialEq, Eq)]
enum CreationNotice {
    OutOfMemory,
    Refused,
}

impl HeapCreation {
    /// The epoch of an attempt allowed now, if one is. The caller holds the
    /// pool's lock.
    fn begin(&mut self, now: impl FnOnce() -> Instant) -> Option<u64> {
        match *self {
            Self::Ready(epoch) => Some(epoch),
            Self::Cooling(epoch, until) if now() >= until => {
                *self = Self::Retrying(epoch);
                Some(epoch)
            }
            _ => None,
        }
    }

    /// The attempt of epoch `attempt` failed with `error`.
    fn failed(&mut self, attempt: u64, error: Option<HRESULT>, now: impl FnOnce() -> Instant) -> Option<CreationNotice> {
        if matches!(self, Self::Refused) {
            return None;
        }
        if error != Some(HRESULT(crate::object::E_OUTOFMEMORY)) {
            *self = Self::Refused;
            return Some(CreationNotice::Refused);
        }
        let notice = match *self {
            Self::Ready(epoch) if epoch == attempt => Some(CreationNotice::OutOfMemory),
            Self::Retrying(epoch) if epoch == attempt => None,
            _ => return None,
        };
        *self = Self::Cooling(attempt.wrapping_add(1), now() + HEAP_RETRY_DELAY);
        notice
    }

    /// The attempt of epoch `attempt` made its heap: whether that ended a
    /// pause.
    fn succeeded(&mut self, attempt: u64) -> bool {
        if matches!(*self, Self::Retrying(epoch) if epoch == attempt) {
            *self = Self::Ready(attempt);
            true
        } else {
            false
        }
    }

    /// A heap of the kind was just released: memory went back to the
    /// driver, so a paused kind may retry at once instead of at the end of
    /// its pause.
    fn relieved(&mut self, now: Instant) {
        if let Self::Cooling(epoch, until) = *self
            && now < until
        {
            *self = Self::Cooling(epoch, now);
        }
    }
}

struct Pool<T = ID3D12Heap> {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap<T>>>,
    /// Whether another heap of this kind may be made now.
    creation: HeapCreation,
    /// Slot and time of the last piece's return, only for the Brief pool.
    brief_spare: Option<(usize, Instant)>,
}
// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Pool {}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum HeapRequest<T> {
    Existing(T, usize, u64),
    Grow(u64),
}

impl<T: Clone> Pool<T> {
    /// Take an existing fit before consulting the growth cooldown.
    fn request(&mut self, len: u64, now: impl FnOnce() -> Instant) -> Option<HeapRequest<T>> {
        let fullest = self
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref()?;
                let (at, n) = h.free.fit(len)?;
                Some((h.free.bytes, i, at, n))
            })
            .min_by_key(|&(free, ..)| free);
        if let Some((_, i, at, n)) = fullest
            && let Some(h) = self.heaps[i].as_mut()
        {
            h.free.take(at, n, len);
            h.empty_since = None;
            if self.brief_spare.is_some_and(|(slot, _)| slot == i) {
                self.brief_spare = None;
            }
            return Some(HeapRequest::Existing(h.heap.clone(), i, at));
        }
        self.creation.begin(now).map(HeapRequest::Grow)
    }
}

static POOLS: Mutex<[Pool; KINDS]> = Mutex::new([const { Pool::new() }; KINDS]);

#[cfg(test)]
pub(crate) static CARD_POOL_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), oversized Card buffers committed instead, heaps released.
static COUNT: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

fn pools() -> std::sync::MutexGuard<'static, [Pool; KINDS]> {
    POOLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A piece of `len` bytes of a heap of `kind`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room.
///
/// `POOLS` protects the table only: the heap is made with no lock held, so
/// that a creation (a driver call of [`heap_bytes`] — 128 MiB by default, or
/// `PALMLINE_CARD_HEAP_MB` for [`Kind::Card`]) never holds up the buffers the
/// host gives back ([`put_back`]) or another take that finds room. The made
/// heap is then installed under the lock, in a free number looked for again
/// (one may have been released meanwhile), with its first piece cut from it.
/// A heap is in `POOLS` only once installed, so nothing cuts from it or
/// releases it before. Two takes short of room at once can make a heap each.
/// Out of memory pauses growth of that kind and admits one retry at a time.
#[track_caller]
fn take(device: &ID3D12Device, kind: Kind, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    let attempt = match pools()[kind as usize].request(len, Instant::now)? {
        HeapRequest::Existing(heap, number, at) => return Some((heap, number, at)),
        HeapRequest::Grow(attempt) => attempt,
    };
    let heap_size = heap_bytes(kind);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: heap_size,
        Properties: match kind {
            Kind::Card | Kind::Brief => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Kind::Upload => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            Kind::ReadBack => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            Kind::Shared => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    // (Also a retry after out of memory's rest: none on a removed device.)
    if crate::host::lost() {
        return None;
    }
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        // (Before the pools' lock: it may end the run.)
        if let Err(e) = &made
            && crate::host::creation_lost(e, "a heap of placed buffers' creation")
        {
            return None;
        }
        let error = made.err().map(|err| err.code());
        let notice = pools()[kind as usize].creation.failed(attempt, error, Instant::now);
        match notice {
            Some(CreationNotice::OutOfMemory) => tracing::warn!(
                kind = kind as usize,
                cooldown = ?HEAP_RETRY_DELAY,
                "out of memory making a heap for placed buffers: heaps of this kind paused, buffers committed meanwhile"
            ),
            Some(CreationNotice::Refused) => tracing::warn!(
                kind = kind as usize,
                ?error,
                "no heap for placed buffers: buffers of this kind are committed from now on"
            ),
            None => (),
        }
        return None;
    };
    crate::made::at("heap of placed buffers", heap_size);
    crate::hostmem::heap_of_pieces(kind.place(), heap_size);
    crate::residency::set_heap(
        device,
        &heap,
        if kind.place() == crate::hostmem::Place::Card {
            crate::residency::Priority::Critical
        } else {
            crate::residency::Priority::Low
        },
    );
    crate::host::name(&heap, || "a heap of placed buffers".into());
    let made = Heap {
        heap: heap.clone(),
        size: heap_size,
        free: Free::first_taken(heap_size, len),
        empty_since: None,
    };
    let mut pools = pools();
    let pool = &mut pools[kind as usize];
    let number = match pool.heaps.iter().position(Option::is_none) {
        Some(i) => {
            pool.heaps[i] = Some(made);
            i
        }
        None => {
            pool.heaps.push(Some(made));
            pool.heaps.len() - 1
        }
    };
    let recovered = pool.creation.succeeded(attempt);
    drop(pools);
    if recovered {
        tracing::info!(kind = kind as usize, "heaps for placed buffers made again");
    }
    Some((heap, number, 0))
}

/// Gives a placed buffer's piece back ([`put_back`]), counted.
fn give(kind: Kind, heap: usize, at: u64, len: u64) {
    put_back(kind, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

/// A piece free again: joined with the free pieces beside it. A heap it
/// leaves empty is released unless it is its kind's spare (module comment,
/// "Heaps go back").
fn put_back(kind: Kind, heap: usize, at: u64, len: u64) {
    let released = pools()[kind as usize].put_back(kind, heap, at, len, Instant::now);
    if let Some(h) = released {
        release(kind, h);
        pools()[kind as usize].creation.relieved(Instant::now());
    }
}

impl<T> Pool<T> {
    const fn new() -> Self {
        Self { heaps: Vec::new(), creation: HeapCreation::Ready(0), brief_spare: None }
    }

    fn put_back(&mut self, kind: Kind, heap: usize, at: u64, len: u64, now: impl FnOnce() -> Instant) -> Option<Heap<T>> {
        let h = self.heaps.get_mut(heap)?.as_mut()?;
        h.free.give_back(at, len);
        if kind == Kind::Card && h.empty() && h.empty_since.is_none() {
            h.empty_since = Some(std::time::Instant::now());
        }
        if !h.empty() {
            return None;
        }
        if self.heaps.iter().enumerate().any(|(i, h)| i != heap && h.as_ref().is_some_and(Heap::empty)) {
            return self.heaps[heap].take();
        }
        if kind == Kind::Brief {
            self.brief_spare = Some((heap, now()));
        }
        None
    }
}

/// Called once a second during presentation. No pool lock until an RT allocation
/// has enabled the split, and no search through in-use heaps.
pub(crate) fn second(now: Instant) {
    if CARD_SPLIT.get() == Some(&true) {
        sweep_brief(&POOLS, now, |heap| release(Kind::Brief, heap));
    }
}

fn sweep_brief<T>(table: &Mutex<[Pool<T>; KINDS]>, now: Instant, retire: impl FnOnce(Heap<T>)) {
    let expired = {
        let mut pools = table.lock().unwrap_or_else(|e| e.into_inner());
        let pool = &mut pools[Kind::Brief as usize];
        let Some((slot, since)) = pool.brief_spare else { return };
        if now.saturating_duration_since(since) < BRIEF_IDLE || !pool.heaps[slot].as_ref().is_some_and(Heap::empty) {
            return;
        }
        pool.brief_spare = None;
        pool.heaps[slot].take()
    };
    if let Some(h) = expired {
        retire(h);
    }
}

/// A heap taken out of its pool, released with no lock held: the host's
/// release of the heap, counted. The bytes stay charged until it is dropped,
/// even after its slot has been reused.
struct ReleasedHeap {
    kind: Kind,
    _heap: Heap,
}

impl Drop for ReleasedHeap {
    fn drop(&mut self) {
        crate::hostmem::heap_of_pieces_gone(self.kind.place(), self._heap.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
    }
}

fn release(kind: Kind, heap: Heap) {
    let released = ReleasedHeap { kind, _heap: heap };
    if kind == Kind::Brief {
        // List holds protect individual pieces through completion. The idle
        // timer only selects a spare. Both spare and surplus heaps go through
        // the submission gate outside POOLS, since retire can drop inline.
        crate::host::retire(released);
    }
}

/// How long the card's spare must have stayed empty before
/// [`trim_idle_card_spare`] lets it go: buffers made every frame keep reusing
/// it meanwhile.
const SPARE_IDLE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a heap empty since `since` has stayed so for [`SPARE_IDLE`] at `now`.
fn spare_idle(since: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    since.is_some_and(|since| now.saturating_duration_since(since) >= SPARE_IDLE)
}

/// Once a second (`crate::host` sweep): on a small card whose use is at or
/// past the layer's target, the empty spare heap of the card's memory (128
/// MiB) that stayed empty for [`SPARE_IDLE`] goes back to the system, so
/// that the buffers the frame makes and lets go do not keep 128 MiB of a
/// full card for nothing. Taken out of the pool under the lock, so that a
/// racing take either finds it (and it stays) or makes a heap of its own.
/// Idea from VODKA 4880fc4 (skuza-oss, GPL-3.0; written anew here).
/// `PALMLINE_SPARE_HEAP_TRIM=0` keeps the spare.
pub(crate) fn trim_idle_card_spare() {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| crate::cardmem::on_unless_off("PALMLINE_SPARE_HEAP_TRIM")) {
        return;
    }
    if !crate::cardmem::figures().is_some_and(|f| f.small && f.used >= f.target()) {
        return;
    }
    let now = std::time::Instant::now();
    let released = {
        let mut pools = pools();
        pools[Kind::Card as usize]
            .heaps
            .iter_mut()
            .find(|h| h.as_ref().is_some_and(|h| h.empty() && spare_idle(h.empty_since, now)))
            .and_then(Option::take)
    };
    if released.is_some() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(
                "placed buffers: the card's idle spare heap ({} MB) let go while the card is at its target (said once; \
                 PALMLINE_SPARE_HEAP_TRIM=0 keeps it)",
                heap_bytes(Kind::Card) >> 20
            );
        });
    }
    if let Some(h) = released {
        release(Kind::Card, h);
    }
}

/// The piece a placed buffer lies in, given back when the host destroys the
/// buffer: private data of the buffer, a minimal COM object (its first
/// field the table of `IUnknown`'s three methods). Its bytes are counted in
/// `pool` (`crate::hostmem`) while it is taken.
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: crate::hostmem::Pool,
    kind: Kind,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Piece::query, add_ref: Piece::add_ref, release: Piece::release };

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x8f3a_2c51_6d0b_4e7a_9c14_5b2e_71d8_a6f3);

impl Piece {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        let left = unsafe { &*this.cast::<Piece>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `buffer`.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            crate::hostmem::piece_back(piece.pool, piece.kind.place(), piece.len);
            give(piece.kind, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// Normalizes a placed buffer's `InitialState` for `CreatePlacedResource`.
///
/// Per D3D12 rules, buffers on `DEFAULT` (`Card` / `Brief`) and `CUSTOM` (`Shared`) heaps
/// always start in `D3D12_RESOURCE_STATE_COMMON` (except `RAYTRACING_ACCELERATION_STRUCTURE`
/// on `DEFAULT` heaps), while `UPLOAD` starts in `GENERIC_READ` and `READBACK` in `COPY_DEST`.
pub(crate) fn placed_buffer_initial_state(
    kind: Kind,
    requested: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_STATES {
    match kind {
        Kind::Upload => D3D12_RESOURCE_STATE_GENERIC_READ,
        Kind::ReadBack => D3D12_RESOURCE_STATE_COPY_DEST,
        Kind::Card | Kind::Brief
            if requested == D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE =>
        {
            requested
        }
        Kind::Card | Kind::Brief | Kind::Shared => D3D12_RESOURCE_STATE_COMMON,
    }
}

#[inline]
fn record_card_fallback(kind: Kind, count: &AtomicU64) {
    if kind == Kind::Card {
        count.fetch_add(1, Ordering::Relaxed);
    }
}

/// A buffer of `size` bytes of `kind` for `pool`, placed in a heap of ours,
/// starting in `state` with `flags`; `None` where it is too large for one
/// or no heap can be made (the caller makes a committed one, as before).
/// Its bytes are not zeroed.
#[track_caller]
pub(crate) fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let len = match piece_len(kind, size) {
        Some(len) => len,
        None => {
            record_card_fallback(kind, &COUNT[4]);
            return None;
        }
    };
    if crate::host::lost() {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    let initial_state = placed_buffer_initial_state(kind, state);
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed = unsafe { device.CreatePlacedResource(&heap, at, &desc, initial_state, None, &mut made) };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(kind, number, at, len);
        // On a removed device the caller's committed one is not made either (`crate::host::lost`).
        if let Err(e) = &placed
            && crate::host::creation_lost(e, "a placed buffer's creation")
        {
            return None;
        }
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                kind = kind as usize,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return None;
    };
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        pool,
        kind,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of
    // its own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it
        // out of the heap instead, so that nothing else is placed in it
        // while this buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    // Counted while taken; a lost piece stays counted, as it stays taken.
    crate::hostmem::piece(pool, kind.place(), len);
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    Some(buffer)
}

/// A piece of a heap of ours with no buffer placed in it: memory that tiles of a reserved
/// resource are mapped to (`crate::sparse`). Counted in its pool (`crate::hostmem`) while it is
/// held, and given back when it is dropped: its holder drops it only once no tile is mapped to
/// it and no submission that may use it is running, so a piece is never another buffer's while
/// the card may reach it through a mapping.
/// A piece that was one buffer's is another's only in a later submission: D3D12 needs no
/// aliasing barrier there ("the synchronization definition of ExecuteCommandLists is equivalent
/// to an aliasing barrier", `CreatePlacedResource`), and a buffer needs no initialization.
pub(crate) struct Tiles {
    heap: ID3D12Heap,
    number: usize,
    at: u64,
    len: u64,
    kind: Kind,
    pool: crate::hostmem::Pool,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Tiles {}
// SAFETY: as above.
unsafe impl Sync for Tiles {}

impl Tiles {
    /// The heap it lies in.
    pub(crate) fn heap(&self) -> &ID3D12Heap {
        &self.heap
    }

    /// Its offset in the heap, in bytes (on 64 KiB, a tile's size).
    pub(crate) fn at(&self) -> u64 {
        self.at
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        crate::hostmem::piece_back(self.pool, self.kind.place(), self.len);
        put_back(self.kind, self.number, self.at, self.len);
    }
}

/// A piece of `len` bytes (whole 64 KiB tiles, at most the largest piece a buffer is cut from)
/// of a heap of `kind` for `pool`, with no buffer in it; `None` where it is larger or no heap
/// has room and none can be made.
pub(crate) fn tiles(device: &ID3D12Device, kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Option<Tiles> {
    if len == 0 || !len.is_multiple_of(STEP) || len > most_bytes(kind) {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    crate::hostmem::piece(pool, kind.place(), len);
    Some(Tiles { heap, number, at, len, kind, pool })
}

/// For the line of `crate::made`: buffers placed and given back since the
/// start, pieces lost, oversized Card buffers committed instead, heaps held
/// and released.
pub(crate) fn counts() -> [u64; 6] {
    let heaps = pools().iter().map(|p| p.heaps.iter().flatten().count() as u64).sum();
    [
        COUNT[0].load(Ordering::Relaxed),
        COUNT[1].load(Ordering::Relaxed),
        COUNT[2].load(Ordering::Relaxed),
        COUNT[4].load(Ordering::Relaxed),
        heaps,
        COUNT[3].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_fallback_counter_is_card_only() {
        let count = AtomicU64::new(0);
        for kind in [Kind::Upload, Kind::ReadBack, Kind::Shared] {
            record_card_fallback(kind, &count);
        }
        assert_eq!(count.load(Ordering::Relaxed), 0);
        record_card_fallback(Kind::Card, &count);
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }

    const OOM: Option<HRESULT> = Some(HRESULT(crate::object::E_OUTOFMEMORY));

    #[test]
    fn card_split_requires_an_explicit_one() {
        assert!(!card_split_in(None));
        for value in ["", "0 ", "on", "2"] {
            assert!(!card_split_in(Some(value.as_ref())), "{value}");
        }
        assert!(card_split_in(Some("1 ".as_ref())));
        assert_eq!(Kind::Brief.place(), crate::hostmem::Place::Card);
    }

    fn test_pools<T>() -> Mutex<[Pool<T>; KINDS]> {
        Mutex::new([const { Pool::new() }; KINDS])
    }

    #[test]
    fn card_split_spare_ages_only_after_the_last_return_and_restarts_on_reuse() {
        let pools = test_pools();
        let start = Instant::now();
        let due = start + Duration::from_secs(30);
        let brief = Kind::Brief as usize;
        {
            let mut table = pools.lock().unwrap();
            for kind in [Kind::Card, Kind::Brief] {
                let pool = &mut table[kind as usize];
                pool.heaps.push(Some(Heap { heap: 7u8, size: HEAP, free: Free::first_taken(HEAP, 2 * STEP), empty_since: None }));
                assert!(pool.put_back(kind, 0, 0, STEP, unexpected_clock).is_none());
            }
        }
        let sweep = |now| {
            let mut retired = None;
            sweep_brief(&pools, now, |h| retired = Some(h.heap));
            retired
        };
        assert_eq!(sweep(due), None, "one piece is still held by the list");
        {
            let mut table = pools.lock().unwrap();
            for kind in [Kind::Card, Kind::Brief] {
                assert!(table[kind as usize].put_back(kind, 0, STEP, STEP, || due).is_none());
            }
        }
        let expiry = due + Duration::from_secs(30);
        {
            let mut table = pools.lock().unwrap();
            let pool = &mut table[brief];
            pool.heaps.push(Some(Heap { heap: 8, size: HEAP, free: Free::first_taken(HEAP, STEP), empty_since: None }));
            let surplus = pool.put_back(Kind::Brief, 1, 0, STEP, unexpected_clock);
            assert_eq!(surplus.map(|h| h.heap), Some(8), "only one spare per pool");
        }
        assert_eq!(sweep(expiry - Duration::from_millis(1)), None);
        assert_eq!(pools.lock().unwrap()[brief].request(STEP, unexpected_clock), Some(HeapRequest::Existing(7, 0, 0)));
        assert_eq!(sweep(expiry), None, "spare in use again");
        assert!(pools.lock().unwrap()[brief].put_back(Kind::Brief, 0, 0, STEP, || expiry).is_none());
        assert_eq!(sweep(expiry), None, "old deadline was cancelled");
        assert_eq!(sweep(expiry + Duration::from_secs(30)), Some(7));
        assert_eq!(sweep(expiry + Duration::from_secs(60)), None);
        let table = pools.lock().unwrap();
        assert!(table[brief].heaps[0].is_none());
        assert!(table[Kind::Card as usize].heaps[0].as_ref().unwrap().empty());
    }

    #[test]
    fn card_split_expired_heap_can_drop_immediately_outside_the_pool_lock() {
        use std::sync::{Arc, Weak};
        struct Probe(Weak<Mutex<[Pool<Probe>; KINDS]>>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let Some(pools) = self.0.upgrade() else { return };
                assert!(pools.try_lock().is_ok(), "heap dropped under the pool lock");
            }
        }

        let pools = Arc::new(test_pools());
        let start = Instant::now();
        {
            let mut table = pools.lock().unwrap();
            let pool = &mut table[Kind::Brief as usize];
            pool.heaps.push(Some(Heap { heap: Probe(Arc::downgrade(&pools)), size: HEAP, free: Free::first_taken(HEAP, STEP), empty_since: None }));
            assert!(pool.put_back(Kind::Brief, 0, 0, STEP, || start).is_none());
        }
        let mut retired = false;
        sweep_brief(&pools, start + Duration::from_secs(30), |heap| {
            drop(heap);
            retired = true;
        });
        assert!(retired);
    }

    fn unexpected_clock() -> Instant {
        panic!("this creation state should not need the clock");
    }

    #[test]
    fn out_of_memory_allows_one_retry_per_cooldown_until_recovered() {
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected_clock).unwrap();
        assert_eq!(creation.begin(unexpected_clock), Some(attempt));
        assert_eq!(
            creation.failed(attempt, OOM, || start),
            Some(CreationNotice::OutOfMemory)
        );

        let due = start + HEAP_RETRY_DELAY;
        assert_eq!(creation.begin(|| due - Duration::from_millis(1)), None);
        let retry = creation.begin(|| due).unwrap();
        assert_eq!(creation.begin(unexpected_clock), None);

        let failed_at = due + HEAP_RETRY_DELAY;
        assert_eq!(creation.failed(retry, OOM, || failed_at), None);
        let next_due = failed_at + HEAP_RETRY_DELAY;
        assert_eq!(creation.begin(|| next_due - Duration::from_millis(1)), None);
        let retry = creation.begin(|| next_due).unwrap();
        assert_eq!(creation.begin(unexpected_clock), None);
        assert!(creation.succeeded(retry));

        let successful = creation.begin(unexpected_clock).unwrap();
        let attempt = creation.begin(unexpected_clock).unwrap();
        assert_eq!(successful, attempt);
        assert!(!creation.succeeded(successful));
        assert_eq!(
            creation.failed(attempt, OOM, || next_due),
            Some(CreationNotice::OutOfMemory)
        );
    }

    #[test]
    fn outstanding_creations_cannot_change_a_newer_retry_epoch() {
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected_clock).unwrap();
        let early_oom = creation.begin(unexpected_clock).unwrap();
        let early_ok = creation.begin(unexpected_clock).unwrap();
        let late_ok = creation.begin(unexpected_clock).unwrap();
        let late_oom = creation.begin(unexpected_clock).unwrap();
        let after_recovery_oom = creation.begin(unexpected_clock).unwrap();
        assert_eq!(
            creation.failed(attempt, OOM, || start),
            Some(CreationNotice::OutOfMemory)
        );
        assert_eq!(creation.failed(early_oom, OOM, unexpected_clock), None);
        assert!(!creation.succeeded(early_ok));

        let retry = creation.begin(|| start + HEAP_RETRY_DELAY).unwrap();
        assert!(!creation.succeeded(late_ok));
        assert_eq!(creation.failed(late_oom, OOM, unexpected_clock), None);
        assert_eq!(creation.begin(unexpected_clock), None);
        assert!(creation.succeeded(retry));
        assert_eq!(creation.failed(after_recovery_oom, OOM, unexpected_clock), None);
        assert_eq!(creation.begin(unexpected_clock), Some(retry));
    }

    #[test]
    fn a_freed_range_bypasses_growth_during_cooldown_and_retry() {
        let start = Instant::now();
        let mut pool = Pool {
            heaps: vec![Some(Heap { heap: 17u8, size: HEAP, free: Free::first_taken(HEAP, HEAP), empty_since: None })],
            ..Pool::new()
        };
        let growth = |pool: &mut Pool<u8>, now| match pool.request(STEP, || now) {
            Some(HeapRequest::Grow(epoch)) => epoch,
            _ => panic!("expected to begin a heap creation"),
        };
        let initial_oom = growth(&mut pool, start);
        let old_oom = growth(&mut pool, start);
        let old_success = growth(&mut pool, start);
        assert_eq!(pool.creation.failed(initial_oom, OOM, || start), Some(CreationNotice::OutOfMemory));

        let first_due = start + HEAP_RETRY_DELAY;
        let failed_retry = growth(&mut pool, first_due);
        assert_eq!(pool.creation.failed(failed_retry, OOM, || first_due), None);
        assert_eq!(pool.creation.failed(old_oom, OOM, unexpected_clock), None);

        let reuse = |pool: &mut Pool<u8>| {
            pool.heaps[0].as_mut().unwrap().free.give_back(STEP, STEP);
            assert_eq!(pool.request(STEP, unexpected_clock), Some(HeapRequest::Existing(17, 0, STEP)));
        };
        reuse(&mut pool);
        let next_due = first_due + HEAP_RETRY_DELAY;
        assert_eq!(pool.request(STEP, || next_due - Duration::from_millis(1)), None);
        let active = growth(&mut pool, next_due);
        assert!(!pool.creation.succeeded(old_success));
        reuse(&mut pool);
        assert_eq!(pool.request(STEP, unexpected_clock), None);
        assert!(pool.creation.succeeded(active));
        assert_eq!(pool.request(STEP, unexpected_clock), Some(HeapRequest::Grow(active)));
    }

    #[test]
    fn a_permanent_failure_wins_over_an_outstanding_retry_for_its_kind() {
        let start = Instant::now();
        let invalid = Some(HRESULT(crate::object::E_INVALIDARG));
        for failure in [invalid, None] {
            let [mut creation, mut other_kind] = [HeapCreation::Ready(0), HeapCreation::Ready(0)];
            let attempt = creation.begin(unexpected_clock).unwrap();
            let will_refuse = creation.begin(unexpected_clock).unwrap();
            let second_refusal = creation.begin(unexpected_clock).unwrap();
            assert_eq!(
                creation.failed(attempt, OOM, || start),
                Some(CreationNotice::OutOfMemory)
            );
            let retry = creation.begin(|| start + HEAP_RETRY_DELAY).unwrap();
            assert_eq!(
                creation.failed(will_refuse, failure, unexpected_clock),
                Some(CreationNotice::Refused)
            );
            assert!(!creation.succeeded(retry));
            assert_eq!(creation.failed(second_refusal, failure, unexpected_clock), None);
            assert_eq!(creation.begin(unexpected_clock), None);
            assert_eq!(other_kind.begin(unexpected_clock), Some(0));
        }
    }

    /// A buffer object's uploaded copy (`crate::shadow`'s
    /// `Shadow::uploaded_copy`) as it asks for it: a card-heap piece in the
    /// copies' pool with unordered access, of the asked width, given back
    /// when the host destroys it and then taken by the next one; a copy past
    /// the largest piece is left to the caller, which commits it. Skipped
    /// without a D3D12 device.
    #[test]
    fn uploaded_copies_are_card_heap_pieces_up_to_the_largest() {
        let _card_pool = super::CARD_POOL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON, D3D12CreateDevice,
        };
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no D3D12 device: skipped");
            return;
        }
        let device = device.expect("a device");
        let copy = |size| {
            buffer(
                &device,
                Kind::Card,
                crate::hostmem::Pool::Copies,
                size,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            )
        };
        let largest = largest_card_piece();
        for size in [STEP, 3 * STEP, largest] {
            let placed = copy(size).expect("placed in a card heap");
            // SAFETY: a live buffer.
            let desc = unsafe { placed.GetDesc() };
            assert_eq!(desc.Width, size);
            assert!(desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS));
            // SAFETY: as above.
            let at = unsafe { placed.GetGPUVirtualAddress() };
            drop(placed);
            let again = copy(size).expect("placed again");
            // SAFETY: as above.
            assert_eq!(unsafe { again.GetGPUVirtualAddress() }, at, "the piece given back is taken again");
        }
        assert!(copy(largest + STEP).is_none(), "past the largest piece: committed by the caller");
    }

    // VODKA 4880fc4
    #[test]
    fn only_a_spare_empty_for_the_whole_idle_time_is_let_go() {
        let at = std::time::Instant::now();
        assert!(!spare_idle(None, at + SPARE_IDLE * 4));
        assert!(!spare_idle(Some(at), at));
        assert!(!spare_idle(Some(at), at + SPARE_IDLE - std::time::Duration::from_millis(1)));
        assert!(spare_idle(Some(at), at + SPARE_IDLE));
        // A clock read before the heap emptied is not idle.
        assert!(!spare_idle(Some(at + SPARE_IDLE), at));
    }

    #[test]
    fn a_piece_is_whole_steps_up_to_the_largest() {
        assert_eq!(piece_len_for(0, MOST), Some(STEP));
        assert_eq!(piece_len_for(STEP + 1, MOST), Some(2 * STEP));
        assert_eq!(piece_len_for(MOST - 1, MOST), Some(MOST));
        assert_eq!(piece_len_for(MOST, MOST), Some(MOST));
        // Larger buffers are committed, not placed.
        assert_eq!(piece_len_for(MOST + 1, MOST), None);
    }

    #[test]
    fn card_heap_mb_parser_is_strictly_opt_in_and_clamped() {
        for raw in [None, Some(""), Some("   "), Some("0"), Some("bogus"), Some("-32")] {
            assert_eq!(parse_card_heap_mb(raw), (HEAP, MOST, false));
        }
        assert_eq!(parse_card_heap_mb(Some("8")), (16 << 20, 8 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("16")), (16 << 20, 8 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("17")), (17 << 20, (17 << 20) / 2, true));
        assert_eq!(parse_card_heap_mb(Some(" 32 ")), (32 << 20, 16 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("64")), (64 << 20, 32 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("128")), (128 << 20, 32 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("256")), (128 << 20, 32 << 20, true));
        assert_eq!(piece_len_for(16 << 20, 16 << 20), Some(16 << 20));
        assert_eq!(piece_len_for((16 << 20) + 1, 16 << 20), None);
    }

    #[test]
    fn card_heap_environment_is_applied_to_the_runtime_limit() {
        let raw = std::env::var("PALMLINE_CARD_HEAP_MB").ok();
        let (heap, most, _) = parse_card_heap_mb(raw.as_deref());
        assert_eq!(heap_bytes(Kind::Card), heap);
        assert_eq!(most_bytes(Kind::Card), most);
        for kind in [Kind::Upload, Kind::ReadBack, Kind::Shared] {
            assert_eq!(heap_bytes(kind), HEAP);
            assert_eq!(most_bytes(kind), MOST);
        }
        if raw.as_deref() == Some("32") {
            assert_eq!((heap, most), (32 << 20, 16 << 20));
        } else if raw.is_none() {
            assert_eq!((heap, most), (HEAP, MOST));
        }
    }

    /// A heap as large as its largest piece: that piece fills it and
    /// leaves no free piece behind.
    #[test]
    fn a_heap_filled_by_one_piece_is_empty_once_it_is_back() {
        let mut free = Free::first_taken(MOST, MOST);
        assert!(free.pieces.is_empty());
        assert!(!free.empty(MOST));
        assert_eq!(free.fit(STEP), None);
        free.give_back(0, MOST);
        assert!(free.empty(MOST));
        assert_eq!(free.pieces.iter().collect::<Vec<_>>(), [(&0, &MOST)]);
    }

    #[test]
    fn a_heap_is_empty_only_after_its_last_piece_is_back() {
        let mut free = Free::first_taken(HEAP, STEP);
        let mut taken = vec![(0, STEP)];
        for len in [3 * STEP, 8 * STEP, 100 * STEP] {
            let (at, n) = free.fit(len).expect("room");
            free.take(at, n, len);
            taken.push((at, len));
        }
        // The rest of the heap, so that no byte is free.
        let (at, n) = free.fit(STEP).expect("room");
        free.take(at, n, n);
        taken.push((at, n));
        assert_eq!(free.bytes, 0);
        // Back out of order, the last one between two free pieces.
        for &i in &[0, 2, 4, 1] {
            let (at, len) = taken[i];
            free.give_back(at, len);
            assert!(!free.empty(HEAP));
        }
        let (at, len) = taken[3];
        free.give_back(at, len);
        assert!(free.empty(HEAP));
        assert_eq!(free.pieces.iter().collect::<Vec<_>>(), [(&0, &HEAP)]);
    }

    #[test]
    fn placed_buffer_initial_state_normalizes_buffers_to_d3d12_rules() {
        assert_eq!(
            placed_buffer_initial_state(Kind::Card, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON
        );
        assert_eq!(
            placed_buffer_initial_state(Kind::Brief, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON
        );
        assert_eq!(
            placed_buffer_initial_state(
                Kind::Card,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
            ),
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE
        );
        assert_eq!(
            placed_buffer_initial_state(
                Kind::Shared,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
            ),
            D3D12_RESOURCE_STATE_COMMON
        );
        assert_eq!(
            placed_buffer_initial_state(Kind::Shared, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON
        );
        assert_eq!(
            placed_buffer_initial_state(Kind::Upload, D3D12_RESOURCE_STATE_COMMON),
            D3D12_RESOURCE_STATE_GENERIC_READ
        );
        assert_eq!(
            placed_buffer_initial_state(Kind::ReadBack, D3D12_RESOURCE_STATE_COMMON),
            D3D12_RESOURCE_STATE_COPY_DEST
        );
    }
}

#[cfg(test)]
mod creation_tests {
    use super::*;

    const OOM: Option<HRESULT> = Some(HRESULT(crate::object::E_OUTOFMEMORY));

    fn unexpected_clock() -> Instant {
        panic!("this creation state should not need the clock");
    }

    /// Any failure but out of memory stops a kind for good; a heap
    /// released later does not reopen it.
    #[test]
    fn another_failure_refuses_for_good() {
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected_clock).unwrap();
        let invalid = Some(HRESULT(crate::object::E_INVALIDARG));
        assert_eq!(creation.failed(attempt, invalid, unexpected_clock), Some(CreationNotice::Refused));
        assert_eq!(creation.failed(attempt, OOM, unexpected_clock), None);
        creation.relieved(start);
        assert_eq!(creation.begin(|| start + HEAP_RETRY_DELAY * 10), None);
    }

    /// A heap released during a pause lets the next attempt through at
    /// once (fixafail/Legend 012b41d).
    #[test]
    fn a_released_heap_ends_the_pause() {
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected_clock).unwrap();
        assert_eq!(creation.failed(attempt, OOM, || start), Some(CreationNotice::OutOfMemory));
        let soon = start + Duration::from_millis(10);
        assert_eq!(creation.begin(|| soon), None);
        creation.relieved(soon);
        let retry = creation.begin(|| soon).unwrap();
        assert!(creation.succeeded(retry));
    }
}
