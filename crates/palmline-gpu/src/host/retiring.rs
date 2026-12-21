//! Objects let go while the card may still use them: they are kept until the submissions
//! that could have used them have finished, then released on a thread of their own.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DIMENSION_BUFFER, ID3D12Resource};
use windows::core::Interface;

use super::{FINISHED, RETIRED, STARTED, drain_ready_in_place, host_if_initialized};
use super::{
    REG_COUNT_MASK, REG_TOKEN_MASK, REGISTERING, RETIRED_QUEUED, SUBMIT_WINDOW, available_physical_ram,
    reg_count, try_enter_idle_retire_gate,
};
use super::landing::SWEEP_SETTLE_MS;
use super::moments::{now_ms, tick};

/// A retired object, dropped on whatever thread finishes the submission.
pub(super) struct Retired(#[allow(dead_code)] pub(super) Box<dyn std::any::Any>);
// SAFETY: what is retired is D3D12 objects (free-threaded) and the
// reference-counted wrappers holding them, dropped once.
unsafe impl Send for Retired {}

/// Installed physical RAM, cached because it cannot change during a run
/// (vanya890, larpcity/larp 75d3ed4).
fn total_physical_ram() -> Option<u64> {
    static TOTAL: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *TOTAL.get_or_init(|| {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: plain data the call fills in.
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: a sized structure.
        let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
        ok.then_some(m.ullTotalPhys)
    })
}

/// The least free physical RAM, in MiB, for making new card-side shadow copies.
/// The default reserves one eighth of installed RAM, clamped to 768–4,096 MiB
/// (vanya890, larpcity/larp 75d3ed4); `PALMLINE_HOST_RAM_FLOOR_MB` overrides
/// it and `0` turns the gate off.
/// Ported from Kelvaroq's 0091 host RAM floor: a run there died
/// `E_OUTOFMEMORY` with commit still showing 1,682 MB free but only
/// 147 MB of RAM resident — commit charge is not the resource that ran
/// out.
fn host_ram_floor_mb() -> u64 {
    static FLOOR: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *FLOOR.get_or_init(|| {
        let configured = std::env::var("PALMLINE_HOST_RAM_FLOOR_MB").ok();
        let total = configured
            .as_deref()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .is_none()
            .then(total_physical_ram)
            .flatten();
        host_ram_floor_from(configured.as_deref(), total)
    })
}

/// `PALMLINE_HOST_RAM_FLOOR_MB`'s value: a numeric override, or an adaptive
/// default derived from installed physical RAM when absent or invalid.
fn host_ram_floor_from(value: Option<&str>, total_phys: Option<u64>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or_else(|| host_ram_floor_default(total_phys))
        .min(1 << 26)
}

/// Keep at least one eighth of physical RAM available, with the historical
/// 768 MiB minimum and a 4 GiB ceiling so large hosts do not get over-reserved
/// (vanya890, larpcity/larp 75d3ed4).
fn host_ram_floor_default(total_phys: Option<u64>) -> u64 {
    const MIN_MB: u64 = 768;
    const MAX_MB: u64 = 4_096;
    total_phys.map(|bytes| (bytes / (8 * (1 << 20))).clamp(MIN_MB, MAX_MB)).unwrap_or(MIN_MB)
}

/// Whether new host copies may be made with `avail` bytes of free
/// physical RAM: always when the floor is off or RAM could not be asked
/// (an unanswerable host counts as room, as in Kelvaroq's gate).
fn host_ram_ok_for(avail: Option<u64>, floor_mb: u64) -> bool {
    floor_mb == 0 || avail.map_or(true, |a| (a >> 20) >= floor_mb)
}

/// Whether a new host copy may be made now: [`host_ram_ok_for`] at the
/// run's floor and the RAM available at this moment. Consulted only
/// where a copy is *optional* (a card-side shadow copy): paths that
/// return host memory (uploads) are never gated on it.
pub(crate) fn host_ram_ok() -> bool {
    host_ram_ok_for(available_physical_ram(), host_ram_floor_mb())
}

#[cfg(test)]
mod host_ram_floor_tests {
    use super::*;

    // vanya890, larpcity/larp 75d3ed4
    #[test]
    fn the_ram_floor_scales_with_installed_memory_and_can_be_overridden() {
        assert_eq!(host_ram_floor_from(None, None), 768);
        assert_eq!(host_ram_floor_from(None, Some(4 << 30)), 768);
        assert_eq!(host_ram_floor_from(None, Some(8 << 30)), 1_024);
        assert_eq!(host_ram_floor_from(None, Some(16 << 30)), 2_048);
        assert_eq!(host_ram_floor_from(None, Some(32 << 30)), 4_096);
        assert_eq!(host_ram_floor_from(None, Some(64 << 30)), 4_096);
        assert_eq!(host_ram_floor_from(Some("512"), Some(32 << 30)), 512);
        assert_eq!(host_ram_floor_from(Some(" 0 "), Some(32 << 30)), 0);
        assert_eq!(host_ram_floor_from(Some("soon"), Some(16 << 30)), 2_048);
    }

    // vanya890, larpcity/larp 75d3ed4
    #[test]
    fn adaptive_floor_ab_reserves_more_ram_for_optional_shadow_copies() {
        let additional_shadow_bytes = |mut available: u64, floor_mb: u64| {
            let floor = floor_mb << 20;
            let copy = 64 << 20;
            let mut allocated = 0;
            while available >= floor + copy {
                available -= copy;
                allocated += copy;
            }
            allocated
        };

        // Same 64 MiB optional-copy stream, starting with 25% of physical RAM free.
        // The old fixed 768 MiB floor could consume 3.25 GiB on a 16 GiB host and
        // 7.25 GiB on a 32 GiB host; the adaptive 1/8 reserve cuts those to 2/4 GiB.
        let old_16 = additional_shadow_bytes(4 << 30, 768);
        let new_16 = additional_shadow_bytes(4 << 30, host_ram_floor_default(Some(16 << 30)));
        let old_32 = additional_shadow_bytes(8 << 30, 768);
        let new_32 = additional_shadow_bytes(8 << 30, host_ram_floor_default(Some(32 << 30)));
        assert_eq!(old_16 >> 20, 3_328);
        assert_eq!(new_16 >> 20, 2_048);
        assert_eq!(old_32 >> 20, 7_424);
        assert_eq!(new_32 >> 20, 4_096);
        assert!(new_16 < old_16);
        assert!(new_32 < old_32);
    }

    #[test]
    fn the_measured_death_state_is_not_room() {
        // 147 MiB resident free with a 768 MiB floor: no new host copies.
        assert!(!host_ram_ok_for(Some(147 << 20), 768));
        assert!(host_ram_ok_for(Some(768 << 20), 768));
        assert!(!host_ram_ok_for(Some((768 << 20) - (1 << 20)), 768));
    }

    #[test]
    fn unknown_ram_and_a_zero_floor_count_as_room() {
        assert!(host_ram_ok_for(None, 768));
        assert!(host_ram_ok_for(Some(0), 0));
        assert!(host_ram_ok_for(None, 0));
    }
}

/// How many references are held on a host object (its COM count): ours
/// all, since the host's views and commands hold none. A buffer or texture
/// with one is held by its owner alone: no descriptor slot keeps it
/// (`HostHeap::kept`) and no list (`HostList::keep`).
pub(crate) fn references(object: &impl Interface) -> u32 {
    type Method = unsafe extern "system" fn(*mut std::ffi::c_void) -> u32;
    let raw = object.as_raw();
    // SAFETY: a live COM object, whose first three methods are those of
    // `IUnknown` (query, add a reference, release one); the pair leaves the
    // count as it was, and the release returns it. The first is not called.
    unsafe {
        let methods = *raw.cast::<*const [Method; 3]>();
        ((*methods)[1])(raw);
        ((*methods)[2])(raw)
    }
}

/// What dropping a reference to `resource` gives the host back: nothing while
/// others hold it too, else the resource's own bytes (0, not known, where the
/// host does not say).
fn gives_back(resource: &ID3D12Resource) -> GivesBack {
    if references(resource) > 1 {
        return GivesBack::Nothing;
    }
    // SAFETY: a plain query of a live resource.
    let desc = unsafe { resource.GetDesc() };
    let bytes = if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        desc.Width
    } else if let Some(host) = host_if_initialized() {
        // SAFETY: a plain query on a live device.
        unsafe { host.device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes }
    } else {
        0
    };
    // All ones is the host's answer to a description it refuses.
    GivesBack::Bytes(usize::try_from(bytes).ok().filter(|&b| b != usize::MAX).unwrap_or(0))
}

/// Whether [`Host::sweep`] should run [`sweep`] before a submission starts.
#[inline]
pub(super) fn should_sweep_before_submit(behind: bool, now: u64, last_swept: u64) -> bool {
    !behind || now > last_swept + SWEEP_SETTLE_MS
}

/// `PALMLINE_POOL_VIEW_RECLAIM=1` (off by default): after the alias pool
/// was placed anew (a renderer reset: a change of resolution or frame
/// generation), host slots that still show a view the title has ended, of
/// a resource placed in an earlier placement, are made null, so that the
/// earlier placement's heap goes. Without it such a slot keeps that heap
/// (up to the pool's size of card memory) until the title writes the slot
/// again, which may be never.
fn pool_view_reclaim() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::on("PALMLINE_POOL_VIEW_RECLAIM"))
}

/// [`pool_view_reclaim`], before a submission starts with none in the air:
/// at most once a second, and only when views ended since the last pass or
/// the pool was placed anew. Every submission is held back meanwhile (the
/// idle retire gate), so no list runs while slots are written.
pub(super) fn reclaim_pool_views() {
    if !pool_view_reclaim() {
        return;
    }
    static LAST: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));
    let before = crate::regions::pool_placements();
    if before < 2 {
        return;
    }
    let now = now_ms();
    let ended = crate::descriptor::ended_count();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if !reclaim_due(*last, before, ended, now) {
        return;
    }
    let Some(_gate) = try_enter_idle_retire_gate() else { return };
    // A new placement reconsiders every slot (views ended before it was
    // superseded too); later passes only the entries ended since, while
    // the log still has them all.
    let entries = (last.0 == before).then(|| crate::descriptor::ended_in(last.1, ended)).flatten().map(|mut entries| {
        entries.sort_unstable();
        entries.dedup();
        entries
    });
    let count = crate::descriptor::reclaim_pool_views(before, entries.as_deref());
    if count > 0 || last.0 != before {
        tracing::info!(placement = before, count, "alias pool: ended views of earlier placements made null (PALMLINE_POOL_VIEW_RECLAIM)");
    }
    *last = (before, ended, now);
}

/// Whether a pass of [`reclaim_pool_views`] is due, the last one's
/// `(placement, ended count, time)` given: on a placement after the first
/// at once when it is new, else when views ended since and a second passed.
fn reclaim_due(last: (u64, u64, u64), placement: u64, ended: u64, now: u64) -> bool {
    placement >= 2 && (last.0 != placement || (last.1 != ended && now >= last.2 + 1000))
}

#[cfg(test)]
#[test]
fn reclaim_passes_on_a_new_placement_then_once_a_second_on_ended_views() {
    // The pool's first placement: nothing is superseded.
    assert!(!reclaim_due((0, 0, 0), 1, 5, 10_000));
    // A new placement: at once.
    assert!(reclaim_due((0, 0, 0), 2, 5, 10_000));
    assert!(reclaim_due((2, 5, 10_000), 3, 5, 10_100));
    // The same placement: only with views ended since, a second after the last.
    assert!(!reclaim_due((2, 5, 10_000), 2, 5, 20_000));
    assert!(!reclaim_due((2, 5, 10_000), 2, 9, 10_500));
    assert!(reclaim_due((2, 5, 10_000), 2, 9, 11_000));
}

/// Whether [`Host::sweep`] runs now: with no flights in the air, at once;
/// behind flights, once a second, or with `settle` (`PALMLINE_SWEEP_SETTLE=1`)
/// after [`SWEEP_SETTLE_MS`] as [`should_sweep_before_submit`] says.
pub(crate) fn sweep_due(behind: bool, settle: bool, now: u64, last_swept: u64) -> bool {
    if !behind || settle {
        should_sweep_before_submit(behind, now, last_swept)
    } else {
        now > last_swept + 1000
    }
}

/// Once a second, before a submission starts: lets go of what nothing
/// names any more (copies of windows of title memory).
pub(super) fn sweep() {
    tick();
    // Staged views, every few frames (`crate::descriptor::stage`).
    crate::descriptor::stage::sweep();
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 1000
        || LAST
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    crate::pipeline::save_lists_soon();
    // (the first time only: the trimmer of NVIDIA's shader cache views runs on its own)
    crate::drivercache::start();
    crate::shadow::let_go_idle();
    crate::ownedslab::trim_idle();
    crate::heaps::trim_idle_card_spare();
    let finished = finished();
    crate::shadow::trim_uploads(finished, now);
    crate::heapfeed::trim_uploads(finished, now);
    // Frame generation's copy textures, once it is off.
    crate::hudless::reclaim_idle_textures();
}

/// The number of the last submission finished (waited for, or landed).
pub(crate) fn finished() -> u64 {
    FINISHED.load(Ordering::Acquire)
}

/// The number of the last submission started.
pub(crate) fn started() -> u64 {
    STARTED.load(Ordering::Acquire)
}

/// Drops `object` once every submission running now has finished: at once
/// if none is.
pub(crate) fn retire<T: 'static>(object: T) {
    #[cfg(test)]
    super::run_retire_entry_hook();
    if let Some(_gate) = try_enter_idle_retire_gate() {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    let started = {
        let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let last_token = REGISTERING.load(Ordering::SeqCst) & REG_TOKEN_MASK;
        if last_token > win.retired_contiguous {
            RETIREMENTS[1].fetch_add(1, Ordering::Relaxed);
            win.pending_retired.push((last_token, Retired(Box::new(object))));
            return;
        }
        STARTED.load(Ordering::SeqCst)
    };
    if started <= FINISHED.load(Ordering::SeqCst) {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    let drop_now = {
        let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
        if started <= FINISHED.load(Ordering::SeqCst) {
            Some(object)
        } else {
            RETIREMENTS[1].fetch_add(1, Ordering::Relaxed);
            retired.push((started, Retired(Box::new(object))));
            RETIRED_QUEUED.fetch_add(1, Ordering::SeqCst);
            None
        }
    };
    if let Some(object) = drop_now {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
    }
}

/// Title textures' host copies the title let go off NVIDIA's cards, kept
/// [`texture_grace`] frames ([`retire_title_texture`]): the frame they were
/// let go in, the submissions started then, the moment ([`now_ms`]), its bytes, the copy.
static LATE: Mutex<Vec<Late>> = Mutex::new(Vec::new());

/// A let-go title texture's host copy in [`LATE`].
struct Late {
    frame: u64,
    started: u64,
    at_ms: u64,
    bytes: u64,
    _copy: Retired,
}

/// The frames a title texture's host copy stands after the title lets it go
/// (`PALMLINE_TEXTURE_GRACE`; by default 180 off NVIDIA's cards, none on
/// them). Two AMD runs removed the device with a page fault in the
/// ray-traced lighting's dispatches, the second at the bytes of a title
/// texture the host had destroyed; on the console the title's memory stays
/// mapped after a release, and a view of it reads old bytes. The cause is
/// not found: a copy that stands a while longer covers a late read of it.
/// Read once the host card is known (0 before that, not kept).
fn texture_grace() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    if let Some(n) = N.get() {
        return *n;
    }
    let vendor = super::host_vendor();
    if vendor == 0 {
        return 0;
    }
    *N.get_or_init(|| {
        let n = grace_for(vendor, std::env::var("PALMLINE_TEXTURE_GRACE").ok().as_deref());
        if n > 0 {
            tracing::info!(
                frames = n,
                "title textures: their host copies stand that many frames after the title lets them go (PALMLINE_TEXTURE_GRACE)"
            );
        }
        n
    })
}

/// [`texture_grace`] for a card of `vendor` and the switch's `value`.
fn grace_for(vendor: u32, value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(if vendor == 0x10de { 0 } else { 180 })
}

/// The frames a title texture's host copy stands while the card's use is at or over its target
/// (`PALMLINE_TEXTURE_GRACE_FULL`, default 30; never more than [`texture_grace`]). Counted in
/// frames, the full grace is 90 s at 2 frames a second: Arc runs that slow kept 3-5 GB a minute of
/// let-go textures on the card after an upscaler change and went past their budget into
/// E_OUTOFMEMORY and the title's watchdog. 30 frames still cover a late read for a second at 30.
fn texture_grace_full() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| full_grace_for(std::env::var("PALMLINE_TEXTURE_GRACE_FULL").ok().as_deref()))
}

/// [`texture_grace_full`] for the switch's `value`.
fn full_grace_for(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(30)
}

/// Whether the card's last look found its use at or over the target: the full grace's time with
/// the card guard off (`crate::cardguard::hold`, which goes by its own level otherwise).
fn tight_now(figures: Option<crate::cardmem::Figures>) -> bool {
    figures.is_some_and(|f| f.budget != 0 && f.used >= f.target())
}

/// [`retire`] for a title texture's host copy the title let go: with
/// [`texture_grace`], dropped that many frames later and once every
/// submission running now has finished. `say`: what to log of it, if
/// anything (`crate::resource`: the large targets, depth and unordered
/// textures, off NVIDIA's cards). `bytes`: what the copy holds of the card, counted when the card
/// guard frees it early (`crate::cardguard`).
pub(crate) fn retire_title_texture<T: 'static>(object: T, bytes: u64, say: impl FnOnce() -> Option<String>) {
    let grace = texture_grace();
    if grace == 0 {
        retire(object);
        return;
    }
    let frame = crate::frame::current();
    if let Some(what) = say() {
        tracing::info!(frame, grace, "title texture let go by the title, its host copy kept a while: {what}");
    }
    let started = STARTED.load(Ordering::Acquire);
    let late = Late { frame, started, at_ms: now_ms(), bytes, _copy: Retired(Box::new(object)) };
    LATE.lock().unwrap_or_else(|e| e.into_inner()).push(late);
}

/// Drops the title textures' copies past their hold whose submissions have finished
/// ([`retire_title_texture`]): the whole grace, or less while the card is past its target or its
/// budget (`crate::cardguard::hold`). Those let go before their whole grace are counted there.
fn bury_late(finished: u64) {
    let done: Vec<Late> = {
        let mut late = LATE.lock().unwrap_or_else(|e| e.into_inner());
        if late.is_empty() {
            return;
        }
        let (now, at) = (crate::frame::current(), now_ms());
        let grace = texture_grace();
        let hold = crate::cardguard::hold(grace, texture_grace_full(), tight_now(crate::cardmem::last_figures()));
        let (done, keep): (Vec<Late>, Vec<Late>) = std::mem::take(&mut *late)
            .into_iter()
            .partition(|l| l.started <= finished && hold.past(l.frame, l.at_ms, now, at));
        *late = keep;
        for l in done.iter().filter(|l| l.frame.saturating_add(grace) > now) {
            crate::cardguard::freed_early(l.bytes);
        }
        done
    };
    drop(done);
}

/// The bytes of the let-go title textures' host copies standing now ([`LATE`]).
pub(crate) fn late_bytes() -> u64 {
    LATE.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|l| l.bytes).sum()
}

/// [`bury_late`] now, for what the last finished submission allows: the card guard's, which frees
/// the copies while no submission finishes (`crate::cardguard`).
pub(crate) fn bury_late_now() {
    bury_late(finished());
}

/// Bounded background reaper for release-only GPU objects (upload buffers,
/// shadow Arcs) whose `Drop` performs only COM `Release()` / memory free —
/// never completion side effects such as `rt::Remake`.
pub(super) struct ReleaseEntry {
    pub(super) at: u64,
    pub(super) entries: usize,
    pub(super) bytes: usize,
    pub(super) object: Box<dyn ReleasePayload>,
}

// Keep one completion stamp per group. Only move a bounded prefix when
// admission is partial, leaving the original allocation with the inline tail.
pub(super) trait ReleasePayload: Send {
    fn take_prefix(&mut self, _count: usize) -> Option<Box<dyn ReleasePayload>> {
        None
    }

    /// What dropping it gives back, asked once its submission has finished
    /// ([`bury_within`]).
    fn gives_back(&self) -> GivesBack {
        GivesBack::AsRetired
    }
}

/// What dropping a [`ReleasePayload`] gives back.
pub(super) enum GivesBack {
    /// The bytes it was retired with.
    AsRetired,
    /// Nothing: others hold the object too, and the drop counts one down.
    Nothing,
    /// So many bytes (0: not known).
    Bytes(usize),
}

impl<T: Send> ReleasePayload for [T; 1] {}

/// One of several references to a host resource ([`retire_reference`]).
struct Reference(ID3D12Resource);

impl ReleasePayload for Reference {
    fn gives_back(&self) -> GivesBack {
        gives_back(&self.0)
    }
}

fn release_prefix<T>(items: &mut std::vec::IntoIter<T>, count: usize) -> std::vec::IntoIter<T> {
    items.take(count).collect::<Vec<_>>().into_iter()
}

impl<T: Send + 'static> ReleasePayload for std::vec::IntoIter<T> {
    fn take_prefix(&mut self, count: usize) -> Option<Box<dyn ReleasePayload>> {
        Some(Box::new(release_prefix(self, count)))
    }
}

impl<A: Send + 'static, B: Send + 'static, C: Send + 'static> ReleasePayload
    for (std::vec::IntoIter<A>, std::vec::IntoIter<B>, std::vec::IntoIter<C>)
{
    fn take_prefix(&mut self, count: usize) -> Option<Box<dyn ReleasePayload>> {
        let a = release_prefix(&mut self.0, count);
        let b = release_prefix(&mut self.1, count - a.len());
        let c = release_prefix(&mut self.2, count - a.len() - b.len());
        Some(Box::new((a, b, c)))
    }
}

pub(super) static RETIRED_RELEASE: Mutex<Vec<ReleaseEntry>> = Mutex::new(Vec::new());
/// Admission charges currently held by `palmline-reaper`; batches that
/// would push charges over their caller's limit (`REAPER_BYTE_BUDGET`, or
/// `REAPER_RELAY_BYTE_LIMIT` at a landing) or queued items over
/// `REAPER_ENTRY_BUDGET` drop excess inline.
static REAPER_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REAPER_ENTRIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REAPER_PEAK_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REAPER_PEAK_ENTRIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REAPER_OLDEST_AGE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REAPER_PENDING_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REAPER_PENDING_TIMESTAMPS: Mutex<std::collections::VecDeque<(u64, std::time::Instant)>> =
    Mutex::new(std::collections::VecDeque::new());

const REAPER_BYTE_BUDGET: usize = 64 * 1024 * 1024;
/// The most the reaper is charged with at a landing. Every later landing, and
/// what the title waits for in it, stands behind a release the relay makes
/// itself, so a landing's burst queues past [`REAPER_BYTE_BUDGET`]. Past this
/// the relay releases after all: with the reaper kept off the processor, what
/// waits for it may not go on growing in the card's memory.
pub(super) const REAPER_RELAY_BYTE_LIMIT: usize = 4 * REAPER_BYTE_BUDGET;
const REAPER_ENTRY_BUDGET: usize = 4096;
/// Objects [`bury_within`] released itself since the last [`reaper_line`], the
/// reaper having no room for them.
static REAPER_NO_ROOM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const MIN_ENTRY_BYTES: usize = 4096;
// Allow at most two 32-item descriptor bursts across queued and in-flight
// work. Charging 1 MiB per unknown item against the same budget makes sized
// work reduce that allowance too. This limits count, not physical allocation size.
const UNKNOWN_ENTRY_BYTES: usize = REAPER_BYTE_BUDGET / 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReaperStats {
    pub(crate) queued_entries: usize,
    pub(crate) accounted_bytes: usize,
    pub(crate) peak_entries: usize,
    pub(crate) peak_bytes: usize,
    pub(crate) oldest_age_ms: u64,
    pub(crate) peak_oldest_age_ms: u64,
}

#[inline]
fn reaper_entry_charge(entries: usize, bytes: usize) -> (usize, usize) {
    let entries = entries.max(1);
    if bytes == 0 {
        return (entries, entries.saturating_mul(UNKNOWN_ENTRY_BYTES));
    }
    let min_bytes = entries.saturating_mul(MIN_ENTRY_BYTES);
    (entries, bytes.max(min_bytes))
}

pub(crate) fn reaper_stats() -> ReaperStats {
    let pending = REAPER_PENDING_TIMESTAMPS.lock().unwrap_or_else(|e| e.into_inner());
    let queued_entries = REAPER_ENTRIES.load(Ordering::Acquire);
    let accounted_bytes = REAPER_BYTES.load(Ordering::Acquire);
    let peak_entries = REAPER_PEAK_ENTRIES.load(Ordering::Acquire).max(queued_entries);
    let peak_bytes = REAPER_PEAK_BYTES.load(Ordering::Acquire).max(accounted_bytes);
    let oldest_age_ms = pending
        .iter()
        .map(|(_, t)| t.elapsed().as_millis() as u64)
        .max()
        .unwrap_or(0);
    drop(pending);
    let peak_oldest_age_ms = REAPER_OLDEST_AGE_MS
        .fetch_max(oldest_age_ms, Ordering::Relaxed)
        .max(oldest_age_ms);
    ReaperStats {
        queued_entries,
        accounted_bytes,
        peak_entries,
        peak_bytes,
        oldest_age_ms,
        peak_oldest_age_ms,
    }
}

/// For the frame-rate line: the objects released by the thread that buried
/// them as the reaper had no room ([`REAPER_NO_ROOM`]); no line where none was.
pub(super) fn reaper_line() {
    let objects = REAPER_NO_ROOM.swap(0, Ordering::Relaxed);
    if objects == 0 {
        return;
    }
    let now = reaper_stats();
    tracing::info!(
        "host objects let go: {objects} since the last line released by the thread that finished their submission, as \
         the releasing thread had no room; waiting for that thread now: {} objects charged {} MB, the oldest for {} ms \
         (at most {} objects, {} MB and {} ms so far)",
        now.queued_entries,
        now.accounted_bytes >> 20,
        now.oldest_age_ms,
        now.peak_entries,
        now.peak_bytes >> 20,
        now.peak_oldest_age_ms,
    );
}

pub(crate) fn retire_release<T: Send + 'static>(bytes: usize, object: T) {
    retire_release_payload(1, bytes, [object]);
}

/// [`retire`] for one reference to a resource others may hold too (a view
/// slot's). Only the last one's drop frees memory, and which is the last shows
/// when the submission has finished: that one goes to the reaper with the
/// resource's size, the others are dropped where they are found.
pub(crate) fn retire_reference(resource: ID3D12Resource) {
    retire_release_payload(1, 0, Reference(resource));
}

/// Retire a release-only batch after in-flight submissions, charging each item to the reaper.
pub(crate) fn retire_release_many<T: Send + 'static>(entries: usize, bytes: usize, object: Vec<T>) {
    debug_assert_eq!(entries, object.len());
    retire_release_payload(object.len(), bytes, object.into_iter());
}

pub(crate) fn retire_release_payload(entries: usize, bytes: usize, object: impl ReleasePayload + 'static) {
    let entries = entries.max(1);
    #[cfg(test)]
    super::run_retire_entry_hook();
    if let Some(_gate) = try_enter_idle_retire_gate() {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    let started = {
        let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let last_token = REGISTERING.load(Ordering::SeqCst) & REG_TOKEN_MASK;
        if last_token > win.retired_contiguous {
            RETIREMENTS[1].fetch_add(1, Ordering::Relaxed);
            win.pending_release.push(ReleaseEntry {
                at: last_token,
                entries,
                bytes,
                object: Box::new(object),
            });
            return;
        }
        STARTED.load(Ordering::SeqCst)
    };
    if started <= FINISHED.load(Ordering::SeqCst) {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    let drop_now = {
        let mut retired = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
        if started <= FINISHED.load(Ordering::SeqCst) {
            Some(object)
        } else {
            RETIREMENTS[1].fetch_add(1, Ordering::Relaxed);
            retired.push(ReleaseEntry {
                at: started,
                entries,
                bytes,
                object: Box::new(object),
            });
            RETIRED_QUEUED.fetch_add(1, Ordering::SeqCst);
            None
        }
    };
    if let Some(object) = drop_now {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
    }
}

struct ReaperBatch {
    seq: u64,
    entries: usize,
    bytes: usize,
    enqueued_at: std::time::Instant,
    items: Vec<ReleaseEntry>,
}

enum EnqueueResult {
    Queued,
    OverBudget(Vec<ReleaseEntry>),
    ChannelRejected(Vec<ReleaseEntry>),
}

fn reaper_try_enqueue(
    tx: &std::sync::mpsc::SyncSender<ReaperBatch>,
    items: Vec<ReleaseEntry>,
    entries: usize,
    bytes: usize,
    byte_limit: usize,
) -> EnqueueResult {
    let mut pending = REAPER_PENDING_TIMESTAMPS.lock().unwrap_or_else(|e| e.into_inner());
    reaper_try_enqueue_locked(tx, &mut pending, items, entries, bytes, byte_limit)
}

fn reaper_try_enqueue_locked(
    tx: &std::sync::mpsc::SyncSender<ReaperBatch>,
    pending: &mut std::collections::VecDeque<(u64, std::time::Instant)>,
    items: Vec<ReleaseEntry>,
    entries: usize,
    bytes: usize,
    byte_limit: usize,
) -> EnqueueResult {
    if items.is_empty() {
        return EnqueueResult::Queued;
    }
    if entries > REAPER_ENTRY_BUDGET || bytes > byte_limit {
        return EnqueueResult::OverBudget(items);
    }
    let cur_entries = REAPER_ENTRIES.load(Ordering::Acquire);
    let cur_bytes = REAPER_BYTES.load(Ordering::Acquire);
    let Some(next_entries) = cur_entries.checked_add(entries) else {
        return EnqueueResult::OverBudget(items);
    };
    let Some(next_bytes) = cur_bytes.checked_add(bytes) else {
        return EnqueueResult::OverBudget(items);
    };
    if next_entries > REAPER_ENTRY_BUDGET || next_bytes > byte_limit {
        return EnqueueResult::OverBudget(items);
    }
    let seq = REAPER_PENDING_SEQ.fetch_add(1, Ordering::Relaxed);
    let now = std::time::Instant::now();
    REAPER_ENTRIES.store(next_entries, Ordering::Release);
    REAPER_BYTES.store(next_bytes, Ordering::Release);
    pending.push_back((seq, now));
    match tx.try_send(ReaperBatch {
        seq,
        entries,
        bytes,
        enqueued_at: now,
        items,
    }) {
        Ok(()) => {
            REAPER_PEAK_ENTRIES.fetch_max(next_entries, Ordering::Relaxed);
            REAPER_PEAK_BYTES.fetch_max(next_bytes, Ordering::Relaxed);
            EnqueueResult::Queued
        }
        Err(
            std::sync::mpsc::TrySendError::Full(batch)
            | std::sync::mpsc::TrySendError::Disconnected(batch),
        ) => {
            if let Some(pos) = pending.iter().rposition(|&(s, _)| s == batch.seq) {
                pending.remove(pos);
            }
            REAPER_BYTES.fetch_sub(batch.bytes, Ordering::AcqRel);
            REAPER_ENTRIES.fetch_sub(batch.entries, Ordering::AcqRel);
            EnqueueResult::ChannelRejected(batch.items)
        }
    }
}

fn reaper_tx() -> Option<&'static std::sync::mpsc::SyncSender<ReaperBatch>> {
    static TX: OnceLock<Option<std::sync::mpsc::SyncSender<ReaperBatch>>> =
        OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<ReaperBatch>(64);
        std::thread::Builder::new()
            .name("palmline-reaper".into())
            .spawn(move || {
                #[cfg(windows)]
                unsafe {
                    use windows::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                    };
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                while let Ok(batch) = rx.recv() {
                    let ReaperBatch { seq, entries, bytes, enqueued_at, items } = batch;
                    {
                        let _zone = palmline_tracy::zone_fine!("reaper: a batch released", "{entries} objects");
                        drop(items);
                    }
                    let age_ms = enqueued_at.elapsed().as_millis() as u64;
                    let mut pending = REAPER_PENDING_TIMESTAMPS.lock().unwrap_or_else(|e| e.into_inner());
                    REAPER_OLDEST_AGE_MS.fetch_max(age_ms, Ordering::Relaxed);
                    if let Some(pos) = pending.iter().position(|&(s, _)| s == seq) {
                        pending.remove(pos);
                    }
                    REAPER_BYTES.fetch_sub(bytes, Ordering::AcqRel);
                    REAPER_ENTRIES.fetch_sub(entries, Ordering::AcqRel);
                }
            })
            .inspect_err(|e| {
                tracing::warn!(error = %e, "retiring: no palmline-reaper thread; finished releases are dropped inline")
            })
            .ok()
            .map(|_| tx)
    })
    .as_ref()
}

/// [`bury_within`] the reaper's shared budget: for the thread that submits,
/// whose own releases are what keeps it from getting ahead of the reaper.
pub(super) fn bury(finished: u64) {
    bury_within(finished, REAPER_BYTE_BUDGET);
}

/// Drops what waited for submissions up to `finished`.
/// `RETIRED` (which may hold completion actions like `rt::Remake`) is always
/// dropped synchronously before returning; `RETIRED_RELEASE` (release-only COM
/// uploads/textures/shadows) is handed to the bounded `palmline-reaper` worker when
/// enabled and while the reaper's charge stays within `byte_limit` and
/// `REAPER_ENTRY_BUDGET`, falling back to inline drop for the excess.
pub(super) fn bury_within(finished: u64, byte_limit: usize) {
    thread_local! {
        static BURY_RETIRED_SCRATCH: std::cell::RefCell<(Vec<(u64, Retired)>, Vec<(u64, Retired)>)> =
            const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
        static BURY_RELEASE_SCRATCH: std::cell::RefCell<(Vec<ReleaseEntry>, Vec<ReleaseEntry>)> =
            const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    bury_late(finished);
    let (mut keep, mut done) = BURY_RETIRED_SCRATCH.with(|c| std::mem::take(&mut *c.borrow_mut()));
    {
        let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
        drain_ready_in_place(&mut retired, &mut keep, &mut done, |(at, _)| *at <= finished);
        if !done.is_empty() {
            RETIRED_QUEUED.fetch_sub(done.len(), Ordering::SeqCst);
        }
    }
    if !done.is_empty() {
        let _zone = palmline_tracy::zone_fine!("bury: retired objects dropped here", "{} objects", done.len());
        done.clear();
    }
    BURY_RETIRED_SCRATCH.with(|c| {
        let mut slot = c.borrow_mut();
        if keep.capacity() > slot.0.capacity() {
            slot.0 = keep;
        }
        if done.capacity() > slot.1.capacity() {
            slot.1 = done;
        }
    });

    let (mut rel_keep, mut release_done) =
        BURY_RELEASE_SCRATCH.with(|c| std::mem::take(&mut *c.borrow_mut()));
    {
        let mut retired = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
        drain_ready_in_place(&mut retired, &mut rel_keep, &mut release_done, |entry| entry.at <= finished);
        if !release_done.is_empty() {
            RETIRED_QUEUED.fetch_sub(release_done.len(), Ordering::SeqCst);
        }
    }
    let recycled = if release_done.is_empty() {
        release_done
    } else if crate::perf_flags::opt_release_held() && let Some(tx) = reaper_tx() {
        {
            let _zone = palmline_tracy::zone_fine!(
                "bury: shared references dropped here",
                "of {} entries",
                release_done.len()
            );
            // In order, each dropped as it is found: of several references to
            // one resource that end here, the last is then seen as such.
            release_done.retain_mut(|entry| match entry.object.gives_back() {
                GivesBack::AsRetired => true,
                GivesBack::Nothing => false,
                GivesBack::Bytes(bytes) => {
                    entry.bytes = bytes;
                    true
                }
            });
        }
        if release_done.is_empty() {
            release_done
        } else {
            let _zone = palmline_tracy::zone_fine!("bury: releases handed to the reaper", "{} entries", release_done.len());
            bury_release_with(tx, release_done, byte_limit)
        }
    } else {
        let _zone = palmline_tracy::zone_fine!("bury: releases dropped here, no reaper", "{} entries", release_done.len());
        release_done.clear();
        release_done
    };
    BURY_RELEASE_SCRATCH.with(|c| {
        let mut slot = c.borrow_mut();
        if rel_keep.capacity() > slot.0.capacity() {
            slot.0 = rel_keep;
        }
        if recycled.capacity() > slot.1.capacity() {
            slot.1 = recycled;
        }
    });
}

/// Marks GPU submission `stamp` as in flight so [`retire`] defers drops until
/// [`test_finish_submission`] advances `FINISHED` and buries them. Intended
/// for isolated single-test child processes.
#[cfg(test)]
pub(crate) fn test_mark_submission_started(stamp: u64) {
    STARTED.store(stamp, Ordering::SeqCst);
}

/// Advances `FINISHED` to `stamp` and synchronously drops objects retired up
/// to `stamp` via [`bury`]. Intended for isolated single-test child processes.
#[cfg(test)]
pub(crate) fn test_finish_submission(stamp: u64) {
    FINISHED.store(stamp, Ordering::SeqCst);
    bury(stamp);
}

#[cfg(test)]
thread_local! {
    static REAPER_SPLIT_STAMPS: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// Drops `excess`, which the reaper had no room for, on this thread, and
/// counts it ([`REAPER_NO_ROOM`]). Called with no lock held.
fn drop_excess(excess: &mut Vec<ReleaseEntry>) {
    if excess.is_empty() {
        return;
    }
    let objects = excess.iter().map(|entry| entry.entries).sum::<usize>();
    REAPER_NO_ROOM.fetch_add(objects as u64, Ordering::Relaxed);
    let _zone = palmline_tracy::zone_fine!("bury: releases without room in the reaper dropped here", "{objects} objects");
    excess.clear();
}

/// Hands `release_done` to the reaper behind `tx` as far as its charge stays
/// within `byte_limit` and [`REAPER_ENTRY_BUDGET`], and drops the rest here.
/// Gives back an empty list to use again.
fn bury_release_with(
    tx: &std::sync::mpsc::SyncSender<ReaperBatch>,
    mut release_done: Vec<ReleaseEntry>,
    byte_limit: usize,
) -> Vec<ReleaseEntry> {
    let mut batch_entries = 0usize;
    let mut batch_bytes = 0usize;
    for entry in &release_done {
        let (e_entries, e_bytes) = reaper_entry_charge(entry.entries, entry.bytes);
        batch_entries = batch_entries.saturating_add(e_entries);
        batch_bytes = batch_bytes.saturating_add(e_bytes);
    }
    if batch_entries <= REAPER_ENTRY_BUDGET && batch_bytes <= byte_limit {
        match reaper_try_enqueue(tx, release_done, batch_entries, batch_bytes, byte_limit) {
            EnqueueResult::Queued => return Vec::new(),
            EnqueueResult::ChannelRejected(mut batch) => {
                drop_excess(&mut batch);
                return batch;
            }
            EnqueueResult::OverBudget(returned) => {
                release_done = returned;
            }
        }
    }
    // Partial budget admission: offload entries that fit within remaining
    // REAPER_ENTRY_BUDGET and `byte_limit` using the same per-item
    // charges as the whole-batch path. Drop only over-budget excess inline.
    let mut offload = Vec::new();
    let mut inline = Vec::new();
    let mut rejected = Vec::new();
    {
        let mut pending = REAPER_PENDING_TIMESTAMPS.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur_entries = REAPER_ENTRIES.load(Ordering::Acquire);
        let mut cur_bytes = REAPER_BYTES.load(Ordering::Acquire);
        let mut reserved_entries = 0usize;
        let mut reserved_bytes = 0usize;
        for mut entry in release_done.drain(..) {
            // As in reap_now, keep the full byte charge for a sized prefix.
            let free_bytes = byte_limit.saturating_sub(cur_bytes);
            let unit = if entry.bytes == 0 { UNKNOWN_ENTRY_BYTES } else { MIN_ENTRY_BYTES };
            let fit = REAPER_ENTRY_BUDGET.saturating_sub(cur_entries).min(free_bytes / unit);
            if fit > 0 && fit < entry.entries && entry.bytes <= free_bytes
                && let Some(prefix) = entry.object.take_prefix(fit)
            {
                let tail = std::mem::replace(&mut entry.object, prefix);
                inline.push(ReleaseEntry {
                    at: entry.at,
                    entries: entry.entries - fit,
                    bytes: entry.bytes,
                    object: tail,
                });
                entry.entries = fit;
                #[cfg(test)]
                REAPER_SPLIT_STAMPS.set(Some((entry.at, inline.last().unwrap().at)));
            }
            let (e_entries, e_bytes) = reaper_entry_charge(entry.entries, entry.bytes);
            if let (Some(next_entries), Some(next_bytes)) =
                (cur_entries.checked_add(e_entries), cur_bytes.checked_add(e_bytes))
                && next_entries <= REAPER_ENTRY_BUDGET
                && next_bytes <= byte_limit
            {
                cur_entries = next_entries;
                cur_bytes = next_bytes;
                reserved_entries = reserved_entries.saturating_add(e_entries);
                reserved_bytes = reserved_bytes.saturating_add(e_bytes);
                offload.push(entry);
            } else {
                inline.push(entry);
            }
        }
        if !offload.is_empty() {
            let seq = REAPER_PENDING_SEQ.fetch_add(1, Ordering::Relaxed);
            let now = std::time::Instant::now();
            REAPER_ENTRIES.store(cur_entries, Ordering::Release);
            REAPER_BYTES.store(cur_bytes, Ordering::Release);
            pending.push_back((seq, now));
            match tx.try_send(ReaperBatch {
                seq,
                entries: reserved_entries,
                bytes: reserved_bytes,
                enqueued_at: now,
                items: offload,
            }) {
                Ok(()) => {
                    REAPER_PEAK_ENTRIES.fetch_max(cur_entries, Ordering::Relaxed);
                    REAPER_PEAK_BYTES.fetch_max(cur_bytes, Ordering::Relaxed);
                }
                Err(
                    std::sync::mpsc::TrySendError::Full(batch)
                    | std::sync::mpsc::TrySendError::Disconnected(batch),
                ) => {
                    if let Some(pos) = pending.iter().rposition(|&(s, _)| s == batch.seq) {
                        pending.remove(pos);
                    }
                    REAPER_BYTES.fetch_sub(batch.bytes, Ordering::AcqRel);
                    REAPER_ENTRIES.fetch_sub(batch.entries, Ordering::AcqRel);
                    rejected = batch.items;
                }
            }
        }
    }
    drop_excess(&mut rejected);
    drop_excess(&mut inline);
    release_done
}

/// Offload the fitting prefix of a settled batch and drop the rest inline.
pub(crate) fn reap_now<T: Send + 'static>(bytes: usize, object: Vec<T>) {
    if object.is_empty() || !crate::perf_flags::opt_release_held() {
        return;
    }
    let Some(tx) = reaper_tx() else { return };
    let mut pending = REAPER_PENDING_TIMESTAMPS.lock().unwrap_or_else(|e| e.into_inner());
    let free_entries = REAPER_ENTRY_BUDGET.saturating_sub(REAPER_ENTRIES.load(Ordering::Acquire));
    let free_bytes = REAPER_BYTE_BUDGET.saturating_sub(REAPER_BYTES.load(Ordering::Acquire));
    // A nonzero size describes the whole vector. Keep that full charge even
    // for a prefix, since we cannot infer the distribution of backing sizes.
    let unit = if bytes == 0 { UNKNOWN_ENTRY_BYTES } else { MIN_ENTRY_BYTES };
    let entries = object.len().min(free_entries).min(free_bytes / unit);
    if entries == 0 || bytes > free_bytes {
        return;
    }
    let (_, charged_bytes) = reaper_entry_charge(entries, bytes);
    // Move only the bounded prefix, never copy or shift a large excess tail.
    let mut excess;
    let prefix = if entries == object.len() {
        object
    } else {
        excess = object.into_iter();
        excess.by_ref().take(entries).collect()
    };
    let entry = ReleaseEntry { at: 0, entries, bytes, object: Box::new(prefix.into_iter()) };
    let result =
        reaper_try_enqueue_locked(tx, &mut pending, vec![entry], entries, charged_bytes, REAPER_BYTE_BUDGET);
    drop(pending);
    // Channel rejection and excess items must run destructors outside the lock.
    drop(result);
}

/// Objects [`retire`] dropped at once (no submission was running) and
/// kept until a running submission finished, since the start.
pub(super) static RETIREMENTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// For the memory line (`crate::shadow::memory_line`): the objects that
/// wait for a submission to finish now ([`RETIRED`], [`RETIRED_RELEASE`],
/// and any pre-[`STARTED`] [`SUBMIT_WINDOW`] items).
///
/// Lock-free when truly idle: masking [`REGISTERING`] to active submitter
/// count plus monotonic token (`ACTIVE_OR_TOKEN_MASK`) ignores concurrent idle
/// retire-gate depth; if `reg_count == 0` both before and after observing
/// `RETIRED_QUEUED == 0` with identical registration token, no submitter was
/// active or entered anywhere in that interval, so `SUBMIT_WINDOW` and
/// in-transit batches were empty at the instant `RETIRED_QUEUED == 0` was read.
pub(crate) fn retired_waiting() -> usize {
    const ACTIVE_OR_TOKEN_MASK: u64 = REG_COUNT_MASK | REG_TOKEN_MASK;
    let reg = REGISTERING.load(Ordering::SeqCst) & ACTIVE_OR_TOKEN_MASK;
    if reg_count(reg) == 0
        && RETIRED_QUEUED.load(Ordering::SeqCst) == 0
        && (REGISTERING.load(Ordering::SeqCst) & ACTIVE_OR_TOKEN_MASK) == reg
    {
        return 0;
    }
    let pending = if reg_count(reg) == 0
        && (REGISTERING.load(Ordering::SeqCst) & ACTIVE_OR_TOKEN_MASK) == reg
    {
        0
    } else {
        let win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        win.pending_retired.len() + win.pending_release.len()
    };
    let retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner()).len();
    let release = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner()).len();
    retired + release + pending
}

#[cfg(test)]
mod reaper_tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Mutex};
    use std::time::{Duration, Instant};

    use super::*;
    use super::super::*;
    use super::super::submit::execute_own_retirement_tests::{FlagOnDrop, StateGuard, wait_for_flag};

    fn wait_for_reaper_drained() {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let stats = reaper_stats();
            if stats.queued_entries == 0 && stats.accounted_bytes == 0 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for palmline-reaper drain: {stats:?}"
            );
            std::thread::yield_now();
        }
    }

    fn reset_reaper_peaks_for_test() {
        REAPER_PEAK_BYTES.store(0, Ordering::SeqCst);
        REAPER_PEAK_ENTRIES.store(0, Ordering::SeqCst);
        REAPER_OLDEST_AGE_MS.store(0, Ordering::SeqCst);
    }

    struct CountDrop(Arc<AtomicUsize>);
    impl Drop for CountDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct GateDrop {
        entered: Arc<Barrier>,
        release: Arc<Barrier>,
    }
    impl Drop for GateDrop {
        fn drop(&mut self) {
            self.entered.wait();
            self.release.wait();
        }
    }

    #[test]
    fn texture_grace_is_off_on_nvidia_and_180_frames_elsewhere_unless_set() {
        assert_eq!(super::grace_for(0x10de, None), 0);
        assert_eq!(super::grace_for(0x1002, None), 180);
        assert_eq!(super::grace_for(0x8086, None), 180);
        assert_eq!(super::grace_for(0x10de, Some("60")), 60);
        assert_eq!(super::grace_for(0x1002, Some(" 0 ")), 0);
        assert_eq!(super::grace_for(0x1002, Some("x")), 180);
        assert_eq!(super::full_grace_for(None), 30);
        assert_eq!(super::full_grace_for(Some(" 60 ")), 60);
        assert_eq!(super::full_grace_for(Some("x")), 30);
        assert!(!super::tight_now(None), "no figures: the whole grace");
    }

    #[test]
    fn bury_retains_in_place_and_preserves_queue_capacity() {
        let _state = StateGuard::enter(400, 400);

        // Verify `drain_ready_in_place` preserves backing pointer/capacity across partial drains.
        let mut list: Vec<(u64, usize)> = Vec::with_capacity(64);
        let orig_ptr = list.as_ptr();
        let orig_cap = list.capacity();
        list.extend([(10, 1), (20, 2), (12, 3), (30, 4), (15, 5)]);
        let mut keep = Vec::new();
        let mut done = Vec::new();

        // No item ready -> untouched, zero moves.
        drain_ready_in_place(&mut list, &mut keep, &mut done, |&(at, _)| at <= 5);
        assert!(done.is_empty());
        assert_eq!(list, vec![(10, 1), (20, 2), (12, 3), (30, 4), (15, 5)]);
        assert_eq!(list.as_ptr(), orig_ptr);
        assert_eq!(list.capacity(), orig_cap);

        // Partial drain (`at <= 15`) keeps unready items in order and preserves buffer capacity.
        drain_ready_in_place(&mut list, &mut keep, &mut done, |&(at, _)| at <= 15);
        assert_eq!(done, vec![(10, 1), (12, 3), (15, 5)]);
        assert_eq!(list, vec![(20, 2), (30, 4)]);
        assert!(keep.is_empty());
        assert_eq!(list.as_ptr(), orig_ptr);
        assert_eq!(list.capacity(), orig_cap);

        // End-to-end `bury()` preserves capacity on both `RETIRED` and `RETIRED_RELEASE`.
        let r_cap = {
            let mut r = RETIRED.lock().unwrap();
            r.reserve(64);
            r.capacity()
        };
        let rr_cap = {
            let mut rr = RETIRED_RELEASE.lock().unwrap();
            rr.reserve(64);
            rr.capacity()
        };

        STARTED.store(402, Ordering::SeqCst);
        let drop_401 = Arc::new(AtomicBool::new(false));
        let drop_402 = Arc::new(AtomicBool::new(false));
        let rel_401 = Arc::new(AtomicBool::new(false));
        let rel_402 = Arc::new(AtomicBool::new(false));
        {
            let mut r = RETIRED.lock().unwrap();
            r.push((401, Retired(Box::new(FlagOnDrop(Arc::clone(&drop_401))))));
            r.push((402, Retired(Box::new(FlagOnDrop(Arc::clone(&drop_402))))));
        }
        {
            let mut rr = RETIRED_RELEASE.lock().unwrap();
            rr.push(ReleaseEntry {
                at: 401,
                entries: 1,
                bytes: 64,
                object: Box::new([FlagOnDrop(Arc::clone(&rel_401))]),
            });
            rr.push(ReleaseEntry {
                at: 402,
                entries: 1,
                bytes: 64,
                object: Box::new([FlagOnDrop(Arc::clone(&rel_402))]),
            });
        }
        RETIRED_QUEUED.store(4, Ordering::SeqCst);

        FINISHED.store(401, Ordering::SeqCst);
        bury(401);
        assert!(drop_401.load(Ordering::SeqCst));
        assert!(!drop_402.load(Ordering::SeqCst));
        assert!(wait_for_flag(&rel_401));
        assert!(!rel_402.load(Ordering::SeqCst));
        assert_eq!(retired_waiting(), 2);
        assert_eq!(RETIRED.lock().unwrap().capacity(), r_cap);
        assert_eq!(RETIRED_RELEASE.lock().unwrap().capacity(), rr_cap);

        FINISHED.store(402, Ordering::SeqCst);
        bury(402);
        assert!(drop_402.load(Ordering::SeqCst));
        assert!(wait_for_flag(&rel_402));
        assert_eq!(retired_waiting(), 0);
        assert_eq!(RETIRED.lock().unwrap().capacity(), r_cap);
        assert_eq!(RETIRED_RELEASE.lock().unwrap().capacity(), rr_cap);
    }

    #[test]
    fn reaper_mixed_prefix_crosses_collection_boundaries() {
        let drops = [(); 4].map(|_| Arc::new(AtomicUsize::new(0)));
        let item = |i: usize| CountDrop(drops[i].clone());
        let mut group = (
            vec![item(0)].into_iter(),
            vec![item(1), item(2)].into_iter(),
            vec![item(3)].into_iter(),
        );
        let prefix = group.take_prefix(2).unwrap();
        drop(group);
        assert_eq!(drops.each_ref().map(|n| n.load(Ordering::SeqCst)), [0, 0, 1, 1]);
        drop(prefix);
        assert_eq!(drops.each_ref().map(|n| n.load(Ordering::SeqCst)), [1; 4]);
    }

    #[test]
    fn reaper_tuple_split_preserves_completion_and_drops_tail_outside_lock() {
        struct Probe(Arc<AtomicUsize>, Arc<AtomicUsize>);
        impl Drop for Probe {
            fn drop(&mut self) {
                if REAPER_PENDING_TIMESTAMPS.try_lock().is_ok() {
                    self.1.fetch_add(1, Ordering::SeqCst);
                }
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let _state = StateGuard::enter(470, 470);
        wait_for_reaper_drained();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        reap_now(REAPER_BYTE_BUDGET - 2 * UNKNOWN_ENTRY_BYTES, vec![GateDrop {
            entered: entered.clone(),
            release: release.clone(),
        }]);
        entered.wait();

        let drops = [(); 4].map(|_| Arc::new(AtomicUsize::new(0)));
        let unlocked = Arc::new(AtomicUsize::new(0));
        let item = |i: usize| Probe(drops[i].clone(), unlocked.clone());
        let counts = || drops.each_ref().map(|n| n.load(Ordering::SeqCst));
        STARTED.store(471, Ordering::SeqCst);
        REAPER_SPLIT_STAMPS.set(None);
        retire_release_payload(4, 0, (
            vec![item(0)].into_iter(),
            vec![item(1), item(2)].into_iter(),
            vec![item(3)].into_iter(),
        ));
        bury(470);
        let before = counts();
        FINISHED.store(471, Ordering::SeqCst);
        bury(471);
        let stamps = REAPER_SPLIT_STAMPS.take();
        let inline = counts();
        let unlocked_tail = unlocked.load(Ordering::SeqCst);
        let stats = reaper_stats();
        release.wait();
        wait_for_reaper_drained();

        assert_eq!(before, [0; 4]);
        assert_eq!(stamps, Some((471, 471)));
        assert_eq!(inline, [0, 0, 1, 1]);
        assert_eq!(unlocked_tail, 2);
        assert_eq!(stats.queued_entries, 3);
        assert_eq!(stats.accounted_bytes, REAPER_BYTE_BUDGET);
        assert_eq!(counts(), [1; 4]);
    }

    #[test]
    fn reaper_grouped_unknown_releases_only_excess_inline_after_completion() {
        struct Probe(Arc<AtomicUsize>, Arc<AtomicBool>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.1.store(REAPER_PENDING_TIMESTAMPS.try_lock().is_ok(), Ordering::SeqCst);
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let _state = StateGuard::enter(470, 470);
        wait_for_reaper_drained();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        reap_now(63 * 1024 * 1024, vec![GateDrop {
            entered: entered.clone(),
            release: release.clone(),
        }]);
        entered.wait();

        let first = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(AtomicUsize::new(0));
        let counts = || (first.load(Ordering::SeqCst), last.load(Ordering::SeqCst));
        STARTED.store(471, Ordering::SeqCst);
        let unlocked = Arc::new(AtomicBool::new(false));
        retire_release_many(2, 0, vec![
            Probe(first.clone(), unlocked.clone()),
            Probe(last.clone(), unlocked.clone()),
        ]);
        bury(470);
        let before = counts();
        FINISHED.store(471, Ordering::SeqCst);
        bury(471);
        let inline = counts();
        let outside_lock = unlocked.load(Ordering::SeqCst);
        let stats = reaper_stats();
        release.wait();
        wait_for_reaper_drained();

        assert_eq!(before, (0, 0));
        assert_eq!(inline, (0, 1));
        assert!(outside_lock);
        assert_eq!(stats.queued_entries, 2);
        assert_eq!(stats.accounted_bytes, REAPER_BYTE_BUDGET);
        assert_eq!(counts(), (1, 1));
    }

    #[test]
    fn reaper_immediate_burst_queues_only_the_fitting_prefix() {
        let _state = StateGuard::enter(480, 480);
        wait_for_reaper_drained();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        reap_now(0, vec![GateDrop {
            entered: entered.clone(),
            release: release.clone(),
        }]);
        entered.wait();

        // One in flight and 32 queued leave room for 31 of the next 32.
        let first = Arc::new(AtomicUsize::new(0));
        reap_now(0, (0..32).map(|_| CountDrop(first.clone())).collect());
        let prefix = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(AtomicUsize::new(0));
        let mut burst: Vec<_> = (0..31).map(|_| CountDrop(prefix.clone())).collect();
        burst.push(CountDrop(last.clone()));
        reap_now(0, burst);
        let stats = reaper_stats();
        let inline = (
            first.load(Ordering::SeqCst),
            prefix.load(Ordering::SeqCst),
            last.load(Ordering::SeqCst),
        );
        release.wait();
        wait_for_reaper_drained();

        assert_eq!(inline, (0, 0, 1));
        assert_eq!(stats.queued_entries, 64);
        assert_eq!(stats.accounted_bytes, REAPER_BYTE_BUDGET);
        assert_eq!(first.load(Ordering::SeqCst), 32);
        assert_eq!(prefix.load(Ordering::SeqCst), 31);
        assert_eq!(last.load(Ordering::SeqCst), 1);
        assert_eq!(reaper_stats().accounted_bytes, 0);
    }

    #[test]
    fn reaper_unknown_batches_offload_until_shared_allowance_is_full() {
        let _state = StateGuard::enter(490, 490);
        wait_for_reaper_drained();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        STARTED.store(491, Ordering::SeqCst);
        retire_release(
            1,
            GateDrop {
                entered: entered.clone(),
                release: release.clone(),
            },
        );
        FINISHED.store(491, Ordering::SeqCst);
        bury(491);
        entered.wait();

        // The in-flight gate leaves room for 63 unknown items. Capture all
        // observations before unblocking the worker, then assert after drain.
        let burst = Arc::new(AtomicUsize::new(0));
        reap_now(0, (0..32).map(|_| CountDrop(burst.clone())).collect());
        let fenced = Arc::new(AtomicUsize::new(0));
        STARTED.store(492, Ordering::SeqCst);
        for _ in 0..32 {
            retire_release(0, CountDrop(fenced.clone()));
        }
        let before_fence = fenced.load(Ordering::SeqCst);
        FINISHED.store(492, Ordering::SeqCst);
        bury(492);
        let overflow = Arc::new(AtomicUsize::new(0));
        reap_now(0, vec![CountDrop(overflow.clone())]);
        let stats = reaper_stats();
        let inline = (
            burst.load(Ordering::SeqCst),
            fenced.load(Ordering::SeqCst),
            overflow.load(Ordering::SeqCst),
        );
        release.wait();
        wait_for_reaper_drained();

        assert_eq!(before_fence, 0);
        assert_eq!(inline, (0, 1, 1));
        assert_eq!(stats.queued_entries, 64);
        assert_eq!(stats.accounted_bytes, MIN_ENTRY_BYTES + 63 * UNKNOWN_ENTRY_BYTES);
        assert_eq!(burst.load(Ordering::SeqCst), 32);
        assert_eq!(fenced.load(Ordering::SeqCst), 32);
        assert_eq!(reaper_stats().accounted_bytes, 0);
    }

    #[test]
    fn reaper_zero_byte_batches_enforce_entry_and_byte_bounds() {
        let _state = StateGuard::enter(500, 500);
        wait_for_reaper_drained();
        reset_reaper_peaks_for_test();

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        STARTED.store(501, Ordering::SeqCst);
        retire_release(
            1,
            GateDrop {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            },
        );
        FINISHED.store(501, Ordering::SeqCst);
        bury(501);
        entered.wait();

        let stats_gate = reaper_stats();
        assert_eq!(stats_gate.queued_entries, 1);
        assert_eq!(stats_gate.accounted_bytes, MIN_ENTRY_BYTES);

        // 1. Large batch of individually sized wrappers: only
        //    `REAPER_ENTRY_BUDGET - 1` entries offload; overflow drops inline immediately.
        const BATCH: usize = REAPER_ENTRY_BUDGET + 905;
        let dropped = Arc::new(AtomicUsize::new(0));
        STARTED.store(503, Ordering::SeqCst);
        for _ in 0..BATCH {
            retire_release(1, CountDrop(Arc::clone(&dropped)));
        }
        FINISHED.store(503, Ordering::SeqCst);
        bury(503);

        let stats_full = reaper_stats();
        assert_eq!(stats_full.queued_entries, REAPER_ENTRY_BUDGET);
        assert_eq!(
            stats_full.accounted_bytes,
            REAPER_ENTRY_BUDGET * MIN_ENTRY_BYTES
        );
        assert!(stats_full.accounted_bytes <= REAPER_BYTE_BUDGET);
        assert_eq!(dropped.load(Ordering::SeqCst), BATCH - (REAPER_ENTRY_BUDGET - 1));

        // 2. Single large zero-byte `Vec` via `retire_release_many` exceeding `REAPER_ENTRY_BUDGET`
        //    must also drop inline immediately without sneaking past the entry cap.
        let vec_dropped = Arc::new(AtomicUsize::new(0));
        let big_vec: Vec<CountDrop> = (0..REAPER_ENTRY_BUDGET + 100)
            .map(|_| CountDrop(Arc::clone(&vec_dropped)))
            .collect();
        STARTED.store(504, Ordering::SeqCst);
        retire_release_many(big_vec.len(), 0, big_vec);
        FINISHED.store(504, Ordering::SeqCst);
        bury(504);

        assert_eq!(vec_dropped.load(Ordering::SeqCst), REAPER_ENTRY_BUDGET + 100);
        let stats_after_vec = reaper_stats();
        assert_eq!(stats_after_vec.queued_entries, REAPER_ENTRY_BUDGET);
        assert_eq!(
            stats_after_vec.accounted_bytes,
            REAPER_ENTRY_BUDGET * MIN_ENTRY_BYTES
        );

        release.wait();
        wait_for_reaper_drained();
        assert_eq!(dropped.load(Ordering::SeqCst), BATCH);

        // 3. Byte-budget bound: 24 MiB chunks stop at 64 MiB even when entry count is tiny.
        let entered2 = Arc::new(Barrier::new(2));
        let release2 = Arc::new(Barrier::new(2));
        STARTED.store(505, Ordering::SeqCst);
        retire_release(
            1,
            GateDrop {
                entered: Arc::clone(&entered2),
                release: Arc::clone(&release2),
            },
        );
        FINISHED.store(505, Ordering::SeqCst);
        bury(505);
        entered2.wait();

        let big_dropped = Arc::new(AtomicUsize::new(0));
        STARTED.store(506, Ordering::SeqCst);
        for _ in 0..3 {
            retire_release(24 * 1024 * 1024, CountDrop(Arc::clone(&big_dropped)));
        }
        FINISHED.store(506, Ordering::SeqCst);
        bury(506);

        let stats_bytes = reaper_stats();
        assert_eq!(stats_bytes.queued_entries, 3);
        assert_eq!(stats_bytes.accounted_bytes, 48 * 1024 * 1024 + MIN_ENTRY_BYTES);
        assert!(stats_bytes.accounted_bytes <= REAPER_BYTE_BUDGET);
        assert_eq!(big_dropped.load(Ordering::SeqCst), 1);

        release2.wait();
        wait_for_reaper_drained();
        assert_eq!(big_dropped.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn reaper_tracks_peak_entries_bytes_and_oldest_age() {
        let _state = StateGuard::enter(520, 520);
        wait_for_reaper_drained();
        reset_reaper_peaks_for_test();

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        STARTED.store(521, Ordering::SeqCst);
        retire_release(
            1,
            GateDrop {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            },
        );
        FINISHED.store(521, Ordering::SeqCst);
        bury(521);
        entered.wait();

        // Sleep briefly while the gate batch sits in `palmline-reaper`, then enqueue another batch.
        std::thread::sleep(Duration::from_millis(25));
        let dropped = Arc::new(AtomicUsize::new(0));
        STARTED.store(522, Ordering::SeqCst);
        for _ in 0..4 {
            retire_release(2 * 1024 * 1024, CountDrop(Arc::clone(&dropped)));
        }
        retire_release(1, CountDrop(Arc::clone(&dropped)));
        FINISHED.store(522, Ordering::SeqCst);
        bury(522);

        let mid = reaper_stats();
        assert_eq!(mid.queued_entries, 6);
        assert_eq!(mid.accounted_bytes, 8 * 1024 * 1024 + 2 * MIN_ENTRY_BYTES);
        assert_eq!(mid.peak_entries, 6);
        assert_eq!(mid.peak_bytes, 8 * 1024 * 1024 + 2 * MIN_ENTRY_BYTES);
        assert!(mid.oldest_age_ms >= 20, "expected oldest_age_ms >= 20, got {}", mid.oldest_age_ms);
        assert!(mid.peak_oldest_age_ms >= mid.oldest_age_ms);

        release.wait();
        wait_for_reaper_drained();
        assert_eq!(dropped.load(Ordering::SeqCst), 5);

        let after = reaper_stats();
        assert_eq!(after.queued_entries, 0);
        assert_eq!(after.accounted_bytes, 0);
        assert_eq!(after.oldest_age_ms, 0);
        assert_eq!(after.peak_entries, 6);
        assert_eq!(after.peak_bytes, 8 * 1024 * 1024 + 2 * MIN_ENTRY_BYTES);
        assert!(after.peak_oldest_age_ms >= 20);
    }

    #[test]
    fn reaper_channel_full_and_disconnected_rollback_bytes_and_entries() {
        let _state = StateGuard::enter(540, 540);
        wait_for_reaper_drained();
        reset_reaper_peaks_for_test();

        let dummy_batch = || ReaperBatch {
            seq: 0,
            entries: 0,
            bytes: 0,
            enqueued_at: Instant::now(),
            items: Vec::new(),
        };

        // 1. Whole-batch fast path hitting `TrySendError::Full`.
        let (full_tx, _full_rx) = std::sync::mpsc::sync_channel::<ReaperBatch>(1);
        full_tx.try_send(dummy_batch()).unwrap();

        let dropped_full = Arc::new(AtomicUsize::new(0));
        let batch_full: Vec<ReleaseEntry> = (0..4)
            .map(|i| ReleaseEntry {
                at: 540,
                entries: 1,
                bytes: if i == 0 { 1 } else { 1024 * 1024 },
                object: Box::new([CountDrop(Arc::clone(&dropped_full))]),
            })
            .collect();
        let recycled = bury_release_with(&full_tx, batch_full, REAPER_BYTE_BUDGET);
        assert!(recycled.is_empty());
        assert_eq!(dropped_full.load(Ordering::SeqCst), 4);
        assert_eq!(REAPER_ENTRIES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_BYTES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_PEAK_ENTRIES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_PEAK_BYTES.load(Ordering::SeqCst), 0);
        assert!(REAPER_PENDING_TIMESTAMPS.lock().unwrap().is_empty());

        // 2. Partial-admission path hitting `TrySendError::Full`.
        let dropped_partial = Arc::new(AtomicUsize::new(0));
        let batch_partial: Vec<ReleaseEntry> = (0..REAPER_ENTRY_BUDGET + 5)
            .map(|_| ReleaseEntry {
                at: 540,
                entries: 1,
                bytes: 1,
                object: Box::new([CountDrop(Arc::clone(&dropped_partial))]),
            })
            .collect();
        let _ = bury_release_with(&full_tx, batch_partial, REAPER_BYTE_BUDGET);
        assert_eq!(dropped_partial.load(Ordering::SeqCst), REAPER_ENTRY_BUDGET + 5);
        assert_eq!(REAPER_ENTRIES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_BYTES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_PEAK_ENTRIES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_PEAK_BYTES.load(Ordering::SeqCst), 0);
        assert!(REAPER_PENDING_TIMESTAMPS.lock().unwrap().is_empty());

        // 3. `TrySendError::Disconnected`.
        let (disc_tx, disc_rx) = std::sync::mpsc::sync_channel::<ReaperBatch>(1);
        drop(disc_rx);
        let dropped_disc = Arc::new(AtomicUsize::new(0));
        let batch_disc: Vec<ReleaseEntry> = (0..3)
            .map(|_| ReleaseEntry {
                at: 540,
                entries: 2,
                bytes: 512 * 1024,
                object: Box::new([CountDrop(Arc::clone(&dropped_disc))]),
            })
            .collect();
        let _ = bury_release_with(&disc_tx, batch_disc, REAPER_BYTE_BUDGET);
        assert_eq!(dropped_disc.load(Ordering::SeqCst), 3);
        assert_eq!(REAPER_ENTRIES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_BYTES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_PEAK_ENTRIES.load(Ordering::SeqCst), 0);
        assert_eq!(REAPER_PEAK_BYTES.load(Ordering::SeqCst), 0);
        assert!(REAPER_PENDING_TIMESTAMPS.lock().unwrap().is_empty());
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_reaper_batching_and_scratch_reuse() {
        use std::hint::black_box;
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        fn mem_snapshot() -> (u64, u64, u64) {
            let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut pmc).cast(), pmc.cb) };
            let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
            mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            unsafe { GlobalMemoryStatusEx(&mut mem) };
            (pmc.PrivateUsage as u64, pmc.WorkingSetSize as u64, mem.ullAvailPageFile)
        }

        fn percentiles_us(samples: &mut [u64]) -> (f64, f64, f64) {
            samples.sort_unstable();
            let pick = |pct: usize| -> f64 {
                let idx = (samples.len() - 1) * pct / 100;
                samples[idx] as f64 / 1000.0
            };
            (pick(50), pick(95), pick(99))
        }

        let _state = StateGuard::enter(600, 600);
        wait_for_reaper_drained();

        // 1. Paired synthetic A/B: SubmitWindow::drain_ready / bury scratch reuse vs partition.
        const ROUNDS: usize = 2_000;
        const QUEUE_LEN: usize = 512;
        const READY_PER_ROUND: usize = 128;

        let mut old_samples = Vec::with_capacity(ROUNDS);
        let mut old_alloc_count = 0usize;
        let mut old_alloc_bytes = 0usize;
        let mut old_list: Vec<(u64, usize)> = Vec::with_capacity(QUEUE_LEN);
        for round in 0..ROUNDS {
            while old_list.len() < QUEUE_LEN {
                old_list.push((round as u64 + (old_list.len() / READY_PER_ROUND) as u64, old_list.len()));
            }
            let t0 = Instant::now();
            let (done, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut old_list)
                .into_iter()
                .partition(|&(at, _)| at <= round as u64);
            old_alloc_count += 2;
            old_alloc_bytes +=
                (done.capacity() + keep.capacity()) * std::mem::size_of::<(u64, usize)>();
            old_list = keep;
            black_box(done.len());
            old_samples.push(t0.elapsed().as_nanos() as u64);
        }

        let mut new_samples = Vec::with_capacity(ROUNDS);
        let mut new_alloc_count = 0usize;
        let mut new_alloc_bytes = 0usize;
        let mut new_list: Vec<(u64, usize)> = Vec::with_capacity(QUEUE_LEN);
        let mut new_keep: Vec<(u64, usize)> = Vec::with_capacity(QUEUE_LEN);
        let mut new_done: Vec<(u64, usize)> = Vec::with_capacity(READY_PER_ROUND);
        let mut prev_keep_cap = new_keep.capacity();
        let mut prev_done_cap = new_done.capacity();
        for round in 0..ROUNDS {
            while new_list.len() < QUEUE_LEN {
                new_list.push((round as u64 + (new_list.len() / READY_PER_ROUND) as u64, new_list.len()));
            }
            let t0 = Instant::now();
            new_done.clear();
            drain_ready_in_place(&mut new_list, &mut new_keep, &mut new_done, |&(at, _)| {
                at <= round as u64
            });
            if new_keep.capacity() > prev_keep_cap {
                new_alloc_count += 1;
                new_alloc_bytes += new_keep.capacity() * std::mem::size_of::<(u64, usize)>();
                prev_keep_cap = new_keep.capacity();
            }
            if new_done.capacity() > prev_done_cap {
                new_alloc_count += 1;
                new_alloc_bytes += new_done.capacity() * std::mem::size_of::<(u64, usize)>();
                prev_done_cap = new_done.capacity();
            }
            black_box(new_done.len());
            new_samples.push(t0.elapsed().as_nanos() as u64);
        }

        let (op50, op95, op99) = percentiles_us(&mut old_samples);
        let (np50, np95, np99) = percentiles_us(&mut new_samples);
        println!(
            "synthetic_ab_scratch_drain ({ROUNDS} rounds, {QUEUE_LEN} queued, {READY_PER_ROUND} ready/round): \
             old p50={op50:.2}us p95={op95:.2}us p99={op99:.2}us allocs={old_alloc_count} bytes={old_alloc_bytes} | \
             new p50={np50:.2}us p95={np95:.2}us p99={np99:.2}us allocs={new_alloc_count} bytes={new_alloc_bytes}"
        );

        // 2. Paired synthetic A/B: per-item retire vs batched retire_release_many + bury.
        const BATCH_ROUNDS: usize = 1_000;
        const ITEMS_PER_BATCH: usize = 64;
        let mut per_item_samples = Vec::with_capacity(BATCH_ROUNDS);
        let mut batched_samples = Vec::with_capacity(BATCH_ROUNDS);
        let mut old_retire_allocs = 0usize;
        let mut old_retire_bytes = 0usize;
        let mut new_retire_allocs = 0usize;
        let mut new_retire_bytes = 0usize;

        for i in 0..BATCH_ROUNDS {
            let stamp = 601 + i as u64;
            STARTED.store(stamp, Ordering::SeqCst);
            let t0 = Instant::now();
            for v in 0..ITEMS_PER_BATCH {
                retire(v as u64);
                old_retire_allocs += 1;
                old_retire_bytes += std::mem::size_of::<u64>();
            }
            FINISHED.store(stamp, Ordering::SeqCst);
            bury(stamp);
            per_item_samples.push(t0.elapsed().as_nanos() as u64);
        }

        wait_for_reaper_drained();
        for i in 0..BATCH_ROUNDS {
            let stamp = 2001 + i as u64;
            STARTED.store(stamp, Ordering::SeqCst);
            let t0 = Instant::now();
            let mut batch: Vec<u64> = Vec::with_capacity(ITEMS_PER_BATCH);
            for v in 0..ITEMS_PER_BATCH {
                batch.push(v as u64);
            }
            new_retire_allocs += 2; // 1 Vec + 1 Box<dyn Any>
            new_retire_bytes +=
                batch.capacity() * std::mem::size_of::<u64>() + std::mem::size_of::<Vec<u64>>();
            retire_release_many(batch.len(), std::mem::size_of_val(batch.as_slice()), batch);
            FINISHED.store(stamp, Ordering::SeqCst);
            bury(stamp);
            batched_samples.push(t0.elapsed().as_nanos() as u64);
        }
        wait_for_reaper_drained();

        let (bp50, bp95, bp99) = percentiles_us(&mut per_item_samples);
        let (ap50, ap95, ap99) = percentiles_us(&mut batched_samples);
        println!(
            "synthetic_ab_retire_batch ({BATCH_ROUNDS} rounds x {ITEMS_PER_BATCH} items): \
             old_per_item p50={bp50:.2}us p95={bp95:.2}us p99={bp99:.2}us allocs={old_retire_allocs} bytes={old_retire_bytes} | \
             new_batched p50={ap50:.2}us p95={ap95:.2}us p99={ap99:.2}us allocs={new_retire_allocs} bytes={new_retire_bytes}"
        );

        // 3. Mass eviction memory footprint & system commit headroom with 64-byte wrappers + 1 MiB payloads.
        reset_reaper_peaks_for_test();
        let (priv_before, ws_before, avail_pf_before) = mem_snapshot();
        let mut priv_peak = priv_before;
        let mut ws_peak = ws_before;
        let mut avail_pf_min = avail_pf_before;

        STARTED.store(4001, Ordering::SeqCst);
        for _ in 0..8_192 {
            retire_release(64, [0u64; 8]);
        }
        for _ in 0..128 {
            retire_release(1024 * 1024, vec![0xA5u8; 1024 * 1024]);
        }
        let (priv_mid, ws_mid, avail_pf_mid) = mem_snapshot();
        priv_peak = priv_peak.max(priv_mid);
        ws_peak = ws_peak.max(ws_mid);
        avail_pf_min = avail_pf_min.min(avail_pf_mid);

        FINISHED.store(4001, Ordering::SeqCst);
        bury(4001);
        let stats_post_bury = reaper_stats();
        let (priv_bury, ws_bury, avail_pf_bury) = mem_snapshot();
        priv_peak = priv_peak.max(priv_bury);
        ws_peak = ws_peak.max(ws_bury);
        avail_pf_min = avail_pf_min.min(avail_pf_bury);

        wait_for_reaper_drained();
        let stats_final = reaper_stats();
        let (priv_after, ws_after, avail_pf_after) = mem_snapshot();

        assert!(stats_post_bury.queued_entries <= REAPER_ENTRY_BUDGET);
        assert!(stats_post_bury.accounted_bytes <= REAPER_BYTE_BUDGET);
        assert!(stats_final.peak_entries <= REAPER_ENTRY_BUDGET);
        assert!(stats_final.peak_bytes <= REAPER_BYTE_BUDGET);

        println!(
            "synthetic_eviction_mem (8192 64-byte wrappers + 128 MiB): \
             reaper_post_bury=(entries={}, bytes={}, oldest_ms={}) \
             reaper_peak=(entries={}, bytes={}, oldest_ms={}) \
             private_bytes=(before={} peak={} after={}) \
             working_set=(before={} peak={} after={}) \
             avail_pagefile=(before={} min={} after={})",
            stats_post_bury.queued_entries,
            stats_post_bury.accounted_bytes,
            stats_post_bury.oldest_age_ms,
            stats_final.peak_entries,
            stats_final.peak_bytes,
            stats_final.peak_oldest_age_ms,
            priv_before,
            priv_peak,
            priv_after,
            ws_before,
            ws_peak,
            ws_after,
            avail_pf_before,
            avail_pf_min,
            avail_pf_after,
        );
    }



    /// With the reaper held up, a landing's releases of unknown size queue past
    /// the shared budget up to the relay's limit; only what is over it is
    /// released by the landing, and all of it is gone once the reaper is done.
    #[test]
    fn a_landing_queues_releases_up_to_the_relays_limit_and_drops_only_the_excess() {
        // The release that holds the reaper up takes a place too.
        const ROOM: usize = REAPER_RELAY_BYTE_LIMIT / UNKNOWN_ENTRY_BYTES - 1;
        const OVER: usize = 3;
        const _: () = assert!(ROOM > REAPER_BYTE_BUDGET / UNKNOWN_ENTRY_BYTES && ROOM + OVER < REAPER_ENTRY_BUDGET);

        let _state = StateGuard::enter(550, 550);
        wait_for_reaper_drained();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        reap_now(0, vec![GateDrop {
            entered: entered.clone(),
            release: release.clone(),
        }]);
        entered.wait();

        let (fits, over) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let counts = || (fits.load(Ordering::SeqCst), over.load(Ordering::SeqCst));
        STARTED.store(551, Ordering::SeqCst);
        for _ in 0..ROOM {
            retire_release(0, CountDrop(fits.clone()));
        }
        for _ in 0..OVER {
            retire_release(0, CountDrop(over.clone()));
        }
        bury_within(550, REAPER_RELAY_BYTE_LIMIT);
        let before = (counts(), retired_waiting());
        FINISHED.store(551, Ordering::SeqCst);
        bury_within(551, REAPER_RELAY_BYTE_LIMIT);
        let landed = (counts(), retired_waiting());
        let stats = reaper_stats();
        // The shared budget is spent meanwhile: the submitting thread queues
        // nothing on top.
        let submitter = Arc::new(AtomicUsize::new(0));
        STARTED.store(552, Ordering::SeqCst);
        retire_release(1, CountDrop(submitter.clone()));
        FINISHED.store(552, Ordering::SeqCst);
        bury(552);
        let submitter_inline = submitter.load(Ordering::SeqCst);
        release.wait();
        wait_for_reaper_drained();

        assert_eq!(before, ((0, 0), ROOM + OVER));
        assert_eq!(landed, ((0, OVER), 0));
        assert_eq!(stats.queued_entries, ROOM + 1);
        assert_eq!(stats.accounted_bytes, REAPER_RELAY_BYTE_LIMIT);
        assert_eq!(submitter_inline, 1);
        assert_eq!(counts(), (ROOM, OVER));
        assert_eq!(reaper_stats().accounted_bytes, 0);
    }

    /// Of several references to one object that end at a landing, those that
    /// free nothing are dropped there and take no room; the last one, which
    /// frees it, goes to the reaper with the object's size.
    #[test]
    fn a_landing_hands_over_only_the_last_reference_with_the_objects_size() {
        const SIZE: usize = 8 * 1024 * 1024;
        struct Shared(Arc<CountDrop>);
        impl ReleasePayload for Shared {
            fn gives_back(&self) -> GivesBack {
                if Arc::strong_count(&self.0) > 1 { GivesBack::Nothing } else { GivesBack::Bytes(SIZE) }
            }
        }

        let _state = StateGuard::enter(560, 560);
        wait_for_reaper_drained();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        reap_now(1, vec![GateDrop {
            entered: entered.clone(),
            release: release.clone(),
        }]);
        entered.wait();

        let (ended, held) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let three = Arc::new(CountDrop(ended.clone()));
        // Still held elsewhere after the landing.
        let kept = Arc::new(CountDrop(held.clone()));
        STARTED.store(561, Ordering::SeqCst);
        for _ in 0..2 {
            retire_release_payload(1, 0, Shared(three.clone()));
        }
        retire_release_payload(1, 0, Shared(kept.clone()));
        retire_release_payload(1, 0, Shared(three));
        FINISHED.store(561, Ordering::SeqCst);
        bury_within(561, REAPER_RELAY_BYTE_LIMIT);
        let landed = (ended.load(Ordering::SeqCst), held.load(Ordering::SeqCst), Arc::strong_count(&kept));
        let stats = reaper_stats();
        release.wait();
        wait_for_reaper_drained();

        assert_eq!(landed, (0, 0, 1));
        assert_eq!(stats.queued_entries, 2);
        assert_eq!(stats.accounted_bytes, MIN_ENTRY_BYTES + SIZE);
        assert_eq!((ended.load(Ordering::SeqCst), held.load(Ordering::SeqCst)), (1, 0));
    }

    #[test]
    fn the_last_reference_gives_back_the_resources_bytes_and_a_shared_one_nothing() {
        const SIZE: usize = 3 << 16;
        let Some(host) = host() else {
            eprintln!("no host GPU; skipped");
            return;
        };
        let Some((buffer, _)) = host.upload_buffer(Pool::Bind, SIZE as u64) else {
            eprintln!("no upload buffer; skipped");
            return;
        };
        let other = buffer.clone();
        assert!(matches!(gives_back(&buffer), GivesBack::Nothing));
        drop(other);
        assert!(matches!(gives_back(&buffer), GivesBack::Bytes(SIZE)));

        // A texture's width is not its bytes: the host is asked for those, and
        // gives whole 64 KiB for no fewer than the texels take.
        const SIDE: u32 = 512;
        const TEXELS: usize = 4 * (SIDE * SIDE) as usize;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(SIDE),
            Height: SIDE,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let mut texture: Option<ID3D12Resource> = None;
        // SAFETY: a live device; the descriptions and the place for the
        // texture outlive the call.
        unsafe {
            host.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut texture,
            )
        }
        .expect("a small texture");
        let texture = texture.expect("a small texture");
        let other = texture.clone();
        assert!(matches!(gives_back(&texture), GivesBack::Nothing));
        drop(other);
        let GivesBack::Bytes(bytes) = gives_back(&texture) else { panic!("the last reference frees the texture") };
        assert!(bytes >= TEXELS && bytes.is_multiple_of(64 << 10), "{bytes} bytes for {TEXELS} of texels");
    }
}
