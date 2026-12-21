//! Host descriptor heaps behind the title's shader-visible heaps (decision
//! 0007, step 3). A view heap holds the title's slots in the title's order
//! (slot `i` made from what the title wrote at slot `i`, when it writes it:
//! view creation and descriptor copies), for the indices shaders compute
//! into the heap; then the slots of the lists a draw's view tables are read
//! through (`crate::draw`, `table_lists`): a null slot, the single slots lists and root views take, and the
//! staged views (`super::stage`). A sampler heap holds the title's samplers
//! in the title's order, made again when a draw reads one through a table
//! and finds the slot changed.
//!
//! This file holds [`HostHeap`] and what every part shares; the parts:
//!
//! - the heap: [`new_heap`] (making it, null slots, the view limit),
//!   [`slots`] (dynamic slots and what they keep), [`mirror`] (a host
//!   slot made from the title's record), [`buffer_slots`] (title slots
//!   holding buffer views, the tables of strides and raw view shifts),
//!   [`describe`] (diagnostics: what a slot shows)
//! - views: [`make`] (the host descriptor for a view), [`buffer_views`]
//!   (buffer view descriptions and what they read), [`buffer_make`] (buffer
//!   views on host copies), [`texture_views`] (texture views, placed
//!   textures and their checks), [`null_views`] (what a slot reads where
//!   the host cannot make its view)
//! - [`copy_memo`]: the per-list memo of host copies found; [`drawstat`]:
//!   what recording a draw's table entries costs (diagnostics)
//! - [`rebind`]: buffer slots whose host copy changed while lists that may
//!   read them are open, made again at a submission
//! - [`ahead`]: the slot-upkeep worker's makings, ahead of the drain and of a
//!   freed slot's return to the title's pool

use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use ahead::AheadSlot;
use rebind::BufferUsers;
use stripes::Stripes;

/// Logs `what` the first time it happens.
macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// [`once!`] at debug level: what is expected and harmless.
macro_rules! once_debug {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::debug!($($arg)*));
    }};
}

mod ahead;
#[cfg(test)]
mod ahead_tests;
mod buffer_make;
mod buffer_slots;
mod buffer_views;
mod copy_memo;
mod describe;
mod make;
mod mirror;
mod new_heap;
mod null_views;
mod rebind;
mod slots;
mod texture_views;
#[cfg(feature = "diagnostics")]
pub(crate) mod drawstat;

// What the rest of the crate takes from here (`crate::descriptor::host::...`).
pub(super) use buffer_make::{NotFed, fed_bytes};
pub(crate) use buffer_slots::shift_for_stride;
pub(crate) use texture_views::{PREVIEWS, preview};
pub(crate) use buffer_slots::{FREED_SLOTS, Shifts};
pub(super) use buffer_slots::{write_shift, write_table_stride, view_stride_word};
pub(super) use null_views::null_stride_word;
pub(crate) use buffer_slots::TableStrides;
#[cfg(feature = "diagnostics")]
pub(super) use buffer_slots::shifts_line;
pub(crate) use buffer_views::{buffer_copy, buffer_copy_by, buffer_range, format_support};
#[cfg(feature = "diagnostics")]
pub(crate) use buffer_views::buffer_null;
pub(crate) use copy_memo::{clear_list_memo, copy_memo, find_in_list, memo_scope};
pub(super) use ahead::{BeginAhead, BeginReturning};
pub(super) use make::make;
pub(crate) use mirror::{
    OBJECT_TEXTURE_SLOTS, PLACED_TEXTURE_SLOTS, REFUSED_VIEWS, device_removed, is_texture_view,
};
pub(crate) use new_heap::{near_heaps, probe_view_limit};
pub(crate) use slots::{guard_line, slot_guard};
pub(super) use null_views::{null_for, null_for_retired};
pub(crate) use rebind::{BufferPick, BufferRead, Refreshes, handoff};
pub(crate) use texture_views::{TextureSide, TextureUse, placed_texture, texture_use};
#[cfg(feature = "diagnostics")]
pub(crate) use texture_views::texture_check;

// What this file uses of its parts itself.
#[cfg(feature = "diagnostics")]
use mirror::DEVICE_WRITES;

mod stripes;

/// The lock a making of a slot of its stripe holds, over the copies the
/// stripe's buffer slots show ([`rebind::Installed`]): only live buffer
/// slots need one, kept under the same stripe as the slot's record key,
/// slots first mirrored outside a pass included.
#[repr(align(64))]
struct MadeStripe<T = crate::shadow::Shadow>(Mutex<rebind::Installed<T>>);

pub(crate) struct HostHeap {
    pub(crate) heap: ID3D12DescriptorHeap,
    cpu: usize,
    /// The heap's first shader-visible handle (`GetGPUDescriptorHandleForHeapStart`).
    gpu: u64,
    step: u32,
    /// Slots mirroring the title's.
    count: u32,
    /// Dynamic slots from `dynamic_base` on: [`SINGLES`] in view heaps,
    /// none in sampler heaps.
    dynamic: u32,
    /// The first dynamic slot: the slot after the null slot that ends the
    /// title's ([`HostHeap::title_null`]).
    dynamic_base: u32,
    sampler: bool,
    /// View heaps: the title memory the raw view at the first dynamic slot
    /// shows, its first address and its end (both 0: no view), and under
    /// the lock whether its making was tried ([`HostHeap::heap_view`]).
    heap_view: ([std::sync::atomic::AtomicU64; 2], Mutex<bool>),
    /// The record (view index and generation) each slot was last made from
    /// ([`HostHeap::make_from`]). Protected per slot by the heap's fixed stripe mapping
    /// so all 8 recording threads do not serialize on one global mutex.
    stripes: Stripes,
    made_locks: Box<[MadeStripe]>,
    ahead_slot: AheadSlot,
    made: Box<[std::sync::atomic::AtomicU64]>,
    /// Per-slot null descriptor kind (protected by the same stripe)
    /// so repeated `By::Write` buffer views skip redundant `null_for` driver calls.
    null_kind: Box<[std::sync::atomic::AtomicU8]>,
    /// The host resource each slot views, held while the slot does: shaders
    /// index heaps directly, so a slot the title has not rewritten since it
    /// released the resource may still be read, and a freed host resource
    /// read there is a GPU page fault (the console reads stale memory).
    kept: Arc<Vec<Mutex<Option<ID3D12Resource>>>>,
    buffer_users: Arc<BufferUsers>,
    /// Where the search for free dynamic slots starts, and which are taken
    /// (by lists not yet reset).
    next: Mutex<(u32, Vec<bool>)>,
    /// How many dynamic slots are free (changed under `next`'s lock): with
    /// fewer than a taker needs, the search is not made.
    free: std::sync::atomic::AtomicU32,
    /// The shortest run that found no free slots since slots were last
    /// given back (changed under `next`'s lock; `u32::MAX`: none). Until
    /// something is given back the free runs only shrink, so a run of that
    /// length or longer is refused without the search, which walks the
    /// whole ring under the lock every taker needs (`slots::free_run`).
    too_long: std::sync::atomic::AtomicU32,
    /// View heaps: the bytes per element of the buffer view at each title
    /// slot, for shaders that pick a buffer by an index they compute
    /// (`palmline_shader::emit::SLOT_STRIDES`): an upload buffer of
    /// `SLOT_STRIDES_COUNT` dwords, its GPU address and its mapping.
    strides: Option<(ID3D12Resource, u64, usize)>,
    /// Shadow copy of `strides` in normal RAM so no-op writes skip touching
    /// write-combined GPU memory (avoiding PCIe WC buffer flushes on subsequent locks).
    strides_held: Box<[std::sync::atomic::AtomicU32]>,
    /// View heaps, while `palmline_shader::emit::typed_table_atomics` is on: the stride table's
    /// words of the slots past the title's ([`TableStrides`], [`HostHeap::set_stride`]).
    table_strides: Option<std::sync::Arc<TableStrides>>,
    /// View heaps: the bytes (0, 4, 8 or 12) by which the raw buffer view
    /// at each host slot begins before the console's view it was made from
    /// (`palmline_shader::emit::SLOT_SHIFTS`; 0 for any other view), written
    /// with the slot's descriptor ([`HostHeap::set_shift`]): as the
    /// stride table, `SLOT_STRIDES_COUNT` dwords, its GPU address and its
    /// mapping ([`Shifts`], which owns the buffer, so that a clone such as
    /// `stage::REGION`'s never outlives the mapping it writes). Every slot
    /// of the heap lies below that count.
    shifts: Option<(u64, std::sync::Arc<Shifts>)>,
    /// Title slots holding buffer views. Such a view gets its host slot
    /// (and its memory a host copy) only when something reads it: a draw
    /// through a table, or [`HostHeap::buffer_slots`] for shaders that pick
    /// buffers from the whole heap.
    buffers: Mutex<std::collections::BTreeSet<u32>>,
    /// Lock-free 1-bit-per-slot shadow of `buffers` membership so non-buffer
    /// views skip locking `buffers` and `changed`.
    is_buffer: Box<[std::sync::atomic::AtomicU64]>,
    /// View heaps: 1 bit per title slot, set while a buffer view slot the
    /// title freed is held back from its pool (`crate::slotfree`): lists in
    /// flight may still pick it by an index from before the free, so no
    /// making lets go of its host slot or its stride until the hold ends
    /// ([`HostHeap::buffer_slot_freeing`], [`HostHeap::buffer_slot_returning`]).
    buffer_held: Box<[std::sync::atomic::AtomicU64]>,
    /// Of those and of the slots that left the set: the ones written since
    /// [`HostHeap::buffer_changes`] last took them.
    changed: Mutex<std::collections::HashSet<u32>>,
    /// Diagnostics: per slot (the title's, then the dynamic ones), why the
    /// placed texture view it was last made from reads nothing
    /// (`crate::nullviews`; 0: it reads its texture, or is no such view).
    #[cfg(feature = "diagnostics")]
    null_why: Vec<std::sync::atomic::AtomicU8>,
}

/// The key in `made` of a slot that shows a view made from its record while
/// that record names another texture now ([`HostHeap::make_from`]): a key
/// no record has (generation 0, which no record of a table entry carries
/// and no record of another kind can: their generations carry the kind's
/// bits), and not 0, which is a slot that shows nothing.
const REMADE_AWAY: u64 = u32::MAX as u64;

/// Who makes a title slot's host slot ([`HostHeap::mirror_by`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum By {
    /// The title's write of the slot's record (a device call that makes or
    /// copies a view), on the thread that writes.
    Write,
    /// A draw that reads the slot through a table, or a pass for one.
    Draw,
    /// A submission's drain, after the fills it sends ahead of its lists
    /// (`super::mirror_now`).
    Drain,
    /// The slot-upkeep worker, ahead of that drain (`super::upkeep`). Makes
    /// only a slot whose record names a texture of `crate::texevents`'
    /// registry that is made and whose copy every reader is ordered after
    /// (`crate::texevents::hold`, `ready_ahead`): such a making looks at no
    /// object of the title's ([`names_title_texture`]), places nothing and
    /// waits for nothing. Any other slot, and its hold, is left as it is.
    Ahead,
}

/// The dynamic slots of a view heap: single slots a list takes for a constant view or a view that is not
/// staged, the views of the scratch chunks that hold lists, the root
/// UAVs' one-view tables and the runs of title memory's copies
/// (`crate::memory`). A list holds the slots it took until its submissions
/// have run, or it is reset or released.
const SINGLES: u32 = 1 << 17;

/// The slots of the view heap made first that hold the staged views
/// (`super::stage`), past the single slots.
const STAGED: u32 = 1 << 18;

/// Where the title's slots end in a host view heap of
/// `size` slots whose last one is null. The slot there is null too, what
/// an index a shader computes into the heap past the title's reads
/// (`palmline_shader::emit::set_view_title_limit`); the single slots and
/// the staged views follow it.
pub(super) fn title_end(size: u32) -> u32 {
    size.saturating_sub(2 + SINGLES + STAGED)
}

/// The most samplers a host sampler heap takes, and what shaders clamp a
/// computed sampler index to.
const SAMPLERS: u32 = 2048;

impl HostHeap {
    /// The null slot that ends the title's slots in a view heap, what a
    /// list's entry of no view names.
    pub(crate) fn title_null(&self) -> u32 {
        self.dynamic_base - 1
    }

    /// The title slots this heap has host slots for; fewer than the title's
    /// when the host caps its size.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// The GPU address of the table of element strides by title slot (view
    /// heaps).
    pub(crate) fn strides_gpu(&self) -> Option<u64> {
        self.strides.as_ref().map(|s| s.1)
    }

    /// The GPU address of the table of raw view shifts by host slot (view
    /// heaps; see the field).
    pub(crate) fn shifts_gpu(&self) -> Option<u64> {
        self.shifts.as_ref().map(|s| s.0)
    }

    /// The table of raw view shifts by host slot (see the field).
    pub(crate) fn shifts_buffer(&self) -> Option<&ID3D12Resource> {
        self.shifts.as_ref().map(|s| s.1.buffer())
    }

    /// Host slot `index` now holds a view that begins `shift` bytes before
    /// the console's view it was made from (0: any view but a raw buffer
    /// view made so; see the field). Written with the slot's descriptor,
    /// before any list that reads it is submitted.
    pub(crate) fn set_shift(&self, index: u32, shift: u32) {
        write_shift(self.shifts.as_ref().map(|s| &*s.1), index, shift);
    }

    /// The shift in bytes currently recorded for host slot `slot` in this
    /// heap's shift table (0 for non-raw views, out-of-range slots, or heaps
    /// without a shift table; 0, 4, 8 or 12 for raw buffer views;
    /// `SHIFT_STRUCTURE` for acceleration-structure views).
    #[inline]
    pub(crate) fn shift_of(&self, slot: u32) -> u32 {
        self.shifts.as_ref().map_or(0, |s| s.1.held_shift(slot))
    }

    /// Host slot `index` is about to hold a descriptor that is no structure
    /// view: its structure mark goes first (`buffer_slots::unmark_structure`).
    pub(crate) fn unmark_structure(&self, index: u32) {
        buffer_slots::unmark_structure(self.shifts.as_ref().map(|s| &*s.1), index);
    }

    /// Host slot `index`, past the title's, now holds a view whose stride table word is `word`
    /// (only while `palmline_shader::emit::typed_table_atomics` is on; see the field).
    pub(crate) fn set_stride(&self, index: u32, word: u32) {
        write_table_stride(self.table_strides.as_deref(), index, word);
    }

    /// The table's buffer, for a list to hold.
    pub(crate) fn strides_buffer(&self) -> Option<&ID3D12Resource> {
        self.strides.as_ref().map(|s| &s.0)
    }

    /// The shader-visible handle of slot `index`.
    pub(crate) fn gpu_handle(&self, index: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: self.gpu + u64::from(index) * u64::from(self.step),
        }
    }

    pub(crate) fn cpu(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu + index as usize * self.step as usize,
        }
    }
}
