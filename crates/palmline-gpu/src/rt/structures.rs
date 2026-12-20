//! The layer's record of each host structure ([`Structure`], [`MAP`], by
//! its name): putting and ending records, the compacted sizes they give,
//! and the top level a structure view names.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::HostList;
use crate::sparse::Span;

use super::{
    C, C_ENDED_UNLEASED, C_ENDED_WITH_MEMORY, C_FREED, C_FREED_OTHER, C_POST_GIVEN,
    C_PREBUILD_ZERO, C_REFUSED, P_BOUND_EMPTY, P_BOUND_HOST, P_DROPPED, count, made,
};
#[cfg(feature = "diagnostics")]
use super::hits::{BOUND_TOPS, ENDED, MADE, TOPS, with};
use super::live::{BOTTOMS, Holds, bottom, keep_holds, keep_span};
use super::hold::{fill_on, held, mark_held};
use super::misses::misses_for;
use super::pool::Range;
use super::slabs::Lease;
use super::blocks::in_structure_memory;
use super::views::{drop_unbuilt, dropped_unbuilt, heap_slots};

/// Why a structure gets no host structure. Those [`header`] and [`describe`] find (a format, a
/// stride, procedural, the layout, a description that cannot be read) are of the description
/// alone, and the prebuild answers 0 for them; the others only a build's buffers show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    VertexFormat,
    IndexFormat,
    /// A stride that is not a multiple of the vertex format's component (the description), or
    /// a buffer's host address that is not on its element's size (the build).
    Alignment,
    /// A vertex, index or instance buffer with no host copy.
    NoCopy,
    Procedural,
    /// Descriptions through an array of pointers.
    Layout,
    /// A description that cannot be read.
    Unreadable,
    /// Vertex format 16 whose header (the 32 bytes before the vertex buffer) is not readable
    /// title memory.
    Header,
}

impl Refusal {
    pub(super) const ALL: [Refusal; 8] = [
        Refusal::VertexFormat,
        Refusal::IndexFormat,
        Refusal::Alignment,
        Refusal::NoCopy,
        Refusal::Procedural,
        Refusal::Layout,
        Refusal::Unreadable,
        Refusal::Header,
    ];

    #[cfg(feature = "diagnostics")]
    pub(super) fn name(self) -> &'static str {
        match self {
            Refusal::VertexFormat => "vertex format",
            Refusal::IndexFormat => "index format",
            Refusal::Alignment => "alignment",
            Refusal::NoCopy => "no host copy",
            Refusal::Procedural => "procedural",
            Refusal::Layout => "array of pointers",
            Refusal::Unreadable => "unreadable",
            Refusal::Header => "format 16 header",
        }
    }

    pub(super) fn index(self) -> usize {
        Refusal::ALL.iter().position(|r| *r == self).unwrap_or(0)
    }

    /// A build refused.
    pub(super) fn count(self) {
        C[C_REFUSED + self.index()].fetch_add(1, Ordering::Relaxed);
    }

    /// A prebuild answered 0.
    pub(super) fn zero(self) {
        C[C_PREBUILD_ZERO + self.index()].fetch_add(1, Ordering::Relaxed);
    }
}

// ---- the map ----

/// The layer's record of a host structure, by its name in [`MAP`].
pub(super) struct Structure {
    /// The buffer it lies in: the [`Block`] of the title's structure memory its name lies in, or
    /// its [`Slab`]'s ([`lease`](Structure::lease)).
    pub(super) resource: ID3D12Resource,
    /// Its card address: its name for one the title allocates, its range's for a prebuilt one.
    pub(super) gpu: u64,
    /// The host's size of it.
    pub(super) size: u64,
    /// Its range of a [`Slab`]: a prebuilt structure's (made by a rehydrate). `None`: one the
    /// title allocates.
    pub(super) lease: Option<Arc<Lease>>,
    /// One the title allocates in a reserved [`Block`]: the span of its bytes ([`placed`]), held
    /// by the record, the top levels built over it ([`Holds`]) and every list and heap slot that
    /// names it. `None` in a slab or a block made whole.
    pub(super) span: Option<Arc<Span>>,
    pub(super) top: bool,
    /// Built with `ALLOW_UPDATE`.
    pub(super) updatable: bool,
    /// The build flags of its full build, without `PERFORM_UPDATE`: an update in place must
    /// give the same ones ([`update_compatible`](super::record::update_compatible)).
    pub(super) build_flags: u32,
    /// What its full build's geometries or instances were, summed up by
    /// [`geom_signature`](super::record::geom_signature): an update in place must match it.
    pub(super) geom_sig: u64,
    /// A top level: the bottom levels alive when it was built (what its instances may name).
    pub(super) holds: Option<Arc<Holds>>,
    /// A bottom level's copy of its positions, a top level's instance
    /// array (none for a bottom level whose copy was refused, or with no triangles).
    pub(super) range: Option<Arc<Range>>,
    /// A top level: the copies of the bottom levels alive when it was built.
    pub(super) ranges: Option<Arc<Vec<Arc<Range>>>>,
    /// Built with `ALLOW_COMPACTION` (a clone keeps the flag; a compacted structure is not
    /// compacted again).
    pub(super) compactable: bool,
    /// Where the card (the CPU for one kept whole, [`kept_whole`]) writes the compacted size of
    /// the full build it stands on (a [`PostBuild`] and its qword), kept through its updates:
    /// the size the title is given (only a full build asks) and sizes a compaction copy's
    /// destination from.
    pub(super) compacted: Option<(Arc<PostBuild>, u32)>,
    /// An updated structure: where the card (or the CPU) writes its newest update's compacted
    /// size.
    pub(super) updated: Option<(Arc<PostBuild>, u32)>,
    /// A bottom level built with `ALLOW_UPDATE`: its packed index buffers as its full build
    /// decoded them, which its updates take ([`Kept`]). A copy keeps its source's.
    pub(super) indices: Option<Arc<Kept>>,
    /// A top level: the list that recorded this version and whether it has been submitted, and
    /// the earlier versions a trace on another list may still bind ([`Versions`]). Set by
    /// [`put_on`]; a record is made with the default.
    pub(super) versions: Versions,
}

// ---- which version of a top level a trace may see ----
//
// A trace recorded on a list binds the top level at its address. Only what that list recorded
// before, and what lists submitted before it recorded, is ordered before the trace: a build or
// copy recorded on another list not submitted yet may run after the trace, or never (a list
// reset without a submission). For a first build, or a copy into a new range, the trace would
// walk memory nothing has built: garbage hits, page faults, the device removed. So a trace binds
// the newest version its own list recorded or that has been submitted, and with none, the top
// level counts as not built yet ([`structure`]).

/// The host list that recorded a version of a top level, and whether that list has been
/// submitted since (its submission-time steps raise the flag).
#[derive(Clone)]
pub(super) struct Recorded {
    list: u64,
    submitted: Arc<AtomicBool>,
}

impl Recorded {
    /// A version recorded on `l` now: submitted when `l` is.
    fn on(l: &HostList) -> Recorded {
        let submitted = Arc::new(AtomicBool::new(false));
        let mark = submitted.clone();
        l.defer_host(move || mark.store(true, Ordering::Release));
        Recorded { list: l.id(), submitted }
    }

    fn submitted(&self) -> bool {
        self.submitted.load(Ordering::Acquire)
    }

    /// Whether a command recorded on the list `list` now may see the version.
    fn visible_to(&self, list: u64) -> bool {
        self.list == list || self.submitted()
    }
}

/// What a trace binds of an earlier version of a top level, held as that version held it.
#[derive(Clone)]
pub(super) struct Earlier {
    recorded: Recorded,
    resource: ID3D12Resource,
    gpu: u64,
    lease: Option<Arc<Lease>>,
    span: Option<Arc<Span>>,
    holds: Option<Arc<Holds>>,
    range: Option<Arc<Range>>,
    ranges: Option<Arc<Vec<Arc<Range>>>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Earlier {}

/// A top level's [`Recorded`] and its earlier versions, oldest first, from the newest one
/// submitted when this one was put (none needs an older one: a submitted version is visible to
/// every list). Empty for a bottom level and with `PALMLINE_RT_LIST_VISIBILITY=0`: every trace
/// binds the newest version.
#[derive(Clone, Default)]
pub(super) struct Versions {
    recorded: Option<Recorded>,
    earlier: Vec<Earlier>,
}

impl Versions {
    /// The versions of a new version of a top level recorded on `l`, put over `old`.
    fn over(l: &HostList, old: Option<&Structure>) -> Versions {
        let mut earlier = Vec::new();
        if let Some(old) = old.filter(|s| s.top) {
            earlier = old.versions.earlier.clone();
            if let Some(recorded) = &old.versions.recorded {
                earlier.push(Earlier {
                    recorded: recorded.clone(),
                    resource: old.resource.clone(),
                    gpu: old.gpu,
                    lease: old.lease.clone(),
                    span: old.span.clone(),
                    holds: old.holds.clone(),
                    range: old.range.clone(),
                    ranges: old.ranges.clone(),
                });
            }
            from_newest_submitted(&mut earlier, |e| e.recorded.submitted());
        }
        Versions { recorded: Some(Recorded::on(l)), earlier }
    }

    /// The version a command recorded on `list` now may see: `Some(None)` the current one,
    /// `Some(Some(i))` `earlier[i]`, `None` none yet. A record without a [`Recorded`] (the
    /// switch off, or put before it) is the current one.
    fn visible(&self, list: u64) -> Option<Option<usize>> {
        match &self.recorded {
            None => Some(None),
            Some(current) => visible_version(list, current, &self.earlier, |e| &e.recorded),
        }
    }
}

/// Drops what lies before the newest entry of `versions` (oldest first) that is submitted.
fn from_newest_submitted<T>(versions: &mut Vec<T>, submitted: impl Fn(&T) -> bool) {
    if let Some(newest) = versions.iter().rposition(submitted) {
        versions.drain(..newest);
    }
}

/// The version a command recorded on `list` now may see of a top level whose current version is
/// `current`, its earlier ones `earlier` (oldest first): `Some(None)` the current one,
/// `Some(Some(i))` `earlier[i]` (the newest it may see), `None` none.
fn visible_version<T>(list: u64, current: &Recorded, earlier: &[T], recorded: impl Fn(&T) -> &Recorded) -> Option<Option<usize>> {
    if current.visible_to(list) {
        return Some(None);
    }
    earlier.iter().rposition(|e| recorded(e).visible_to(list)).map(Some)
}

/// `PALMLINE_RT_LIST_VISIBILITY` (on unless `0` or `off`): a trace binds only a version of its
/// top level its own list recorded or that has been submitted ([`Versions`]). Off, the newest
/// version is bound whatever list recorded it, as before. Read once.
fn list_visibility() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::cardmem::on_unless_off("PALMLINE_RT_LIST_VISIBILITY");
        if !on {
            tracing::info!(
                "host ray tracing: a trace binds the newest build of its top level whatever list recorded it \
                 (PALMLINE_RT_LIST_VISIBILITY=0)"
            );
        }
        on
    })
}

/// Traces bound to an earlier version of their top level (the current one on a list not
/// submitted yet), and traces that found no version they may see ([`structure`]): for the report.
pub(super) static EARLIER_BOUND: AtomicU64 = AtomicU64::new(0);
pub(super) static UNSEEN: AtomicU64 = AtomicU64::new(0);

/// A bottom level's packed index buffers decoded at its full build, kept for its updates: an
/// update's indices are its build's (D3D12 lets an update change positions, transforms and
/// instances only; Vulkan, which vkd3d builds through, requires the same index values), so an
/// update reads these instead of decoding the same indices again every time.
pub(super) struct Kept<R = ID3D12Resource> {
    pub(super) resource: R,
    /// Each decoded geometry: (geometry, card address of its indices, triangles, corner swap).
    pub(super) at: Vec<(usize, u64, u32, bool)>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Kept {}
// SAFETY: as above.
unsafe impl Sync for Kept {}

impl Kept {
    /// Whether these are the indices `decodes` would make: the same geometries, triangle
    /// counts and corner swaps (the indices themselves are the title's promise for an update).
    pub(super) fn takes(&self, decodes: &[(usize, (u64, u64), u32, bool, u32)]) -> bool {
        same_decodes(&self.at, decodes)
    }
}

/// [`Kept::takes`] of kept indices `at`.
pub(crate) fn same_decodes(at: &[(usize, u64, u32, bool)], decodes: &[(usize, (u64, u64), u32, bool, u32)]) -> bool {
    at.len() == decodes.len() && at.iter().zip(decodes).all(|(k, d)| k.0 == d.0 && k.2 == d.2 && k.3 == d.3)
}

impl Structure {
    /// The qword of `slot` as the card wrote it (the CPU, for one kept whole: [`kept_whole`]);
    /// 0 until then (volatile: the card writes it behind the CPU's back).
    fn qword(slot: &(Arc<PostBuild>, u32)) -> u64 {
        // SAFETY: the mapping of a buffer of at least `slot + 1` qwords, alive while `post` is;
        // the card, or the CPU before the structure is put, writes it whole.
        unsafe { std::ptr::read_volatile(slot.0.data.cast::<u64>().add(slot.1 as usize)) }
    }

    /// The size a compaction copy recorded now compacts it to, if the card has written it: not
    /// 0 and no more than the structure. The copy reads the structure as its newest update left
    /// it: that update's compacted size once the card has run the update, else its full
    /// build's. The title compacts two fills after the build and updates the structure every
    /// fill in between, so the copy is recorded before the card has run the last update; the
    /// build's size is written whenever the title has read it (its readback is that qword, put
    /// into title memory after the list that wrote it has run, [`size_copied`]). D3D12 keeps an
    /// update's bytes ("the memory requirement for the output acceleration structure is the
    /// same as in the input") and does not say an update keeps the compacted size; the title
    /// takes it to, sizing the copy's destination from the build's. An update's size, written,
    /// that is larger than that range refuses the copy, counted ([`placed`]); one the card
    /// writes after the copy's recording is not seen here, and the card's copy takes that size:
    /// whether updates change it at all is counted ([`Structure::resized`]). Not read for one
    /// kept whole ([`kept_whole`]): its compaction copy is a clone.
    pub(super) fn compacted_size(&self) -> Option<u64> {
        let n = [&self.updated, &self.compacted].into_iter().flatten().map(Self::qword).find(|&n| n != 0)?;
        (n <= self.size).then_some(n)
    }

    /// Its newest update's compacted size, written, is not its full build's.
    pub(super) fn resized(&self) -> bool {
        let written = |slot: &Option<(Arc<PostBuild>, u32)>| slot.as_ref().map(Self::qword).filter(|&n| n != 0);
        matches!((written(&self.updated), written(&self.compacted)), (Some(update), Some(build)) if update != build)
    }
}

/// A layer buffer the host builds of one call write their compacted sizes into
/// (D3D12 post-build information), a qword a structure built with `ALLOW_COMPACTION`: mapped,
/// zero until the card has written it (or the CPU, for one kept whole: [`kept_whole`]). Held
/// by the structures whose sizes it has (read at a compaction copy) and by the list that
/// writes it.
pub(super) struct PostBuild {
    pub(super) resource: ID3D12Resource,
    pub(super) data: *mut u8,
}

// SAFETY: D3D12 objects are free-threaded; `data` is a persistent mapping, read volatile: the
// CPU zeroes it before it is shared ([`post_build`]), the card writes the qwords it is asked
// for, and the CPU a qword under the map's lock before its structure is put ([`record_jobs`]).
unsafe impl Send for PostBuild {}

// SAFETY: as above.
unsafe impl Sync for PostBuild {}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Structure {}

/// The host structures by name, in address order: a card address in a [`Block`] for one the
/// title allocates, a title address of streamed memory for a prebuilt one (the two never meet:
/// [`structure_buffer`]). A range of streamed memory taken back finds the prebuilt structures
/// named in it ([`released`]); a block released, the structures in it ([`freed`]).
static MAP: std::sync::RwLock<Option<BTreeMap<u64, Structure>>> = std::sync::RwLock::new(None);

/// The last answer of each post-build slot of the title's staging buffer (its
/// address): the layer buffer holding the compacted size and where in its mapping. The title
/// numbers the slots from 0 in every build call, so at most its per-call limit of them exist.
pub(super) static SLOTS: Mutex<BTreeMap<u64, (Arc<PostBuild>, usize)>> = Mutex::new(BTreeMap::new());

/// The title copies `len` bytes from `from` to `to` on `l` (its `CopyBufferRegion`). True if
/// `from` is a post-build slot the host answered ([`give_sizes`]): the title's copy of a
/// compacted size into the entry's readback buffer, which its CPU reads through `Map`
/// (`tex_readback_first_qword_q`). The host's size is stored at `to` when this list has run, in
/// place of the copy (the slot's bytes in title memory are not the answer when the copy is
/// recorded).
pub(crate) fn size_copied(l: &HostList, to: usize, from: usize, len: u64) -> bool {
    if len != 8 {
        return false;
    }
    let Some((post, at)) = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get(&(from as u64)).cloned() else {
        return false;
    };
    l.defer_write(to as *mut u8, crate::queue::Written::Mapped(at), 8);
    l.hold(Box::new(post));
    C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
    true
}

pub(super) fn map() -> std::sync::RwLockWriteGuard<'static, Option<BTreeMap<u64, Structure>>> {
    MAP.write().unwrap_or_else(|e| e.into_inner())
}

#[inline]
pub(super) fn map_read() -> std::sync::RwLockReadGuard<'static, Option<BTreeMap<u64, Structure>>> {
    MAP.read().unwrap_or_else(|e| e.into_inner())
}

/// Maps `s` at `at`.
pub(super) fn put(m: &mut BTreeMap<u64, Structure>, at: u64, s: Structure) {
    let new = bottom(&s);
    #[cfg(feature = "diagnostics")]
    with(&ENDED, |e| e.remove(&at));
    let old = m.insert(at, s);
    if new != old.as_ref().and_then(bottom) {
        BOTTOMS.fetch_add(1, Ordering::Relaxed);
    }
}

/// [`put`] of a structure whose build or copy is recorded on `l`: a top level it takes the
/// place of keeps what it held, its bottom levels and its bytes' span, until `l` has run
/// ([`keep_until_run`]), and a top level records which list it is on and the earlier versions
/// a trace on another list may still bind ([`Versions`]).
pub(super) fn put_on(l: &HostList, m: &mut BTreeMap<u64, Structure>, at: u64, mut s: Structure) {
    if s.top && list_visibility() {
        s.versions = Versions::over(l, m.get(&at));
    }
    if s.top
        && let Some(old) = m.get(&at).filter(|old| old.top)
    {
        let holds = unless_same(&old.holds, &s.holds);
        let span = unless_same(&old.span, &s.span);
        if holds.is_some() || span.is_some() {
            keep_until_run(l, (holds, span));
        }
    }
    put(m, at, s);
}

/// `old`, unless it is `new` itself (the same `Arc`).
pub(super) fn unless_same<T>(old: &Option<Arc<T>>, new: &Option<Arc<T>>) -> Option<Arc<T>> {
    old.clone().filter(|o| !new.as_ref().is_some_and(|n| Arc::ptr_eq(o, n)))
}

/// Keeps `kept`, what a top level held before a build or copy over it recorded on `l`, until
/// `l`'s submission and every submission before it have finished. A list that names the top
/// level after the new record keeps what the new one holds; run before `l`, it still traces
/// the bytes of before, whose instances name the bottom levels of before. Let go at the
/// record, those could lose their memory under that list (their slab ranges another
/// structure's, their chunks unmapped): a page fault on the card, and the device removed.
pub(super) fn keep_until_run<T: Clone + Send + 'static>(l: &HostList, kept: T) {
    l.defer_host(move || crate::host::retire(kept.clone()));
}

/// Takes the structure mapped at `at` out.
pub(super) fn gone(m: &mut BTreeMap<u64, Structure>, at: u64) -> Option<Structure> {
    let old = m.remove(&at);
    if old.as_ref().is_some_and(|s| !s.top) {
        BOTTOMS.fetch_add(1, Ordering::Relaxed);
    }
    old
}

/// The record at `at` ends, as the title gives the memory there back (counted: a structure
/// was there, or none was).
pub(super) fn end_at(at: u64) {
    let gone = map().as_mut().and_then(|m| gone(m, at));
    C[if gone.is_some() { C_FREED } else { C_FREED_OTHER }].fetch_add(1, Ordering::Relaxed);
    ended(at, gone);
}

/// The structure at `at`, taken out of the map, ends: the heap slots that show it stop, and the
/// diagnostics' records of it. Dropped here, with no lock of this module held: its buffer, and
/// its range of a [`Slab`], live on while a top level or a list holds them.
pub(super) fn ended(at: u64, gone: Option<Structure>) {
    // The heap slots that show it keep it until the title writes them again.
    if let Some(old) = heap_slots().as_mut().and_then(|s| s.built.remove(&at)) {
        crate::host::retire(old);
    }
    #[cfg(feature = "diagnostics")]
    {
        with(&MADE, |m| m.remove(&at));
        with(&TOPS, |m| m.remove(&at));
    }
    drop(gone);
}

/// The streaming allocator takes back `[at, at + len)` of its arena (`crate::pager`, a block or
/// a small page's slots, beside `crate::pieces::released`): the structures named in it end, as
/// [`freed`] ends one. On the console a prebuilt structure is bytes of its resource's memory
/// and goes with it; the title frees none. A structure the title
/// allocates is named by a card address, which never lies in streamed memory's range
/// ([`structure_buffer`]), so only prebuilt ones are found here (any other is counted).
///
/// Called under the title's pager lock and the allocator's, from a title thread: this module's
/// locks are taken one at a time here ([`MAP`], then [`HEAP_SLOTS`], the diagnostics' maps, and
/// [`SLABS`] and the positions' pool as the structures drop), and no lock of this module is held
/// where the pager's are taken.
pub(crate) fn released(at: usize, len: usize) {
    if made().is_none() || len == 0 {
        return;
    }
    let (from, to) = (at as u64, at as u64 + len as u64);
    let ended_here: Vec<(u64, Structure)> = {
        let mut m = map();
        let Some(m) = m.as_mut() else { return };
        let names: Vec<u64> = m.range(from..to).map(|(&a, _)| a).collect();
        names.into_iter().filter_map(|a| gone(m, a).map(|s| (a, s))).collect()
    };
    for (name, s) in ended_here {
        C[C_ENDED_WITH_MEMORY].fetch_add(1, Ordering::Relaxed);
        if s.lease.is_none() {
            C[C_ENDED_UNLEASED].fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        with(&ENDED, |e| e.insert(name, ()));
        ended(name, Some(s));
    }
}

/// The host GPU address of the top level a structure view names, for a translated query
/// (`draw.rs`): the host structure mapped at `title`, else our empty one; kept alive with
/// what it holds until `list` is reset. `None` before [`Ready`] is made, and while the
/// frames that trace are held back ([`held`]): the dispatch is dropped (with
/// `PALMLINE_RT_HOLD_FILL`, the empty top level, and the dispatch fills its outputs with
/// fallbacks instead of running: `super::hold::take_fill`). Counted for the program `hash` (as logs name it), whose structure view `view`
/// (its slot: `sites::view_slot` for a program of the table, the `k` a replacement's
/// declaration gives otherwise) this is.
///
/// Beside it, from the same look-up, the address of that top level's instance array
/// ([`SLOT_INSTANCES`]): for the empty top level, or one with no instances, the pool's start
/// (a top level with no instances has no hit, so it is not read).
pub(crate) fn structure(list: &HostList, title: Option<u64>, hash: &str, view: u32) -> Option<(u64, u64)> {
    #[cfg(feature = "diagnostics")]
    if let (Some(t), Some(k)) = (title, u64::from_str_radix(hash, 16).ok().and_then(palmline_shader::emit::sites::program)) {
        with(&BOUND_TOPS, |m| m.insert((k, view), t));
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = view;
    let ready = made();
    let Some(ready) = ready else {
        if let Some(m) = misses_for(hash) {
            if held() {
                count(hash, P_DROPPED);
                if !fill_on() {
                    return None;
                }
                // (held: the bind goes on over the empty top level, the dispatch fills its
                // outputs instead of running, `hold::take_fill`)
                mark_held(hash);
            }
            // (switched off: nothing is built, so every view gets the empty one)
            list.keep(&m.empty.top);
            list.keep(&m.pool);
            if !super::hold::hold_marked() {
                count(hash, P_BOUND_EMPTY);
            }
            // SAFETY: live buffers.
            return Some(unsafe { (m.empty.top.GetGPUVirtualAddress(), m.pool.GetGPUVirtualAddress()) });
        }
        count(hash, P_DROPPED);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "host ray tracing: a program translated with ray queries is dispatched before the host side is ready \
                 (no builder call yet, the builder not hooked, or the tier refused): its dispatches are dropped until it is"
            );
        });
        return None;
    };
    if held() {
        count(hash, P_DROPPED);
        if !fill_on() {
            return None;
        }
        // (held: the bind goes on over the empty top level, the dispatch fills its outputs
        // instead of running, `hold::take_fill`)
        mark_held(hash);
        list.keep(&ready.empty.top);
        return Some((ready.empty_gpu, ready.copies.gpu));
    }
    list.note_rt_read();
    let pool = ready.copies.gpu;
    let map = map_read();
    let mapped = title.and_then(|title| map.as_ref()?.get(&title)).filter(|s| s.top);
    // The version of it this list may see: its own, or one submitted ([`Versions`]).
    let version = mapped.map(|s| (s, s.versions.visible(list.id())));
    // What the current version holds stays held either way: an in-place rebuild shares its
    // address, and its list, submitted after this one was recorded, may still run first.
    let keep_current = |s: &Structure| {
        list.keep(&s.resource);
        keep_span(list, &s.span);
        if let Some(holds) = &s.holds {
            keep_holds(list, holds);
        }
        if let Some(r) = &s.ranges {
            list.hold(Box::new(r.clone()));
        }
    };
    match version {
        Some((s, Some(None))) => {
            keep_current(s);
            let array = match &s.range {
                Some(r) => {
                    list.hold(Box::new(r.clone()));
                    pool + r.at
                }
                None => pool,
            };
            count(hash, P_BOUND_HOST);
            return Some((s.gpu, array));
        }
        Some((s, Some(Some(i)))) => {
            keep_current(s);
            let e = &s.versions.earlier[i];
            list.keep(&e.resource);
            keep_span(list, &e.span);
            if let Some(lease) = &e.lease {
                list.hold(Box::new(lease.clone()));
            }
            if let Some(holds) = &e.holds {
                keep_holds(list, holds);
            }
            if let Some(r) = &e.ranges {
                list.hold(Box::new(r.clone()));
            }
            let array = match &e.range {
                Some(r) => {
                    list.hold(Box::new(r.clone()));
                    pool + r.at
                }
                None => pool,
            };
            EARLIER_BOUND.fetch_add(1, Ordering::Relaxed);
            count(hash, P_BOUND_HOST);
            return Some((e.gpu, array));
        }
        _ => {}
    }
    // Every version mapped is on lists not submitted yet: as a top level not built yet.
    let unseen = version.is_some();
    drop(map);
    if unseen {
        UNSEEN.fetch_add(1, Ordering::Relaxed);
    }
    // A top level in the title's structure memory whose first build has not been recorded yet:
    // the dispatch is dropped until it has been, instead of tracing our empty top level. With a
    // warm driver cache the title's first builds are recorded before the first dispatches that
    // trace them. With a cold one (the driver making pipelines as they are first used) they are
    // recorded seconds later, and a program that traced the empty top level there never ended:
    // 3592426e3e9142d8 (Primary_GatherVBuffer_WithFar) in the first world frames after a driver
    // cache rebuild, device removed with 0x887A0006. A view of an address outside that memory
    // still gets the empty one. Only with ray tracing on: with it off (above) the empty top
    // level is the designed answer for every view, a translation whose rays all miss, and
    // dropping those dispatches would leave their outputs unwritten.
    if drop_unbuilt()
        && let Some(t) = title.filter(|&t| t != 0 && in_structure_memory(t))
    {
        count(hash, P_DROPPED);
        let why = if unseen {
            "a top level in the title's structure memory built only on lists not submitted yet"
        } else {
            "a top level in the title's structure memory not built yet"
        };
        dropped_unbuilt(hash, t, why);
        return None;
    }
    list.keep(&ready.empty.top);
    count(hash, P_BOUND_EMPTY);
    Some((ready.empty_gpu, pool))
}

#[cfg(test)]
mod visibility_tests {
    use super::{Recorded, from_newest_submitted, visible_version};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn recorded(list: u64, submitted: bool) -> Recorded {
        Recorded { list, submitted: Arc::new(AtomicBool::new(submitted)) }
    }

    fn see(list: u64, current: &Recorded, earlier: &[Recorded]) -> Option<Option<usize>> {
        visible_version(list, current, earlier, |r| r)
    }

    #[test]
    fn a_trace_ignores_a_first_build_on_another_list_until_it_is_submitted() {
        let first = recorded(10, false);
        assert_eq!(see(20, &first, &[]), None);
        assert_eq!(see(10, &first, &[]), Some(None));
        first.submitted.store(true, Ordering::Release);
        assert_eq!(see(20, &first, &[]), Some(None));
    }

    #[test]
    fn a_trace_binds_its_own_or_the_newest_submitted_version() {
        let mut earlier = vec![recorded(10, true)];
        let own = recorded(20, false);
        // Its own list sees the new version; another sees the submitted one.
        assert_eq!(see(20, &own, &earlier), Some(None));
        assert_eq!(see(40, &own, &earlier), Some(Some(0)));
        // A rebuild on a third list over the pending one keeps both earlier versions.
        earlier.push(own.clone());
        from_newest_submitted(&mut earlier, Recorded::submitted);
        assert_eq!(earlier.len(), 2);
        let third = recorded(30, false);
        assert_eq!(see(30, &third, &earlier), Some(None));
        assert_eq!(see(20, &third, &earlier), Some(Some(1)));
        assert_eq!(see(40, &third, &earlier), Some(Some(0)));
        // Once the middle one is submitted, it is what other lists see, and the oldest goes.
        own.submitted.store(true, Ordering::Release);
        assert_eq!(see(40, &third, &earlier), Some(Some(1)));
        from_newest_submitted(&mut earlier, Recorded::submitted);
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].list, 20);
    }

    #[test]
    fn a_list_never_submitted_is_never_seen_by_another() {
        // Reset without a submission: its number is gone, and its flag stays down.
        let dropped = recorded(10, false);
        let earlier = vec![recorded(5, true)];
        for list in [11, 12, 13] {
            assert_eq!(see(list, &dropped, &earlier), Some(Some(0)));
        }
        let mut none_submitted = vec![recorded(1, false), recorded(2, false)];
        from_newest_submitted(&mut none_submitted, Recorded::submitted);
        assert_eq!(none_submitted.len(), 2, "nothing is dropped before a submitted version");
        assert_eq!(see(3, &dropped, &none_submitted), None);
    }

    #[test]
    fn a_record_without_a_list_is_the_current_version() {
        assert_eq!(super::Versions::default().visible(7), Some(None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebuilt_top_level_keeps_only_what_it_no_longer_holds() {
        let a = Some(Arc::new(1u32));
        let b = Some(Arc::new(1u32));
        // The same holds: nothing extra to keep.
        assert!(unless_same(&a, &a.clone()).is_none());
        // Other holds (even equal in value): the old ones are kept until the rebuild has run.
        assert!(unless_same(&a, &b).is_some_and(|k| Arc::ptr_eq(&k, a.as_ref().unwrap())));
        // The new one holds none: the old ones are kept.
        assert!(unless_same(&a, &None).is_some());
        // Nothing held before: nothing to keep.
        assert!(unless_same::<u32>(&None, &b).is_none());
    }
}
