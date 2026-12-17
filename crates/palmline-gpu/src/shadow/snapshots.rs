//! Snapshots of ranges shaders write, taken before a submission's lists go
//! to the card, and the pool of their memory.

#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use super::flights::RACE;
use super::wide::{copy_jobs, wide};

/// Snapshot memory kept for reuse (already touched, so no page faults).
pub(super) static POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// An empty buffer with room for `n` bytes, from the pool if it has one
/// of about that size: a small copy's snapshot took the 174 MB buffer kept
/// for the big heap's, which then got another, until eight of them were
/// reserved (1.4 GB in one run).
pub(super) fn pooled(n: usize) -> Vec<u8> {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let most = n.saturating_mul(4).max(1 << 20);
    let fit = pool
        .iter()
        .enumerate()
        .filter(|(_, v)| v.capacity() >= n && v.capacity() <= most)
        .min_by_key(|(_, v)| v.capacity())
        .map(|(i, _)| i);
    let mut v = match fit {
        Some(i) => pool.swap_remove(i),
        None => Vec::with_capacity(n),
    };
    v.clear();
    v
}

/// Maximum total capacity (64 MiB) and single-buffer ceiling retained in [`POOL`].
const SNAPSHOT_POOL_KEPT: usize = 64 << 20;

/// Returns a snapshot buffer to the pool: refuses zero-capacity buffers and
/// single buffers larger than [`SNAPSHOT_POOL_KEPT`], keeps at most 8 buffers
/// totaling at most [`SNAPSHOT_POOL_KEPT`] bytes, and drops evictions outside
/// [`POOL`]'s lock.
pub(super) fn give_back(v: Vec<u8>) {
    if v.capacity() == 0 || v.capacity() > SNAPSHOT_POOL_KEPT {
        return;
    }
    let dropped = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.push(v);
        pool.sort_by_key(|v| std::cmp::Reverse(v.capacity()));
        let mut dropped = if pool.len() > 8 {
            pool.drain(8..).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut total = 0usize;
        let mut i = 0;
        while i < pool.len() {
            let next = total.saturating_add(pool[i].capacity());
            if next <= SNAPSHOT_POOL_KEPT {
                total = next;
                i += 1;
            } else {
                dropped.push(pool.remove(i));
            }
        }
        dropped
    };
    drop(dropped);
}

/// The snapshots noted while a submission is prepared
/// (from, to, bytes), taken by [`take_snapshots`].
pub(super) static SNAPS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());

/// When a submission's refreshes are done and before its lists go to the
/// card: takes the snapshots [`Shadow::writing`] noted.
pub(crate) fn take_snapshots() {
    let _zone = palmline_tracy::zone!("snapshots of ranges shaders may write");
    let snaps = std::mem::take(&mut *SNAPS.lock().unwrap_or_else(|e| e.into_inner()));
    if snaps.is_empty() {
        return;
    }
    RACE[6].fetch_add(snaps.len() as u64, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    let _timed = Timed(std::time::Instant::now(), 9);
    #[cfg(feature = "diagnostics")]
    SNAP_STATS[8].fetch_add(1, Ordering::Relaxed);
    let work = super::Work::bytes(snaps.len(), snaps.iter().map(|s| s.2).sum());
    wide(work, copy_jobs(snaps));
}

/// Diagnostics, since the last frame-rate line, of [`Shadow::writing`]:
/// calls (0), declared ranges they found in the copy (1), microseconds
/// waiting for the lock of `pending` (2), of the flights' counts (3), of
/// `before` (4), (5 unused); snapshot buffers made (6) and
/// the microseconds that took (7); [`take_snapshots`] calls (8) and their
/// microseconds (9); bytes noted for snapshots (10); flights' counted
/// ranges the calls found (11); calls that found the snapshot's memory
/// without `before`'s lock (12).
#[cfg(feature = "diagnostics")]
pub(super) static SNAP_STATS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];

/// [`SNAP_STATS`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn snap_stats() -> [u64; 13] {
    std::array::from_fn(|i| SNAP_STATS[i].swap(0, Ordering::Relaxed))
}

/// Diagnostics: adds the microseconds since its start to [`SNAP_STATS`]'s
/// slot when dropped.
#[cfg(feature = "diagnostics")]
struct Timed(std::time::Instant, usize);

#[cfg(feature = "diagnostics")]
impl Drop for Timed {
    fn drop(&mut self) {
        SNAP_STATS[self.1].fetch_add(self.0.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// `m` locked; with diagnostics, the time spent waiting for it (only when
/// it was held) counted in [`SNAP_STATS`]'s slot `slot`.
pub(super) fn locked<T>(m: &Mutex<T>, slot: usize) -> std::sync::MutexGuard<'_, T> {
    match m.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            #[cfg(feature = "diagnostics")]
            let waiting = std::time::Instant::now();
            let g = m.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(feature = "diagnostics")]
            SNAP_STATS[slot].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            #[cfg(not(feature = "diagnostics"))]
            let _ = slot;
            g
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::shadow::lookup::HEAP_TABLE_BYTES;
    use crate::shadow::lookup::NULL_PAGE;
    use crate::shadow::lookup::kept_once;
    use crate::shadow::uploads::in_place_of_unfilled;
    use crate::shadow::uploads::unfilled_tail;
    use crate::shadow::uploads::uploaded_buffer;
    use std::sync::atomic::AtomicU64;
    use super::*;

    /// A make that fails is asked again, but not in the frame it failed in; one that succeeded
    /// is kept, and no later ask makes again.
    #[test]
    fn a_failed_make_is_retried_next_frame_and_a_made_value_is_kept() {
        let cell = std::sync::OnceLock::new();
        let failed = AtomicU64::new(0);
        let mut makes = 0;
        let mut ask = |frame: u64, value: Option<u32>| {
            kept_once(&cell, &failed, frame, || {
                makes += 1;
                value
            })
            .copied()
        };
        assert_eq!(ask(5, None), None);
        // The same frame: not made again, even where it would succeed.
        assert_eq!(ask(5, Some(7)), None);
        // The next: made again, and it fails again.
        assert_eq!(ask(6, None), None);
        assert_eq!(ask(6, Some(7)), None);
        // A later frame: made, kept.
        assert_eq!(ask(8, Some(7)), Some(7));
        // Kept: a later ask, whatever it would give, in any frame, does not make.
        assert_eq!(ask(8, Some(9)), Some(7));
        assert_eq!(ask(9, None), Some(7));
        assert_eq!(makes, 3);
        // Frame 0 is a frame like any other.
        let cell = std::sync::OnceLock::new();
        let failed = AtomicU64::new(0);
        assert_eq!(kept_once(&cell, &failed, 0, || None::<u32>), None);
        assert_eq!(kept_once(&cell, &failed, 0, || Some(1)), None);
        assert_eq!(kept_once(&cell, &failed, 1, || Some(1)), Some(&1));
    }

    /// A shader clamps the heap index it computes to `SLOT_STRIDES_COUNT - 1`
    /// and reads that dword of each table through a root view, which has no
    /// size: the buffer of zeros standing for a table holds the dword of
    /// every index it can name, which the 64 KiB buffer of zeros does not.
    #[test]
    fn the_zeros_of_a_heap_table_hold_every_index_a_shader_can_name() {
        let last = u64::from(palmline_shader::emit::SLOT_STRIDES_COUNT - 1);
        assert!((last + 1) * 4 <= HEAP_TABLE_BYTES);
        assert!(HEAP_TABLE_BYTES > NULL_PAGE);
    }

    /// A placed copy with no first upload is never the answer: the zeroed
    /// copy stands for it, or nothing does, and it is let go in both cases.
    #[test]
    fn an_unfilled_placed_copy_is_never_stored() {
        // What happened, in order: the placed copy goes before the zeroed
        // one is asked for.
        let did = std::cell::RefCell::new(Vec::new());
        let make = |made: Option<&'static str>| {
            did.borrow_mut().push("zeroed asked for");
            made
        };
        let let_go = |copy: &'static str| did.borrow_mut().push(copy);
        let stored = in_place_of_unfilled("placed", true, || make(Some("zeroed")), let_go);
        assert_eq!(stored, Some("zeroed"));
        assert_eq!(*did.borrow(), ["placed", "zeroed asked for"]);
        did.borrow_mut().clear();
        let stored = in_place_of_unfilled("placed", true, || make(None), let_go);
        assert_eq!(stored, None, "no committed buffer: no copy, not the placed one");
        assert_eq!(*did.borrow(), ["placed", "zeroed asked for"]);
    }

    /// What an upload leaves of a copy: the tail past the object's bytes,
    /// none where the object fills its buffer or (never made so) is longer.
    #[test]
    fn the_unfilled_tail_is_the_buffer_past_the_upload() {
        assert_eq!(unfilled_tail(1 << 16, 1024), (1 << 16) - 1024);
        assert_eq!(unfilled_tail(3 << 16, (2 << 16) + 1), (1 << 16) - 1);
        assert_eq!(unfilled_tail(1 << 16, 1 << 16), 0);
        assert_eq!(unfilled_tail(1 << 16, (1 << 16) + 1), 0);
    }

    /// A copy made zeroed (committed, or packed) with no first upload stays
    /// the answer, as before the placed copies: it is not let go and no
    /// second buffer is asked for, where memory is short already.
    #[test]
    fn an_unfilled_zeroed_copy_is_kept_and_nothing_else_is_made() {
        let did = std::cell::RefCell::new(Vec::new());
        let make = || {
            did.borrow_mut().push("zeroed asked for");
            None
        };
        let let_go = |copy: &'static str| did.borrow_mut().push(copy);
        let stored = in_place_of_unfilled("committed", false, make, let_go);
        assert_eq!(stored, Some("committed"));
        assert!(did.borrow().is_empty(), "nothing let go, nothing made: {:?}", did.borrow());
    }

    /// What [`Shadow::uploaded_copy`] takes its buffer through: a copy that
    /// fits a piece is placed and nothing is committed for it; only a copy
    /// past the configured largest piece falls to the committed buffer.
    /// Skipped without a D3D12 device.
    #[test]
    fn an_uploaded_copy_is_placed_and_committed_only_past_the_largest_piece() {
        let _card_pool = crate::heaps::CARD_POOL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no D3D12 device: skipped");
            return;
        }
        let device = device.expect("a device");
        let largest = crate::heaps::largest_card_piece();
        for size in [1u64 << 16, 3 << 16, largest] {
            let mut committed = false;
            let buffer = uploaded_buffer(&device, size, false, || {
                committed = true;
                None
            });
            let (buffer, made_zeroed) = buffer.expect("a placed copy");
            assert!(!committed, "a copy of {size} bytes is placed, not committed");
            assert!(!made_zeroed, "a piece is not made zeroed");
            // SAFETY: a live buffer.
            assert_eq!(unsafe { buffer.GetDesc() }.Width, size);
            // The copy with no first upload: the committed, zeroed buffer,
            // and no piece is taken for it.
            let mut committed = false;
            let none = uploaded_buffer(&device, size, true, || {
                committed = true;
                None
            });
            assert!(committed && none.is_none(), "a copy of {size} bytes that must be zeroed is the committed one");
        }
        let mut committed = false;
        let none = uploaded_buffer(&device, largest + (1 << 16), false, || {
            committed = true;
            None
        });
        assert!(committed && none.is_none(), "past the largest piece the copy is the committed one");
    }

    #[test]
    fn snapshot_pool_caps_at_kept_and_rejects_oversized_single_buffers() {
        let _drain = std::mem::take(&mut *POOL.lock().unwrap_or_else(|e| e.into_inner()));
        // Single buffer > 64 MiB must be refused, not kept.
        give_back(Vec::with_capacity(SNAPSHOT_POOL_KEPT + 4096));
        assert!(POOL.lock().unwrap_or_else(|e| e.into_inner()).is_empty());

        // Returning 3 * 30 MiB = 90 MiB keeps total <= 64 MiB (at most 2 buffers = 60 MiB).
        for _ in 0..3 {
            give_back(Vec::with_capacity(30 << 20));
        }
        {
            let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
            let total: usize = pool.iter().map(Vec::capacity).sum();
            assert!(total <= SNAPSHOT_POOL_KEPT, "total {total} exceeded {SNAPSHOT_POOL_KEPT}");
            assert_eq!(pool.len(), 2);
        }

        // Reuse pops a matching buffer.
        let reused = pooled(20 << 20);
        assert!(reused.capacity() >= (20 << 20));
        assert_eq!(POOL.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
        drop(reused);
        let _drain = std::mem::take(&mut *POOL.lock().unwrap_or_else(|e| e.into_inner()));
    }
}
