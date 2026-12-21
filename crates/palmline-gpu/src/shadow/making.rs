//! Copies of each kind: of memory the GPU owns, of a buffer of pieces, the
//! fed heap on its element grids, buffer objects and readbacks.

use crate::shadow::memory::OWNED_COPY_POOL_BUFFER_NONE;
use crate::shadow::memory::OWNED_COPY_POOL_FAILED;
use crate::shadow::memory::OWNED_COPY_POOL_HIT;
use crate::shadow::memory::OWNED_COPY_WINDOW;
use crate::shadow::memory::owned_copy_route;
use crate::shadow::memory::record_owned_copy_stats;
use crate::shadow::uploads::uploaded_buffer;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::{HostList, host};
use crate::watch::PAGE;

use super::{BufferFailure, LEAD, Lines, NOT_WATCHED, Shadow};
use super::memory::{LIVE, OWNED_LIVE, TAKEN_LIVE, UPLOADED_LIVE};

/// For a view `offset` bytes into a copy placed `lead` bytes into its host
/// heap, with elements of `element` bytes: the heap byte, on a 64 KiB line
/// and not the copy's own first byte, from which a buffer has the view's
/// first byte a whole number of elements in. Lines above the copy's start
/// are tried before those below it, nearest first. `None` if no line up to
/// the view's byte has it, or `element` is 0.
fn grid_start(offset: u64, element: u64, lead: u64) -> Option<u64> {
    const LINE: u64 = 1 << 16;
    if element == 0 {
        return None;
    }
    let at = lead.checked_add(offset)?;
    // The grid repeats within `element` lines either way.
    let above = (1..element).map(|k| lead + k * LINE);
    let below = (1..element).filter_map(|k| lead.checked_sub(k * LINE));
    above.chain(below).find(|&from| from <= at && (at - from).is_multiple_of(element))
}

impl Shadow {
    /// Whether the copy's card buffer is the layer's own (memory the GPU
    /// owns, a buffer of pieces, and unlike [`Shadow::owned`] also a buffer
    /// object's copy and the fed heap): what a list needs of it is only
    /// that the list holds it ([`Shadow::owned_use`]).
    pub(crate) fn only_held(&self) -> bool {
        self.owned
    }

    /// An ask of `list` for `asked` bytes at `address` (by `ask`) of a copy
    /// whose card buffer is the layer's ([`Shadow::only_held`]): nothing to
    /// bring up to date; the copy, and with it its buffer, lives until the
    /// list is reset, and the submission's plan counts it as read by the
    /// list (`HostList::hold_copy`, once per list). Whether this was the
    /// list's first hold of it. A buffer object's copy also notes the use
    /// if a write lock on the object is open now: a list's read of it under
    /// an open lock is asked here, or follows an ask in the same list made
    /// while that lock was open (`crate::bufobj::opened`).
    pub(crate) fn owned_use(self: &Arc<Self>, list: &HostList, address: u64, asked: u64, ask: crate::askwhy::Ask) -> bool {
        let len = asked.min(self.start + self.len - address);
        let first = list.hold_copy(self);
        // A buffer object's copy: its truth is title memory, which is not
        // the GPU's. A list that uses it while a write lock on it is open is
        // noted (the open-lock count), and the first use of each list said
        // to the open-lock diagnostic of the two watched rings.
        if let Some(object) = &self.uploaded {
            if object.lock_open() && list.note_open_use(object) {
                #[cfg(feature = "diagnostics")]
                crate::bufobj::rings::used(object, address, asked, len, ask.who_words());
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = (address, len, asked, ask);
            return first;
        }
        // The fed heap: its truth is title memory, not the GPU's. With the
        // feed's check the list notes the read, for its submission.
        if self.fed {
            #[cfg(feature = "diagnostics")]
            if crate::heapfeed::check_on() {
                list.fed_read(address, len, ask);
            }
            return first;
        }
        #[cfg(feature = "diagnostics")]
        crate::regions::kept(address as usize, len as usize);
        #[cfg(not(feature = "diagnostics"))]
        let _ = (address, len);
        first
    }

    /// The host buffer's bytes and its creation flags: what every buffer
    /// view made on it is bounded and typed by. Asked of the host once, a
    /// call into it otherwise at every view.
    pub(crate) fn host_shape(&self) -> (u64, windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAGS) {
        *self.host_shape.get_or_init(|| {
            // SAFETY: a live buffer.
            let d = unsafe { self.buffer.GetDesc() };
            (d.Width, d.Flags)
        })
    }

    pub(super) fn new(buffer: ID3D12Resource, data: *mut u8, gpu: u64, start: u64, len: u64) -> Shadow {
        let pages = (start + len).div_ceil(PAGE as u64) - start / PAGE as u64;
        LIVE[0].fetch_add(1, Ordering::Relaxed);
        LIVE[1].fetch_add(len, Ordering::Relaxed);
        Shadow {
            buffer,
            host_shape: std::sync::OnceLock::new(),
            data,
            gpu,
            start,
            len,
            copied: Mutex::new(vec![0; pages as usize]),
            watched: AtomicU8::new(0),
            pending: Mutex::default(),
            flights: Mutex::default(),
            before: Mutex::default(),
            used: AtomicU64::new(crate::host::moment()),
            asked: [AtomicU64::new(u64::MAX), AtomicU64::new(0)],
            unsized_asks: AtomicU64::new(0),
            id: {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                NEXT.fetch_add(1, Ordering::Relaxed)
            },
            whole_at: AtomicU64::new(0),
            card: None,
            seen: AtomicU64::new(u64::MAX),
            window: false,
            mapped: false,
            owned: false,
            taken: false,
            pieces: false,
            fed: false,
            lines: None,
            uploaded: None,
            unzeroed: false,
            tail_zeroed: AtomicBool::new(false),
            readback: None,
            held: Default::default(),
            slab: None,
        }
    }

    /// The host copy object of a buffer of pieces (`crate::pieces`):
    /// `buffer` holds the pieces at addresses `[start, start + len)` (`start`
    /// on 64 KiB), and the copy is memory the GPU owns, as
    /// [`Shadow::owned_copy`]'s, with no page of it noted and not counted
    /// with the copies.
    pub(crate) fn pieces(buffer: ID3D12Resource, start: u64, len: u64) -> Shadow {
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let mut shadow = Shadow::new(buffer, std::ptr::null_mut(), gpu, start, 0);
        LIVE[0].fetch_sub(1, Ordering::Relaxed);
        shadow.len = len;
        *shadow.watched.get_mut() = NOT_WATCHED;
        shadow.owned = true;
        shadow.pieces = true;
        shadow
    }

    /// Whether this is a buffer of pieces (`crate::pieces`).
    pub(crate) fn pieces_buffer(&self) -> bool {
        self.pieces
    }

    /// The host copy of `[start, start + len)`, memory the GPU owns
    /// (`crate::regions::owned`): a buffer in the card's memory of the
    /// copy's size on 64 KiB, made zeroed, that no CPU maps. Shaped as a
    /// copy so that everything that binds, views or keeps one works on it
    /// unchanged; what copies does nothing ([`Shadow::refresh`],
    /// [`Shadow::gpu_writes`], [`Shadow::update`]).
    ///
    /// A buffer of the title's alias pool is placed in the pool's heap
    /// where its host copies share memory (`crate::poolheap`): its bytes
    /// are then another resource's outside its own passes, as on the
    /// console, and it is not zeroed. Another copy of 1 MiB or less is
    /// placed in a heap shared with other such copies, in a range never
    /// placed before (`crate::ownedslab`), so it is still zeroed; where
    /// small copies are packed (`crate::cardmem::pack_copies`), one of up
    /// to 192 KiB goes to a packed heap of 256 KiB instead
    /// (`crate::copyheaps::wants`).
    pub(super) fn owned_copy(start: u64, len: u64, window: bool) -> Option<Shadow> {
        let size = len.next_multiple_of(1 << 16);
        let (pooled, fallback_route) = if window {
            (None, OWNED_COPY_WINDOW)
        } else {
            match crate::poolheap::buffer(start as usize, size) {
                None => (None, OWNED_COPY_POOL_BUFFER_NONE),
                Some((heap, offset, placement)) => {
                    let buffer = host()?
                        .owned_title_buffer(size, Some((&heap, offset)))
                        .filter(|buffer| crate::poolheap::hold(buffer, &heap, Some(placement)));
                    if buffer.is_none() {
                        crate::poolheap::refused();
                        (None, OWNED_COPY_POOL_FAILED)
                    } else {
                        (buffer, OWNED_COPY_POOL_HIT)
                    }
                }
            }
        };
        // Else placed with other copies (`crate::ownedslab`), zeroed as a
        // committed buffer is.
        let mut slab = None;
        let pooled = pooled.or_else(|| {
            if crate::copyheaps::wants(size) {
                return None;
            }
            let (heap, offset, placed) = crate::ownedslab::place(size)?;
            let buffer = host()?
                .owned_title_buffer(size, Some((&heap, offset)))
                .filter(|buffer| crate::poolheap::hold(buffer, &heap, None))?;
            slab = Some(placed);
            Some(buffer)
        });
        let placed = pooled.is_some();
        let mut packed = false;
        let buffer = match pooled {
            Some(buffer) => buffer,
            None => match crate::copyheaps::buffer(size, |heap, offset| host()?.owned_title_buffer(size, Some((heap, offset)))) {
                Some(buffer) => {
                    packed = true;
                    buffer
                }
                None => host()?.owned_title_buffer(size, None)?,
            },
        };
        // Counted once the copy has its buffer, never for one not made, and
        // by the buffer it got: a packed copy is not a committed one.
        record_owned_copy_stats(owned_copy_route(fallback_route, placed, slab.is_some(), packed), size);
        crate::host::name(&buffer, || format!("title memory {start:#x}+{len:#x}, the GPU's"));
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let mut shadow = Shadow::new(buffer, std::ptr::null_mut(), gpu, start, len);
        *shadow.watched.get_mut() = NOT_WATCHED;
        shadow.window = window;
        shadow.owned = true;
        shadow.slab = slab;
        shadow.taken = !window && crate::regions::in_taken(start as usize, len as usize);
        OWNED_LIVE[0].fetch_add(1, Ordering::Relaxed);
        OWNED_LIVE[1].fetch_add(size, Ordering::Relaxed);
        if window {
            OWNED_LIVE[2].fetch_add(1, Ordering::Relaxed);
        }
        if shadow.taken {
            TAKEN_LIVE[0].fetch_add(1, Ordering::Relaxed);
            TAKEN_LIVE[1].fetch_add(size, Ordering::Relaxed);
            shadow.readback = crate::copyback::readbacks::of(start as usize, len as usize);
        }
        tracing::trace!(
            start = format_args!("{start:#x}"),
            len,
            window,
            "host copy: of memory the GPU owns, made in the card's memory"
        );
        Some(shadow)
    }

    /// Whether the memory is the GPU's (`crate::regions::owned`): the
    /// copy is the only holder of its bytes, in the card's memory. Not a
    /// buffer object's copy ([`Shadow::uploaded_copy`]) nor the fed heap
    /// ([`Shadow::fed_copy`]): they have that shape, but title memory holds
    /// their bytes too, and the layer's readers read them there.
    pub(crate) fn owned(&self) -> bool {
        self.owned && self.uploaded.is_none() && !self.fed
    }

    #[cfg(test)]
    pub(crate) fn test_fed(bytes: &'static [u8]) -> Arc<Shadow> {
        Arc::new(Self::fed_copy(bytes.as_ptr() as u64, bytes.len() as u64).unwrap())
    }

    /// Give an isolated descriptor test a registered copy with real alias grids.
    #[cfg(test)]
    pub(crate) fn register_test_fed(bytes: &'static [u8]) -> Arc<Shadow> {
        let copy = Self::test_fed(bytes);
        super::register::register(1, copy.start, bytes.len() as u64);
        super::table::buffers_mut().get_mut(&(copy.start, 1)).unwrap().shadow = Some(copy.clone());
        copy
    }

    /// The title's graphics heap fed (`crate::heapfeed`): a buffer in the
    /// card's memory of the heap's title buffer's size on 64 KiB, made
    /// zeroed, that no CPU maps, placed over a host heap of its own
    /// ([`Shadow::on_element`] places more in it). Shaped as [`Shadow::owned_copy`]'s, so that
    /// everything that binds, views or keeps a copy works on it unchanged:
    /// nothing refreshes it, guards it, compares it or copies it back
    /// ([`Shadow::refresh`], [`Shadow::gpu_writes`], [`Shadow::update`]);
    /// its bytes go up from title memory through the feed. Not counted with
    /// the copies of memory the GPU owns.
    pub(super) fn fed_copy(start: u64, len: u64) -> Option<Shadow> {
        let size = len.next_multiple_of(1 << 16);
        let (buffer, heap) = host()?.uav_buffer_in_heap(crate::hostmem::Pool::FedHeap, size, LEAD)?;
        crate::host::name(&buffer, || format!("the title's graphics heap {start:#x}+{len:#x}, fed in the card's memory"));
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let mut shadow = Shadow::new(buffer, std::ptr::null_mut(), gpu, start, len);
        *shadow.watched.get_mut() = NOT_WATCHED;
        shadow.owned = true;
        shadow.fed = true;
        shadow.lines = Some(Lines { heap, bytes: size, made: Mutex::new(Vec::new()) });
        Some(shadow)
    }

    /// Whether the copy's bytes can be had in a buffer on another element
    /// grid ([`Shadow::on_element`]): the fed heap.
    pub(crate) fn has_grids(&self) -> bool {
        self.lines.is_some()
    }

    /// A host buffer showing the copy's bytes in which title address
    /// `address` lies a whole number of `element`s from the buffer's first
    /// byte: the buffer, the offset of `address` in it, and its bytes.
    /// A missing grid is permanent. Failure to place its buffer is retryable.
    ///
    /// A host typed buffer view begins a whole number of elements into its
    /// buffer (`FirstElement`); the console's begins at any address on 4
    /// bytes. The title's views of 12-byte elements (R32G32B32: the entity
    /// boxes `CS_ShadowTileClassify` reads, which the title puts on a
    /// transient page on 16 bytes each frame) are so on an element of the
    /// copy's buffer one time in three, and the other two the view read
    /// nothing. A buffer placed in the same host heap 64 KiB further moves
    /// the grid by 65,536 mod 12 = 4 bytes, so a buffer from the heap's 0th,
    /// 1st or 2nd line has such a view on an element.
    ///
    /// The fed heap's copy is placed in a heap of the layer's for this
    /// ([`Shadow::fed_copy`]), [`LEAD`] bytes up: the buffers from its other
    /// lines take no memory and show the copy's bytes, which
    /// reach the card through the copy's own buffer alone (the feed's
    /// copies, in submissions of their own ahead of the lists'; shaders'
    /// writes). No aliasing barrier is recorded between a list's write
    /// through the copy's buffer and its read of the same bytes through
    /// one of these, which D3D12 asks for of overlapping placed resources
    /// within one submission: the host is taken to read a buffer's bytes
    /// where they lie.
    ///
    /// A view in the copy's first lines has no line above the copy's start
    /// below it: its buffer starts in the [`LEAD`] lines below the copy,
    /// whose bytes no view reads (a view begins in the copy). Every other
    /// copy is a buffer of its own with no heap to place in: its views off
    /// its elements are left null. Unordered views off an element are not
    /// made here at all (`crate::descriptor::host` `buffer_uav`).
    pub(crate) fn on_element(&self, address: u64, element: u64) -> Result<(ID3D12Resource, u64, u64), BufferFailure> {
        let lines = self.lines.as_ref().ok_or(BufferFailure::Refused)?;
        let offset = address.checked_sub(self.start).ok_or(BufferFailure::Refused)?;
        let from = grid_start(offset, element, LEAD).ok_or(BufferFailure::Refused)?;
        let end = LEAD + lines.bytes;
        if from >= end {
            return Err(BufferFailure::Refused);
        }
        let bytes = end - from;
        let at = LEAD + offset - from;
        let mut made = lines.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(buffer) = made.iter().find(|m| m.0 == from) {
            return Ok((buffer.1.clone(), at, bytes));
        }
        let buffer = host().and_then(|h| h.uav_buffer_from(&lines.heap, from, bytes)).ok_or(BufferFailure::Retry)?;
        crate::host::name(&buffer, || {
            format!("the title's graphics heap fed in the card's memory from {from:#x}, for typed views on an element")
        });
        tracing::debug!(
            "fed graphics heap: a buffer of {} MB placed at {from:#x} of its host heap of {} MB for typed buffer views of \
             {element}-byte elements on its element grid",
            bytes >> 20,
            end >> 20
        );
        made.push((from, buffer.clone()));
        Ok((buffer, at, bytes))
    }

    /// Whether this is the fed heap ([`Shadow::fed_copy`]).
    pub(crate) fn fed(&self) -> bool {
        self.fed
    }

    /// Whether what shaders write stays in the host buffer with nothing to
    /// declare, compare or copy back: the fed heap (its card buffer holds
    /// the card's writes alone).
    pub(crate) fn writes_stay(&self) -> bool {
        self.fed
    }

    /// The readback object this is the copy of (`crate::copyback`).
    pub(crate) fn readback(&self) -> Option<&Arc<crate::copyback::readbacks::Readback>> {
        self.readback.as_ref()
    }

    /// Whether this is the copy of a buffer object of `crate::bufobj`'s
    /// class ([`Shadow::uploaded_copy`]).
    pub(crate) fn uploaded(&self) -> bool {
        self.uploaded.is_some()
    }

    /// Diagnostics (the bind path's repeat check, `crate::draw`): the buffer
    /// object this is the copy of.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn object(&self) -> Option<&Arc<crate::bufobj::Object>> {
        self.uploaded.as_ref()
    }

    /// The copy of the buffer object `object` (`crate::bufobj`): a buffer
    /// in the card's memory of the object's size on 64 KiB that no CPU
    /// maps, counted apart from the copies of memory the GPU owns.
    ///
    /// It is a piece of one of the layer's card heaps (`crate::heaps`,
    /// pieces up to 32 MiB), not a committed buffer of its own: a committed
    /// buffer is a kernel allocation, and at a world's first frame the
    /// recording threads make thousands of these copies (about 5,900, 1.1 s
    /// of their time, in one measured run). A piece is not zeroed, which
    /// this copy does not need: every byte of the object goes up to it
    /// ahead of the submission that first uses it ([`first_sends`]), and
    /// with them zeros for the copy's tail past the object to the next
    /// 64 KiB ([`OwnedSend::tail`]): views reach into it (a typed view's
    /// slack, a constant view's 256 bytes), and there a committed buffer
    /// has zeros. A copy too large for a piece, or one the device
    /// refuses to place, is committed and zeroed, as before, and so is one
    /// asked for `zeroed`: the copy whose first upload cannot be made
    /// ([`lookup`]), which nothing else would fill. If that committed buffer
    /// cannot be made, the lookup has no copy, as when a copy could not be
    /// made at all: a placed copy is never handed out unfilled.
    ///
    /// On a card where the small copies are packed (`crate::copyheaps`,
    /// copies up to 192 KiB), a small one goes to those heaps first, as
    /// before: they are made zeroed and a place in them is used once.
    pub(crate) fn uploaded_copy(object: Arc<crate::bufobj::Object>, zeroed: bool) -> Option<Shadow> {
        let (start, len) = (object.start as u64, object.len as u64);
        let size = len.next_multiple_of(1 << 16);
        let host = host()?;
        let committed = || host.uav_buffer(crate::hostmem::Pool::Copies, size);
        // Where small copies are packed, a small one is: its place is new
        // and zeroed, so it serves a `zeroed` one as well.
        let packed = crate::copyheaps::buffer(size, |heap, offset| host.uav_buffer_from(heap, offset, size));
        let (buffer, made_zeroed) = match packed {
            Some(buffer) => (buffer, true),
            // No piece without the zeros its tail takes.
            None => uploaded_buffer(&host.device, size, zeroed || host.zeros().is_none(), committed)?,
        };
        crate::host::name(&buffer, || format!("buffer object {start:#x}+{len:#x}, uploaded"));
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let mut shadow = Shadow::new(buffer, std::ptr::null_mut(), gpu, start, len);
        *shadow.watched.get_mut() = NOT_WATCHED;
        shadow.owned = true;
        shadow.uploaded = Some(object);
        shadow.unzeroed = !made_zeroed;
        UPLOADED_LIVE[0].fetch_add(1, Ordering::Relaxed);
        UPLOADED_LIVE[1].fetch_add(size, Ordering::Relaxed);
        Some(shadow)
    }

    /// `[address, address + len)` cut to the buffer, as offsets in the copy.
    pub(super) fn inside(&self, address: usize, len: usize) -> (usize, usize) {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let from = address.clamp(start, end);
        (from - start, (address + len).clamp(from, end) - start)
    }
}

#[cfg(test)]
mod grid_start_tests {
    use super::{LEAD, grid_start};

    const LINE: u64 = 1 << 16;

    /// The view's first byte lies a whole number of elements into the
    /// buffer from `from`, and inside the copy.
    fn on_grid(offset: u64, element: u64, from: u64) -> bool {
        let at = LEAD + offset;
        from != LEAD && from % LINE == 0 && from <= at && (at - from) % element == 0
    }

    /// The two views two play runs left null: 12-byte elements in the
    /// copy's first line, 8 and 4 bytes past an element.
    #[test]
    fn first_line_views_get_a_buffer_from_below_the_copy() {
        for offset in [30_032, 8_656] {
            let from = grid_start(offset, 12, LEAD).expect("a line below the copy");
            assert!(from < LEAD, "offset {offset}: from {from:#x}");
            assert!(on_grid(offset, 12, from), "offset {offset}");
        }
    }

    /// Without the lines below, as before, they had none.
    #[test]
    fn without_a_lead_first_line_views_have_none() {
        assert_eq!(grid_start(30_032, 12, 0), None);
        assert_eq!(grid_start(8_656, 12, 0), None);
    }

    /// Views past the first lines keep the buffer above the copy's start
    /// they had before (one line up for 4 past an element, two for 8).
    #[test]
    fn later_views_keep_their_line_above() {
        let four_past = 3 * LINE + 4 * 12 + 4 - (3 * LINE) % 12;
        let from = grid_start(four_past, 12, LEAD).unwrap();
        assert!(from > LEAD && on_grid(four_past, 12, from));
        assert_eq!(grid_start(four_past, 12, 0).map(|f| f + LEAD), Some(from));
    }

    /// Every dword of the copy's first lines is reached for 12-byte elements.
    #[test]
    fn every_dword_in_the_first_lines_is_reached() {
        for offset in (0..2 * LINE).step_by(4) {
            if offset % 12 == 0 {
                continue;
            }
            let from = grid_start(offset, 12, LEAD).unwrap_or_else(|| panic!("offset {offset}"));
            assert!(on_grid(offset, 12, from), "offset {offset}");
        }
    }

    #[test]
    fn no_element_no_grid() {
        assert_eq!(grid_start(100, 0, LEAD), None);
    }
}


#[cfg(test)]
mod owned_copy_stats_tests {
    use super::{ OWNED_COPY_POOL_BUFFER_NONE, OWNED_COPY_POOL_FAILED, OWNED_COPY_POOL_HIT, OWNED_COPY_WINDOW, owned_copy_route};
    use crate::shadow::memory::OWNED_COPY_PACKED;
    use crate::shadow::memory::OWNED_COPY_ROUTES;
    use crate::shadow::memory::OWNED_COPY_SLAB;
    use crate::shadow::memory::owned_copy_size_bucket;

    /// What one call of the counter costs an owned copy, in whichever state
    /// `PALMLINE_OWNED_COPY_STATS` puts this process: run once without it (the
    /// cached branch alone) and once with it at 1 (two relaxed adds).
    /// `cargo test -p palmline-gpu --lib benchmark_record_owned_copy_stats -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn benchmark_record_owned_copy_stats() {
        const CALLS: u64 = 50_000_000;
        let on = crate::shadow::memory::owned_copy_stats_enabled();
        let started = std::time::Instant::now();
        for i in 0..CALLS {
            let size = std::hint::black_box(4096 + (i & 0xffff) * 64);
            super::record_owned_copy_stats(std::hint::black_box((i % OWNED_COPY_ROUTES as u64) as usize), size);
        }
        let ns = started.elapsed().as_nanos() as f64 / CALLS as f64;
        println!("record_owned_copy_stats, PALMLINE_OWNED_COPY_STATS {}: {ns:.2} ns a call", if on { "on" } else { "off" });
    }

    /// Each way `Shadow::owned_copy` can get its buffer, and the one route
    /// it is counted under.
    #[test]
    fn a_copy_is_counted_by_where_its_buffer_came_from() {
        // The alias pool gave the buffer.
        assert_eq!(owned_copy_route(OWNED_COPY_POOL_HIT, true, false, false), OWNED_COPY_POOL_HIT);
        // The pool had none, or its buffer could not be made or held, and
        // the shared heap of small copies took the copy: the slab's, not
        // the pool's (what the rebase of #1671 added).
        assert_eq!(owned_copy_route(OWNED_COPY_POOL_BUFFER_NONE, true, true, false), OWNED_COPY_SLAB);
        assert_eq!(owned_copy_route(OWNED_COPY_POOL_FAILED, true, true, false), OWNED_COPY_SLAB);
        // A window never asks the pool; small ones go to the slab too.
        assert_eq!(owned_copy_route(OWNED_COPY_WINDOW, true, true, false), OWNED_COPY_SLAB);
        // The slab refused as well (too large, or no room): a committed
        // buffer, counted by why the pool did not give one.
        assert_eq!(owned_copy_route(OWNED_COPY_WINDOW, false, false, false), OWNED_COPY_WINDOW);
        assert_eq!(
            owned_copy_route(OWNED_COPY_POOL_BUFFER_NONE, false, false, false),
            OWNED_COPY_POOL_BUFFER_NONE
        );
        assert_eq!(owned_copy_route(OWNED_COPY_POOL_FAILED, false, false, false), OWNED_COPY_POOL_FAILED);
        // Neither placed it, but the shared copy heap took it
        // (`crate::copyheaps::buffer`): packed, whatever the pool's reason,
        // and never under a reason that stands for a committed buffer.
        for asked in [OWNED_COPY_WINDOW, OWNED_COPY_POOL_BUFFER_NONE, OWNED_COPY_POOL_FAILED] {
            assert_eq!(owned_copy_route(asked, false, false, true), OWNED_COPY_PACKED, "asked {asked}");
        }
        // A placed buffer is never also packed (`copyheaps` is tried only
        // when nothing was placed), but if it were, the placement wins.
        assert_eq!(owned_copy_route(OWNED_COPY_POOL_HIT, true, false, true), OWNED_COPY_POOL_HIT);
        assert_eq!(owned_copy_route(OWNED_COPY_POOL_FAILED, true, true, true), OWNED_COPY_SLAB);
        // Every route is a row of the table.
        for route in [
            OWNED_COPY_WINDOW,
            OWNED_COPY_POOL_BUFFER_NONE,
            OWNED_COPY_POOL_FAILED,
            OWNED_COPY_POOL_HIT,
            OWNED_COPY_SLAB,
            OWNED_COPY_PACKED,
        ] {
            assert!(route < OWNED_COPY_ROUTES);
        }
    }

    #[test]
    fn padded_copy_size_buckets_cover_boundaries() {
        assert_eq!(owned_copy_size_bucket(64 * 1024), 0);
        assert_eq!(owned_copy_size_bucket(64 * 1024 + 1), 1);
        assert_eq!(owned_copy_size_bucket(256 * 1024), 1);
        assert_eq!(owned_copy_size_bucket(256 * 1024 + 1), 2);
        assert_eq!(owned_copy_size_bucket(1024 * 1024), 2);
        assert_eq!(owned_copy_size_bucket(1024 * 1024 + 1), 3);
        assert_eq!(owned_copy_size_bucket(4 * 1024 * 1024), 3);
        assert_eq!(owned_copy_size_bucket(4 * 1024 * 1024 + 1), 4);
        assert_eq!(owned_copy_size_bucket(16 * 1024 * 1024), 4);
        assert_eq!(owned_copy_size_bucket(16 * 1024 * 1024 + 1), 5);
        assert_eq!(owned_copy_size_bucket(64 * 1024 * 1024), 5);
        assert_eq!(owned_copy_size_bucket(64 * 1024 * 1024 + 1), 6);
    }
}

#[cfg(test)]
mod card_dirty_tests {
    use crate::shadow::card::card_dirty_from;
    use crate::shadow::card::card_sweep_due;
    use crate::shadow::card::mark_card_dirty;
    use crate::shadow::card::note_carded_in;
    use crate::shadow::card::take_card_dirty;
    use std::sync::atomic::AtomicUsize;
    use super::*;

    #[test]
    fn take_card_dirty_tracks_dirty_sent_and_active_counter_lifecycle() {
        let dirty = Mutex::new(Vec::new());
        let has_dirty = AtomicBool::new(false);
        let sent = Mutex::new(Vec::new());
        let has_sent = AtomicBool::new(false);
        let active_sent = AtomicUsize::new(0);

        // Idle fast path: neither hint set -> returns empty and leaves counter 0.
        assert!(take_card_dirty(&dirty, &has_dirty, &sent, &has_sent, &active_sent, 0, 1).is_empty());
        assert_eq!(active_sent.load(Ordering::Acquire), 0);

        // Mark dirty -> drains ranges, moves them to `sent` stamped with sent_as=5,
        // clears `has_dirty`, sets `has_sent`, and increments `active_sent` once.
        dirty.lock().unwrap().push((0, 64));
        dirty.lock().unwrap().push((128, 256));
        has_dirty.store(true, Ordering::Release);

        let drained = take_card_dirty(&dirty, &has_dirty, &sent, &has_sent, &active_sent, 0, 5);
        assert_eq!(drained, vec![(0, 64), (128, 256)]);
        assert!(!has_dirty.load(Ordering::Acquire));
        assert!(has_sent.load(Ordering::Acquire));
        assert_eq!(active_sent.load(Ordering::Acquire), 1);

        // Second dirty while `has_sent` is already true must NOT double-increment `active_sent`.
        dirty.lock().unwrap().push((256, 320));
        has_dirty.store(true, Ordering::Release);
        let drained2 = take_card_dirty(&dirty, &has_dirty, &sent, &has_sent, &active_sent, 4, 6);
        assert_eq!(drained2, vec![(256, 320)]);
        assert!(has_sent.load(Ordering::Acquire));
        assert_eq!(active_sent.load(Ordering::Acquire), 1);

        // Fetch advances to 5: entries at sent_as=5 expire, sent_as=6 remains -> active_sent stays 1.
        assert!(take_card_dirty(&dirty, &has_dirty, &sent, &has_sent, &active_sent, 5, 7).is_empty());
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert!(has_sent.load(Ordering::Acquire));
        assert_eq!(active_sent.load(Ordering::Acquire), 1);

        // Fetch advances to 6: all `sent` entries expire -> clears `has_sent` and decrements back to 0.
        assert!(take_card_dirty(&dirty, &has_dirty, &sent, &has_sent, &active_sent, 6, 8).is_empty());
        assert!(sent.lock().unwrap().is_empty());
        assert!(!has_sent.load(Ordering::Acquire));
        assert_eq!(active_sent.load(Ordering::Acquire), 0);
    }

    /// Writers on several threads mark disjoint ranges of several cards
    /// ([`mark_card_dirty`], as `Shadow::card_changed`) while a sweeper runs
    /// [`card_dirty`]'s steps ([`card_sweep_due`], then [`card_dirty_from`] with
    /// [`take_card_dirty`]) as often as it can. With one more sweep after the
    /// writers are done, every range marked was taken exactly once: none was
    /// left behind a hint cleared under it, none taken twice. When the fetches
    /// catch up, the sent notes go and the active counter is back to 0.
    #[test]
    fn concurrent_marks_against_sweeps_lose_no_dirty_range() {
        struct TestCard {
            id: usize,
            dirty: Mutex<Vec<(usize, usize)>>,
            has_dirty: AtomicBool,
            sent: Mutex<Vec<(usize, usize, u64)>>,
            has_sent: AtomicBool,
        }
        const CARDS: usize = 4;
        const WRITERS: usize = 8;
        const MARKS: usize = 2_000;

        let any_dirty = AtomicBool::new(false);
        let active_sent = AtomicUsize::new(0);
        let cards: Vec<Arc<TestCard>> = (0..CARDS)
            .map(|id| {
                Arc::new(TestCard {
                    id,
                    dirty: Mutex::new(Vec::new()),
                    has_dirty: AtomicBool::new(false),
                    sent: Mutex::new(Vec::new()),
                    has_sent: AtomicBool::new(false),
                })
            })
            .collect();
        let carded = Mutex::new(Vec::new());
        for card in &cards {
            note_carded_in(&carded, card);
        }
        // One sweep as `card_dirty` makes it, sent as `sent_as`, the fetches
        // merged up to the sweep before: (card, range) taken.
        let sweep = |sent_as: u64| -> Vec<(usize, (usize, usize))> {
            if !card_sweep_due(&any_dirty, &active_sent) {
                return Vec::new();
            }
            card_dirty_from(&carded, |c: &TestCard| {
                take_card_dirty(&c.dirty, &c.has_dirty, &c.sent, &c.has_sent, &active_sent, sent_as - 1, sent_as)
            })
            .into_iter()
            .flat_map(|(c, ranges)| ranges.into_iter().map(move |r| (c.id, r)))
            .collect()
        };

        let done = AtomicBool::new(false);
        // Writers and sweeper start together.
        let start = std::sync::Barrier::new(WRITERS + 1);
        let (mut taken, mut sweeps) = std::thread::scope(|s| {
            let writers: Vec<_> = (0..WRITERS)
                .map(|w| {
                    let (cards, any_dirty, start) = (&cards, &any_dirty, &start);
                    s.spawn(move || {
                        start.wait();
                        for i in 0..MARKS {
                            let n = w * MARKS + i;
                            let c = &cards[n % CARDS];
                            mark_card_dirty(&c.dirty, &c.has_dirty, any_dirty, n * 64, n * 64 + 16);
                        }
                    })
                })
                .collect();
            let sweeper = s.spawn(|| {
                let (mut taken, mut sweeps) = (Vec::new(), 1u64);
                start.wait();
                while !done.load(Ordering::Acquire) {
                    sweeps += 1;
                    taken.extend(sweep(sweeps));
                }
                (taken, sweeps)
            });
            for w in writers {
                w.join().expect("writer");
            }
            done.store(true, Ordering::Release);
            sweeper.join().expect("sweeper")
        });
        // The writers are done: the next sweep takes all that is left.
        sweeps += 1;
        taken.extend(sweep(sweeps));

        // Disjoint, non-touching ranges: none is joined with another.
        let mut expected: Vec<(usize, (usize, usize))> =
            (0..WRITERS * MARKS).map(|n| (n % CARDS, (n * 64, n * 64 + 16))).collect();
        expected.sort_unstable();
        taken.sort_unstable();
        assert_eq!(taken.len(), expected.len(), "ranges lost or taken twice");
        assert_eq!(taken, expected);
        assert!(!any_dirty.load(Ordering::Acquire));
        for c in &cards {
            assert!(!c.has_dirty.load(Ordering::Acquire));
            assert!(c.dirty.lock().unwrap().is_empty());
        }
        // Nothing was marked since: the next sweep finds nothing to take.
        assert!(sweep(sweeps + 1).is_empty());

        // Every fetch merged: the sent notes go, and the counter with them.
        assert!(
            card_dirty_from(&carded, |c: &TestCard| {
                take_card_dirty(&c.dirty, &c.has_dirty, &c.sent, &c.has_sent, &active_sent, u64::MAX, u64::MAX)
            })
            .is_empty()
        );
        assert_eq!(active_sent.load(Ordering::Acquire), 0);
        assert!(cards.iter().all(|c| !c.has_sent.load(Ordering::Acquire) && c.sent.lock().unwrap().is_empty()));
    }

    #[test]
    #[ignore]
    fn benchmark_card_dirty_clean_and_sparse_sweep() {
        use std::hint::black_box;
        use std::time::Instant;

        struct BenchCard {
            dirty: Mutex<Vec<(usize, usize)>>,
            has_dirty: AtomicBool,
            sent: Mutex<Vec<(usize, usize, u64)>>,
            has_sent: AtomicBool,
        }

        const CARDS: usize = 128;
        const CLEAN_ITERS: usize = 200_000;
        const SPARSE_ITERS: usize = 50_000;

        let any_dirty = AtomicBool::new(false);
        let active_sent = AtomicUsize::new(0);
        let cards: Vec<Arc<BenchCard>> = (0..CARDS)
            .map(|_| {
                Arc::new(BenchCard {
                    dirty: Mutex::new(Vec::new()),
                    has_dirty: AtomicBool::new(false),
                    sent: Mutex::new(Vec::new()),
                    has_sent: AtomicBool::new(false),
                })
            })
            .collect();
        let carded = Mutex::new(Vec::new());
        for c in &cards {
            note_carded_in(&carded, c);
        }

        // 1. Clean submission sweep (0 dirty, 0 active sent): old always locked CARDED + 2*N card mutexes.
        let t0 = Instant::now();
        let mut old_clean = 0usize;
        for step in 0..CLEAN_ITERS {
            let fetched = step as u64;
            let sent_as = fetched + 1;
            let res = card_dirty_from(&carded, |c: &BenchCard| {
                let mut dirty = c.dirty.lock().unwrap_or_else(|e| e.into_inner());
                let ranges = std::mem::take(&mut *dirty);
                let mut sent = c.sent.lock().unwrap_or_else(|e| e.into_inner());
                sent.retain(|s| s.2 > fetched);
                sent.extend(ranges.iter().map(|&(a, b)| (a, b, sent_as)));
                ranges
            });
            old_clean += black_box(res.len());
        }
        let old_clean_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let mut new_clean = 0usize;
        for step in 0..CLEAN_ITERS {
            let fetched = step as u64;
            let sent_as = fetched + 1;
            let res = if !card_sweep_due(&any_dirty, &active_sent) {
                Vec::new()
            } else {
                card_dirty_from(&carded, |c: &BenchCard| {
                    take_card_dirty(&c.dirty, &c.has_dirty, &c.sent, &c.has_sent, &active_sent, fetched, sent_as)
                })
            };
            new_clean += black_box(res.len());
        }
        let new_clean_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(old_clean, new_clean);

        // 2. Sparse dirty sweep (2 of 128 cards marked dirty per submission): per-card hints skip 126 untouched cards.
        let t2 = Instant::now();
        let mut old_sparse = 0usize;
        for step in 1..=SPARSE_ITERS as u64 {
            for idx in [0usize, 64] {
                let mut dirty = cards[idx].dirty.lock().unwrap();
                dirty.push((0, 256));
            }
            let res = card_dirty_from(&carded, |c: &BenchCard| {
                let mut dirty = c.dirty.lock().unwrap_or_else(|e| e.into_inner());
                let ranges = std::mem::take(&mut *dirty);
                let mut sent = c.sent.lock().unwrap_or_else(|e| e.into_inner());
                sent.retain(|s| s.2 > step - 1);
                sent.extend(ranges.iter().map(|&(a, b)| (a, b, step)));
                ranges
            });
            old_sparse += black_box(res.len());
        }
        let old_sparse_ms = t2.elapsed().as_secs_f64() * 1000.0;

        for c in &cards {
            c.sent.lock().unwrap().clear();
        }

        let t3 = Instant::now();
        let mut new_sparse = 0usize;
        for step in 1..=SPARSE_ITERS as u64 {
            for idx in [0usize, 64] {
                mark_card_dirty(&cards[idx].dirty, &cards[idx].has_dirty, &any_dirty, 0, 256);
            }
            let res = if !card_sweep_due(&any_dirty, &active_sent) {
                Vec::new()
            } else {
                card_dirty_from(&carded, |c: &BenchCard| {
                    take_card_dirty(&c.dirty, &c.has_dirty, &c.sent, &c.has_sent, &active_sent, step - 1, step)
                })
            };
            new_sparse += black_box(res.len());
        }
        let new_sparse_ms = t3.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(old_sparse, new_sparse);

        println!(
            "shadow card_dirty clean sweep ({CARDS} cards x {CLEAN_ITERS}): old={old_clean_ms:.2} ms -> new={new_clean_ms:.2} ms ({:.2}x)",
            old_clean_ms / new_clean_ms
        );
        println!(
            "shadow card_dirty sparse sweep (2/{CARDS} dirty x {SPARSE_ITERS}): old={old_sparse_ms:.2} ms -> new={new_sparse_ms:.2} ms ({:.2}x)",
            old_sparse_ms / new_sparse_ms
        );
    }
}

#[cfg(test)]
mod retire_tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock};

    use crate::shadow::table::Entry;
    use crate::shadow::register::insert_entry;
    use crate::shadow::register::unregister_from;

    struct TrackDrop(Arc<AtomicBool>);

    impl Drop for TrackDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn test_entry(end: u64, shadow: Option<TrackDrop>) -> Entry<TrackDrop> {
        Entry { end, shadow, taken: false, upload: false, object: None }
    }

    #[test]
    fn unregister_retires_shadow_after_releasing_buffers_lock() {
        let dropped = Arc::new(AtomicBool::new(false));
        let table = RwLock::new(BTreeMap::from([(
            (0x1000, 0x2000),
            test_entry(0x1400, Some(TrackDrop(Arc::clone(&dropped)))),
        )]));

        let mut changed_range = None;
        let mut retired = None;
        unregister_from(
            || table.write().unwrap(),
            0x2000,
            0x1000,
            |start, end| {
                assert!(
                    table.try_read().is_err(),
                    "stage::changed must still run while BUFFERS write lock is held"
                );
                assert!(!dropped.load(Ordering::SeqCst), "shadow must not drop under BUFFERS write lock");
                changed_range = Some((start, end));
            },
            |shadow| {
                assert!(
                    table.try_write().is_ok(),
                    "BUFFERS write lock must be released before retiring shadow"
                );
                assert!(!dropped.load(Ordering::SeqCst), "shadow must reach retire alive");
                retired = Some(shadow);
            },
        );

        assert_eq!(changed_range, Some((0x1000, 0x1400)));
        assert!(retired.is_some());
        assert!(table.read().unwrap().is_empty());
        assert!(!dropped.load(Ordering::SeqCst));
        drop(retired);
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn insert_entry_collects_replaced_shadow_for_retirement() {
        let dropped = Arc::new(AtomicBool::new(false));
        let mut map = BTreeMap::from([(
            (0x4000, 0x5000),
            test_entry(0x4800, Some(TrackDrop(Arc::clone(&dropped)))),
        )]);
        let mut told = 0x4400;
        let mut stale = Vec::new();

        insert_entry(&mut map, (0x4000, 0x5000), test_entry(0x4400, None), &mut told, &mut stale);

        assert_eq!(told, 0x4800);
        assert_eq!(stale.len(), 1);
        assert!(!dropped.load(Ordering::SeqCst), "replaced shadow must not drop inline under BUFFERS.write()");
        drop(stale);
        assert!(dropped.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod carded_tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, RwLock, Weak};
    use std::thread;

    use crate::shadow::table::Entry;
    use crate::shadow::memory::batch_shadow_chunks;
    use crate::shadow::card::card_dirty_from;
    use crate::shadow::memory::let_go_idle_from;
    use crate::shadow::card::note_carded_in;

    #[derive(Default)]
    struct MockCard {
        dirty: Mutex<Vec<(usize, usize)>>,
        len: u64,
    }

    #[test]
    fn let_go_idle_empty_skips_memory_queries_and_retirement() {
        let loose = Mutex::new(BTreeMap::<_, Arc<MockCard>>::new());
        let carded = Mutex::new(Vec::new());
        let mut queried = false;
        let_go_idle_from(&loose, &carded, || {
            queried = true;
            |_| true
        }, |_| panic!("empty sweep retired a window"));
        assert!(!queried);
        assert!(carded.lock().unwrap().is_empty());
    }

    #[test]
    fn let_go_idle_prunes_dead_cards_without_evictions() {
        let live = Arc::new(MockCard::default());
        let dead = Arc::new(MockCard::default());
        let loose = Mutex::new(BTreeMap::from([((1, 1), live.clone())]));
        let carded = Mutex::new(vec![Arc::downgrade(&dead), Arc::downgrade(&live)]);
        drop(dead);

        let_go_idle_from(&loose, &carded, || {
            assert!(loose.try_lock().is_ok(), "memory query held the map lock");
            |_| true
        }, |_| panic!("a second owner still holds the window"));

        assert!(Arc::ptr_eq(&loose.lock().unwrap()[&(1, 1)], &live));
        let cards = carded.lock().unwrap();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].ptr_eq(&Arc::downgrade(&live)));
    }

    #[test]
    fn let_go_idle_batches_evictions_and_keeps_oversized_windows_whole() {
        const MIB: u64 = 1024 * 1024;
        let mut map = BTreeMap::new();
        for (i, size) in [4, 12, 8, 20, 4].into_iter().enumerate() {
            let len = size * MIB;
            map.insert((i as u64, len), Arc::new(MockCard { len, ..Default::default() }));
        }
        let loose = Mutex::new(map);
        let carded = Mutex::new(Vec::new());
        let mut batches = Vec::new();
        let_go_idle_from(&loose, &carded, || |_| true, |gone| {
            assert!(loose.try_lock().unwrap().is_empty());
            batch_shadow_chunks(gone, |s| s.len, |bytes, batch| {
                batches.push((bytes, batch.iter().map(|s| s.len / MIB).collect::<Vec<_>>()));
            });
        });
        assert_eq!(batches, [
            (16 << 20, vec![4, 12]),
            (8 << 20, vec![8]),
            (20 << 20, vec![20]),
            (4 << 20, vec![4]),
        ]);
    }

    fn take_mock_dirty(card: &MockCard) -> Vec<(usize, usize)> {
        std::mem::take(&mut *card.dirty.lock().unwrap())
    }

    #[test]
    fn note_carded_and_card_dirty_prune_dropped_losers_and_coalesce_ranges() {
        let carded: Mutex<Vec<Weak<MockCard>>> = Mutex::new(Vec::new());
        let loser = Arc::new(MockCard::default());
        note_carded_in(&carded, &loser);
        drop(loser);

        let winner = Arc::new(MockCard::default());
        note_carded_in(&carded, &winner);
        // `loser` should already be pruned on the next `note_carded_in`.
        assert_eq!(carded.lock().unwrap().len(), 1);

        winner.dirty.lock().unwrap().extend([(64, 128), (0, 64), (256, 512)]);
        let dirty = card_dirty_from(&carded, take_mock_dirty);
        assert_eq!(dirty.len(), 1);
        assert!(Arc::ptr_eq(&dirty[0].0, &winner));
        assert_eq!(dirty[0].1, vec![(0, 128), (256, 512)]);

        drop(dirty);
        drop(winner);
        assert!(card_dirty_from(&carded, take_mock_dirty).is_empty());
        assert!(carded.lock().unwrap().is_empty());
    }

    #[test]
    fn carded_registration_is_visible_as_soon_as_shadow_is_published() {
        let carded: Arc<Mutex<Vec<Weak<MockCard>>>> = Arc::new(Mutex::new(Vec::new()));
        let table: Arc<RwLock<BTreeMap<(u64, usize), Entry<Arc<MockCard>>>>> = Arc::new(RwLock::new(
            (0..64u64)
                .map(|i| {
                    (
                        (0x1000 * (i + 1), 1),
                        Entry { end: 0x1000 * (i + 1) + 0x1000, shadow: None, taken: false, upload: false, object: None },
                    )
                })
                .collect(),
        ));

        let carded_writer = Arc::clone(&carded);
        let table_writer = Arc::clone(&table);
        let writer = thread::spawn(move || {
            for i in 0..64u64 {
                let key = (0x1000 * (i + 1), 1);
                let copy = Arc::new(MockCard::default());
                note_carded_in(&carded_writer, &copy);
                let mut map = table_writer.write().unwrap();
                map.get_mut(&key).unwrap().shadow = Some(Arc::clone(&copy));
                drop(map);
                // Simulate extra post-unlock work (`owned_upload_held` / `retire`) that previously ran
                // before `CARDED.push`, widening the race window.
                thread::yield_now();
            }
        });

        for i in 0..64u64 {
            let key = (0x1000 * (i + 1), 1);
            let seen = loop {
                let map = table.read().unwrap();
                if let Some(shadow) = map.get(&key).and_then(|e| e.shadow.clone()) {
                    break shadow;
                }
                drop(map);
                thread::yield_now();
            };
            seen.dirty.lock().unwrap().push((i as usize * 16, i as usize * 16 + 16));
            let flushed = card_dirty_from(&carded, take_mock_dirty);
            assert!(
                flushed.iter().any(|(s, r)| Arc::ptr_eq(s, &seen) && r == &vec![(i as usize * 16, i as usize * 16 + 16)]),
                "published carded copy #{i} was missing from card_dirty sweep"
            );
        }

        writer.join().expect("writer completed");
    }
}
