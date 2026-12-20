//! How many threads make pipelines at once, by the memory the PC has free
//! now rather than by a table of the memory it has in all
//! (`super::make::memory_cap`).
//!
//! The table was made for the runtime, where the title takes most of the
//! memory while its pipelines are made: 4 threads up to 16 GiB, 6 up to 24,
//! 12 up to 32, 16 up to 64. `palmline warm` runs before the title, with
//! nothing but the driver's compilers to feed, and spent a median 69 min on
//! a PC of 16 GiB or less (4 threads) against 18 min on one of 64.
//!
//! A [`Gate`] starts at a safe count and looks at the PC's memory once a
//! second ([`Reading`]):
//!
//! - **Adds** a thread while the physical memory free stays above a margin
//!   ([`Gate::keep_free`]) by one and a half threads' worth
//!   ([`Gate::per_thread`]) and the commit still to be had above its own
//!   margin by as much: one at a time, every [`RISE_EVERY`] looks at most,
//!   so the memory of the last one added shows before the next.
//! - **Sheds** threads when either falls under its margin: as many as the
//!   shortfall is threads' worth, at least one. A thread shed finishes the
//!   pipeline it is making and takes no other. After a shed no thread is
//!   added for [`CALM_AFTER_SHED`] looks.
//! - **Holds** in between (the hysteresis band).
//!
//! A thread's worth is learned upward from the process's own private bytes
//! ([`Gate::learn`]): what they grew by since the making began, over the
//! threads making.
//!
//! The readings come from `GlobalMemoryStatusEx` (Windows, and Wine, which
//! answers it from `/proc/meminfo`) with the page files' room to grow
//! (`palmline_core::commit::page_file_growth`), or from `/proc/meminfo`
//! directly in a build for Linux itself. `PALMLINE_WARM_MEMORY_AS` (a test
//! override, [`Simulated`]) reads as a PC with less memory would.

use std::time::Duration;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// How often the gate looks at the memory.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Looks between two additions at most.
pub(crate) const RISE_EVERY: u32 = 3;
/// Looks after a shed before a thread is added again.
pub(crate) const CALM_AFTER_SHED: u32 = 20;
/// A thread's worth at most, however much the process grew.
const PER_THREAD_MOST: u64 = 4 * GIB;

/// One look at the PC's memory, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Physical memory in all.
    pub(crate) total: u64,
    /// Physical memory to be had without paging (free and standby).
    pub(crate) available: u64,
    /// Commit still to be had: to the limit the page files can grow to,
    /// less the commit in use.
    pub(crate) commit_free: u64,
}

/// What a look changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Added,
    Shed,
}

/// The count of threads allowed to take a pipeline (module comment).
#[derive(Clone, Debug)]
pub(crate) struct Gate {
    most: usize,
    allowed: usize,
    per_thread: u64,
    keep_free: u64,
    keep_commit: u64,
    look: u32,
    last_change: u32,
    calm_until: u32,
}

impl Gate {
    /// A gate for at most `most` threads (1 at least), starting at no more
    /// than `first`, nor more than `reading` leaves room for at `per_thread`
    /// bytes a thread; 1 at the least.
    pub(crate) fn new(most: usize, first: usize, per_thread: u64, reading: &Reading) -> Self {
        let most = most.max(1);
        let mut gate = Self {
            most,
            allowed: 1,
            per_thread: per_thread.clamp(64 * MIB, PER_THREAD_MOST),
            keep_free: keep_free(reading.total),
            keep_commit: keep_commit(reading.total),
            look: 0,
            last_change: 0,
            calm_until: 0,
        };
        let room = gate.room(reading).max(0) as u64;
        gate.allowed = ((room / gate.per_thread) as usize).clamp(1, first.clamp(1, most));
        gate
    }

    /// Threads allowed now.
    pub(crate) fn allowed(&self) -> usize {
        self.allowed
    }

    /// The most threads it allows.
    pub(crate) fn most(&self) -> usize {
        self.most
    }

    /// The bytes a thread is reckoned to take.
    pub(crate) fn per_thread(&self) -> u64 {
        self.per_thread
    }

    /// The physical memory the gate keeps free.
    pub(crate) fn keep_free(&self) -> u64 {
        self.keep_free
    }

    /// The commit the gate keeps free.
    pub(crate) fn keep_commit(&self) -> u64 {
        self.keep_commit
    }

    /// The bytes above both margins (negative: short of one of them).
    pub(crate) fn room(&self, r: &Reading) -> i64 {
        let free = r.available as i64 - self.keep_free as i64;
        let commit = r.commit_free as i64 - self.keep_commit as i64;
        free.min(commit)
    }

    /// One look: the count after `reading`, and what changed.
    pub(crate) fn step(&mut self, reading: &Reading) -> Option<Change> {
        self.look = self.look.saturating_add(1);
        let room = self.room(reading);
        if room < 0 {
            if self.allowed == 1 {
                return None;
            }
            let short = room.unsigned_abs();
            let shed = (short.div_ceil(self.per_thread) as usize).max(1);
            self.allowed = self.allowed.saturating_sub(shed).max(1);
            self.last_change = self.look;
            self.calm_until = self.look.saturating_add(CALM_AFTER_SHED);
            return Some(Change::Shed);
        }
        let band = self.per_thread + self.per_thread / 2;
        let due = self.look >= self.calm_until && self.look.saturating_sub(self.last_change) >= RISE_EVERY;
        if self.allowed < self.most && due && room as u64 >= band {
            self.allowed += 1;
            self.last_change = self.look;
            return Some(Change::Added);
        }
        None
    }

    /// The process grew by `grown` bytes since the making began, with
    /// `threads` making: a thread's worth is at least that over them.
    pub(crate) fn learn(&mut self, grown: u64, threads: usize) {
        if threads > 0 {
            let seen = grown / threads as u64;
            self.per_thread = self.per_thread.max(seen).min(PER_THREAD_MOST);
        }
    }
}

/// Physical memory kept free: a tenth of it, 1.5 to 4 GiB.
fn keep_free(total: u64) -> u64 {
    (total / 10).clamp(3 * GIB / 2, 4 * GIB)
}

/// Commit kept free: a sixteenth of the physical memory, 1 to 4 GiB.
fn keep_commit(total: u64) -> u64 {
    (total / 16).clamp(GIB, 4 * GIB)
}

/// A thread's worth to start from on a card of PCI vendor `vendor`:
/// Intel's compiler takes up to ~2 GB a compile (`super::make`'s
/// `intel_workers_for`), the others' about a gigabyte at most as measured.
pub(crate) fn per_thread_for(vendor: u32) -> u64 {
    if vendor == crate::host::INTEL { 2 * GIB } else { GIB }
}

/// `PALMLINE_WARM_MEMORY_AS=<total GiB>[,<in use GiB>[,<page file GiB>]]`:
/// read as a PC of that much memory would, with that much in use by others
/// when the making begins (5 GiB unless said) and a page file of that size
/// (2 GiB unless said). What this PC's memory in use and commit grow by
/// from the first reading on is taken from the simulated PC's too. For
/// measuring only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Simulated {
    total: u64,
    in_use: u64,
    page_file: u64,
}

impl Simulated {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split(',').map(|p| p.trim().parse::<f64>().ok().filter(|v| *v >= 0.0));
        let gib = |v: f64| (v * GIB as f64) as u64;
        let total = gib(parts.next()??).max(GIB);
        let in_use = parts.next().unwrap_or(Some(5.0)).map(gib)?;
        let page_file = parts.next().unwrap_or(Some(2.0)).map(gib)?;
        Some(Self { total, in_use, page_file })
    }

    /// The simulated reading, given this PC's `first` and `now` (each with
    /// the commit in use beside it).
    pub(crate) fn reading(&self, first: (Reading, u64), now: (Reading, u64)) -> Reading {
        let used_first = first.0.total.saturating_sub(first.0.available);
        let used_now = now.0.total.saturating_sub(now.0.available);
        let grown = used_now.saturating_sub(used_first);
        let commit_grown = now.1.saturating_sub(first.1);
        Reading {
            total: self.total,
            available: self.total.saturating_sub(self.in_use).saturating_sub(grown),
            commit_free: (self.total + self.page_file).saturating_sub(self.in_use).saturating_sub(commit_grown),
        }
    }
}

/// This PC's memory now, and the commit in use beside it; `None` if the
/// system does not say.
#[cfg(windows)]
pub(crate) fn read_real() -> Option<(Reading, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: MEMORYSTATUSEX is plain data where zeroed bytes are valid.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `dwLength` is the structure's size; the call fills it.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 || m.ullTotalPhys == 0 {
        return None;
    }
    let used = m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile);
    let ceiling = page_file_ceiling(m.ullTotalPageFile);
    Some((
        Reading { total: m.ullTotalPhys, available: m.ullAvailPhys, commit_free: ceiling.saturating_sub(used) },
        used,
    ))
}

/// The commit limit `limit` with what the page files can still grow by
/// (none under Wine, where they cannot be read), the latter read at most
/// every ten seconds.
#[cfg(windows)]
fn page_file_ceiling(limit: u64) -> u64 {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let growth = match *last {
        Some((at, growth)) if at.elapsed() < Duration::from_secs(10) => growth,
        _ => {
            let growth = palmline_core::commit::page_file_growth(palmline_core::commit::PAGE_FILE_DRIVE_RESERVE);
            *last = Some((Instant::now(), growth));
            growth
        }
    };
    limit.saturating_add(growth)
}

/// This PC's memory now from `/proc/meminfo`: what is available, and as
/// commit what is available and the swap still free (Linux commits on
/// touch, unless told to account strictly).
#[cfg(not(windows))]
pub(crate) fn read_real() -> Option<(Reading, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let r = from_meminfo(&text)?;
    Some((r, r.total.saturating_sub(r.available)))
}

/// [`Reading`] from the text of `/proc/meminfo`.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn from_meminfo(text: &str) -> Option<Reading> {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kib| kib * 1024)
    };
    let total = field("MemTotal").filter(|&t| t > 0)?;
    let available = field("MemAvailable").or_else(|| Some(field("MemFree")? + field("Cached").unwrap_or(0)))?;
    let swap_free = field("SwapFree").unwrap_or(0);
    Some(Reading { total, available, commit_free: available + swap_free })
}

/// The readings a warm goes by: this PC's, or a simulated one's
/// ([`Simulated`], `PALMLINE_WARM_MEMORY_AS`).
pub(crate) struct Readings {
    simulated: Option<Simulated>,
    first: Option<(Reading, u64)>,
}

impl Readings {
    /// The PC's own, or the simulated one's where `PALMLINE_WARM_MEMORY_AS` asks.
    pub(crate) fn from_env() -> Self {
        let asked = std::env::var("PALMLINE_WARM_MEMORY_AS").ok();
        let simulated = asked.as_deref().and_then(Simulated::parse);
        if let Some(value) = asked {
            match simulated {
                Some(s) => tracing::warn!(
                    total_gib = s.total as f64 / GIB as f64,
                    in_use_gib = s.in_use as f64 / GIB as f64,
                    page_file_gib = s.page_file as f64 / GIB as f64,
                    "warm: memory read as a PC of less would have it (PALMLINE_WARM_MEMORY_AS, for measuring)"
                ),
                None => tracing::warn!(value, "warm: PALMLINE_WARM_MEMORY_AS not understood, the PC's own memory read"),
            }
        }
        Self { simulated, first: None }
    }

    /// The memory now; `None` if the system does not say.
    pub(crate) fn read(&mut self) -> Option<Reading> {
        let now = read_real()?;
        let first = *self.first.get_or_insert(now);
        Some(match self.simulated {
            Some(s) => s.reading(first, now),
            None => now.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(total_gib: u64, available_gib: f64, commit_free_gib: f64) -> Reading {
        Reading {
            total: total_gib * GIB,
            available: (available_gib * GIB as f64) as u64,
            commit_free: (commit_free_gib * GIB as f64) as u64,
        }
    }

    /// Looks at `reading` `n` times, the count after each.
    fn looks(gate: &mut Gate, reading: Reading, n: usize) -> Vec<usize> {
        (0..n)
            .map(|_| {
                gate.step(&reading);
                gate.allowed()
            })
            .collect()
    }

    #[test]
    fn the_margins_follow_the_pcs_memory_within_their_bounds() {
        assert_eq!(keep_free(8 * GIB), 3 * GIB / 2);
        assert_eq!(keep_free(16 * GIB), 3 * GIB / 2 + GIB / 10, "a tenth of 16 GiB");
        assert_eq!(keep_free(32 * GIB), 32 * GIB / 10);
        assert_eq!(keep_free(96 * GIB), 4 * GIB);
        assert_eq!(keep_commit(8 * GIB), GIB);
        assert_eq!(keep_commit(32 * GIB), 2 * GIB);
        assert_eq!(keep_commit(128 * GIB), 4 * GIB);
    }

    #[test]
    fn it_starts_within_the_first_count_and_the_room_there_is() {
        // 16 GiB, 11 free: (11 - 1.6) / 1 GiB = 9 threads' worth, the first count 4.
        let gate = Gate::new(11, 4, GIB, &at(16, 11.0, 20.0));
        assert_eq!(gate.allowed(), 4);
        // Little free: as many as there is room for.
        let gate = Gate::new(11, 4, GIB, &at(16, 4.0, 20.0));
        assert_eq!(gate.allowed(), 2);
        // None free, or the commit gone: one all the same.
        assert_eq!(Gate::new(11, 4, GIB, &at(16, 0.5, 20.0)).allowed(), 1);
        assert_eq!(Gate::new(11, 4, GIB, &at(16, 11.0, 0.0)).allowed(), 1);
        // Never above the most.
        assert_eq!(Gate::new(3, 8, GIB, &at(96, 60.0, 80.0)).allowed(), 3);
        assert_eq!(Gate::new(0, 0, GIB, &at(96, 60.0, 80.0)).allowed(), 1);
    }

    #[test]
    fn it_ramps_up_one_at_a_time_to_the_most_while_there_is_room() {
        let mut gate = Gate::new(11, 4, GIB, &at(16, 12.0, 20.0));
        let counts = looks(&mut gate, at(16, 12.0, 20.0), 30);
        // One every RISE_EVERY looks, then held at the most.
        assert_eq!(&counts[..9], &[4, 4, 5, 5, 5, 6, 6, 6, 7]);
        assert_eq!(*counts.last().unwrap(), 11);
        assert!(counts.windows(2).all(|w| w[1] <= w[0] + 1), "one at a time: {counts:?}");
    }

    #[test]
    fn it_adds_none_inside_the_band_above_the_margin() {
        // 16 GiB: margin 1.6 GiB; 1.6 + 1.2 free is less than 1.5 threads' worth above it.
        let mut gate = Gate::new(11, 4, GIB, &at(16, 12.0, 20.0));
        let counts = looks(&mut gate, at(16, 2.8, 20.0), 10);
        assert!(counts.iter().all(|&c| c == 4), "{counts:?}");
        // The commit holds it back as well.
        let mut gate = Gate::new(11, 4, GIB, &at(16, 12.0, 20.0));
        let counts = looks(&mut gate, at(16, 12.0, 2.0), 10);
        assert!(counts.iter().all(|&c| c == 4), "{counts:?}");
    }

    #[test]
    fn it_sheds_as_many_as_the_shortfall_is_threads_worth() {
        let mut gate = Gate::new(11, 8, GIB, &at(32, 20.0, 30.0));
        assert_eq!(gate.allowed(), 8);
        // 32 GiB: margin 3.2; 1.0 free is 2.2 short: 3 shed.
        assert_eq!(gate.step(&at(32, 1.0, 30.0)), Some(Change::Shed));
        assert_eq!(gate.allowed(), 5);
        // Just under the margin: one.
        assert_eq!(gate.step(&at(32, 3.1, 30.0)), Some(Change::Shed));
        assert_eq!(gate.allowed(), 4);
        // Commit short too: its own margin, 2 GiB.
        assert_eq!(gate.step(&at(32, 20.0, 0.5)), Some(Change::Shed));
        assert_eq!(gate.allowed(), 2);
        // Never under one.
        assert_eq!(gate.step(&at(32, 0.0, 0.0)), Some(Change::Shed));
        assert_eq!(gate.allowed(), 1);
        assert_eq!(gate.step(&at(32, 0.0, 0.0)), None);
        assert_eq!(gate.allowed(), 1);
    }

    #[test]
    fn after_a_shed_it_waits_before_it_adds_again() {
        let mut gate = Gate::new(11, 6, GIB, &at(16, 12.0, 20.0));
        assert_eq!(gate.step(&at(16, 1.0, 20.0)), Some(Change::Shed));
        let after = gate.allowed();
        // Room again at once: nothing added for CALM_AFTER_SHED looks.
        let counts = looks(&mut gate, at(16, 12.0, 20.0), CALM_AFTER_SHED as usize - 1);
        assert!(counts.iter().all(|&c| c == after), "{counts:?}");
        assert_eq!(gate.step(&at(16, 12.0, 20.0)), Some(Change::Added));
        assert_eq!(gate.allowed(), after + 1);
    }

    #[test]
    fn memory_swinging_around_the_margin_does_not_flap() {
        // Readings between 1.7 and 3.0 GiB free on 16 GiB (margin 1.6): never short, never room
        // for one more: no change at all.
        let mut gate = Gate::new(11, 6, GIB, &at(16, 12.0, 20.0));
        let mut changes = 0;
        for free in [3.0, 1.7, 2.5, 1.9, 2.9, 1.65, 2.2, 3.0, 1.8].repeat(5) {
            changes += usize::from(gate.step(&at(16, free, 20.0)).is_some());
        }
        assert_eq!((changes, gate.allowed()), (0, 6));
        // A dip under it sheds once, then the calm holds the count.
        let mut changes = 0;
        for free in [1.5, 2.0, 3.0, 2.0, 3.0, 2.5, 3.0, 2.0].repeat(2) {
            changes += usize::from(gate.step(&at(16, free, 20.0)).is_some());
        }
        assert_eq!((changes, gate.allowed()), (2, 4), "two dips, one shed each");
    }

    #[test]
    fn a_thread_is_learned_upward_and_never_past_its_most() {
        let mut gate = Gate::new(11, 4, GIB, &at(16, 12.0, 20.0));
        gate.learn(2 * GIB, 4);
        assert_eq!(gate.per_thread(), GIB, "half a GiB a thread: the estimate stays");
        gate.learn(6 * GIB, 4);
        assert_eq!(gate.per_thread(), 3 * GIB / 2);
        gate.learn(80 * GIB, 4);
        assert_eq!(gate.per_thread(), PER_THREAD_MOST);
        gate.learn(80 * GIB, 0);
        assert_eq!(gate.per_thread(), PER_THREAD_MOST);
        // A larger thread's worth widens the band: 7 - 1.6 free above the margin is under 1.5 * 4.
        let mut gate = Gate::new(11, 2, GIB, &at(16, 12.0, 20.0));
        gate.learn(80 * GIB, 1);
        let counts = looks(&mut gate, at(16, 7.0, 20.0), 9);
        assert!(counts.iter().all(|&c| c == 2), "5.4 GiB above the margin is under 6: {counts:?}");
    }

    #[test]
    fn a_simulated_pc_reads_its_own_memory_less_what_this_one_grew_by() {
        assert_eq!(Simulated::parse("x"), None);
        assert_eq!(Simulated::parse(""), None);
        let s = Simulated::parse("16").unwrap();
        assert_eq!(s, Simulated { total: 16 * GIB, in_use: 5 * GIB, page_file: 2 * GIB });
        let s = Simulated::parse("16, 4.5, 0").unwrap();
        assert_eq!(s, Simulated { total: 16 * GIB, in_use: 9 * GIB / 2, page_file: 0 });
        let first = (at(96, 60.0, 100.0), 40 * GIB);
        // Nothing grew yet: 16 - 4.5 free, 16 + 0 - 4.5 of commit.
        let r = s.reading(first, first);
        assert_eq!(r, at(16, 11.5, 11.5));
        // This PC's use grew by 3 GiB and its commit by 4: the simulated one's by as much.
        let r = s.reading(first, (at(96, 57.0, 96.0), 44 * GIB));
        assert_eq!(r, at(16, 8.5, 7.5));
        // Past the simulated memory: none, not a wrap.
        let r = s.reading(first, (at(96, 10.0, 50.0), 90 * GIB));
        assert_eq!((r.available, r.commit_free), (0, 0));
    }

    #[test]
    fn meminfo_gives_the_available_memory_and_the_swap_as_commit() {
        let text = "MemTotal:       16314396 kB\nMemFree:          812344 kB\nMemAvailable:    9437184 kB\n\
                    Cached:          7000000 kB\nSwapTotal:       4194300 kB\nSwapFree:        2097152 kB\n";
        let r = from_meminfo(text).unwrap();
        assert_eq!(r.total, 16314396 * 1024);
        assert_eq!(r.available, 9 * GIB);
        assert_eq!(r.commit_free, 11 * GIB);
        // An older kernel without MemAvailable: free and cached.
        let r = from_meminfo("MemTotal: 1000 kB\nMemFree: 100 kB\nCached: 300 kB\n").unwrap();
        assert_eq!((r.available, r.commit_free), (400 * 1024, 400 * 1024));
        assert_eq!(from_meminfo("MemFree: 100 kB\n"), None);
    }

    #[test]
    fn a_simulated_16_gib_pc_ramps_and_sheds_as_its_memory_goes() {
        // Made-up: each thread takes 0.8 GiB on a 16 GiB PC with 5 GiB in use by others.
        let s = Simulated::parse("16").unwrap();
        let base = (at(96, 60.0, 100.0), 40 * GIB);
        let with = |threads: usize| {
            let grown = threads as f64 * 0.8;
            (at(96, 60.0 - grown, 100.0 - grown), 40 * GIB + (grown * GIB as f64) as u64)
        };
        let mut gate = Gate::new(11, 4, GIB, &s.reading(base, base));
        for _ in 0..60 {
            let r = s.reading(base, with(gate.allowed()));
            gate.step(&r);
        }
        // 11 - 1.6 margin, 1.5 GiB band, 0.8 a thread: it stops where one more would not fit.
        let n = gate.allowed();
        assert!((8..=10).contains(&n), "{n}");
        let r = s.reading(base, with(n));
        assert!(r.available >= gate.keep_free(), "never under the margin: {r:?}");
        // Someone else takes 4 GiB: it sheds and stays above the margin once they are done.
        let crowded = |threads: usize| {
            let (mut r, c) = with(threads);
            r.available -= 4 * GIB;
            (r, c + 4 * GIB)
        };
        // (A thread is reckoned 1 GiB and takes 0.8: it may take a look or two more.)
        for _ in 0..5 {
            gate.step(&s.reading(base, crowded(gate.allowed())));
        }
        assert!(gate.allowed() < n);
        let r = s.reading(base, crowded(gate.allowed()));
        assert!(r.available >= gate.keep_free(), "{r:?} with {}", gate.allowed());
    }
}
