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
/// How often the progress thread reads the system's commit for
/// `crate::commit_pressure` when enabled (`PALMLINE_COMMIT_PRESSURE`, off by
/// default under Wine), whatever the retention settings: one
/// `GlobalMemoryStatusEx` call on that thread, the page files' growth kept
/// for [`COMMIT_SAMPLE_INTERVAL`] as for the guard.
pub(super) const PRESSURE_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

pub(super) static GUARDED_BUILDS: AtomicU64 = AtomicU64::new(0);

pub(super) static DRAWN_COMMIT_LOW: AtomicBool = AtomicBool::new(false);

static DRAWN_COMMIT_WARNED: AtomicBool = AtomicBool::new(false);
/// Set when the commit guard pauses retention, and again at each of the
/// progress thread's samples while it stays paused ([`apply_drawn_commit_guard`]):
/// the progress thread then lets go of the translations' host code
/// (`crate::pipeline::evict_dxil`), also of those translated again since the
/// pause. Not done where the pause is seen, which can be the title's thread
/// creating a pipeline ([`world_load_admits`]) or a worker under
/// [`GUARD_REFRESH`]. Relaxed: a request only, it publishes no data.
pub(super) static DXIL_EVICTION_ASKED: AtomicBool = AtomicBool::new(false);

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
    apply_drawn_commit_guard(&commit, false);
}

/// Serializes [`refresh_drawn_commit_guard`].
pub(super) static GUARD_REFRESH: Mutex<()> = Mutex::new(());

/// Moves the guard (`low`) by `headroom_bytes` ([`drawn_commit_paused`]),
/// asking for the host code to be let go (`evict_asked`) as it pauses and,
/// at the progress thread's samples (`at_sample`), at each one while it stays
/// paused: code translated again meanwhile is let go too, not only at the
/// next pause. A pipeline's own refresh asks only on the pause. The new state
/// if it changed.
pub(super) fn update_drawn_commit_guard_state(
    headroom_bytes: u64,
    low: &AtomicBool,
    evict_asked: &AtomicBool,
    at_sample: bool,
) -> Option<bool> {
    let was = low.load(Ordering::Relaxed);
    let paused = drawn_commit_paused(was, headroom_bytes);
    if paused == was {
        if paused && at_sample {
            evict_asked.store(true, Ordering::Relaxed);
        }
        return None;
    }
    low.store(paused, Ordering::Relaxed);
    if paused {
        evict_asked.store(true, Ordering::Relaxed);
    }
    Some(paused)
}

/// The pause or resume [`drawn_commit_paused`] gives for `commit`, said in
/// the log when it changes; `at_sample` for the progress thread's samples
/// ([`update_drawn_commit_guard_state`]). Called with [`GUARD_REFRESH`] held.
pub(super) fn apply_drawn_commit_guard(commit: &SystemCommit, at_sample: bool) {
    let Some(paused) =
        update_drawn_commit_guard_state(commit.headroom(), &DRAWN_COMMIT_LOW, &DXIL_EVICTION_ASKED, at_sample)
    else {
        return;
    };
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

/// Moves `crate::commit_pressure`'s level by `commit`. Called from the
/// progress thread alone, so the readings it is given are in order, and
/// with no lock held: a rise of the level takes the mip handles' lock
/// (`crate::mips::trim_kept`).
pub(super) fn note_commit_pressure(commit: &SystemCommit) {
    crate::commit_pressure::note(crate::commit_pressure::Reading {
        used: commit.used,
        limit: commit.limit,
        growth: commit.growable(),
        headroom: commit.headroom(),
    });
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

/// Whether a pipeline `wanted` resident at the start is kept: under the
/// commit guard ([`kept_under_commit_guard`]) and while the card has room
/// (`card_room`, asked only when the rest holds: [`startup_card_room`]).
/// The one rule of the drawn pipelines and of the quad mask variants made
/// while the title is held, so the card's ceiling stops both together.
/// (The world's load is after the hold and has its own cap,
/// `world_load::WORLD_LOAD_CAP`; a ceiling there would trade the room for
/// blob reads on the title's thread in the world.)
pub(super) fn kept_at_start(wanted: bool, commit_low: bool, card_room: impl FnOnce() -> bool) -> bool {
    kept_under_commit_guard(wanted, commit_low) && card_room()
}

pub(super) fn keep_drawn_pipeline(key: &str) -> bool {
    kept_at_start(
        keep_drawn_pipelines_enabled() && drawn_before(key),
        DRAWN_COMMIT_LOW.load(Ordering::Relaxed),
        startup_card_room,
    )
}

/// The card's use, in tenths of its budget, past which no more pipelines
/// are kept resident at the start (those drawn in earlier runs, and the
/// quad mask variants made while the title is held): the rest load on demand
/// (`PALMLINE_PRELOAD_CARD_TENTHS`, 1 to 10; `0` or an off word turns the
/// ceiling off). A kept host pipeline's code lies in the card's memory in
/// no pool, and the commit guard above never sees it. `drawn-pipelines.txt`
/// grows with every session, so a warm start keeps thousands more than the
/// first (12 kept on one start, 3,804 after a 2.5 h session) before the
/// world loads. They take the room the world's copies are placed in
/// (`crate::cardmem`, under four fifths), which then go to the PC's memory;
/// with frame generation's context on top, 8 to 12 GB AMD cards were
/// removed (0x887A0006) on the warm start only. Six tenths leaves the
/// copies a fifth of the budget under their own cap.
pub(super) const PRELOAD_CARD_TENTHS: u64 = 6;

/// The card ceiling stopped the retention at the start
/// ([`startup_card_room`]); it stays stopped for the run.
pub(super) static PRELOAD_CARD_STOPPED: AtomicBool = AtomicBool::new(false);
static PRELOAD_CARD_CHECKS: AtomicU64 = AtomicU64::new(0);

/// [`PRELOAD_CARD_TENTHS`] as `PALMLINE_PRELOAD_CARD_TENTHS` sets it: `0`
/// is off; above 10 is 10; unset or unreadable the default.
pub(super) fn parse_preload_card_tenths(value: Option<&str>) -> u64 {
    let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return PRELOAD_CARD_TENTHS;
    };
    if matches!(v.to_ascii_lowercase().as_str(), "off" | "false" | "no") {
        return 0;
    }
    v.parse::<u64>().map_or(PRELOAD_CARD_TENTHS, |n| n.min(10))
}

fn preload_card_tenths() -> u64 {
    static TENTHS: OnceLock<u64> = OnceLock::new();
    *TENTHS.get_or_init(|| parse_preload_card_tenths(std::env::var("PALMLINE_PRELOAD_CARD_TENTHS").ok().as_deref()))
}

/// Whether the card's `(budget, used)` leaves room to keep another
/// pipeline under `tenths` of the budget. With no figures, it does.
pub(super) fn card_allows_preload(card: Option<(u64, u64)>, tenths: u64) -> bool {
    match card {
        Some((budget, used)) if tenths > 0 => used <= budget / 10 * tenths,
        _ => true,
    }
}

/// Whether the card's memory still lets a pipeline be kept at the start
/// ([`kept_at_start`]): sampled every 32nd ask, and once past the ceiling
/// ([`card_allows_preload`]) not again this run.
pub(super) fn startup_card_room() -> bool {
    const SAMPLE_STRIDE: u64 = 32;
    if PRELOAD_CARD_STOPPED.load(Ordering::Relaxed) {
        return false;
    }
    let tenths = preload_card_tenths();
    if tenths == 0 || !PRELOAD_CARD_CHECKS.fetch_add(1, Ordering::Relaxed).is_multiple_of(SAMPLE_STRIDE) {
        return true;
    }
    let card = crate::cardmem::figures().map(|f| (f.budget, f.used));
    if card_allows_preload(card, tenths) {
        return true;
    }
    if !PRELOAD_CARD_STOPPED.swap(true, Ordering::Relaxed) {
        let (budget_mb, used_mb) = card.map_or((0, 0), |(b, u)| (b >> 20, u >> 20));
        tracing::info!(
            card_used_mb = used_mb,
            card_budget_mb = budget_mb,
            ceiling_mb = budget_mb / 10 * tenths,
            "pipelines: card memory reached the preload ceiling; the remaining drawn pipelines and the hold's quad mask variants load on demand (PALMLINE_PRELOAD_CARD_TENTHS)"
        );
    }
    false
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
    /// they can still grow ([`commit_ceiling_cached`]), read at one moment.
    /// Windows extends a page file below its maximum on demand, so part of
    /// it is commit the limit does not show yet (#2446); and as a file
    /// grows, the limit takes what the growth gives up, so the sum stays
    /// what it was and an older reading of it holds against a fresh limit.
    pub(super) ceiling: u64,
}

/// [`SystemCommit::ceiling`], `limit` (read now) and what the page files
/// can still grow added, read at most once every [`COMMIT_SAMPLE_INTERVAL`]:
/// the guard is refreshed from pipeline workers every
/// [`DRAWN_COMMIT_CHECK_STRIDE`] pipelines kept, and the page files' query
/// with a free-space query per drive is not for every one of those. The
/// sum, not the growth, is kept: a page file that grows after the reading
/// moves commit from the growth to the limit, and a kept growth added to the
/// fresh limit would count it twice.
///
/// The growth counted leaves each drive
/// [`palmline_core::commit::PAGE_FILE_DRIVE_RESERVE`] free
/// (`palmline_core::commit::page_file_growth`): Windows does not extend
/// `pagefile.sys` down to the last byte of a volume, while a smaller
/// reserve than the DirectStorage store's 10 GiB keeps healthy drives from
/// losing a world-load tier. None is counted if the page files cannot be
/// read (including under Wine, where class 144 is unimplemented): the
/// reading without growth, the safe side.
pub(super) fn commit_ceiling_cached(limit: u64) -> u64 {
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    cached(&LAST, Instant::now(), COMMIT_SAMPLE_INTERVAL, || {
        limit.saturating_add(palmline_core::commit::page_file_growth(
            palmline_core::commit::PAGE_FILE_DRIVE_RESERVE,
        ))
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
/// pipelines kept resident (all by default; previously dispatched with
/// `PALMLINE_KEEP_COMPUTE=dispatched`), and pipelines released as soon as made
/// because nothing had asked ([`Pending::make`]).
pub(super) static KEPT_FOR_DRAWS: AtomicU64 = AtomicU64::new(0);

pub(super) static KEPT_COMPUTE: AtomicU64 = AtomicU64::new(0);

pub(super) static RELEASED: AtomicU64 = AtomicU64::new(0);

/// Unasked graphics pipelines left unmade on AMD under Windows for their first
/// draw (`skips_blob_only_on_amd`).
pub(crate) static AMD_SKIPPED_UNASKED: AtomicU64 = AtomicU64::new(0);

/// Of those kept for draws, the ones made and kept because an earlier
/// run's draws first asked for them in play (`Pending::played`).
pub(super) static KEPT_PLAYED: AtomicU64 = AtomicU64::new(0);
