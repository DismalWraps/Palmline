//! The mod host's first step in the title (`PALMLINE_MOD_TICK`, a
//! developer switch, off by default): after each in-game tick, script
//! commands called directly, to learn whether that place and thread are
//! safe for the mod host before anything is built on them.
//!
//! - `PALMLINE_MOD_TICK=1` calls four commands that only read (the clock's
//!   hour and minute, the player's ped, its position) and logs them with
//!   the thread's id once a second, with how far the player moved since the
//!   line before, the F1 menu's pause (`super::menu_pause`) and whether F1
//!   or F2 is open: while F1 pauses, the clock and the position stand still.
//! - `PALMLINE_MOD_TICK=write` does the same and once, in the first second
//!   with a player, also sets the game's clock twelve hours on, so the
//!   change shows on screen (day turns to night or night to day).
//!
//! The commands' handlers come from `palmline_game::commands` and are
//! checked against the image's bytes at the start ([`verified`], which the
//! mod host takes its commands from too); if one differs, nothing is called
//! and one line says so.
//!
//! [`after_tick`] is also where the mod host ticks (`crate::modrun`).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use palmline_game::commands as c;
use palmline_modhost::command;

/// The checked handlers' addresses, set once before the title runs.
struct Spike {
    minutes: usize,
    ped: usize,
    coords: usize,
    hours: usize,
    set_clock: Option<usize>,
    start: Instant,
}

static SPIKE: OnceLock<Spike> = OnceLock::new();
/// Milliseconds since [`Spike::start`] of the last line.
static LAST_LINE: AtomicU64 = AtomicU64::new(0);
/// The thread of the first tick, to say when another one comes through.
static FIRST_THREAD: AtomicU32 = AtomicU32::new(0);
static CLOCK_SET: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU64 = AtomicU64::new(0);

/// What `PALMLINE_MOD_TICK`'s value asks for: `None` off, `Some(false)`
/// reading only, `Some(true)` with the clock write.
fn asked(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" | "read" => Some(false),
        "write" => Some(true),
        _ => None,
    }
}

/// A script command checked against the running image.
#[derive(Debug, Clone, Copy)]
pub struct Verified {
    pub name: &'static str,
    pub hash: u64,
    /// The handler's address in the mapped image.
    pub address: usize,
}

/// The script commands of the build at `base` (`size` bytes mapped), each
/// checked against the image's bytes, all or none: the first call checks,
/// later ones get the same answer. An error says why there are none. Call
/// before the title runs. A menu loaded beside it may already have hooked a
/// handler's entry (`commands::verify` accepts such a jump).
pub fn verified(blake3_hex: &str, base: usize, size: usize) -> &'static Result<Vec<Verified>, String> {
    static DONE: OnceLock<Result<Vec<Verified>, String>> = OnceLock::new();
    DONE.get_or_init(|| {
        let table = c::commands(blake3_hex).ok_or_else(|| "no command table for this build".to_owned())?;
        // SAFETY: the image is mapped at `base` for `size` bytes, readable, and
        // no title code runs yet that could change it.
        let read = |rva: usize, len: usize| -> Option<&'static [u8]> {
            (rva.checked_add(len)? <= size).then(|| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, len) })
        };
        c::verify(table.list, read).map_err(|e| e.to_string())?;
        Ok(table.list.iter().map(|x| Verified { name: x.name, hash: x.hash, address: base + x.handler }).collect())
    })
}

/// The commands of the native catalog (`palmline_game::native_catalog`) that
/// the image at `base` proves one by one: each handler at the catalog's place
/// must carry its own hash (`movabs rcx, <hash>`) within its first bytes,
/// or it is left out. Only for the build the catalog was read from; `(the
/// proven commands as hash and address, how many were left out)`. The first
/// call checks, later ones get the same answer. Call before the title runs.
pub fn catalog_proven(blake3_hex: &str, base: usize, size: usize) -> &'static (Vec<(u64, usize)>, usize) {
    static DONE: OnceLock<(Vec<(u64, usize)>, usize)> = OnceLock::new();
    DONE.get_or_init(|| {
        let Some(build) = palmline_game::KNOWN_BUILDS.first() else { return (Vec::new(), 0) };
        if !build.blake3.eq_ignore_ascii_case(blake3_hex) {
            return (Vec::new(), 0);
        }
        // SAFETY: as in `verified`: the image is mapped at `base` for `size`
        // bytes, readable, and no title code runs yet that could change it.
        let read = |rva: usize, len: usize| -> Option<&'static [u8]> {
            (rva.checked_add(len)? <= size).then(|| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, len) })
        };
        let mut proven = Vec::new();
        let mut left_out = 0;
        for n in palmline_game::native_catalog::catalog() {
            match palmline_game::native_catalog::checked_handler(n.hash, &read) {
                Ok(rva) => proven.push((n.hash, base + rva)),
                Err(_) => left_out += 1,
            }
        }
        (proven, left_out)
    })
}

/// With `PALMLINE_MOD_TICK` set: checks the commands of the build at `base`
/// (`size` bytes mapped) and arms the calls after each in-game tick. Call
/// before the title runs, after `reflex` placed the tick's hook.
pub fn mod_tick(blake3_hex: &str, base: usize, size: usize) {
    let Some(write) = asked(std::env::var("PALMLINE_MOD_TICK").ok().as_deref()) else { return };
    let list = match verified(blake3_hex, base, size) {
        Ok(list) => list,
        Err(e) => {
            tracing::warn!("mod tick (PALMLINE_MOD_TICK): {e}: no command is called");
            return;
        }
    };
    let at = |hash: u64| list.iter().find(|x| x.hash == hash).map(|x| x.address);
    let (Some(minutes), Some(ped), Some(coords), Some(hours), Some(set)) =
        (at(c::GET_CLOCK_MINUTES), at(c::PLAYER_PED_ID), at(c::GET_ENTITY_COORDS), at(c::GET_CLOCK_HOURS), at(c::SET_CLOCK_TIME))
    else {
        tracing::warn!("mod tick (PALMLINE_MOD_TICK): the table lacks a command: no command is called");
        return;
    };
    let spike = Spike { minutes, ped, coords, hours, set_clock: write.then_some(set), start: Instant::now() };
    if SPIKE.set(spike).is_ok() {
        tracing::info!(
            "mod tick (PALMLINE_MOD_TICK={}): {} commands checked; after each in-game tick, a line a second{}",
            if write { "write" } else { "1" },
            list.len(),
            if write { ", and the clock set 12 hours on once" } else { "" }
        );
    }
}

#[cfg(windows)]
fn thread_id() -> u32 {
    // SAFETY: no arguments, no state.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

#[cfg(not(windows))]
fn thread_id() -> u32 {
    0
}

/// After the title's in-game tick returned, on its update thread: the mod
/// host's tick, the trainer's queued actions and its probe
/// (`crate::trainer`), multiplayer (`crate::mp`), the F1 menu's pause
/// (`super::menu_pause`), the car radio's reading of the game
/// (`crate::radio`), the messages waiting for the game's notice
/// (`crate::phone`), then the developer switch's calls.
pub(super) fn after_tick() {
    crate::modrun::tick();
    crate::trainer::tick();
    crate::mp::tick();
    super::menu_pause::after_tick();
    crate::radio::tick();
    crate::achievements::tick();
    crate::phone::tick();
    spike();
}

/// Whether `PALMLINE_MOD_TICK` armed its line a second: the investigation's
/// lines (the F1 pause's) then come at info level.
pub(super) fn investigating() -> bool {
    SPIKE.get().is_some()
}

/// The player's position at the last line, to say how far it moved since.
static LAST_POSITION: std::sync::Mutex<Option<[f32; 3]>> = std::sync::Mutex::new(None);

/// How far the player moved since the last line, in metres, and the
/// position kept for the next line; `None` at the first.
fn moved_since_last(now: [f32; 3]) -> Option<f32> {
    let mut last = LAST_POSITION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = last.replace(now)?;
    Some(distance(before, now))
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(&b).map(|(p, q)| (p - q) * (p - q)).sum::<f32>().sqrt()
}

fn spike() {
    let Some(s) = SPIKE.get() else { return };
    TICKS.fetch_add(1, Ordering::Relaxed);
    let now = s.start.elapsed().as_millis() as u64;
    let last = LAST_LINE.load(Ordering::Relaxed);
    if last != 0 && now < last + 1000 {
        return;
    }
    LAST_LINE.store(now.max(1), Ordering::Relaxed);
    let thread = thread_id();
    let first = match FIRST_THREAD.compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => thread,
        Err(first) => first,
    };
    // SAFETY: handlers checked against this image at the start, called with
    // the arguments they take, on the title's update thread after its tick.
    let (minute, ped, hour) = unsafe {
        let minute = command::call(s.minutes, &[], 1).map(|r| r[0] as u32 as i32);
        let ped = command::call(s.ped, &[], 2).map(|r| [r[0], r[1]]);
        let hour = command::call(s.hours, &[], 1).map(|r| r[0] as u32 as i32);
        (minute, ped, hour)
    };
    let (Ok(minute), Ok(ped), Ok(hour)) = (minute, ped, hour) else { return };
    let position = (ped != [0, 0]).then(|| {
        // SAFETY: as above; the ped's handle in two slots, then the flag (false).
        unsafe { command::call(s.coords, &[ped[0], ped[1], 0], 2) }.map(|r| command::vec3(&r[..2]))
    });
    let other = if thread == first { "" } else { " (not the first tick's thread)" };
    // The F1 menu's pause and the F2 menu, so that a run can see the world
    // stand still (or not) while either is open.
    let menus = format!(
        "{}, F1 {}, F2 {}",
        super::menu_pause::state(),
        if palmline_hle::settings::is_open() { "open" } else { "closed" },
        if palmline_hle::modules::gameinput::modkeys::menu_open() { "open" } else { "closed" }
    );
    match position {
        Some(Ok([x, y, z])) => tracing::info!(
            "mod tick: thread {thread}{other}, tick {}, clock {hour:02}:{minute:02}, player ped {:016x}:{:016x} at {x:.2}, {y:.2}, \
             {z:.2}, moved {} since the last line; {menus}",
            TICKS.load(Ordering::Relaxed),
            ped[0],
            ped[1],
            moved_since_last([x, y, z]).map_or_else(|| "-".to_owned(), |d| format!("{d:.2} m"))
        ),
        _ => tracing::info!(
            "mod tick: thread {thread}{other}, tick {}, clock {hour:02}:{minute:02}, no player ped; {menus}",
            TICKS.load(Ordering::Relaxed)
        ),
    }
    if let (Some(set), Some(Ok(_))) = (s.set_clock, position)
        && !CLOCK_SET.swap(true, Ordering::Relaxed)
    {
        let to = (hour + 12).rem_euclid(24);
        // SAFETY: as above; hour, minute, second, and the event flag (false).
        let done = unsafe { command::call(set, &[command::int(to), 0, 0, 0], 0) };
        // SAFETY: as above.
        let now = unsafe { command::call(s.hours, &[], 1) }.map(|r| r[0] as u32 as i32);
        match (done, now) {
            (Ok(_), Ok(now)) => tracing::info!("mod tick: clock set from {hour}:xx to {to}:00:00; the clock now says hour {now}"),
            _ => tracing::warn!("mod tick: the clock was not set"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{asked, distance};

    #[test]
    fn the_distance_moved_is_in_metres() {
        assert_eq!(distance([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]), 0.0);
        assert_eq!(distance([0.0, 0.0, 0.0], [3.0, 4.0, 0.0]), 5.0);
    }

    #[test]
    fn the_switch_reads_off_read_and_write() {
        assert_eq!(asked(None), None);
        assert_eq!(asked(Some("0")), None);
        assert_eq!(asked(Some("")), None);
        assert_eq!(asked(Some("1")), Some(false));
        assert_eq!(asked(Some(" On ")), Some(false));
        assert_eq!(asked(Some("write")), Some(true));
        assert_eq!(asked(Some("WRITE")), Some(true));
    }
}
