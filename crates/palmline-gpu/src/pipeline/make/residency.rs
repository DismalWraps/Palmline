//! Which graphics pipelines stay resident once made: kept for draws,
//! released to their blobs, and the guard on the system's commit.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::hold::preload_asked;

static KEEP_GRAPHICS_PIPELINES: OnceLock<bool> = OnceLock::new();

// Every graphics pipeline kept (86,358 on an RTX 5090) cost 4.7 GB more of
// the process's private memory than the default (29.0 GB at its peak against
// 24.2 GB), about 55 KB each; other drivers may keep more. Warn at startup
// below this headroom without imposing a hard limit.
const STARTUP_COMMIT_HEADROOM_BYTES: u64 = 16 << 30;

pub(super) const LOW_COMMIT_HEADROOM_BYTES: u64 = 8 << 30;

/// Stop retaining additional previously-drawn graphics pipelines once Windows
/// commit headroom drops below 4 GiB so 16-32 GiB PCs cannot OOM.
pub(super) const DRAWN_LOW_COMMIT_HEADROOM_BYTES: u64 = 4 << 30;

/// Resume that retention once the headroom is back to 6 GiB or more: 2 GiB
/// above the floor, so a reading near it does not switch the pause on and
/// off every sample (#2446).
pub(super) const DRAWN_RESUME_COMMIT_HEADROOM_BYTES: u64 = 6 << 30;

pub(super) const DRAWN_COMMIT_CHECK_STRIDE: u64 = 64;

pub(super) const COMMIT_SAMPLE_INTERVAL: Duration = Duration::from_secs(30);

pub(super) static GUARDED_BUILDS: AtomicU64 = AtomicU64::new(0);

pub(super) static DRAWN_COMMIT_LOW: AtomicBool = AtomicBool::new(false);

static DRAWN_COMMIT_WARNED: AtomicBool = AtomicBool::new(false);

pub(super) fn parse_keep_drawn_pipelines(value: Option<&str>) -> bool {
    !value.is_some_and(|v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

pub(super) fn keep_drawn_pipelines_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        // The same reading as the preload run's own check (`preload_asked`),
        // so `PALMLINE_PRELOAD=0 ` (cmd keeps the space) is a normal run here too.
        let preload = preload_asked(std::env::var("PALMLINE_PRELOAD").ok().as_deref());
        !preload && parse_keep_drawn_pipelines(std::env::var("PALMLINE_KEEP_DRAWN_PIPELINES").ok().as_deref())
    })
}

pub(super) fn drawn_commit_headroom_low(headroom_bytes: u64) -> bool {
    headroom_bytes < DRAWN_LOW_COMMIT_HEADROOM_BYTES
}

/// Count only candidates subject to the commit guard. An ordinary draw on every
/// stride boundary of the overall graphics counter used to suppress every sample.
pub(super) fn retain_built_graphics(
    guarded: bool,
    builds: &AtomicU64,
    low: &AtomicBool,
    refresh: impl FnOnce(),
) -> bool {
    if !guarded || low.load(Ordering::Relaxed) {
        return false;
    }
    let previous = builds.fetch_add(1, Ordering::Relaxed);
    if previous % DRAWN_COMMIT_CHECK_STRIDE == DRAWN_COMMIT_CHECK_STRIDE - 1 {
        refresh();
    }
    !low.load(Ordering::Relaxed)
}

/// Whether the progress thread samples the system commit: for the
/// warnings of full graphics retention, for drawn-pipeline retention's
/// guard, and while the guard is paused whatever the settings (a quad mask
/// variant's worker pauses it with both off, and only a sample resumes it).
pub(super) fn commit_sample_wanted(keep_graphics: bool, keep_drawn: bool, paused: bool) -> bool {
    keep_graphics || keep_drawn || paused
}

/// Whether the drawn-pipeline retention is paused after a reading of
/// `headroom_bytes`, given whether it was (`paused`): it pauses below the
/// floor, and resumes only from [`DRAWN_RESUME_COMMIT_HEADROOM_BYTES`] up.
/// A pause used to last the rest of the run, so one low reading (a browser
/// opening, or a page file Windows had not grown yet) stopped retention for
/// the whole session (#2446).
pub(super) fn drawn_commit_paused(paused: bool, headroom_bytes: u64) -> bool {
    match paused {
        true => headroom_bytes < DRAWN_RESUME_COMMIT_HEADROOM_BYTES,
        false => drawn_commit_headroom_low(headroom_bytes),
    }
}

/// Reads the system commit and pauses or resumes the drawn-pipeline and
/// quad mask variant retention ([`drawn_commit_paused`]).
pub(super) fn refresh_drawn_commit_guard() {
    // One refresh at a time, the sample taken under the lock: two callers
    // (workers, the progress thread) could otherwise store readings of
    // different moments out of order, and an older one clear a newer pause.
    let _one = GUARD_REFRESH.lock().unwrap_or_else(|e| e.into_inner());
    let Some(commit) = SystemCommit::sample() else {
        return;
    };
    apply_drawn_commit_guard(&commit);
}

/// Serializes [`refresh_drawn_commit_guard`].
pub(super) static GUARD_REFRESH: Mutex<()> = Mutex::new(());

/// The pause or resume [`drawn_commit_paused`] gives for `commit`, said in
/// the log when it changes. Called with [`GUARD_REFRESH`] held.
pub(super) fn apply_drawn_commit_guard(commit: &SystemCommit) {
    let was = DRAWN_COMMIT_LOW.load(Ordering::Relaxed);
    let paused = drawn_commit_paused(was, commit.headroom());
    if paused == was {
        return;
    }
    DRAWN_COMMIT_LOW.store(paused, Ordering::Relaxed);
    if paused && !DRAWN_COMMIT_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            used_mib = commit.used >> 20,
            limit_mib = commit.limit >> 20,
            page_file_can_grow_mib = commit.growable() >> 20,
            headroom_mib = commit.headroom() >> 20,
            floor_mib = DRAWN_LOW_COMMIT_HEADROOM_BYTES >> 20,
            resume_mib = DRAWN_RESUME_COMMIT_HEADROOM_BYTES >> 20,
            "pipelines: Windows commit headroom fell below 4 GiB; pausing drawn-pipeline and quad mask variant retention to avoid OOM until it is back to 6 GiB"
        );
    } else {
        tracing::info!(
            used_mib = commit.used >> 20,
            limit_mib = commit.limit >> 20,
            headroom_mib = commit.headroom() >> 20,
            "pipelines: drawn-pipeline and quad mask variant retention {}",
            if paused {
                "paused again (Windows commit headroom below 4 GiB)"
            } else {
                "resumed (Windows commit headroom back to 6 GiB or more)"
            }
        );
    }
}

/// The keys of the graphics pipelines draws of earlier runs asked for
/// (`crate::pipeline::created::drawn`), read once, the commit guard sampled first.
pub(super) fn drawn_set() -> &'static HashSet<String> {
    static DRAWN: OnceLock<HashSet<String>> = OnceLock::new();
    DRAWN.get_or_init(|| {
        refresh_drawn_commit_guard();
        let drawn = crate::pipeline::created::drawn();
        tracing::info!(
            count = drawn.len(),
            paused_by_commit_guard = DRAWN_COMMIT_LOW.load(Ordering::Relaxed),
            "pipelines: graphics pipelines draws asked for in earlier runs are kept resident (PALMLINE_KEEP_DRAWN_PIPELINES=0 to disable)"
        );
        drawn
    })
}

pub(super) fn drawn_before(key: &str) -> bool {
    drawn_set().contains(key)
}

/// Whether a quad mask variant is kept resident once made: yes, unless the
/// Windows commit headroom fell below the drawn-pipeline floor
/// ([`refresh_drawn_commit_guard`]), which pauses this retention as it does
/// the drawn pipelines'.
pub(super) fn keeps_quad_variant(is_quad_variant: bool, commit_low: bool) -> bool {
    kept_under_commit_guard(is_quad_variant, commit_low)
}

/// Whether a pipeline `wanted` resident is kept: not while the Windows
/// commit headroom is below the drawn-pipeline floor
/// ([`refresh_drawn_commit_guard`]). The one guard of the quad mask variants
/// ([`keeps_quad_variant`]) and of the world's load (`PALMLINE_KEEP_WORLD_LOAD`,
/// [`world_load_may_mark`]).
pub(super) fn kept_under_commit_guard(wanted: bool, commit_low: bool) -> bool {
    wanted && !commit_low
}

pub(super) fn keep_drawn_pipeline(key: &str) -> bool {
    keep_drawn_pipelines_enabled() && !DRAWN_COMMIT_LOW.load(Ordering::Relaxed) && drawn_before(key)
}

/// Sets the startup policy before any host pipelines are created.
pub fn configure_graphics_pipeline_residency(keep: bool) {
    if KEEP_GRAPHICS_PIPELINES.set(keep).is_ok() {
        tracing::info!(keep_graphics_pipelines = keep, "pipelines: graphics pipeline residency");
        if keep {
            if let Some(commit) = SystemCommit::sample() {
                commit.report(STARTUP_COMMIT_HEADROOM_BYTES, "startup");
            } else {
                tracing::warn!("resident graphics pipelines: could not read Windows system commit");
            }
        }
    }
}

pub(super) fn keep_graphics_pipelines() -> bool {
    KEEP_GRAPHICS_PIPELINES.get().copied().unwrap_or(false)
}

/// The pipeline worker count asked for in the settings file's `[layer]`
/// `preload_threads`, set once at startup (`palmline run` reads it there, as it
/// reads `keep_graphics_pipelines`). `PALMLINE_PRELOAD_THREADS` (or
/// `PALMLINE_PRELOAD_CPU`) still wins over it in [`worker_count`].
pub(super) static PRELOAD_THREADS: OnceLock<Option<String>> = OnceLock::new();

/// Sets the settings file's pipeline worker count before any host pipelines
/// are created, as [`configure_graphics_pipeline_residency`] sets residency.
pub fn configure_preload_threads(value: Option<String>) {
    let _ = PRELOAD_THREADS.set(value);
}

pub(super) fn configured_preload_threads() -> Option<&'static str> {
    PRELOAD_THREADS.get().and_then(|v| v.as_deref())
}

pub(super) struct SystemCommit {
    pub(super) used: u64,
    pub(super) limit: u64,
    /// The commit limit the page files can grow to: the limit and what
    /// they can still grow ([`page_file_growth`]), read at one moment.
    /// Windows extends a page file below its maximum on demand, so part of
    /// it is commit the limit does not show yet (#2446); and as a file
    /// grows, the limit takes what the growth gives up, so the sum stays
    /// what it was and an older reading of it holds against a fresh limit.
    pub(super) ceiling: u64,
}

/// One page file: its size now, the most Windows may grow it to, and the
/// free space on its volume (all bytes).
#[derive(Clone, Copy, Debug)]
pub(super) struct PageFile {
    pub(super) size: u64,
    pub(super) most: u64,
    pub(super) volume_free: u64,
}

/// How much `files` can still grow: per file, its maximum less its size
/// now, never more than its volume's free space (a volume shared by two
/// files is counted once).
pub(super) fn growth_of(files: &[(PageFile, char)]) -> u64 {
    let mut per_volume: Vec<(char, u64, u64)> = Vec::new();
    for &(f, volume) in files {
        let grows = f.most.saturating_sub(f.size);
        match per_volume.iter_mut().find(|v| v.0 == volume) {
            Some(v) => v.1 = v.1.saturating_add(grows),
            None => per_volume.push((volume, grows, f.volume_free)),
        }
    }
    per_volume.iter().fold(0u64, |sum, &(_, grows, free)| {
        sum.saturating_add(grows.min(free))
    })
}

/// The drive letter of a page file named as the system names it
/// (`\??\C:\pagefile.sys`).
pub(super) fn page_file_volume(name: &str) -> Option<char> {
    let path = name.strip_prefix("\\??\\").unwrap_or(name);
    let mut chars = path.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

/// [`SystemCommit::ceiling`], `limit` (read now) and [`page_file_growth`]
/// added, read at most once every [`COMMIT_SAMPLE_INTERVAL`]: the guard is
/// refreshed from pipeline workers every [`DRAWN_COMMIT_CHECK_STRIDE`]
/// pipelines kept, and the page files' query with a free-space query per
/// volume is not for every one of those. The sum, not the growth, is kept:
/// a page file that grows after the reading moves commit from the growth
/// to the limit, and a kept growth added to the fresh limit would count it
/// twice.
pub(super) fn commit_ceiling_cached(limit: u64) -> u64 {
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    cached(&LAST, Instant::now(), COMMIT_SAMPLE_INTERVAL, || {
        limit.saturating_add(page_file_growth())
    })
}

/// The value in `cell` if it was read less than `every` before `now`, else
/// `read()`, kept with `now`. Readers that find it due at once wait on the
/// lock and take the one fresh reading.
pub(super) fn cached<T: Copy>(
    cell: &Mutex<Option<(Instant, T)>>,
    now: Instant,
    every: Duration,
    read: impl FnOnce() -> T,
) -> T {
    let mut last = cell.lock().unwrap_or_else(|e| e.into_inner());
    match *last {
        Some((at, value)) if now.saturating_duration_since(at) < every => value,
        _ => {
            let value = read();
            *last = Some((now, value));
            value
        }
    }
}

/// How much the system's page files can still grow (`SystemPageFileInformationEx`:
/// each file's size now and maximum, a system-managed one's included),
/// capped by its volume's free space. 0 if it cannot be read: the reading
/// without it, the safe side.
pub(super) fn page_file_growth() -> u64 {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[repr(C)]
    struct PageFileInformationEx {
        next_entry_offset: u32,
        total_size: u32,
        total_in_use: u32,
        peak_usage: u32,
        page_file_name: UnicodeString,
        minimum_size: u32,
        maximum_size: u32,
    }
    const SYSTEM_PAGE_FILE_INFORMATION_EX: u32 = 144;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: u32,
            info: *mut std::ffi::c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            root: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    // SAFETY: a plain query into a local.
    let page = unsafe {
        let mut info: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut info);
        u64::from(info.dwPageSize)
    };
    /// `STATUS_INFO_LENGTH_MISMATCH`: the buffer is too small for the list.
    const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    // u64s keep the entries (pointers inside) aligned. 4 KiB holds about a
    // hundred files; a longer list is asked for again in a buffer its size.
    let mut buffer = vec![0u64; 512];
    let mut returned = 0u32;
    let mut status = 0;
    for _ in 0..3 {
        // SAFETY: the buffer and its byte length describe writable memory.
        status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PAGE_FILE_INFORMATION_EX,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut returned,
            )
        };
        if status != LENGTH_MISMATCH {
            break;
        }
        let wanted = (returned as usize).div_ceil(8).max(buffer.len() * 2);
        buffer = vec![0u64; wanted];
    }
    if status < 0 || returned == 0 || page == 0 {
        tracing::debug!(
            status = format_args!("{status:#x}"),
            returned,
            "pipelines: the page files' sizes are not read; the commit guard counts no growth"
        );
        return 0;
    }
    let bytes = (returned as usize).min(buffer.len() * 8);
    let base = buffer.as_ptr().cast::<u8>();
    let mut files = Vec::new();
    let entries = entry_offsets(bytes, size_of::<PageFileInformationEx>(), |at| {
        // SAFETY: inside the buffer: `entry_offsets` asks only where a whole
        // entry fits; its first field, 8-aligned.
        unsafe { base.add(at).cast::<u32>().read() }
    });
    for at in entries {
        // SAFETY: an entry the system wrote inside the buffer, 8-aligned.
        let entry = unsafe { &*base.add(at).cast::<PageFileInformationEx>() };
        // SAFETY: the name the system points the entry at, `length` bytes.
        let name = unsafe {
            String::from_utf16_lossy(std::slice::from_raw_parts(
                entry.page_file_name.buffer,
                usize::from(entry.page_file_name.length) / 2,
            ))
        };
        if let Some(volume) = page_file_volume(&name) {
            let root: Vec<u16> = format!("{volume}:\\").encode_utf16().chain([0]).collect();
            let mut free = 0u64;
            // SAFETY: a NUL-terminated root and a local to write.
            let known = unsafe {
                GetDiskFreeSpaceExW(
                    root.as_ptr(),
                    &mut free,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            } != 0;
            let file = PageFile {
                size: u64::from(entry.total_size) * page,
                most: u64::from(entry.maximum_size) * page,
                volume_free: if known { free } else { 0 },
            };
            files.push((file, volume));
        } else if !UNNAMED_SAID.swap(true, Ordering::Relaxed) {
            // The system names page files `\??\X:\...`; one named another
            // way (a volume device path) has its growth not counted.
            tracing::debug!(name = %name, "pipelines: a page file named without a drive letter; its growth is not counted");
        }
    }
    growth_of(&files)
}

pub(super) static UNNAMED_SAID: AtomicBool = AtomicBool::new(false);

/// Where the entries of a list the system wrote lie: `bytes` long, entries
/// of `entry` bytes, each giving (`next`, from its place) how far on the
/// next one begins (0: the last). Only entries that fit whole are given;
/// an offset that would not move past the entry (a loop or an overlap)
/// ends the walk.
pub(super) fn entry_offsets(bytes: usize, entry: usize, next: impl Fn(usize) -> u32) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at.checked_add(entry).is_some_and(|end| end <= bytes) {
        out.push(at);
        let step = next(at) as usize;
        if step < entry {
            break;
        }
        at += step;
    }
    out
}

/// The process's peak committed private memory and peak working set, for
/// the startup phase line: two counters, no walk of the working set. `None`
/// where the system does not report them.
pub(super) fn peak_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    let filled = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0;
    filled.then_some((c.PeakPagefileUsage as u64, c.PeakWorkingSetSize as u64))
}

impl SystemCommit {
    pub(super) fn sample() -> Option<Self> {
        let (used, limit) = crate::host::system_commit()?;
        Some(Self {
            used,
            limit,
            ceiling: commit_ceiling_cached(limit),
        })
    }

    /// What the page files can still grow by, as of [`Self::ceiling`].
    pub(super) fn growable(&self) -> u64 {
        self.ceiling.saturating_sub(self.limit)
    }

    /// The commit still to be had: up to the limit the page files can grow
    /// to (Windows grows them as commit nears the limit); never less than
    /// up to the limit now.
    pub(super) fn headroom(&self) -> u64 {
        self.ceiling.max(self.limit).saturating_sub(self.used)
    }

    pub(super) fn report(&self, threshold: u64, phase: &str) {
        let used_mib = self.used >> 20;
        let limit_mib = self.limit >> 20;
        let page_file_can_grow_mib = self.growable() >> 20;
        let headroom_mib = self.headroom() >> 20;
        if self.headroom() < threshold {
            tracing::warn!(
                phase,
                used_mib,
                limit_mib,
                page_file_can_grow_mib,
                headroom_mib,
                warning_below_mib = threshold >> 20,
                "resident graphics pipelines: Windows commit headroom is low. Close other apps, check the Windows page file, or disable pipeline retention and restart."
            );
        } else {
            tracing::info!(
                phase,
                used_mib,
                limit_mib,
                page_file_can_grow_mib,
                headroom_mib,
                "resident graphics pipelines: Windows system commit"
            );
        }
    }
}

/// Graphics pipelines kept for draws, including those retained at warmup, compute
/// pipelines (all kept), and the graphics pipelines released as soon as
/// made because nothing had asked ([`Pending::make`]).
pub(super) static KEPT_FOR_DRAWS: AtomicU64 = AtomicU64::new(0);

pub(super) static KEPT_COMPUTE: AtomicU64 = AtomicU64::new(0);

pub(super) static RELEASED: AtomicU64 = AtomicU64::new(0);

/// Of those kept for draws, the ones made and kept because an earlier
/// run's draws first asked for them in play (`Pending::played`).
pub(super) static KEPT_PLAYED: AtomicU64 = AtomicU64::new(0);
