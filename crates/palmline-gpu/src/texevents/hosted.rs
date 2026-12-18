//! The registry's host textures ([`Hosted`]): described at an event, made by
//! the first that needs them, counted alive; and those of mip handles.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use super::at::*;

use super::{Entry, Registry, SERIAL, SHADER_READ, add, with_registry};
use super::placed::told;
#[cfg(feature = "diagnostics")]
use super::placed::complete_from;
use super::releases::release;
use super::shapes::Shape;

/// How an event found the registry: no entry at its address, the same
/// description with another first level, another description, the same
/// description and first level.
pub(super) const NEW: usize = 0;

pub(super) const LEVELS: usize = 1;

pub(super) const OTHER: usize = 2;

pub(super) const AGAIN: usize = 3;

/// The kind of a host texture made for a mip handle (`crate::mips`), in
/// [`Hosted`]'s counts (no event's kind is [`AGAIN`]).
const MIP_HANDLE: usize = 3;

/// A host texture of the registry.
///
/// The event that makes it only describes it. The texture itself is made
/// by the first that needs it ([`Hosted::texture`]): a texture worker,
/// handed the event's upload at once, before it reads the bytes; or, if
/// they come first, the drain that sends the upload or a bind or copy that
/// makes a slot showing it. A mip handle's texture is made ahead too, once
/// a copy into it is queued ([`Hosted::make_ahead`]). Nothing of the
/// title's call needs it: the call writes a record, and the levels'
/// footprints follow from the description. Placing a texture in a heap
/// in the title's call took 3.5 ms of a 20 ms stretch of the title's
/// serial thread where many views were written (a kernel trace).
pub(crate) struct Hosted {
    /// The host's description of it.
    pub(super) desc: D3D12_RESOURCE_DESC,
    /// The title's description it is made from ([`Shape`]'s).
    title: [u32; 14],
    /// The texture and its bytes on the card, once settled; `None` inside:
    /// the host had no memory after the allocator was ready. An unset cell retries.
    made: OnceLock<Option<(ID3D12Resource, u64)>>,
    /// Whose turn it is to make it: one thread at a time.
    making: HostedMaking,
    /// What a make ahead of the first need gave ([`Hosted::make_ahead`]),
    /// which [`Hosted::texture`] takes from here; `None` inside: the host
    /// had no memory for it then, the allocator was unavailable, or the
    /// texture was needed first. A later need retries an unsettled make.
    ahead: OnceLock<Option<(ID3D12Resource, u64)>>,
    /// The kind of event that made it (not [`AGAIN`]), or [`MIP_HANDLE`].
    pub(super) kind: usize,
    /// It has had a drain: it is in the shader-read state.
    pub(super) ready: AtomicBool,
    /// The submission whose lists its first drain's copy went ahead of (0:
    /// not drained yet): a list of a submission before it may run before
    /// the copy ([`hold`]).
    pub(super) sent: AtomicU64,
    /// Copies into it queued and not drained yet.
    pub(super) queued: std::sync::atomic::AtomicU32,
    /// Its entry left the registry (released, or replaced by a later event
    /// at its address): a slot held for it is decided again ([`due`]). A
    /// mip handle's texture may be the entry of several handles at once, and
    /// leave and enter again (`crate::mips`, the kept textures): it has left
    /// when the last entry that held it has ([`Hosted::enter`],
    /// [`Hosted::leave`], under the registry's lock).
    pub(super) left: AtomicBool,
    /// The registry's entries that hold it.
    pub(super) entries: std::sync::atomic::AtomicU32,
    /// The state each drain leaves it in, where every slot showing it reads
    /// it: the shader-read state ([`SHADER_READ`]); with a copy source too
    /// for a loaded handle's texture ([`Hosted::for_loaded`]).
    rest: D3D12_RESOURCE_STATES,
    /// The host views made of it (their words), each with the number of
    /// the last submission started when it was made ([`view_age`]).
    viewed: Mutex<Vec<([u32; 10], ViewNote)>>,
    /// The view words of the event that described it ([`placed`]): the
    /// view made ahead when the texture is made.
    pub(super) first_view: OnceLock<[u32; 10]>,
    /// Diagnostics: the first title level from which every level's bytes
    /// were there at its last read that went into a copy
    /// (`crate::texlevels::NEVER_READ`, `NONE_THERE`), for `crate::texlevels`.
    #[cfg(feature = "diagnostics")]
    pub(super) present: std::sync::atomic::AtomicU32,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Hosted {}

// SAFETY: as above.
unsafe impl Sync for Hosted {}

/// Host textures of the registry alive, and their bytes; made and retired
/// by event kind (and those of mip handles), since the start.
pub(super) static ALIVE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The same by what a texture takes of its heap: up to each of
/// [`SIZES`], then more; the count and the bytes.
pub(super) static ALIVE_BY: [[AtomicU64; 2]; SIZES.len() + 1] = [const { [AtomicU64::new(0), AtomicU64::new(0)] }; SIZES.len() + 1];

/// The bounds of [`ALIVE_BY`]'s classes, in bytes. A texture placed at the
/// default alignment takes 64 KiB at least (`crate::texheap`).
const SIZES: [u64; 7] = [16 << 10, 32 << 10, 64 << 10, 128 << 10, 256 << 10, 1 << 20, 4 << 20];

/// The class of [`ALIVE_BY`] a texture of `bytes` is in.
fn size_class(bytes: u64) -> usize {
    SIZES.iter().position(|&most| bytes <= most).unwrap_or(SIZES.len())
}

pub(super) static MADE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) static RETIRED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Host textures of the registry made, by who needed them first
/// ([`Maker`]), and those the host had no memory for; those made with
/// another description than the one their footprints were worked out from
/// (must be 0).
#[cfg(feature = "diagnostics")]
static MADE_BY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
#[cfg(not(feature = "diagnostics"))]
pub(super) static MADE_BY: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

pub(super) static NOT_MADE: AtomicU64 = AtomicU64::new(0);

pub(super) static MADE_UNLIKE: AtomicU64 = AtomicU64::new(0);
/// Makes ahead ([`Hosted::make_ahead`]) the host had no memory for (left
/// to the maker that needs the texture).
#[cfg(feature = "diagnostics")]
static AHEAD_FAILED: AtomicU64 = AtomicU64::new(0);

/// Who needed a registry texture first and so made it.
#[derive(Clone, Copy)]
pub(crate) enum Maker {
    /// A texture worker, before it reads the levels' bytes.
    Thread = 0,
    /// A drain: its upload, or the read a texture worker had not
    /// reached.
    Drain = 1,
    /// A bind or a copy that makes a slot showing it.
    Slot = 2,
    /// The mip handles' copies ahead of a submission (`Host::mips_send`).
    #[cfg(feature = "diagnostics")]
    Handles = 3,
    /// The mip handles' worker pool that makes the textures of queued copies
    /// before the drain that sends them (`crate::mips`).
    #[cfg(feature = "diagnostics")]
    Ahead = 4,
}

/// One try at making a value ahead of the first that needs it: `make` runs
/// unless a try was made before, or a maker that needs the value has asked
/// already ([`ahead_or_now`]). What the cell holds then, and whether
/// `make` ran.
fn try_ahead<T>(ahead: &OnceLock<Option<T>>, make: impl FnOnce() -> Option<T>) -> (&Option<T>, bool) {
    let mut ran = false;
    let held = ahead.get_or_init(|| {
        ran = true;
        make()
    });
    (held, ran)
}

/// The value for a maker that needs it now: the one a try ahead left in
/// `ahead`, else `make`'s. A try in the air is waited for, and none starts
/// after this, so one value is never made twice; a try that gave nothing
/// is no verdict, `make` runs all the same. With the value, whether it
/// came from ahead.
fn ahead_or_now<T: Clone>(ahead: &OnceLock<Option<T>>, make: impl FnOnce() -> Option<T>) -> (Option<T>, bool) {
    match ahead.get_or_init(|| None) {
        Some(value) => (Some(value.clone()), true),
        None => (make(), false),
    }
}

/// Lets one thread at a time make a hosted texture, while the others that need
/// it wait for what comes of that. The lock covers the flag alone: no thread
/// holds it across a host call.
#[derive(Default)]
struct HostedMaking {
    busy: Mutex<bool>,
    /// Told when a make ends, whatever came of it.
    ended: std::sync::Condvar,
}

/// What [`HostedMaking::turn`] gave.
enum HostedTurn<'a, T> {
    /// The caller makes the texture, until the guard is dropped.
    Make(HostedMakingGuard<'a>),
    /// A maker settled it: what it left.
    Settled(T),
}

impl HostedMaking {
    /// The caller's turn to make the texture, or what `settled` finds once a
    /// maker has settled it. Waits for a make in progress; one that ended with
    /// nothing settled hands the turn to one of those that waited.
    fn turn<T>(&self, settled: impl Fn() -> Option<T>) -> HostedTurn<'_, T> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(value) = settled() {
                return HostedTurn::Settled(value);
            }
            if !*busy {
                *busy = true;
                return HostedTurn::Make(HostedMakingGuard(self));
            }
            busy = self.ended.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Ends a hosted texture's make and wakes those that wait for it, also if the
/// make unwinds.
struct HostedMakingGuard<'a>(&'a HostedMaking);

impl Drop for HostedMakingGuard<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0.ended.notify_all();
    }
}

/// Whether a failed make can be settled as a permanent per-texture failure.
fn allocator_failure_is_permanent(ready_before: bool, ready_after: bool) -> bool {
    ready_before && ready_after
}

impl Hosted {
    /// For the levels of `shape`: described, not made yet. `None`: the
    /// description is no texture's.
    pub(super) fn make(shape: &Shape, kind: usize) -> Option<Hosted> {
        crate::host::host()?;
        let desc = crate::resource::placed_host_desc(&shape.desc)?;
        Some(Hosted::described(desc, shape.desc, kind))
    }

    /// Of the host description `desc` made from the title's `title`, by
    /// `kind`: not made yet, and no host asked.
    fn described(desc: D3D12_RESOURCE_DESC, title: [u32; 14], kind: usize) -> Hosted {
        Hosted {
            desc,
            title,
            made: OnceLock::new(),
            making: HostedMaking::default(),
            ahead: OnceLock::new(),
            kind,
            ready: AtomicBool::new(false),
            sent: AtomicU64::new(0),
            queued: Default::default(),
            left: AtomicBool::new(false),
            entries: Default::default(),
            rest: SHADER_READ,
            viewed: Mutex::new(Vec::new()),
            first_view: OnceLock::new(),
            #[cfg(feature = "diagnostics")]
            present: std::sync::atomic::AtomicU32::new(crate::texlevels::NEVER_READ),
        }
    }

    /// A mip handle's texture never made, for tests of what holds one
    /// (`crate::mips`' store): no host is needed, and dropping it retires
    /// nothing.
    #[cfg(test)]
    pub(crate) fn never_made() -> Arc<Hosted> {
        Arc::new(Hosted::described(D3D12_RESOURCE_DESC::default(), [0; 14], MIP_HANDLE))
    }

    /// A mip handle's texture already placed on a test device, for isolated
    /// hardware tests of `crate::mips` and `crate::host::retire`: dropping it
    /// balances the alive counters and retires `texture` through
    /// `crate::host::retire`.
    #[cfg(test)]
    pub(crate) fn with_test_texture(texture: ID3D12Resource, bytes: u64) -> Arc<Hosted> {
        let hosted = Hosted::described(D3D12_RESOURCE_DESC::default(), [0; 14], MIP_HANDLE);
        hosted.count_made(bytes, None);
        let _ = hosted.made.set(Some((texture, bytes)));
        Arc::new(hosted)
    }

    /// Settles it as a texture the host had no memory for, for tests.
    #[cfg(test)]
    pub(super) fn test_unmade(&self) {
        let _ = self.made.set(None);
    }

    #[cfg(test)]
    pub(crate) fn test_resource(&self) -> Option<ID3D12Resource> {
        self.made.get()?.as_ref().map(|(tex, _)| tex.clone())
    }

    /// For the levels of a mip handle's `shape` (`crate::mips`): described,
    /// not made yet. `None`: the description is no texture's.
    pub(crate) fn for_handle(shape: &Shape) -> Option<Arc<Hosted>> {
        Hosted::make(shape, MIP_HANDLE).map(Arc::new)
    }

    /// For a loaded handle's texture of `shape` (`crate::mips`): as
    /// [`Hosted::for_handle`], resting in the shader-read and copy-source
    /// states together, which a view and a copy out of it both read with
    /// no move (`crate::mips::level_image`).
    pub(crate) fn for_loaded(shape: &Shape) -> Option<Arc<Hosted>> {
        let mut hosted = Hosted::make(shape, MIP_HANDLE)?;
        hosted.rest = D3D12_RESOURCE_STATES(SHADER_READ.0 | D3D12_RESOURCE_STATE_COPY_SOURCE.0);
        Some(Arc::new(hosted))
    }

    /// The state each drain leaves it in ([`Hosted::rest`]).
    pub(crate) fn rest(&self) -> D3D12_RESOURCE_STATES {
        self.rest
    }

    /// The host's description of it.
    pub(crate) fn desc(&self) -> &D3D12_RESOURCE_DESC {
        &self.desc
    }

    /// A drain moved it to the shader-read state, ahead of a submission
    /// that is not yet the one readers may rely on ([`Hosted::set_sent`]
    /// is told that one): a mip handle's texture between its first upload
    /// and the completion of its level set.
    pub(crate) fn drained(&self) {
        self.ready.store(true, Relaxed);
    }

    /// Diagnostics: a read of `shape`'s levels at `address` for a copy into
    /// it found `missing` bytes of them not there: the first level from
    /// which all were there is noted ([`complete_from`]).
    #[cfg(feature = "diagnostics")]
    pub(super) fn read_for_copy(&self, address: u64, shape: &Shape, missing: u64) {
        let present = if missing == 0 { shape.held } else { complete_from(address, shape) };
        self.present.store(present, Relaxed);
    }

    /// The texture, made now if none needed it before (`by`: who asks; one
    /// that asks while another makes it waits for that one's, a make ahead in
    /// the air too). A miss while the allocator is unavailable leaves this
    /// Hosted unsettled for a later retry; [`Hosted::unmade`] tells it from the
    /// host having had no memory after the allocator was ready.
    pub(crate) fn texture(&self, by: Maker) -> Option<&ID3D12Resource> {
        self.texture_impl::<true>(by)
    }

    #[cfg(not(feature = "diagnostics"))]
    pub(crate) fn texture_uncounted(&self) -> Option<&ID3D12Resource> {
        self.texture_impl::<false>(Maker::Drain)
    }

    fn texture_impl<const COUNT_MAKER: bool>(&self, by: Maker) -> Option<&ID3D12Resource> {
        if let Some(made) = self.made.get() {
            return made.as_ref().map(|(texture, _)| texture);
        }
        let _making = match self.making.turn(|| self.made.get()) {
            HostedTurn::Settled(made) => return made.as_ref().map(|(texture, _)| texture),
            HostedTurn::Make(guard) => guard,
        };
        // Check on both sides: another worker may publish the allocator while
        // this make is in flight, and that miss must not be cached as permanent.
        let allocator_was_ready = crate::texheap::allocator_ready();
        let (made, ahead) = ahead_or_now(&self.ahead, || {
            let _zone = palmline_tracy::zone!("texture events: a host texture for the placement");
            self.make_texture(crate::host::host()?)
        });
        let Some((texture, bytes)) = made else {
            if allocator_failure_is_permanent(
                allocator_was_ready,
                crate::texheap::allocator_ready(),
            ) {
                NOT_MADE.fetch_add(1, Relaxed);
                let _ = self.made.set(None);
            }
            return None;
        };
        // Counted before the cell has it, so a reader that finds it finds it counted.
        let maker = if COUNT_MAKER {
            if ahead {
                #[cfg(feature = "diagnostics")]
                {
                    Some(Maker::Ahead)
                }
                #[cfg(not(feature = "diagnostics"))]
                {
                    None
                }
            } else {
                Some(by)
            }
        } else {
            None
        };
        self.count_made(bytes, maker);
        let _ = self.made.set(Some((texture, bytes)));
        self.made
            .get()
            .and_then(|made| made.as_ref())
            .map(|(texture, _)| texture)
    }

    /// Makes its texture ahead of the first that needs it, on the mip
    /// handles' worker pool (`crate::mips`), which holds no lock of theirs. One
    /// that needs it meanwhile waits for this make instead of placing a
    /// second texture ([`ahead_or_now`]); a failed ahead is left to the first
    /// need. If the allocator is unavailable, that need leaves this Hosted
    /// unsettled so a later ask can retry.
    pub(crate) fn make_ahead(&self) {
        if self.settled() {
            return;
        }
        let Some(host) = crate::host::host() else { return };
        let (made, ran) = try_ahead(&self.ahead, || {
            let _zone = palmline_tracy::zone!("texture events: a host texture made ahead");
            self.make_texture(host)
        });
        if made.is_some() {
            // Published at once, so it is counted and retired as any other.
            #[cfg(feature = "diagnostics")]
            let _ = self.texture(Maker::Ahead);
            #[cfg(not(feature = "diagnostics"))]
            let _ = self.texture_uncounted();
        } else if ran {
            #[cfg(feature = "diagnostics")]
            AHEAD_FAILED.fetch_add(1, Relaxed);
        }
    }

    /// Places its host texture and gives its bytes on the card, counting
    /// nothing but a texture made with another description than its own.
    /// `None`: the host had no memory for it.
    fn make_texture(&self, host: &crate::host::Host) -> Option<(ID3D12Resource, u64)> {
        let texture = crate::resource::placed_host_texture(&self.title)?;
        // SAFETY: plain queries on a live resource and device.
        let (made, bytes) = unsafe {
            let made = texture.GetDesc();
            (made, host.device.GetResourceAllocationInfo(0, &[made]).SizeInBytes)
        };
        // What the footprints go by ([`footprints`]).
        let d = &self.desc;
        let unlike = (made.Dimension, made.Width, made.Height, made.DepthOrArraySize, made.MipLevels)
            != (d.Dimension, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels)
            || (made.Format, made.SampleDesc.Count) != (d.Format, d.SampleDesc.Count);
        if unlike && MADE_UNLIKE.fetch_add(1, Relaxed) == 0 {
            tracing::error!(
                ?made,
                described = ?d,
                "texture events: a host texture was made with another description than the one its levels' \
                 footprints were worked out from (said once; counted)"
            );
        }
        Some((texture, bytes))
    }

    /// Counts a texture of `bytes` made by `by` as alive and made.
    fn count_made(&self, bytes: u64, by: Option<Maker>) {
        ALIVE[0].fetch_add(1, Relaxed);
        ALIVE[1].fetch_add(bytes, Relaxed);
        let sized = &ALIVE_BY[size_class(bytes)];
        sized[0].fetch_add(1, Relaxed);
        sized[1].fetch_add(bytes, Relaxed);
        MADE[self.kind].fetch_add(1, Relaxed);
        if let Some(by) = by {
            MADE_BY[by as usize].fetch_add(1, Relaxed);
        }
    }

    /// The texture if it was made.
    pub(crate) fn made(&self) -> Option<&ID3D12Resource> {
        self.made.get()?.as_ref().map(|(texture, _)| texture)
    }

    /// Its bytes on the card, if it was made.
    pub(crate) fn bytes(&self) -> Option<u64> {
        self.made.get()?.as_ref().map(|(_, bytes)| *bytes)
    }

    /// Whether a maker settled it: its texture was made, or the host had
    /// no memory for it.
    pub(crate) fn settled(&self) -> bool {
        self.made.get().is_some()
    }

    /// The host had no memory for it (it never will).
    pub(crate) fn unmade(&self) -> bool {
        matches!(self.made.get(), Some(None))
    }

    /// An entry of the registry holds it from now on.
    pub(super) fn enter(&self) {
        self.entries.fetch_add(1, Relaxed);
        self.left.store(false, Relaxed);
    }

    /// An entry that held it left the registry: it has left with the last.
    pub(super) fn leave(&self) {
        if self.entries.fetch_sub(1, Relaxed) <= 1 {
            self.entries.store(0, Relaxed);
            self.left.store(true, Relaxed);
        }
    }

    /// Whether it has had a drain (it is in the shader-read state).
    pub(crate) fn ready(&self) -> bool {
        self.ready.load(Relaxed)
    }

    /// Its drain is recorded: its copy went ahead of submission `number`'s
    /// lists (the first such number is kept).
    pub(crate) fn set_sent(&self, number: u64) {
        let _ = self.sent.compare_exchange(0, number, Relaxed, Relaxed);
        self.ready.store(true, Relaxed);
    }

    /// Whether every list that runs after a write of a slot now is ordered
    /// after its first copy: the copy is on the queue, and every submission
    /// sent before it has finished (the host's one queue runs them in
    /// order).
    pub(super) fn copied_before_any_reader(&self) -> bool {
        let sent = self.sent.load(Relaxed);
        sent != 0 && crate::host::finished() + 1 >= sent && (!view_age() || self.views_old())
    }

    /// What is noted of the host view of `words`, if anything.
    pub(crate) fn view_note(&self, words: &[u32; 10]) -> Option<ViewNote> {
        self.viewed.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(w, _)| w == words).map(|&(_, note)| note)
    }

    /// Notes of the host view of `words` that it was made, or that none is
    /// made of them ([`note_view`]).
    pub(crate) fn view_noted(&self, words: &[u32; 10], note: ViewNote) {
        let mut viewed = self.viewed.lock().unwrap_or_else(|e| e.into_inner());
        note_view(&mut viewed, words, note);
        VIEWS_MOST.fetch_max(viewed.len() as u64, Relaxed);
    }

    /// Every submission started before any of its views was made has
    /// finished: no list on the card is older than a view of it.
    fn views_old(&self) -> bool {
        views_old_at(&self.viewed.lock().unwrap_or_else(|e| e.into_inner()), crate::host::finished())
    }
}

/// What is noted of a texture's host view of some view words
/// ([`Hosted::view_noted`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewNote {
    /// Made, with this many submissions started.
    Made(u64),
    /// The slot's write makes no view of these words (a texture the host
    /// had no memory for, a view that does not fit its texture): the slot
    /// reads null, and there is nothing to wait for.
    NoView,
}

/// Notes `note` of the view of `words` among a texture's `viewed`. The
/// first note that a view was made is kept: the view is as old as its
/// first making. A note that none is made gives way to a later note that
/// one was, which counts from then: it is never read as an old view.
fn note_view(viewed: &mut Vec<([u32; 10], ViewNote)>, words: &[u32; 10], note: ViewNote) {
    match viewed.iter_mut().find(|(w, _)| w == words) {
        None => viewed.push((*words, note)),
        Some((_, was @ ViewNote::NoView)) => *was = note,
        Some((_, ViewNote::Made(_))) => {}
    }
}

/// [`Hosted::views_old`] for the views `viewed` with `finished` submissions
/// finished (words no view is made of have none to be young).
fn views_old_at(viewed: &[([u32; 10], ViewNote)], finished: u64) -> bool {
    viewed.iter().all(|&(_, note)| !matches!(note, ViewNote::Made(stamp) if finished < stamp))
}

/// Whether a title slot waits before it is made of a view with `note`
/// (`None`: no view was made ahead, and the slot's write would make it),
/// with `finished` submissions finished. A view with no note waits as a
/// young one does: only a view known to be older than every list on the
/// card is shown.
pub(crate) fn view_young_at(note: Option<ViewNote>, finished: u64) -> bool {
    match note {
        None => true,
        Some(ViewNote::Made(stamp)) => finished < stamp,
        Some(ViewNote::NoView) => false,
    }
}

/// A slot is made of a registry texture only with a host view older than
/// every list on the card: under Wine, or with `PALMLINE_VIEW_AGE=1`
/// ([`view_age_mode`]).
///
/// The host writes a slot from the CPU while lists sent before may still
/// read it (a program that picks its textures by index reads whatever slot
/// its data names). The host's image view is made by the write
/// (`CreateShaderResourceView`), so such a list reads a view made after its
/// submission, which vkd3d-proton's descriptor QA reports ("view made
/// after the submission"). On a driver whose image descriptors are indices
/// into a table of its own (NVIDIA), a list older than the view can read
/// the entry's previous content: a view of memory freed since, a page
/// fault on the card (Xid 31, Xid 109 on Linux).
///
/// So the view is made ahead, in a slot of a heap no list reads
/// (`crate::descriptor::host` `preview`; vkd3d-proton keeps a texture's
/// views by description, so the slot's write finds that one): when the
/// texture is made, of its event's view ([`placed`]), and when a slot's
/// record is first judged ([`hold`]). And a slot waits, held on what it
/// shows, until every submission started before the view was made has
/// finished ([`Hosted::views_old`]).
pub(crate) fn view_age() -> bool {
    view_age_mode() == VIEW_AGE_HELD
}

/// [`view_age_mode`]: nothing is noted or held (native Windows, whose
/// descriptors carry the whole view).
const VIEW_AGE_UNWATCHED: u8 = 0;
/// [`view_age_mode`]: view ages are counted, nothing is held
/// (`PALMLINE_VIEW_AGE=0`, for an A/B).
const VIEW_AGE_COUNTED: u8 = 1;
/// [`view_age_mode`]: views are made ahead and slots wait for them.
const VIEW_AGE_HELD: u8 = 2;

/// What [`view_age`] does in this run ([`view_age_mode_of`]).
pub(crate) fn view_age_mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| view_age_mode_of(std::env::var_os("PALMLINE_VIEW_AGE").as_deref(), crate::host::on_wine()))
}

/// The mode for `PALMLINE_VIEW_AGE`'s value and whether we run under Wine:
/// held under Wine, unwatched on Windows. An off word (`palmline_core::switch`:
/// `0`, `off`, `false`, `no`) counts only, an on word holds; unset, empty
/// or any other value (warned of) leaves the platform's default.
fn view_age_mode_of(var: Option<&std::ffi::OsStr>, wine: bool) -> u8 {
    const WORDS: [&str; 8] = ["0", "off", "false", "no", "1", "on", "true", "yes"];
    match palmline_core::switch::word_in("PALMLINE_VIEW_AGE", var, &WORDS) {
        Some("0" | "off" | "false" | "no") => VIEW_AGE_COUNTED,
        Some(_) => VIEW_AGE_HELD,
        None if wine => VIEW_AGE_HELD,
        None => VIEW_AGE_UNWATCHED,
    }
}

/// Whether view ages are noted at all ([`view_age_mode`]).
pub(crate) fn view_age_watched() -> bool {
    view_age_mode() != VIEW_AGE_UNWATCHED
}

/// Title slots made of a registry texture by its view's age then: older
/// than every running submission; younger than one; with nothing running.
pub(crate) static VIEW_AGES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Views first made in a list's own slot (`crate::descriptor::stage`,
/// which only lists recorded after the making read).
pub(crate) static VIEWS_BY_LISTS: AtomicU64 = AtomicU64::new(0);

/// Title slots that waited for a view with no note ([`view_young_at`]).
pub(crate) static VIEW_UNNOTED: AtomicU64 = AtomicU64::new(0);

/// The most views noted of one texture.
static VIEWS_MOST: AtomicU64 = AtomicU64::new(0);

/// The view-age counts, said once in 60 calls (a call a second).
pub(crate) fn view_age_line() {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    if !view_age_watched() || CALLS.fetch_add(1, Relaxed) % 60 != 0 {
        return;
    }
    let ages: [u64; 3] = std::array::from_fn(|i| VIEW_AGES[i].load(Relaxed));
    tracing::info!(
        "  view age ({}): {} views made ahead; title slots made of a registry texture: {} of a view older than every \
         running submission, {} of a younger one, {} with nothing running; {} waited for a view not made ahead; {} views \
         first made in a list's own slot; at most {} views of one texture",
        if view_age() { "on" } else { "off" },
        crate::descriptor::host::PREVIEWS.load(Relaxed),
        ages[0],
        ages[1],
        ages[2],
        VIEW_UNNOTED.load(Relaxed),
        VIEWS_BY_LISTS.load(Relaxed),
        VIEWS_MOST.load(Relaxed),
    );
}

impl Drop for Hosted {
    fn drop(&mut self) {
        // (One that left before any needed it was never made.)
        let Some(Some((texture, bytes))) = self.made.take() else { return };
        ALIVE[0].fetch_sub(1, Relaxed);
        ALIVE[1].fetch_sub(bytes, Relaxed);
        let by = &ALIVE_BY[size_class(bytes)];
        by[0].fetch_sub(1, Relaxed);
        by[1].fetch_sub(bytes, Relaxed);
        RETIRED[self.kind].fetch_add(1, Relaxed);
        // A running submission may still read it.
        crate::host::retire(texture);
    }
}

/// The mip handle `handle` was released (`crate::mips::release`): its
/// entry leaves, and the slots showing its texture show a released texture
/// from here on ([`linger`]).
pub(crate) fn handle_released(handle: u64) {
    let _ = release(handle, 1, HANDLE_RELEASES);
}

/// The mip handle `handle` (`crate::mips`) shows `hosted`, of `shape`, of
/// description `key` from title level `first` on, from now on (its
/// exchange, queued behind the texture's copies under the ops queue's
/// lock). `hosted` may be the entry of other handles already, or one that
/// left the registry and is kept (`crate::mips`, the kept textures): it is
/// in the registry again.
///
/// What a making finds at the handle ([`find`], [`hold`]) is the entry's
/// texture. A storage worker exchanges at any time, a drain's among them:
/// after the drain took the queued ops (`Host::mips_send`) the new
/// texture's copies go ahead of the next submission's lists, not this one's,
/// and a slot this drain made of it (a record the events wrote, a slot made
/// again, a due flip) would be read by this submission's lists unfilled and
/// in the copy state, with no hold if it showed nothing or another texture.
/// So a texture no drain has sent ([`Hosted::set_sent`]) does not replace
/// the entry: it waits behind it ([`Registry`]'s `waiting`), and makings go
/// on showing the entry's texture, whose copies are ahead of every list
/// sent from here on, until the drain that sends the new texture's copies
/// makes it the entry ([`handle_sent`]) and then the slots that show the
/// handle again ([`slots_showing_batch`]) under [`hold`], which keeps each on the
/// old texture until the new one's copy runs before every list that can
/// read it. A making on a bind or a copy shows the older texture too: the
/// slot it writes is read by every list that names it, those of a
/// submission in its drain among them.
///
/// A texture already sent (a kept one drained before) replaces the entry
/// at once, and those waiting before it are passed over; so does any
/// texture at a handle with no entry yet (its first: no older texture to
/// show; the records written before it are its creation view, null).
/// Either way a staged view of the handle is made again at its next use.
pub(crate) fn handle_shows(handle: u64, key: [u32; 14], first: u32, shape: Arc<Shape>, hosted: Arc<Hosted>) {
    let serial = SERIAL.fetch_add(1, Relaxed);
    let frame = crate::frame::current();
    let replaced = with_registry(|r| {
        let waits = hosted.sent.load(Relaxed) == 0 && r.entries.contains_key(&handle);
        hosted.enter();
        let entry = Entry {
            key,
            first,
            serial,
            kind: LEVELS,
            shape,
            hosted,
            hash: None,
            frame,
            #[cfg(feature = "diagnostics")]
            chain: Default::default(),
        };
        if waits {
            r.waiting.entry(handle).or_default().push(entry);
            add(HANDLE_WAITED, 1);
            return false;
        }
        if let Some(old) = r.insert_entry(handle, entry) {
            old.hosted.leave();
        }
        if let Some(passed) = r.waiting.remove(&handle) {
            add(HANDLE_PASSED, passed.len() as u64);
            for e in passed {
                e.hosted.leave();
            }
        }
        true
    });
    if replaced {
        told(handle);
    }
}

/// A drain sent `hosted`'s copies ahead of its submission's lists
/// (`Host::mips_send`, after [`Hosted::set_sent`] and before it makes the
/// slots showing `handle` again): if it waits behind the handle's entry
/// ([`handle_shows`]), it is the entry from now on, and those that waited
/// before it, exchanged earlier and never shown, are passed over. One
/// that waits behind it stays, for the drain that sends it.
///
/// For the test of [`handle_sent_batch`], which every drain calls.
#[cfg(test)]
pub(crate) fn handle_sent(handle: u64, hosted: &Arc<Hosted>) {
    if with_registry(|r| sent_is_entry(r, handle, hosted)) {
        told(handle);
    }
}

/// [`handle_sent`] for each of `entries` in their order, under one take of
/// the registry's lock. The staged views of the handles whose entry changed
/// are told after it, with no lock held, as [`handle_sent`] tells one.
pub(crate) fn handle_sent_batch(entries: &[(u64, &Arc<Hosted>)]) {
    if entries.is_empty() {
        return;
    }
    let made: Vec<u64> = with_registry(|r| {
        entries.iter().filter(|(handle, hosted)| sent_is_entry(r, *handle, hosted)).map(|&(handle, _)| handle).collect()
    });
    for handle in made {
        told(handle);
    }
}

/// [`handle_sent`] in the registry `r`: whether `handle`'s entry is another
/// from now on.
fn sent_is_entry(r: &mut Registry, handle: u64, hosted: &Arc<Hosted>) -> bool {
    let Some(waiting) = r.waiting.get_mut(&handle) else { return false };
    let Some(at) = waiting.iter().position(|e| Arc::ptr_eq(&e.hosted, hosted)) else { return false };
    let mut ahead: Vec<Entry> = waiting.drain(..=at).collect();
    if waiting.is_empty() {
        r.waiting.remove(&handle);
    }
    let Some(entry) = ahead.pop() else { return false };
    add(HANDLE_PASSED, ahead.len() as u64);
    for e in ahead {
        e.hosted.leave();
    }
    // (The handle's entry leaves only at its release, which takes
    // those waiting with it.)
    let Some(old) = r.replace_existing_entry(handle, entry) else {
        return false;
    };
    old.hosted.leave();
    add(HANDLE_SENT, 1);
    true
}

#[cfg(test)]
mod make_ahead_tests {
    use std::sync::{Arc, OnceLock, mpsc};
    use std::time::Duration;

    use super::{HostedMaking, HostedTurn, allocator_failure_is_permanent};

    /// How long a test waits for another thread before it fails: far past
    /// any scheduling delay, so a broken wait fails instead of hanging.
    const BOUND: Duration = Duration::from_secs(60);

    #[test]
    fn allocator_unavailability_does_not_settle_a_hosted_miss() {
        assert!(!allocator_failure_is_permanent(false, false));
        assert!(!allocator_failure_is_permanent(false, true));
        assert!(allocator_failure_is_permanent(true, true));
    }

    /// A texture to make: whose turn it is, and what a maker settled.
    #[derive(Default)]
    struct Shared {
        making: HostedMaking,
        made: OnceLock<u32>,
    }

    impl Shared {
        fn turn(&self) -> HostedTurn<'_, u32> {
            self.making.turn(|| self.made.get().copied())
        }
    }

    /// Asks for a turn on a thread of its own, told of on the first channel,
    /// and sends what it got on the second: the settled value, or none for a
    /// turn to make.
    fn ask(shared: &Arc<Shared>) -> (mpsc::Receiver<()>, mpsc::Receiver<Option<u32>>) {
        let (asking_tx, asking) = mpsc::channel();
        let (got_tx, got) = mpsc::channel();
        let shared = Arc::clone(shared);
        std::thread::spawn(move || {
            let _ = asking_tx.send(());
            let settled = match shared.turn() {
                HostedTurn::Settled(value) => Some(value),
                HostedTurn::Make(_making) => None,
            };
            let _ = got_tx.send(settled);
        });
        (asking, got)
    }

    #[test]
    fn a_need_during_a_make_waits_for_it_and_gets_its_texture() {
        let shared = Arc::new(Shared::default());
        let HostedTurn::Make(making) = shared.turn() else { panic!("nothing is made yet") };
        let (asking, got) = ask(&shared);
        asking.recv_timeout(BOUND).expect("the second need asks");
        // No answer while the make is in progress, whether it waits by now or
        // has yet to ask.
        assert_eq!(got.try_recv(), Err(mpsc::TryRecvError::Empty));
        shared.made.set(7).expect("made once");
        drop(making);
        assert_eq!(got.recv_timeout(BOUND), Ok(Some(7)));
        assert!(matches!(shared.turn(), HostedTurn::Settled(7)));
    }

    #[test]
    fn a_make_that_settles_nothing_gives_the_turn_to_a_need_that_waits() {
        let shared = Arc::new(Shared::default());
        let HostedTurn::Make(making) = shared.turn() else { panic!("nothing is made yet") };
        let (asking, got) = ask(&shared);
        asking.recv_timeout(BOUND).expect("the second need asks");
        drop(making);
        assert_eq!(got.recv_timeout(BOUND), Ok(None));
    }

    #[test]
    fn a_make_that_unwinds_releases_every_need_that_waits() {
        let shared = Arc::new(Shared::default());
        let mut waiting = Vec::new();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let HostedTurn::Make(_making) = shared.turn() else { panic!("nothing is made yet") };
            waiting.extend([ask(&shared), ask(&shared)]);
            for (asking, _) in &waiting {
                asking.recv_timeout(BOUND).expect("a need asks");
            }
            panic!("injected hosted texture make panic");
        }));
        assert!(panic.is_err());
        // Each gets the turn, one after the other.
        for (_, got) in &waiting {
            assert_eq!(got.recv_timeout(BOUND), Ok(None));
        }
    }
}
