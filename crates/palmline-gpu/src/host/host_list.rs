//! A host command list ([`HostList`]) and what it keeps while it is recorded: the
//! resources it uses and their states, marks, notes and held objects.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;
#[cfg(feature = "diagnostics")]
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

use crate::askwhy::Ask;
#[cfg(feature = "diagnostics")]
use crate::hostmem::Pool;

use super::{dred_on, host, transition};
use super::ready;
#[cfg(feature = "diagnostics")]
use super::timing_on;
use super::buffers::{legal_for, use_class};
use super::deferred::{Deferred, Step};
use super::failure::fail;
use super::flights::PreludeNotes;
use super::landing::FILL_LATE;
use super::moments::fresh_id;
use super::plane::{record_plane_pass, record_twin_copy};
use super::reuse::FastMap;
use super::scratch::{Counted, Scratch, give_chunks};

/// Sets of a list's `held_lately`, two places each: two copies whose
/// addresses fall in one set (alternating views of two buffers) both stay
/// there and take no lock.
const HELD_LATELY_SETS: usize = 64;
pub(super) type HeldLately = [HeldSet; HELD_LATELY_SETS];

/// Two places of `held_lately`, the one remembered last first.
#[derive(Default)]
pub(super) struct HeldSet([std::sync::atomic::AtomicUsize; 2]);

impl HeldSet {
    #[inline(always)]
    fn contains(&self, copy: usize) -> bool {
        self.0[0].load(Ordering::Relaxed) == copy || self.0[1].load(Ordering::Relaxed) == copy
    }

    /// Called under the deferred lock, after the list holds the copy.
    #[inline]
    fn remember(&self, copy: usize) {
        let [first, second] = &self.0;
        let old = first.load(Ordering::Relaxed);
        if old != 0 {
            if second.load(Ordering::Relaxed) == 0 {
                second.store(copy, Ordering::Relaxed);
                return;
            }
            second.store(old, Ordering::Relaxed);
        }
        first.store(copy, Ordering::Relaxed);
    }

    fn clear(&self) {
        for place in &self.0 {
            place.store(0, Ordering::Relaxed);
        }
    }
}

/// The set of `held_lately` copy `copy` goes in.
#[inline(always)]
fn held_lately_set(copy: usize) -> usize {
    const _: () = assert!(HELD_LATELY_SETS == 64);
    ((copy as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize
}

/// An empty `held_lately`.
pub(super) fn no_held_lately() -> HeldLately {
    std::array::from_fn(|_| HeldSet::default())
}

/// A host command list, recorded from allocators of the threads that open
/// it (`crate::allocators`).
pub(crate) struct HostList {
    pub(crate) list: ID3D12GraphicsCommandList,
    /// The same list as `ID3D12GraphicsCommandList7` (which inherits
    /// `CommandList1` through `CommandList6`), cast once when the list is
    /// made: used for enhanced `Barrier` (`crate::barriers`), `DispatchMesh`,
    /// `OMSetDepthBounds`, `WriteBufferImmediate`, and
    /// `ResolveSubresourceRegion` without per-call `QueryInterface` casts.
    pub(crate) list7: ID3D12GraphicsCommandList7,
    /// Work for submission time, in recorded order.
    pub(super) deferred: Mutex<Deferred>,
    /// Copies the list holds (`Deferred::copies_held`), each at the place
    /// its address falls on, 0 for none: [`HostList::hold_copy`] of one of
    /// them returns with no lock. Written with `deferred` locked, and
    /// emptied with it ([`HostList::clear`]), so a copy found here is held.
    pub(super) held_lately: HeldLately,
    /// Upload memory for data the list's draws make (expanded vertices),
    /// reused after a reset.
    pub(super) scratch: Mutex<Scratch>,
    /// The title textures the list names, by host copy: by a use of a
    /// command of the title's ([`HostList::uses`]) or by a barrier of the
    /// title's ([`HostList::stated`]). The list moves none of them itself
    /// (`crate::barriers`): what it reads and writes is for the order
    /// between the host queues ([`Touch`]). Holding the copies keeps every
    /// texture the list names alive until it is reset, even if the title
    /// releases the resource first.
    pub(super) named: Mutex<FastMap<usize, Named>>,
    /// The layouts the list's title barriers leave their textures in, in
    /// recorded order: host copy, subresource range, host layout. Applied
    /// to the textures when the list is submitted
    /// ([`HostList::layouts_submitted`]).
    pub(super) entries: Mutex<Vec<(std::sync::Arc<crate::resource::HostTexture>, [u32; 6], u32)>>,
    /// The textures of the layer's own that the list has out of their
    /// resting state now, each with the state it is in
    /// ([`HostList::own_use`]): back there before the list closes.
    pub(super) away: Mutex<Vec<(std::sync::Arc<crate::resource::HostTexture>, u32)>>,
    /// True when `away` may be non-empty, so `own_back` skips locking `away`
    /// on lists that never moved an owned texture.
    pub(super) has_away: std::sync::atomic::AtomicBool,
    /// True after a buffer/global barrier was recorded on the list, so
    /// [`HostList::skippable_after_steps`] does not skip submitting a list that
    /// carries barriers.
    pub(super) has_barrier: std::sync::atomic::AtomicBool,
    /// True when `Deferred::wrote`, `Deferred::readbacks` and
    /// `Deferred::open_uses` may be non-empty, so a submission asks most
    /// lists, which have none, without a lock. Set with `deferred` locked,
    /// after the entry is in; the recording's writes are visible to the
    /// submission through the order the title itself keeps between the two,
    /// as for `has_barrier`.
    pub(super) has_wrote_textures: std::sync::atomic::AtomicBool,
    pub(super) has_readback_writes: std::sync::atomic::AtomicBool,
    pub(super) has_open_uses: std::sync::atomic::AtomicBool,
    /// True for title-owned command lists created by `crate::list`; false for
    /// internal layer lists (`present`, `rt`, `capture`, `passrec`), which
    /// record commands directly onto the host list without touching `deferred`.
    pub(super) title: bool,
    /// True after the list has been opened for recording and not yet cleared
    /// by `clear()`, so `reset()` skips a redundant second `clear()` on lists
    /// already cleared in `release()`.
    pub(super) dirty: std::sync::atomic::AtomicBool,
    /// The twins of depth textures the list's commands name
    /// ([`HostList::holds_twin`]), by twin.
    pub(super) twins: Mutex<FastMap<usize, std::sync::Arc<crate::resource::Twin>>>,
    /// The pass that draws a depth plane's twin into the plane was
    /// recorded and left the list with its own heap, graphics root
    /// signature, pipeline, target, viewport, scissor and topology
    /// ([`HostList::pass_state_left`]).
    pub(super) pass_state: std::sync::atomic::AtomicBool,
    /// How often the last use of a texture the list names changed
    /// ([`HostList::uses_key`]), and how often to one that writes it
    /// ([`HostList::texture_writes`]).
    pub(super) uses_changed: std::sync::atomic::AtomicU64,
    pub(super) texture_writes: std::sync::atomic::AtomicU64,
    /// The list that runs just before this one with the fills done on the
    /// card ([`fill_late`]), made when the list first has such fills:
    /// most lists never have one.
    pub(super) prelude: OnceLock<Option<ID3D12GraphicsCommandList>>,
    /// For `crate::copyback`: the list that runs behind the submission
    /// this list ends, copying the textures read through readback buffers
    /// that it wrote, made when it is first needed.
    pub(super) behind: OnceLock<Option<ID3D12GraphicsCommandList>>,
    /// For `crate::rr`: the list that runs ahead of this one and its prelude
    /// with the conversion of the G-buffer left to the submission
    /// ([`HostList::rr_prelude`]), made when one is first left to it.
    pub(super) rr_prelude: OnceLock<Option<ID3D12GraphicsCommandList7>>,
    /// The leases of the allocators the list, its preludes and its list
    /// behind were last recorded from ([`LEASE_LIST`], [`LEASE_PRELUDE`],
    /// [`LEASE_BEHIND`], [`LEASE_RR_PRELUDE`]), held until that recording is
    /// done with: the list is opened again, given back
    /// ([`HostList::release`]) or dropped. The list's is `None` once given
    /// back: it holds nothing to run then.
    pub(super) leases: Mutex<[Option<crate::allocators::Lease>; 4]>,
    /// The list behind's last recording, where that went into a list opened
    /// ahead ([`ready`]) instead of `behind`: held as [`LEASE_BEHIND`] is.
    pub(super) behind_ready: Mutex<Option<ready::Slot>>,
    /// The pipelines the list binds, for reports of slow submissions.
    pub(super) pipelines: Mutex<std::collections::BTreeSet<String>>,
    /// The work its indirect executions may still do (`indirect`): a
    /// shader-writable word, zeroed when the list is submitted, and after
    /// it what the clamp notes about mesh records. In memory the CPU maps.
    pub(super) budget: OnceLock<Option<(ID3D12Resource, usize)>>,
    /// The same words in the card's own memory ([`card_budget`]), which the
    /// clamp uses instead when there is one: zeroed in the list before its
    /// first clamp, its notes copied to `budget` when the list closes.
    pub(super) card_budget: OnceLock<Option<ID3D12Resource>>,
    /// Device-local scratch buffer for clamped indirect arguments (`indirect`),
    /// grown to the largest indirect execution recorded on the list.
    pub(super) indirect_args: Mutex<Option<(ID3D12Resource, u64)>>,
    /// A device-local buffer constant buffer views of the list read, filled by copies on the card ([`HostList::card_constants`]):
    /// the buffer, the bytes used, and whether it is in the constant buffer
    /// state (it decays to the common state when a submission has run).
    pub(super) card_constants: Mutex<Option<(ID3D12Resource, u64, bool)>>,
    /// The bind a draw or dispatch is in, for those copies
    /// ([`HostList::card_group`]): `CARD_GROUP_NONE`, `CARD_GROUP_OPEN`, or
    /// `CARD_GROUP_PENDING` (a copy recorded, the buffer still a copy's
    /// destination, its transition to the read states owed at the bind's end).
    pub(super) card_group: std::sync::atomic::AtomicU8,
    /// What those copies read: the host copy (its pointer) and the title
    /// addresses (from, to), for the order between the host queues
    /// ([`Touch`]).
    pub(super) card_reads: Mutex<Vec<(usize, usize, usize)>>,
    /// Whether the list reads host ray-tracing structures in a traversal
    /// ([`crate::rt::structure`], [`crate::rt::heap_structures`]), for the
    /// order between the host queues ([`Touch`]).
    pub(super) rt_read: std::sync::atomic::AtomicBool,
    /// Whether the list builds or copies host ray-tracing structures or
    /// writes the positions pool, for the same order.
    pub(super) rt_write: std::sync::atomic::AtomicBool,
    /// What the title's list holds that this host list does not show, as
    /// [`Repeat`] bits; set when a submission takes it ([`HostList::mark`]).
    pub(super) repeat: std::sync::atomic::AtomicU8,
    /// The hudless copy this list recorded (`crate::hudless`), taken at its submission.
    pub(super) hudless: std::sync::atomic::AtomicU64,
    /// What ray reconstruction keeps of the recording (`crate::rr`): the
    /// G-buffer passes it drew, every list's from its submission on, and the
    /// conversion it left to that.
    pub(crate) rr: crate::rr::OnList,
    /// With [`fill_late`]: fills of this submission done on the card, in its
    /// prelude: the scratch chunk and the offset in it, the host copy and
    /// the offset in its buffer, the bytes.
    pub(super) card_fills: Mutex<Vec<(ID3D12Resource, u64, std::sync::Arc<crate::shadow::Shadow>, u64, u64)>>,
    /// With [`copy_late`]: the ranges of host copies this submission's
    /// card copies write (copy, address, bytes), declared as shaders'
    /// writes are (`Step::GpuWrite`) so that the flight's landing puts
    /// them into title memory. Set anew at each submission of the list.
    pub(super) card_declared: Mutex<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>>,
    /// With [`refresh_late`]: the ranges of host copies this submission's
    /// card copies write from another copy (copy, address, bytes, the
    /// other copy), kept closed until the flight lands ([`Closed`]). Set
    /// anew at each submission of the list.
    pub(super) card_closed: Mutex<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, std::sync::Arc<crate::shadow::Shadow>)>>,
    /// The list's number ([`fresh_id`]), taken anew at every reset: two
    /// equal ones are the same list with no reset between.
    pub(super) id: std::sync::atomic::AtomicU64,
    /// Moved wherever `Deferred::refreshed` is emptied while the list
    /// records: with [`HostList::id`], [`HostList::refresh_key`].
    pub(super) refresh_epoch: std::sync::atomic::AtomicU64,
    /// Counts the list in [`ALIVE`] while it lives.
    pub(super) _alive: Counted,
    /// The title's occlusion queries recorded into it (`crate::query`).
    pub(super) queries: crate::query::OnList,
    /// Its timestamps of the card's clock, for the profiler's zones
    /// (`crate::cardzones`).
    pub(crate) zones: crate::cardzones::OnList,
    /// Its draws, dispatches and drops since it was last closed, added into
    /// the frame line's totals at [`HostList::close`] (and when dropped).
    pub(crate) draw_counts: crate::draw::ListDrawCounts,
    /// The texts of the markers `note_op` and `note_program` set, in order
    /// (for device-removed data without marker texts), with the host GPU
    /// range a copy reads.
    pub(super) notes: Mutex<Vec<Note>>,
    /// Open PIX `BeginEvent` depth currently recorded into `list` (for balanced `close`).
    pub(super) pix_depth: std::sync::atomic::AtomicU32,
    /// What the Arc guards keep of the recording (`crate::arc::OnList`): its length for the
    /// list cut, and whether a mesh pipeline is bound on it (`crate::mesh_rest`).
    pub(crate) arc: crate::arc::OnList,
    /// With `PALMLINE_GPU_TIMING`: a GPU timestamp before each noted command
    /// and at the end, and where they are read back.
    #[cfg(feature = "diagnostics")]
    pub(super) stamps: OnceLock<Option<(ID3D12QueryHeap, ID3D12Resource)>>,
    /// What `crate::barriers` keeps of the list's draws and barrier calls
    /// (`crate::barriers::Marks`).
    #[cfg(feature = "diagnostics")]
    pub(super) barrier_marks: Mutex<crate::barriers::Marks>,
}

impl Drop for HostList {
    /// With `PALMLINE_COMMAND_MEMORY` (`crate::arc::command_memory_kept`): the
    /// list, its prelude and its list behind are kept for the run, not
    /// released. Its allocators' leases go back as without it.
    fn drop(&mut self) {
        if crate::arc::command_memory_kept() {
            let sides = [self.prelude.get(), self.behind.get()].map(|s| s.cloned().flatten());
            crate::arc::keep(std::iter::once(self.list.clone()).chain(sides.into_iter().flatten()));
        }
    }
}

/// An allocator and a closed list of their own (the card copies' lists,
/// [`Host::own_pair`]).
pub(super) type Prelude = (ID3D12CommandAllocator, ID3D12GraphicsCommandList);

/// The places in [`HostList::leases`].
const LEASE_LIST: usize = 0;
const LEASE_PRELUDE: usize = 1;
pub(super) const LEASE_BEHIND: usize = 2;
const LEASE_RR_PRELUDE: usize = 3;

/// Timestamps per list (diagnostics); commands past them are not timed.
#[cfg(feature = "diagnostics")]
pub(crate) const STAMPS: u32 = 4096;

/// A marker's text and the host range its command reads.
type Note = (String, Option<(u64, u64)>);

/// What a title list submitted holds beside its host list
/// (`crate::list`'s `taking`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Repeat {
    /// The title recorded a wait for earlier work (pipeline sync 0x420)
    /// into it: the title's setup lists, run before a list that reuses a
    /// transient page another queue, or this one earlier in the frame,
    /// released. Its submission goes behind everything submitted before it
    /// on both host queues.
    pub(crate) syncs: bool,
    /// It is submitted again with no reset since its last submission: its
    /// host list is one given back, which is not run, and the wait is
    /// recorded anew.
    pub(crate) again: bool,
    /// And its first submission did work besides its syncs, which is not
    /// run again.
    pub(crate) worked: bool,
}

/// What a list does with a title texture ([`HostList::named`]).
pub(super) struct Named {
    /// Held until the list is reset.
    _copy: std::sync::Arc<crate::resource::HostTexture>,
    /// The list's last use of it ([`HostList::uses`]): the legacy state
    /// of a use that writes it, [`TEXTURE_READ`] for any that reads it, 0
    /// with none yet; and the states of the uses since that last changed,
    /// together.
    last: u32,
    seen: u32,
    /// Whether any title barrier on this host copy has SyncBefore / SyncAfter
    /// NONE. Ordinary uses still name the copy with neither side set.
    pub(super) none: [bool; 2],
    /// A command of the list writes it, or a barrier of the title's in the
    /// list takes it to a layout the title writes it in.
    pub(super) write: bool,
    /// The place in [`HostList::entries`] of its last barrier of the whole
    /// texture, while no barrier of a part of it came after ([`enter_layout`]).
    pub(super) whole_at: Option<usize>,
    /// The layer took it to another layout and back inside the list
    /// ([`HostList::note_bracket`]).
    pub(super) bracket: bool,
}

/// Adds to `entries` that a barrier leaves the subresources `sub` of `copy`
/// in `layout`. A barrier of the whole texture right behind another of the
/// whole texture (`whole_at`, of the same copy) replaces that one's layout,
/// which nothing can see any more; behind one of a part it is added, as the
/// part's entry would otherwise be applied over it.
fn enter_layout<T: Clone>(
    entries: &mut Vec<(T, [u32; 6], u32)>,
    whole_at: &mut Option<usize>,
    copy: &T,
    sub: [u32; 6],
    layout: u32,
) {
    let whole = super::plane::is_all_subresources(sub);
    if whole && let Some(entry) = whole_at.and_then(|at| entries.get_mut(at)) {
        entry.2 = layout;
        return;
    }
    *whole_at = whole.then_some(entries.len());
    entries.push((copy.clone(), sub, layout));
}

#[cfg(test)]
mod layout_entry_tests {
    use super::enter_layout;
    use crate::barriers::{WHOLE, resolve_subresource_layout};

    const PART: [u32; 6] = [1, 0, 0, 0, 0, 0];

    /// The layout of `subresource` of the copy `copy` (three mips, left in
    /// layout 1 before) after `entries`.
    fn layout(entries: &[(u8, [u32; 6], u32)], copy: u8, subresource: u32) -> Option<u32> {
        let own = entries.iter().filter(|e| e.0 == copy).map(|e| (e.1, e.2));
        resolve_subresource_layout([3, 1, 1], 1, own, subresource)
    }

    #[test]
    fn whole_behind_whole_takes_its_place_even_with_another_copy_between() {
        let (mut entries, mut a, mut b) = (Vec::new(), None, None);
        enter_layout(&mut entries, &mut a, &0, WHOLE, 2);
        enter_layout(&mut entries, &mut b, &1, WHOLE, 3);
        enter_layout(&mut entries, &mut a, &0, WHOLE, 4);
        assert_eq!(entries, [(0, WHOLE, 4), (1, WHOLE, 3)]);
        assert_eq!((layout(&entries, 0, 2), layout(&entries, 1, 2)), (Some(4), Some(3)));
    }

    #[test]
    fn a_part_between_two_wholes_keeps_the_order() {
        let (mut entries, mut at) = (Vec::new(), None);
        enter_layout(&mut entries, &mut at, &0, WHOLE, 2);
        enter_layout(&mut entries, &mut at, &0, PART, 5);
        assert_eq!((at, layout(&entries, 0, 0), layout(&entries, 0, 1)), (None, Some(2), Some(5)));
        enter_layout(&mut entries, &mut at, &0, WHOLE, 6);
        assert_eq!((at, entries.len(), layout(&entries, 0, 1)), (Some(2), 3, Some(6)));
        // And the new whole is the one replaced from here on.
        enter_layout(&mut entries, &mut at, &0, WHOLE, 7);
        assert_eq!((entries.len(), layout(&entries, 0, 0), layout(&entries, 0, 1)), (3, Some(7), Some(7)));
    }

    #[test]
    fn a_cleared_list_starts_over() {
        let (mut entries, mut at) = (Vec::new(), None);
        enter_layout(&mut entries, &mut at, &0, WHOLE, 2);
        // `HostList::clear` drops the names, and their places, first.
        entries.clear();
        at = None;
        enter_layout(&mut entries, &mut at, &0, WHOLE, 3);
        assert_eq!((entries.as_slice(), at), ([(0, WHOLE, 3)].as_slice(), Some(0)));
    }
}

impl Named {
    fn of(copy: &std::sync::Arc<crate::resource::HostTexture>) -> Named {
        Named { _copy: copy.clone(), last: 0, seen: 0, none: [false; 2], write: false, whole_at: None, bracket: false }
    }
}

/// The host states in which a texture is written (target, unordered
/// access, depth write, stream out, copy and resolve destination, video
/// writes, ray-tracing structure): a list whose uses of a texture have
/// none of them only reads it.
pub(super) const WRITE_STATES: u32 = 0x4 | 0x8 | 0x10 | 0x100 | 0x400 | 0x1000 | 0x2_0000 | 0x8_0000 | 0x40_0000 | 0x80_0000;

impl HostList {
    /// The timestamp heap and its read-back buffer (diagnostics, timing on).
    #[cfg(feature = "diagnostics")]
    fn stamps(&self) -> Option<&(ID3D12QueryHeap, ID3D12Resource)> {
        if !timing_on() {
            return None;
        }
        self.stamps
            .get_or_init(|| {
                let device = &host()?.device;
                let mut heap: Option<ID3D12QueryHeap> = None;
                let mut back: Option<ID3D12Resource> = None;
                let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(STAMPS) * 8,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                // SAFETY: plain object creation.
                unsafe {
                    device
                        .CreateQueryHeap(
                            &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: STAMPS, NodeMask: 0 },
                            &mut heap,
                        )
                        .ok()?;
                    device
                        .CreateCommittedResource(
                            &readback,
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                            &mut back,
                        )
                        .ok()?;
                }
                crate::hostmem::committed(Pool::Diagnostics, &readback, back.as_ref()?);
                Some((heap?, back?))
            })
            .as_ref()
    }

    /// The noted commands that took longest on the GPU, longest first, as
    /// (milliseconds, text) (diagnostics, timing on, after the list ran).
    #[cfg(feature = "diagnostics")]
    pub(super) fn slowest(&self, frequency: u64, n: usize) -> Vec<(f64, String)> {
        let notes = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let (Some((_, back)), count) = (self.stamps(), notes.len().min(STAMPS as usize - 1)) else {
            return Vec::new();
        };
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: (count + 1) * 8 };
        // SAFETY: a read-back buffer the finished list resolved into.
        let stamps: Vec<u64> = unsafe {
            if back.Map(0, Some(&range), Some(&mut data)).is_err() {
                return Vec::new();
            }
            let s = std::slice::from_raw_parts(data.cast::<u64>(), count + 1).to_vec();
            back.Unmap(0, None);
            s
        };
        let mut times: Vec<(f64, String)> = (0..count)
            .map(|i| {
                let ticks = stamps[i + 1].saturating_sub(stamps[i]);
                // The head, and the placements the note ends with (`{mem
                // ...}`, which the sums by placement read): a dispatch's
                // note runs to thousands of characters, and cut at 300
                // those sums saw only the shortest notes.
                let full = &notes[i].0;
                let mut text: String = full.chars().take(300).collect();
                if text.len() < full.len()
                    && let Some(at) = full.rfind(" {mem ")
                {
                    text.push_str(&full[at..]);
                }
                (ticks as f64 * 1e3 / frequency.max(1) as f64, text)
            })
            .collect();
        times.sort_by(|a, b| b.0.total_cmp(&a.0));
        times.truncate(n);
        times
    }

    pub(crate) fn close(&self) {
        // No mesh pipeline stays bound at the close (`crate::mesh_rest`), before anything
        // else the close records.
        crate::mesh_rest::leave(self);
        crate::query::close(self);
        self.card_budget_out();
        // The fills held for the close (`crate::fillclose`), on the thread
        // that closes the list.
        self.deferred().at_close.run(true);
        // After everything else the list records.
        self.own_back();
        crate::cardzones::close(self);
        let open = self.pix_depth.swap(0, Ordering::Relaxed);
        for _ in 0..open {
            // SAFETY: an open host list; balances open BeginEvent calls before Close.
            unsafe { self.list.EndEvent() };
        }
        #[cfg(feature = "diagnostics")]
        if let Some((heap, back)) = self.stamps() {
            let count = (self.notes.lock().unwrap_or_else(|e| e.into_inner()).len() as u32).min(STAMPS - 1);
            // SAFETY: an open list, our heap and read-back buffer.
            unsafe {
                self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, count);
                self.list.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, count + 1, back, 0);
            }
        }
        // SAFETY: our list.
        if let Err(e) = unsafe { self.list.Close() } {
            // Out of memory on an Intel card with ray tracing on: ray tracing is named, and how to
            // turn it off (`crate::arc::close_failure_cause`).
            match crate::arc::close_failure_cause(e.code().0) {
                Some(cause) => fail(format_args!(
                    "a host command list did not close ({e}) with ray tracing on; likely cause: {cause}"
                )),
                None => fail(format_args!(
                    "a host command list did not close ({e}): a command recorded into it was invalid"
                )),
            }
        }
        // Nothing of the closed recording counts toward a list cut (`crate::arc::OnList::closed`).
        self.arc.closed();
        self.closed_side(LEASE_LIST);
    }

    /// Opens the list for recording on one of this thread's allocators,
    /// with nothing of its last recording kept. Only after the list's last
    /// submission finished (a host list is submitted again only after
    /// that), and with the list closed.
    pub(crate) fn reset(&self) {
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        self._alive.used();
        if !crate::perf_flags::opt_list_reuse() || self.dirty.load(Ordering::Relaxed) {
            self.clear();
        }
        self.open();
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::ResetNs, started.elapsed().as_nanos() as u64);
    }

    /// [`HostList::reset`] for a list given back ([`HostList::release`]) or
    /// with nothing recorded since: it is opened, and holds nothing of what
    /// it held before.
    pub(crate) fn open(&self) {
        if let Err(e) = self.open_side(LEASE_LIST, &self.list) {
            fail(format_args!("a host command list did not reset ({e})"));
        }
    }

    /// Once the list's last submission finished, with the list closed: what
    /// it kept for its commands goes, as at [`HostList::reset`], and its
    /// recording, its prelude's and its list behind's give their
    /// allocators back. It stays closed and holds nothing to run
    /// ([`HostList::released`]) until it is opened again.
    pub(crate) fn release(&self) {
        self.clear();
        *self.leases.lock().unwrap_or_else(|e| e.into_inner()) = [None, None, None, None];
    }

    /// Whether the list was given back ([`HostList::release`]) and not
    /// opened since: it holds nothing, and its allocator may have been
    /// reset, so it is not to be run.
    pub(crate) fn released(&self) -> bool {
        self.leases.lock().unwrap_or_else(|e| e.into_inner())[LEASE_LIST].is_none()
    }

    /// Opens `list` (this list, a prelude or its list behind: `side`, a
    /// place in [`HostList::leases`]) on one of this thread's allocators;
    /// the side's last recording gives its allocator back first. Only once
    /// the side's last submission has finished.
    pub(super) fn open_side(&self, side: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<()> {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases[side] = None;
        let lease = crate::submitzones::host(|| crate::allocators::open(crate::allocators::DIRECT, list))?;
        leases[side] = Some(lease);
        if side == LEASE_LIST {
            self.dirty.store(true, Ordering::Relaxed);
            // A new recording: nothing counted toward the list cut, no pipeline bound.
            self.arc.began();
        }
        Ok(())
    }

    /// The side `side` was closed ([`HostList::open_side`]).
    pub(super) fn closed_side(&self, side: usize) {
        if let Some(lease) = &self.leases.lock().unwrap_or_else(|e| e.into_inner())[side] {
            lease.closed();
        }
    }

    /// What the list kept for its last recording goes. Only after the
    /// list's last submission finished.
    pub(super) fn clear(&self) {
        self._alive.used();
        self.id.store(fresh_id(), Ordering::Relaxed);
        {
            let mut deferred = self.deferred();
            deferred.clear();
            self.has_wrote_textures.store(false, Ordering::Relaxed);
            self.has_readback_writes.store(false, Ordering::Relaxed);
            self.has_open_uses.store(false, Ordering::Relaxed);
            for held in &self.held_lately {
                held.clear();
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::texlevels::reset(std::ptr::from_ref(self) as usize);
        crate::query::reset(self);
        self.zones.reset();
        self.keep_behind(None);
        self.named.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.away.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.has_away.store(false, Ordering::Relaxed);
        self.has_barrier.store(false, Ordering::Relaxed);
        self.dirty.store(false, Ordering::Relaxed);
        self.twins.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.pass_state.store(false, Ordering::Relaxed);
        self.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.card_reads.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.rt_read.store(false, Ordering::Relaxed);
        self.rt_write.store(false, Ordering::Relaxed);
        self.repeat.store(0, Ordering::Relaxed);
        self.hudless.store(0, Ordering::Relaxed);
        self.rr.clear();
        if let Some(c) = self.card_constants.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            // Every submission of the list has run: the buffer is free, and
            // in the common state again.
            (c.1, c.2) = (0, false);
        }
        self.card_group.store(super::deferred::CARD_GROUP_NONE, Ordering::Relaxed);
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.pix_depth.store(0, Ordering::Relaxed);
        {
            let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
            (scratch.current, scratch.used) = (0, 0);
            // Every submission of the list has run: nothing reads its
            // scratch memory any more, and the next list to ask takes it.
            give_chunks(std::mem::take(&mut scratch.chunks));
        }
    }

    /// A command of the title's about to be recorded uses title texture
    /// `resource`, host copy `copy`, in a way that needs legacy state
    /// `wanted` (a target, a depth target read or written, a shader's read
    /// or unordered access, a copy's or resolve's side). The list records
    /// no layout change for it: the title's barriers have the texture in a
    /// layout that holds the use (`crate::barriers`; diagnostics count a
    /// use they do not, `crate::barriers::used`). Noted: that the list
    /// names the texture and whether it writes it ([`Touch`]), and a write
    /// for the copy back (`crate::copyback`). A texture of the layer's own
    /// (an object at a loaded handle) is moved for the use
    /// ([`HostList::own_use`]).
    ///
    /// Whether the use is another than the list's last of the texture: a
    /// write after a read or another write, a read after a write, or the
    /// first ([`Named::last`]).
    #[cfg_attr(feature = "diagnostics", track_caller)]
    pub(crate) fn uses(&self, resource: crate::object::This, copy: &std::sync::Arc<crate::resource::HostTexture>, wanted: u32) -> bool {
        let legal = legal_for(copy.flags(), wanted);
        if copy.rest().is_some() {
            self.own_use(copy, wanted);
        }
        if crate::copyback::writes(legal) {
            let mut deferred = self.deferred();
            deferred.wrote.entry(resource as usize).or_insert_with(|| copy.clone());
            self.has_wrote_textures.store(true, Ordering::Relaxed);
            drop(deferred);
            // Diagnostics: a GPU writer of a texture whose lock writes go
            // into its host copy (`crate::texevents` `lock_written`).
            #[cfg(feature = "diagnostics")]
            copy.note_list_write();
        }
        // (By what the title asks: unordered access to a depth texture,
        // which its host copy's flags do not allow, writes its twin.)
        let write = wanted & WRITE_STATES != 0;
        let class = use_class(wanted);
        let (before, _new) = {
            let mut named = self.named.lock().unwrap_or_else(|e| e.into_inner());
            let n = named.entry(std::sync::Arc::as_ptr(copy) as usize).or_insert_with(|| Named::of(copy));
            let before = std::mem::replace(&mut n.last, class);
            if before != class {
                n.seen = 0;
            }
            let new = n.seen & wanted != wanted || wanted == 0 && before != class;
            n.seen |= wanted;
            n.write |= write;
            (before, new)
        };
        // Diagnostics: what the title's barriers say of the texture where
        // the use stands. (Unordered access asked of a depth texture is
        // its twin's: the title has the texture in that layout all the
        // same.)
        #[cfg(feature = "diagnostics")]
        if _new && copy.rest().is_none() {
            const UNORDERED_ACCESS: u32 = 0x8;
            let needed = if wanted == UNORDERED_ACCESS { wanted } else { legal };
            crate::barriers::used(self, resource as usize, needed, std::panic::Location::caller());
        }
        if before == class {
            return false;
        }
        self.uses_changed.fetch_add(1, Ordering::Relaxed);
        // (A texture the list names first has no draw of the list that
        // made it readable.)
        if write && before != 0 {
            self.texture_writes.fetch_add(1, Ordering::Relaxed);
        }
        true
    }

    /// How often a texture the list names went from another use to one
    /// that writes it (a target, unordered access, a copy or resolve
    /// destination, a clear): while it and [`HostList::id`] stand, what a
    /// draw did to make a texture readable for its shaders still holds
    /// (`crate::draw`'s `Seen`).
    pub(crate) fn texture_writes(&self) -> u64 {
        self.texture_writes.load(Ordering::Relaxed)
    }

    /// The list's last use of `copy` ([`HostList::uses`]), if it has one:
    /// for the diagnostics that read a texture inside the list.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn last_use(&self, copy: &std::sync::Arc<crate::resource::HostTexture>) -> Option<u32> {
        let named = self.named.lock().unwrap_or_else(|e| e.into_inner());
        named.get(&(std::sync::Arc::as_ptr(copy) as usize)).map(|n| n.last).filter(|&last| last != 0)
    }

    /// For `crate::rr`: whether there is a list for a conversion of the
    /// G-buffer left to the submission ([`HostList::rr_prelude`]). Made here,
    /// while the list records: a submission has nothing to fall back on.
    pub(crate) fn has_rr_side(&self) -> bool {
        let side = self.rr_prelude.get_or_init(|| host()?.prelude_list()?.cast().ok());
        side.is_some()
    }

    /// At submission: the list that runs ahead of this one and its prelude
    /// with the conversion of the G-buffer left to it, if it has one
    /// (`crate::rr::OnList::prelude`), and the title textures that reads,
    /// each once, as the scopes take them ([`scopes::Scopes`]): its barriers
    /// sync on both sides. They go into `noted`. Asked once the layouts of
    /// every list ahead of this one are stated ([`HostList::layouts_submitted`]),
    /// and of none behind.
    ///
    /// Where no G-buffer can be read (`crate::rr::settle`), the prelude writes
    /// neutral guide defaults through the guides' immutable clear heap (zero
    /// descriptor-ring slots needed) and marks only this RR feature's history
    /// token dirty (`crate::rr::prelude_skipped`). If recording into the kept
    /// side list fails, falls back to a one-shot `CLEAR_ONLY` command list so
    /// stale guides are never silently left behind on ordinary failures.
    ///
    /// `earlier`: this list is in the submission once before already. Its
    /// conversion went ahead of that run, and the side list it was recorded
    /// into has not run yet: it is not recorded again.
    pub(super) fn rr_prelude(
        &self,
        noted: &mut PreludeNotes,
        earlier: impl FnOnce() -> bool,
    ) -> Option<(ID3D12CommandList, Vec<(usize, bool, bool)>)> {
        let pass = self.rr.prelude()?;
        if earlier() {
            return None;
        }
        let source = match crate::rr::settle(self, &pass) {
            Ok(source) => Some(source),
            Err(why) => {
                crate::rr::prelude_skipped(&pass.history, format_args!("{why}"));
                None
            }
        };
        let (list, used_source) = match self.rr_prelude_first(&pass, source.as_ref()) {
            Ok(list) => (list, source),
            Err(e) => {
                // (With no source it is told already: one frame counts once.)
                if source.is_some() {
                    crate::rr::prelude_skipped(&pass.history, format_args!("{e}"));
                }
                match self.rr_prelude_clear_fallback(&pass) {
                    Ok(list) => (list, None),
                    Err(_) => return None,
                }
            }
        };
        let textures = used_source.map(|s| s.textures).unwrap_or_default();
        for &(key, moved) in &textures {
            if moved { &mut noted.moves } else { &mut noted.sampled }.push(key);
        }
        Some((list, textures.iter().map(|&(key, _)| (key, false, false)).collect()))
    }

    /// [`HostList::rr_prelude`]'s normal recording into the kept side list
    /// using the pass's own reserved ring slot (or the guides' immutable
    /// `clear_heap` when `source` is `None`).
    fn rr_prelude_first(
        &self,
        pass: &crate::rr::Prelude,
        source: Option<&crate::rr::Source>,
    ) -> Result<ID3D12CommandList, String> {
        let list7 = self.rr_prelude.get().and_then(Option::as_ref).ok_or("it has no list of its own")?;
        // SAFETY: a list in a submission twice records this once
        // ([`HostList::rr_prelude`]'s `earlier`), and a host list is
        // submitted again only after its last submission has finished, so
        // this side list and the pass's reserved ring slot have finished
        // their prior run. It
        // goes to the card right behind the lists ahead of this one, whose
        // layouts `source` was worked out from, and this list is not reset
        // before it has run.
        let recorded = unsafe {
            self.open_side(LEASE_RR_PRELUDE, list7).and_then(|()| {
                crate::cardzones::layer(list7, false, crate::rr::ZONE);
                pass.record(list7, source);
                crate::cardzones::layer_close(list7);
                list7.Close()
            })
        };
        self.closed_side(LEASE_RR_PRELUDE);
        recorded.and_then(|()| list7.cast()).map_err(|e| format!("its list did not record ({e})"))
    }

    /// Fallback neutral-guide (`CLEAR_ONLY`) recording onto a fresh one-shot
    /// command list when the kept side list failed to open or record. Uses the
    /// guides' immutable `clear_heap` and requires zero descriptor-ring slots.
    fn rr_prelude_clear_fallback(&self, pass: &crate::rr::Prelude) -> Result<ID3D12CommandList, String> {
        let device = &host().ok_or("there is no host device")?.device;
        let failed = |e: windows::core::Error| format!("clear-only fallback list did not record ({e})");
        let (lease, list) = crate::allocators::create(crate::allocators::DIRECT, device).map_err(failed)?;
        let list7: ID3D12GraphicsCommandList7 = list.cast().map_err(failed)?;
        // SAFETY: newly created open command list; `pass.record(..., None)`
        // binds only the guides' immutable `clear_heap` (zero ring slots, no
        // title target reads). Tuple field order drops `list7` before `lease`
        // once this host list completes and is reset.
        let recorded = unsafe {
            crate::cardzones::layer(&list7, false, crate::rr::ZONE);
            pass.record(&list7, None);
            crate::cardzones::layer_close(&list7);
            list7.Close()
        };
        lease.closed();
        let list = recorded.and_then(|()| list7.cast()).map_err(failed)?;
        self.hold(Box::new((list7, lease)));
        Ok(list)
    }

    /// The list's number and how often the last use of a texture it names
    /// changed since: while the key is the same, the last use noted of
    /// every texture is the one noted when the key was read.
    pub(crate) fn uses_key(&self) -> (u64, u64) {
        (self.id(), self.uses_changed.load(Ordering::Relaxed))
    }

    /// A title barrier updates its host copy's scope and leaves its subresources
    /// in `barrier.layout[1]` at submission. `terminal` is the after-side before
    /// allowing work of the layer's in this list; `written` is for cross-queue order.
    pub(crate) fn stated(
        &self,
        copy: &std::sync::Arc<crate::resource::HostTexture>,
        barrier: &crate::barriers::Texture,
        written: bool,
        terminal: bool,
    ) {
        let mut named = self.named.lock().unwrap_or_else(|e| e.into_inner());
        let n = named.entry(std::sync::Arc::as_ptr(copy) as usize).or_insert_with(|| Named::of(copy));
        {
        }
        n.write |= written;
        n.none[0] |= barrier.sync[0] == crate::barriers::SYNC_NONE;
        n.none[1] |= terminal;
        // (`entries` under `named`: its other holders take no lock of the list's.)
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        enter_layout(&mut entries, &mut n.whole_at, copy, barrier.sub, barrier.layout[1]);
    }

    /// The layer moves `copy` to another layout and back inside the list: no
    /// barrier of the title's says so, and the list need not write it, so the
    /// order with another queue's lists that read it hangs on this ([`Touch`]).
    pub(crate) fn note_bracket(&self, copy: &std::sync::Arc<crate::resource::HostTexture>) {
        let mut named = self.named.lock().unwrap_or_else(|e| e.into_inner());
        named.entry(std::sync::Arc::as_ptr(copy) as usize).or_insert_with(|| Named::of(copy)).bracket = true;
    }

    /// The list is submitted, in the title's order: its textures are in
    /// the layouts its barriers leave them in
    /// (`crate::resource::HostTexture::stated`).
    pub(super) fn layouts_submitted(&self) {
        for (copy, sub, layout) in self.entries.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            copy.stated(*sub, *layout);
        }
    }

    /// The host layout `copy` is in at this point of the list's recording:
    /// the layouts the lists submitted so far left it in
    /// ([`crate::resource::HostTexture::layouts`]) with this list's own
    /// barrier entries of it applied in order. Only a texture of one
    /// subresource (a presented frame's): `None` for any other.
    pub(crate) fn layout_now(&self, copy: &std::sync::Arc<crate::resource::HostTexture>) -> Option<u32> {
        if copy.shape() != [1, 1, 1] {
            return None;
        }
        self.layout_of_now(copy, 0)
    }

    /// The host layout subresource `subresource` (flat index) of `copy` is
    /// in at this point of the list's recording, as [`HostList::layout_now`]
    /// for a texture of any shape: `None` past its last subresource.
    pub(crate) fn layout_of_now(&self, copy: &std::sync::Arc<crate::resource::HostTexture>, subresource: u32) -> Option<u32> {
        let submitted = copy.layouts();
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let own = entries.iter().filter(|(held, ..)| std::sync::Arc::ptr_eq(held, copy)).map(|(_, sub, stated)| (*sub, *stated));
        crate::barriers::layout_after(copy.shape(), crate::barriers::LAYOUT_COMMON, submitted.into_iter().chain(own), subresource)
    }

    /// Whether the list writes `copy` so far: by a command of the title's
    /// ([`HostList::uses`]) or a barrier into or out of a layout for writes
    /// ([`HostList::stated`]).
    pub(crate) fn writes(&self, copy: &std::sync::Arc<crate::resource::HostTexture>) -> bool {
        let named = self.named.lock().unwrap_or_else(|e| e.into_inner());
        named.get(&(std::sync::Arc::as_ptr(copy) as usize)).is_some_and(|n| n.write)
    }

    /// The host layout this list's own barrier entries leave flattened
    /// subresource `subresource` of `copy` in at this point of its
    /// recording: `None` where none covers it. Unlike
    /// [`HostList::layout_of_now`] it never falls back on the layout the
    /// lists submitted so far left: the title records lists side by side, and
    /// one to be submitted ahead of this one may move the texture yet. A
    /// barrier of the layer's inside a title's list may name only this one as
    /// the layout before.
    pub(crate) fn own_layout_of(
        &self,
        copy: &std::sync::Arc<crate::resource::HostTexture>,
        subresource: u32,
    ) -> Option<u32> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let relevant = entries.iter().filter_map(|(held, sub, stated)| {
            std::sync::Arc::ptr_eq(held, copy).then_some((*sub, *stated))
        });
        crate::barriers::stated_subresource_layout(copy.shape(), relevant, subresource)
    }

    /// Sorted, deduplicated keys (`Arc::as_ptr(copy) as usize`) of the host
    /// textures this list has written (`Named::write`) or moved on
    /// subresource 0 (`entries`) up to this point of its recording. Both keep
    /// their `Arc<HostTexture>` until [`HostList::clear`], so the keys stay
    /// unique through the submission.
    ///
    /// Taken when the G-buffer's conversion is left to the submission
    /// (`crate::rr::Prelude`), so that `crate::rr::settle` leaves out the same
    /// textures for a pass that takes the found one's place, and not those
    /// used behind the evaluation.
    pub(crate) fn rr_interfered_before_now(&self) -> Vec<usize> {
        let mut keys: Vec<usize> = {
            let named = self.named.lock().unwrap_or_else(|e| e.into_inner());
            named.iter().filter_map(|(&key, n)| n.write.then_some(key)).collect()
        };
        {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            for (held, sub, stated) in entries.iter() {
                if crate::barriers::stated_subresource_layout(held.shape(), [(*sub, *stated)], 0).is_some() {
                    keys.push(std::sync::Arc::as_ptr(held) as usize);
                }
            }
        }
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    /// A texture of the layer's own (`crate::resource::HostTexture::rest`)
    /// is about to be used in this list in a way that needs legacy state
    /// `wanted`: moved there from the state the list has it in, its resting
    /// state where that holds the use. [`HostList::own_back`] brings it
    /// back before the list closes, so every list finds it resting.
    fn own_use(&self, copy: &std::sync::Arc<crate::resource::HostTexture>, wanted: u32) {
        let Some(rest) = copy.rest() else { return };
        let wanted = legal_for(copy.flags(), wanted);
        let to = if wanted & !rest == 0 { rest } else { wanted };
        let from = {
            let mut away = self.away.lock().unwrap_or_else(|e| e.into_inner());
            let at = away.iter().position(|(c, _)| std::sync::Arc::ptr_eq(c, copy));
            let from = at.map_or(rest, |at| away[at].1);
            match at {
                _ if from == to => return,
                Some(at) if to == rest => drop(away.swap_remove(at)),
                Some(at) => away[at].1 = to,
                None => {
                    away.push((copy.clone(), to));
                    self.has_away.store(true, Ordering::Relaxed);
                }
            }
            from
        };
        let barrier = transition(&copy.texture, D3D12_RESOURCE_STATES(from as i32), D3D12_RESOURCE_STATES(to as i32));
        // SAFETY: an open list and a live texture.
        unsafe { self.list.ResourceBarrier(&[barrier]) };
    }

    /// Before the close: every texture of the layer's own the list has out
    /// of its resting state goes back to it ([`HostList::own_use`]).
    fn own_back(&self) {
        if crate::perf_flags::opt_list_reuse() && !self.has_away.swap(false, Ordering::Relaxed) {
            return;
        }
        let away = std::mem::take(&mut *self.away.lock().unwrap_or_else(|e| e.into_inner()));
        let barriers: Vec<D3D12_RESOURCE_BARRIER> = away
            .iter()
            .filter_map(|(copy, state)| {
                let rest = copy.rest()?;
                Some(transition(&copy.texture, D3D12_RESOURCE_STATES(*state as i32), D3D12_RESOURCE_STATES(rest as i32)))
            })
            .collect();
        if !barriers.is_empty() {
            // SAFETY: an open list and live textures (`away`).
            unsafe { self.list.ResourceBarrier(&barriers) };
        }
    }

    /// The list's commands name the twin of a depth texture (a view of it,
    /// a copy): held until the list is reset, whatever the title releases.
    pub(crate) fn holds_twin(&self, twin: &std::sync::Arc<crate::resource::Twin>) {
        self.twins.lock().unwrap_or_else(|e| e.into_inner()).entry(std::sync::Arc::as_ptr(twin) as usize).or_insert_with(|| twin.clone());
    }

    /// Records the copy of the subresources `sub` of depth texture `depth`
    /// into its colour twin (`colour`) or of the twin's into the depth
    /// texture, the depth texture in the common layout
    /// (`crate::barriers`); the twin from its resting state and back.
    /// False, counted and said once, for a range of a depth texture with a
    /// stencil plane: its planes' twins are copied whole.
    fn twin_copy(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &std::sync::Arc<crate::resource::Twin>,
        sub: [u32; 6],
        colour: bool,
    ) -> bool {
        const UNORDERED_ACCESS: u32 = 0x8;
        const COPY_DEST: u32 = 0x400;
        const COPY_SOURCE: u32 = 0x800;
        if twin.through.is_some() && !super::plane::is_all_subresources(sub) {
            #[cfg(feature = "diagnostics")]
            crate::barriers::stats::add(crate::barriers::stats::TWINS_NOT, 1);
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    ?sub,
                    "title barriers: one takes a range of a depth texture with a stencil plane into or out of \
                     unordered access; the planes' twins are copied whole, and this one is not (said once; counted)"
                );
            });
            return false;
        }
        self.holds_twin(twin);
        if !colour {
            let mut named = self.named.lock().unwrap_or_else(|e| e.into_inner());
            named.entry(std::sync::Arc::as_ptr(depth) as usize).or_insert_with(|| Named::of(depth)).write = true;
        }
        crate::cardzones::own(self, "layer: depth textures and their twins");
        self.own_use(&twin.colour, if colour { COPY_DEST } else { COPY_SOURCE });
        record_twin_copy(&self.list, depth, twin, sub, colour);
        self.own_use(&twin.colour, UNORDERED_ACCESS);
        true
    }

    /// Behind a barrier of the title's that takes the subresources `sub`
    /// of depth texture `depth` into UNORDERED_ACCESS: its twin, which the
    /// shaders write and read from here, is given what the texture holds.
    pub(crate) fn twin_in(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &std::sync::Arc<crate::resource::Twin>,
        sub: [u32; 6],
    ) {
        if self.twin_copy(depth, twin, sub, true) {
            #[cfg(feature = "diagnostics")]
            crate::barriers::stats::add(crate::barriers::stats::TWINS_IN, 1);
        }
    }

    /// Ahead of a barrier of the title's that takes the subresources `sub`
    /// of depth texture `depth` out of UNORDERED_ACCESS: the texture is
    /// given what the shaders wrote to its twin. A depth plane's twin is
    /// drawn into the plane by a pass ([`record_plane_pass`]), outside the
    /// title's occlusion queries, the whole texture taken to
    /// DEPTH_STENCIL_WRITE for it and back; the pass leaves the list with
    /// its own state, which the next draw or dispatch replaces with the
    /// title's before it sets anything ([`HostList::pass_state_left`]).
    pub(crate) fn twin_out(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &std::sync::Arc<crate::resource::Twin>,
        sub: [u32; 6],
    ) {
        const UNORDERED_ACCESS: u32 = 0x8;
        const PIXEL_SHADER_RESOURCE: u32 = 0x80;
        if !self.twin_copy(depth, twin, sub, false) {
            return;
        }
        #[cfg(feature = "diagnostics")]
        crate::barriers::stats::add(crate::barriers::stats::TWINS_OUT, 1);
        let Some(plane) = &twin.plane else { return };
        crate::mesh_rest::leave(self);
        crate::query::outside(self, || {
            let [write, back] = crate::barriers::depth_written(depth);
            crate::barriers::record_textures(&self.list, &[write]);
            self.own_use(plane, PIXEL_SHADER_RESOURCE);
            record_plane_pass(self, &depth.texture, &plane.texture);
            self.own_use(plane, UNORDERED_ACCESS);
            crate::barriers::record_textures(&self.list, &[back]);
        });
        self.pass_state.store(true, Ordering::Relaxed);
    }

    /// Before a draw or dispatch sets anything on the list: whether the
    /// list holds the state of the pass that draws a depth plane's twin
    /// into the plane ([`HostList::twin_out`]), which the caller replaces
    /// with the title's.
    pub(crate) fn pass_state_left(&self) -> bool {
        self.pass_state.load(Ordering::Relaxed) && self.pass_state.swap(false, Ordering::Relaxed)
    }

    /// At submission: the list that runs just before this one with the
    /// fills done on the card ([`fill_late`]), if it has any. What it
    /// reads goes into `noted`.
    pub(super) fn prelude(&self, noted: &mut PreludeNotes) -> Option<ID3D12CommandList> {
        let _zone = palmline_tracy::zone!("list prelude");
        let fills = std::mem::take(&mut *self.card_fills.lock().unwrap_or_else(|e| e.into_inner()));
        noted.read.extend(fills.iter().map(|(_, _, shadow, _, _)| std::sync::Arc::as_ptr(shadow) as usize));
        if fills.is_empty() {
            return None;
        }
        let Some(list) = self.prelude.get_or_init(|| host().and_then(|h| h.prelude_list())).as_ref() else {
            fail(format_args!("no host list for a prelude"));
        };
        // SAFETY: the prelude's last submission has finished (the list's
        // has: a host list is submitted again only after that); the
        // buffers are live.
        let recorded = unsafe {
            self.open_side(LEASE_PRELUDE, list).and_then(|()| {
                crate::cardzones::layer(list, false, "layer: preludes");
                // Behind what the flights' shaders wrote to the copies,
                // into the scratch (a GPU upload heap's buffer, in the
                // common state, taken to the copy state by the copy),
                // which the list's draws then read.
                FILL_LATE[5].fetch_add(1, Ordering::Relaxed);
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    ..Default::default()
                }]);
                let mut chunks: Vec<&ID3D12Resource> = Vec::new();
                for (chunk, at, shadow, from, len) in &fills {
                    list.CopyBufferRegion(chunk, *at, &shadow.buffer, *from, *len);
                    if !chunks.iter().any(|c| c.as_raw() == chunk.as_raw()) {
                        chunks.push(chunk);
                    }
                }
                let read: Vec<D3D12_RESOURCE_BARRIER> = chunks
                    .iter()
                    .map(|c| transition(c, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_GENERIC_READ))
                    .collect();
                list.ResourceBarrier(&read);
                crate::cardzones::layer_close(list);
                list.Close()
            })
        };
        if let Err(e) = recorded {
            fail(format_args!("a host prelude did not record ({e})"));
        }
        self.closed_side(LEASE_PRELUDE);
        // The copies are held by the list's steps until it is reset.
        drop(fills);
        list.cast().ok()
    }

    /// Notes what the command about to be recorded does, as a marker
    /// command whose text the list keeps (diagnostics, with device-removed
    /// data on): the report pairs the breadcrumbs' marker commands with the
    /// texts in order and names the commands a fault stopped among.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_op(&self, what: impl FnOnce() -> String) {
        self.note(what, None);
    }

    /// As [`HostList::note_op`], for a copy that reads the host GPU range
    /// `(address, bytes)`: the report places the faulting address in it.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_read(&self, what: impl FnOnce() -> String, range: (u64, u64)) {
        self.note(what, Some(range));
    }

    #[cfg(feature = "diagnostics")]
    fn note(&self, what: impl FnOnce() -> String, range: Option<(u64, u64)>) {
        if !dred_on() {
            crate::capture::op(std::ptr::from_ref(self) as usize, what);
            return;
        }
        {
            let started = std::time::Instant::now();
            let at = self.notes.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
            if let Some((heap, _)) = self.stamps() && at < STAMPS - 1 {
                // SAFETY: an open list and our query heap.
                unsafe { self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
            }
            let what = what();
            crate::capture::op(std::ptr::from_ref(self) as usize, || what.clone());
            self.marker(what, range);
            crate::copystat::add(crate::copystat::C::NoteNs, started.elapsed().as_nanos() as u64);
        }
    }

    /// In a build without diagnostics, with device-removed data on: notes
    /// the program the title's draw or dispatch about to be recorded runs
    /// (`what`: its kind and the pipeline's name), as [`HostList::note_op`]
    /// notes the whole command in a diagnostics build. Called where that
    /// is, so the report reads the two alike; with nothing else noted, a
    /// command of the layer's own has no marker before it.
    #[cfg(not(feature = "diagnostics"))]
    pub(crate) fn note_program(&self, what: impl FnOnce() -> String) {
        if dred_on() {
            self.marker(what(), None);
        }
    }

    /// A marker command with `what` as its text, and the text kept in the
    /// order recorded: the runtime's history of a list has the marker
    /// commands and not their texts, so the k-th marker is the k-th note.
    fn marker(&self, what: String, range: Option<(u64, u64)>) {
        let text: Vec<u16> = what.encode_utf16().chain([0]).collect();
        const UNICODE: u32 = 0;
        // SAFETY: an open list; the marker is copied when recorded.
        unsafe {
            self.list.SetMarker(UNICODE, Some(text.as_ptr().cast()), 2 * text.len() as u32)
        };
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((what, range));
    }

    /// Records a title PIX `SetMarker` with UTF-16LE NUL-terminated `name`.
    /// Under `PALMLINE_D3D12_DRED`, keeps `notes` (and timestamp stamps) aligned
    /// with D3D12's `D3D12_AUTO_BREADCRUMB_OP_SETMARKER` breadcrumb history.
    pub(crate) fn pix_set_marker(&self, name: &str) {
        let notes = dred_on().then(|| self.notes.lock().unwrap_or_else(|e| e.into_inner()));
        let text = if let Some(_notes) = notes.as_ref() {
            #[cfg(feature = "diagnostics")]
            {
                let at = _notes.len() as u32;
                if let Some((heap, _)) = self.stamps() && at < STAMPS - 1 {
                    // SAFETY: an open list and our query heap.
                    unsafe { self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
                }
            }
            std::borrow::Cow::Owned(format!("pix: {name}"))
        } else {
            std::borrow::Cow::Borrowed(name)
        };
        crate::pix::with_utf16_nul(&text, |wide| {
            // SAFETY: an open host list; the runtime copies the UTF-16LE buffer on record.
            unsafe {
                self.list.SetMarker(
                    crate::pix::METADATA_UNICODE,
                    Some(wide.as_ptr().cast()),
                    (wide.len() * 2) as u32,
                );
            }
        });
        if let Some(mut notes) = notes {
            notes.push((text.into_owned(), None));
        }
    }

    /// Records a title PIX `BeginEvent` with UTF-16LE NUL-terminated `name`.
    pub(crate) fn pix_begin_event(&self, name: &str) {
        crate::pix::with_utf16_nul(name, |wide| {
            // SAFETY: an open host list; the runtime copies the UTF-16LE buffer on record.
            unsafe {
                self.list.BeginEvent(
                    crate::pix::METADATA_UNICODE,
                    Some(wide.as_ptr().cast()),
                    (wide.len() * 2) as u32,
                );
            }
        });
        self.pix_depth.fetch_add(1, Ordering::Relaxed);
    }

    /// Records a matching PIX `EndEvent` if an open PIX `BeginEvent` exists on this list.
    pub(crate) fn pix_end_event(&self) {
        if self
            .pix_depth
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |d| d.checked_sub(1))
            .is_ok()
        {
            // SAFETY: an open host list with a matching open BeginEvent on this list.
            unsafe { self.list.EndEvent() };
        }
    }

    #[cfg(test)]
    pub(crate) fn pix_depth(&self) -> u32 {
        self.pix_depth.load(Ordering::Relaxed)
    }

    /// A submission takes this host list for a title list holding `repeat`.
    pub(crate) fn mark(&self, repeat: Repeat) {
        let bits = u8::from(repeat.syncs) | (u8::from(repeat.again) << 1) | (u8::from(repeat.worked) << 2);
        self.repeat.store(bits, Ordering::Relaxed);
    }

    /// What [`HostList::mark`] was told.
    pub(super) fn repeat(&self) -> Repeat {
        let bits = self.repeat.load(Ordering::Relaxed);
        Repeat { syncs: bits & 1 != 0, again: bits & 2 != 0, worked: bits & 4 != 0 }
    }

    /// A hudless copy of the colour without the interface was recorded into the list
    /// (`crate::hudless` `before_target_draw`): its id, taken at the submission.
    pub(crate) fn mark_hudless(&self, id: u64) {
        self.hudless.store(id, Ordering::Relaxed);
    }

    /// The hudless copy the list recorded, if any.
    pub(crate) fn hudless(&self) -> u64 {
        self.hudless.load(Ordering::Relaxed)
    }

    /// As [`HostList::hudless`], taken.
    pub(crate) fn take_hudless(&self) -> u64 {
        self.hudless.swap(0, Ordering::Relaxed)
    }

    /// Marks this host list as title-owned so `Host::submit` may skip it when untouched.
    pub(crate) fn mark_title(&mut self) {
        self.title = true;
    }

    /// Whether this host list is owned by a title command list (`crate::list`).
    pub(crate) fn is_title(&self) -> bool {
        self.title
    }

    /// Notes that a buffer or global barrier was recorded on this list.
    pub(crate) fn noted_barrier(&self) {
        self.has_barrier.store(true, Ordering::Relaxed);
    }

    /// Notes that the list reads host ray-tracing structures in a
    /// traversal: a submission on the other host queue that builds or
    /// copies them is ordered against it ([`meet`]).
    pub(crate) fn note_rt_read(&self) {
        self.rt_read.store(true, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Notes that the list builds or copies host ray-tracing structures or
    /// writes the positions pool: a submission on the other host queue
    /// that reads or writes them is ordered against it ([`meet`]).
    pub(crate) fn note_rt_write(&self) {
        self.rt_write.store(true, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Whether nothing recorded since the list was opened does any work:
    /// no draw or dispatch (the first keeps its pipeline), no copy, clear,
    /// upload or resolve (they defer a step or name a texture), no barrier
    /// of a texture, no bottom-of-pipe write. State set on the list does not count.
    pub(crate) fn untouched(&self) -> bool {
        {
            let deferred = self.deferred();
            if !(deferred.copies.is_empty()
                && deferred.uploads.is_empty()
                && deferred.kept.is_empty()
                && deferred.copies_held.is_empty()
                && deferred.refresh_holds.is_empty()
                && deferred.held.is_empty()
                && deferred.textures.is_empty()
                && deferred.writes.is_empty()
                && deferred.backs.is_empty()
                && deferred.at_close.is_empty())
            {
                return false;
            }
        }
        self.named.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Whether nothing recorded since the list was opened does any work
    /// (see [`HostList::untouched`]), no buffer or global barrier or occlusion
    /// query was recorded either, and ray reconstruction has no G-buffer pass
    /// or conversion on it (which the submission takes with it): the list may
    /// be left out of its submission. Checked in [`Host::submit`] alongside
    /// `had_deferred` from [`HostList::run_deferred`] to avoid re-locking
    /// `self.deferred` after `at_close.run(false)`.
    pub(super) fn skippable_after_steps(&self) -> bool {
        !self.has_barrier.load(Ordering::Relaxed)
            && !self.queries.has_work()
            && !self.rr.has_work()
            && self.named.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Notes a pipeline the list binds.
    pub(crate) fn used_pipeline(&self, name: &str) {
        let mut pipelines = self.pipelines.lock().unwrap_or_else(|e| e.into_inner());
        if !pipelines.contains(name) {
            pipelines.insert(name.to_owned());
        }
    }

    /// The list uses the buffer object `object` (`crate::bufobj`) while a
    /// write lock on it is open: noted once per object, and counted.
    /// Whether this was the list's first such use of it.
    pub(crate) fn note_open_use(&self, object: &std::sync::Arc<crate::bufobj::Object>) -> bool {
        let mut d = self.deferred();
        if d.open_uses.iter().any(|o| std::sync::Arc::ptr_eq(o, object)) {
            return false;
        }
        d.open_uses.push(object.clone());
        self.has_open_uses.store(true, Ordering::Relaxed);
        drop(d);
        #[cfg(feature = "diagnostics")]
        crate::bufobj::used_open(object);
        true
    }

    /// Diagnostics (the repeat check): whether the list noted a use of
    /// `object` under an open write lock ([`HostList::note_open_use`]) not
    /// yet taken.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn noted_open_use(&self, object: &std::sync::Arc<crate::bufobj::Object>) -> bool {
        self.deferred().open_uses.iter().any(|o| std::sync::Arc::ptr_eq(o, object))
    }

    /// The buffer objects noted by [`HostList::note_open_use`] since the
    /// reset, taken (at the list's submission).
    pub(crate) fn take_open_uses(&self) -> Vec<std::sync::Arc<crate::bufobj::Object>> {
        if !self.has_open_uses.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let mut deferred = self.deferred();
        self.has_open_uses.store(false, Ordering::Relaxed);
        std::mem::take(&mut deferred.open_uses)
    }

    /// What the list's refreshes are at: its number and how often
    /// `refreshed` was emptied since. While the key is the same, a refresh
    /// the list asked for is in `refreshed`.
    pub(crate) fn refresh_key(&self) -> (u64, u64) {
        (self.id(), self.refresh_epoch.load(Ordering::Relaxed))
    }

    /// Diagnostics (the repeat check): whether the list asked a refresh of
    /// `len` bytes at `address` of `shadow` since `refreshed` was last
    /// emptied.
    #[cfg(any(test, feature = "diagnostics"))]
    pub(crate) fn refresh_asked(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize) -> bool {
        self.deferred().refreshed.contains(&(std::sync::Arc::as_ptr(shadow) as usize, address, len))
    }

    /// Holds host copy `shadow` (one whose card buffer is the layer's,
    /// `crate::shadow::Shadow::only_held`) until the list is reset, once
    /// however often it is asked: the copy holds its buffer, and the
    /// submission's plan counts it as read by the list. Whether this was
    /// the list's first hold of it. A copy asked again while it is in its
    /// set of `held_lately` takes no lock (a table's entries ask once per
    /// list and view, `crate::draw`'s `Seen`; root views, vertex buffers
    /// and the heap pass ask at their every use).
    pub(crate) fn hold_copy(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>) -> bool {
        let copy = std::sync::Arc::as_ptr(shadow) as usize;
        let lately = &self.held_lately[held_lately_set(copy)];
        let first = if lately.contains(copy) {
            false
        } else {
            let mut deferred = self.deferred();
            // Only recording holds may populate held_lately. A replay pointer
            // there could outlive its Arc and mask a later allocation.
            let replay = deferred.rebound_from.is_some();
            if replay && deferred.copies_held.contains_key(&copy) {
                return false;
            }
            let holds = if replay { &mut deferred.refresh_holds } else { &mut deferred.copies_held };
            let first = match holds.entry(copy) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(shadow.clone());
                    true
                }
                std::collections::hash_map::Entry::Occupied(_) => false,
            };
            if !replay {
                lately.remember(copy);
            }
            first
        };
        #[cfg(feature = "diagnostics")]
        {
            use crate::descriptor::host::drawstat;
            drawstat::add(if first { drawstat::COPIES_HELD } else { drawstat::COPIES_HELD_AGAIN }, 1);
        }
        first
    }

    /// Diagnostics (the repeat check): whether the list holds `shadow`.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn holds_copy(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>) -> bool {
        let deferred = self.deferred();
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        deferred.copies_held.contains_key(&key) || deferred.refresh_holds.contains_key(&key)
    }

    /// Keeps `object` alive until the list is reset.
    pub(crate) fn keep(&self, object: &impl Interface) {
        let mut deferred = self.deferred();
        // Once per list: a pipeline and its root signature are named at
        // every change of pipeline, and one hold keeps them.
        if deferred.kept_ids.insert(object.as_raw() as usize)
            && let Ok(object) = object.cast::<windows::core::IUnknown>()
        {
            deferred.kept.push(object);
        }
    }

    /// Keeps `pso` and `root` alive until the list is reset under one lock on
    /// `deferred`, and reports whether `pso` is being bound on this list for
    /// the first time since reset.
    ///
    /// First-bind tracking uses `Deferred::bound_pipelines` rather than
    /// `kept_ids` so an earlier `keep(&pso)` cannot suppress
    /// [`HostList::used_pipeline`], while keeping `pso` alive guarantees its
    /// pointer cannot be reused by a different pipeline before reset.
    pub(crate) fn keep_pipeline(&self, pso: &impl Interface, root: &impl Interface) -> bool {
        let pso_id = pso.as_raw() as usize;
        let root_id = root.as_raw() as usize;
        let mut deferred = self.deferred();
        if deferred.kept_ids.insert(pso_id)
            && let Ok(object) = pso.cast::<windows::core::IUnknown>()
        {
            deferred.kept.push(object);
        }
        if deferred.kept_ids.insert(root_id)
            && let Ok(object) = root.cast::<windows::core::IUnknown>()
        {
            deferred.kept.push(object);
        }
        deferred.bound_pipelines.insert(pso_id)
    }

    #[cfg(test)]
    pub(crate) fn kept_for_test(&self, object: &impl Interface) -> bool {
        self.deferred().kept_ids.contains(&(object.as_raw() as usize))
    }

    /// Whether this is the list's first sight of `id` since its reset: the
    /// address of a thing alive that the list then holds as one
    /// ([`HostList::hold`]), among the objects' own ([`HostList::keep`]).
    pub(crate) fn first(&self, id: usize) -> bool {
        self.deferred().kept_ids.insert(id)
    }

    /// Record the heap generation even on lists that skip the frame sweep.
    pub(crate) fn hold_buffers(&self, read: crate::descriptor::host::BufferRead) {
        self.deferred().buffer_reads.push(read);
    }

    /// The GPU-owned copies visible to cross-queue planning in this execution.
    #[cfg(test)]
    pub(crate) fn held_copies_for_test(&self) -> super::reuse::FastSet<usize> {
        super::flights::Touch::of(&[self], None, &PreludeNotes::default(), 0).held
    }

    /// Enqueue before planning: the plan keys steps by address and must
    /// already see these reads for cross-queue ordering and write watches.
    pub(super) fn refresh_rebound(&self, fresh: &mut crate::descriptor::host::Refreshes) {
        {
            let mut deferred = self.deferred();
            // The closed list may run again without a reset. Replace only
            // the previous submission's appended refreshes, never the
            // recording's steps. Synchronous execute waits under submitted.
            // Late submissions own their detached lists through landing, so
            // even lazy FlightTouch sees the holds for the right execution.
            let Deferred { copies, refreshed, buffer_reads, rebound_from, refresh_holds, .. } = &mut *deferred;
            if let Some(from) = rebound_from.take() {
                refresh_holds.clear();
                for step in copies.drain(from..) {
                    if let Step::Refresh(shadow, address, len, _) = step {
                        refreshed.remove(&(std::sync::Arc::as_ptr(&shadow) as usize, address, len));
                    }
                }
            }
            for read in buffer_reads {
                read.refreshes(fresh);
            }
            if !fresh.is_empty() {
                *rebound_from = Some(copies.len());
            }
        }
        // Shadow::refresh takes deferred again and deduplicates identical
        // reads, including a swap also reported by this submission.
        for (shadow, address, len) in fresh.drain(..) {
            shadow.refresh(self, address, len, Ask::sized(crate::askwhy::Who::HeapViews, len));
        }
    }

    /// Keeps `thing` until the list is reset (after it has run, or without
    /// running).
    pub(crate) fn hold(&self, thing: Box<dyn std::any::Any + Send>) {
        self.deferred().held.push(thing);
    }

    /// The title's occlusion queries on the list (`crate::query`).
    pub(crate) fn queries(&self) -> &crate::query::OnList {
        &self.queries
    }

    /// The list's number since its last reset ([`HostList::id`]).
    pub(crate) fn id(&self) -> u64 {
        self.id.load(Ordering::Relaxed)
    }

    /// What `crate::barriers` keeps of the list's draws and barrier calls.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn barrier_marks(&self) -> std::sync::MutexGuard<'_, crate::barriers::Marks> {
        self.barrier_marks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether this is the first time since the reset that the list asks
    /// about `key` (a texture to bring up to date).
    pub(crate) fn first_use(&self, key: usize) -> bool {
        self.deferred().textures.insert(key)
    }
}

#[cfg(test)]
mod held_lately_tests {
    use super::{HeldSet, held_lately_set, no_held_lately};

    #[test]
    fn two_copies_of_one_set_both_stay_and_a_third_replaces_the_older() {
        let set = HeldSet::default();
        assert!(!set.contains(0x1000));
        set.remember(0x1000);
        set.remember(0x2000);
        assert!(set.contains(0x1000) && set.contains(0x2000));
        set.remember(0x3000);
        assert!(set.contains(0x3000) && set.contains(0x1000), "the newest and the one before it");
        assert!(!set.contains(0x2000));
        set.clear();
        assert!(!set.contains(0x3000) && !set.contains(0x1000));
    }

    #[test]
    fn copies_spread_over_every_set() {
        let lately = no_held_lately();
        let mut seen = [false; 64];
        for i in 0..4096usize {
            seen[held_lately_set(0x7ff0_0000_0000 + i * 64)] = true;
        }
        assert!(seen.iter().all(|&s| s));
        assert_eq!(lately.len(), 64);
    }
}
