//! Objects let go while the card may still use them: they are kept until the submissions
//! that could have used them have finished, then released on a thread of their own.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use windows::core::Interface;

use super::{FINISHED, RETIRED, STARTED};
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
    crate::heaps::trim_idle_card_spare();
    let finished = finished();
    crate::shadow::trim_uploads(finished, now);
    crate::heapfeed::trim_uploads(finished, now);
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

/// Bounded background reaper for release-only GPU objects (upload buffers,
/// shadow Arcs) whose `Drop` performs only COM `Release()` / memory free —
/// never completion side effects such as `rt::Remake`.
pub(super) type ReleaseEntry = (u64, usize, Box<dyn std::any::Any + Send>);
pub(super) static RETIRED_RELEASE: Mutex<Vec<ReleaseEntry>> = Mutex::new(Vec::new());
/// The charges ([`reaper_charge`]) of what `palmline-reaper` holds; a batch
/// that would push them over `REAPER_BYTE_BUDGET`, or the entries held over
/// `REAPER_ENTRY_BUDGET`, is dropped inline instead.
static REAPER_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REAPER_ENTRIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const REAPER_BYTE_BUDGET: usize = 64 * 1024 * 1024;
/// The most entries the reaper holds: entries of a few bytes each (or of an
/// unknown size) bounded by bytes alone could pile up there without limit.
const REAPER_ENTRY_BUDGET: usize = 4096;
/// The least an entry is charged.
const MIN_ENTRY_BYTES: usize = 4096;
/// The charge of an entry of unknown size (0 bytes given): at most 64 of
/// them held at once, fewer beside sized ones. A bound of their count, not
/// of what they hold.
const UNKNOWN_ENTRY_BYTES: usize = REAPER_BYTE_BUDGET / 64;

/// What an entry of `bytes` is charged against `REAPER_BYTE_BUDGET`.
fn reaper_charge(bytes: usize) -> usize {
    if bytes == 0 { UNKNOWN_ENTRY_BYTES } else { bytes.max(MIN_ENTRY_BYTES) }
}

/// Whether a batch of `entries` charged `charge` fits beside what the
/// reaper holds (`held_bytes`, `held_entries`).
fn reaper_fits(held_bytes: usize, held_entries: usize, charge: usize, entries: usize) -> bool {
    held_bytes.saturating_add(charge) <= REAPER_BYTE_BUDGET
        && held_entries.saturating_add(entries) <= REAPER_ENTRY_BUDGET
}

/// Takes `charge` and `entries` on the reaper's account if they fit; else
/// leaves the account as it was.
fn reaper_admit(charge: usize, entries: usize) -> bool {
    let bytes = REAPER_BYTES.fetch_add(charge, Ordering::Relaxed);
    let held = REAPER_ENTRIES.fetch_add(entries, Ordering::Relaxed);
    if reaper_fits(bytes, held, charge, entries) {
        return true;
    }
    reaper_settle(charge, entries);
    false
}

/// Gives `charge` and `entries` back to the reaper's account.
fn reaper_settle(charge: usize, entries: usize) {
    REAPER_BYTES.fetch_sub(charge, Ordering::Relaxed);
    REAPER_ENTRIES.fetch_sub(entries, Ordering::Relaxed);
}

/// Hands `batch` (charged `charge`) to the reaper if it fits and the
/// thread runs; else it is dropped here.
fn reaper_send(charge: usize, batch: Vec<ReleaseEntry>) {
    let entries = batch.len();
    if crate::perf_flags::opt_release_held()
        && reaper_fits(0, 0, charge, entries)
        && let Some(tx) = reaper_tx()
        && reaper_admit(charge, entries)
    {
        if let Err(
            std::sync::mpsc::TrySendError::Full((charge, batch))
            | std::sync::mpsc::TrySendError::Disconnected((charge, batch)),
        ) = tx.try_send((charge, batch))
        {
            reaper_settle(charge, entries);
            drop(batch);
        }
        return;
    }
    drop(batch);
}

pub(crate) fn retire_release<T: Send + 'static>(bytes: usize, object: T) {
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
            win.pending_release.push((last_token, bytes, Box::new(object)));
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
            retired.push((started, bytes, Box::new(object)));
            RETIRED_QUEUED.fetch_add(1, Ordering::SeqCst);
            None
        }
    };
    if let Some(object) = drop_now {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
    }
}

fn reaper_tx() -> Option<&'static std::sync::mpsc::SyncSender<(usize, Vec<ReleaseEntry>)>> {
    static TX: OnceLock<Option<std::sync::mpsc::SyncSender<(usize, Vec<ReleaseEntry>)>>> =
        OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, Vec<ReleaseEntry>)>(64);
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
                while let Ok((charge, batch)) = rx.recv() {
                    let entries = batch.len();
                    drop(batch);
                    reaper_settle(charge, entries);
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

/// Drops what waited for submissions up to `finished`.
/// `RETIRED` (which may hold completion actions like `rt::Remake`) is always
/// dropped synchronously before returning; `RETIRED_RELEASE` (release-only COM
/// uploads/shadows) is handed to the bounded `palmline-reaper` worker when enabled
/// and within `REAPER_BYTE_BUDGET` and `REAPER_ENTRY_BUDGET`, falling back to
/// inline drop otherwise.
pub(super) fn bury(finished: u64) {
    let done: Vec<(u64, Retired)> = {
        let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
        if retired.is_empty() {
            Vec::new()
        } else {
            let (done, keep) = std::mem::take(&mut *retired)
                .into_iter()
                .partition(|(at, _)| *at <= finished);
            *retired = keep;
            if !done.is_empty() {
                RETIRED_QUEUED.fetch_sub(done.len(), Ordering::SeqCst);
            }
            done
        }
    };
    drop(done);
    let release_done: Vec<ReleaseEntry> = {
        let mut retired = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
        if retired.is_empty() {
            return;
        }
        let (done, keep) = std::mem::take(&mut *retired)
            .into_iter()
            .partition(|(at, ..)| *at <= finished);
        *retired = keep;
        if !done.is_empty() {
            RETIRED_QUEUED.fetch_sub(done.len(), Ordering::SeqCst);
        }
        done
    };
    if release_done.is_empty() {
        return;
    }
    let charge = release_done
        .iter()
        .fold(0usize, |acc, (_, b, _)| acc.saturating_add(reaper_charge(*b)));
    reaper_send(charge, release_done);
}

/// Immediately offloads an already-settled release-only object to `palmline-reaper`
/// when `PALMLINE_OPT_RELEASE_HELD` is active and within budget; else drops inline.
pub(crate) fn reap_now<T: Send + 'static>(bytes: usize, object: T) {
    reaper_send(reaper_charge(bytes), vec![(0, bytes, Box::new(object))]);
}

#[cfg(test)]
#[test]
fn the_reaper_is_bounded_by_entries_as_well_as_bytes() {
    // Small and unknown sizes are charged at least their floor.
    assert_eq!(reaper_charge(1), MIN_ENTRY_BYTES);
    assert_eq!(reaper_charge(1 << 20), 1 << 20);
    assert_eq!(reaper_charge(0), UNKNOWN_ENTRY_BYTES);
    // Bytes alone.
    assert!(reaper_fits(0, 0, REAPER_BYTE_BUDGET, 1));
    assert!(!reaper_fits(1, 0, REAPER_BYTE_BUDGET, 1));
    // Entries: 4096 of the smallest fit in the bytes, one more does not.
    assert!(reaper_fits(0, 0, REAPER_ENTRY_BUDGET * MIN_ENTRY_BYTES / 4, REAPER_ENTRY_BUDGET));
    assert!(!reaper_fits(0, 1, MIN_ENTRY_BYTES, REAPER_ENTRY_BUDGET));
    // At most 64 of unknown size.
    assert!(reaper_fits(63 * UNKNOWN_ENTRY_BYTES, 63, UNKNOWN_ENTRY_BYTES, 1));
    assert!(!reaper_fits(64 * UNKNOWN_ENTRY_BYTES, 64, UNKNOWN_ENTRY_BYTES, 1));
    // A batch is taken whole or not at all (other tests may hold some of
    // the account meanwhile, so only refusals are checked here).
    assert!(!reaper_admit(REAPER_BYTE_BUDGET + 1, 1));
    assert!(!reaper_admit(0, REAPER_ENTRY_BUDGET + 1));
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
