//! Title slots that hold buffer views, for shaders that pick buffers from
//! the heap: the table of element strides, the heap view of title memory,
//! and the table of raw view shifts ([`Shifts`]).

use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::View;

use super::HostHeap;
use super::buffer_views::{srv_desc, uav_desc};
use super::mirror::{OBJECT_TEXTURE_SLOTS, PLACED_TEXTURE_SLOTS};

/// Slots of a view heap the title gave back to its pool
/// ([`HostHeap::buffer_slot_freed`]), and those of them that held a buffer
/// view, since the last frame-rate line.
pub(crate) static FREED_SLOTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Bytes per element of a buffer view, as the console's descriptor holds
/// them for indexed reads (structured: the stride; raw: 1, the index is the
/// byte; typed: the format's); `None` if `view` is not a buffer view.
pub(super) fn view_stride(view: &View) -> Option<u32> {
    let (stride, raw, format) = view_elements(view)?;
    Some(if stride > 0 {
        stride
    } else if raw {
        1
    } else {
        crate::resource::element(format).map_or(0, |(bytes, _)| bytes as u32)
    })
}

/// What else the table of strides says of a view, OR'ed into the stride: a
/// typed buffer view of an integer format
/// (`palmline_shader::emit::VIEW_INTEGER`, `VIEW_SIGNED`; VIctory 4243a96a,
/// by cool_fox 9a6c829d6), or a constant buffer view (`VIEW_CONSTANT`,
/// VictoryX-dev 502778c); 0 for any other view (textures, ray-tracing
/// structures, other buffer views).
pub(super) fn view_kind(view: &View) -> u32 {
    use palmline_shader::emit::{VIEW_CONSTANT, VIEW_INTEGER, VIEW_SIGNED};
    if matches!(view, View::Constant(..)) {
        return VIEW_CONSTANT;
    }
    match view_elements(view) {
        // R32G32B32A32, R32G32B32, R16G16B16A16, R32G32, R10G10B10A2,
        // R8G8B8A8, R16G16, R32, R8G8, R16, R8: UINT, then SINT.
        Some((0, false, 3 | 7 | 12 | 17 | 25 | 30 | 36 | 42 | 50 | 57 | 62)) => VIEW_INTEGER,
        Some((0, false, 4 | 8 | 14 | 18 | 32 | 38 | 43 | 52 | 59 | 64)) => VIEW_INTEGER | VIEW_SIGNED,
        _ => 0,
    }
}

/// The stride table's word for host slot of `view` (`palmline_shader::emit::SLOT_STRIDES`): its
/// element stride, and whether it is a typed view of an integer format ([`view_kind`]); 0 for a
/// view that is no buffer view.
pub(in crate::descriptor) fn view_stride_word(view: &View) -> u32 {
    view_stride(view).unwrap_or(0) | view_kind(view)
}

/// The stride table's words of a view heap's slots past the title's (the lists' single slots and
/// the staged views), written while `palmline_shader::emit::typed_table_atomics` is on: an atomic
/// through a view a table names reads its slot's word to tell a typed integer view (YXC0915/
/// larp-arc 1200e97). The title's slots keep theirs ([`HostHeap::note_buffer`]). What each word
/// holds is kept in memory of ours, so a word is stored to the write-combined mapping only when
/// it changes (as [`Shifts`]).
pub(crate) struct TableStrides {
    card: *mut u32,
    /// The first slot of the table's words here (the heap's title slots' count).
    base: u32,
    held: Box<[std::sync::atomic::AtomicU32]>,
}

// SAFETY: the mapping stands for the run; a slot's word has one writer at a time, its maker.
unsafe impl Send for TableStrides {}

// SAFETY: as above.
unsafe impl Sync for TableStrides {}

impl TableStrides {
    /// Over the table mapped at `card` (`SLOT_STRIDES_COUNT` dwords), for the slots from `base`.
    pub(super) fn new(card: *mut u32, base: u32) -> Self {
        let len = palmline_shader::emit::SLOT_STRIDES_COUNT.saturating_sub(base);
        let held = (0..len).map(|_| std::sync::atomic::AtomicU32::new(0)).collect();
        Self { card, base, held }
    }
}

/// Host slot `index` of the heap whose words are `strides` (none: not kept) now holds a view
/// whose word is `word` ([`view_stride_word`], [`super::null_views::null_stride_word`]). A title
/// slot, or one past the table, is left alone.
pub(in crate::descriptor) fn write_table_stride(strides: Option<&TableStrides>, index: u32, word: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    let Some(strides) = strides else { return };
    let Some(held) = index.checked_sub(strides.base).and_then(|at| strides.held.get(at as usize)) else {
        return;
    };
    if held.swap(word, Relaxed) == word {
        return;
    }
    // SAFETY: inside the mapping; shaders read it while we write (a dword, written with the
    // slot's descriptor, either value one the slot had).
    unsafe { strides.card.add(index as usize).write_volatile(word) };
}


/// With [`table_atomics`]: `SLOT_SHIFTS == 0` for any 4-byte typed integer buffer view
/// (`VIEW_INTEGER | 4`), whose element index for `buffer_atomic_*` is `off >> 2`
/// relative to the start of the typed view. Elsewhere `shift` as it is.
pub(crate) fn shift_for_stride(shift: u32, stride_word: u32) -> u32 {
    use palmline_shader::emit::{VIEW_INTEGER, VIEW_STRIDE_BITS};
    if !table_atomics() {
        return shift;
    }
    if (stride_word & (VIEW_INTEGER | VIEW_STRIDE_BITS)) == (VIEW_INTEGER | 4) {
        debug_assert_eq!(shift, 0, "typed 4-byte integer buffer view must have SLOT_SHIFTS == 0");
        0
    } else {
        shift
    }
}

/// A buffer view's structure stride, whether it is raw, and its format;
/// `None` if `view` is not a buffer view.
pub(super) fn view_elements(view: &View) -> Option<(u32, bool, u32)> {
    const BUFFER: u32 = 1;
    let (words, unordered): (&[u32; 10], bool) = match view {
        View::Shader(_, Some(d)) if d[1] == BUFFER => (d, false),
        View::Unordered(_, _, Some(d)) if d[1] == BUFFER => (d, true),
        View::Placed(unordered, resource, d) if resource[0] == BUFFER => {
            (d[..10].try_into().ok()?, *unordered)
        }
        _ => return None,
    };
    // SAFETY: buffer views' union members.
    Some(unsafe {
        if unordered {
            let d = uav_desc(words);
            let b = d.Anonymous.Buffer;
            (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0, d.Format.0 as u32)
        } else {
            let d = srv_desc(words);
            let b = d.Anonymous.Buffer;
            (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0, d.Format.0 as u32)
        }
    })
}

impl HostHeap {
    /// Where the `size` bytes at title address `address` (a table's
    /// constant view's constants, a buffer view's bytes) lie in the heap
    /// view, in units of 16 bytes, if they lie in it on 16 bytes: what a
    /// list's dword names with `palmline_shader::emit::CONSTANTS_IN_HEAP`
    /// or `BYTES_IN_HEAP`.
    ///
    /// The heap view is a raw view of the title's graphics heap fed in the
    /// card's memory (`crate::heapfeed`: its card buffer, from the heap's
    /// title buffer's start), at the first dynamic slot of a view heap
    /// (`palmline_shader::emit::heap_view_slot`, the same number in every
    /// translated shader). It is made once, at the first ask after the card
    /// buffer is made, and never made again or let go: an offset a list
    /// names stands for the run. Memory outside it has no offset (none),
    /// nor has any memory before the card buffer is made, when the heap is
    /// not fed, or when the slot is not the one shaders know.
    pub(crate) fn heap_view(&self, address: u64, size: u32) -> Option<u32> {
        use std::sync::atomic::Ordering::{Acquire, Release};
        let (range, tried) = &self.heap_view;
        let within = |start: u64, end: u64| {
            (address >= start && address + u64::from(size) <= end && (address - start).is_multiple_of(16))
                .then(|| ((address - start) / 16) as u32)
        };
        // (The end is stored last: with it, the start is there.)
        let end = range[1].load(Acquire);
        let start = range[0].load(Acquire);
        if end != 0 {
            return within(start, end);
        }
        // (Tried and not made.)
        if start == u64::MAX {
            return None;
        }
        if self.sampler || self.dynamic == 0 {
            return None;
        }
        if self.dynamic_base != palmline_shader::emit::heap_view_slot() {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    "heap view: none in a view heap whose first dynamic slot {} is not the slot shaders read it at ({}), \
                     its tables' constants are read through views made at each bind",
                    self.dynamic_base,
                    palmline_shader::emit::heap_view_slot()
                );
            });
            return None;
        }
        let mut tried = tried.lock().unwrap_or_else(|e| e.into_inner());
        if *tried {
            let (end, start) = (range[1].load(Acquire), range[0].load(Acquire));
            return if end != 0 { within(start, end) } else { None };
        }
        // The heap fed in the card's memory (`crate::heapfeed`): a raw view
        // of its card buffer, from the heap's title buffer's start. Its
        // callers ask only for bytes of a fed copy, so the card buffer is
        // made; none if it is not (a later ask makes the view).
        let Some((buffer, from, len)) = crate::heapfeed::card_buffer() else {
            return None;
        };
        *tried = true;
        let len = len.min(palmline_shader::emit::CONSTANTS_REACH);
        self.raw_at(self.dynamic_base, &buffer, 0, len);
        tracing::debug!(
            "heap view: a raw view of {from:#x}+{len:#x} of the title's graphics heap fed in the card's memory at \
             view heap slot {}; tables' constants there are read through it by offset",
            self.dynamic_base
        );
        range[0].store(from, Release);
        range[1].store(from + len, Release);
        within(from, from + len)
    }

    /// The title slots that hold buffer views.
    pub(crate) fn buffer_slots(&self) -> Vec<u32> {
        let buffers = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        buffers.iter().copied().collect()
    }

    /// Up to `most` of the title slots that hold buffer views, from slot
    /// `from` up, in order.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn buffer_slots_from(&self, from: u32, most: usize) -> Vec<u32> {
        let buffers = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        buffers.range(from..).take(most).copied().collect()
    }

    /// How many title slots hold buffer views.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn buffer_slot_count(&self) -> usize {
        self.buffers.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The title slots whose buffer view was written, or went, since the
    /// last call.
    pub(crate) fn buffer_changes(&self) -> Vec<u32> {
        let mut changed = self.changed.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *changed).into_iter().collect()
    }

    /// Whether title slot `index` is among those the next
    /// [`HostHeap::buffer_changes`] gives.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn buffer_changed(&self, index: u32) -> bool {
        self.changed.lock().unwrap_or_else(|e| e.into_inner()).contains(&index)
    }

    /// Lock-free read of `index`'s bit in `is_buffer` (updated under `buffers`).
    fn is_buffer_bit(&self, index: u32) -> bool {
        let bit = 1u64 << (index & 63);
        self.is_buffer
            .get((index as usize) >> 6)
            .is_some_and(|w| w.load(std::sync::atomic::Ordering::Acquire) & bit != 0)
    }

    /// The title gave title slot `index` back to its view pool
    /// (`crate::descriptor::view_slot_freed`): if the slot is among those holding
    /// buffer views, the next [`HostHeap::buffer_changes`] gives it, as it
    /// does a slot written, and whatever looks at it then finds no view
    /// there; a slot held back from the pool ([`HostHeap::buffer_slot_freeing`])
    /// is given when its hold ends instead. Counted.
    pub(crate) fn buffer_slot_freed(&self, index: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        FREED_SLOTS[0].fetch_add(1, Relaxed);
        if !self.is_buffer_bit(index) {
            return;
        }
        if self.buffers.lock().unwrap_or_else(|e| e.into_inner()).contains(&index) {
            FREED_SLOTS[1].fetch_add(1, Relaxed);
            if !self.buffer_slot_held(index) {
                self.changed.lock().unwrap_or_else(|e| e.into_inner()).insert(index);
            }
        }
    }

    /// Whether title slot `index` is a buffer view slot the title freed that
    /// is held back from its pool ([`HostHeap::buffer_slot_freeing`]).
    pub(crate) fn buffer_slot_held(&self, index: u32) -> bool {
        let bit = 1u64 << (index & 63);
        // `make_from` and `buffer_slot_freeing` both hold `made_locks` for
        // `index`'s stripe, so a making that runs after `buffer_slot_freeing`
        // (and after `defer` clears the tag) sees the bit under that mutex.
        // Acquire pairs with `set_buffer_held`'s Release for the heap pass's
        // unlocked pre-check (`crate::draw`, which also rechecks after `mirror`
        // takes the stripe lock).
        self.buffer_held
            .get((index as usize) >> 6)
            .is_some_and(|w| w.load(std::sync::atomic::Ordering::Acquire) & bit != 0)
    }

    /// Sets or clears the hold of title slot `index`; whether it was set.
    fn set_buffer_held(&self, index: u32, held: bool) -> bool {
        use std::sync::atomic::Ordering::AcqRel;
        let bit = 1u64 << (index & 63);
        let Some(w) = self.buffer_held.get((index as usize) >> 6) else {
            return false;
        };
        // AcqRel: Release pairs with `buffer_slot_held`'s Acquire; Acquire on
        // return pairs with the Release of the free that set the bit.
        let was = if held { w.fetch_or(bit, AcqRel) } else { w.fetch_and(!bit, AcqRel) };
        was & bit != 0
    }

    /// The title is about to free title slot `index`, and the free is held
    /// back from its pool until no list in flight can pick the slot
    /// (`crate::slotfree`; told by `super::view_slot_freeing`): a slot that
    /// holds a buffer view keeps its host slot, its stride and its place
    /// among the buffer slots until [`HostHeap::buffer_slot_returning`],
    /// as a slot that showed a texture keeps it (`crate::texevents::freed_held`).
    pub(crate) fn buffer_slot_freeing(&self, index: u32) {
        if index >= self.count {
            return;
        }
        // Acquire the slot's stripe lock so any in-progress making updates
        // `is_buffer` before we check it, and every later making observes the
        // hold bit through the same mutex rather than relying on fence
        // ordering. (`note_buffer` updates `is_buffer` only under this lock.)
        let _stripe = self.made_locks[self.stripes.at(index)]
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.is_buffer_bit(index) {
            self.set_buffer_held(index, true);
        }
    }

    /// `crate::slotfree` is about to give title slot `index` back to the
    /// title's pool: a hold of [`HostHeap::buffer_slot_freeing`] ends, and a
    /// buffer view slot is given by the next [`HostHeap::buffer_changes`],
    /// whose look at it finds no view there and makes it null.
    pub(crate) fn buffer_slot_returning(&self, index: u32) {
        let was_held = self.set_buffer_held(index, false);
        if was_held || self.is_buffer_bit(index) {
            self.changed.lock().unwrap_or_else(|e| e.into_inner()).insert(index);
        }
    }

    /// Records what title slot `index` now holds for shaders that pick
    /// buffers from the heap: its element stride in the table, and whether
    /// it is a buffer view at all. For a slot whose descriptor is already in
    /// place (or that reads nothing).
    pub(super) fn note_buffer(&self, index: u32, view: Option<&View>) {
        let word = self.note_buffer_slot(index, view);
        self.write_stride(index, word);
    }

    /// The table of strides' dword for a slot that holds `view` (0 in a
    /// sampler heap): written by [`Self::write_stride`].
    ///
    /// Programs that pick a buffer from the heap read the dword, then the
    /// slot's descriptor: a dword that says "buffer" or "constant buffer"
    /// over a slot that still holds a texture's descriptor has the texture
    /// read as a buffer, which on AMD RDNA faults at once. So a slot that
    /// will hold no buffer view has its dword cleared before its descriptor
    /// is written, and a buffer view's dword is stored after its descriptor
    /// (`super::mirror`; VictoryX-dev 502778c, #87, with Szabolcs05).
    pub(super) fn stride_word(&self, view: Option<&View>) -> u32 {
        if self.sampler {
            return 0;
        }
        // The stride, and in the bits above `VIEW_STRIDE_BITS` whether the
        // view is a typed one of an integer format (its d16 accesses move
        // bits) or a constant buffer view; readers of the stride mask them
        // off.
        view.and_then(view_stride).unwrap_or(0) | view.map_or(0, view_kind)
    }

    /// Stores `word` as slot `index`'s dword of the table of strides, if it
    /// is not what the dword holds; stores to the table before it (and the
    /// descriptors written before it) reach memory first.
    pub(super) fn write_stride(&self, index: u32, word: u32) {
        if self.sampler {
            return;
        }
        if let Some((_, _, data)) = &self.strides
            && index < palmline_shader::emit::SLOT_STRIDES_COUNT
        {
            let write_wc = if crate::perf_flags::opt_view_mirror()
                && let Some(held) = self.strides_held.get(index as usize)
            {
                held.swap(word, std::sync::atomic::Ordering::Relaxed) != word
            } else {
                true
            };
            if write_wc {
                // The table and shader-visible heaps are write-combined:
                // stores to them may leave the processor out of order
                // without a store fence.
                store_fence();
                // SAFETY: inside the mapping; shaders read it while we write (a
                // dword, either value is one the slot had).
                unsafe { (*data as *mut u32).add(index as usize).write_volatile(word) };
                store_fence();
            }
        }
    }

    /// The bookkeeping of [`Self::note_buffer`] without the table's store:
    /// the sets of slots holding buffer views. Gives the slot's dword
    /// ([`Self::stride_word`]).
    pub(super) fn note_buffer_slot(&self, index: u32, view: Option<&View>) -> u32 {
        if self.sampler {
            return 0;
        }
        // Counted: slots written with a placed texture view, and with a
        // view of a texture object.
        match view {
            Some(View::Placed(false, resource, _)) if resource[0] != 1 => {
                PLACED_TEXTURE_SLOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Some(View::Shader(r, _)) if crate::resource::buffer_bytes(*r as crate::object::This).is_none() => {
                OBJECT_TEXTURE_SLOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
        let opt = crate::perf_flags::opt_view_mirror();
        let stride = view.and_then(view_stride);
        let stride_val = self.stride_word(view);
        let word = (index as usize) >> 6;
        let bit = 1u64 << (index & 63);
        if opt
            && stride.is_none()
            && self
                .is_buffer
                .get(word)
                .is_some_and(|w| w.load(std::sync::atomic::Ordering::Relaxed) & bit == 0)
        {
            return stride_val;
        }
        let mut buffers = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        let was = if stride.is_some() {
            if let Some(w) = self.is_buffer.get(word) {
                w.fetch_or(bit, std::sync::atomic::Ordering::Release);
            }
            buffers.insert(index);
            true
        } else {
            if let Some(w) = self.is_buffer.get(word) {
                w.fetch_and(!bit, std::sync::atomic::Ordering::Release);
            }
            buffers.remove(&index)
        };
        if was {
            self.changed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(index);
        }
        stride_val
    }
}

/// Orders the processor's stores before it ahead of those after it, also
/// stores to write-combined memory (`sfence`), which a release fence does
/// not on x86.
#[inline]
fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `sfence` is part of SSE, which every x86-64 processor has.
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
    #[cfg(not(target_arch = "x86_64"))]
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}

/// Whether the table of strides is kept for every slot a table's view can be in, not only
/// where a view is written into a title slot: the translator's typed atomics through
/// tables' views are on (`palmline_shader::emit::table_atomics`: an Intel card under Windows,
/// or as `PALMLINE_TABLE_ATOMICS` asks). Asked once, at the first view heap, which is made
/// after the host device. On every other host the table is written where and as it was.
pub(crate) fn table_atomics() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(palmline_shader::emit::table_atomics)
}

/// A view heap's table of raw view shifts ([`HostHeap::set_shift`]): the
/// dwords shaders read, mapped, and what each of them holds, in memory of
/// ours.
///
/// The mapping is write-combined (the card's memory over the bus, or an
/// upload buffer). A store to it stays in the processor's write-combining
/// buffer, and the next locked instruction waits until that buffer has gone
/// out: the unlock of the lock its maker holds, at every view made. So a
/// dword is stored only when its slot's shift changes, and the table is
/// never read back.
pub(crate) struct Shifts<B = ID3D12Resource> {
    /// The buffer whose mapping `card` is. It goes with the last `Arc` of
    /// the table, not with the heap that made it: `stage::REGION` keeps a
    /// clone, and a heap dropped while it was owned by the heap alone left
    /// the staging region writing into a freed mapping.
    buffer: B,
    card: *mut u32,
    /// The shift each dword holds (0, 4, 8 or 12: `raw_window`).
    held: Box<[std::sync::atomic::AtomicU8]>,
}

// SAFETY: `buffer` keeps the mapping for as long as `Shifts` lives; a slot's
// dword has one writer at a time ([`write_shift`]).
unsafe impl Send for Shifts<ID3D12Resource> {}

// SAFETY: as above.
unsafe impl Sync for Shifts<ID3D12Resource> {}

/// Shifts stored to a table, and those its slot held already (diagnostics
/// builds).
#[cfg(feature = "diagnostics")]
static SHIFTS_SET: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl<B> Shifts<B> {
    /// Over the table mapped at `card`, kept by `buffer`:
    /// `SLOT_STRIDES_COUNT` dwords of zero.
    pub(super) fn new(buffer: B, card: *mut u32) -> Self {
        let held = (0..palmline_shader::emit::SLOT_STRIDES_COUNT).map(|_| std::sync::atomic::AtomicU8::new(0)).collect();
        Self { buffer, card, held }
    }

    /// The buffer the table is mapped from.
    pub(super) fn buffer(&self) -> &B {
        &self.buffer
    }

    /// The shift slot `slot` holds now (0 past the table).
    pub(super) fn held_shift(&self, slot: u32) -> u32 {
        self.held.get(slot as usize).map_or(0, |h| u32::from(h.load(std::sync::atomic::Ordering::Acquire)))
    }
}

/// Host slot `index` of the heap whose table is `shifts` (none: no table)
/// holds a view that begins `shift` bytes early ([`HostHeap::set_shift`]).
/// By the slot's one maker at a time: the thread a staging slot is with, a
/// list's own slot, the title's writer of a slot of its heap.
pub(in crate::descriptor) fn write_shift<B>(shifts: Option<&Shifts<B>>, index: u32, shift: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    let Some((shifts, held)) = shifts.and_then(|s| Some((s, s.held.get(index as usize)?))) else {
        return;
    };
    // (A shift past a byte never equals what is held, and is stored.)
    let same = u32::from(held.load(Relaxed)) == shift;
    #[cfg(feature = "diagnostics")]
    SHIFTS_SET[usize::from(same)].fetch_add(1, Relaxed);
    if same {
        return;
    }
    held.store(shift as u8, Relaxed);
    if shift == palmline_shader::emit::SHIFT_STRUCTURE {
        // The structure mark only after the structure view's descriptor
        // has reached memory ([`unmark_structure`]).
        store_fence();
    }
    // SAFETY: inside the mapping; shaders read it while we write (a
    // dword, written with the slot's descriptor, which they read at the
    // same time likewise).
    unsafe { shifts.card.add(index as usize).write_volatile(shift) };
}

/// Clears host slot `index`'s structure mark
/// ([`palmline_shader::emit::SHIFT_STRUCTURE`]) in `shifts`, if it has it,
/// before a descriptor that is no structure view is written into the slot
/// ([`HostHeap::unmark_structure`]).
///
/// Programs that pick a structure from the view heap test the mark, then
/// trace the slot's descriptor (`shows_structure`,
/// `shaders/replace/trace_shadow_rays.hlsli`): a mark still set over a
/// slot that already holds a texture, a buffer or a null had that traced
/// as a top level, which on AMD RDNA walks to an address of no allocation.
/// So the mark goes first and the descriptor follows, as the table of
/// strides' dword does for buffer views; [`write_shift`] stores the mark
/// only after a structure view's descriptor. (After Tim-van-Oudheusden
/// VIctory-xmem-RDNA3 a700d12, which keeps such a mark in its table of
/// strides.)
pub(in crate::descriptor) fn unmark_structure<B>(shifts: Option<&Shifts<B>>, index: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    let Some((shifts, held)) = shifts.and_then(|s| Some((s, s.held.get(index as usize)?))) else {
        return;
    };
    if u32::from(held.load(Relaxed)) != palmline_shader::emit::SHIFT_STRUCTURE {
        return;
    }
    held.store(0, Relaxed);
    // SAFETY: inside the mapping; shaders read it while we write (a dword).
    unsafe { shifts.card.add(index as usize).write_volatile(0) };
    // Out before the descriptor that follows (both are write-combined).
    store_fence();
}

/// The report's line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(in crate::descriptor) fn shifts_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [stored, same] = [0, 1].map(|i| SHIFTS_SET[i].swap(0, Relaxed) as f64 / frames);
    tracing::debug!(
        "  raw view shifts per frame: {stored:.0} stored to the heap's table, {same:.0} left as the slot's shift was already"
    );
}

#[cfg(test)]
mod structure_mark_tests {
    use super::{Shifts, unmark_structure, write_shift};
    use palmline_shader::emit::{SHIFT_STRUCTURE, SLOT_STRIDES_COUNT};

    #[test]
    fn a_structure_mark_is_cleared_and_a_raw_shift_is_left() {
        let mut card = vec![0u32; SLOT_STRIDES_COUNT as usize];
        let shifts = Shifts::new((), card.as_mut_ptr());
        write_shift(Some(&shifts), 3, SHIFT_STRUCTURE);
        write_shift(Some(&shifts), 4, 8);
        // SAFETY: the vector outlives `shifts`' writes; read back after them.
        let read = |i: usize| unsafe { card.as_ptr().add(i).read_volatile() };
        assert_eq!(read(3), SHIFT_STRUCTURE);
        unmark_structure(Some(&shifts), 3);
        unmark_structure(Some(&shifts), 4);
        unmark_structure(Some(&shifts), SLOT_STRIDES_COUNT);
        unmark_structure::<()>(None, 3);
        assert_eq!(read(3), 0, "the mark goes");
        assert_eq!(read(4), 8, "a raw view's shift stays");
        // Marked again: stored, as the held byte says 0 now.
        write_shift(Some(&shifts), 3, SHIFT_STRUCTURE);
        assert_eq!(read(3), SHIFT_STRUCTURE);
    }

    /// The table's buffer goes with its last handle, not with the heap's:
    /// a clone (as `stage::REGION` keeps) still writes into live memory.
    #[test]
    fn shifts_keep_their_buffer_alive_after_the_heap_side_drops() {
        use std::rc::Rc;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Backing {
            dropped: Arc<AtomicBool>,
            _mem: Box<[u32]>,
        }
        impl Drop for Backing {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let mut mem = vec![0u32; SLOT_STRIDES_COUNT as usize].into_boxed_slice();
        let ptr = mem.as_mut_ptr();
        let backing = Backing { dropped: dropped.clone(), _mem: mem };

        let heap_side = Rc::new(Shifts::new(backing, ptr));
        let stage_side = Rc::clone(&heap_side);
        drop(heap_side);
        assert!(!dropped.load(Ordering::SeqCst), "the clone keeps the buffer");

        write_shift(Some(&*stage_side), 7, 12);
        // SAFETY: `stage_side` still owns the memory behind `ptr`.
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 12);
        write_shift(Some(&*stage_side), SLOT_STRIDES_COUNT, 8);

        drop(stage_side);
        assert!(dropped.load(Ordering::SeqCst), "the last handle lets the buffer go");
    }
}
