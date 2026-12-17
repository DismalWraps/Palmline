//! Dynamic slots a list takes and gives back, and what a slot keeps of the
//! host resource it views.

use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::descriptor::View;
use crate::host::host;

use super::HostHeap;
#[cfg(feature = "diagnostics")]
use super::drawstat;
use super::make::{make, sampler_in_views};
use super::buffer_slots::view_stride_word;
use super::null_views::{neutral_for, null_buffer_view, null_for, null_stride_word};

impl HostHeap {
    /// `n` consecutive free dynamic slots (view heaps only), taken until
    /// [`HostHeap::release`]: the first's index.
    pub(crate) fn dynamic(&self, n: u32) -> Option<u32> {
        let _zone = palmline_tracy::zone_fine!("tables: take dynamic slots");
        if self.sampler || n == 0 || n > self.dynamic {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicAsked, 1);
        let mut guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let (next, taken) = &mut *guard;
        let enough = self.free.load(std::sync::atomic::Ordering::Relaxed) >= n
            && n < self.too_long.load(std::sync::atomic::Ordering::Relaxed);
        let n = n as usize;
        let found = if enough { free_run(taken, *next as usize, n) } else { None };
        let Some(first) = found else {
            if enough {
                self.too_long.fetch_min(n as u32, std::sync::atomic::Ordering::Relaxed);
            }
            static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let failures = REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if dynamic_refusal_due(failures) {
                tracing::warn!(n, failures, "dynamic descriptor slots: no free run, what asked for it is not made");
            }
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                add(C::DynamicRefused, 1);
                add(C::DynamicNs, started.elapsed().as_nanos() as u64);
            }
            return None;
        };
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicNs, started.elapsed().as_nanos() as u64);
        taken[first..first + n].fill(true);
        self.free.fetch_sub(n as u32, std::sync::atomic::Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        drawstat::free_left(self.free.load(std::sync::atomic::Ordering::Relaxed));
        *next = ((first + n) % self.dynamic as usize) as u32;
        Some(self.dynamic_base + first as u32)
    }

    /// Gives back `n` dynamic slots from `first` (an index [`dynamic`]
    /// returned).
    ///
    /// [`dynamic`]: HostHeap::dynamic
    pub(crate) fn release(&self, first: u32, n: u32) {
        let Some(at) = first.checked_sub(self.dynamic_base) else {
            return;
        };
        let old = give_back(&self.next, &self.kept, self.dynamic_base, self.dynamic, at, n, |given| {
            self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
            self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
        });
        for old in old {
            crate::host::retire_reference(old);
        }
    }

    /// Whether slot `index` keeps nothing itself: a slot past the title's.
    /// What a list's single slot shows is held by the list, and what
    /// another user kept in the slot went when the slot was given back
    /// ([`HostHeap::release`]).
    pub(super) fn held_by_lists(&self, index: u32) -> bool {
        index >= self.count
    }

    /// Makes slot `index` (a single slot of a list) from `view`, a null view if the host cannot: the host resource it
    /// shows, for the list to hold.
    pub(crate) fn make_held(&self, index: u32, view: &View) -> Option<ID3D12Resource> {
        #[cfg(feature = "diagnostics")]
        {
            crate::nullviews::clear();
            crate::nullviews::path(crate::nullviews::PATH_LIST);
        }
        // A sampler's record in a view heap is never made (`sampler_in_views`):
        // the null-view path below covers it.
        let kept = if !self.sampler && sampler_in_views(view, "a slot made for a list") {
            None
        } else {
            make(view, self.cpu(index))
        };
        if kept.is_none() {
            // A plain 2D texture view samples the host's grey stand-in, not
            // zeros; the host keeps it for the whole run, so no list holds it.
            let _ = neutral_for(view, self.cpu(index));
        }
        self.set_shift(index, kept.as_ref().map_or(0, |k| k.1));
        self.set_stride(index, if kept.is_some() { view_stride_word(view) } else { null_stride_word(view) });
        let kept = kept.map(|k| k.0);
        #[cfg(feature = "diagnostics")]
        self.set_null_why(index, crate::nullviews::last());
        #[cfg(feature = "diagnostics")]
        if let Some(Some(resource)) = &kept {
            crate::host::shown_after_let_go(resource, index, "held by a list");
        }
        kept.flatten()
    }

    /// Makes slot `index` (as [`HostHeap::make_held`]) a null view of the
    /// kind `view` is.
    pub(crate) fn make_null_for(&self, index: u32, view: &View) {
        null_for(view, self.cpu(index));
        self.set_shift(index, 0);
        self.set_stride(index, null_stride_word(view));
    }

    /// Slot `index` now views `resource` (or nothing of the host's).
    pub(super) fn keep(&self, index: u32, resource: Option<ID3D12Resource>) {
        #[cfg(feature = "diagnostics")]
        if let Some(resource) = &resource {
            crate::host::shown_after_let_go(resource, index, "kept by the slot");
        }
        if let Some(slot) = self.kept.get(index as usize) {
            let old = std::mem::replace(&mut *slot.lock().unwrap_or_else(|e| e.into_inner()), resource);
            // A running submission may still read the old resource through
            // this slot.
            if let Some(old) = old {
                crate::host::retire_reference(old);
            }
        }
    }

    /// Slot `index` now views `resource`. A slot that held it already is
    /// left as it is: the views made at a bind are nearly all of one buffer
    /// (the fed heap's), and a reference taken and the old one
    /// retired for each is a count all recording threads write, and with a
    /// submission running a lock they share and an allocation.
    pub(super) fn keep_shown(&self, index: u32, resource: &ID3D12Resource) {
        use windows::core::Interface;
        #[cfg(feature = "diagnostics")]
        crate::host::shown_after_let_go(resource, index, "kept by the slot");
        if let Some(slot) = self.kept.get(index as usize) {
            let mut kept = slot.lock().unwrap_or_else(|e| e.into_inner());
            if kept.as_ref().is_some_and(|k| k.as_raw() == resource.as_raw()) {
                return;
            }
            let old = kept.replace(resource.clone());
            drop(kept);
            // As in `keep`.
            if let Some(old) = old {
                crate::host::retire_reference(old);
            }
        }
    }

    /// Makes slot `index` (a dynamic one) a raw buffer view of `len` bytes
    /// of `buffer` from byte `offset` (a multiple of 16): a root SRV with a
    /// size, whose reads past it return zeros instead of reaching whatever
    /// the host placed after the buffer.
    pub(crate) fn raw_at(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        let Some(host) = host() else { return };
        let elements = (len / 4).clamp(1, u64::from(u32::MAX)) as u32;
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: offset / 4,
                    NumElements: elements,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        crate::byteviews::srv(&host.device, buffer, &desc, 4, self.cpu(index));
        self.set_shift(index, 0);
        self.set_stride(index, 0);
        self.keep_shown(index, buffer);
    }

    /// Makes slot `index` (a dynamic one) a raw buffer view that reads
    /// zeros.
    pub(crate) fn null_raw_at(&self, index: u32) {
        null_buffer_view(self.cpu(index));
        self.set_shift(index, 0);
        self.set_stride(index, 0);
        self.keep(index, None);
    }

    /// Makes slot `index` (a dynamic one) a raw unordered access view of
    /// `len` bytes of `buffer` from byte `offset` (a multiple of 16): a
    /// root UAV with a size, whose accesses past it do nothing instead of
    /// reaching whatever the host placed after the buffer.
    pub(crate) fn raw_uav_at(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        let Some(host) = host() else { return };
        let elements = (len / 4).clamp(1, u64::from(u32::MAX)) as u32;
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    FirstElement: offset / 4,
                    NumElements: elements,
                    StructureByteStride: 0,
                    CounterOffsetInBytes: 0,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                },
            },
        };
        // SAFETY: a slot of our heap and a live buffer covering the range.
        unsafe {
            host.device.CreateUnorderedAccessView(
                buffer,
                None::<&ID3D12Resource>,
                Some(&desc),
                self.cpu(index),
            );
            crate::shows::wrote(self.cpu(index), Some(buffer), "as a root view's raw buffer view")
        };
        self.set_shift(index, 0);
        self.set_stride(index, 0);
        self.keep_shown(index, buffer);
    }

    /// Makes slot `index` (a dynamic one) a raw unordered access view of
    /// nothing: reads give zeros, writes are dropped.
    pub(crate) fn null_raw_uav_at(&self, index: u32) {
        self.set_shift(index, 0);
        self.set_stride(index, 0);
        let Some(host) = host() else {
            self.keep(index, None);
            return;
        };
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    NumElements: 1,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    ..Default::default()
                },
            },
        };
        // SAFETY: a slot of our heap; a null resource is allowed with a desc.
        unsafe {
            host.device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&desc),
                self.cpu(index),
            )
        };
        crate::shows::wrote(self.cpu(index), None, "null");
        // Last: a submission that starts before the view is written may
        // still read what the slot showed.
        self.keep(index, None);
    }
}

/// Marks the dynamic slots `at..at + n` (from `base` on in `kept`) free
/// and returns what they kept, for the caller to retire; `given` is told,
/// under `next`'s lock, how many of them were taken.
///
/// A list's slots keep nothing (the list holds what they show): what
/// another user of the slots kept goes here, not when the slot is next
/// written. It is taken while the slots still read taken and `next` is
/// held: once they read free, another taker may get them and keep its own
/// resources there, which a later take here would retire from under it.
/// Only slots that were taken are emptied.
fn give_back<T>(
    next: &Mutex<(u32, Vec<bool>)>,
    kept: &[Mutex<Option<T>>],
    base: u32,
    dynamic: u32,
    at: u32,
    n: u32,
    given: impl FnOnce(u32),
) -> Vec<T> {
    let mut old = Vec::new();
    let mut guard = next.lock().unwrap_or_else(|e| e.into_inner());
    let end = at.saturating_add(n).min(dynamic) as usize;
    if let Some(slots) = guard.1.get_mut(at as usize..end) {
        let mut count = 0;
        for (i, taken) in slots.iter_mut().enumerate() {
            if !*taken {
                continue;
            }
            count += 1;
            let index = (base as usize).saturating_add(at as usize + i);
            if let Some(slot) = kept.get(index)
                && let Some(resource) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                old.push(resource);
            }
            *taken = false;
        }
        given(count);
    }
    drop(guard);
    old
}

/// The first of `n` free slots in a row in `taken`, searched from `next`
/// round the ring (a run does not wrap past the end).
pub(crate) fn free_run(taken: &[bool], next: usize, n: usize) -> Option<usize> {
    let len = taken.len();
    if n == 0 || n > len {
        return None;
    }
    let (mut run, mut last) = (0, usize::MAX);
    for at in search_order(len, next, n) {
        if at != last.wrapping_add(1) {
            run = 0;
        }
        last = at;
        run = if taken[at] { 0 } else { run + 1 };
        if run == n {
            return Some(at + 1 - n);
        }
    }
    None
}

/// The slots [`free_run`] looks at, in order: from `next` to the end, then
/// from the start up to `n - 1` slots past `next`, so a free run that lies
/// across `next` is found too. From `next == 0` the first part is the whole
/// ring and there is nothing before `next` to come back for. `n` is at
/// least 1 ([`free_run`] returns before it otherwise).
pub(crate) fn search_order(len: usize, next: usize, n: usize) -> impl Iterator<Item = usize> {
    let next = next.min(len);
    let back = if next == 0 { 0 } else { (next + n - 1).min(len) };
    (next..len).chain(0..back)
}

#[cfg(test)]
mod free_run_tests {
    use super::{free_run, search_order};

    fn ring(taken: &str) -> Vec<bool> {
        taken.bytes().map(|b| b == b'x').collect()
    }

    #[test]
    fn finds_the_first_run_from_next() {
        let t = ring("x..x...x");
        assert_eq!(free_run(&t, 0, 2), Some(1));
        assert_eq!(free_run(&t, 3, 2), Some(4));
        assert_eq!(free_run(&t, 3, 3), Some(4));
    }

    #[test]
    fn wraps_to_the_start() {
        let t = ring("..xxxx.x");
        assert_eq!(free_run(&t, 4, 2), Some(0));
    }

    /// The case the old search missed: a free run across `next`.
    #[test]
    fn finds_a_run_across_next() {
        let t = ring("xx....xx");
        assert_eq!(free_run(&t, 4, 4), Some(2));
        assert_eq!(free_run(&t, 3, 3), Some(3));
        // The run starts before `next` and ends at its last slot, `next + n - 2`:
        // the second part of the search must reach that far.
        assert_eq!(free_run(&t, 3, 4), Some(2));
    }

    #[test]
    fn a_run_does_not_wrap_past_the_end() {
        let t = ring("..xxxx..");
        assert_eq!(free_run(&t, 6, 3), None);
        assert_eq!(free_run(&t, 6, 2), Some(6));
    }

    /// From 0 each slot is looked at once: a failed search on a fragmented
    /// ring does not go over its first slots again under the lock.
    #[test]
    fn from_zero_each_slot_is_looked_at_once() {
        assert!(search_order(8, 0, 3).eq(0..8));
        assert_eq!(free_run(&ring(".x.x.x.x"), 0, 3), None);
        // From elsewhere the search comes back n - 1 slots past `next`.
        assert!(search_order(8, 5, 3).eq((5..8).chain(0..7)));
        assert!(search_order(8, 9, 3).eq(0..8));
    }

    #[test]
    fn nothing_free_or_too_long() {
        assert_eq!(free_run(&ring("xxxx"), 1, 1), None);
        assert_eq!(free_run(&ring("...."), 0, 5), None);
        assert_eq!(free_run(&ring("...."), 0, 0), None);
        assert_eq!(free_run(&ring("...."), 9, 4), Some(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slot given back and taken again at once keeps what its new taker
    /// put there: the release takes the old resource before the slot reads
    /// free, never the new one after (one slot, two threads, many rounds).
    #[test]
    fn a_released_slot_taken_again_keeps_the_new_takers_resource() {
        use std::sync::{Arc, Barrier};
        const ROUNDS: usize = 20_000;
        let next = Arc::new(Mutex::new((0u32, vec![true])));
        let kept: Arc<Vec<Mutex<Option<usize>>>> = Arc::new(vec![Mutex::new(None)]);
        let barrier = Arc::new(Barrier::new(2));
        let releaser = {
            let (next, kept, barrier) = (Arc::clone(&next), Arc::clone(&kept), Arc::clone(&barrier));
            std::thread::spawn(move || {
                let mut retired = Vec::new();
                for round in 0..ROUNDS {
                    // The slot is taken and keeps this round's old resource.
                    *kept[0].lock().unwrap() = Some(2 * round);
                    next.lock().unwrap().1[0] = true;
                    barrier.wait();
                    let mut count = 0;
                    retired.extend(give_back(&next, &kept, 0, 1, 0, 1, |given| count = given));
                    assert_eq!(count, 1);
                    barrier.wait();
                    // The taker looks at the slot before the next round.
                    barrier.wait();
                }
                retired
            })
        };
        let mut lost = 0;
        for round in 0..ROUNDS {
            barrier.wait();
            // Take the slot as soon as it reads free, and keep a new resource.
            loop {
                let mut guard = next.lock().unwrap();
                if !guard.1[0] {
                    guard.1[0] = true;
                    break;
                }
                drop(guard);
                std::hint::spin_loop();
            }
            let old = kept[0].lock().unwrap().replace(2 * round + 1);
            assert_ne!(old, Some(2 * round + 1));
            barrier.wait();
            if *kept[0].lock().unwrap() != Some(2 * round + 1) {
                lost += 1;
            }
            barrier.wait();
        }
        let retired = releaser.join().unwrap();
        assert_eq!(lost, 0, "the new taker's resource was taken from it");
        assert!(retired.iter().all(|r| r % 2 == 0), "a new taker's resource was retired");
        // Every old resource went exactly once: by the release, or (when the
        // new taker came first, which the slot's lock orders) never kept.
        assert!(retired.len() <= ROUNDS);
    }

    /// Only slots that were taken are emptied and counted, and a range past
    /// the dynamic slots or one that overflows is cut where they end.
    #[test]
    fn give_back_counts_and_empties_only_taken_slots() {
        let next = Mutex::new((0u32, vec![true, false, true, true]));
        let kept: Vec<Mutex<Option<u32>>> = (0..6).map(|i| Mutex::new(Some(i))).collect();
        let mut count = 0;
        let old = give_back(&next, &kept, 2, 4, 0, 3, |given| count = given);
        assert_eq!((count, old), (2, vec![2, 4]));
        assert_eq!(*kept[3].lock().unwrap(), Some(3), "a free slot keeps what it had");
        assert_eq!(next.lock().unwrap().1, [false, false, false, true]);
        let old = give_back(&next, &kept, 2, 4, 3, u32::MAX, |given| count = given);
        assert_eq!((count, old), (1, vec![5]));
        let old = give_back(&next, &kept, 2, 4, 9, 1, |_| panic!("nothing to give back"));
        assert!(old.is_empty());
    }
}

/// Whether the `failures`-th refusal of dynamic slots is worth a warning:
/// the first and every 1024th after, so that an exhaustion that lasts
/// stays visible in the log without a line per refusal.
pub(crate) fn dynamic_refusal_due(failures: u64) -> bool {
    failures == 1 || failures.is_multiple_of(1024)
}

#[cfg(test)]
#[test]
fn dynamic_slot_refusals_warn_first_and_every_1024th() {
    assert!(dynamic_refusal_due(1));
    assert!(!dynamic_refusal_due(2));
    assert!(!dynamic_refusal_due(1023));
    assert!(dynamic_refusal_due(1024));
    assert!(!dynamic_refusal_due(1025));
    assert!(dynamic_refusal_due(2048));
}
