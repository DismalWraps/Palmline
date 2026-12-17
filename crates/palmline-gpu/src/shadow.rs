//! Host copies of title buffers (decision 0007, step 3 and "Copies of title
//! memory"). Title buffers are title memory, which the host GPU cannot
//! read, so a buffer a draw uses gets a persistent host buffer of its size
//! on first use (system memory shaders may also write), and the ranges each
//! submission reads (vertex, index and constant data, buffer views) are
//! brought up to date from title memory before it runs: the 64 KiB pages
//! the title wrote since they were last copied ([`crate::watch`]: write
//! watching, or read-only guards on physical-page views), all of it where
//! neither works. A title GPU address inside the buffer is the same offset
//! in its copy. Ranges shaders write go back to title memory after the
//! submission ([`Shadow::gpu_writes`]).
//!
//! Root views of the engine's size are taken exactly that far, whole
//! (`crate::rootsize`, `Shadow::take_exact`).
//! The rules about ranges shaders write are the same there.
//!
//! The copy-back of what shaders wrote runs on a thread of its own (the
//! relay), beside the submitting thread and outside the submission lock;
//! `crate::host::late` says what it does (it is off in the timing run;
//! what follows is not). So a copy keeps:
//!
//! - the ranges shaders may be writing are counted per submission
//!   ([`Flights`]): a range two flights declared stays closed to refreshes
//!   until both have been copied back;
//! - the merge of what the card wrote never stores into memory the card
//!   may be writing ([`merge_piece`]): what it learns goes into title
//!   memory and into the copy's reference (the snapshot, or the CPU's side
//!   of a copy in the card's memory), under that reference's lock. Into
//!   title memory it stores only the bytes the card changed: the title's
//!   threads may be writing the bytes between them ([`store_runs`]);
//! - what goes up to a copy in the card's memory is numbered
//!   ([`card_dirty`]), so that a merge can tell the title's bytes the card
//!   had not received from bytes the card wrote.
//!
//! The table of title buffers' lock, and the lock of the uploads waiting
//! ([`first_sends`]), protect what they hold; a host call that makes memory
//! is made with no such lock held, since the frame's threads wait for
//! them, and its result is stored under the lock with the entry looked up
//! again ([`lookup`], [`owned_upload`], `crate::staging`).
//!
//! shortcut: only the ranges draws are known to read are brought up to
//! date (vertex and index buffer views, constant buffers in tables, root
//! descriptors, buffer views in tables); buffers read through directly
//! indexed heaps keep what their first use copied.
//!
//! This file holds [`Shadow`] and what every part shares; the parts:
//!
//! - making copies: [`table`] (the table of title buffers and the answers a
//!   thread keeps), [`register`] (title buffers registered and let go),
//!   [`lookup`] (finding or making the copy of an ask), [`making`] (copies
//!   of each kind: the GPU's own memory, pieces, the fed heap, buffer
//!   objects), [`loose`] (copies of memory outside buffers)
//! - the card's memory: [`card`] (copies there and their card sides),
//!   [`uploads`] (uploads waiting for the next submission)
//! - keeping copies up to date: [`refresh`] (what a submission reads),
//!   [`stale`] (bytes left behind beside ranges shaders write)
//! - what shaders write: [`flights`] (ranges declared per submission),
//!   [`snapshots`], [`copy_back`] (writes found on the CPU and put back),
//!   [`merge`] (the card's writes merged into title memory), [`wide`] (the
//!   threads that copy and compare)
//! - [`memory`]: the memory line and the copies alive

use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::HostList;

mod card;
mod copy_back;
mod flights;
mod lookup;
mod loose;
mod making;
mod memory;
mod merge;
mod refresh;
mod register;
mod snapshots;
mod stale;
mod table;
mod uploads;
mod wide;
mod wide_small;

// What the rest of the crate takes from here (`crate::shadow::...`).
pub(crate) use memory::owned_copy_stats_line;
pub(crate) use lookup::{heap_table_zeros, keep_mirror, kept_once};
pub(crate) use card::{
    CARD_STATS, CardSpan, MAPPED, MAPPED_READ, SMALL, card_dirty, card_hash_bytes, card_stats,
    joined,
};
pub(crate) use copy_back::{back_line, find_all};
pub(crate) use flights::{RACE, preparing, race, relay_fetched};
pub(crate) use lookup::{find, found, in_null_page, zeros};
#[cfg(any(test, feature = "diagnostics"))]
pub(crate) use lookup::extent;
pub(crate) use loose::{near, view_extent};
#[cfg(feature = "diagnostics")]
pub(crate) use loose::{padded_report, window_cover};
pub(crate) use loose::window_watch;
pub(crate) use memory::{let_go_idle, memory_line, owned_copies};
#[cfg(feature = "diagnostics")]
pub(crate) use memory::{memory, owned_in, taken_copies, uploaded_copies, window_use, windows};
pub(crate) use merge::{merged_stats, outside};
#[cfg(feature = "diagnostics")]
pub(crate) use refresh::gaps_stats;
pub(crate) use register::{
    Registered, copies, let_go_object, let_go_taken, meets_registered, object_written, readback_written,
    register, register_object, taken_written, unregister,
};
#[cfg(test)]
pub(crate) use register::register_taken_for_test;
pub(crate) use snapshots::take_snapshots;
#[cfg(feature = "diagnostics")]
pub(crate) use snapshots::snap_stats;
pub(crate) use stale::MERGE_SETTLES;
pub(crate) use table::Found;
#[cfg(feature = "diagnostics")]
pub(crate) use table::kept_report;
pub(crate) use uploads::{owned_sends, owned_sends_waiting, trim_uploads};
#[cfg(feature = "diagnostics")]
pub(crate) use uploads::OWNED_UPLOADS;
pub(crate) use wide::{wide_behind, wide_run};
pub(crate) use wide_small::Work;
#[cfg(feature = "diagnostics")]
pub(crate) use wide::wide_stats;

// What this file uses of its parts itself.
use card::{CARD_BYTES, CARD_LEAST};
use flights::{Flights, Pending};
use memory::{LIVE, OWNED_LIVE, TAKEN_LIVE, UPLOADED_LIVE};

/// A title buffer's host copy.
pub(crate) struct Shadow {
    pub(crate) buffer: ID3D12Resource,
    /// `buffer`'s bytes and creation flags, asked of the host once
    /// ([`Shadow::host_shape`]).
    host_shape: std::sync::OnceLock<(u64, windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAGS)>,
    data: *mut u8,
    gpu: u64,
    /// Where the title buffer starts and how long it is.
    start: u64,
    len: u64,
    /// Per page of title memory from `start`'s on: the write-watch asking
    /// after which it was last copied (0: never).
    copied: Mutex<Vec<u64>>,
    /// Whether the memory is write-watched: unknown, yes, no.
    watched: AtomicU8,
    /// Ranges shaders of a submission not yet copied back may be writing:
    /// title memory there is older than the copy.
    pending: Mutex<Pending>,
    /// How many submissions not yet copied back declared each range of `pending` ([`Flights`]). Locked inside `pending`'s
    /// lock.
    flights: Mutex<Flights>,
    /// The copy's bytes before the submission ran, for the ranges its
    /// shaders write (`pending`), each at its offset in the copy: what the
    /// GPU wrote differs. Room for the whole copy; only those ranges' bytes
    /// are set (and read).
    before: Mutex<Option<Vec<u8>>>,
    /// When the copy was last asked for (`crate::host::moment`): a window
    /// outside buffers nothing asked for in a while, and nothing holds, is
    /// let go ([`let_go_idle`]).
    used: AtomicU64,
    /// The lowest and highest title address asked for in the copy (a
    /// window is 4 MiB whatever was asked: measured for the memory line).
    asked: [AtomicU64; 2],
    /// Asks for the copy that gave no length (root views: they read from
    /// their address to the copy's end, whatever lies there).
    unsized_asks: AtomicU64,
    /// A number no other copy has had. Its address is no name for a copy:
    /// one let go and another made may share it.
    id: u64,
    /// Frame stamp (`frame + 1`) when an unwatched copy was last refreshed
    /// whole by `draw::State::heap_buffers`; `0` means never refreshed
    /// ([`Shadow::whole_due`], [`advance_whole_stamp`]).
    whole_at: AtomicU64,
    /// With [`cards`], for a big title buffer: `buffer` is in the card's
    /// own memory, and this is the rest of the copy.
    card: Option<Card>,
    /// The frame a title buffer's copy was last asked for in (for the
    /// count of small copies asked for per frame, [`SMALL`]).
    seen: AtomicU64,
    /// A window of title memory outside buffers, not a title buffer's copy.
    window: bool,
    /// `buffer` is in the card's memory and `data` maps it there
    /// (write-combined, over the bus): the CPU writes it and must not read
    /// it ([`WINDOW_MAPPED_MOST`]).
    mapped: bool,
    /// The memory is the GPU's
    /// ([`Shadow::owned`]). `buffer` is in the card's memory and the only
    /// holder of the bytes; `data` is null and nothing is copied either way.
    owned: bool,
    /// Of such a copy: a buffer of the write-combined heap the GPU owns from
    /// its creation to its release (`crate::wcheap`), not the alias pool.
    taken: bool,
    /// Of such a copy: a buffer of pieces (`crate::pieces`), over the
    /// pieces' addresses of its slots, not a title buffer's.
    pieces: bool,
    /// Of such a copy: the title's graphics heap fed in the card's memory
    /// (`crate::heapfeed`, [`Shadow::fed_copy`]). Shaped as the copy of
    /// memory the GPU owns, but its truth is title memory, whose bytes go
    /// up to it at its making and at each range the title announces
    /// written; what shaders write stays in it.
    fed: bool,
    /// Of the fed heap: the host heap `buffer` is placed over, for buffers
    /// of the same bytes on another element grid ([`Shadow::on_element`]).
    lines: Option<Lines>,
    /// Of such a copy: a buffer object the CPU writes and the GPU only
    /// reads (`crate::bufobj`). Shaped as the copy of memory the GPU owns,
    /// but its truth is title memory, whose bytes go up to it at its first
    /// use and at each close of a write lock on it.
    uploaded: Option<Arc<crate::bufobj::Object>>,
    /// Of such a copy: its buffer is a piece of a card heap
    /// ([`uploaded_buffer`]), which was not made zeroed: it holds what a
    /// former buffer left there until the object's bytes go up to it. A
    /// committed buffer and a packed one (`crate::copyheaps`) start as
    /// zeros.
    unzeroed: bool,
    /// Of an `unzeroed` copy: zeros for its bytes past the object's (from
    /// `len` to the buffer's 64 KiB) have gone out with an upload
    /// ([`OwnedSend::tail`]), the first one.
    tail_zeroed: AtomicBool,
    /// Of a taken buffer's copy: a readback object (`crate::copyback`),
    /// whose ranges the lists declare written are copied back into title
    /// memory behind their submission.
    readback: Option<Arc<crate::copyback::readbacks::Readback>>,
    /// What the copy holds of final ranges (streamed chunks, the
    /// write-combined heap's buffers), and at which generation
    /// (`crate::finals`).
    held: crate::finals::Held,
    /// Its place in a heap shared with other copies (`crate::ownedslab`).
    slab: Option<crate::ownedslab::Placed>,
}

/// Whether making a buffer view can succeed later on the same copy.
pub(crate) enum BufferFailure {
    /// The requested view is incompatible with this copy.
    Refused,
    /// The host could not create a required resource this time.
    Retry,
}

/// The host heap a copy's buffer is placed in, from [`LEAD`] to its end,
/// and the buffers placed in it from another 64 KiB line on
/// ([`Shadow::on_element`]).
struct Lines {
    heap: windows::Win32::Graphics::Direct3D12::ID3D12Heap,
    /// The copy's buffer's bytes; the heap has [`LEAD`] more below them.
    bytes: u64,
    /// By the heap byte it starts at: the buffer from there to the heap's
    /// end. Made at the first view that needs it and kept while the copy
    /// stands.
    made: Mutex<Vec<(u64, ID3D12Resource)>>,
}

/// Bytes of a fed heap's host heap below its copy's buffer: two 64 KiB
/// lines, from which buffers start before the copy, for typed views in
/// its first lines off the copy's element grid (12-byte elements move
/// 4 bytes a line, so two lines below reach every dword) ([`grid_start`]).
const LEAD: u64 = 2 << 16;

/// What a copy in the card's memory ([`cards`]) has beside the buffer
/// shaders see.
struct Card {
    /// The CPU's side, in the PC's memory: what `data` maps. Title memory
    /// is copied into it as into any copy, and what changed in it goes to
    /// the card's side before the next submission.
    staging: ID3D12Resource,
    /// The card side's bytes as they were when the submission's shaders
    /// started, in the card's memory too: made when shader writes are
    /// first declared for the copy, and compared with the card's side, on
    /// the card, after each submission that declares some.
    before: Mutex<Option<ID3D12Resource>>,
    /// Offsets of the copy whose bytes changed on the CPU's side and have
    /// not gone to the card's side yet.
    dirty: Mutex<Vec<(usize, usize)>>,
    /// Lock-free hint: true whenever `dirty` may be non-empty.
    has_dirty: AtomicBool,
    /// The offsets that went from `dirty` to the card's side, each with the number of the send that took it
    /// ([`card_dirty`]), kept until a fetch sent after it has been merged.
    /// Locked inside `dirty`'s lock.
    sent: Mutex<Vec<(usize, usize, u64)>>,
    /// Lock-free hint: true whenever `sent` is non-empty (tracked in [`CARD_ACTIVE_SENT`]).
    has_sent: AtomicBool,
    /// The buffers' bytes (the title buffer's, rounded up to 64 KiB).
    size: u64,
}

const NOT_WATCHED: u8 = 2;

/// The unit shader writes are looked for and put back in.
const PIECE: usize = 64 << 10;

impl Drop for Shadow {
    fn drop(&mut self) {
        // Never counted (`Shadow::pieces`).
        if self.pieces {
            return;
        }
        LIVE[0].fetch_sub(1, Ordering::Relaxed);
        LIVE[1].fetch_sub(self.len, Ordering::Relaxed);
        let window = self.window;
        if self.mapped {
            MAPPED[0].fetch_sub(self.len, Ordering::Relaxed);
        }
        if self.uploaded.is_some() {
            UPLOADED_LIVE[0].fetch_sub(1, Ordering::Relaxed);
            UPLOADED_LIVE[1].fetch_sub(self.len.next_multiple_of(1 << 16), Ordering::Relaxed);
        } else if self.fed {
            // Not among the copies of memory the GPU owns.
        } else if self.owned {
            OWNED_LIVE[0].fetch_sub(1, Ordering::Relaxed);
            OWNED_LIVE[1].fetch_sub(self.len.next_multiple_of(1 << 16), Ordering::Relaxed);
            if window {
                OWNED_LIVE[2].fetch_sub(1, Ordering::Relaxed);
            }
            if self.taken {
                TAKEN_LIVE[0].fetch_sub(1, Ordering::Relaxed);
                TAKEN_LIVE[1].fetch_sub(self.len.next_multiple_of(1 << 16), Ordering::Relaxed);
            }
        } else if self.card.is_none() && !window && !self.mapped && self.len.next_multiple_of(1 << 16) < CARD_LEAST {
            SMALL[0].fetch_sub(1, Ordering::Relaxed);
        }
        if let Some(card) = &mut self.card {
            CARD_BYTES[0].fetch_sub(card.size, Ordering::Relaxed);
            if card.before.get_mut().unwrap_or_else(|e| e.into_inner()).is_some() {
                CARD_BYTES[1].fetch_sub(card_hash_bytes(card.size), Ordering::Relaxed);
            }
        }
    }
}

/// The 64 KiB pieces, cut at multiples of 64 KiB of title memory, that
/// hold offsets `[from, to)` of a copy of memory from `start` on
/// (`from < to`); piece 0 holds offset 0.
fn pieces_of(start: usize, from: usize, to: usize) -> std::ops::Range<usize> {
    let first = start / PIECE;
    (start + from) / PIECE - first..(start + to - 1) / PIECE - first + 1
}

/// The offsets that piece `piece` holds of a copy of `len` bytes of memory
/// from `start` on.
fn piece_at(start: usize, len: usize, piece: usize) -> (usize, usize) {
    let first = start / PIECE;
    let lo = ((first + piece) * PIECE).saturating_sub(start);
    let hi = ((first + piece + 1) * PIECE - start).min(len);
    (lo, hi)
}

// SAFETY: D3D12 resources are free-threaded; `data` is a persistent mapping
// written only on the submitting thread.
unsafe impl Send for Shadow {}
// SAFETY: as above.
unsafe impl Sync for Shadow {}

/// Raises a frame gate that is `0` while it never let a frame in and
/// `frame + 1` once it let `frame` in: only a newer frame is let in, also
/// where threads arrive out of order (`11, 10, 11`). `saturating_add(1)`
/// gives `u64::MAX - 1` and `u64::MAX` both the stamp `u64::MAX`, let in
/// once.
fn advance_whole_stamp(whole_at: &AtomicU64, frame: u64) -> bool {
    let stamp = frame.saturating_add(1);
    whole_at.fetch_max(stamp, Ordering::Relaxed) < stamp
}

/// Offset in a logical buffer, excluding any padding of its allocation.
pub(crate) fn logical_offset((start, len): (u64, u64), address: u64) -> Option<u64> {
    address.checked_sub(start).filter(|&at| at < len)
}

impl Shadow {
    /// The host GPU address of a title address inside the buffer.
    pub(crate) fn gpu(&self, address: u64) -> u64 {
        self.gpu + (address - self.start)
    }

    /// Where a title address inside the buffer lies in [`Shadow::buffer`]:
    /// its byte offset from the host buffer's start (the copy may begin
    /// past it).
    pub(crate) fn buffer_offset(&self, address: u64) -> u64 {
        // SAFETY: a plain query of a buffer the copy holds.
        let base = unsafe { self.buffer.GetGPUVirtualAddress() };
        self.gpu(address) - base
    }

    /// The title memory the copy is of: its start and length.
    pub(crate) fn span(&self) -> (u64, u64) {
        (self.start, self.len)
    }

    /// The offset of a title address in the copy, if it lies in it.
    pub(crate) fn offset_in(&self, address: u64) -> Option<u64> {
        logical_offset(self.span(), address)
    }

    /// Bytes from a title address to the buffer's end.
    pub(crate) fn left(&self, address: u64) -> u64 {
        (self.start + self.len).saturating_sub(address)
    }

    /// Bytes from a title address to the end of the host buffer: a copy in
    /// the card's memory is made on 64 KiB ([`Shadow::owned_copy`],
    /// [`Shadow::uploaded_copy`]), so a view the host wants on 256 bytes
    /// has room past the title's last byte.
    pub(crate) fn room(&self, address: u64) -> u64 {
        let width = if self.owned { self.len.next_multiple_of(1 << 16) } else { self.len };
        (self.start + width).saturating_sub(address)
    }

    /// Whether the memory behind the copy turned out not to be write-watched:
    /// every refresh then copies its whole range.
    pub(crate) fn unwatched(&self) -> bool {
        self.watched.load(Ordering::Relaxed) == NOT_WATCHED
    }

    /// Whether this copy (unwatched) is due its whole refresh of the frame
    /// `frame`, its stamp raised where it is: `0` reserved for never
    /// refreshed lets frame `0` in once, an earlier or the same frame not
    /// (larp #4178, `draw::State::heap_buffers`).
    pub(crate) fn whole_due(&self, frame: u64) -> bool {
        advance_whole_stamp(&self.whole_at, frame)
    }

    /// The copy's own number (see the field). Read only by the diagnostics
    /// (`askwhy`, `draw::capture`) since #4178 keyed the whole-pass stamp on the copy itself.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// An answer of [`find`] the bind path kept (`crate::draw`) is used again: a window's use is noted
    /// as [`loose`] notes each ask, so that [`let_go_idle`] lets it go only
    /// after the idle time from its last use.
    pub(crate) fn used_again(&self) {
        if self.window {
            crate::host::note_used(&self.used);
        }
    }

    /// A use by `list` of `len` bytes at `address` of a copy it asked for
    /// already ([`Shadow::refresh`]) with nothing emptied since
    /// (`HostList::refresh_key`): the list holds the copy and brings it up
    /// to date, so what is left of the ask is the window's use noted
    /// ([`Shadow::used_again`]) and, for a buffer object's copy, the list's
    /// use of it while a write lock on it is open (a lock may open between
    /// two uses).
    pub(crate) fn used_by(self: &Arc<Self>, list: &HostList, address: u64, len: u64, ask: crate::askwhy::Ask) {
        self.used_again();
        if let Some(object) = &self.uploaded
            && object.lock_open()
            && list.note_open_use(object)
        {
            #[cfg(feature = "diagnostics")]
            crate::bufobj::rings::used(object, address, len, len.min(self.start + self.len - address), ask.who_words());
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = (address, len, ask);
    }

    /// Whether the copy is a window of memory in no known buffer.
    pub(crate) fn window(&self) -> bool {
        self.window
    }

    /// Offset of a title address from the buffer's start.
    pub(crate) fn offset(&self, address: u64) -> u64 {
        address - self.start
    }
}

/// Diagnostics. Nothing here changes a copy or counts as a use of it.
#[cfg(feature = "diagnostics")]
impl Shadow {
    /// Where shaders find the copy: "card" (a card side), "mapped" (the
    /// card's memory the CPU maps), "fed" (the graphics heap fed in the
    /// card's memory),
    /// "pcw" and "pcb" (a window, a title buffer's copy, in the PC's
    /// memory).
    pub(crate) fn placement(&self) -> &'static str {
        if self.pieces {
            "pieces"
        } else if self.uploaded.is_some() {
            "uploaded"
        } else if self.fed {
            "fed"
        } else if self.owned {
            "owned"
        } else if self.card.is_some() {
            "card"
        } else if self.mapped {
            "mapped"
        } else if self.window {
            "pcw"
        } else {
            "pcb"
        }
    }
}

#[cfg(test)]
mod whole_due_tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::advance_whole_stamp;

    #[test]
    fn whole_due_admits_frame_zero_and_rejects_stale_or_duplicate_frames() {
        let whole_at = AtomicU64::new(0);
        let frames = [0u64, 0, 11, 10, 11, 12];
        let admitted: Vec<bool> = frames.iter().map(|&f| advance_whole_stamp(&whole_at, f)).collect();
        assert_eq!(admitted, vec![true, false, true, false, false, true]);
        assert_eq!(whole_at.load(Ordering::Relaxed), 13);

        assert!(advance_whole_stamp(&whole_at, u64::MAX - 2));
        assert_eq!(whole_at.load(Ordering::Relaxed), u64::MAX - 1);
        assert!(advance_whole_stamp(&whole_at, u64::MAX - 1));
        assert_eq!(whole_at.load(Ordering::Relaxed), u64::MAX);
        assert!(!advance_whole_stamp(&whole_at, u64::MAX));
        assert!(!advance_whole_stamp(&whole_at, 0));

        let whole_at = AtomicU64::new(0);
        assert!(advance_whole_stamp(&whole_at, u64::MAX));
        assert!(!advance_whole_stamp(&whole_at, u64::MAX - 1));
    }
}
