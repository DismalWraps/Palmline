//! Making command lists and sending the layer's uploads: small lists, copies, textures,
//! mip levels and objects.

use crate::host::copies::COPY_PENDING;
use crate::host::copies::classes_not_run;
use crate::host::copies::COPY_SIGNALLED;
use crate::host::copies::copy_pending;
use crate::host::copies::copy_signalled;
use crate::host::copies::zero_pieces;
use crate::host::retiring::retire_release_many;
use crate::host::retiring::retire_release_payload;
use crate::host::reuse::FastSet;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::{Host, LISTS, transition};
#[cfg(feature = "diagnostics")]
use super::private_bytes;
use super::card_clock::{CARD_CLOCK_US, CardClock, ClockState, card_clock_held, card_clock_watch};
use super::copy_stream;
use super::copies::{
    COPIES_UNSIGNALLED, COPY_CLASSES, COPY_COUNTS, COPY_LISTS, COPY_LIST_COUNT, COPY_SIGNAL_COUNT,
    COPY_WAITS, Backing, CopyClass, CopyRef, CopyUp, Kept, PRE_SENDS, PreSend, SMALL_LISTS, SentFor, Small,
    copy_runs, keep_sent, keep_small, kept_give_back, kept_take,
};
use super::ready;
use super::failure::fail;
use super::host_list::{HostList, Prelude};
use super::moments::fresh_id;
use super::retiring::{finished, retire, retire_reference};
use super::scratch::Counted;

/// Maximum total bytes of buffer copies inlined onto the `GRAPHICS` queue
/// on UMA hosts to avoid cross-queue SDMA copies and fence waits.
const INLINE_COPY_MAX_BYTES: u64 = 512 << 10;

/// Whether small non-readback buffer copies in `GRAPHICS` submissions inline
/// directly on the graphics queue (`PALMLINE_INLINE_SMALL_COPIES=1`, UMA hosts
/// only; off by default). Off until an inlined copy is ordered against later
/// copies on the copy queue and against the compute queue: a copy-queue copy
/// to the same range, or a compute submission, can otherwise run before it.
/// Whether a batch with pieces (`has_pieces`) must stay on the copy queue:
/// their tile mappings go there (`PALMLINE_GEOMETRY_TILES_ON_COPY`).
fn pieces_on_copy(has_pieces: bool) -> bool {
    has_pieces && crate::sparse::geometry_on_copy()
}

fn inline_small_copies(host: &Host) -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| palmline_core::switch::on("PALMLINE_INLINE_SMALL_COPIES")) && host.is_uma()
}

/// `PALMLINE_SWEEP_SETTLE=1`: space `sweep()` calls 5 s apart behind flights
/// instead of 1 s (spacing only, no drain; see [`sweep_due`]).
pub(super) fn sweep_settle() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PALMLINE_SWEEP_SETTLE").is_some_and(|v| v == "1"))
}

/// AMD's PCI vendor id (DXGI `VendorId`).
const AMD: u32 = 0x1002;

/// Whether [`Host::copy_send_refs`] puts runs that overlap into one copy-queue list with an
/// enhanced `D3D12_BARRIER_TYPE_GLOBAL` barrier between them (`PALMLINE_COPY_ENHANCED_BARRIER`,
/// read once). Off by default on an AMD card under Windows: on AMD's Windows drivers that
/// barrier on a `COPY` list (the SDMA engine) hung the device (0x887A0006); each run then goes
/// in its own `ExecuteCommandLists`, which the copy queue runs in order. On by default on
/// other cards and under Wine (vkd3d-proton), which does not have that hang.
fn copy_enhanced_barrier(host: &Host) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let vendor = host.adapter_ids().map_or(0, |(vendor, _)| vendor);
        let value = std::env::var("PALMLINE_COPY_ENHANCED_BARRIER").ok();
        let on = copy_enhanced_barrier_for(vendor, super::mapped::on_wine(), value.as_deref());
        tracing::info!(
            on,
            vendor = format_args!("{vendor:#06x}"),
            "copy queue: overlapping runs in one list with a global barrier (PALMLINE_COPY_ENHANCED_BARRIER; off by \
             default on AMD, one submission per run instead)"
        );
        on
    })
}

/// [`copy_enhanced_barrier`] for a card of PCI vendor `vendor` and the variable's `value`:
/// `1`/`on`/`true`/`yes` on, `0`/`off`/`false`/`no` off (any case), anything else (`auto`,
/// unset) off on AMD under Windows and on elsewhere (also on AMD under Wine).
fn copy_enhanced_barrier_for(vendor: u32, wine: bool, value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => true,
        Some("0" | "off" | "false" | "no") => false,
        _ => vendor != AMD || wine,
    }
}

/// Whether [`Host::copy_send_refs`] sends `runs` runs in one list with global barriers between
/// them: with copy batching on (`opt`), more than one run, and the barrier allowed
/// ([`copy_enhanced_barrier`]).
fn one_list_for_runs(opt: bool, runs: usize, barrier_allowed: bool) -> bool {
    opt && barrier_allowed && runs > 1
}

/// Whether copies of `classes` go behind the host queues' work
/// ([`Host::copies_behind_queues`]): all but the fed heap's alone, which
/// no host queue writes.
fn copies_need_queues(mut classes: impl Iterator<Item = CopyClass>) -> bool {
    classes.any(|class| !matches!(class, CopyClass::Heap))
}

fn copy_runs_emit(
    list: &ID3D12GraphicsCommandList,
    copies: &[CopyRef<'_>],
    run: &mut [usize],
    opt: bool,
    local: &mut [u64; 2 * COPY_CLASSES],
) {
    // SAFETY: `list` is an open command list and all source/dest buffers remain live until submission finishes.
    unsafe {
        if opt {
            if run.len() > 2 {
                run.sort_unstable_by_key(|&i| {
                    let c = &copies[i];
                    (c.to.as_raw() as usize, c.from.as_raw() as usize, c.at)
                });
            }
            let mut i = 0;
            while i < run.len() {
                let first = &copies[run[i]];
                let mut len = first.len;
                let to_raw = first.to.as_raw();
                let from_raw = first.from.as_raw();
                while i + 1 < run.len() {
                    let next = &copies[run[i + 1]];
                    if next.class as usize == first.class as usize
                        && next.to.as_raw() == to_raw
                        && next.from.as_raw() == from_raw
                        && first.at + len == next.at
                        && first.offset + len == next.offset
                    {
                        len += next.len;
                        i += 1;
                    } else {
                        break;
                    }
                }
                list.CopyBufferRegion(first.to, first.at, first.from, first.offset, len);
                local[2 * first.class as usize] += 1;
                local[2 * first.class as usize + 1] += len;
                i += 1;
            }
        } else {
            for &idx in run.iter() {
                let copy = &copies[idx];
                list.CopyBufferRegion(copy.to, copy.at, copy.from, copy.offset, copy.len);
                local[2 * copy.class as usize] += 1;
                local[2 * copy.class as usize + 1] += copy.len;
            }
        }
    }
}

fn record_copy_stats(local: [u64; 2 * COPY_CLASSES], list_count: u64) {
    for (idx, val) in local.into_iter().enumerate() {
        if val != 0 {
            COPY_COUNTS[idx].fetch_add(val, Ordering::Relaxed);
        }
    }
    COPY_COUNTS[COPY_LIST_COUNT].fetch_add(list_count, Ordering::Relaxed);
}

impl Host {
    #[track_caller]
    pub(super) fn counted_list(&self, open: bool) -> windows::core::Result<HostList> {
        crate::made::at("host list", 0);
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let before = private_bytes();
        let list = self.make_list(open);
        LISTS[0].fetch_add(1, Ordering::Relaxed);
        // (May shrink while a list is made, on another thread's account:
        // added as it is, the sum is what counts.)
        #[cfg(feature = "diagnostics")]
        LISTS[2].fetch_add(private_bytes().wrapping_sub(before), Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::HostLists, 1);
            add(C::HostListNs, started.elapsed().as_nanos() as u64);
        }
        list
    }

    /// An allocator and a closed list of their own, for the card copies'
    /// lists ([`CardWork`], [`RelayFetch`]): sent and waited for on threads
    /// of their own, they keep their allocators.
    #[track_caller]
    pub(super) fn own_pair(&self) -> Option<Prelude> {
        crate::made::at("allocator and list", 0);
        // SAFETY: plain object creation.
        let made: windows::core::Result<Prelude> = super::again_on_oom(|| unsafe {
            (|| {
                let allocator: ID3D12CommandAllocator =
                    self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let list: ID3D12GraphicsCommandList =
                    self.device
                        .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.Close()?;
                Ok((allocator, list))
            })()
        });
        match made {
            Ok(pair) => Some(pair),
            Err(e) => {
                tracing::warn!(error = %e, "copies in the card's memory: no allocator and list");
                None
            }
        }
    }

    /// A closed list of `kind` (`crate::allocators`) on no allocator, for a
    /// list of ours opened on the allocators of the thread that records it
    /// (preludes, lists behind, the sends ahead of a submission).
    #[track_caller]
    fn closed_list(&self, kind: usize) -> Option<ID3D12GraphicsCommandList> {
        crate::made::at(if kind == crate::allocators::COPY { "copy list" } else { "list" }, 0);
        match crate::allocators::closed_list(kind, &self.device) {
            Ok(list) => Some(list),
            Err(e) => {
                tracing::warn!(error = %e, "host lists: no list of our own");
                None
            }
        }
    }

    /// [`Host::closed_list`] for a host list's prelude or list behind,
    /// counted as a prelude ([`LISTS`]).
    #[track_caller]
    pub(super) fn prelude_list(&self) -> Option<ID3D12GraphicsCommandList> {
        LISTS[1].fetch_add(1, Ordering::Relaxed);
        self.closed_list(crate::allocators::DIRECT)
    }

    /// A host list, open on one of this thread's allocators or closed on
    /// none.
    fn make_list(&self, open: bool) -> windows::core::Result<HostList> {
        let _zone = palmline_tracy::zone!("host list made");
        let (lease, list) = if open {
            let (lease, list) = crate::allocators::create(crate::allocators::DIRECT, &self.device)?;
            (Some(lease), list)
        } else {
            (None, crate::allocators::closed_list(crate::allocators::DIRECT, &self.device)?)
        };
        {
            let prelude = OnceLock::new();
            #[cfg(feature = "diagnostics")]
            crate::passes::watch(&list);
            let list7 = list.cast::<ID3D12GraphicsCommandList7>()?;
            Ok(HostList {
                list,
                list7,
                deferred: Mutex::default(),
                held_lately: super::host_list::no_held_lately(),
                scratch: Mutex::default(),
                named: Mutex::default(),
                entries: Mutex::default(),
                away: Mutex::default(),
                has_away: std::sync::atomic::AtomicBool::new(false),
                has_barrier: std::sync::atomic::AtomicBool::new(false),
                has_wrote_textures: std::sync::atomic::AtomicBool::new(false),
                has_readback_writes: std::sync::atomic::AtomicBool::new(false),
                has_open_uses: std::sync::atomic::AtomicBool::new(false),
                title: false,
                dirty: std::sync::atomic::AtomicBool::new(lease.is_some()),
                twins: Mutex::default(),
                pass_state: std::sync::atomic::AtomicBool::new(false),
                uses_changed: std::sync::atomic::AtomicU64::new(0),
                texture_writes: std::sync::atomic::AtomicU64::new(0),
                prelude,
                behind: OnceLock::new(),
                rr_prelude: OnceLock::new(),
                leases: Mutex::new([lease, None, None, None]),
                behind_ready: Mutex::default(),
                pipelines: Mutex::default(),
                budget: OnceLock::new(),
                card_budget: OnceLock::new(),
                indirect_args: Mutex::default(),
                card_constants: Mutex::default(),
                card_group: std::sync::atomic::AtomicU8::new(0),
                card_reads: Mutex::default(),
                rt_read: std::sync::atomic::AtomicBool::new(false),
                rt_write: std::sync::atomic::AtomicBool::new(false),
                repeat: std::sync::atomic::AtomicU8::new(0),
                hudless: std::sync::atomic::AtomicU64::new(0),
                rr: crate::rr::OnList::default(),
                card_fills: Mutex::default(),
                card_declared: Mutex::default(),
                card_closed: Mutex::default(),
                id: std::sync::atomic::AtomicU64::new(fresh_id()),
                refresh_epoch: std::sync::atomic::AtomicU64::new(0),
                _alive: Counted::new(),
                queries: crate::query::OnList::default(),
                zones: crate::cardzones::OnList::default(),
                draw_counts: crate::draw::ListDrawCounts::new(),
                notes: Mutex::default(),
                pix_depth: std::sync::atomic::AtomicU32::new(0),
                arc: crate::arc::OnList::default(),
                #[cfg(feature = "diagnostics")]
                stamps: OnceLock::new(),
                #[cfg(feature = "diagnostics")]
                barrier_marks: Mutex::default(),
            })
        }
    }

    /// The card's clock ([`CARD_CLOCK_US`]), made at the first send.
    pub(super) fn card_clock(&self) -> &'static CardClock {
        static CLOCK: OnceLock<CardClock> = OnceLock::new();
        static WATCH: std::sync::Once = std::sync::Once::new();
        let clock = CLOCK.get_or_init(|| CardClock {
            host: self.fences.clone(),
            state: Mutex::new(ClockState::new(&CARD_CLOCK_US)),
            sent: [std::sync::Condvar::new(), std::sync::Condvar::new()],
            waits: [std::sync::Condvar::new(), std::sync::Condvar::new()],
        });
        WATCH.call_once(|| {
            for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
                let name = format!("palmline-card-clock-{}", crate::queues::name(queue));
                if let Err(e) = std::thread::Builder::new().name(name).spawn(move || card_clock_watch(clock, queue)) {
                    tracing::warn!(error = %e, "card's clock: no thread; its idle times stay 0");
                    clock.state.lock().unwrap_or_else(|e| e.into_inner()).mark_unwatched(queue);
                }
                let name = format!("palmline-card-clock-{}-held", crate::queues::name(queue));
                if let Err(e) = std::thread::Builder::new().name(name).spawn(move || card_clock_held(clock, queue)) {
                    tracing::warn!(error = %e, "card's clock: no thread; its held times stay 0");
                }
            }
        });
        clock
    }

    /// A list for the sends ahead of a submission ([`Host::small_send`]
    /// and the others), open on one of this thread's allocators: one whose
    /// submission has finished, or a new one. [`keep_small`] keeps it once
    /// it is closed and sent.
    pub(super) fn small_list(&self) -> Option<Small> {
        self.sender_list(crate::allocators::DIRECT, &SMALL_LISTS)
    }

    /// A list of `kind` for a send of ours, open: one opened ahead
    /// ([`ready`]), else one of `pool` that has run or a new one, opened
    /// here on one of this thread's allocators.
    pub(super) fn sender_list(&self, kind: usize, pool: &Mutex<Vec<Kept>>) -> Option<Small> {
        if let Some(slot) = ready::take(kind) {
            let list = slot.list.clone();
            return Some((Backing::Ready(slot), list));
        }
        let list = match kept_take(pool, finished(), self.copied()) {
            Some(list) => list,
            None => self.closed_list(kind)?,
        };
        match crate::submitzones::host(|| crate::allocators::open(kind, &list)) {
            Ok(lease) => Some((Backing::Lease(lease), list)),
            Err(e) => {
                tracing::warn!(error = %e, kind, "submissions: a list sent ahead of one did not open");
                None
            }
        }
    }

    /// What the copy queue's fence has reached (a removed device's fence:
    /// nothing, so no list is given back as finished).
    fn copied(&self) -> u64 {
        crate::completion::fence_progress(&self.copy_fence)
    }

    /// On the lander, once submissions have finished: the lists sent ahead
    /// of them give back what they hold, and those opened ahead are opened
    /// again.
    pub(super) fn sender_lists_land(&self) {
        let (finished, copied) = (finished(), self.copied());
        ready::refill(&self.device, finished, copied);
        for pool in [&SMALL_LISTS, &COPY_LISTS] {
            kept_give_back(pool, finished, copied);
        }
    }

    /// A list of ours with the title's wait for earlier work as
    /// `crate::barriers::sync_wait` records it, for a title list submitted
    /// again with no reset since ([`Repeat`]): one of the small lists, kept
    /// until submission `number` has finished, so that no list is sent
    /// again while it may be on the card. `None` where no list could be
    /// had, the wait not be recorded or the list not be closed.
    pub(super) fn sync_list(&self, number: u64) -> Option<ID3D12CommandList> {
        let (lease, list) = self.small_list()?;
        crate::cardzones::layer(&list, false, "layer: title's waits for earlier work, recorded again");
        let recorded = crate::barriers::sync_on(&list).is_ok();
        // (A list not sent is not closed for the card's times: they are
        // not read.)
        if recorded {
            crate::cardzones::layer_close(&list);
        }
        // SAFETY: an open list of ours; closed also where nothing was
        // recorded, as a list kept is.
        let closed = unsafe { list.Close() }.is_ok();
        let out = if recorded && closed { list.cast().ok() } else { None };
        keep_small(number, (lease, list), Vec::new());
        out
    }

    /// Ahead of submission `number`'s lists, and of the card's other copies
    /// ([`Host::card_before`]): the bytes of taken buffers of the
    /// write-combined heap and of buffer objects waiting to go up to their
    /// copies (`crate::shadow::owned_sends`, `crate::wcheap`,
    /// `crate::bufobj`).
    ///
    /// Buffer objects' and taken buffers' go to the copy queue
    /// ([`Host::copy_send`]), in the order they were taken, and order
    /// neither host queue: every host submission from this one on goes
    /// behind them ([`Host::behind_copies`]). Each was taken at the title's
    /// event for its bytes (a write lock's close, initial data, a use under
    /// an open lock), into upload memory (`crate::staging`): on Windows the
    /// PC's, under Wine the card's where its budget has room. On the
    /// console a CPU write there is seen by all GPU work that has not run, so
    /// the title itself keeps lists still to run from depending on those
    /// bytes as they were: a buffer object no shader writes (it leaves the
    /// class otherwise), and a taken ring member is written by the CPU again
    /// only once the lists of its last use are behind the title's latency
    /// limit, their async work joined to the graphics queue.
    /// Nothing the layer's own work in a list does reads or writes
    /// these copies (their shader writes are not declared, compared or
    /// copied back).
    ///
    /// A readback object's (`crate::copyback`) stays on the graphics queue
    /// behind every compute flight the card may still run: the layer copies
    /// it back behind its writers, and no rule of the title's read so far
    /// orders a CPU write into it against that.
    ///
    /// Unified path (`PALMLINE_OPT_COPY_BATCH`): drains disjoint `pieces_send`,
    /// `small_send` (non-readback), and `heapfeed` copies into a single
    /// `copy_send_refs` submission with zero per-copy COM clones and batched retirement.
    /// The readback objects' bytes are recorded behind `pre`'s, which goes to
    /// the queue with them at once ([`Host::pre_send`]): a buffer copied into
    /// there is in the state a shader may read it in, and its bytes in sight,
    /// only from the next `ExecuteCommandLists` call on.
    pub(super) fn small_and_heap_send(&self, number: u64, queue: usize, pre: &mut PreSend) {
        let _zone = palmline_tracy::zone!("small_and_heap_send");
        let pieces = crate::pieces::take();
        let owned_all = if crate::shadow::owned_sends_waiting() {
            crate::shadow::owned_sends(number)
        } else {
            Vec::new()
        };
        let (owned, up): (Vec<_>, Vec<_>) = if owned_all.iter().any(|send| send.copy.readback().is_some()) {
            owned_all.into_iter().partition(|send| send.copy.readback().is_some())
        } else {
            (Vec::new(), owned_all)
        };
        let heap = if crate::heapfeed::queued() {
            crate::heapfeed::take_for_send(number)
        } else {
            None
        };
        let total = pieces.len() + up.len() + heap.as_ref().map_or(0, |(q, _)| q.len());
        if total > 0 {
            // The switch first: with it off (the default) nothing else is read.
            // (`PALMLINE_GEOMETRY_TILES_ON_COPY`) Batches with pieces stay on the copy queue,
            // behind the pieces' tile mappings sent there.
            let can_inline = queue == crate::queues::GRAPHICS
                && inline_small_copies(self)
                && !pieces_on_copy(!pieces.is_empty())
                && {
                let total_bytes: u64 = pieces
                    .iter()
                    .map(|c| c.len)
                    .chain(up.iter().map(|s| s.len))
                    .chain(heap.iter().flat_map(|(q, _)| q.iter().map(|c| c.len)))
                    .sum();
                let copy_queue_idle = || {
                    !COPIES_UNSIGNALLED.load(Ordering::Relaxed)
                        && self.copy_sent.load(Ordering::Acquire)
                            <= self.copy_waited.lock().unwrap_or_else(|e| e.into_inner())
                                [crate::queues::GRAPHICS]
                };
                total_bytes <= INLINE_COPY_MAX_BYTES && copy_queue_idle()
            };

            if !pieces.is_empty() {
                crate::sparse::send(self);
                if !can_inline {
                    self.copies_behind_tiles();
                }
            }
            let mut copies: Vec<CopyRef<'_>> = Vec::with_capacity(total);
            for c in &pieces {
                copies.push(CopyRef {
                    class: c.class,
                    to: &c.to,
                    from: &c.from,
                    offset: c.offset,
                    at: c.at,
                    len: c.len,
                });
            }
            let zeros = self.zeros();
            for send in &up {
                let class = if send.copy.uploaded() { CopyClass::Object } else { CopyClass::Taken };
                copies.push(CopyRef {
                    class,
                    to: &send.copy.buffer,
                    from: &send.upload,
                    offset: send.offset,
                    at: 0,
                    len: send.len,
                });
                // (A copy has a tail to fill only where there are zeros.)
                if let Some(zeros) = zeros {
                    for (at, len) in zero_pieces(send.len, send.tail) {
                        copies.push(CopyRef { class, to: &send.copy.buffer, from: zeros, offset: 0, at, len });
                    }
                }
            }
            if let Some((ref queued, ref buffer)) = heap {
                for q in queued {
                    copies.push(CopyRef {
                        class: CopyClass::Heap,
                        to: buffer,
                        from: &q.buffer,
                        offset: q.offset,
                        at: q.at,
                        len: q.len,
                    });
                }
            }
            if !can_inline || !self.copy_send_inline_graphics(number, &copies) {
                if !pieces.is_empty() && can_inline {
                    // Fallback if inline list creation failed: ensure copy_queue orders after sparse::send.
                    self.copies_behind_tiles();
                }
                self.copy_send_refs(number, &copies);
            }
            drop(copies);
            if !pieces.is_empty() {
                crate::pieces::sent(&pieces);
            }
            let mut retired_bytes: usize = pieces
                .iter()
                .fold(0usize, |acc, c| acc.saturating_add(c.len as usize));
            let mut retired_up: Vec<ID3D12Resource> = Vec::new();
            let mut retired_shadows: Vec<std::sync::Arc<crate::shadow::Shadow>> =
                Vec::with_capacity(up.len());
            for send in up {
                if send.own_buffer() {
                    retired_bytes = retired_bytes.saturating_add(send.len as usize);
                    retired_up.push(send.upload);
                }
                retired_shadows.push(send.copy);
            }
            if let Some((queued, _buffer)) = heap {
                for q in queued {
                    if q.arena.is_none() {
                        retired_bytes = retired_bytes.saturating_add(q.len as usize);
                        retired_up.push(q.buffer);
                    }
                }
            }
            if !pieces.is_empty() || !retired_up.is_empty() || !retired_shadows.is_empty() {
                // A copy length does not bound the destination or shadow backing.
                let bytes = if pieces.is_empty() && retired_shadows.is_empty() { retired_bytes } else { 0 };
                retire_release_payload(
                    pieces.len() + retired_up.len() + retired_shadows.len(),
                    bytes,
                    (pieces.into_iter(), retired_up.into_iter(), retired_shadows.into_iter()),
                );
            }
        }
        if owned.is_empty() {
            return;
        }
        let list = self.pre_list(pre, crate::queues::SEND_READBACK, "readback objects' bytes");
        crate::cardzones::layer(&list, true, "layer: readback objects' bytes up");
        // SAFETY: an open list; live buffers (held with the list until this
        // submission has finished).
        unsafe {
            // What shaders of submissions before wrote, first.
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                ..Default::default()
            }]);
            // In the order they were made: a later one holds later bytes.
            for send in &owned {
                list.CopyBufferRegion(&send.copy.buffer, 0, &send.upload, send.offset, send.len);
            }
        }
        crate::cardzones::layer_close(&list);
        pre.held.reserve(owned.len());
        let mut retired_up: Vec<ID3D12Resource> = Vec::new();
        let mut retired_bytes: usize = 0;
        for send in owned {
            if send.own_buffer() {
                retired_bytes = retired_bytes.saturating_add(send.len as usize);
                retired_up.push(send.upload);
            }
            pre.held.push(send.copy);
        }
        if !retired_up.is_empty() {
            retire_release_many(retired_up.len(), retired_bytes, retired_up);
        }
        self.pre_send(number, pre);
    }

    pub(super) fn small_send(&self, number: u64) {
        let _zone = palmline_tracy::zone!("small_send");
        let owned = if crate::shadow::owned_sends_waiting() { crate::shadow::owned_sends(number) } else { Vec::new() };
        if owned.is_empty() {
            return;
        }
        let (owned, up): (Vec<_>, Vec<_>) = owned.into_iter().partition(|send| send.copy.readback().is_some());
        if !up.is_empty() {
            let zeros = self.zeros();
            let mut copies: Vec<CopyUp> = Vec::with_capacity(up.len());
            for send in &up {
                let class = if send.copy.uploaded() { CopyClass::Object } else { CopyClass::Taken };
                copies.push(CopyUp {
                    class,
                    to: send.copy.buffer.clone(),
                    from: send.upload.clone(),
                    offset: send.offset,
                    at: 0,
                    len: send.len,
                });
                // (A copy has a tail to fill only where there are zeros.)
                if let Some(zeros) = zeros {
                    for (at, len) in zero_pieces(send.len, send.tail) {
                        let (to, from) = (send.copy.buffer.clone(), zeros.clone());
                        copies.push(CopyUp { class, to, from, offset: 0, at, len });
                    }
                }
            }
            self.copy_send(number, &copies);
            // Until this submission has finished (it is counted started),
            // whose queue runs behind the copies: the copies they go into,
            // and the upload buffers of their own (an arena's piece is kept
            // by its arena until then).
            for send in up {
                if send.own_buffer() {
                    retire(send.upload);
                }
                retire(send.copy);
            }
        }
        if owned.is_empty() {
            return;
        }
        self.graphics_send(crate::queues::SEND_READBACK, |t| owned.iter().any(|send| t.names(std::sync::Arc::as_ptr(&send.copy) as usize)));
        let Some((lease, list)) = self.small_list() else {
            fail(format_args!("no host list to send readback objects' bytes up"));
        };
        crate::cardzones::layer(&list, true, "layer: readback objects' bytes up");
        // SAFETY: the list's last submission finished; live buffers (held
        // with the list until this one has).
        let sent = unsafe {
            (|| -> windows::core::Result<()> {
                // What shaders of submissions before wrote, first.
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
                // In the order they were made: a later one holds later bytes.
                for send in &owned {
                    list.CopyBufferRegion(&send.copy.buffer, 0, &send.upload, send.offset, send.len);
                }
                crate::cardzones::layer_close(&list);
                crate::submitzones::host(|| -> windows::core::Result<()> {
                    list.Close()?;
                    self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&[Some(list.cast()?)]);
                    Ok(())
                })?;
                Ok(())
            })()
        };
        if let Err(e) = sent {
            fail(format_args!("readback objects' bytes could not be sent up ({e})"));
        }
        let mut held: Vec<std::sync::Arc<crate::shadow::Shadow>> = Vec::new();
        for send in owned {
            // Until this submission has finished (it is counted started);
            // an arena's piece is kept by its arena until then.
            if send.own_buffer() {
                retire(send.upload);
            }
            held.push(send.copy);
        }
        keep_small(number, (lease, list), held);
    }

    /// A list of the copy queue's for [`Host::copy_send`], open on one of
    /// this thread's copy allocators: one whose submission has finished, or
    /// a new one. [`Host::keep_copy`] keeps it once it is closed and sent.
    fn copy_list(&self) -> Option<Small> {
        self.sender_list(crate::allocators::COPY, &COPY_LISTS)
    }

    /// Keeps `copy`, closed and sent ahead of submission `number` on the copy
    /// queue, until that has finished and the copy queue is past it: past
    /// its fence's next signal, which goes behind it
    /// ([`Host::signal_copies`]). Under the submission lock, as the signal is.
    fn keep_copy(&self, number: u64, copy: Small) {
        let copies = self.copy_sent.load(Ordering::Acquire) + 1;
        keep_sent(&COPY_LISTS, SentFor { number, copies }, copy, Vec::new());
    }

    /// Ahead of submission `number`'s lists, under the submission lock:
    /// `copies` go to the copy queue in the order given, which is the order
    /// their bytes were taken ([`copy_runs`]: a copy all of whose bytes
    /// later ones write is left out; each run is a list of its own and an
    /// `ExecuteCommandLists` call of its own, in order, its copies writing no
    /// byte another copy of the run writes; a byte two runs write is written
    /// by the later run last, the calls finishing in order on the queue).
    /// The copy queue's fence is signalled behind them where the next host
    /// submission's queue goes behind them ([`Host::behind_copies`]), so
    /// that one submission's sends of every class take one signal. The lists
    /// are used again once submission `number` has finished; what they read
    /// and write (the upload buffers and the destinations) is the caller's
    /// to keep until then.
    pub(crate) fn copy_send(&self, number: u64, copies: &[CopyUp]) {
        if copies.is_empty() {
            return;
        }
        let refs: Vec<CopyRef<'_>> = copies
            .iter()
            .map(|c| CopyRef {
                class: c.class,
                to: &c.to,
                from: &c.from,
                offset: c.offset,
                at: c.at,
                len: c.len,
            })
            .collect();
        self.copy_send_refs(number, &refs);
    }

    /// Records small non-readback copies directly onto the `GRAPHICS` queue
    /// on UMA hosts so no SDMA copy queue submission or cross-queue fence is needed.
    fn copy_send_inline_graphics(&self, number: u64, copies: &[CopyRef<'_>]) -> bool {
        if copies.is_empty() {
            return true;
        }
        let info = |i: usize| {
            let c = &copies[i];
            (
                c.to.as_raw() as usize,
                c.from.as_raw() as usize,
                c.at,
                c.offset,
                c.len,
                c.class as usize,
            )
        };
        let mut runs = copy_stream::prepare(copies.len(), info, || copy_runs(copies));
        let count = runs.len();
        if count == 0 {
            return true;
        }
        let Some((lease, list)) = self.small_list() else {
            return false;
        };
        let Ok(list7) = list.cast::<ID3D12GraphicsCommandList7>() else {
            // Closed before it goes back to its pool: an open list would
            // leave its allocator recording.
            // SAFETY: the list `small_list` opened, with nothing recorded.
            let _ = unsafe { list.Close() };
            keep_small(number, (lease, list), Vec::new());
            return false;
        };
        self.graphics_send(crate::queues::SEND_COPIES, |_| false);
        crate::cardzones::layer(&list, true, "layer: inline UMA small buffer copies");
        let opt = crate::perf_flags::opt_copy_batch();
        let copy_between = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COPY,
            SyncAfter: D3D12_BARRIER_SYNC_COPY,
            AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
            AccessAfter: D3D12_BARRIER_ACCESS_COPY_DEST,
        };
        let between_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &copy_between },
        };
        let copy_after = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COPY,
            SyncAfter: D3D12_BARRIER_SYNC_ALL,
            AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
            AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
        };
        let after_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &copy_after },
        };
        let mut local = [0u64; 2 * COPY_CLASSES];
        // SAFETY: `list` is open on a DIRECT allocator and all source/dest buffers stay alive until `number` finishes.
        let sent = unsafe {
            crate::submitzones::host(|| -> windows::core::Result<()> {
                for r_idx in 0..count {
                    if r_idx > 0 {
                        list7.Barrier(&[between_group]);
                    }
                    runs.emit(r_idx, info, opt, |i, len| {
                        let c = &copies[i];
                        // Emission joins only contiguous ranges in the same pair of buffers.
                        list.CopyBufferRegion(c.to, c.at, c.from, c.offset, len);
                        local[2 * c.class as usize] += 1;
                        local[2 * c.class as usize + 1] += len;
                    });
                }
                list7.Barrier(&[after_group]);
                crate::cardzones::layer_close(&list);
                list.Close()?;
                let cmd: ID3D12CommandList = list.cast()?;
                // Under the graphics queue's lock, as every submission there
                // (the pacer thread presents on it).
                self.with_queue(crate::queues::GRAPHICS, |q| {
                    q.ExecuteCommandLists(&[Some(cmd)])
                });
                Ok(())
            })
        };
        if let Err(e) = sent {
            fail(format_args!("inline UMA copies could not be sent on the graphics queue ({e})"));
        }
        keep_small(number, (lease, list), Vec::new());
        record_copy_stats(local, 0);
        true
    }

    pub(crate) fn copy_send_refs(&self, number: u64, copies: &[CopyRef<'_>]) {
        let _zone = palmline_tracy::zone!("copy_send");
        crate::record_stats::requested(copies.len());
        if copies.is_empty() {
            return;
        }
        let opt = crate::perf_flags::opt_copy_batch();
        let info = |i: usize| {
            let c = &copies[i];
            (c.to.as_raw() as usize, c.from.as_raw() as usize, c.at, c.offset, c.len, c.class as usize)
        };
        let mut runs = copy_stream::prepare(copies.len(), info, || copy_runs(copies));
        let count = runs.len();
        if count == 0 {
            return;
        }
        if copies_need_queues(copies.iter().map(|c| c.class)) {
            self.copies_behind_queues();
        }
        let mut emit_run = |list: &ID3D12GraphicsCommandList, k: usize, local: &mut [u64; 2 * COPY_CLASSES]| {
            runs.emit(k, info, opt, |i, len| {
                let c = &copies[i];
                // SAFETY: the list is open and the caller keeps both buffers alive.
                // Emission joins only contiguous ranges in the same pair of buffers.
                unsafe { list.CopyBufferRegion(c.to, c.at, c.from, c.offset, len) };
                local[2 * c.class as usize] += 1;
                local[2 * c.class as usize + 1] += len;
            });
        };
        let mut first_list: Option<Small> = None;
        if one_list_for_runs(opt, count, copy_enhanced_barrier(self)) {
            let Some((lease, list)) = self.copy_list() else {
                fail(format_args!("no list for the copy queue"));
            };
            if let Ok(list7) = list.cast::<ID3D12GraphicsCommandList7>() {
                let global = D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC_COPY,
                    SyncAfter: D3D12_BARRIER_SYNC_COPY,
                    AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
                    AccessAfter: D3D12_BARRIER_ACCESS_COPY_DEST,
                };
                let group = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &global },
                };
                let mut local = [0u64; 2 * COPY_CLASSES];
                // SAFETY: `list` is open on this thread's copy allocator; buffers
                // stay live until `number` finishes; global COPY_DEST->COPY_DEST
                // enhanced barrier orders overlapping runs on a COPY queue.
                let sent = unsafe {
                    crate::submitzones::host(|| -> windows::core::Result<()> {
                        for r_idx in 0..count {
                            if r_idx > 0 {
                                list7.Barrier(&[group]);
                            }
                            emit_run(&list, r_idx, &mut local);
                        }
                        list.Close()?;
                        self.copy_queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                        Ok(())
                    })
                };
                if let Err(e) = sent {
                    fail(format_args!("copies could not be sent on the copy queue ({e})"));
                }
                self.keep_copy(number, (lease, list));
                copy_pending(&local);
                record_copy_stats(local, 1);
                COPIES_UNSIGNALLED.store(true, Ordering::Relaxed);
                return;
            }
            // Reuse the already-open base list for the first fallback run.
            first_list = Some((lease, list));
        }
        for r_idx in 0..count {
            let Some((lease, list)) = first_list.take().or_else(|| self.copy_list()) else {
                fail(format_args!("no list for the copy queue"));
            };
            let mut local = [0u64; 2 * COPY_CLASSES];
            // SAFETY: the list's last submission finished; live buffers (the
            // caller keeps them until this one has).
            let sent = unsafe {
                crate::submitzones::host(|| -> windows::core::Result<()> {
                    emit_run(&list, r_idx, &mut local);
                    list.Close()?;
                    self.copy_queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                    Ok(())
                })
            };
            if let Err(e) = sent {
                fail(format_args!("copies could not be sent on the copy queue ({e})"));
            }
            self.keep_copy(number, (lease, list));
            copy_pending(&local);
            record_copy_stats(local, 1);
            COPIES_UNSIGNALLED.store(true, Ordering::Relaxed);
        }
    }

    /// Signals [`Host::copy_fence`] once behind any unsignalled copy-queue
    /// work so [`Host::copy_queue`] can advance and signal concurrently with
    /// CPU submission preparation. Called under the submission lock, as
    /// [`Host::copy_send`] is.
    pub(super) fn signal_copies(&self) {
        if COPIES_UNSIGNALLED.swap(false, Ordering::Relaxed) {
            let value = self.copy_sent.load(Ordering::Acquire) + 1;
            // SAFETY: our queue and its fence.
            if let Err(e) = unsafe { self.copy_queue.Signal(&self.copy_fence, value) } {
                fail(format_args!("the copy queue's fence could not be signalled ({e})"));
            }
            self.copy_sent.store(value, Ordering::Release);
            COPY_COUNTS[COPY_SIGNAL_COUNT].fetch_add(1, Ordering::Relaxed);
            if crate::cardzones::times() {
                let bits = COPY_PENDING.swap(0, Ordering::Relaxed);
                copy_signalled(&mut COPY_SIGNALLED.lock().unwrap_or_else(|e| e.into_inner()), value, bits);
            }
        }
    }

    /// The graphics queue goes behind every copy sent to the copy queue so
    /// far, before new tile mappings of the pieces' buffers, which the copy
    /// queue writes (`crate::sparse::send`, under the submission lock;
    /// iceboerg00/larp-amd be97eb5).
    pub(crate) fn tiles_behind_copies(&self) {
        self.behind_copies(crate::queues::GRAPHICS);
    }

    /// Host queue `queue` runs nothing sent to it from here on before the
    /// copy queue has run everything sent to it so far ([`Host::copy_send`]):
    /// the copy queue's fence signalled behind what it was sent since its
    /// last signal, and a wait on the queue for that value, unless the
    /// queue was told to wait for that much before or the fence has reached
    /// it. Counted ([`COPY_WAITS`]) where the queue was not behind it yet.
    /// Called under the submission lock, as [`Host::copy_send`] is; taken
    /// under the lock of [`Host::copy_waited`], so that whatever any thread
    /// sends to the queue after it returns is behind the copies.
    pub(super) fn behind_copies(&self, queue: usize) {
        self.signal_copies();
        let value = self.copy_sent.load(Ordering::Acquire);
        let mut waited = self.copy_waited.lock().unwrap_or_else(|e| e.into_inner());
        if value <= waited[queue] {
            return;
        }
        waited[queue] = value;
        COPY_WAITS[0].fetch_add(1, Ordering::Relaxed);
        let not_run = if crate::cardzones::times() {
            let reached = crate::completion::fence_progress(&self.copy_fence);
            classes_not_run(&mut COPY_SIGNALLED.lock().unwrap_or_else(|e| e.into_inner()), reached, value)
        } else {
            0
        };
        if crate::completion::fence_reached(&self.copy_fence, value) {
            return;
        }
        // SAFETY: our queue and the copy queue's fence, at a value whose
        // signal is on the copy queue.
        if let Err(e) = self.with_queue(queue, |q| unsafe { q.Wait(&self.copy_fence, value) }) {
            fail(format_args!("a host queue could not be told to wait for the copy queue ({e})"));
        }
        COPY_WAITS[1].fetch_add(1, Ordering::Relaxed);
        crate::cardzones::behind_copies(queue, not_run);
    }

    /// Ahead of submission `number`'s lists and of everything else of it:
    /// the pieces' bytes waiting to go up (`crate::pieces`), on the copy
    /// queue, as the title's pager puts its page mappings on a copy queue of
    /// its own that nothing orders against its other queues. Every host
    /// submission from this one on goes behind them
    /// ([`Host::behind_copies`]).
    ///
    /// A piece's memory is a chunk of a reserved buffer, mapped on the
    /// graphics queue (`crate::sparse`): the mappings of every chunk taken
    /// so far go out first here, which holds those of every copy taken (a
    /// piece takes its chunks before its bytes are queued), and the copy
    /// queue goes behind them ([`Host::copies_behind_tiles`]).
    pub(super) fn pieces_send(&self, number: u64) {
        let _zone = palmline_tracy::zone!("pieces_send");
        let copies = crate::pieces::take();
        if copies.is_empty() {
            return;
        }
        crate::sparse::send(self);
        self.copies_behind_tiles();
        self.copy_send(number, &copies);
        crate::pieces::sent(&copies);
        // Until this submission has finished (it is counted started), whose
        // queue runs behind the copies: the upload memory, and the buffer
        // written (a piece's own buffer is let go when its piece's release
        // has settled, which can be before the copy has run).
        if crate::perf_flags::opt_copy_batch() {
            retire(copies);
        } else {
            for c in copies {
                retire(c.from);
                retire(c.to);
            }
        }
    }

    /// Ahead of submission `number`'s lists: what waits in
    /// `crate::texevents`. The slots showing textures whose memory was
    /// released keep them for the lists that may still read them
    /// (`crate::texevents::linger`), and are made null last here, once
    /// those have finished; one list moves the textures filled again to
    /// the copy state, copies every upload, and moves every texture of the
    /// drain to the shader-read state, where they stay; then the slots the
    /// events wrote are made, but those held on what they showed
    /// (`crate::texevents::hold`); then the held slots whose texture's
    /// copy now runs before every list that may read them, or whose texture
    /// left the registry.
    ///
    /// The copies are recorded into `pre`, which goes to the queue ahead of
    /// the submission's lists: the slots are made here before that, as every
    /// list that can read them is sent after it, under the submission lock.
    pub(super) fn texture_send(&self, number: u64, pre: &mut PreSend) {
        let _zone = palmline_tracy::zone!("texture_send");
        // The mip handles' first: a handle's slots are made again after its
        // texture's copies, under the same holds.
        let did_mips = self.mips_send(number, pre);
        let did_events = if let Some(drained) = crate::texevents::take(number) {
            self.texture_drain(number, drained, pre);
            true
        } else {
            false
        };
        #[cfg(feature = "diagnostics")]
        if did_mips || did_events {
            crate::texevents::record_drain_submission();
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = (did_mips, did_events);
        let due = crate::texevents::due();
        if !due.is_empty() {
            let began = std::time::Instant::now();
            for handle in due {
                crate::descriptor::mirror_now(handle);
                crate::texevents::tried(handle);
            }
            crate::texevents::flips_took(began.elapsed().as_micros() as u64);
        }
        // Last, so that a slot held on a released texture is flipped
        // first: the slots whose released texture no list reads any more.
        for (handle, hosted) in crate::texevents::lingered(finished()) {
            // (A slot shows only a texture that was made.)
            if let Some(texture) = hosted.made()
                && crate::descriptor::unmake_shown(handle, texture)
            {
                crate::slotfree::nulled(
                    handle,
                    false,
                    || "a released texture of the registry".to_string(),
                    || "by the end of a linger".to_string(),
                );
                crate::texevents::nulled();
            }
        }
    }

    /// [`Host::texture_send`]'s drain of what the events queued.
    fn texture_drain(&self, number: u64, drained: crate::texevents::Drained, pre: &mut PreSend) {
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        // Slots showing a texture whose memory was released keep it for
        // the lists that may still read them (`crate::texevents::linger`).
        for (handle, hosted) in drained.unbind {
            crate::texevents::linger(handle, hosted, number);
        }
        if !drained.uploads.is_empty() {
            // (Its textures are the title's streamed ones, named by views
            // in heaps: not tracked per flight.)
            let list = self.pre_list(pre, crate::queues::SEND_EVENT_TEXTURES, "the texture events' uploads");
            let read = crate::texevents::shader_read();
            crate::cardzones::layer(&list, true, "layer: texture uploads");
            // Each texture moves once to the copy state and once out of it,
            // however many uploads of it the drain has.
            let mut seen = std::collections::BTreeSet::new();
            // (Each with its texture, made here if neither the texture
            // thread nor a slot needed it yet; one the host had no memory
            // for has no copy and no state.)
            let textures: Vec<(&crate::texevents::Hosted, &ID3D12Resource)> = drained
                .uploads
                .iter()
                .map(|u| &*u.hosted)
                .filter(|h| seen.insert(std::ptr::from_ref(*h) as usize))
                .filter_map(|h| Some((h, h.texture(crate::texevents::Maker::Drain)?)))
                .collect();
            let to_copy: Vec<D3D12_RESOURCE_BARRIER> = textures
                .iter()
                .filter(|(h, _)| h.ready())
                .map(|(_, texture)| transition(texture, read, D3D12_RESOURCE_STATE_COPY_DEST))
                .collect();
            let to_read: Vec<D3D12_RESOURCE_BARRIER> =
                textures.iter().map(|(_, texture)| transition(texture, D3D12_RESOURCE_STATE_COPY_DEST, read)).collect();
            // SAFETY: an open list; live textures and upload buffers (retired
            // below, held by the drain until then), footprints inside them.
            unsafe {
                if !to_copy.is_empty() {
                    list.ResourceBarrier(&to_copy);
                }
                for upload in &drained.uploads {
                    let Some((buffer, copies)) = upload.copies() else { continue };
                    let Some(texture) = upload.hosted.made() else { continue };
                    for (subresource, footprint) in copies {
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(texture),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(buffer),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                        };
                        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    }
                }
                if !to_read.is_empty() {
                    list.ResourceBarrier(&to_read);
                }
            }
            crate::cardzones::layer_close_deferred(&list);
            for (h, _) in &textures {
                h.set_sent(number);
            }
        }
        // Until this submission has finished (it is counted started).
        retire_unique_upload_buffers(
            drained.uploads.into_iter().filter_map(|upload| upload.buffer()),
        );
        for handle in drained.mirrors {
            crate::descriptor::mirror_now(handle);
        }
        #[cfg(feature = "diagnostics")]
        crate::texevents::record_drain_ns(crate::texevents::elapsed_ns(began));
    }

    /// [`Host::texture_send`]'s part for the mip handles (`crate::mips`):
    /// one list makes their queued uploads and card copies in the order
    /// they were queued, each texture moved to the copy state it needs
    /// (destination, or source for a card copy) from the state the last op
    /// left it in (one never drained is in the copy-destination state, one
    /// drained in its resting state, `crate::texevents::Hosted::rest`), and
    /// every texture of the list to its resting state at its end. A texture
    /// that became a handle's
    /// is recorded as copied ahead of this submission, becomes the handle's
    /// entry if it waited behind it (`crate::texevents::handle_shows`:
    /// exchanged while no drain had sent it), and the slots
    /// showing the handle are made again ([`crate::texevents::hold`] keeps
    /// each on its old texture until the new one's copies run before every
    /// list that can read it). Whether there was anything to send.
    fn mips_send(&self, number: u64, pre: &mut PreSend) -> bool {
        use crate::mips::Op;
        use crate::texevents::Hosted;
        // The kept textures' look at the card's memory, once a submission.
        crate::mips::submission();
        let ops = crate::mips::take();
        if ops.is_empty() {
            return false;
        }
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        let _zone = palmline_tracy::zone!("mips: the handles' copies");
        struct Seen {
            hosted: std::sync::Arc<Hosted>,
            texture: ID3D12Resource,
            state: D3D12_RESOURCE_STATES,
        }
        // Linear scan beats HashMap allocation/hashing on small steady-state
        // batches (< 96 unique textures, measured crossover ~64–96); promote
        // lazily to a HashMap on large streaming/spawn bursts.
        const SEEN_MAP_THRESHOLD: usize = 96;
        // (A texture the host had no memory for has no copy and no state.)
        fn find(
            seen: &mut Vec<Seen>,
            seen_idx: &mut Option<std::collections::HashMap<usize, usize>>,
            hosted: &std::sync::Arc<Hosted>,
        ) -> Option<usize> {
            let key = std::sync::Arc::as_ptr(hosted) as usize;
            if let Some(map) = seen_idx.as_ref() {
                if let Some(&i) = map.get(&key) {
                    return Some(i);
                }
            } else if let Some(i) = seen.iter().position(|s| std::sync::Arc::ptr_eq(&s.hosted, hosted)) {
                return Some(i);
            }
            #[cfg(feature = "diagnostics")]
            let texture = hosted.texture(crate::texevents::Maker::Handles)?.clone();
            #[cfg(not(feature = "diagnostics"))]
            let texture = hosted.texture_uncounted()?.clone();
            let state = if hosted.ready() { hosted.rest() } else { D3D12_RESOURCE_STATE_COPY_DEST };
            let i = seen.len();
            seen.push(Seen { hosted: hosted.clone(), texture, state });
            if let Some(map) = seen_idx.as_mut() {
                map.insert(key, i);
            } else if seen.len() >= SEEN_MAP_THRESHOLD {
                let mut map = std::collections::HashMap::with_capacity(seen.len() * 2);
                for (idx, s) in seen.iter().enumerate() {
                    map.insert(std::sync::Arc::as_ptr(&s.hosted) as usize, idx);
                }
                *seen_idx = Some(map);
            }
            Some(i)
        }
        let list = self.pre_list(pre, crate::queues::SEND_MIP_HANDLES, "the mip handles' copies");
        crate::cardzones::layer(&list, true, "layer: mip handles' copies");
        let mut seen: Vec<Seen> = Vec::new();
        let mut seen_idx: Option<std::collections::HashMap<usize, usize>> = None;
        let mut shows = Vec::new();
        let mut buffers = Vec::new();
        let mut steps: Vec<MipsStep> = Vec::new();
        let mut step_ops: Vec<usize> = Vec::new();
        for (op_idx, op) in ops.iter().enumerate() {
            match op {
                Op::Upload { into, buffer, .. } => {
                    buffers.push(buffer.clone());
                    let Some(i) = find(&mut seen, &mut seen_idx, into) else { continue };
                    steps.push(MipsStep::Upload(i));
                    step_ops.push(op_idx);
                }
                Op::Copy { from, into, .. } => {
                    let (Some(f), Some(i)) = (find(&mut seen, &mut seen_idx, from), find(&mut seen, &mut seen_idx, into)) else {
                        continue;
                    };
                    if f == i {
                        // Structurally unreachable from `crate::mips::complete` (which always
                        // allocates a fresh `Arc<Hosted>` for non-`found` changes); whole-resource
                        // state transitions cannot legally represent a simultaneous source/dest
                        // self-copy, so refuse it rather than emit an invalid D3D12 transition.
                        static SAID_SELF_COPY: std::sync::atomic::AtomicBool =
                            std::sync::atomic::AtomicBool::new(false);
                        if !SAID_SELF_COPY.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            tracing::error!("mips_send: skipping invalid same-resource Op::Copy (said once)");
                        }
                        debug_assert_ne!(f, i, "mips_send: Op::Copy from and into must be distinct Hosted textures");
                        continue;
                    }
                    steps.push(MipsStep::Copy { from: f, into: i });
                    step_ops.push(op_idx);
                }
                Op::Shows { handle, hosted } => {
                    let _ = find(&mut seen, &mut seen_idx, hosted);
                    shows.push((*handle, hosted.clone()));
                }
            }
        }
        // SAFETY: an open list; live textures and upload buffers (retired
        // below, held until then), footprints and subresources inside them.
        unsafe {
            let mut d3d_barriers: Vec<D3D12_RESOURCE_BARRIER> = Vec::new();
            if !steps.is_empty() {
                let mut states: Vec<D3D12_RESOURCE_STATES> = seen.iter().map(|s| s.state).collect();
                emit_mips_waves(&mut states, &steps, |wave_barriers, wave_step_indices| {
                    if !wave_barriers.is_empty() {
                        d3d_barriers.clear();
                        d3d_barriers.extend(
                            wave_barriers.iter().map(|&(idx, from, to)| transition(&seen[idx].texture, from, to)),
                        );
                        list.ResourceBarrier(&d3d_barriers);
                    }
                    for &step_i in wave_step_indices {
                        match (&steps[step_i], &ops[step_ops[step_i]]) {
                            (&MipsStep::Upload(into), Op::Upload { buffer, copies, .. }) => {
                                for &(subresource, footprint) in copies {
                                    let to = D3D12_TEXTURE_COPY_LOCATION {
                                        pResource: std::mem::transmute_copy(&seen[into].texture),
                                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                                    };
                                    let from = D3D12_TEXTURE_COPY_LOCATION {
                                        pResource: std::mem::transmute_copy(buffer),
                                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                                    };
                                    list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                                }
                            }
                            (&MipsStep::Copy { from: f, into }, Op::Copy { subresources, .. }) => {
                                for &(source, destination) in subresources {
                                    let to = D3D12_TEXTURE_COPY_LOCATION {
                                        pResource: std::mem::transmute_copy(&seen[into].texture),
                                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: destination },
                                    };
                                    let from = D3D12_TEXTURE_COPY_LOCATION {
                                        pResource: std::mem::transmute_copy(&seen[f].texture),
                                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: source },
                                    };
                                    list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                                }
                            }
                            _ => unreachable!(),
                        }
                    }
                });
                for (s, state) in seen.iter_mut().zip(states) {
                    s.state = state;
                }
                d3d_barriers.clear();
            }
            for s in &mut seen {
                let rest = s.hosted.rest();
                if s.state != rest {
                    d3d_barriers.push(transition(&s.texture, s.state, rest));
                    s.state = rest;
                }
            }
            if !d3d_barriers.is_empty() {
                list.ResourceBarrier(&d3d_barriers);
            }
        }
        crate::cardzones::layer_close_deferred(&list);
        for s in &seen {
            s.hosted.drained();
        }
        for (_, hosted) in &shows {
            hosted.set_sent(number);
        }
        // One exchanged with no drain's copies behind it waited behind the
        // handle's entry: it is the entry from here on, before the handles'
        // slots are made again below.
        let batch: Vec<(u64, &std::sync::Arc<Hosted>)> = shows.iter().map(|(handle, hosted)| (*handle, hosted)).collect();
        crate::texevents::handle_sent_batch(&batch);
        pre.handles.extend(shows.iter().map(|&(handle, _)| handle));
        // Until this submission has finished (it is counted started).
        retire_unique_upload_buffers(buffers);
        drop(seen);
        drop(ops);
        let handles: Vec<u64> = shows.into_iter().map(|(handle, _)| handle).collect();
        let slots = crate::texevents::slots_showing_batch(&handles);
        crate::mips::remade(slots.len() as u64);
        for slot in slots {
            crate::descriptor::remake(slot, crate::descriptor::host::By::Drain);
        }
        #[cfg(feature = "diagnostics")]
        crate::texevents::record_drain_ns(crate::texevents::elapsed_ns(began));
        true
    }

    /// Ahead of submission `number`'s lists: the uploads of
    /// `crate::texevents` into title texture objects' host copies (the
    /// video planes). One list takes each texture from the layouts the
    /// lists submitted so far left it in to the copy destination layout
    /// where those do not hold a copy's write (`crate::barriers::bracket`),
    /// copies every upload in event order, and takes it back. Recorded into
    /// `pre`, before the submission's lists move on the layouts noted.
    pub(super) fn object_send(&self, _number: u64, pre: &mut PreSend) {
        let _zone = palmline_tracy::zone!("object_send");
        let uploads = crate::texevents::take_objects();
        if uploads.is_empty() {
            return;
        }
        // Each texture is taken once to the copy layout and once out of it.
        let mut seen = std::collections::BTreeSet::new();
        let mut to_copy = Vec::new();
        let mut back = Vec::new();
        for u in &uploads {
            let key = std::sync::Arc::as_ptr(&u.host) as usize;
            if !seen.insert(key) {
                continue;
            }
            let (there, from) = crate::barriers::bracket(&u.host, crate::barriers::ACCESS_COPY_DEST);
            let none = |side: usize, of: &[crate::barriers::Texture]| of.iter().any(|b| b.sync[side] == crate::barriers::SYNC_NONE);
            pre.named.push((key, [none(0, &there), none(1, &from)]));
            to_copy.extend(there);
            back.extend(from);
        }
        let list = self.pre_list(pre, crate::queues::SEND_OBJECT_TEXTURES, "the texture events' uploads into texture objects");
        crate::cardzones::layer(&list, true, "layer: uploads into texture objects");
        // SAFETY: an open list; live textures and upload buffers (retired
        // below, held until then), footprints inside them.
        unsafe {
            crate::barriers::record_textures(&list, &to_copy);
            for u in &uploads {
                for &(subresource, footprint) in &u.copies {
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&u.host.texture),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                    };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&u.buffer),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                    };
                    list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                }
            }
            crate::barriers::record_textures(&list, &back);
        }
        crate::cardzones::layer_close_deferred(&list);
        // Until this submission has finished (it is counted started).
        for u in uploads {
            retire_reference(u.buffer);
            retire(u.host);
        }
    }

    /// `pre`'s list, opened if nothing was recorded into it yet, for a send
    /// of `kind` (a `SEND_` place of `crate::queues`) of `what`.
    fn pre_list(&self, pre: &mut PreSend, kind: usize, what: &str) -> ID3D12GraphicsCommandList {
        pre.kind.get_or_insert(kind);
        if pre.list.is_none() {
            pre.list = self.small_list();
        }
        match &pre.list {
            Some((_, list)) => list.clone(),
            None => fail(format_args!("no host list for {what}")),
        }
    }

    /// What was recorded into `pre` goes to the graphics queue now, in a call
    /// of its own, ahead of submission `number`'s lists: behind the compute
    /// flights in the air, with one wait for all its sends
    /// ([`Host::graphics_send`]).
    pub(super) fn pre_send(&self, number: u64, pre: &mut PreSend) {
        if pre.list.is_none() {
            return;
        }
        self.graphics_send(pre.kind.unwrap_or(crate::queues::SEND_COPIES), |t| pre.touched_by(t));
        if let Some((_, list)) = &pre.list {
            crate::cardzones::layer_sent_now(list, self);
        }
        let list = [pre.close()];
        // SAFETY: a closed list and our queue.
        crate::submitzones::host(|| self.with_queue(crate::queues::GRAPHICS, |q| unsafe { q.ExecuteCommandLists(&list) }));
        PRE_SENDS[1].fetch_add(1, Ordering::Relaxed);
        pre.sent(number);
    }

    /// The clock is told ([`CARD_CLOCK_US`]) that `value` of host queue
    /// `queue`'s own fence was signalled behind what was sent to it. No host
    /// call and no turn of the queue: only the clock's lock, briefly.
    pub(super) fn card_sent_at(&self, queue: usize, value: u64) {
        let clock = self.card_clock();
        let wake = clock.state.lock().unwrap_or_else(|e| e.into_inner()).sent_at(queue, value);
        if wake {
            clock.sent[queue].notify_one();
        }
    }

    /// [`Host::card_sent_at`] for lists followed by `value` on `fence`, one
    /// that is not the host's: a send made without the submission lock,
    /// under which alone the host's fences are signalled.
    pub(super) fn card_sent_own(&self, queue: usize, fence: &ID3D12Fence, value: u64) {
        let clock = self.card_clock();
        let wake = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.unwatched[queue] {
                return;
            }
            state.own[queue].push((fence.clone(), value));
            state.sent_more(queue)
        };
        if wake {
            clock.sent[queue].notify_one();
        }
    }

    /// Ahead of submission `number`'s lists: every texture placed in the
    /// alias pool's heap since the last submission is initialised, one
    /// barrier from the undefined layout to the one it was made in with the
    /// discard flag (`crate::barriers::discard_whole`,
    /// `crate::poolheap::init_on`). On the graphics queue behind every
    /// compute flight, as a member shares memory with others that one may
    /// still use.
    pub(super) fn pool_init_send(&self, number: u64) {
        let textures = crate::poolheap::take_to_init();
        if textures.is_empty() {
            return;
        }
        let _zone = palmline_tracy::zone!("pool_init_send");
        self.graphics_send(crate::queues::SEND_OBJECT_TEXTURES, |_| true);
        let barriers: Vec<crate::barriers::Texture> =
            textures.iter().map(|(t, layout)| crate::barriers::discard_whole(t, *layout)).collect();
        let Some((lease, list)) = self.small_list() else {
            fail(format_args!("no host list for the alias pool's initialisations"));
        };
        crate::cardzones::layer(&list, true, "layer: alias pool initialisations");
        // SAFETY: the list's last submission finished; live textures (held
        // by `textures`, retired below until this submission has finished).
        let sent = unsafe {
            (|| -> windows::core::Result<()> {
                crate::barriers::record_textures(&list, &barriers);
                crate::cardzones::layer_close(&list);
                crate::submitzones::host(|| -> windows::core::Result<()> {
                    list.Close()?;
                    self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&[Some(list.cast()?)]);
                    Ok(())
                })?;
                Ok(())
            })()
        };
        if let Err(e) = sent {
            fail(format_args!("the alias pool's initialisations could not be sent ({e})"));
        }
        keep_small(number, (lease, list), Vec::new());
        static TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let total = TOTAL.fetch_add(textures.len() as u64, Ordering::Relaxed) + textures.len() as u64;
        tracing::debug!(now = textures.len(), total, submission = number, "alias pool: members initialised (discarded) ahead of their first use");
        // Until this submission has finished (it is counted started).
        for t in textures {
            retire(t);
        }
    }
}

#[cfg(test)]
#[test]
fn only_the_fed_heap_alone_skips_the_host_queues() {
    use CopyClass::{Heap, Object, Pieces, Taken};
    assert!(!copies_need_queues([].into_iter()));
    assert!(!copies_need_queues([Heap, Heap].into_iter()));
    assert!(copies_need_queues([Heap, Object].into_iter()));
    assert!(copies_need_queues([Pieces].into_iter()));
    assert!(copies_need_queues([Taken, Heap].into_iter()));
}

#[cfg(test)]
mod copy_enhanced_barrier_tests {
    use super::{AMD, copy_enhanced_barrier_for, one_list_for_runs};

    const NVIDIA: u32 = 0x10de;
    const INTEL: u32 = 0x8086;

    /// Unset, the one-list path is off on AMD only; NVIDIA and Intel keep it.
    #[test]
    fn by_default_off_on_amd_only() {
        assert!(!copy_enhanced_barrier_for(AMD, false, None));
        assert!(copy_enhanced_barrier_for(AMD, true, None));
        assert!(copy_enhanced_barrier_for(NVIDIA, false, None));
        assert!(copy_enhanced_barrier_for(INTEL, false, None));
        assert!(copy_enhanced_barrier_for(0, false, None));
        assert!(!one_list_for_runs(true, 3, copy_enhanced_barrier_for(AMD, false, None)));
        assert!(one_list_for_runs(true, 3, copy_enhanced_barrier_for(NVIDIA, false, None)));
        assert!(one_list_for_runs(true, 3, copy_enhanced_barrier_for(INTEL, false, None)));
        // One run, or batching off: one submission per run as before, on any card.
        assert!(!one_list_for_runs(true, 1, true));
        assert!(!one_list_for_runs(false, 3, true));
    }

}

/// Deduplicates upload buffers by key and sums each unique buffer's width once.
fn dedup_buffers_by_key<T>(
    buffers: impl IntoIterator<Item = T>,
    mut key_of: impl FnMut(&T) -> usize,
    mut bytes_of: impl FnMut(&T) -> usize,
) -> (Vec<T>, usize) {
    let mut seen = FastSet::default();
    let mut unique = Vec::new();
    let mut total_bytes = 0usize;
    for buffer in buffers {
        if seen.insert(key_of(&buffer)) {
            total_bytes = total_bytes.saturating_add(bytes_of(&buffer));
            unique.push(buffer);
        }
    }
    (unique, total_bytes)
}

/// Deduplicates upload `ID3D12Resource` handles by raw COM pointer and retires
/// them in one `retire_release` batch weighted by unique buffer bytes.
fn retire_unique_upload_buffers(buffers: impl IntoIterator<Item = ID3D12Resource>) {
    let (unique, bytes) = dedup_buffers_by_key(
        buffers,
        |b| b.as_raw() as usize,
        |b| {
            // SAFETY: live D3D12 buffer resource.
            usize::try_from(unsafe { b.GetDesc() }.Width).unwrap_or(usize::MAX)
        },
    );
    if !unique.is_empty() {
        retire_release_many(unique.len(), bytes, unique);
    }
}

#[cfg(test)]
mod mips_retire_batch_tests {
    use super::dedup_buffers_by_key;

    #[test]
    fn deduplicates_upload_buffers_and_counts_unique_bytes_once() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        struct Buf {
            ptr: usize,
            bytes: usize,
        }

        let arena_a = Buf { ptr: 0x1000, bytes: 32 << 20 };
        let own_b = Buf { ptr: 0x2000, bytes: 12 << 20 };
        let arena_c = Buf { ptr: 0x3000, bytes: 32 << 20 };

        let input = [arena_a, arena_a, own_b, arena_a, arena_c, own_b];
        let (unique, total_bytes) = dedup_buffers_by_key(input, |b| b.ptr, |b| b.bytes);

        assert_eq!(unique, vec![arena_a, own_b, arena_c]);
        assert_eq!(total_bytes, (32 + 12 + 32) << 20);

        let (empty, empty_bytes) = dedup_buffers_by_key(Vec::<Buf>::new(), |b| b.ptr, |b| b.bytes);
        assert!(empty.is_empty());
        assert_eq!(empty_bytes, 0);
    }
}

#[cfg(test)]
#[test]
fn only_a_passed_check_or_an_offline_request_turns_native16_on() {
    for (checked, asked, on) in [
        (Some(true), None, true),
        (Some(true), Some(true), true),
        (Some(true), Some(false), false),
        (Some(false), None, false),
        (Some(false), Some(true), false),
        (Some(false), Some(false), false),
        (None, None, false),
        (None, Some(true), true),
        (None, Some(false), false),
    ] {
        assert_eq!(super::device::resolve_host_native16(checked, asked), on, "{checked:?} {asked:?}");
    }
    for (asked, opt_asked, run) in [
        (None, false, false),
        (Some(true), false, false),
        (Some(false), false, false),
        (Some(false), true, false),
        (None, true, true),
        (Some(true), true, true),
    ] {
        assert_eq!(super::device::should_probe_native16(asked, opt_asked), run, "{asked:?} {opt_asked}");
    }
}

/// Copy/upload operation index resolved to indices in [`Host::mips_send`]'s `seen` table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MipsStep {
    Upload(usize),
    Copy { from: usize, into: usize },
}

/// Per-texture wave usage tracker for [`emit_mips_waves`].
#[derive(Clone, Copy)]
struct MipsWaveSlot {
    wave: u32,
    state: D3D12_RESOURCE_STATES,
}

impl MipsWaveSlot {
    fn new(state: D3D12_RESOURCE_STATES) -> Self {
        Self { wave: 0, state }
    }

    #[inline]
    fn conflicts(&self, wave_gen: u32, needed: D3D12_RESOURCE_STATES) -> bool {
        self.wave == wave_gen && self.state != needed
    }

    #[inline]
    fn mark(&mut self, wave_gen: u32, state: D3D12_RESOURCE_STATES) {
        self.wave = wave_gen;
        self.state = state;
    }
}

/// Production wave-batching scheduler shared by [`Host::mips_send`] and unit tests.
///
/// Batches disjoint `MipsStep::Upload` / `MipsStep::Copy` transitions into a single
/// `ResourceBarrier` wave and invokes `on_wave(barriers, step_indices)` whenever a
/// texture changes role within a wave (`COPY_DEST <-> COPY_SOURCE`). Mutates `states`
/// in place to the final state of every resource after the last wave.
///
/// Because this state model tracks whole-resource transitions (not per-subresource),
/// a `MipsStep::Copy { from, into }` with `from == into` cannot legally transition a
/// single resource into both `COPY_SOURCE` and `COPY_DEST` simultaneously and is
/// skipped without emitting transitions or copy steps (`Host::mips_send` also guards
/// against this before building `steps`; `crate::mips::complete` structurally emits
/// distinct `Arc<Hosted>` endpoints).
fn emit_mips_waves(
    states: &mut [D3D12_RESOURCE_STATES],
    steps: &[MipsStep],
    mut on_wave: impl FnMut(&[(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)], &[usize]),
) {
    if steps.is_empty() {
        return;
    }
    let mut slots: Vec<MipsWaveSlot> = states.iter().copied().map(MipsWaveSlot::new).collect();
    let mut barriers: Vec<(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)> = Vec::new();
    let mut wave_steps: Vec<usize> = Vec::new();
    let mut wave_gen: u32 = 1;

    let move_to = |states: &mut [D3D12_RESOURCE_STATES],
                   barriers: &mut Vec<(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)>,
                   i: usize,
                   to: D3D12_RESOURCE_STATES| {
        if states[i] != to {
            barriers.push((i, states[i], to));
            states[i] = to;
        }
    };

    for (step_idx, &step) in steps.iter().enumerate() {
        match step {
            MipsStep::Upload(i) => {
                if slots[i].conflicts(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST) {
                    on_wave(&barriers, &wave_steps);
                    barriers.clear();
                    wave_steps.clear();
                    wave_gen += 1;
                }
                move_to(states, &mut barriers, i, D3D12_RESOURCE_STATE_COPY_DEST);
                slots[i].mark(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST);
                wave_steps.push(step_idx);
            }
            MipsStep::Copy { from, into } => {
                if from == into {
                    continue;
                }
                if slots[from].conflicts(wave_gen, D3D12_RESOURCE_STATE_COPY_SOURCE)
                    || slots[into].conflicts(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST)
                {
                    on_wave(&barriers, &wave_steps);
                    barriers.clear();
                    wave_steps.clear();
                    wave_gen += 1;
                }
                move_to(states, &mut barriers, from, D3D12_RESOURCE_STATE_COPY_SOURCE);
                move_to(states, &mut barriers, into, D3D12_RESOURCE_STATE_COPY_DEST);
                slots[from].mark(wave_gen, D3D12_RESOURCE_STATE_COPY_SOURCE);
                slots[into].mark(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST);
                wave_steps.push(step_idx);
            }
        }
    }
    if !barriers.is_empty() || !wave_steps.is_empty() {
        on_wave(&barriers, &wave_steps);
    }
}

#[cfg(test)]
mod mips_send_wave_tests {
    use super::*;

    type RecordedWave = (Vec<(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)>, Vec<usize>);

    /// Calls the production [`emit_mips_waves`] scheduler directly, returning
    /// every wave's `(barriers, step_indices)` along with the final resource states.
    fn collect_waves(
        initial: &[D3D12_RESOURCE_STATES],
        steps: &[MipsStep],
    ) -> (Vec<RecordedWave>, Vec<D3D12_RESOURCE_STATES>) {
        let mut states = initial.to_vec();
        let mut waves = Vec::new();
        emit_mips_waves(&mut states, steps, |barriers, step_indices| {
            waves.push((barriers.to_vec(), step_indices.to_vec()));
        });
        (waves, states)
    }

    #[test]
    fn disjoint_copies_and_uploads_batch_into_one_barrier_wave() {
        let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        let dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        let initial = [srv, dst, srv, dst, srv, dst, srv];
        let (waves, final_states) = collect_waves(
            &initial,
            &[
                MipsStep::Copy { from: 0, into: 1 },
                MipsStep::Copy { from: 2, into: 3 },
                MipsStep::Copy { from: 4, into: 5 },
                MipsStep::Upload(6),
            ],
        );
        assert_eq!(waves.len(), 1, "disjoint ops must coalesce into 1 wave");
        assert_eq!(waves[0].0, vec![(0, srv, src), (2, srv, src), (4, srv, src), (6, srv, dst)]);
        assert_eq!(waves[0].1, vec![0, 1, 2, 3]);
        assert_eq!(final_states, vec![src, dst, src, dst, src, dst, dst]);
    }

    #[test]
    fn chained_upload_then_copy_splits_into_two_ordered_waves() {
        let dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        let (waves, final_states) =
            collect_waves(&[dst, dst], &[MipsStep::Upload(0), MipsStep::Copy { from: 0, into: 1 }]);
        assert_eq!(waves.len(), 2, "COPY_DEST -> COPY_SOURCE hazard must split waves");
        assert_eq!(waves[0], (vec![], vec![0]));
        assert_eq!(waves[1], (vec![(0, dst, src)], vec![1]));
        assert_eq!(final_states, vec![src, dst]);
    }

    #[test]
    fn chained_copy_then_upload_into_source_splits_waves() {
        let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        let dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        let (waves, final_states) =
            collect_waves(&[srv, dst], &[MipsStep::Copy { from: 0, into: 1 }, MipsStep::Upload(0)]);
        assert_eq!(waves.len(), 2, "COPY_SOURCE -> COPY_DEST hazard must split waves");
        assert_eq!(waves[0], (vec![(0, srv, src)], vec![0]));
        assert_eq!(waves[1], (vec![(0, src, dst)], vec![1]));
        assert_eq!(final_states, vec![dst, dst]);
    }

    #[test]
    fn repeated_reads_of_same_source_and_uploads_to_same_dest_stay_in_one_wave() {
        let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        let dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        let (waves, final_states) = collect_waves(
            &[srv, dst, dst],
            &[
                MipsStep::Copy { from: 0, into: 1 },
                MipsStep::Copy { from: 0, into: 2 },
                MipsStep::Upload(1),
                MipsStep::Upload(1),
            ],
        );
        assert_eq!(waves.len(), 1);
        assert_eq!(waves[0], (vec![(0, srv, src)], vec![0, 1, 2, 3]));
        assert_eq!(final_states, vec![src, dst, dst]);
    }

    #[test]
    fn aliased_same_resource_copy_is_skipped_without_self_transition() {
        let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        let dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        let (waves, final_states) = collect_waves(
            &[srv, dst],
            &[
                MipsStep::Upload(1),
                MipsStep::Copy { from: 0, into: 0 },
                MipsStep::Copy { from: 1, into: 0 },
            ],
        );
        // Step 1 (`from == into`) must never emit a self-copy or COPY_SOURCE->COPY_DEST
        // sequence on resource 0; step 0 (Upload 1) and step 2 (Copy 1 -> 0) still run
        // across two ordered waves with valid transitions.
        assert_eq!(waves.len(), 2);
        assert_eq!(waves[0], (vec![], vec![0]));
        assert_eq!(waves[1], (vec![(1, dst, src), (0, srv, dst)], vec![2]));
        assert_eq!(final_states, vec![dst, src]);
    }

    #[test]
    fn empty_steps_emits_no_waves_and_leaves_states_unchanged() {
        let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        let dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let (waves, final_states) = collect_waves(&[srv, dst], &[]);
        assert!(waves.is_empty());
        assert_eq!(final_states, vec![srv, dst]);
    }
}
