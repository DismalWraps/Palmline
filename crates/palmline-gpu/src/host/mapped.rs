//! Reading and writing title memory that is mapped on the card, in batches and pieces.

use crate::host::count_wide_wall;
#[cfg(feature = "diagnostics")]
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::WaitForSingleObject;

use crate::askwhy::Ask;
use crate::hostmem::Pool;

use super::{Host, MADE, PREPARING, Step};
use super::host;
use super::failure::fail;
use super::flights::Flight;
use super::landing::{Late, Line};
#[cfg(feature = "diagnostics")]
use super::landing::line;
use super::notes::note_buffer;
use super::reuse::FastMap;

/// A submission's refreshes of host copies run on several threads, a copy
/// to a thread, when a flush holds four or more.
///
/// A submission brings some sixty copies up to date: for each, the pages
/// the title wrote are asked for and read through the kernel into the
/// copy. One after the other on the submitting thread that was the frame
/// line's "copies", 45-50 ms a frame, and the copies have nothing to do
/// with one another: each refresh writes its own copy and its own notes,
/// and reads title memory. So the copies of a flush are spread over the
/// threads kept for the snapshots (`crate::shadow::wide`). The write-watch
/// journal and the guards are behind their own locks, as they are for the
/// title's threads.
const WIDE_FROM: usize = 4;

/// Since the last frame-rate line: flushes spread
/// over threads, their wall time (us), their jobs (a copy each), the jobs'
/// summed time, the longest job of each flush summed, and the time the
/// submitting thread spent in jobs itself.
pub(super) static WIDE_REFRESH: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// A submission's refreshes not done yet, merged per buffer copy into the
/// range that covers them: done before a step that writes title memory or
/// gives a range to shaders, and before the lists run.
///
/// Also the textures brought up to date in the submission so far: most
/// lists of a world submission sample the same textures, and a texture in
/// physical-page memory is hashed whole each time it is checked. Checked
/// once, it is checked again only after a step that writes title memory.
#[derive(Default)]
pub(super) struct Batch {
    pub(super) refreshes: Vec<Gathered>,
    /// Where each copy (by address) is in `refreshes`: the list that makes
    /// the heap's buffers ready adds some 4,100 copies, and searching them
    /// for every refresh of a submission was tens of millions of
    /// comparisons a frame.
    pub(super) index: FastMap<usize, usize>,
}

/// What a batch has gathered for one copy.
pub(super) struct Gathered {
    shadow: std::sync::Arc<crate::shadow::Shadow>,
    /// The span that covers its plain refreshes (`Step::Refresh`; `from >
    /// to`: none).
    from: usize,
    to: usize,
    /// The ranges to bring up to date exactly (`Step::Exact`).
    exact: Vec<(usize, usize)>,
    /// With `PALMLINE_ASK_WHY=1`: the plain refreshes (address, bytes, who
    /// asked) and the exact ones (`crate::askwhy`), in order.
    #[cfg(feature = "diagnostics")]
    members: Vec<(usize, usize, Ask)>,
    #[cfg(feature = "diagnostics")]
    exact_members: Vec<(usize, usize, Ask)>,
}

impl Batch {
    /// The copy's entry, made if it has none.
    fn entry(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) -> &mut Gathered {
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        let at = match self.index.get(&key) {
            Some(&at) => at,
            None => {
                self.index.insert(key, self.refreshes.len());
                self.refreshes.push(Gathered {
                    shadow: shadow.clone(),
                    from: usize::MAX,
                    to: 0,
                    exact: Vec::new(),
                    #[cfg(feature = "diagnostics")]
                    members: Vec::new(),
                    #[cfg(feature = "diagnostics")]
                    exact_members: Vec::new(),
                });
                self.refreshes.len() - 1
            }
        };
        &mut self.refreshes[at]
    }

    pub(super) fn add(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize, ask: Ask) {
        let end = address + len;
        let r = self.entry(shadow);
        (r.from, r.to) = (r.from.min(address), r.to.max(end));
        #[cfg(feature = "diagnostics")]
        if crate::askwhy::on() {
            r.members.push((address, len, ask));
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = ask;
    }

    /// A range of `shadow`'s copy to bring up to date exactly
    /// (`Step::Exact`).
    pub(super) fn add_exact(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize, ask: Ask) {
        let r = self.entry(shadow);
        r.exact.push((address, address + len));
        #[cfg(feature = "diagnostics")]
        if crate::askwhy::on() {
            r.exact_members.push((address, len, ask));
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = ask;
    }

    /// Whether a refresh of `shadow`'s copy is gathered.
    pub(super) fn has(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>) -> bool {
        self.index.contains_key(&(std::sync::Arc::as_ptr(shadow) as usize))
    }

    /// Before shaders are given a range of `shadow`'s copy: its pending
    /// refresh is done, the others stay pending.
    pub(super) fn flush_one(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) {
        let Some(at) = self.index.remove(&(std::sync::Arc::as_ptr(shadow) as usize)) else {
            return;
        };
        let gathered = self.refreshes.swap_remove(at);
        // The last entry took its place.
        if let Some(moved) = self.refreshes.get(at) {
            self.index.insert(std::sync::Arc::as_ptr(&moved.shadow) as usize, at);
        }
        PREPARING[0].fetch_add(Self::update(gathered), Ordering::Relaxed);
    }

    /// Brings what was gathered for a copy up to date, timed. Returns the
    /// nanoseconds it took, for the caller to count: the small flush adds
    /// them, a wide flush discards them and counts its wall time instead
    /// (see [`count_wide_wall`]), so this never writes `PREPARING[0]`
    /// itself. The bytes copied still go in `PREPARING[1]`.
    fn update(gathered: Gathered) -> u64 {
        let Gathered { shadow, from, to, .. } = &gathered;
        let mut took_ns = 0u64;
        // (Plain refreshes there were: `from` is their lowest address.)
        if from <= to {
            // Why it asks (`crate::askwhy`).
            #[cfg(feature = "diagnostics")]
            let why = !gathered.members.is_empty();
            #[cfg(feature = "diagnostics")]
            if why {
                crate::askwhy::begin();
            }
            let started = std::time::Instant::now();
            let copied = shadow.update(*from, to - from);
            let took = started.elapsed();
            #[cfg(feature = "diagnostics")]
            let us = took.as_micros() as u64;
            #[cfg(feature = "diagnostics")]
            if why {
                crate::askwhy::end(shadow, *from, *to, &gathered.members, crate::askwhy::Unit::Update);
            }
            #[cfg(feature = "diagnostics")]
            crate::copystat::range(*from, to - from, us, 0);
            took_ns += took.as_nanos() as u64;
            PREPARING[1].fetch_add(copied as u64, Ordering::Relaxed);
        }
        if !gathered.exact.is_empty() {
            let started = std::time::Instant::now();
            let (ranges, copied, busy) = shadow.take_exact(&gathered.exact);
            let took = started.elapsed();
            #[cfg(feature = "diagnostics")]
            crate::rootsize::taken_exact(ranges, copied as u64, busy as u64, took.as_micros() as u64);
            #[cfg(not(feature = "diagnostics"))]
            let _ = (ranges, busy);
            #[cfg(feature = "diagnostics")]
            if !gathered.exact_members.is_empty() {
                let low = gathered.exact.iter().map(|r| r.0).min().unwrap_or(0);
                let high = gathered.exact.iter().map(|r| r.1).max().unwrap_or(0);
                crate::askwhy::end(shadow, low, high, &gathered.exact_members, crate::askwhy::Unit::Exact);
            }
            took_ns += took.as_nanos() as u64;
            PREPARING[1].fetch_add(copied as u64, Ordering::Relaxed);
        }
        took_ns
    }

    /// Before a step that writes title memory: pending refreshes are done
    /// first.
    pub(super) fn title_written(&mut self) {
        self.flush();
    }

    pub(super) fn flush(&mut self) {
        let _zone = palmline_tracy::zone!("flush: refreshes");
        self.index.clear();
        let _phase = crate::vmcalls::enter(if self.refreshes.len() >= WIDE_FROM {
            crate::vmcalls::Phase::RefreshWide
        } else {
            crate::vmcalls::Phase::RefreshSmall
        });
        // One write-watch asking for the copies that lie close together,
        // not one per copy (skipped when `ask_once` already covers the submission).
        let ahead = self.refreshes.len() > 1 && !crate::watch::kept();
        if ahead {
            let started = std::time::Instant::now();
            let ranges: Vec<(usize, usize)> = self
                .refreshes
                .iter()
                .filter(|r| r.from <= r.to && !r.shadow.unwatched())
                .map(|r| (r.from, r.to))
                .collect();
            crate::watch::ask_ahead(&ranges);
            PREPARING[0].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        if self.refreshes.len() >= WIDE_FROM {
            // Each copy on its own, several at a time: a copy's refresh
            // writes that copy and reads title memory, nothing of another's.
            // The time counted is the time it took, not the threads' sum.
            let started = std::time::Instant::now();
            // Diagnostics ([`WIDE_REFRESH`]): each job's time, the longest,
            // and the submitting thread's own share. The jobs' own
            // nanoseconds are discarded (`update` returns them; a wide
            // flush counts only its wall time, added once below through
            // [`count_wide_wall`]), so overlapping flushes cannot rewrite
            // each other's increments in `PREPARING[0]`.
            let me = std::thread::current().id();
            let times = std::sync::Arc::new([const { std::sync::atomic::AtomicU64::new(0) }; 3]);
            let n = self.refreshes.len() as u64;
            // (`PALMLINE_WIDE_SMALL`: a few short refreshes run here, without
            // waking the kept threads.)
            let bytes = self
                .refreshes
                .iter()
                .map(|r| r.to.saturating_sub(r.from) + r.exact.iter().map(|e| e.1.saturating_sub(e.0)).sum::<usize>())
                .sum();
            let work = crate::shadow::Work::refreshes(self.refreshes.len(), bytes);
            let jobs: Vec<Box<dyn FnOnce() + Send>> = self
                .refreshes
                .drain(..)
                .map(|gathered| {
                    let times = times.clone();
                    Box::new(move || {
                        let at = std::time::Instant::now();
                        let _ = Self::update(gathered);
                        let us = at.elapsed().as_micros() as u64;
                        times[0].fetch_add(us, Ordering::Relaxed);
                        times[1].fetch_max(us, Ordering::Relaxed);
                        if std::thread::current().id() == me {
                            times[2].fetch_add(us, Ordering::Relaxed);
                        }
                    }) as Box<dyn FnOnce() + Send>
                })
                .collect();
            crate::shadow::wide_run(work, jobs);
            let wall = started.elapsed().as_micros() as u64;
            for (i, v) in [1, wall, n, times[0].load(Ordering::Relaxed), times[1].load(Ordering::Relaxed), times[2].load(Ordering::Relaxed)]
                .into_iter()
                .enumerate()
            {
                WIDE_REFRESH[i].fetch_add(v, Ordering::Relaxed);
            }
            count_wide_wall(&PREPARING[0], started.elapsed().as_nanos() as u64);
        } else {
            for gathered in self.refreshes.drain(..) {
                PREPARING[0].fetch_add(Self::update(gathered), Ordering::Relaxed);
            }
        }
        if ahead {
            crate::watch::ask_ahead_done();
        }
    }
}

/// Does `run`, fills of upload memory recorded one right behind another, on
/// the CPU and in their order. The bytes of them all.
pub(super) fn fill_run(run: &[Step]) -> usize {
    let fills = run.iter().filter_map(|step| match *step {
        Step::Fill(dst, src, len, made) => Some((dst, src, len, made)),
        _ => None,
    });
    #[cfg(feature = "diagnostics")]
    for (dst, src, len, made) in fills.clone() {
        use crate::copystat::{C, add};
        add(C::Copies, 1);
        add(C::CopyBytes, len as u64);
        // Each on its own, for the count of how its source was read.
        let read = crate::safecopy::step();
        copy_mapped(dst as *mut u8, src as *const u8, len, false);
        crate::safecopy::count_step(made, read.how(), len);
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        let plain = fills.clone().map(|(dst, src, len, _)| (dst, src, len));
        let done = fill_in_place(plain.clone());
        // (The hold on the sources' mapping is gone by here: the slower read
        // takes one of its own, and they do not nest.)
        for (dst, src, len) in plain.skip(done) {
            copy_mapped(dst as *mut u8, src as *const u8, len, false);
        }
    }
    fills.map(|(_, _, len, _)| len).sum()
}

/// Copies the sources of `fills` (destination, source, bytes) in place,
/// with what makes them readable so (`crate::fillclose` asks the same at a
/// list's close) asked once for the span they lie in. How many were done,
/// from the first: none if the span is not known readable, and those before
/// the first that failed.
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
fn fill_in_place(fills: impl Iterator<Item = (usize, usize, usize)> + Clone) -> usize {
    let Some((at, span)) = source_span(fills.clone()) else {
        return fills.count();
    };
    if crate::regions::touches_taken(at, span) {
        return 0;
    }
    let copy = || {
        done_before_failure(fills, |dst, src, len| {
            crate::safecopy::copy_known(src as *const u8, dst as *mut u8, len)
        })
    };
    if crate::regions::in_committed_heap(at, span) {
        return copy();
    }
    // Held until the copies are done: the mapping does not change under them.
    let Some(_reading) = crate::watch::title_memory_reading_now(at, span) else {
        return 0;
    };
    if crate::titleviews::shown(at, span) { copy() } else { 0 }
}

/// The span the sources of `fills` lie in, as its start and length; `None`
/// when all of them are empty.
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
fn source_span(fills: impl Iterator<Item = (usize, usize, usize)>) -> Option<(usize, usize)> {
    fills
        .filter(|&(_, _, len)| len > 0)
        .map(|(_, src, len)| (src, src.saturating_add(len)))
        .reduce(|(a, b), (from, to)| (a.min(from), b.max(to)))
        .map(|(a, b)| (a, b - a))
}

/// Gives `copy` each of `fills` that is not empty, until one fails: how many
/// it is done with. The failed one and those behind it are left for another
/// way, still in their order.
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
fn done_before_failure(
    fills: impl Iterator<Item = (usize, usize, usize)>,
    mut copy: impl FnMut(usize, usize, usize) -> bool,
) -> usize {
    fills.take_while(|&(dst, src, len)| len == 0 || copy(dst, src, len)).count()
}

#[cfg(test)]
mod fill_run_tests {
    use super::{Step, done_before_failure, fill_run, source_span};
    use crate::host::StepFrom;

    #[test]
    fn the_span_covers_the_sources_that_have_bytes() {
        assert_eq!(source_span([(1, 0x5000, 0)].into_iter()), None);
        let fills = [(1, 0x9000, 0x80), (2, 0x100, 0), (3, 0x5000, 0x100)];
        assert_eq!(source_span(fills.into_iter()), Some((0x5000, 0x4080)));
        // An end past the address space does not wrap round to a small span.
        let wide = [(1, 0x1000, 1), (2, usize::MAX - 1, 8)];
        assert_eq!(source_span(wide.into_iter()), Some((0x1000, usize::MAX - 0x1000)));
    }

    #[test]
    fn the_copies_stop_at_the_first_that_fails() {
        let fills = [(1, 10, 4), (2, 20, 0), (3, 30, 4), (4, 40, 4)];
        let mut asked = Vec::new();
        let done = done_before_failure(fills.into_iter(), |dst, _, _| {
            asked.push(dst);
            dst != 3
        });
        // The empty one is done with no copy; the fourth is not tried.
        assert_eq!((done, asked), (2, vec![1, 3]));
    }

    /// Fills whose destinations overlap leave what the last one wrote.
    #[test]
    fn a_run_is_filled_in_its_order() {
        let source: Vec<u8> = (0..64).collect();
        let mut upload = vec![0u8; 32];
        let (from, to) = (source.as_ptr() as usize, upload.as_mut_ptr() as usize);
        let run = [
            Step::Fill(to, from, 16, StepFrom::FillTable),
            Step::Fill(to + 24, from, 0, StepFrom::FillTable),
            Step::Fill(to + 8, from + 32, 16, StepFrom::FillTable),
        ];
        assert_eq!(fill_run(&run), 32);
        let want: Vec<u8> = (0..8).chain(32..48).chain([0; 8]).collect();
        assert_eq!(upload, want);
        assert_eq!(fill_run(&[]), 0);
    }
}

/// Copies title memory at submission. The ranges were checked against their
/// resources when recorded, but the title may since have unmapped pages of
/// them (tiled memory, page mappings), which read as zeros here; a title
/// destination (`title_dst`) that is not all mapped is left alone.
///
/// The source is read through the kernel (`ReadProcessMemory`), which
/// reports an unmapped page instead of faulting. Asking `VirtualQuery` first
/// cost about 2 ms per copy in the title's big pools (it walks the page
/// tables to the region's end), which made copies run at 100-200 MB/s.
#[track_caller]
pub(crate) fn copy_mapped(dst: *mut u8, src: *const u8, len: usize, title_dst: bool) {
    copy_mapped_inner(dst, src, len, title_dst, false);
}

/// [`copy_mapped`] from title memory while the caller holds a guard that
/// the source range is no buffer the GPU owns
/// (`crate::regions::guard_not_taken`); the guard outlives the call.
#[track_caller]
pub(crate) fn copy_mapped_unowned(dst: *mut u8, src: *const u8, len: usize) {
    copy_mapped_inner(dst, src, len, false, true);
}

#[track_caller]
fn copy_mapped_inner(dst: *mut u8, src: *const u8, len: usize, title_dst: bool, source_is_unowned: bool) {
    let _zone = palmline_tracy::zone_fine!("copy of title memory");
    // A title copy to or from a piece's address (`crate::pieces`) is made
    // on the card (`crate::list` `copy_owned`); here it is refused.
    if title_dst && (crate::pieces::holds(dst as u64, len as u64) || crate::pieces::holds(src as u64, len as u64)) {
        crate::pieces::refused(crate::pieces::Refused::TitleCopy, dst as u64, len as u64);
        return;
    }
    // Into a live piece's system copy: the piece does not see it (counted).
    #[cfg(feature = "diagnostics")]
    if title_dst {
        crate::pieces::ours(dst as usize, len, crate::pieces::Ours::TitleCopy);
    }
    // A source in a buffer the GPU owns (`crate::wcheap`): its bytes there
    // are not the GPU's; counted by reader.
    if !source_is_unowned && crate::regions::touches_taken(src as usize, len) {
        crate::regions::stale_read(src as usize, len, std::panic::Location::caller());
    }
    if len == 0 {
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::regions::read_any(src as usize, len);
    #[cfg(feature = "diagnostics")]
    if title_dst {
        crate::regions::into(dst as usize, len);
    }
    // A title destination that is not all mapped is left alone. Asking
    // Windows first (`VirtualQuery`) walks the page tables to the end of
    // the destination's region: in the title's big blocks that is
    // milliseconds a copy, and it was a seventh of the submitting thread's
    // time in gameplay (one run: 71 of 500 looks). The kernel's copy below
    // says the same when it fails, so the question is only asked then.
    // The kernel writes the destination: it must not be guarded. Its
    // consumers are told when this is dropped, at the function's end,
    // whichever way below the bytes went in.
    let _written = title_dst.then(|| {
        // A title copy carried out in title memory: buffer objects of
        // `crate::bufobj`'s class there leave it.
        crate::bufobj::layer_writes(dst as usize, len);
        crate::watch::writing(dst as usize, len)
    });
    #[cfg(feature = "diagnostics")]
    let moved = std::time::Instant::now();
    // Into title memory: through the kernel (its protection is the
    // title's, or ours just given back; `crate::safecopy` reads in place
    // only into memory of ours).
    let whole = read_to(src, dst, len, !title_dst);
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::MoveUs, moved.elapsed().as_micros() as u64);
    if whole {
        return;
    }
    // The copy failed: a source page is not there, or the destination is
    // not all mapped. Then the destination stays as it is (the kernel may
    // have written its first pages).
    if title_dst && !crate::texture::committed(dst, len) {
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::Fallbacks, 1);
    #[cfg(feature = "diagnostics")]
    let sparse = std::time::Instant::now();
    if !title_dst && len >= 64 << 10 {
        read_sparse(src, dst, len);
    } else {
        read_pieces(src, dst, len, !title_dst);
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::SparseUs, sparse.elapsed().as_micros() as u64);
}

/// After a failed bulk read into host memory, skip contiguous holes. Never
/// cache the query across copies: the title may remap the same address.
fn read_sparse(src: *const u8, dst: *mut u8, len: usize) {
    let _zone = palmline_tracy::zone!("read around unmapped pages");
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualQuery,
    };
    let mut offset = 0;
    while offset < len {
        let at = src.wrapping_add(offset);
        let to = dst.wrapping_add(offset);
        let remaining = len - offset;
        // SAFETY: the query inspects an address and fills a local structure.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let size = unsafe { VirtualQuery(at.cast(), &mut info, size_of_val(&info)) };
        let n = (info.BaseAddress as usize).saturating_add(info.RegionSize)
            .saturating_sub(at as usize).min(remaining);
        if size != size_of_val(&info) || n == 0 {
            read_pieces(at, to, remaining, true);
            break;
        }
        // Diagnostics: a guard page in a copy's range (a thread's stack
        // beside title memory), said once per region.
        #[cfg(feature = "diagnostics")]
        if info.State == MEM_COMMIT && info.Protect & windows_sys::Win32::System::Memory::PAGE_GUARD != 0 {
            static SAID: Mutex<Vec<usize>> = Mutex::new(Vec::new());
            let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
            if said.len() < 64 && !said.contains(&(info.AllocationBase as usize)) {
                said.push(info.AllocationBase as usize);
                tracing::debug!(
                    copy = format_args!("{:#x}+{:#x}", src as usize, len),
                    region = format_args!("{:#x}+{:#x}", info.BaseAddress as usize, info.RegionSize),
                    allocation = format_args!("{:#x}", info.AllocationBase as usize),
                    "title memory copies: a copy spans a guard page, read as zeros (said once per region, the first 64)"
                );
            }
        }
        // A guard page (a thread's stack beside title memory)
        // holds nothing of the title's GPU data: zeros, without touching it
        // (reading it takes the guard off, or overflows a stack). Two runs
        // found copies of title memory reaching ten guard pages at
        // the bottom of thread stacks (a window at 0, windows in the low
        // heaps), each read through the kernel.
        let guard = info.Protect & windows_sys::Win32::System::Memory::PAGE_GUARD != 0;
        if info.State != MEM_COMMIT || info.Protect == PAGE_NOACCESS || guard {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
            // SAFETY: this path is only used with a writable host destination.
            unsafe { to.write_bytes(0, n) };
        } else if !read(at, to, n) {
            // A mapping may change between query and read.
            read_pieces(at, to, n, true);
        }
        offset += n;
    }
}

fn read_pieces(src: *const u8, dst: *mut u8, len: usize, in_place: bool) {
    // Something is unmapped: page by page (64 KiB, then 4 KiB in a piece
    // that fails), zeros for what cannot be read.
    for_pieces(src as usize, len, 64 << 10, |at, n| {
        let to = dst.wrapping_add(at - src as usize);
        if !read_to(at as *const u8, to, n, in_place) {
            for_pieces(at, n, 4 << 10, |at, n| {
                let to = dst.wrapping_add(at - src as usize);
                if !read_to(at as *const u8, to, n, in_place) {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                    // SAFETY: inside the destination, which is mapped.
                    unsafe { to.write_bytes(0, n) };
                }
            });
        }
    });
}

/// The flights in `line`, oldest first.
pub(super) fn flights_of(line: &Line) -> Vec<&Flight> {
    line.line
        .iter()
        .filter_map(|l| match l {
            Late::Run(flight) => Some(flight),
            _ => None,
        })
        .collect()
}

/// Says `flights` (oldest first, the order they land in; each host queue
/// runs its own in that order): their numbers, then each one's lists in
/// the order they run, each with its
/// pipelines (the title's programs it binds, and of the layer's own passes
/// the host ray-tracing builds and position copies) and, for the
/// first `noted` flights in a diagnostics build, the commands it noted
/// (`PALMLINE_D3D12_DRED`). `what` heads every line; `error` says them as
/// errors, else as warnings.
pub(super) fn say_flights(flights: &[&Flight], what: &str, noted: usize, error: bool) {
    macro_rules! say {
        ($($t:tt)*) => {
            if error { tracing::error!($($t)*) } else { tracing::warn!($($t)*) }
        };
    }
    let numbers: Vec<u64> = flights.iter().map(|f| f.number).collect();
    say!("{what}: {} flights, oldest first (the order they land in): submissions {numbers:?}", flights.len());
    for (i, f) in flights.iter().enumerate() {
        #[cfg(not(feature = "diagnostics"))]
        let _ = (i, noted);
        for (k, &n) in f.order.iter().enumerate() {
            let Some(list) = f.lists.get(n).map(crate::list::Detached::host) else { continue };
            let pipelines = list.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone();
            #[cfg(feature = "diagnostics")]
            let notes = list.notes.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(feature = "diagnostics")]
            let count = format!("{} commands noted, ", notes.len());
            #[cfg(not(feature = "diagnostics"))]
            let count = "";
            say!(
                "{what}, submission {} ({} queue, fence {}), list {n} ({} of {} as they run): {count}pipelines {pipelines:?}",
                f.number,
                crate::queues::name(f.queue),
                f.fence,
                k + 1,
                f.order.len()
            );
            #[cfg(feature = "diagnostics")]
            if i < noted {
                for note in notes.iter().take(400) {
                    say!("{what}, submission {}, list {n} command: {}", f.number, note.0.chars().take(6000).collect::<String>());
                }
            }
        }
    }
}

/// Diagnostics: the flights the card has not finished, as the line holds
/// them now, each with its lists' pipelines and host queue, and the first
/// one's noted commands (each host queue runs its flights in order, so the
/// card stands in that one or in the first of the other queue's). Said
/// when a wait for the card does not end ([`wait_card`]).
#[cfg(feature = "diagnostics")]
fn unfinished_flights() {
    let line = line();
    let flights = flights_of(&line);
    if flights.is_empty() {
        tracing::warn!("unfinished: no flight in the line");
        return;
    }
    say_flights(&flights, "unfinished", 1, false);
}

/// The longest a wait for the card may take before the run ends with a
/// message saying so (`PALMLINE_CARD_WAIT_BOUND_S`, seconds, default 30,
/// 0 = no bound). The title's own watchdog ends it after about that long
/// anyway; this says what was waited for. (Idea from VODKA, skuza-oss,
/// b766927's card waits with a watchdog.)
fn card_wait_bound() -> Option<std::time::Duration> {
    static BOUND: OnceLock<Option<std::time::Duration>> = OnceLock::new();
    *BOUND.get_or_init(|| parse_card_wait_bound(std::env::var("PALMLINE_CARD_WAIT_BOUND_S").ok().as_deref()))
}

/// [`card_wait_bound`] from the switch's text: whole seconds, 0 for no
/// bound; unset or not a number is the default of 30 s.
fn parse_card_wait_bound(text: Option<&str>) -> Option<std::time::Duration> {
    const DEFAULT_S: u64 = 30;
    let seconds = text.and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(DEFAULT_S);
    (seconds != 0).then(|| std::time::Duration::from_secs(seconds))
}

/// One look while a wait for the card goes on (between its slices), after
/// `waited` in its timed-out slices: a removed host device, or a wait past
/// [`card_wait_bound`], ends the run with a message naming `what` was
/// waited for, instead of a process that hangs with nothing said. The
/// slices count, not the clock: a wait's timeout leaves out time the PC
/// slept (Windows 8 and later), so a wait across a sleep is not cut. With vkd3d-proton's fault report or
/// breadcrumbs on (`VKD3D_CONFIG=fault`, `breadcrumbs`) a removed
/// device's fences stay where they were (its `command.c`,
/// `d3d12_device_removed_unblocks_fences`), so the wait would never end.
pub(super) fn card_wait_check(what: &str, waited: std::time::Duration) {
    if let Some(host) = host()
        && crate::host::removed_reason(&host.device).is_err()
    {
        fail(format_args!("host GPU device removed while {what} waited for the card"));
    }
    if card_wait_bound().is_some_and(|bound| waited >= bound) {
        let why = format!(
            "card wait: {what} waited {} s for the card, past PALMLINE_CARD_WAIT_BOUND_S; \
             the card does not finish its work (a shader that does not end, or a fence nothing signals)",
            waited.as_secs()
        );
        crate::stall::say(&why);
        fail(format_args!("{why}"));
    }
}

/// What one slice of a wait for the card's event ended in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitSlice {
    Signaled,
    TimedOut,
    Failed(u32),
}

impl WaitSlice {
    pub(super) fn from_win32(status: windows::Win32::Foundation::WAIT_EVENT) -> Self {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        if status == WAIT_OBJECT_0 {
            Self::Signaled
        } else if status == WAIT_TIMEOUT {
            Self::TimedOut
        } else {
            Self::Failed(status.0)
        }
    }
}

/// Ends the run for a wait for the card that failed (`code`, the wait's
/// status) while `what` waited: what the wait guarded is still in use on
/// the card as far as anyone knows, so nothing may count it finished. A
/// removed device is named as such.
pub(super) fn wait_failed(what: &str, code: u32) -> ! {
    if let Some(host) = host()
        && crate::host::removed_reason(&host.device).is_err()
    {
        fail(format_args!("host GPU device removed while {what} waited for the card"));
    }
    fail(format_args!("WaitForSingleObject failed (status {code:#x}) while {what} waited for the card"))
}

/// A submission's first wait for the card, of `status`: only a signaled
/// event lets what it holds be retired. On a timeout `wait_longer` must
/// wait for the signal or end the run before it returns; a failed wait is
/// the wait's status, for the caller to end the run with.
pub(super) fn finish_submission_wait(
    status: windows::Win32::Foundation::WAIT_EVENT,
    wait_longer: impl FnOnce(),
) -> Result<(), u32> {
    match WaitSlice::from_win32(status) {
        WaitSlice::Signaled => {}
        WaitSlice::TimedOut => wait_longer(),
        WaitSlice::Failed(code) => return Err(code),
    }
    Ok(())
}

/// The rest of a wait for the card, in 1 s slices, each followed by
/// [`card_wait_check`]; `waited`: what the wait's slices took so far. A
/// failed wait ends the run ([`wait_failed`]).
pub(super) fn wait_long(event: HANDLE, what: &str, mut waited: std::time::Duration) {
    const SLICE: std::time::Duration = std::time::Duration::from_secs(1);
    loop {
        // SAFETY: an event of ours.
        match WaitSlice::from_win32(unsafe { WaitForSingleObject(event, SLICE.as_millis() as u32) }) {
            WaitSlice::Signaled => return,
            WaitSlice::Failed(code) => wait_failed(what, code),
            WaitSlice::TimedOut => {}
        }
        waited += SLICE;
        card_wait_check(what, waited);
    }
}

/// Waits for `event`, which the card sets at a fence value, in 1 s slices:
/// a removed device, or a wait past `PALMLINE_CARD_WAIT_BOUND_S`, ends the
/// run with a message ([`card_wait_check`]); a wait of more than 5 s is
/// said, and again when it ends. With the debugging aids, a wait of more
/// than 10 s also says the card's unfinished flights: a title that stops
/// making frames with no other line then shows whether the card is what
/// it waits for (a shader that does not end, a fence nothing signals) or
/// not.
pub(crate) fn wait_card(event: HANDLE, what: &'static str) {
    let _noted = crate::stall::doing(crate::stall::Doing::CardWait, 0);
    let started = std::time::Instant::now();
    #[cfg(feature = "diagnostics")]
    let first = std::time::Duration::from_secs(10);
    #[cfg(not(feature = "diagnostics"))]
    let first = std::time::Duration::from_secs(5);
    // SAFETY: an event of ours.
    match WaitSlice::from_win32(unsafe { WaitForSingleObject(event, first.as_millis() as u32) }) {
        WaitSlice::Signaled => return,
        WaitSlice::Failed(code) => wait_failed(what, code),
        WaitSlice::TimedOut => {}
    }
    tracing::warn!(what, s = first.as_secs(), "card wait: not ended yet");
    #[cfg(feature = "diagnostics")]
    unfinished_flights();
    card_wait_check(what, first);
    wait_long(event, what, first);
    tracing::warn!(what, ms = started.elapsed().as_millis() as u64, "card wait: ended after all");
}

#[cfg(test)]
mod card_wait_tests {
    use super::{WaitSlice, finish_submission_wait, parse_card_wait_bound};
    use std::time::Duration;

    #[test]
    fn submission_wait_only_continues_on_timeout_and_propagates_failures() {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_EVENT, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};

        for (status, expected, should_wait) in [
            (WAIT_OBJECT_0, Ok(()), false),
            (WAIT_TIMEOUT, Ok(()), true),
            (WAIT_FAILED, Err(WAIT_FAILED.0), false),
            (WAIT_ABANDONED, Err(WAIT_ABANDONED.0), false),
            (WAIT_EVENT(42), Err(42), false),
        ] {
            let mut waited = false;
            let result = finish_submission_wait(status, || waited = true);
            assert_eq!(result, expected, "status {status:?}");
            assert_eq!(waited, should_wait, "status {status:?}");
        }
    }

    #[test]
    fn wait_slices_name_only_the_object_and_the_timeout_as_such() {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        assert_eq!(WaitSlice::from_win32(WAIT_OBJECT_0), WaitSlice::Signaled);
        assert_eq!(WaitSlice::from_win32(WAIT_TIMEOUT), WaitSlice::TimedOut);
        assert_eq!(WaitSlice::from_win32(WAIT_FAILED), WaitSlice::Failed(WAIT_FAILED.0));
        assert_eq!(WaitSlice::from_win32(WAIT_ABANDONED), WaitSlice::Failed(WAIT_ABANDONED.0));
    }

    #[test]
    fn card_wait_bound_parses() {
        assert_eq!(parse_card_wait_bound(None), Some(Duration::from_secs(30)));
        assert_eq!(parse_card_wait_bound(Some("")), Some(Duration::from_secs(30)));
        assert_eq!(parse_card_wait_bound(Some("junk")), Some(Duration::from_secs(30)));
        assert_eq!(parse_card_wait_bound(Some("-5")), Some(Duration::from_secs(30)));
        assert_eq!(parse_card_wait_bound(Some(" 90 ")), Some(Duration::from_secs(90)));
        assert_eq!(parse_card_wait_bound(Some("0")), None);
    }
}

/// Reads title memory at `src` into `dst`; false if a page of it is not
/// readable.
#[track_caller]
pub(crate) fn read_into(src: *const u8, dst: &mut [u8]) -> bool {
    // In a buffer the GPU owns (`crate::wcheap`): counted by reader.
    if crate::regions::touches_taken(src as usize, dst.len()) {
        crate::regions::stale_read(src as usize, dst.len(), std::panic::Location::caller());
    }
    read_title(src, dst)
}

/// The first four floats for a command note, only while their CPU bytes are current.
#[cfg(any(feature = "diagnostics", test))]
pub(crate) fn constant_preview(at: usize) -> Option<[f32; 4]> {
    let mut words = [[0u8; 4]; 4];
    let bytes = words.as_flattened_mut();
    let ownership = crate::regions::guard_cpu_read(at, bytes.len())?;
    if !read_through_kernel(at as *const u8, bytes.as_mut_ptr(), bytes.len()) {
        return None;
    }
    drop(ownership);
    #[cfg(feature = "diagnostics")]
    crate::regions::read_any(at, bytes.len());
    Some(words.map(f32::from_le_bytes))
}

/// [`read_into`] with no count of reads inside buffers the GPU owns: for
/// the one reader that is meant to read them, the upload of a taken
/// buffer's bytes to its copy on the card (`crate::shadow`).
pub(crate) fn read_title(src: *const u8, dst: &mut [u8]) -> bool {
    #[cfg(feature = "diagnostics")]
    crate::regions::read_any(src as usize, dst.len());
    read(src, dst.as_mut_ptr(), dst.len())
}

/// Copies `len` bytes from `src` to `dst` unless a source page is not
/// readable.
fn read(src: *const u8, dst: *mut u8, len: usize) -> bool {
    read_to(src, dst, len, true)
}

/// [`read`]; in place ([`crate::safecopy`]) only with `in_place` (the
/// destination is memory of ours) and where the source is known readable.
fn read_to(src: *const u8, dst: *mut u8, len: usize, in_place: bool) -> bool {
    // In place, with no call into the system (`crate::safecopy`), where
    // the source is known readable; else the kernel, as before.
    if in_place && crate::safecopy::read(src, dst, len) {
        return true;
    }
    if !in_place {
        crate::safecopy::not_in_place(0, len);
        crate::safecopy::step_read(crate::safecopy::how::TITLE_DST);
    }
    read_through_kernel(src, dst, len)
}

fn read_through_kernel(src: *const u8, dst: *mut u8, len: usize) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut done = 0;
    // SAFETY: the destination is mapped writable memory of `len` bytes; the
    // kernel checks the source.
    // (timed with `crate::vmcalls` in diagnostics builds)
    crate::vmcalls::timed(
        || unsafe { ReadProcessMemory(GetCurrentProcess(), src.cast(), dst.cast(), len, &mut done) },
        |_| crate::vmcalls::Vm::Read,
    ) != 0
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// The kernel's write into a process's memory, `(process, address,
    /// bytes, length, written out)`: an NTSTATUS, negative when a page of
    /// the range is not there or not writable. It changes no protection.
    fn NtWriteVirtualMemory(
        process: *mut std::ffi::c_void,
        base: *mut std::ffi::c_void,
        buffer: *const std::ffi::c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
}

pub use palmline_core::wine::on_wine;

/// Copies host memory into title memory after a submission (what shaders
/// wrote), leaving pages that are not mapped alone. Whether every byte was
/// written: if not, a 4 KiB piece or more was not (others may have been).
pub(crate) fn write_mapped(dst: *mut u8, src: *const u8, len: usize) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // Under Wine, writes into our own process (`NtWriteVirtualMemory`,
    // `WriteProcessMemory`) are wineserver requests, thousands a second
    // in gameplay behind one busy server thread; a read of our own process
    // is copied in place, and checks that its destination is writable
    // first. So there the write is a read from the host copy into the
    // title page.
    let wine = on_wine();
    let write = |at: usize, n: usize| {
        let from = src.wrapping_add(at - dst as usize);
        let mut done = 0;
        if wine {
            // SAFETY: the source is our mapped host copy; Wine checks the
            // destination before it copies.
            return unsafe {
                ReadProcessMemory(GetCurrentProcess(), from.cast(), at as _, n, &mut done) != 0
            };
        }
        // Elsewhere with the kernel's own call (`NtWriteVirtualMemory`) and
        // not `WriteProcessMemory`, which first asks what the pages are (as
        // `VirtualQuery` does: about 2 ms a call in the title's big pools,
        // see [`copy_mapped`]): putting back what shaders wrote cost
        // 1.2-1.9 s a frame for 430-800 pieces, 2 ms each whatever their
        // size.
        // SAFETY: the source is our mapped host copy; the kernel checks the
        // destination and writes nothing it cannot (the caller opened its
        // guards: `crate::watch::writing`).
        unsafe { NtWriteVirtualMemory(GetCurrentProcess(), at as _, from.cast(), n, &mut done) >= 0 }
    };
    // (timed with `crate::vmcalls` in diagnostics builds)
    let write = |at: usize, n: usize| crate::vmcalls::timed(|| write(at, n), |_| crate::vmcalls::Vm::Write);
    if len == 0 || write(dst as usize, len) {
        return true;
    }
    let mut all = true;
    for_pieces(dst as usize, len, 64 << 10, |at, n| {
        if !write(at, n) {
            for_pieces(at, n, 4 << 10, |at, n| {
                if !write(at, n) {
                    all = false;
                    crate::shadow::race(7, || format!("our write into title memory at {at:#x}+{n:#x} failed"));
                }
            });
        }
    });
    all
}

/// Calls `f` with the pieces of `[start, start + len)` cut at multiples of
/// `step`.
fn for_pieces(start: usize, len: usize, step: usize, mut f: impl FnMut(usize, usize)) {
    let end = start + len;
    let mut at = start;
    while at < end {
        let next = ((at / step + 1) * step).min(end);
        f(at, next - at);
        at = next;
    }
}

impl Host {
    /// A buffer of `size` bytes the card writes and we read (a read back),
    /// in the state copies into it need, counted in `pool`
    /// (`crate::hostmem`).
    #[track_caller]
    pub(crate) fn read_back_buffer(&self, pool: Pool, size: u64) -> Option<ID3D12Resource> {
        // A piece of a heap of ours (`crate::heaps`): a copy fills what is
        // read from it.
        if let Some(buffer) = crate::heaps::buffer(
            &self.device,
            crate::heaps::Kind::ReadBack,
            pool,
            size,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_FLAG_NONE,
        ) {
            note_buffer("read-back", &buffer, size);
            return Some(buffer);
        }
        // (No committed one where the placed one found the device removed.)
        if super::lost() {
            return None;
        }
        crate::made::at("read-back buffer", size);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a read-back buffer.
        let made = unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
        };
        match made {
            Ok(()) => buffer.inspect(|b| {
                crate::hostmem::committed(pool, &heap, b);
                crate::residency::set_resource(&self.device, b, crate::residency::Priority::Low);
                note_buffer("read-back", b, size);
            }),
            Err(e) if super::creation_lost(&e, "a read-back buffer's creation") => None,
            Err(e) => {
                tracing::warn!(error = %e, size, "host buffers: no read-back buffer");
                None
            }
        }
    }

    /// The grey stand-in a waiting plain 2D texture view samples
    /// (`super::neutral`), made with the device; none when it is off or
    /// could not be made.
    pub(crate) fn neutral_texture(&self) -> Option<&ID3D12Resource> {
        self.neutral.get()
    }

    /// A buffer in the upload heap, mapped for writing, counted in `pool`
    /// (`crate::hostmem`).
    #[track_caller]
    pub(crate) fn upload_buffer(&self, pool: Pool, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        // (A removed device is not asked again: each caller that tries again comes back here.)
        if super::lost() {
            return None;
        }
        MADE[0].fetch_add(1, Ordering::Relaxed);
        MADE[1].fetch_add(size, Ordering::Relaxed);
        // A piece of a heap of ours (`crate::heaps`): the CPU fills what it
        // sends, so what the piece held before does not matter.
        if let Some(buffer) = crate::heaps::buffer(
            &self.device,
            crate::heaps::Kind::Upload,
            pool,
            size,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            D3D12_RESOURCE_FLAG_NONE,
        ) {
            let mut data = std::ptr::null_mut();
            // SAFETY: a live upload buffer, mapped whole.
            if unsafe { buffer.Map(0, None, Some(&mut data)) }.is_ok() {
                note_buffer("upload", &buffer, size);
                return Some((buffer, data.cast()));
            }
        }
        // (No committed one where the placed one found the device removed.)
        if super::lost() {
            return None;
        }
        crate::made::at("upload buffer", size);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let mut data = std::ptr::null_mut();
        // SAFETY: plain creation and mapping of an upload buffer.
        let made = unsafe {
            self.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    b.Map(0, None, Some(&mut data))
                })
        };
        match made {
            Ok(()) => Some((
                buffer.inspect(|b| {
                    crate::hostmem::committed(pool, &heap, b);
                    crate::residency::set_resource(&self.device, b, crate::residency::Priority::Low);
                    note_buffer("upload", b, size);
                })?,
                data.cast(),
            )),
            Err(e) if super::creation_lost(&e, "an upload buffer's creation") => None,
            Err(e) => {
                tracing::warn!(error = %e, size, "host buffers: no upload buffer");
                None
            }
        }
    }
}
