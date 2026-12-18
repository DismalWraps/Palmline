//! What of our memory is really on the card, with `PALMLINE_CARD_ROOM=1`.
//!
//! `IDXGIAdapter3::QueryVideoMemoryInfo` gives a budget and a use that can
//! both be too high: on an 8 GB card with a desktop of 1 GB, the budget read
//! 6.7-6.8 GB, yet heaps past 5.9-6.1 GB were put in the PC's memory and
//! read at 13 GB/s in place of 340, while `CurrentUsage` went on counting
//! them as the card's. The system's "GPU Process Memory" counters tell the
//! two apart, so on a small discrete card a thread reads them once a second,
//! and where less is on the card than is counted there, what is on it is the
//! budget (`crate::cardmem`'s look). The system brings memory back by itself
//! within some 20 seconds once there is room.
//!
//! Only on Windows, which has those counters; elsewhere (and under Wine,
//! where they are missing) the system's budget stands.
// The look and its figures are the Windows thread's; the tests run them anywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Less than this missing from the card is the two counts' own difference.
const SPILL_LEAST: u64 = 128 << 20;
/// What the found room grows by a look while all we hold is on the card and
/// comes near it: other programs may have given memory back.
const GROW: u64 = 32 << 20;
/// How near the room the use has to come for that.
const NEAR: u64 = 64 << 20;

/// The room found on the card in bytes; 0: the system's budget stands.
static ROOM: AtomicU64 = AtomicU64::new(0);

/// The room found on the card, where that is less than the system's budget.
pub(crate) fn room() -> Option<u64> {
    Some(ROOM.load(Relaxed)).filter(|&r| r != 0)
}

/// Whether a card of `size` bytes with `taken` of them in use by all programs
/// is full. Memory also waits off a card with room, for the next submission;
/// that is no spill. (The system stopped at 7.17 of 7.96 GB there.)
fn full(taken: u64, size: u64) -> bool {
    taken >= size / 100 * 84
}

/// One look: the room from here on (`None`: the system's budget). `missing`
/// is what is counted as the card's but is not on it, `resident` what is.
fn step(room: Option<u64>, system: u64, used: u64, missing: u64, resident: u64) -> Option<u64> {
    // The system empties the card of a game in the background: never go by
    // less than three quarters of what it offers.
    let least = system / 4 * 3;
    let next = if missing >= SPILL_LEAST {
        resident.max(least)
    } else {
        let room = room?;
        if used.saturating_add(NEAR) >= room { room.saturating_add(GROW).max(resident) } else { room }
    };
    (next < system).then_some(next)
}

/// Whether `PALMLINE_CARD_ROOM=1` asks for the look. Off unless set.
fn asked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::on("PALMLINE_CARD_ROOM"))
}

/// Starts the thread, once, where `PALMLINE_CARD_ROOM=1` asks for it.
pub(crate) fn start() {
    if !asked() {
        return;
    }
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = std::thread::Builder::new().name("palmline-card-room".into()).spawn(watch);
        });
    }
}

#[cfg(windows)]
fn watch() {
    let Some(host) = crate::host::host_if_initialized() else { return };
    let size = host.adapter_memory();
    if host.is_uma() || crate::host::on_wine() {
        tracing::info!("card room: not on a card whose memory is the system's or under Wine; going by the budget");
        return;
    }
    let pid = std::process::id();
    let open = || {
        // By process and by card; each name begins with the one it is of.
        let ours = Counter::open(&format!("\\GPU Process Memory(pid_{pid}_*)\\Local Usage"))?;
        Some((ours, Counter::open("\\GPU Adapter Memory(*)\\Dedicated Usage")?))
    };
    let Some((ours, card)) = open() else {
        tracing::info!("card room: the system has no GPU memory counters here; going by its budget alone");
        return;
    };
    tracing::info!("card room: the budget follows what the card really holds of ours (PALMLINE_CARD_ROOM=1)");
    let (mut room, mut last, mut said) = (None, None::<u64>, None::<std::time::Instant>);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let Some([system, used, ..]) = host.video_memory() else { continue };
        if system == 0 {
            continue;
        }
        if !crate::cardmem::small_card_of(size, false, system) {
            ROOM.store(0, Relaxed);
            return;
        }
        // No answer, or none of ours yet: keep what was found.
        let Some(now) = ours.read().filter(|&b| b != 0) else { continue };
        let Some(taken) = card.read() else { continue };
        let Some(before) = last.replace(now) else { continue };
        // New memory is counted a moment before it is on the card.
        let resident = now.max(before);
        let missing = if full(taken, size) { used.saturating_sub(resident) } else { 0 };
        let next = step(room, system, used, missing, resident);
        if next.is_some() != room.is_some() && said.is_none_or(|at| at.elapsed().as_secs() >= 30) {
            said = Some(std::time::Instant::now());
            tracing::info!(
                counted_mb = used >> 20,
                on_card_mb = resident >> 20,
                off_card_mb = missing >> 20,
                system_budget_mb = system >> 20,
                room_mb = next.map(|r| r >> 20),
                "card room: what the card really holds of ours changed the budget gone by"
            );
        }
        room = next;
        ROOM.store(room.unwrap_or(0), Relaxed);
    }
}

/// One of the system's performance counters, the largest of its instances:
/// one an adapter, and the game's card holds by far the most.
#[cfg(windows)]
struct Counter {
    query: windows_sys::Win32::System::Performance::PDH_HQUERY,
    counter: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
}

#[cfg(windows)]
impl Counter {
    fn open(path: &str) -> Option<Counter> {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCloseQuery, PdhOpenQueryW};
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut c = Counter { query: std::ptr::null_mut(), counter: std::ptr::null_mut() };
        // SAFETY: a terminated path and two handles of ours to fill.
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut c.query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(c.query, path.as_ptr(), 0, &mut c.counter) != 0 {
                PdhCloseQuery(c.query);
                return None;
            }
        }
        Some(c)
    }

    fn read(&self) -> Option<u64> {
        use windows_sys::Win32::System::Performance::{
            PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LARGE, PDH_MORE_DATA, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        };
        let (mut bytes, mut count) = (0u32, 0u32);
        // SAFETY: live handles; the first call asks for the size, the second
        // fills a buffer of that size, aligned for the items it begins with.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let asked =
                PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_LARGE, &mut bytes, &mut count, std::ptr::null_mut());
            if asked != PDH_MORE_DATA {
                return None;
            }
            let each = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::with_capacity((bytes as usize).div_ceil(each));
            let at = items.as_mut_ptr();
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_LARGE, &mut bytes, &mut count, at) != 0 {
                return None;
            }
            (0..count as usize).map(|i| (*at.add(i)).FmtValue.Anonymous.largeValue.max(0) as u64).max()
        }
    }
}

#[cfg(windows)]
impl Drop for Counter {
    fn drop(&mut self) {
        // SAFETY: a query of ours, closed once.
        unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn goes_by_what_is_on_the_card() {
        let system = 6800 * MB;
        // All of it on the card: the system's budget.
        assert_eq!(step(None, system, 5600 * MB, 0, 5610 * MB), None);
        assert_eq!(step(None, system, 5600 * MB, 100 * MB, 5500 * MB), None);
        // 800 MB of it elsewhere, though "under budget".
        let room = step(None, system, 6700 * MB, 800 * MB, 5900 * MB);
        assert_eq!(room, Some(5900 * MB));
        // Held while the use is well under it, raised while the use fits near it.
        assert_eq!(step(room, system, 5000 * MB, 0, 5000 * MB), room);
        assert_eq!(step(room, system, 5880 * MB, 0, 5880 * MB), Some(5932 * MB));
        assert_eq!(step(room, system, 6300 * MB, 0, 6300 * MB), Some(6300 * MB));
        // Back to the system's budget once that fits.
        assert_eq!(step(Some(system - MB), system, system, 0, system), None);
    }

    #[test]
    fn a_card_with_room_has_no_spill() {
        assert!(full(7166 * MB, 7957 * MB));
        assert!(!full(4000 * MB, 7957 * MB));
    }

    #[test]
    fn a_game_in_the_background_keeps_a_floor() {
        assert_eq!(step(None, 6800 * MB, 6000 * MB, 5900 * MB, 100 * MB), Some(5100 * MB));
    }

    #[test]
    fn with_the_switch_unset_no_room_is_found() {
        // The thread only runs with PALMLINE_CARD_ROOM=1: nothing set it here.
        if std::env::var_os("PALMLINE_CARD_ROOM").is_none() {
            start();
            assert_eq!(room(), None);
        }
    }
}
