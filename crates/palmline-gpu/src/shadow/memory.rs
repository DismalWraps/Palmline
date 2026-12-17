//! The memory line: copies alive by kind, windows outside buffers and what
//! keeps them, and letting go of the windows nothing names.

use crate::shadow::card::CARDED;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "diagnostics")]
use crate::watch::PAGE;

use super::Shadow;
use super::card::MAPPED;
use super::loose::LOOSE;
use super::snapshots::POOL;
#[cfg(feature = "diagnostics")]
use super::table::buffers;

/// Host copies alive (also those only a list, a descriptor pass or a
/// snapshot still holds) and the bytes of title memory they copy.
pub(crate) static LIVE: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Of them, copies of memory the GPU owns ([`Shadow::owned`]): how many,
/// their buffers' bytes in the card's memory, and how many are windows
/// outside buffers.
pub(super) static OWNED_LIVE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

// Opt-in allocation-route counters for Issue #1500. Each route stores counts
// for seven padded-size buckets followed by total padded bytes. A copy is
// counted once, by where its buffer came from: the title's alias pool, the
// shared heap of small copies (`crate::ownedslab`), a shared copy heap
// (`crate::copyheaps`), or a committed buffer of its own, which is counted by
// why it was not pooled (a window, no pool buffer, or a pool buffer that could
// not be made or held). The route is known only once the buffer is made.
const OWNED_COPY_SIZE_BUCKETS: usize = 7;
const OWNED_COPY_STAT_FIELDS: usize = OWNED_COPY_SIZE_BUCKETS + 1;
pub(crate) const OWNED_COPY_WINDOW: usize = 0;
// Outcome only: `buffer()` can return None for several pool/refusal reasons.
pub(crate) const OWNED_COPY_POOL_BUFFER_NONE: usize = 1;
pub(crate) const OWNED_COPY_POOL_FAILED: usize = 2;
pub(crate) const OWNED_COPY_POOL_HIT: usize = 3;
// Placed with other small copies after the pool did not take it.
pub(crate) const OWNED_COPY_SLAB: usize = 4;
// Packed into a shared copy heap (`crate::copyheaps::buffer`): not committed.
pub(crate) const OWNED_COPY_PACKED: usize = 5;
pub(crate) const OWNED_COPY_ROUTES: usize = 6;
static OWNED_COPY_STATS_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static OWNED_COPY_STATS: [[AtomicU64; OWNED_COPY_STAT_FIELDS]; OWNED_COPY_ROUTES] =
    [const { [const { AtomicU64::new(0) }; OWNED_COPY_STAT_FIELDS] }; OWNED_COPY_ROUTES];

pub(crate) fn owned_copy_stats_enabled() -> bool {
    *OWNED_COPY_STATS_ENABLED.get_or_init(|| palmline_core::switch::on("PALMLINE_OWNED_COPY_STATS"))
}

pub(crate) fn owned_copy_size_bucket(size: u64) -> usize {
    match size {
        n if n <= 64 * 1024 => 0,
        n if n <= 256 * 1024 => 1,
        n if n <= 1024 * 1024 => 2,
        n if n <= 4 * 1024 * 1024 => 3,
        n if n <= 16 * 1024 * 1024 => 4,
        n if n <= 64 * 1024 * 1024 => 5,
        _ => 6,
    }
}

/// The route an owned copy is counted under, by where its buffer came from.
/// `asked` is what asking the alias pool came to, before anything else was
/// tried ([`OWNED_COPY_WINDOW`] for a window, which never asks it);
/// `placed` whether the copy got a buffer placed in a heap at all, and
/// `slab` whether that heap is the shared one of small copies, and `packed`
/// whether a copy neither of them placed went into a shared copy heap
/// (`crate::copyheaps::buffer`) instead of a committed buffer.
///
/// A placed buffer counts as the heap it is in: the slab's, else the
/// pool's. A packed one counts as packed. Only a committed buffer counts as
/// `asked`, the reason the pool did not give one, whether or not the slab
/// was then tried and refused.
pub(crate) fn owned_copy_route(asked: usize, placed: bool, slab: bool, packed: bool) -> usize {
    match (placed, slab, packed) {
        (true, true, _) => OWNED_COPY_SLAB,
        (true, false, _) => OWNED_COPY_POOL_HIT,
        (false, _, true) => OWNED_COPY_PACKED,
        (false, _, false) => asked,
    }
}

pub(crate) fn record_owned_copy_stats(route: usize, padded_size: u64) {
    if !owned_copy_stats_enabled() {
        return;
    }
    OWNED_COPY_STATS[route][owned_copy_size_bucket(padded_size)].fetch_add(1, Ordering::Relaxed);
    OWNED_COPY_STATS[route][OWNED_COPY_SIZE_BUCKETS].fetch_add(padded_size, Ordering::Relaxed);
}

/// Takes the counts and zeroes them, one field at a time: a copy recorded
/// meanwhile can have its count in one report and its bytes in the next.
fn take_owned_copy_stats() -> Option<[[u64; OWNED_COPY_STAT_FIELDS]; OWNED_COPY_ROUTES]> {
    owned_copy_stats_enabled().then(|| {
        std::array::from_fn(|route| {
            std::array::from_fn(|field| OWNED_COPY_STATS[route][field].swap(0, Ordering::Relaxed))
        })
    })
}

/// For the reservations' lines: [`OWNED_LIVE`].
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn owned_copies() -> [u64; 3] {
    std::array::from_fn(|i| OWNED_LIVE[i].load(Ordering::Relaxed))
}

/// For the alias pool's line (`crate::regions::log_pool`): the copies of
/// memory the GPU owns that start in `[from, to)` and are not taken
/// buffers' ([`Shadow::owned`]), each once: its title memory (start,
/// length) and whether it is a window outside buffers. Read only.
#[cfg(feature = "diagnostics")]
pub(crate) fn owned_in(from: u64, to: u64) -> Vec<(u64, u64, bool)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut add = |s: &Arc<Shadow>| {
        if s.owned && !s.taken && !s.fed && !s.pieces && s.uploaded.is_none() && seen.insert(Arc::as_ptr(s) as usize) {
            out.push((s.start, s.len, s.window));
        }
    };
    for entry in buffers().range((from, 0)..(to, 0)) {
        if let Some(s) = &entry.1.shadow {
            add(s);
        }
    }
    for s in LOOSE.lock().unwrap_or_else(|e| e.into_inner()).range((from, 0)..(to, 0)) {
        add(s.1);
    }
    out
}

/// Of them, copies of taken buffers of the write-combined heap
/// ([`Shadow::taken`]): how many, and their buffers' bytes in the card's
/// memory.
pub(super) static TAKEN_LIVE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// For the write-combined heap's lines: [`TAKEN_LIVE`].
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn taken_copies() -> [u64; 2] {
    std::array::from_fn(|i| TAKEN_LIVE[i].load(Ordering::Relaxed))
}

/// Copies of buffer objects of `crate::bufobj` ([`Shadow::uploaded_copy`]): how
/// many, and their buffers' bytes in the card's memory. Not among
/// [`OWNED_LIVE`].
pub(super) static UPLOADED_LIVE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// For the buffer objects' lines: [`UPLOADED_LIVE`].
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn uploaded_copies() -> [u64; 2] {
    std::array::from_fn(|i| UPLOADED_LIVE[i].load(Ordering::Relaxed))
}

/// Copies of windows outside buffers let go since the start, and their
/// bytes.
static LET_GO: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// For the memory line: the windows let go since the start and their
/// bytes, and of the bytes of the windows alive, how many lie between the
/// lowest and the highest address ever asked for in each.
#[cfg(feature = "diagnostics")]
pub(crate) fn windows() -> [u64; 3] {
    let asked: u64 = {
        let loose = LOOSE.lock().unwrap_or_else(|e| e.into_inner());
        loose
            .values()
            .map(|s| {
                let low = s.asked[0].load(Ordering::Relaxed);
                let high = s.asked[1].load(Ordering::Relaxed);
                high.saturating_sub(low)
            })
            .sum()
    };
    [LET_GO[0].load(Ordering::Relaxed), LET_GO[1].load(Ordering::Relaxed), asked]
}

/// For the memory line, of the windows alive: the bytes of their pages
/// ever copied from title memory (the rest of each window is memory the
/// host zeroed and nothing read: what a window made no bigger than what is
/// read would not hold); the windows a descriptor slot shows and their
/// bytes (they stay until the title writes the slot again); the windows a
/// list or a pass over the heap holds and their bytes; and the windows
/// asked for without a length (root views) and their bytes.
#[cfg(feature = "diagnostics")]
pub(crate) fn window_use() -> [u64; 7] {
    let mut out = [0u64; 7];
    let loose = LOOSE.lock().unwrap_or_else(|e| e.into_inner());
    for s in loose.values() {
        let copied = s.copied.lock().unwrap_or_else(|e| e.into_inner());
        let pages = copied.iter().filter(|&&at| at != 0).count() as u64;
        out[0] += (pages * PAGE as u64).min(s.len);
        if crate::host::references(&s.buffer) > 1 {
            out[1] += 1;
            out[2] += s.len;
        }
        if Arc::strong_count(s) > 1 {
            out[3] += 1;
            out[4] += s.len;
        }
        if s.unsized_asks.load(Ordering::Relaxed) > 0 {
            out[5] += 1;
            out[6] += s.len;
        }
    }
    out
}

/// Lets go of the copies of windows outside buffers that nothing names any
/// more. They were never freed, and the world's streaming keeps asking for
/// new ones: 648 windows (2.8 GB) when the cutscene began, 974 (4.3 GB)
/// eight minutes later. A window goes when
/// - only the table of windows holds its copy: no list not yet reset reads
///   or writes it, no pass over the heap keeps its range, no submission is
///   comparing it;
/// - only the copy holds its host buffer: no descriptor slot views it (a
///   slot keeps the buffer it views, `HostHeap::kept`), so no draw can read
///   it through a slot made earlier;
/// - nothing asked for it for `IDLE_MS` and `IDLE_FRAMES` frames.
///
/// The next read of that memory makes a new copy and copies the window
/// again. Called before a submission starts, by the thread that submits.
pub(crate) fn let_go_idle() {
    let_go_idle_from(&LOOSE, &CARDED, idle_window_test, retire_idle);
}

fn idle_window_test() -> impl Fn(&Shadow) -> bool {
    const IDLE_FRAMES: u64 = 4;
    let idle_ms =
        idle_wait_ms(crate::host::relieving(), || crate::host::ram_idle_ms(crate::host::available_physical_ram()));
    // With the card's memory at its target, a window whose copy is in
    // it goes after the shortest wait, whatever the PC's memory says.
    let vram_tight = crate::cardmem::figures().is_some_and(|f| f.used + f.reserve() >= f.target());
    let vram_idle_ms = if vram_tight { idle_ms.min(2_000) } else { idle_ms };
    move |s| {
        let limit_ms = if s.mapped || s.card.is_some() { vram_idle_ms } else { idle_ms };
        !s.owned
            && crate::host::long_ago(s.used.load(Ordering::Relaxed), limit_ms, IDLE_FRAMES)
            && crate::host::references(&s.buffer) == 1
    }
}

pub(crate) fn let_go_idle_from<T, F: Fn(&T) -> bool>(
    loose: &Mutex<BTreeMap<(u64, u64), Arc<T>>>,
    carded: &Mutex<Vec<std::sync::Weak<T>>>,
    prepare: impl FnOnce() -> F,
    retire: impl FnOnce(Vec<Arc<T>>),
) {
    // Skip memory queries on an empty sweep and keep them outside the map lock.
    if loose.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        return;
    }
    let idle = prepare();
    let gone: Vec<_> = {
        // Held from the look to the removal: `loose` hands a copy out
        // under the same lock, so none is handed out in between.
        let mut map = loose.lock().unwrap_or_else(|e| e.into_inner());
        map.extract_if(.., |_, s| Arc::strong_count(s) == 1 && idle(s)).map(|(_, s)| s).collect()
    };
    if !gone.is_empty() {
        retire(gone);
    }
    // Even a sweep with no evictions may find dead entries skipped by card_dirty.
    if let Ok(mut carded) = carded.try_lock() {
        carded.retain(|weak| weak.strong_count() > 0);
    }
}

/// Lets a copy the tables gave up go once the submissions running now have
/// finished. Its drop takes back counts and releases host objects, nothing a
/// thread waits for, so the reaper does it; charged whole, whoever else holds
/// the copy.
pub(super) fn retire_copy(shadow: Arc<Shadow>) {
    let card = shadow.card.as_ref().map_or(0, |card| card.size);
    let bytes = usize::try_from(shadow.len.saturating_add(card)).unwrap_or(usize::MAX);
    crate::host::retire_release(bytes, shadow);
}

fn retire_idle(gone: Vec<Arc<Shadow>>) {
    let (went, bytes) = (gone.len(), gone.iter().map(|s| s.len).sum::<u64>());
    crate::host::trail(|| {
        format!("sweep: {went} host copies of windows of title memory let go ({} KiB), held by no list and no slot", bytes >> 10)
    });
    LET_GO[0].fetch_add(went as u64, Ordering::Relaxed);
    LET_GO[1].fetch_add(bytes, Ordering::Relaxed);
    batch_shadow_chunks(gone, |s| s.len, |bytes, batch| {
        crate::host::retire_release_many(batch.len(), bytes, batch);
    });
}

const IDLE_SHADOW_BATCH_BYTES: usize = 16 * 1024 * 1024;

/// Keep oversized windows intact in their own batch.
pub(crate) fn batch_shadow_chunks<T>(items: Vec<T>, len_of: impl Fn(&T) -> u64, mut emit: impl FnMut(usize, Vec<T>)) {
    let mut batch = Vec::new();
    let mut bytes = 0usize;
    for item in items {
        let len = usize::try_from(len_of(&item)).unwrap_or(usize::MAX);
        if !batch.is_empty() && bytes.saturating_add(len) > IDLE_SHADOW_BATCH_BYTES {
            emit(bytes, std::mem::take(&mut batch));
            bytes = 0;
        }
        bytes = bytes.saturating_add(len);
        batch.push(item);
    }
    if !batch.is_empty() {
        emit(bytes, batch);
    }
}

/// Of windows outside buffers, each given as its copy (the `Arc`'s
/// address), its bytes, the holders of the `Arc` and the references on its
/// host buffer, each copy once: how many there are and their bytes; those
/// something holds beside their table (a list not yet reset, a pass over
/// the heap, a numbering of `crate::memory`) and their bytes; those a view
/// slot shows (a slot keeps the buffer it views) and their bytes. The last
/// two are what [`let_go_idle`] leaves however long nothing asked for them.
fn windows_held(windows: impl Iterator<Item = (usize, u64, usize, u32)>) -> [u64; 6] {
    let mut seen = std::collections::HashSet::new();
    let mut out = [0u64; 6];
    for (copy, bytes, holders, references) in windows {
        if !seen.insert(copy) {
            continue;
        }
        out[0] += 1;
        out[1] += bytes;
        if holders > 1 {
            out[2] += 1;
            out[3] += bytes;
        }
        if references > 1 {
            out[4] += 1;
            out[5] += bytes;
        }
    }
    out
}

/// Every build's memory line, once a minute and at the first report: the
/// process's memory beside what of the layer's grows with the time played
/// and what keeps it (a run whose memory grows for hours says here which of
/// these grew with it).
pub(crate) fn memory_line() {
    const EVERY_MS: u64 = 60_000;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let next = NEXT.load(Ordering::Relaxed);
    if now < next || NEXT.compare_exchange(next, now + EVERY_MS, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let windows = {
        let loose = LOOSE.lock().unwrap_or_else(|e| e.into_inner());
        windows_held(loose.values().map(|s| {
            (Arc::as_ptr(s) as usize, s.len, Arc::strong_count(s), crate::host::references(&s.buffer))
        }))
    };
    let kept: u64 = POOL.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|v| v.capacity() as u64).sum();
    let numbered = crate::memory::held();
    let (started, finished) = crate::host::submissions();
    let waiting = crate::host::retired_waiting();
    tracing::info!(
        "memory: process {} MB private and resident; host copies of title memory {} alive {} MB; placed textures kept \
         {}; snapshot buffers kept {} MB; submissions started and not finished {}; objects waiting for one to finish {}{}",
        crate::host::private_resident() >> 20,
        LIVE[0].load(Ordering::Relaxed),
        LIVE[1].load(Ordering::Relaxed) >> 20,
        crate::resource::placed_textures(),
        kept >> 20,
        started.saturating_sub(finished),
        waiting,
        crate::host::commit_fields(crate::host::private_bytes(), crate::host::system_commit()),
    );
    tracing::info!(
        "  windows of title memory outside buffers {} alive {} MB ({} MB mapped in the card's memory), {} of them {} MB \
         held beside their table, {} of them {} MB shown by a view slot, {} let go so far {} MB",
        windows[0],
        windows[1] >> 20,
        MAPPED[0].load(Ordering::Relaxed) >> 20,
        windows[2],
        windows[3] >> 20,
        windows[4],
        windows[5] >> 20,
        LET_GO[0].load(Ordering::Relaxed),
        LET_GO[1].load(Ordering::Relaxed) >> 20,
    );
    tracing::info!(
        "  copies numbered for shaders that read title memory by address {} alive {} MB, {} of them {} MB named by \
         none lately, {} held by nothing else let go so far {} MB",
        numbered[0],
        numbered[1] >> 20,
        numbered[2],
        numbered[3] >> 20,
        numbered[4],
        numbered[5] >> 20,
    );
}

/// Logs the allocation route and padded-size distribution of owned copies once a minute.
pub(crate) fn owned_copy_stats_line() {
    // Off: one cached read and out, before the clock or any counter is touched.
    if !owned_copy_stats_enabled() {
        return;
    }
    const EVERY_MS: u64 = 60_000;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let next = NEXT.load(Ordering::Relaxed);
    if now < next
        || NEXT
            .compare_exchange(next, now + EVERY_MS, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let Some(stats) = take_owned_copy_stats() else {
        return;
    };
    if stats
        .iter()
        .any(|route| route.iter().any(|value| *value != 0))
    {
        tracing::info!(
            "owned-copy allocations in last minute (counts by padded size <=64 KiB, <=256 KiB, <=1 MiB, <=4 MiB, <=16 MiB, <=64 MiB, >64 MiB; final value is total bytes): window={:?}, pool_buffer_none={:?}, pool_create_or_hold_failed={:?}, pool_hit={:?}, slab={:?}, packed={:?}",
            stats[OWNED_COPY_WINDOW],
            stats[OWNED_COPY_POOL_BUFFER_NONE],
            stats[OWNED_COPY_POOL_FAILED],
            stats[OWNED_COPY_POOL_HIT],
            stats[OWNED_COPY_SLAB],
            stats[OWNED_COPY_PACKED],
        );
    }
}

/// For the memory line: host copies alive and their bytes, of them the
/// windows of memory outside buffers and their bytes, and the snapshot
/// buffers kept for reuse and the bytes they reserve.
#[cfg(feature = "diagnostics")]
pub(crate) fn memory() -> [u64; 6] {
    let (windows, window_bytes) = {
        let loose = LOOSE.lock().unwrap_or_else(|e| e.into_inner());
        // Each copy once: a window may stand under several keys.
        let mut seen = std::collections::HashSet::new();
        let bytes: u64 = loose
            .values()
            .filter(|s| seen.insert(Arc::as_ptr(s) as usize))
            .map(|s| s.len)
            .sum();
        (seen.len() as u64, bytes)
    };
    let (kept, kept_bytes) = {
        let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        (pool.len() as u64, pool.iter().map(|v| v.capacity() as u64).sum::<u64>())
    };
    [
        LIVE[0].load(Ordering::Relaxed),
        LIVE[1].load(Ordering::Relaxed),
        windows,
        window_bytes,
        kept,
        kept_bytes,
    ]
}

/// How long a window has to have been idle before [`let_go_idle`] lets it
/// go: the shortest wait when the host refused memory a moment ago
/// (`crate::host::again_on_oom`), whatever the PC's free memory says
/// (`by_ram`, not asked then).
fn idle_wait_ms(relieving: bool, by_ram: impl FnOnce() -> u64) -> u64 {
    if relieving { 2_000 } else { by_ram() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relief_takes_the_shortest_idle_wait_and_does_not_ask_for_free_memory() {
        assert_eq!(idle_wait_ms(true, || panic!("free memory is not asked for under relief")), 2_000);
        assert_eq!(idle_wait_ms(false, || 30_000), 30_000);
        assert_eq!(idle_wait_ms(false, || 2_000), 2_000);
    }

    /// The memory line's count of windows: each copy once, and apart those
    /// the sweep cannot let go, by what keeps them.
    #[test]
    fn windows_are_counted_once_and_by_what_keeps_them() {
        const MIB: u64 = 1 << 20;
        // Copy, bytes, holders of the `Arc`, references on the host buffer.
        let windows = [
            // Held by the table alone, shown by no slot: the sweep's to take.
            (0x1000, 4 * MIB, 1, 1),
            // A list, a pass or a numbering holds it too.
            (0x2000, 4 * MIB, 2, 1),
            // A view slot shows its buffer.
            (0x3000, 8 * MIB, 1, 2),
            // Both.
            (0x4000, 4 * MIB, 3, 5),
            // The first again, under another key.
            (0x1000, 4 * MIB, 1, 1),
        ];
        assert_eq!(windows_held(windows.into_iter()), [4, 20 * MIB, 2, 8 * MIB, 2, 12 * MIB]);
        assert_eq!(windows_held(std::iter::empty()), [0; 6]);
    }
}
