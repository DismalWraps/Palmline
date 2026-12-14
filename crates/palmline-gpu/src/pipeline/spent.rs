//! Where a thread's time went while it made a pipeline: finding its
//! shaders' translations, translating them, its root signature, its name on
//! disk, reading its blob, the host's creation with the blob and without
//! one, and the host's blob of a pipeline made. Said by the line of a long
//! wait in play (`make::wait_for`), for the pipelines a draw thread made
//! itself; summed over every thread for the phases' line of `palmline warm`
//! and of the start's hold ([`line`]).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// The parts of a pipeline's making that are timed.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    /// The shaders' translations (`super::Shader::translated`), with the
    /// translation cache's read.
    Translating = 0,
    /// The blob's read from disk (`super::blobs`).
    Reading = 1,
    /// The host's creation with the blob.
    Loading = 2,
    /// The host's creation without one (no blob, or one it refused).
    Making = 3,
    /// A translation found by its program's hash (`crate::shader_index`),
    /// or the kept container it is made from (`super::warm`).
    Finding = 4,
    /// The root signature: its description, serialized, and created.
    Rooting = 5,
    /// The pipeline's name on disk (`super::blobs::name`): its code
    /// copied and hashed.
    Naming = 6,
    /// The host's blob of a pipeline made without one (`GetCachedBlob`).
    Blob = 7,
    /// Waiting for another thread making a pipeline of the same name.
    Sharing = 8,
    /// Stages made per pipeline: a rectangle pipeline's geometry stage, a
    /// quad mask variant's pixel stage where it has none.
    Stages = 9,
}

/// How many [`Part`]s there are.
pub(crate) const PARTS: usize = 10;

/// Each [`Part`]'s name in [`line`].
const NAMES: [&str; PARTS] = [
    "translating",
    "blob read",
    "driver create with blob",
    "driver create",
    "translation fetch",
    "root signature",
    "naming",
    "driver blob get",
    "waiting for a twin",
    "stages made",
];

thread_local! {
    /// Microseconds by [`Part`], since the last [`take`].
    static SPENT: Cell<[u64; PARTS]> = const { Cell::new([0; PARTS]) };
}

/// Microseconds by [`Part`] over every thread since the start.
static TOTAL: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];

/// Adds `took` to this thread's `part`, and to every thread's.
pub(crate) fn add(part: Part, took: Duration) {
    let us = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
    SPENT.with(|s| {
        let mut spent = s.get();
        spent[part as usize] += us;
        s.set(spent);
    });
    TOTAL[part as usize].fetch_add(us, Relaxed);
}

/// `f`'s result, its time added to `part`.
pub(crate) fn timed<T>(part: Part, f: impl FnOnce() -> T) -> T {
    let began = std::time::Instant::now();
    let r = f();
    add(part, began.elapsed());
    r
}

/// This thread's times by [`Part`] in milliseconds since the last call,
/// and starts them anew.
pub(crate) fn take() -> [u64; PARTS] {
    SPENT.with(|s| s.replace([0; PARTS])).map(|us| us / 1000)
}

/// Every thread's times by [`Part`] in microseconds since the start.
pub(crate) fn totals() -> [u64; PARTS] {
    TOTAL.each_ref().map(|t| t.load(Relaxed))
}

/// Processor time (user and kernel) the threads spent in their makings
/// ([`cpu_timed`]), in microseconds: set against their wall time in the
/// driver it tells a compile that works from one that waits (for a lock, or
/// for a processor the title's threads hold).
static MAKING_CPU_US: AtomicU64 = AtomicU64::new(0);

fn micros(t: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) / 10
}

/// This thread's processor time so far (user and kernel), in microseconds.
pub(crate) fn thread_cpu_us() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: this thread's pseudo handle and four valid out pointers.
    unsafe { GetThreadTimes(GetCurrentThread(), &mut created, &mut exited, &mut kernel, &mut user) };
    micros(user) + micros(kernel)
}

/// The process's processor time so far (user and kernel), in microseconds.
pub(crate) fn process_cpu_us() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: this process's pseudo handle and four valid out pointers.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    micros(user) + micros(kernel)
}

/// `f` (a pipeline's making), the processor time it took on this thread
/// added to the makers' ([`making_cpu_us`]).
pub(crate) fn cpu_timed<T>(f: impl FnOnce() -> T) -> T {
    let before = thread_cpu_us();
    let r = f();
    MAKING_CPU_US.fetch_add(thread_cpu_us().saturating_sub(before), Relaxed);
    r
}

/// The makers' processor time in their makings since the start, microseconds.
pub(crate) fn making_cpu_us() -> u64 {
    MAKING_CPU_US.load(Relaxed)
}

/// The phases' line: each part's seconds since `from` ([`totals`]) and its
/// share of `busy_us`, the threads' time spent making pipelines (the rest
/// is said as "other"), largest first.
pub(crate) fn line(from: [u64; PARTS], busy_us: u64) -> String {
    let now = totals();
    let mut parts: Vec<(&str, u64)> =
        NAMES.iter().zip(now.iter().zip(from)).map(|(&n, (&t, f))| (n, t.saturating_sub(f))).collect();
    let timed: u64 = parts.iter().map(|p| p.1).sum();
    parts.push(("other", busy_us.saturating_sub(timed)));
    parts.retain(|p| p.1 > 0);
    parts.sort_by_key(|p| std::cmp::Reverse(p.1));
    let share = |us: u64| if busy_us == 0 { 0.0 } else { us as f64 * 100.0 / busy_us as f64 };
    let text: Vec<String> =
        parts.iter().map(|&(n, us)| format!("{n} {:.1} s ({:.0}%)", us as f64 / 1e6, share(us))).collect();
    format!("{:.1} thread-seconds: {}", busy_us as f64 / 1e6, text.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_gives_the_parts_and_starts_anew() {
        let _ = take();
        add(Part::Reading, Duration::from_millis(3));
        add(Part::Making, Duration::from_millis(250));
        add(Part::Making, Duration::from_millis(50));
        assert_eq!(take()[..4], [0, 3, 0, 300]);
        assert_eq!(take(), [0; PARTS]);
    }

    #[test]
    fn the_line_has_the_parts_since_and_the_rest() {
        let from = totals();
        add(Part::Rooting, Duration::from_secs(1));
        let line = line(from, 4_000_000);
        // (Other threads' tests may add to the totals meanwhile.)
        assert!(line.starts_with("4.0 thread-seconds: "), "{line}");
        assert!(line.contains("root signature 1.0 s"), "{line}");
    }
}
