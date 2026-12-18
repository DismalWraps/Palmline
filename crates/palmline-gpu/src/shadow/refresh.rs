//! Bringing a copy up to date for a submission: the ranges its lists read,
//! the pages written since their last copy, and exact-size root views.

use std::sync::Arc;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use crate::host::HostList;

use super::{NOT_WATCHED, Shadow};
use super::card::{WATCH_SCRATCH, joined};
use super::merge::{outside, outside_sorted};

/// Diagnostics, since the last frame-rate line: refreshes around declared
/// ranges ([`Shadow::update`]) and the gaps they refreshed.
#[cfg(feature = "diagnostics")]
static GAPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// [`GAPS`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn gaps_stats() -> [u64; 2] {
    std::array::from_fn(|i| GAPS[i].swap(0, Ordering::Relaxed))
}

impl Shadow {
    /// Brings `len` bytes at `address` up to date when `list` is submitted,
    /// and keeps the copy alive until the list is reset. `ask`: who asks,
    /// and what the title declared (diagnostics, `crate::askwhy`).
    pub(crate) fn refresh(self: &Arc<Self>, list: &HostList, address: u64, len: u64, ask: crate::askwhy::Ask) {
        let _zone = palmline_tracy::zone_fine!("mirror: refresh asked");
        let Some(offset) = self.offset_in(address) else { return };
        // The layer's card buffer: only held.
        if self.owned {
            self.owned_use(list, address, len, ask);
            return;
        }
        let len = len.min(self.len - offset);
        list.defer_refresh(self, address as usize, len as usize, ask);
    }

    /// Diagnostics (the bind path's repeat check, `crate::draw`): whether
    /// [`Shadow::refresh`] of `len` bytes at `address` in `list` would push
    /// nothing now: the list asked it since its refreshes were last emptied,
    /// or holds this copy whose card buffer is the layer's.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn refresh_asked(self: &Arc<Self>, list: &HostList, address: u64, len: u64) -> bool {
        let Some(offset) = self.offset_in(address) else { return false };
        if self.owned {
            return list.holds_copy(self);
        }
        let len = len.min(self.len - offset);
        list.refresh_asked(self, address as usize, len as usize)
    }

    /// Brings exactly `len` bytes at `address` up to date when `list` is
    /// submitted, copied whole from title memory with nothing asked of the
    /// guards or the write watch ([`Shadow::take_exact`]): a root view read
    /// by the engine's size (`crate::rootsize`). Keeps the copy alive until
    /// the list is reset.
    pub(crate) fn refresh_exact(self: &Arc<Self>, list: &HostList, address: u64, len: u64, ask: crate::askwhy::Ask) {
        let _zone = palmline_tracy::zone_fine!("mirror: exact refresh asked");
        if self.owned {
            self.owned_use(list, address, len, ask);
            return;
        }
        let len = len.min(self.start + self.len - address);
        list.defer_exact(self, address as usize, len as usize, ask);
    }

    /// At submission: copies what changed of `[address, address + len)`
    /// since it was last copied (all of it if the memory is not
    /// write-watched). Returns the bytes copied.
    pub(crate) fn update(&self, address: usize, len: usize) -> usize {
        let _zone = palmline_tracy::zone_fine!("mirror: bring a range up to date");
        // Memory the GPU owns: the copy holds its bytes.
        if self.owned {
            return 0;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        if from >= to {
            return 0;
        }
        let mut busy: Vec<(usize, usize)> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .filter(|&(a, e)| a < to && e > from)
            .collect();
        // Diagnostics: the bytes left alone under shader writes
        // (`crate::askwhy`).
        #[cfg(feature = "diagnostics")]
        if !busy.is_empty() && crate::askwhy::on() {
            let left: usize = outside(from, to, busy.clone()).iter().map(|r| r.1 - r.0).sum();
            crate::askwhy::busy(to - from - left);
        }
        // Diagnostics: the write-combined heap's bytes asked about, by
        // class (`crate::wcheap`).
        #[cfg(feature = "diagnostics")]
        if crate::regions::meets_wc_heap(from, to - from) {
            crate::wcheap::refresh(&self.held, &outside(from, to, busy.clone()));
        }
        // Final ranges there (`crate::finals`): taken once per generation,
        // never asked about; the rest as below.
        if crate::finals::touches(from, to) {
            if let Some(bytes) = self.update_final(&outside(from, to, busy.clone())) {
                return bytes;
            }
        }
        if !busy.is_empty() {
            // Around ranges shaders are writing: the gaps, each as below
            // (in the world most submissions have such ranges; copying the
            // gaps whole cost ~1 s per frame).
            busy.sort_unstable();
            let mut gaps = Vec::new();
            let mut at = from;
            for (a, e) in busy {
                if a > at {
                    gaps.push((at, a));
                }
                at = at.max(e);
            }
            if at < to {
                gaps.push((at, to));
            }
            #[cfg(feature = "diagnostics")]
            {
                GAPS[0].fetch_add(1, Ordering::Relaxed);
                GAPS[1].fetch_add(gaps.len() as u64, Ordering::Relaxed);
            }
            return gaps.into_iter().map(|(a, e)| self.update_free(a, e)).sum();
        }
        self.update_free(from, to)
    }

    /// [`Shadow::update`] of `gaps` (in order, apart; where no shader
    /// writes) when final ranges lie there (`crate::finals::refresh`):
    /// their parts the copy does not hold at their generation are copied,
    /// the others left alone with nothing asked, and the rest of each gap
    /// is brought up to date as
    /// [`Shadow::update_free`] does ([`Shadow::update_pieces`]). `None`
    /// (nothing done) if no final range meets a gap.
    fn update_final(&self, gaps: &[(usize, usize)]) -> Option<usize> {
        let mut any = false;
        let mut bytes = 0;
        // The parts outside final ranges, each with its gap.
        let mut pieces: Vec<(usize, usize, (usize, usize))> = Vec::new();
        for &(from, to) in gaps {
            let once = |a: usize, b: usize| {
                #[cfg(feature = "diagnostics")]
                crate::regions::why(a, b, crate::regions::Why::Final);
                self.copy(a, b)
            };
            match crate::finals::refresh(&self.held, from, to, crate::finals::Path::Refresh, once) {
                Some((plain, copied)) => {
                    any = true;
                    bytes += copied;
                    pieces.extend(plain.into_iter().map(|(a, b)| (a, b, (from, to))));
                }
                None => pieces.push((from, to, (from, to))),
            }
        }
        if !any {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        if crate::askwhy::on() {
            let all: usize = gaps.iter().map(|g| g.1 - g.0).sum();
            let plain: usize = pieces.iter().map(|p| p.1 - p.0).sum();
            crate::askwhy::finals(all - plain);
        }
        Some(bytes + self.update_pieces(&pieces))
    }

    /// [`Shadow::update`] of `[from, to)` (inside the buffer) where no
    /// shader writes.
    pub(super) fn update_free(&self, from: usize, to: usize) -> usize {
        if self.watched.load(Ordering::Relaxed) != NOT_WATCHED {
            #[cfg(feature = "diagnostics")]
            let asking = std::time::Instant::now();
            let copied_opt = WATCH_SCRATCH.with(|cell| {
                let mut written = cell.borrow_mut();
                let now = crate::watch::writes_into(from, to, &mut written)?;
                self.watched.store(1, Ordering::Relaxed);
                #[cfg(feature = "diagnostics")]
                {
                    crate::watch::observe(from, to);
                    let us = asking.elapsed().as_micros() as u64;
                    crate::regions::asked(from, us);
                    crate::askwhy::asked(from, to, us);
                }
                Some(self.copy_stale(from, to, now, &written))
            });
            if let Some(copied) = copied_opt {
                #[cfg(feature = "diagnostics")]
                {
                    use crate::copystat::{C, add};
                    add(C::Checked, (to - from) as u64);
                    add(C::Unchanged, (to - from).saturating_sub(copied) as u64);
                }
                return copied;
            }
            self.watched.store(NOT_WATCHED, Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::WholeBytes, (to - from) as u64);
        #[cfg(feature = "diagnostics")]
        crate::askwhy::whole(to - from);
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::regions::why(from, to, crate::regions::Why::Unwatched);
        self.copy(from, to);
        #[cfg(feature = "diagnostics")]
        crate::copystat::whole(from, to - from, started.elapsed().as_micros() as u64);
        to - from
    }

    /// Copies title memory `[from, to)`, cut to the buffer, into the copy.
    /// A window of title memory (not one the GPU owns) leaves out the parts
    /// of buffers the GPU has taken, each part copied under a guard that
    /// holds off a take until it is done.
    pub(super) fn copy(&self, from: usize, to: usize) -> usize {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (from.max(start), to.min(end));
        if from >= to {
            return 0;
        }
        if self.window && !self.owned {
            // The common case, nothing taken there, with one guard and
            // nothing allocated. Else the gaps between the taken ranges
            // read now, each guarded again for its copy: a take racing it
            // either comes before a gap's guard or waits for its copy.
            if let Some(ownership) = crate::regions::guard_not_taken(from, to - from) {
                let copied = self.copy_range_unowned(from, to);
                drop(ownership);
                self.card_changed(from - start, to - start);
                return copied;
            }
            let taken = crate::regions::taken_in(from, to);
            if let Some(parts) = copy_parts(from, to, self.window, self.owned, || taken) {
                return copy_guarded_parts(
                    parts,
                    crate::regions::guard_not_taken,
                    |lo, hi| self.copy_range_unowned(lo, hi),
                    |lo, hi| self.card_changed(lo - start, hi - start),
                );
            }
            // Let go between the failed guard and the read: the whole range
            // again, under a fresh guard.
            if let Some(ownership) = crate::regions::guard_not_taken(from, to - from) {
                let copied = self.copy_range_unowned(from, to);
                drop(ownership);
                self.card_changed(from - start, to - start);
                return copied;
            }
            return 0;
        }
        self.copy_range(from, to)
    }

    /// Copies a range already cut to this copy's title memory.
    #[inline]
    fn copy_range(&self, from: usize, to: usize) -> usize {
        let start = self.start as usize;
        #[cfg(feature = "diagnostics")]
        crate::regions::read(from, to);
        // SAFETY: inside the mapping (callers cut the range to the buffer).
        let at = unsafe { self.data.add(from - start) };
        crate::host::copy_mapped(at, from as *const u8, to - from, false);
        self.card_changed(from - start, to - start);
        to - from
    }

    /// [`Shadow::copy_range`] with the ownership guard held by the caller.
    #[inline]
    fn copy_range_unowned(&self, from: usize, to: usize) -> usize {
        let start = self.start as usize;
        #[cfg(feature = "diagnostics")]
        crate::regions::read(from, to);
        // SAFETY: inside the mapping (callers cut the range to the buffer).
        let at = unsafe { self.data.add(from - start) };
        crate::host::copy_mapped_unowned(at, from as *const u8, to - from);
        to - from
    }

    /// At submission, the ranges of title memory a submission's lists read
    /// through views of the engine's size (`crate::rootsize`), in any
    /// order: each is copied whole ([`Shadow::take_exact`]) but where
    /// shaders of a submission not yet copied back may be writing (those
    /// parts are left as [`Shadow::update`] leaves them), and where final
    /// ranges the copy holds lie (`crate::finals`).
    /// Returns the ranges after joining, the bytes copied and the bytes
    /// left alone under shader writes.
    pub(crate) fn take_exact(&self, ranges: &[(usize, usize)]) -> (usize, usize, usize) {
        if self.owned {
            return (0, 0, 0);
        }
        let ranges = self.cut(ranges);
        let (Some(&(from, _)), Some(&(_, to))) = (ranges.first(), ranges.last()) else {
            return (0, 0, 0);
        };
        // Sorted once for all the ranges (not cloned and sorted per range).
        let mut busy = self.busy(from, to);
        busy.sort_unstable();
        let free: Vec<(usize, usize)> = ranges.iter().flat_map(|&(lo, hi)| outside_sorted(lo, hi, &busy)).collect();
        let mut copied = 0;
        for &(lo, hi) in &free {
            // Final ranges there (`crate::finals`): taken once per
            // generation, then left alone.
            let once = |a: usize, b: usize| {
                crate::regions::why(a, b, crate::regions::Why::Final);
                self.copy(a, b)
            };
            let plain = match crate::finals::refresh(&self.held, lo, hi, crate::finals::Path::BySize, once) {
                Some((plain, bytes)) => {
                    copied += bytes;
                    plain
                }
                None => vec![(lo, hi)],
            };
            for (a, b) in plain {
                crate::regions::why(a, b, crate::regions::Why::BySize);
                copied += self.copy(a, b);
            }
        }
        let asked: usize = ranges.iter().map(|r| r.1 - r.0).sum();
        let free_bytes: usize = free.iter().map(|r| r.1 - r.0).sum();
        (ranges.len(), copied, asked - free_bytes)
    }

    /// `ranges` of title memory cut to the buffer, in order, those that
    /// overlap or touch as one.
    fn cut(&self, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        joined(ranges.iter().map(|&(a, b)| (a.max(start), b.min(end))).filter(|r| r.0 < r.1).collect())
    }

    /// The ranges shaders of a submission not yet copied back may be
    /// writing, cut to title memory `[from, to)`: what a refresh leaves
    /// alone, as [`Shadow::update`] does.
    fn busy(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|&&(a, e)| a < to && e > from)
            .map(|&(a, e)| (a.max(from), e.min(to)))
            .collect()
    }

    /// Before a copy-back puts `pieces` (offset in the copy, bytes) into
    /// title memory: their guards opened together
    /// (`crate::watch::opening`).
    pub(crate) fn opening(&self, pieces: impl Iterator<Item = (usize, usize)>) {
        let start = self.start as usize;
        crate::watch::opening(pieces.map(|(at, n)| (start + at, n)));
    }
}

/// The parts of `[from, to)` a copy may read when taken ranges must be left
/// out: only for a window of title memory (not one the GPU owns) that meets
/// a taken range (`taken`, asked only then).
#[inline]
fn copy_parts(
    from: usize,
    to: usize,
    window: bool,
    owned: bool,
    taken: impl FnOnce() -> Vec<(usize, usize)>,
) -> Option<Vec<(usize, usize)>> {
    if !window || owned {
        return None;
    }
    let taken = taken();
    (!taken.is_empty()).then(|| outside(from, to, taken))
}

/// Copies the parts each while its ownership guard is held; a part that is
/// taken by then is passed over.
#[inline]
fn copy_guarded_parts<G: Drop>(
    parts: impl IntoIterator<Item = (usize, usize)>,
    mut guard: impl FnMut(usize, usize) -> Option<G>,
    mut copy: impl FnMut(usize, usize) -> usize,
    mut changed: impl FnMut(usize, usize),
) -> usize {
    let mut copied = 0;
    for (lo, hi) in parts {
        let Some(ownership) = guard(lo, hi - lo) else {
            continue;
        };
        copied += copy(lo, hi);
        drop(ownership);
        changed(lo, hi);
    }
    copied
}

#[cfg(test)]
mod taken_copy_tests {
    use super::{copy_guarded_parts, copy_parts};

    #[test]
    fn taken_ranges_are_skipped_only_for_non_owned_windows() {
        let called = std::cell::Cell::new(false);
        let parts = copy_parts(0x1000, 0x5000, true, false, || {
            called.set(true);
            vec![(0x3000, 0x4000), (0x2000, 0x2800)]
        });
        assert!(called.get());
        assert_eq!(parts, Some(vec![(0x1000, 0x2000), (0x2800, 0x3000), (0x4000, 0x5000)]));
        for (window, owned) in [(false, false), (true, true)] {
            let called = std::cell::Cell::new(false);
            assert_eq!(
                copy_parts(0x1000, 0x5000, window, owned, || {
                    called.set(true);
                    vec![(0x2000, 0x3000)]
                }),
                None
            );
            assert!(!called.get());
        }
    }

    #[test]
    fn padded_fallback_window_copies_only_unowned_parts() {
        // Addresses no other test has, never read or written.
        const START: usize = 0x7240_0000_0000;
        const TAKEN_LEN: usize = 0x48;
        let taken_start = START + 0x548;
        assert!(crate::regions::take(taken_start, TAKEN_LEN));
        struct Untake(usize);
        impl Drop for Untake {
            fn drop(&mut self) {
                let _ = crate::regions::untake(self.0);
            }
        }
        let _untake = Untake(taken_start);

        let (window, over_taken) = crate::regions::clamp_outside_taken(START + 0x800, START + 0x900, START, 0x4000);
        assert!(!over_taken);
        let (start, len) = window.expect("the ask is inside a gap the GPU does not own");
        assert_eq!((start, len), (START, 0x10000));

        let parts = copy_parts(start, start + len, true, false, || crate::regions::taken_in(start, start + len))
            .expect("the window has a taken range to leave out");
        let mut copied_ranges = Vec::new();
        let copied = copy_guarded_parts(
            parts,
            crate::regions::guard_not_taken,
            |lo, hi| {
                copied_ranges.push((lo, hi));
                hi - lo
            },
            |_, _| {},
        );
        assert_eq!(copied_ranges, vec![(START, taken_start), (taken_start + TAKEN_LEN, START + 0x10000)]);
        assert_eq!(copied, 0x10000 - TAKEN_LEN);
        assert!(crate::regions::guard_not_taken(taken_start, TAKEN_LEN).is_none());
    }
}
