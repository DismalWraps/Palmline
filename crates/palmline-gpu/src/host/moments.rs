//! Clocks and counts the host keeps: milliseconds and microseconds since the start, the
//! coarse moment of use, fresh ids, and the PC's free memory.

use std::sync::OnceLock;
use std::sync::atomic::Ordering;

/// Milliseconds since the first call.
pub(crate) fn now_ms() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// [`now_ms`] as it was last moved ([`tick`]): at every submission, at
/// every frame begun and every 100 ms by the thread that watches for stalls
/// (`crate::stall`). 0: not moved yet. A host object is noted as used at
/// every bind that names it (a run's profile: the clock was 4% of the
/// recording threads' samples), for an idle time of seconds.
pub(crate) static COARSE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Moves [`COARSE_MS`] to the clock (never back, whichever thread moves it
/// last).
pub(crate) fn tick() {
    COARSE_MS.fetch_max(now_ms(), Ordering::Relaxed);
}

/// This moment, for telling later how long ago it was ([`long_ago`]): the
/// frames begun so far (high half, `crate::frame::current`) and tenths of a
/// second since the start, by [`COARSE_MS`] (the clock itself until that is
/// first moved). Host copies of title memory and host textures note when
/// they were last used with it.
pub(crate) fn moment() -> u64 {
    let ms = match COARSE_MS.load(Ordering::Relaxed) {
        0 => now_ms(),
        ms => ms,
    };
    (crate::frame::current() << 32) | ((ms / 100) & 0xffff_ffff)
}

/// A number no earlier call gave, never 0: what a container of the bind
/// path's takes each time it is emptied (a host list's [`HostList::id`] at
/// its reset), so that a note of the number says "this container, with
/// nothing emptied since", whichever list or state is pooled and used again.
pub(crate) fn fresh_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Notes in `used` that it was used at this [`moment`]: stored only where
/// that changes, so that threads binding the same object within a tenth of
/// a second read its line and leave it shared.
pub(crate) fn note_used(used: &std::sync::atomic::AtomicU64) {
    let now = moment();
    if used.load(Ordering::Relaxed) != now {
        used.store(now, Ordering::Relaxed);
    }
}

/// Whether `moment` lies at least `ms` milliseconds and `frames` frames
/// back. Both: at seconds per frame, what every frame uses is not touched
/// for seconds, and at many frames per second not for many frames. (A title
/// that never waits for frames has no frame count: nothing is then idle.)
pub(crate) fn long_ago(moment: u64, ms: u64, frames: u64) -> bool {
    let now = self::moment();
    let tenths = (now & 0xffff_ffff).saturating_sub(moment & 0xffff_ffff);
    (now >> 32).saturating_sub(moment >> 32) >= frames && tenths * 100 >= ms
}

/// Available physical RAM on the host in bytes, from `GlobalMemoryStatusEx`.
pub(crate) fn available_physical_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
    ok.then_some(m.ullAvailPhys)
}

/// Until this moment ([`now_ms`]) the host is short of memory
/// ([`relieve`]); 0: it has not been.
static RELIEF_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether the host refused memory in the last three seconds ([`relieve`]):
/// idle host copies of title memory then go after the shortest wait
/// (`crate::shadow::let_go_idle`).
pub(crate) fn relieving() -> bool {
    relieving_at(RELIEF_UNTIL.load(Ordering::Relaxed), now_ms())
}

/// [`relieving`] at `now` with relief lasting until `until` (0: never
/// asked for).
fn relieving_at(until: u64, now: u64) -> bool {
    until != 0 && now < until
}

/// The host refused memory (`E_OUTOFMEMORY`): the command allocators kept
/// reset for reuse go now (`crate::allocators::relieve`). Nothing else is
/// freed here. For the three seconds after, the sweep before a submission
/// (`crate::shadow::let_go_idle`, once a second at most) takes the
/// shortest idle wait for host copies of title memory; a copy still has to
/// have been idle that long and for four frames, and its memory comes back
/// only when the submissions that use it have finished. Only what nothing
/// holds goes, and only under a lock that is taken last (the allocators'
/// free list), so it may be called with any lock of the layer held.
fn relieve() {
    RELIEF_UNTIL.store(now_ms() + 3_000, Ordering::Relaxed);
    let allocators = crate::allocators::relieve();
    static TOLD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if TOLD.fetch_add(1, Ordering::Relaxed) < 32 {
        tracing::warn!(
            free_allocators = allocators,
            "out of host memory: kept command allocators let go, idle host copies go sooner; trying again"
        );
    }
}

/// `E_OUTOFMEMORY`, the only refusal [`again_on_oom`] tries again.
const OOM: windows::core::HRESULT = windows::core::HRESULT(crate::object::E_OUTOFMEMORY);

/// The waits, in milliseconds, before each new try of [`again_on_oom`]:
/// five tries over about two seconds (the card finishing work gives memory
/// back too).
const OOM_WAITS_MS: [u64; 5] = [10, 50, 200, 500, 1_000];

/// `make` again after [`relieve`] while the host refuses it for lack of
/// memory, up to five times over about two seconds; then its last result.
/// Only `E_OUTOFMEMORY` is tried again: a removed device, an invalid call or
/// any other refusal is returned at once. Before, one refusal of a command
/// allocator or list for lack of memory failed the work it was for, though
/// a moment later the memory was there again.
pub(crate) fn again_on_oom<T>(make: impl FnMut() -> windows::core::Result<T>) -> windows::core::Result<T> {
    again_on_oom_with(make, relieve, |ms| std::thread::sleep(std::time::Duration::from_millis(ms)))
}

/// [`again_on_oom`] with its relief and its wait given.
fn again_on_oom_with<T>(
    mut make: impl FnMut() -> windows::core::Result<T>,
    mut relieve: impl FnMut(),
    mut wait: impl FnMut(u64),
) -> windows::core::Result<T> {
    let mut result = make();
    for ms in OOM_WAITS_MS {
        match &result {
            Err(e) if e.code() == OOM => {
                relieve();
                wait(ms);
                result = make();
            }
            _ => break,
        }
    }
    result
}

/// Effective idle timeout (in milliseconds) for system-RAM caches (loose
/// shadows), scaled down
/// when free physical RAM is low. Never returns less than 2,000 ms.
pub(crate) fn ram_idle_ms(avail_phys: Option<u64>) -> u64 {
    const GIB: u64 = 1024 * 1024 * 1024;
    const NORMAL_MS: u64 = 10_000;
    const MODERATE_MS: u64 = 5_000;
    const HIGH_MS: u64 = 2_000;
    let Some(avail) = avail_phys else {
        return NORMAL_MS;
    };
    if avail < 2 * GIB {
        HIGH_MS
    } else if avail < 4 * GIB {
        MODERATE_MS
    } else {
        NORMAL_MS
    }
}

/// Microseconds since the first call.
pub(crate) fn now_us() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// The calling thread, as the log's other lines name threads.
pub(crate) fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

#[cfg(test)]
mod oom_tests {
    use super::*;

    #[test]
    fn relief_lasts_until_its_moment_and_is_off_when_never_asked_for() {
        assert!(!relieving_at(0, 0));
        assert!(!relieving_at(0, 5_000));
        assert!(relieving_at(8_000, 5_000));
        assert!(relieving_at(8_000, 7_999));
        assert!(!relieving_at(8_000, 8_000));
        assert!(!relieving_at(8_000, 9_000));
    }

    /// The real relief: asking for it turns the three seconds on (the
    /// free allocators it lets go are none in a test). Nothing turns them
    /// off again but time, so no other test can make this one fail.
    #[test]
    fn relieve_turns_relief_on() {
        relieve();
        assert!(relieving());
    }

    fn refused(code: u32) -> windows::core::Error {
        windows::core::Error::from(windows::core::HRESULT(code as i32))
    }

    #[test]
    fn only_out_of_memory_is_tried_again() {
        // E_INVALIDARG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_HUNG.
        for code in [0x8007_0057_u32, 0x887A_0005, 0x887A_0006] {
            let (mut tries, mut relieved) = (0, 0);
            let r: windows::core::Result<()> = again_on_oom_with(
                || {
                    tries += 1;
                    Err(refused(code))
                },
                || relieved += 1,
                |_| {},
            );
            assert_eq!(r.unwrap_err().code().0 as u32, code);
            assert_eq!((tries, relieved), (1, 0), "{code:#x}");
        }
    }

    #[test]
    fn out_of_memory_is_relieved_and_tried_again_until_made() {
        let (mut tries, mut relieved, mut waited) = (0, 0, Vec::new());
        let r = again_on_oom_with(
            || {
                tries += 1;
                if tries < 3 { Err(refused(0x8007_000E)) } else { Ok(7) }
            },
            || relieved += 1,
            |ms| waited.push(ms),
        );
        assert_eq!(r.unwrap(), 7);
        assert_eq!((tries, relieved), (3, 2));
        assert_eq!(waited, [10, 50]);
    }

    #[test]
    fn out_of_memory_is_tried_again_five_times_at_most() {
        let (mut tries, mut relieved, mut waited) = (0, 0, 0);
        let r: windows::core::Result<()> = again_on_oom_with(
            || {
                tries += 1;
                Err(refused(0x8007_000E))
            },
            || relieved += 1,
            |ms| waited += ms,
        );
        assert_eq!(r.unwrap_err().code(), OOM);
        assert_eq!((tries, relieved, waited), (6, 5, 1_760));
    }

    #[test]
    fn a_later_other_refusal_ends_the_tries() {
        let mut tries = 0;
        let r: windows::core::Result<()> = again_on_oom_with(
            || {
                tries += 1;
                Err(refused(if tries == 1 { 0x8007_000E } else { 0x887A_0005 }))
            },
            || {},
            |_| {},
        );
        assert_eq!(r.unwrap_err().code().0 as u32, 0x887A_0005);
        assert_eq!(tries, 2);
    }
}
