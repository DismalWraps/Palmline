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
        let guard = slot_guard();
        let blank = |first: usize, n: usize| {
            if guard {
                self.blank(first as u32, n as u32);
                GUARD_COUNTS[1].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                GUARD_COUNTS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let old = give_back(&self.next, &self.kept, self.dynamic_base, self.dynamic, at, n, blank, |given| {
            GUARD_COUNTS[0].fetch_add(u64::from(given), std::sync::atomic::Ordering::Relaxed);
            self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
            self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
        });
        for old in old {
            crate::host::retire_reference(old);
        }
    }

    /// Makes the `n` dynamic slots from heap slot `first` null views again,
    /// as the heap's making left them, with no shift, stride or structure
    /// mark: copies of a null view ([`null_block`]), a run at a time.
    fn blank(&self, first: u32, n: u32) {
        let (Some(host), Some(block)) = (host(), null_block()) else { return };
        // (No structure mark over a null: as `HostHeap::make_null`.)
        for index in first..first + n {
            self.unmark_structure(index);
            self.set_shift(index, 0);
            self.set_stride(index, 0);
        }
        let mut done = 0;
        while done < n {
            let k = (n - done).min(NULL_BLOCK);
            // SAFETY: slots of this heap, and a block of null views that
            // lives for the run; the heap kinds match.
            unsafe {
                host.device.CopyDescriptorsSimple(
                    k,
                    self.cpu(first + done),
                    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: block.cpu },
                    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                );
            }
            done += k;
        }
        for index in first..first + n {
            crate::shows::wrote(self.cpu(index), None, "null, given back");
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
///
/// `blank` is given each run of them (its first heap slot and its length)
/// first, under the same lock: the slot guard's null views
/// ([`slot_guard`]) go in while no other taker can have the slots, and
/// before the caller lets go of what they showed.
fn give_back<T>(
    next: &Mutex<(u32, Vec<bool>)>,
    kept: &[Mutex<Option<T>>],
    base: u32,
    dynamic: u32,
    at: u32,
    n: u32,
    mut blank: impl FnMut(usize, usize),
    given: impl FnOnce(u32),
) -> Vec<T> {
    let mut old = Vec::new();
    let mut guard = next.lock().unwrap_or_else(|e| e.into_inner());
    let end = at.saturating_add(n).min(dynamic) as usize;
    if let Some(slots) = guard.1.get_mut(at as usize..end) {
        let heap_index = |i: usize| (base as usize).saturating_add(at as usize + i);
        let mut run: Option<(usize, usize)> = None;
        for (i, taken) in slots.iter().enumerate() {
            match (*taken, run) {
                (true, None) => run = Some((heap_index(i), 1)),
                (true, Some((first, len))) => run = Some((first, len + 1)),
                (false, Some((first, len))) => {
                    blank(first, len);
                    run = None;
                }
                (false, None) => {}
            }
        }
        if let Some((first, len)) = run {
            blank(first, len);
        }
        let mut count = 0;
        for (i, taken) in slots.iter_mut().enumerate() {
            if !*taken {
                continue;
            }
            count += 1;
            if let Some(slot) = kept.get(heap_index(i))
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

/// The null views [`HostHeap::blank`] copies from: a block of
/// [`NULL_BLOCK`] in a heap the shaders do not see, made at its first use.
struct NullBlock {
    _heap: ID3D12DescriptorHeap,
    cpu: usize,
}
// SAFETY: D3D12 heaps are free-threaded; the block is only read once made.
unsafe impl Send for NullBlock {}
// SAFETY: as above.
unsafe impl Sync for NullBlock {}

/// The null views in [`NullBlock`]: a run longer than this is copied in parts.
const NULL_BLOCK: u32 = 1024;

fn null_block() -> Option<&'static NullBlock> {
    static BLOCK: std::sync::OnceLock<Option<NullBlock>> = std::sync::OnceLock::new();
    BLOCK
        .get_or_init(|| {
            let host = host()?;
            // SAFETY: plain heap creation, then copies inside it.
            unsafe {
                let heap: ID3D12DescriptorHeap = host
                    .device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: NULL_BLOCK,
                        ..Default::default()
                    })
                    .inspect_err(|e| tracing::warn!(error = %e, "slot guard: its block of null views was not made, slots given back stay as they were"))
                    .ok()?;
                let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
                let step = host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
                let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + i as usize * step };
                super::null_views::null_view(at(0));
                let mut filled = 1;
                while filled < NULL_BLOCK {
                    let n = filled.min(NULL_BLOCK - filled);
                    host.device.CopyDescriptorsSimple(n, at(filled), at(0), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                    filled += n;
                }
                Some(NullBlock { _heap: heap, cpu })
            }
        })
        .as_ref()
}

/// Whether a dynamic slot given back is made a null view again
/// (`PALMLINE_SLOT_GUARD`: on unless `0`, `off`, `false` or `no`).
///
/// A list's single slots and root views show what the list holds, and the
/// list lets go of it once its submission has run; the slots go back to the
/// ring then. Without the guard a slot given back goes on showing the
/// resource until a later taker writes it, which may be long after the
/// resource is destroyed: a read of the slot meanwhile (a list the title
/// runs again after its slots were given back, an index a shader computes
/// past the title's slots) reads freed memory, a page fault of the card
/// that removes the device. With the guard every slot of the view heap
/// that is not null shows something a reference holds: a title slot its
/// own ([`HostHeap::keep`]), a staged view its own, a taken single slot its
/// list's. The cost is one descriptor copy per slot given back.
pub(crate) fn slot_guard() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = slot_guard_for(std::env::var("PALMLINE_SLOT_GUARD").ok().as_deref());
        if !on {
            tracing::info!("slot guard off (PALMLINE_SLOT_GUARD): dynamic view slots given back keep their last view");
        }
        on
    })
}

/// Since the last [`guard_line`]: dynamic slots given back, of them made
/// null by the slot guard, and the runs those were copied in.
static GUARD_COUNTS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The report's line of the slot guard: per frame since the last line, the
/// dynamic slots given back and how many of them it made null, in how many
/// runs (with the guard off: none).
pub(crate) fn guard_line() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static FRAME: AtomicU64 = AtomicU64::new(0);
    let now = crate::frame::current();
    let frames = now.saturating_sub(FRAME.swap(now, Relaxed)).max(1) as f64;
    let [given, nulled, runs] = GUARD_COUNTS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "slot guard ({}, PALMLINE_SLOT_GUARD): per frame {given:.0} dynamic slots given back, {nulled:.0} of them made \
         null in {runs:.1} runs",
        if slot_guard() { "on" } else { "off" }
    );
}

/// [`slot_guard`] for the switch's `value`.
fn slot_guard_for(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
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
                    retired.extend(give_back(&next, &kept, 0, 1, 0, 1, |_, _| {}, |given| count = given));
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
        let old = give_back(&next, &kept, 2, 4, 0, 3, |_, _| {}, |given| count = given);
        assert_eq!((count, old), (2, vec![2, 4]));
        assert_eq!(*kept[3].lock().unwrap(), Some(3), "a free slot keeps what it had");
        assert_eq!(next.lock().unwrap().1, [false, false, false, true]);
        let old = give_back(&next, &kept, 2, 4, 3, u32::MAX, |_, _| {}, |given| count = given);
        assert_eq!((count, old), (1, vec![5]));
        let old = give_back(&next, &kept, 2, 4, 9, 1, |_, _| panic!("nothing to blank"), |_| panic!("nothing to give back"));
        assert!(old.is_empty());
    }

    /// The slot guard's null views go into each run of taken slots, by its
    /// heap slots, before what the slots kept is let go; free slots in the
    /// range are not written.
    #[test]
    fn give_back_blanks_each_run_of_taken_slots_first() {
        let next = Mutex::new((0u32, vec![true, false, true, true, false, true]));
        let kept: Vec<Mutex<Option<u32>>> = (0..8).map(|i| Mutex::new(Some(i))).collect();
        let mut runs = Vec::new();
        let old = give_back(
            &next,
            &kept,
            2,
            6,
            0,
            6,
            |first, n| {
                // What the run kept is still kept: it is let go after.
                assert!((first..first + n).all(|i| kept[i].lock().unwrap().is_some()));
                runs.push((first, n));
            },
            |_| {},
        );
        assert_eq!(runs, [(2, 1), (4, 2), (7, 1)]);
        assert_eq!(old, [2, 4, 5, 7]);
    }

    #[test]
    fn the_slot_guard_is_on_unless_turned_off() {
        assert!(slot_guard_for(None));
        assert!(slot_guard_for(Some("1")));
        assert!(slot_guard_for(Some("on")));
        for off in ["0", "off", "OFF", " false ", "no"] {
            assert!(!slot_guard_for(Some(off)), "{off:?}");
        }
    }

    /// The descriptor bytes of host heap slot `index`. (A shader-visible
    /// heap's slots are in memory the CPU writes; read back here only.)
    fn descriptor_bytes(heap: &HostHeap, index: u32) -> Vec<u8> {
        let step = heap.step as usize;
        // SAFETY: a slot inside the live heap's CPU range.
        unsafe { (0..step).map(|k| ((heap.cpu(index).ptr + k) as *const u8).read_volatile()).collect() }
    }

    fn texture(width: u64) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain object creation from live descriptions.
        unsafe {
            host().expect("asked before").device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut made,
            )
        }
        .expect("a texture on the card");
        made.expect("a texture on the card")
    }

    /// A list's single slots that showed a texture, given back once its
    /// submission has run, show no raw view of it any more when the
    /// texture is destroyed: each is a null view again. A slot of the same
    /// run that showed nothing stays null; a slot taken by another list is
    /// not touched.
    #[test]
    fn a_texture_let_go_leaves_no_view_of_it_in_slots_given_back() {
        if host().is_none() {
            eprintln!("no host GPU; skipped");
            return;
        }
        if !slot_guard() {
            eprintln!("PALMLINE_SLOT_GUARD is off; skipped");
            return;
        }
        let device = &host().expect("asked").device;
        let heap = HostHeap::new(false, 64).expect("a host view heap");
        let first = heap.dynamic(4).expect("dynamic slots");
        let other = heap.dynamic(1).expect("a dynamic slot of another list");
        for index in first..first + 4 {
            super::super::null_views::null_view(heap.cpu(index));
        }
        let null = descriptor_bytes(&heap, first);
        let (shown, theirs) = (texture(64), texture(128));
        // SAFETY: live textures and slots of the heap.
        unsafe {
            for index in first..first + 3 {
                device.CreateShaderResourceView(&shown, None, heap.cpu(index));
            }
            device.CreateShaderResourceView(&theirs, None, heap.cpu(other));
        }
        let view = descriptor_bytes(&heap, first);
        let their_view = descriptor_bytes(&heap, other);
        assert_ne!(view, null, "a view of a texture is not the null view's bytes");
        heap.release(first, 4);
        drop(shown);
        for index in first..first + 4 {
            assert_eq!(descriptor_bytes(&heap, index), null, "slot {index} given back is a null view");
        }
        assert_eq!(descriptor_bytes(&heap, other), their_view, "a slot another list holds keeps its view");
        heap.release(other, 1);
        drop(theirs);
        assert_eq!(descriptor_bytes(&heap, other), null);
    }

    /// What the guard costs: one descriptor copy per slot given back
    /// (said, not asserted; `cargo test -- --nocapture` shows it).
    #[test]
    fn blanking_given_back_slots_costs_little() {
        if host().is_none() {
            eprintln!("no host GPU; skipped");
            return;
        }
        let heap = HostHeap::new(false, 64).expect("a host view heap");
        let first = heap.dynamic(64).expect("dynamic slots");
        let _ = null_block();
        const ROUNDS: u32 = 2000;
        let began = std::time::Instant::now();
        for _ in 0..ROUNDS {
            heap.blank(first, 64);
        }
        let per_run = began.elapsed().as_nanos() as f64 / f64::from(ROUNDS);
        let began = std::time::Instant::now();
        for _ in 0..ROUNDS {
            for index in first..first + 64 {
                heap.blank(index, 1);
            }
        }
        let per_slot = began.elapsed().as_nanos() as f64 / f64::from(ROUNDS * 64);
        eprintln!("slot guard: a run of 64 slots blanked in {per_run:.0} ns; one slot alone in {per_slot:.0} ns");
        heap.release(first, 64);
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
