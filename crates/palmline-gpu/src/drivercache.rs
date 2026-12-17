//! Takes cold views of NVIDIA's shader cache out of this process's working set.
//!
//! NVIDIA's driver maps its shader cache files (`%LOCALAPPDATA%\NVIDIA\DXCache\*.nvph`) whole
//! into the process, and the pages it has read of them stay in the process's working set:
//! gigabytes in the city (vodka measured up to 3 GB of a live run's working set). The driver
//! reads them once at a pipeline's creation; kept, they press on the RAM the title and the
//! layer's own copies need.
//!
//! A worker of idle priority looks for those views a minute after the start, then once a minute,
//! five looks in all, and takes each new view out of the working set with `VirtualUnlock`
//! ([`take_out`]), 64 MiB at a time with 2 ms between, each piece only while the range is still
//! that view of that file. This only changes which of this process's pages are resident: the
//! pages stay mapped and valid, and a later read by the driver brings them back from the file
//! cache. Nothing here opens, writes, moves or deletes a file: the calls are queries of the
//! process's own address space (`VirtualQuery`, `QueryVirtualMemoryInformation`,
//! `K32GetMappedFileNameW`), `VirtualUnlock`, and in the report mode `K32QueryWorkingSetEx`.
//!
//! `PALMLINE_DRIVER_CACHE_TRIM`: unset or `1` trims (the default), `0` or `off` leaves the
//! views alone, `report` only measures (see [`switch`]), a number of seconds (2 or more) trims
//! with that many seconds between looks. Each look says one line: the views found, the MiB
//! taken out of the working set, the pieces skipped.
//!
//! On an NVIDIA card the cache is also warm-mapped at the title's loading screen
//! ([`warm_at_startup`], `PALMLINE_DRIVER_CACHE_WARM`): the driver maps its cache file at its
//! first compile that misses the cache, and done at the first uncached pipeline of the world
//! that froze the game 4 to 12 s.

use std::sync::Once;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::WIN32_MEMORY_REGION_INFORMATION;

/// Looks for views, then the thread ends.
const LOOKS: u32 = 5;
/// The bytes taken out of the working set at once.
const PIECE: usize = 64 << 20;
const PAGE: usize = 4096;

/// What a look does: trim, or only measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Trim,
    /// Measures how much of the views is in the working set and leaves it in. For diagnosis
    /// only: `K32QueryWorkingSetEx` over gigabytes of views holds the process's working-set
    /// lock for many seconds per look (15 to 19 s measured), and every thread of the process
    /// that faults a page in waits for it meanwhile.
    Report,
}

/// Seconds between looks and what a look does; `None`: off.
fn switch() -> Option<(u64, Mode)> {
    parse_switch(std::env::var("PALMLINE_DRIVER_CACHE_TRIM").ok().as_deref())
}

fn parse_switch(value: Option<&str>) -> Option<(u64, Mode)> {
    match value.map(str::trim) {
        None | Some("" | "1") => Some((60, Mode::Trim)),
        Some(s) if s.eq_ignore_ascii_case("off") => None,
        Some(s) if s.eq_ignore_ascii_case("report") => Some((60, Mode::Report)),
        Some(s) => s.parse::<u64>().ok().filter(|&n| n >= 2).map(|n| (n, Mode::Trim)),
    }
}

/// Whether a mapped file is the driver's shader cache, by its path as the
/// system gives it (`\Device\HarddiskVolumeN\...\NVIDIA\DXCache\x.nvph`).
fn is_driver_cache(path: &str) -> bool {
    path.to_ascii_lowercase().contains("\\nvidia\\dxcache\\")
}

/// From the host's once-a-second sweep: starts the worker the first time.
pub(crate) fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let Some((every, mode)) = switch() else {
            tracing::info!("driver shader cache: left in the working set (PALMLINE_DRIVER_CACHE_TRIM off)");
            return;
        };
        if let Err(error) = std::thread::Builder::new()
            .name("palmline-driver-cache".into())
            .spawn(move || run(every, mode))
        {
            tracing::warn!(%error, "driver shader cache: the trimmer did not start");
        }
    });
}

/// A view at least this long is the driver's cache file mapped whole.
const WHOLE_VIEW: usize = 1 << 30;

/// Whether no view of `views` is the cache file mapped whole: the driver maps it at its first
/// compile that misses its cache, and that mapping froze the first uncached pipeline in the
/// world for 4 to 12 s.
fn needs_probe(views: &[CacheView]) -> bool {
    !views.iter().any(|v| v.len >= WHOLE_VIEW)
}

/// `PALMLINE_DRIVER_CACHE_WARM` (on unless `0`/`off`): [`warm_at_startup`].
fn warm_asked(value: Option<&str>) -> bool {
    !value.map(str::trim).is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off"))
}

/// A compute pipeline of our own, never dispatched, whose literal changes with every launch, so
/// the driver finds it in no cache and compiles it (the shader writes the literal to its UAV, so
/// the compiler keeps it).
fn compile_probe() -> windows::core::Result<()> {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_SHADER_BYTECODE, ID3D12PipelineState,
    };
    use windows::core::s;
    let device = &crate::host::host().ok_or_else(windows::core::Error::empty)?.device;
    let literal = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u32;
    let source =
        format!("RWByteAddressBuffer u : register(u0); [numthreads(1,1,1)] void main() {{ u.Store(0, {literal}u); }}");
    let code = crate::host::compile(&source, s!("main"), s!("cs_5_1"))?;
    let root = crate::host::root_signature_from_params(
        device,
        &[crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)],
    )?;
    // SAFETY: the description points at the live code and root signature through the call.
    let made: windows::core::Result<ID3D12PipelineState> = unsafe {
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })
    };
    made.map(drop)
}

/// [`compile_probe`] on a thread of its own, waited for up to 15 s: a driver call cannot be
/// cut short, and the thread owns all it uses, so it may end after the wait did.
fn probe() -> &'static str {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let (send, recv) = channel();
    let spawned = std::thread::Builder::new().name("palmline-cache-probe".into()).spawn(move || {
        let _ = send.send(compile_probe().is_ok());
    });
    if spawned.is_err() {
        return "no thread for it";
    }
    match recv.recv_timeout(Duration::from_secs(15)) {
        Ok(true) => "compiled",
        Ok(false) => "did not compile",
        Err(RecvTimeoutError::Timeout) => "still compiling after 15 s",
        Err(RecvTimeoutError::Disconnected) => "its thread ended",
    }
}

/// On the title's loading screen, once (`crate::pipeline` `wait_until_all_made`, the title's
/// watchdog fed meanwhile), on an NVIDIA card: if the driver's cache file is not mapped whole
/// yet, a pipeline no cache holds is compiled ([`compile_probe`]) so that the driver maps it
/// now, not at the first uncached pipeline of the world, which froze the game 4 to 12 s.
/// `PALMLINE_DRIVER_CACHE_WARM=0` leaves it out. One line says what was found and done.
pub(crate) fn warm_at_startup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let nvidia = crate::host::host().and_then(|h| h.adapter_ids()).is_some_and(|(vendor, _)| vendor == 0x10de);
        if !nvidia {
            return;
        }
        if !warm_asked(std::env::var("PALMLINE_DRIVER_CACHE_WARM").ok().as_deref()) {
            tracing::info!("driver shader cache: no warm-map at the loading screen (PALMLINE_DRIVER_CACHE_WARM=0)");
            return;
        }
        let started = Instant::now();
        let before = find();
        let forced = needs_probe(&before);
        let (status, after) = if forced { (probe(), find()) } else { ("already mapped", before) };
        let mapped: u64 = after.iter().map(|v| v.len as u64).sum();
        tracing::info!(
            "driver shader cache: warm-map at the loading screen (PALMLINE_DRIVER_CACHE_WARM): probe {}; {} views of {} MiB \
             mapped, the cache file whole {}; {} ms",
            if forced { status } else { "not needed" },
            after.len(),
            mapped >> 20,
            !needs_probe(&after),
            started.elapsed().as_millis(),
        );
    });
}

#[derive(Clone, PartialEq, Eq)]
struct CacheView {
    base: usize,
    len: usize,
    path: String,
}

fn run(every: u64, mode: Mode) {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE};
    // SAFETY: this thread's own priority. Idle, so that its walks of the address space never
    // take a core from the title's or the driver's threads.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
    }
    let trim = mode == Mode::Trim;
    let mut done: Vec<CacheView> = Vec::new();
    for look in 1..=LOOKS {
        std::thread::sleep(Duration::from_secs(every));
        let t0 = Instant::now();
        let views = find();
        done.retain(|view| views.contains(view));
        let mapped: u64 = views.iter().map(|v| v.len as u64).sum();
        let fresh: Vec<_> = views.iter().filter(|v| !done.contains(v)).collect();
        // Only the report measures what is resident: see [`Mode::Report`].
        let (back, before) = if trim {
            (0, 0)
        } else {
            (
                done.iter().map(|v| resident(v.base, v.len)).sum::<u64>(),
                fresh.iter().map(|v| resident(v.base, v.len)).sum::<u64>(),
            )
        };
        let (mut skipped, mut taken) = (0, 0);
        if trim {
            for &view in &fresh {
                let (missed, bytes) = take_out(view);
                skipped += missed;
                taken += bytes;
                if missed == 0 {
                    done.push(view.clone());
                }
            }
        }
        let mib = |b: u64| b >> 20;
        tracing::info!(
            "driver shader cache (PALMLINE_DRIVER_CACHE_TRIM{}), look {look} of {LOOKS}: {} views of {} MiB mapped, \
             {} new; {}; pieces skipped as the range was no longer that view {skipped} (must be 0); {} ms",
            if trim { "" } else { "=report" },
            views.len(),
            mib(mapped),
            fresh.len(),
            if trim {
                format!("{} MiB of new views taken out of the working set", mib(taken))
            } else {
                format!(
                    "{} MiB of the new views in the working set (left in), {} MiB of the earlier views",
                    mib(before),
                    mib(back)
                )
            },
            t0.elapsed().as_millis(),
        );
    }
}

fn query(at: usize) -> Option<windows_sys::Win32::System::Memory::MEMORY_BASIC_INFORMATION> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    (unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } != 0).then_some(m)
}

/// The path of the file mapped at `at`, as the system gives it.
fn mapped_path(at: usize) -> Option<String> {
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut name = [0u16; 1024];
    // SAFETY: queries a mapping in this process and writes at most name.len() words.
    let n = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), at as *const _, name.as_mut_ptr(), name.len() as u32) };
    (n > 0 && (n as usize) < name.len()).then(|| String::from_utf16_lossy(&name[..n as usize]))
}

/// The whole allocation that holds `at`, across protection changes, in one query
/// (`QueryVirtualMemoryInformation`, `MemoryRegionInfo`); `None` where the system has no such
/// query (Wine, older Windows) or it fails. Only the function's address is kept: the mapping
/// can change between pieces.
fn allocation_info(at: usize) -> Option<WIN32_MEMORY_REGION_INFORMATION> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Memory::MemoryRegionInfo;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    type Query = unsafe extern "system" fn(*mut c_void, *const c_void, i32, *mut c_void, usize, *mut usize) -> i32;
    static API: std::sync::OnceLock<Option<Query>> = std::sync::OnceLock::new();
    let query = API.get_or_init(|| {
        if crate::host::on_wine() {
            return None;
        }
        // SAFETY: the memory API set resolves to a system module loaded already; the
        // signature is QueryVirtualMemoryInformation's.
        unsafe {
            let module = GetModuleHandleA(c"api-ms-win-core-memory-l1-1-4.dll".as_ptr().cast());
            if module.is_null() {
                return None;
            }
            let proc = GetProcAddress(module, c"QueryVirtualMemoryInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(proc))
        }
    });
    let query = query.as_ref()?;

    let mut info = WIN32_MEMORY_REGION_INFORMATION::default();
    // SAFETY: the query reads our own address space and fills the structure given; the
    // allocation can be gone between queries, which the callers check.
    let ok = unsafe {
        query(
            GetCurrentProcess(),
            at as *const _,
            MemoryRegionInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of_val(&info),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(info)
}

fn allocation_end(base: usize, from: usize) -> Option<usize> {
    let info = allocation_info(base)?;
    let end = base.checked_add(info.RegionSize)?;
    (info.AllocationBase as usize == base && end >= from && end.is_multiple_of(PAGE)).then_some(end)
}

/// The end of the allocation at `alloc_base`, looked at from `from`: in one query where the
/// system has it, else by galloping and a binary search with `VirtualQuery`. A walk through
/// the tens of thousands of 4 KiB and 64 KiB sub-regions of the title's private arenas or of a
/// 16 GB view took the look about 80 s and 35 % of a core in the kernel; this takes under
/// 50 ms.
fn skip_allocation(alloc_base: usize, from: usize) -> usize {
    allocation_end(alloc_base, from).unwrap_or_else(|| walk_allocation(alloc_base, from))
}

fn walk_allocation(alloc_base: usize, from: usize) -> usize {
    let mut lo = from;
    // (64 KiB first)
    let mut step = 64usize << 10;
    let mut hi: Option<usize> = None;
    while let Some(probe) = lo.checked_add(step) {
        if let Some(m) = query(probe)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            step = step.saturating_mul(2).min(1usize << 30);
        } else {
            hi = Some(probe);
            break;
        }
    }
    let Some(mut hi) = hi else {
        return lo;
    };
    while lo < hi {
        let mid = lo + ((hi - lo) / 2);
        let aligned = mid & !(PAGE - 1);
        if aligned <= lo {
            if let Some(m) = query(lo)
                && m.AllocationBase as usize == alloc_base
            {
                lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            }
            break;
        }
        if let Some(m) = query(aligned)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
        } else {
            hi = aligned;
        }
    }
    lo
}

/// `memoryapi.h`: MappedDataFile is the second bit of the region's flags, whatever the others.
const MAPPED_DATA_FILE: u32 = 1 << 1;

/// At an allocation's start the region query gives its whole extent without a walk of the
/// pages of a region of perhaps gigabytes, and whether it maps a data file. A hole, an
/// address inside after the mapping changed, or no answer go the `VirtualQuery` way.
fn allocation_span(at: usize, info: &WIN32_MEMORY_REGION_INFORMATION) -> Option<(usize, bool)> {
    let end = at.checked_add(info.RegionSize)?;
    if at == 0 || info.AllocationBase as usize != at || end <= at || !end.is_multiple_of(PAGE) {
        return None;
    }
    // SAFETY: the query initialises this union; every bit pattern is a valid u32.
    let flags = unsafe { info.Anonymous.Flags };
    Some((end, flags & MAPPED_DATA_FILE != 0))
}

/// The end of the region at `at`, and whether it is a view of a data file.
fn scan_region(at: usize) -> Option<(usize, bool)> {
    use windows_sys::Win32::System::Memory::MEM_MAPPED;
    if let Some(span) = allocation_info(at).and_then(|info| allocation_span(at, &info)) {
        return Some(span);
    }
    let m = query(at)?;
    let base = m.BaseAddress as usize;
    let alloc = m.AllocationBase as usize;
    let next = base.checked_add(m.RegionSize)?;
    if alloc == 0 {
        return Some((next, false));
    }
    if m.Type == MEM_MAPPED && alloc == base && base == at {
        let len = view_len(base);
        return if len == 0 { Some((next, false)) } else { Some((base.checked_add(len)?, true)) };
    }
    Some((skip_allocation(alloc, next), false))
}

/// The views of the driver's shader cache in the process.
fn find() -> Vec<CacheView> {
    const MIN_CACHE_REGION: usize = 4 << 20;
    let mut views = Vec::new();
    let mut at = 0usize;
    let mut steps = 0u32;
    while let Some((end, file)) = scan_region(at) {
        if end <= at {
            break;
        }
        let len = end - at;
        if file
            && len >= MIN_CACHE_REGION
            && let Some(path) = mapped_path(at).filter(|p| is_driver_cache(p))
        {
            views.push(CacheView { base: at, len, path });
        }
        at = end;
        steps = steps.wrapping_add(1);
        if steps.is_multiple_of(128) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    views
}

/// The length of the view at `base`: its regions while they share it as their allocation
/// base ([`skip_allocation`]).
fn view_len(base: usize) -> usize {
    let Some(m) = query(base) else {
        return 0;
    };
    if m.AllocationBase as usize != base {
        return 0;
    }
    let end = skip_allocation(base, (m.BaseAddress as usize).saturating_add(m.RegionSize));
    end.saturating_sub(base)
}

/// Whether one snapshot of the allocation (`info`) covers both ends of `[at, last]` as this
/// view of a data file.
fn covers_piece(view: &CacheView, at: usize, last: usize, info: &WIN32_MEMORY_REGION_INFORMATION) -> bool {
    // SAFETY: the query initialised the union; every bit pattern is a valid u32.
    let flags = unsafe { info.Anonymous.Flags };
    flags & MAPPED_DATA_FILE != 0
        && info.AllocationBase as usize == view.base
        && info.RegionSize == view.len
        && view.base <= at
        && at <= last
        && view.base.checked_add(info.RegionSize).is_some_and(|end| last < end)
}

/// Whether `[at, last]` is still `view`'s.
fn still_view(view: &CacheView, at: usize, last: usize) -> bool {
    // (`VirtualQuery` at each end can scan the whole rest of a run of like pages: again and
    // again the tail of a view of gigabytes)
    if let Some(info) = allocation_info(at) {
        return covers_piece(view, at, last, &info);
    }
    // Wine, older Windows, or a query that failed. A known mismatch is never tried again.
    [at, last].into_iter().all(|addr| {
        query(addr).is_some_and(|m| {
            m.Type == windows_sys::Win32::System::Memory::MEM_MAPPED && m.AllocationBase as usize == view.base
        })
    })
}

/// Bytes of `[base, base + len)` in the working set, by `QueryWorkingSetEx` a piece at a time
/// with a 1 ms pause between (the report only: [`Mode::Report`]).
fn resident(base: usize, len: usize) -> u64 {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut q: Vec<[usize; 2]> = Vec::with_capacity(PIECE / PAGE);
    let mut pages = 0u64;
    let mut at = base;
    while at < base + len {
        let n = PIECE.min(base + len - at);
        q.clear();
        q.extend((0..n / PAGE).map(|i| [at + i * PAGE, 0]));
        // SAFETY: our own process; `q` holds that many entries of two words (address,
        // attributes), as the call's structure is laid out.
        if unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), q.as_mut_ptr().cast(), size_of_val(&q[..]) as u32) } != 0 {
            pages += q.iter().filter(|e| e[1] & 1 != 0).count() as u64;
        }
        at += n;
        std::thread::sleep(Duration::from_millis(1));
    }
    pages * PAGE as u64
}

/// Takes `view` out of the working set, [`PIECE`] bytes at a time with 2 ms between, each
/// piece only while the range is still that view of that file. The pieces skipped (must be
/// 0), and the bytes handed to `VirtualUnlock`.
fn take_out(view: &CacheView) -> (u64, u64) {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    let mut at = view.base;
    let Some(end) = view.base.checked_add(view.len) else {
        return (view.len.div_ceil(PIECE) as u64, 0);
    };
    let (mut skipped, mut taken) = (0, 0);
    while at < end {
        let n = PIECE.min(end - at);
        if !still_view(view, at, at + n - 1) || mapped_path(at).as_deref() != Some(view.path.as_str()) {
            skipped += (end - at).div_ceil(PIECE) as u64;
            break;
        }
        // SAFETY: a view of the process's own, checked just above. On memory that is not
        // locked the call fails with ERROR_NOT_LOCKED and has taken the pages out of the
        // working set: that is what it is called for. The pages stay mapped.
        unsafe { VirtualUnlock(at as *const _, n) };
        taken += n as u64;
        at += n;
        std::thread::sleep(Duration::from_millis(2));
    }
    (skipped, taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_trims_by_default_and_reports_or_stops_when_asked() {
        assert_eq!(parse_switch(None), Some((60, Mode::Trim)));
        assert_eq!(parse_switch(Some("")), Some((60, Mode::Trim)));
        assert_eq!(parse_switch(Some("1")), Some((60, Mode::Trim)));
        assert_eq!(parse_switch(Some("0")), None);
        assert_eq!(parse_switch(Some(" off ")), None);
        assert_eq!(parse_switch(Some("OFF")), None);
        assert_eq!(parse_switch(Some("report")), Some((60, Mode::Report)));
        assert_eq!(parse_switch(Some("30")), Some((30, Mode::Trim)));
        assert_eq!(parse_switch(Some("banana")), None);
    }

    #[test]
    fn skips_a_partly_committed_reservation_without_crossing_its_end() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };

        let size = 32 * PAGE;
        // SAFETY: reserves private pages and commits only the first.
        let ptr = unsafe { VirtualAlloc(std::ptr::null_mut(), size, MEM_RESERVE, PAGE_READWRITE) };
        assert!(!ptr.is_null());
        let base = ptr as usize;
        // SAFETY: the first page lies in our reservation.
        let committed = unsafe { VirtualAlloc(ptr, PAGE, MEM_COMMIT, PAGE_READWRITE) };
        let from = base + PAGE;
        let direct = allocation_end(base, from);
        let walked = walk_allocation(base, from);
        let skipped = skip_allocation(base, from);
        let scanned = scan_region(base);
        let interior = allocation_end(from, from + PAGE);
        let too_short = allocation_end(base, base + size + PAGE);
        let private = CacheView { base, len: size, path: String::new() };
        let mistaken_for_file = still_view(&private, from, base + size - 1);
        // SAFETY: releases the whole reservation by its base.
        unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
        assert_eq!(committed, ptr);
        assert_eq!(walked, base + size);
        assert_eq!(skipped, walked);
        assert_eq!(scanned, Some((walked, false)));
        assert!(direct.is_none_or(|end| end == walked));
        assert_eq!(interior, None);
        assert_eq!(too_short, None);
        assert!(!mistaken_for_file);
    }

    #[test]
    fn a_query_inside_a_read_only_data_view_finds_it() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
        };

        // A view of its own, read-only, of the first four pages of this test program; it is
        // not trimmed, and no cache of the driver's is looked at.
        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        let len = PAGE * 4;
        // SAFETY: the file stays open through the mapping's creation, and the view holds the
        // mapping after its handle is closed.
        let mapped = unsafe {
            let handle = CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
            assert!(!handle.is_null());
            let mapped = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, len);
            CloseHandle(handle);
            mapped
        };
        let base = mapped.Value as usize;
        assert_ne!(base, 0);
        let view = CacheView { base, len, path: String::new() };
        let at = base + PAGE;
        let last = base + len - 1;
        let info = allocation_info(at);
        let span = scan_region(base);
        let valid = still_view(&view, at, last);
        // SAFETY: the test's own view, not queried after this.
        unsafe { UnmapViewOfFile(mapped) };
        assert!(valid);
        assert_eq!(span, Some((base + len, true)));
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: a symbol of a system module loaded already.
        let supported = unsafe {
            let module = GetModuleHandleA(c"api-ms-win-core-memory-l1-1-4.dll".as_ptr().cast());
            !module.is_null() && GetProcAddress(module, c"QueryVirtualMemoryInformation".as_ptr().cast()).is_some()
        };
        if supported && !crate::host::on_wine() {
            assert!(info.is_some(), "the region query refused the test's file view");
        }
        if let Some(info) = info {
            assert!(covers_piece(&view, at, last, &info));
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn both_ends_and_the_identity_of_a_large_view_are_checked() {
        // Made-up answers only: no large mapping, no working-set change.
        let base = 1usize << 36;
        let len = 16usize << 30;
        let end = base + len;
        let view = CacheView { base, len, path: String::new() };
        let mut info = WIN32_MEMORY_REGION_INFORMATION {
            AllocationBase: base as *mut _,
            RegionSize: len,
            ..Default::default()
        };
        // MappedDataFile
        info.Anonymous.Flags = 0b10;
        assert!(covers_piece(&view, base, end - 1, &info));
        // With another attribute beside it.
        info.Anonymous.Flags = 0b1000_0010;
        assert_eq!(allocation_span(base, &info), Some((end, true)));
        assert_eq!(allocation_span(base + PAGE, &info), None);
        let mut fake = info;
        fake.RegionSize = 0;
        assert_eq!(allocation_span(base, &fake), None);
        fake.RegionSize = usize::MAX;
        assert_eq!(allocation_span(base, &fake), None);
        fake.RegionSize = len;
        fake.Anonymous.Flags = 1;
        assert_eq!(allocation_span(base, &fake), Some((end, false)));
        assert_eq!(len / PIECE, 256);
        for at in (base..end).step_by(PIECE) {
            assert!(covers_piece(&view, at, at + PIECE - 1, &info));
        }
        assert!(covers_piece(&view, end - PAGE, end - 1, &info));
        assert!(!covers_piece(&view, base - PAGE, base, &info));
        assert!(!covers_piece(&view, end - PAGE, end, &info));
        assert!(!covers_piece(&view, end, end - 1, &info));

        // Even where the piece still fits, another allocation is not this view.
        let at = base + PIECE;
        let last = at + PIECE - 1;
        info.AllocationBase = (base + PAGE) as *mut _;
        assert!(!covers_piece(&view, at, last, &info));
        info.AllocationBase = base as *mut _;
        for size in [len - PAGE, len + PAGE] {
            info.RegionSize = size;
            assert!(!covers_piece(&view, at, last, &info));
        }
        info.RegionSize = len;
        // Unknown, private, image, pagefile and physical mappings.
        for flags in [0, 1, 4, 8, 16] {
            info.Anonymous.Flags = flags;
            assert!(!covers_piece(&view, at, last, &info));
        }
    }

    #[test]
    fn every_piece_is_skipped_if_the_views_end_overflows() {
        let view = CacheView { base: usize::MAX - PAGE + 1, len: PIECE + PAGE, path: String::new() };
        assert_eq!(take_out(&view), (2, 0));
    }

    #[test]
    fn the_probe_is_needed_until_a_view_is_the_whole_cache() {
        let view = |len| CacheView { base: PAGE, len, path: String::new() };
        assert!(needs_probe(&[]));
        assert!(needs_probe(&[view(16 << 20)]));
        assert!(needs_probe(&[view(16 << 20), view(WHOLE_VIEW - PAGE)]));
        assert!(!needs_probe(&[view(16 << 20), view(WHOLE_VIEW)]));
        assert!(!needs_probe(&[view(WHOLE_VIEW + PAGE)]));
    }

    #[test]
    fn the_warm_map_is_on_unless_switched_off() {
        assert!(warm_asked(None));
        assert!(warm_asked(Some("1")));
        assert!(warm_asked(Some("")));
        assert!(!warm_asked(Some("0")));
        assert!(!warm_asked(Some(" off ")));
        assert!(!warm_asked(Some("OFF")));
    }

    #[test]
    fn names_the_driver_cache() {
        assert!(is_driver_cache(r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\408da91c99a368bd.nvph"));
        assert!(is_driver_cache(r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DxCache\0002a91c.nvph"));
        assert!(!is_driver_cache(r"\Device\HarddiskVolume3\Users\x\AppData\Local\D3DSCache\31ef\a.dxcache-shm"));
    }
}
