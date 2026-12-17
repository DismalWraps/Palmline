//! Finding the copy of an ask: the innermost title buffer holding it, made
//! on first use, and asks in the null page or in no buffer.

use crate::shadow::card::note_carded_in;
use crate::shadow::uploads::in_place_of_unfilled;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::host;

use super::{Card, Shadow};
use super::card::{CARDED, CARD_LEAST, SMALL, card_for};
use super::loose::{loose, note_small};
use super::table::{
    Buffers, Entry, Found, KEPT_ANSWERS, Kept, OPENED, buffers, buffers_mut, keep, kept,
};
#[cfg(feature = "diagnostics")]
use super::table::KEPT_ASKS;
#[cfg(feature = "diagnostics")]
use super::table::{MIRRORED_SLAB_COUNTS, note_mirrored_slab_in};
use super::uploads::{Upload, first_sends, no_upload, owned_upload_held};

/// The title buffer holding `address`, as (start, length), without making
/// its copy (diagnostics: which buffer a dropped program's root view names).
#[cfg(any(test, feature = "diagnostics"))]
pub(crate) fn extent(address: u64) -> Option<(u64, u64)> {
    buffers()
        .range(..=(address, usize::MAX))
        .rev()
        .take(64)
        .find(|(_, e)| e.end > address)
        .map(|(k, e)| (k.0, e.end - k.0))
}

/// The copy of the innermost title buffer holding `[address, address +
/// len)`, made on first use. A `len` of 0 or 1 is an ask without a length
/// (a root view: the caller reads on to the copy's end).
#[track_caller]
pub(crate) fn find(address: u64, len: u64) -> Option<Arc<Shadow>> {
    found(address, len).map(Found::shared)
}

/// Keep the ordinary mirror path for any watch touching the pieces reservation
/// or covered by a registered buffer. This does not resolve a view or open a window.
pub(crate) fn keep_mirror(address: u64, len: u64) -> bool {
    let Some(end) = address.checked_add(len.max(1)) else {
        return false;
    };
    if crate::pieces::meets_reservation(address, end) {
        return true;
    }
    let map = buffers();
    holding_span(&map, address, end).is_some()
}

/// [`find`], with the copy as the calling thread has it ([`Found`]): for an
/// ask that uses the copy and lets it go.
#[track_caller]
pub(crate) fn found(address: u64, len: u64) -> Option<Found> {
    let end = address.checked_add(len.max(1))?;
    // Raw pages and rounded views can extend past a suballocation, but never
    // past its backing buffer. Synthetic bytes cannot use a loose CPU window.
    if crate::pieces::meets_reservation(address, end) {
        return crate::pieces::answer(address)
            .filter(|copy| copy.left(address) >= end - address)
            .map(Found::Shared);
    }
    // An address of the streaming allocator's arena reaching the card with
    // no piece: answered as any title memory, and counted with its asker.
    #[cfg(feature = "diagnostics")]
    if crate::pager::in_arena(address as usize, 1) {
        crate::pieces::arena_asked(address, std::panic::Location::caller());
    }
    // The fed heap, asked about by the thread before, the table as it was
    // then: the same copy, with no lock taken.
    if let Some(copy) = kept(address, end, std::rc::Rc::clone) {
        #[cfg(feature = "diagnostics")]
        KEPT_ASKS[0].fetch_add(1, Ordering::Relaxed);
        return Some(Found::Kept(copy));
    }
    // Not answered: the answers the table's change has ended go, with
    // their copies, whatever this ask finds.
    let opened = OPENED.load(Ordering::Acquire);
    KEPT_ANSWERS.with_borrow_mut(|(kept, _)| {
        if kept.iter().any(|k| k.opened != opened) {
            kept.retain(|k| k.opened == opened);
        }
    });
    lookup(address, len, end).map(Found::Shared)
}

/// The first 64 KiB of the address space: never mapped on Windows (nor
/// under Wine), and no title memory on the console.
///
/// An ask for title memory there outside any buffer gets no copy, nor an
/// ask outside buffers whose window would begin there (`loose`): the caller
/// then does what it does for memory with no copy (a view is left null, a
/// vertex buffer unbound, an indexed draw dropped), and a root constant
/// buffer or shader resource view there is bound to a buffer of zeros
/// (`crate::draw`, [`zeros`]): what a null view reads. Such an ask would
/// otherwise make the 4 MiB window at 0, whose bytes are whatever the host
/// has from 0x10000 on (on Wine a thread's stack, read through its guard
/// page).
///
/// One run: the window at 0 refreshed 0.4-3.1 times a frame, each time all
/// 4 MiB from 0 (1.6-13 MB a frame, 1-45 ms): only a root shader
/// resource view brings a copy up to date from its address to the copy's
/// end (`crate::draw`'s `root_view`), so that is a root view at address 0.
/// The asks the diagnostics named were at 0 (lengths 0, 1, 32, 80, 96 and
/// 480), at 2 (480) and at 7 (48).
pub(super) const NULL_PAGE: u64 = 0x1_0000;

/// Asks for a copy of memory in the first 64 KiB outside any buffer since
/// the start.
pub(crate) static NULL_ASKS: AtomicU64 = AtomicU64::new(0);

/// Whether `address` lies in the first 64 KiB, where nothing is mapped.
pub(crate) fn in_null_page(address: u64) -> bool {
    address < NULL_PAGE
}

/// A committed buffer of `bytes` zeros in `pool`, named `what`: what nothing writes
/// and a shader reads in place of a view the title did not give. Its GPU
/// address and the buffer, or `None` if it could not be made.
fn zeros_of(
    bytes: u64,
    pool: crate::hostmem::Pool,
    what: &'static str,
) -> Option<(ID3D12Resource, u64)> {
    // A committed resource starts zeroed.
    let (buffer, _) = host()?.shared_buffer(pool, bytes)?;
    crate::host::name(&buffer, || what.into());
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    Some((buffer, gpu))
}

/// The value of `cell`, which `make` makes at the first ask that succeeds. A failed make (a
/// buffer the host could not allocate under pressure) is not kept: a later ask makes again, but
/// not within the `frame` it failed in (`failed` holds that frame plus one), as every draw of a
/// frame asks. Two asks racing may both make; one value is kept and the other dropped unused.
pub(crate) fn kept_once<'a, T>(
    cell: &'a std::sync::OnceLock<T>,
    failed: &std::sync::atomic::AtomicU64,
    frame: u64,
    make: impl FnOnce() -> Option<T>,
) -> Option<&'a T> {
    use std::sync::atomic::Ordering::Relaxed;
    if let Some(kept) = cell.get() {
        return Some(kept);
    }
    if failed.load(Relaxed) == frame.saturating_add(1) {
        return None;
    }
    let Some(made) = make() else {
        failed.store(frame.saturating_add(1), Relaxed);
        return None;
    };
    Some(cell.get_or_init(|| made))
}

/// A buffer of zeros of 64 KiB, that nothing writes: what a root view at a
/// null address reads ([`NULL_PAGE`]), and the most a constant buffer view
/// can reach. Made at the first ask that can ([`kept_once`]). Its GPU
/// address, or `None` if this ask could not make it.
pub(crate) fn zeros() -> Option<u64> {
    static ZEROS: std::sync::OnceLock<(ID3D12Resource, u64)> = std::sync::OnceLock::new();
    static FAILED: AtomicU64 = AtomicU64::new(0);
    kept_once(&ZEROS, &FAILED, crate::frame::current(), || {
        zeros_of(
            NULL_PAGE,
            crate::hostmem::Pool::Copies,
            "zeros for views at a null address",
        )
    })
    .map(|z| z.1)
}

/// The bytes of a table the shaders index by a view heap slot
/// (`palmline_shader::emit::SLOT_STRIDES`, `SLOT_SHIFTS`): a dword for each of
/// the [`palmline_shader::emit::SLOT_STRIDES_COUNT`] slots a shader can name.
pub(crate) const HEAP_TABLE_BYTES: u64 = palmline_shader::emit::SLOT_STRIDES_COUNT as u64 * 4;

/// A buffer of [`HEAP_TABLE_BYTES`] zeros that nothing writes, made at the first ask that can
/// ([`kept_once`]):
/// what a shader that picks buffers by view heap slot reads when no view
/// heap is bound, for the stride and the shift of every slot it can name
/// (a root view has no size, so a shorter buffer is read past its end).
/// Its GPU address, or `None` if this ask could not make it.
pub(crate) fn heap_table_zeros() -> Option<u64> {
    static ZEROS: std::sync::OnceLock<(ID3D12Resource, u64)> = std::sync::OnceLock::new();
    static FAILED: AtomicU64 = AtomicU64::new(0);
    kept_once(&ZEROS, &FAILED, crate::frame::current(), || {
        zeros_of(
            HEAP_TABLE_BYTES,
            crate::hostmem::Pool::Bind,
            "zeros for the tables of a view heap that is not set",
        )
    })
    .map(|z| z.1)
}

/// Diagnostics: asks in the first 64 KiB outside any buffer, by where in
/// our code they were made (`std::panic::Location` of the caller of
/// `find`; s1's backtraces had no symbols): the first of each
/// place said with its address and length, then every power of two.
#[cfg(feature = "diagnostics")]
pub(super) fn say_null_ask(address: u64, len: u64, at: &'static std::panic::Location<'static>) {
    static SAID: Mutex<Vec<(&'static std::panic::Location<'static>, u64)>> = Mutex::new(Vec::new());
    let times = {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        match said.iter_mut().find(|s| s.0 == at) {
            Some(s) => {
                s.1 += 1;
                s.1
            }
            None => {
                said.push((at, 1));
                1
            }
        }
    };
    if !times.is_power_of_two() {
        return;
    }
    tracing::warn!(
        address = format_args!("{address:#x}"),
        len,
        times,
        asked_at = %at,
        "host copy: of title memory asked for in the first 64 KiB, or outside buffers where its window would begin there, \
         none is made"
    );
}

/// The innermost title buffer holding `[address, end)`: as [`lookup`]
/// finds it, among the 64 that start at or below `address`.
pub(super) fn holding(map: &Buffers, address: u64, end: u64) -> Option<(u64, usize)> {
    map.range(..=(address, usize::MAX)).rev().take(64).find(|(_, e)| e.end >= end).map(|(k, _)| *k)
}

/// The outermost registered title buffer of the graphics heap that holds
/// the buffer `key`, as `[start, end)`: the heap's own title buffer (the
/// title's resource over its transient pool, frame heaps and pools), inside
/// which every other buffer of the heap lies. `None` if `key` is not in the
/// graphics heap.
fn heap_buffer(map: &Buffers, key: (u64, usize)) -> Option<(u64, u64)> {
    let end = map.get(&key)?.end;
    if !crate::regions::in_graphics_heap(key.0 as usize, end as usize) {
        return None;
    }
    map.range(..=(key.0, usize::MAX))
        .filter(|(k, e)| e.end >= end && crate::regions::in_graphics_heap(k.0 as usize, e.end as usize))
        .map(|(k, e)| (k.0, e.end))
        .min_by_key(|&(start, end)| (start, std::cmp::Reverse(end)))
}

/// [`holding`], with the span of addresses whose asks ending at or below
/// the holder's end find the same holder while the table is as it is
/// ([`Kept`]): from the start of the first buffer at or below `address`, or
/// the furthest end of the buffers passed over if that is higher, up to the
/// start of the next buffer above `address`.
fn holding_span(map: &Buffers, address: u64, end: u64) -> Option<((u64, usize), u64, u64)> {
    let mut from = None;
    let mut passed = 0;
    for (k, e) in map.range(..=(address, usize::MAX)).rev().take(64) {
        let from = *from.get_or_insert(k.0);
        if e.end >= end {
            let until = map
                .range((std::ops::Bound::Excluded((address, usize::MAX)), std::ops::Bound::Unbounded))
                .next()
                .map_or(u64::MAX, |(k, _)| k.0);
            return Some((*k, from.max(passed), until));
        }
        passed = passed.max(e.end);
    }
    None
}

/// How [`lookup`] makes a title buffer's copy: decided under the table's
/// read lock, made with no lock held.
enum Plan {
    /// A buffer object in its class (`crate::bufobj`): its copy
    /// ([`Shadow::uploaded_copy`]), to which title memory's bytes go up
    /// ahead of the next submission.
    Uploaded(Arc<crate::bufobj::Object>),
    /// Memory the GPU owns (`crate::regions::owned`): a copy in the card's
    /// memory and nothing else ([`Shadow::owned_copy`]).
    Owned,
    /// The title's graphics heap while it is fed (`crate::heapfeed`): the
    /// fed heap's copy, which the heap's title buffer `[.0, .1)` is made
    /// and filled as if it is not yet ([`fed_for`]).
    Fed(u64, u64),
    /// Any other title memory: a copy of its own ([`mirrored`]).
    Mirrored,
}

/// What [`lookup`] read of a table entry when it decided its [`Plan`]:
/// the copy made is stored only in an entry that is still so.
pub(super) struct Seen {
    pub(super) end: u64,
    pub(super) taken: bool,
    pub(super) object: Option<Arc<crate::bufobj::Object>>,
    pub(super) in_class: bool,
}

impl Seen {
    pub(super) fn of(entry: &Entry) -> Seen {
        Seen {
            end: entry.end,
            taken: entry.taken,
            object: entry.object.clone(),
            in_class: entry.object.as_ref().is_some_and(|o| o.in_class()),
        }
    }

    fn holds(&self, entry: &Entry) -> bool {
        entry.end == self.end
            && entry.taken == self.taken
            && match (&entry.object, &self.object) {
                (None, None) => true,
                (Some(now), Some(then)) => Arc::ptr_eq(now, then) && now.in_class() == self.in_class,
                _ => false,
            }
    }
}

/// Copies [`lookup`] made and let go because another thread stored one
/// first, or the entry changed meanwhile (diagnostics builds, for
/// [`kept_report`]).
#[cfg(feature = "diagnostics")]
pub(super) static LOST: AtomicU64 = AtomicU64::new(0);

/// [`found`] by the table of title buffers.
///
/// The table's lock protects the table; the host's calls that make a copy
/// are made with no lock of the table held, since every recording thread's
/// find waits for its write lock. So an ask that finds no copy decides what
/// to make under the read lock ([`Plan`], [`Seen`]), makes it with no lock
/// held, and stores it under the write lock with the entry looked up again:
/// if the buffer that holds the ask, its end or its class changed
/// meanwhile, it starts over; if another thread stored a usable copy
/// first, that one is the answer. A copy made and not stored is dropped
/// with the table let go; no submission named it, so it is not retired.
/// What its making counted (the host's account of its memory, the copies
/// alive, the bytes of copies in the card's memory, the small copies) its
/// drop takes back (`impl Drop for Shadow`).
#[track_caller]
fn lookup(address: u64, len: u64, end: u64) -> Option<Arc<Shadow>> {
    // Upload memory made for a copy's first upload ([`first_sends`]),
    // carried to the next try. Declared before the table's guards: what is
    // left of it is dropped after they are let go.
    let mut upload: Option<crate::staging::Made> = None;
    'ask: loop {
        // Most asks find the buffer's copy made and its class as it was:
        // under the read lock, which all recording threads share. Else what
        // to make is decided there.
        let (key, seen, plan) = {
            let map = buffers();
            let Some((key, from, until)) = holding_span(&map, address, end) else {
                return missed(map, address, end, len);
            };
            let entry = &map[&key];
            if let Some(shadow) = &entry.shadow {
                // The fed heap, which is no buffer object's: its copy stands
                // until the table is opened, and the thread keeps the answer
                // (under the read lock: the count is the table's as read).
                if entry.object.is_none() && shadow.fed {
                    #[cfg(feature = "diagnostics")]
                    KEPT_ASKS[1].fetch_add(1, Ordering::Relaxed);
                    keep(Kept {
                        opened: OPENED.load(Ordering::Acquire),
                        from,
                        until,
                        end: entry.end,
                        copy: std::rc::Rc::new(shadow.clone()),
                    });
                }
                match &entry.object {
                    // A buffer object in its class: its copy as made.
                    Some(object) if object.in_class() => return Some(shadow.clone()),
                    // One that left its class: once its uploaded copy is
                    // replaced (below), the mirrored copy.
                    Some(_) if shadow.uploaded.is_some() => {}
                    _ => {
                        note_small(shadow);
                        return Some(shadow.clone());
                    }
                }
            }
            let bytes = entry.end - key.0;
            let plan = match &entry.object {
                // A buffer object in its class: its copy is made at its first
                // use, and title memory's bytes go up to it ahead of the next
                // submission. Once it has left the class: its copy goes (the
                // lists and views holding it keep it) and another is made as
                // for any title buffer.
                Some(object) if object.in_class() => Plan::Uploaded(object.clone()),
                _ if crate::regions::owned(key.0 as usize, bytes as usize) => Plan::Owned,
                // The title's graphics heap, whatever the size: fed in the
                // card's memory, another title buffer inside it sharing its
                // copy. While the card buffer is not yet made, the heap's own
                // title buffer is what is fed, whichever buffer of the heap is
                // asked for first ([`heap_buffer`]).
                _ if crate::regions::in_graphics_heap(key.0 as usize, (key.0 + bytes) as usize)
                    && crate::heapfeed::feeding(key.0, bytes) =>
                {
                    let heap = if crate::heapfeed::on() && !crate::heapfeed::made() { heap_buffer(&map, key) } else { None };
                    let (from, to) = heap.unwrap_or((key.0, key.0 + bytes));
                    Plan::Fed(from, to)
                }
                _ => Plan::Mirrored,
            };
            (key, Seen::of(entry), plan)
        };
        let bytes = seen.end - key.0;
        // Made with no lock held.
        let mut copy = match plan {
            Plan::Uploaded(object) => Arc::new(Shadow::uploaded_copy(object, false)?),
            Plan::Owned => Arc::new(Shadow::owned_copy(key.0, bytes, false)?),
            Plan::Fed(from, to) => match fed_for(key.0, bytes, from, to) {
                Some(fed) => fed,
                None => Arc::new(mirrored(key.0, bytes)?),
            },
            Plan::Mirrored => Arc::new(mirrored(key.0, bytes)?),
        };
        // Register carded copies before publishing `entry.shadow` so concurrent
        // `card_dirty` sweeps cannot miss dirty ranges written right after `drop(map)`.
        if copy.card.is_some() {
            note_carded_in(&CARDED, &copy);
        }
        // Whether no upload memory could be made for its first upload: it
        // is stored without one.
        let mut no_memory = false;
        // Stored under the write lock, the entry found again.
        loop {
            let mut map = buffers_mut();
            let entry = match holding(&map, address, end) {
                Some(k) if k == key => map.get_mut(&key).filter(|e| seen.holds(e)),
                _ => None,
            };
            let Some(entry) = entry else {
                drop(map);
                lost(copy);
                continue 'ask;
            };
            // An uploaded copy of a buffer object that left its class is
            // replaced; any other copy another thread stored is the answer.
            let stale = !seen.in_class && entry.shadow.as_ref().is_some_and(|s| s.uploaded.is_some());
            if !stale && let Some(shadow) = &entry.shadow {
                let shadow = shadow.clone();
                drop(map);
                lost(copy);
                note_small(&shadow);
                return Some(shadow);
            }
            // A taken buffer whose title memory holds bytes the CPU wrote
            // (read here: a close may have said so since the plan) and a
            // buffer object: their bytes go up once, ahead of the next
            // submission, queued before another thread can find the copy
            // ([`first_sends`]).
            let first = copy.uploaded.is_some() || (entry.taken && entry.upload && copy.taken);
            let sends = if first && !no_memory {
                match first_sends(copy.len, &mut upload) {
                    Ok(sends) => Some(sends),
                    Err(want) => {
                        // Nothing stored: both locks let go while it is made.
                        drop(map);
                        drop(upload.take());
                        match want.make() {
                            Some(made) => upload = Some(made),
                            None => {
                                no_memory = true;
                                // Nothing will fill a buffer object's copy.
                                // One made zeroed stays, as it always did.
                                // One that is a piece of a card heap is
                                // not zeros: a committed one takes its
                                // place (not stored yet: no list has it),
                                // and without that one there is no copy: a
                                // piece is never stored unfilled.
                                if let Some(object) = copy.uploaded.clone() {
                                    let unzeroed = copy.unzeroed;
                                    let zeroed = || Shadow::uploaded_copy(object, true).map(Arc::new);
                                    copy = in_place_of_unfilled(copy, unzeroed, zeroed, lost)?;
                                }
                            }
                        }
                        continue;
                    }
                }
            } else {
                None
            };
            if let Some(object) = &copy.uploaded {
                object.first_use();
            }
            if let Some(rb) = &copy.readback {
                rb.copy_made(&copy);
            }
            if first && copy.uploaded.is_none() {
                entry.upload = false;
            }
            let old = if stale { entry.shadow.take() } else { None };
            if old.is_some() {
                crate::descriptor::stage::changed(key.0, entry.end);
            }
            // In CARDED before another thread can find the copy: a write it
            // makes marks the card copy dirty, and `card_dirty` only sends
            // what CARDED names, so a write between the two was never sent
            // and the card kept stale bytes. Dead entries go at each push.
            // (After larpcity/larp #5561, as Linox's LNX-victory 7c10742d
            // took it, GPL-3.0. Lock order: the table, then CARDED; nothing
            // takes the table under CARDED, and a copy's drop takes no lock.)
            if copy.card.is_some() {
                let mut carded = CARDED.lock().unwrap_or_else(|e| e.into_inner());
                carded.retain(|weak| weak.strong_count() > 0);
                carded.push(Arc::downgrade(&copy));
            }
            entry.shadow = Some(copy.clone());
            drop(map);
            match sends {
                Some((sends, piece)) => owned_upload_held(sends, piece, &copy, Upload::First),
                None if first => no_upload(&copy),
                None => {}
            }
            if let Some(old) = old {
                super::memory::retire_copy(old);
            }
            note_small(&copy);
            return Some(copy);
        }
    }
}

/// A copy [`lookup`] made and did not store, let go with no lock of the
/// table held (counted, diagnostics builds). The fed heap's copy is not
/// lost: the feed holds it.
fn lost(copy: Arc<Shadow>) {
    #[cfg(feature = "diagnostics")]
    if !copy.fed {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
    drop(copy);
}

/// The fed heap's copy for the title buffer `[start, start + len)` of the
/// graphics heap, made and filled if it is not yet (`crate::heapfeed`
/// [`fill`](crate::heapfeed::fill)) as the copy of the heap's title buffer
/// `[from, to)`. `None` where the heap is not fed, or the card buffer is
/// made and does not hold the buffer: the buffer then has a copy of its own.
///
/// Made with no lock of the table held, under a lock of its own: it is made
/// once a run, and two threads would each make a card buffer of the heap's
/// size and the upload memory of its first fill.
fn fed_for(start: u64, len: u64, from: u64, to: u64) -> Option<Arc<Shadow>> {
    static MAKING: Mutex<()> = Mutex::new(());
    let making = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    if !crate::heapfeed::feeding(start, len) {
        return None;
    }
    if let Some(fed) = crate::heapfeed::holding(start, len) {
        return Some(fed);
    }
    if crate::heapfeed::made() {
        crate::heapfeed::beside(start, len);
        return None;
    }
    let fed = Shadow::fed_copy(from, to - from).map(Arc::new);
    if let Some(fed) = &fed
        && crate::heapfeed::fill(fed)
    {
        return Some(fed.clone());
    }
    let filled = crate::heapfeed::holding(start, len);
    if filled.is_none() {
        crate::heapfeed::refused(start, len, "its card buffer, or upload memory for its first fill, could not be made");
    }
    // What was made and not filled goes with the lock let go.
    drop(making);
    drop(fed);
    filled
}

/// A mirrored copy of the title buffer `[start, start + len)`: a buffer in
/// the PC's memory of its size on 64 KiB (views ending in the buffer's last
/// 256 bytes fit; shaders write some buffers, so not upload memory), and,
/// for a big one with `cards`, a buffer in the card's memory that shaders
/// see, the one in the PC's memory then the CPU's side ([`card_for`]).
fn mirrored(start: u64, len: u64) -> Option<Shadow> {
    let size = len.next_multiple_of(1 << 16);
    let host = host()?;
    let mut slab = None;
    let placed = crate::ownedslab::place_shared(size).and_then(|(heap, offset, placed)| {
        let (buffer, data) = host
            .shared_buffer_from(&heap, offset, size)
            .filter(|(buffer, _)| crate::poolheap::hold(buffer, &heap, None))?;
        crate::host::note_buffer("shared", &buffer, size);
        slab = Some(placed);
        Some((buffer, data))
    });
    let (buffer, data) = match placed {
        Some(made) => {
            #[cfg(feature = "diagnostics")]
            note_mirrored_slab_in(&MIRRORED_SLAB_COUNTS, true);
            made
        }
        None => {
            let made = host.shared_buffer(crate::hostmem::Pool::Copies, size)?;
            #[cfg(feature = "diagnostics")]
            note_mirrored_slab_in(&MIRRORED_SLAB_COUNTS, false);
            made
        }
    };
    crate::host::name(&buffer, || format!("title buffer {start:#x}+{len:#x}"));
    let (buffer, card) = match card_for(size) {
        Some(on_card) => {
            crate::host::name(&on_card, || format!("title buffer {start:#x}+{len:#x} on the card"));
            tracing::debug!(start = format_args!("{start:#x}"), len, "host copy: a buffer's is in the card's memory");
            let card = Card {
                staging: buffer,
                before: Mutex::default(),
                dirty: Mutex::default(),
                has_dirty: AtomicBool::new(false),
                sent: Mutex::default(),
                has_sent: AtomicBool::new(false),
                size,
            };
            (on_card, Some(card))
        }
        None => (buffer, None),
    };
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    if len >= 16 << 20 {
        tracing::debug!(start = format_args!("{start:#x}"), len, "host copy: a large buffer's made");
    } else {
        tracing::trace!(start = format_args!("{start:#x}"), len, "host copy: a buffer's made");
    }
    let mut shadow = Shadow::new(buffer, data, gpu, start, len);
    shadow.slab = slab;
    // A small one in the PC's memory alone: counted alive until its drop.
    if card.is_none() && size < CARD_LEAST {
        SMALL[0].fetch_add(1, Ordering::Relaxed);
    }
    shadow.card = card;
    Some(shadow)
}

/// An ask that no registered title buffer holds (`map`, the table as the
/// lookup read it, is let go first): no copy in the first 64 KiB, else the
/// window outside buffers ([`loose`]).
#[track_caller]
fn missed<M: std::ops::Deref<Target = Buffers>>(map: M, address: u64, end: u64, len: u64) -> Option<Arc<Shadow>> {
    // The miss count (`crate::bufobj`): an ask in the two heaps that
    // finds no registered object, and whether it begins inside a
    // registered buffer and ends beyond it.
    #[cfg(feature = "diagnostics")]
    let crossing = crate::bufobj::counts_miss(address as usize).then(|| {
        map.range(..=(address, usize::MAX)).rev().take(64).any(|(k, e)| k.0 <= address && e.end > address)
    });
    drop(map);
    // An ask in the first 64 KiB, which nothing maps (one run: a window
    // at 0 refreshed 2.2 times a frame, 15 ms, reaching a thread's
    // stack at 0x10000; a refresh of 0x0+0x20).
    if address < NULL_PAGE {
        #[cfg(feature = "diagnostics")]
        say_null_ask(address, len, std::panic::Location::caller());
        NULL_ASKS.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(crossing) = crossing {
        use crate::bufobj::Miss;
        let what = if crossing { Miss::Crossing } else { Miss::Unknown };
        crate::bufobj::missed(address as usize, (end - address) as usize, std::panic::Location::caller(), what);
    }
    loose(address, end, len <= 1)
}
