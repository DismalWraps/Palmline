//! The pipelines the title does not need before it takes its input, made
//! after it by a few workers at low priority while the player plays.
//!
//! The menu's hold ([`super::hold`]) waits only for what is needed now:
//! every compute pipeline (the title creates each before its world, and a
//! dispatch dropped loses what later passes read), what a title thread asks
//! for, and the title's creations once its world runs. Every graphics
//! pipeline listed or created before then goes to the background queue
//! ([`super::workers::BACKGROUND`]) instead: those an earlier run drew or
//! played with, the program's own lists and the quad mask variants first
//! ([`kept_first`]), then the rest. Kept on the old full hold, a first start
//! waited for some 93,000 pipelines (three and a half minutes on 32
//! threads), a warm one for 6,000 made from their blobs (62 thread-seconds),
//! for pipelines most of which nothing draws with in a session.
//!
//! The background's workers ([`workers_for`]) start once the title has its
//! input, below normal priority, their reads of the blobs at low I/O
//! priority; the memory floor pauses them as it does the others. (At the
//! lowest and at background I/O priority they all but stopped once the
//! world streamed: 400 a minute against 60,000 in the minute before.)
//! Each pipeline they make leaves its blob on disk and is released unless it
//! is kept resident (`super::residency`), as the hold's are. A draw that asks
//! for one still queued here takes it from the queue and makes it on its own
//! thread at once (`super::claims::claim`); the queue never holds a draw.
//! The render phases' build, where the title stands on its loading screen,
//! moves what is left of the first lane to the queue it waits for
//! ([`super::workers::promote_kept`]), so the world begins with what its
//! first frames draw resident, as before.
//!
//! The background keeps what it makes resident as long as the memory lets
//! it ([`may_keep`]): the lower of the free memory and the commit headroom
//! over [`KEEP_FLOOR`], and the drawn pipelines' guard not tripped. In its
//! lanes' order that fills the resident set with the drawn pipelines, the
//! played ones and the quad mask variants first, then the rest, so that a
//! few minutes into a session no draw makes a pipeline from its blob on its
//! own thread (541 such waits in a tester's 28 minutes, 3 s in all, up to
//! 470 ms in one 5 s window, when only the drawn ones were kept). Kept all,
//! the 86,358 graphics pipelines of one start cost 4.7 GB of the process's
//! private memory on an RTX 5090 (29.0 GB at its peak against 24.2 GB), some
//! 55 KB each; another card's driver may keep more, so what one costs is
//! measured as they are kept ([`tick`] says it in the log), not assumed.
//! `PALMLINE_PIPELINE_BACKGROUND_KEEP=0` releases them as the hold's are,
//! their blobs on disk.
//!
//! A cold start ([`cold`]: no blobs, or blobs the driver refuses, so the
//! driver compiles nearly every pipeline anew) differs from that in what the
//! world waits for. With the driver's caches empty a pipeline is a compile of
//! seconds, not a creation from its blob in milliseconds (RTX 5090, one cold
//! start: the 2,690 compute pipelines of the menu's hold took 7,700
//! thread-seconds in the driver, 2.9 s each, with 12 to 13 of 16 processors
//! busy). What the background had not made by then a draw in the world
//! compiled on the title's thread: 198 compiles in play, 64 s in the
//! driver, frames up to 5.6 s, and the background stayed back for most of
//! the first minutes, as a title thread made one every few seconds. So on a
//! cold start the world waits for everything the title created before it
//! ([`promote_all`](super::workers::promote_all)): the title's creations in
//! its world's load go to the queue the render phases wait for, kept
//! resident ([`cold_world_load`]), and what the hold left in the background
//! moves there as the hold ends ([`start`]), and again when the render
//! phases are built. The menu still waits only for what it needs now; from
//! its input on every worker makes the menu's graphics pipelines (below
//! normal priority, the menu as light as at the hold), then the world's.
//! The workers the hold has past the steady count stay until the world
//! begins ([`super::workers::leaves`]). A warm start is unchanged.
//!
//! `PALMLINE_PIPELINE_BACKGROUND`: on unless `0`, `off`, `false` or `no`
//! (the old full hold); a number from 2 to 16 is the background's workers.
//! Off in a preload run, which makes everything before it leaves.
//! `PALMLINE_PIPELINE_COLD`: unset or `auto` tells a cold start by itself
//! ([`compiled_mostly`]); `1` treats every start as cold, `0` none.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::Pending;
use super::hold::preload_asked;
use super::residency::keep_drawn_pipeline;

/// `PALMLINE_PIPELINE_BACKGROUND`'s value: off (`None`), or on with the
/// workers it asks for (`Some(None)`: [`workers_for`]).
pub(super) fn parse_background(value: Option<&str>) -> Option<Option<usize>> {
    let v = value.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
    match v.as_str() {
        "0" | "off" | "false" | "no" => None,
        _ => Some(v.parse::<usize>().ok().filter(|&n| n > 1).map(|n| n.min(16))),
    }
}

/// [`parse_background`] of the variable, off in a preload run.
fn setting() -> Option<Option<usize>> {
    static SETTING: OnceLock<Option<Option<usize>>> = OnceLock::new();
    *SETTING.get_or_init(|| {
        let preload = preload_asked(std::env::var("PALMLINE_PRELOAD").ok().as_deref());
        let setting = if preload {
            None
        } else {
            parse_background(std::env::var("PALMLINE_PIPELINE_BACKGROUND").ok().as_deref())
        };
        tracing::info!(
            on = setting.is_some(),
            "pipelines: the hold waits only for what the title needs now, the rest is made in the background \
             once it has its input (PALMLINE_PIPELINE_BACKGROUND=0: the full hold)"
        );
        setting
    })
}

/// Whether pipelines not needed now go to the background.
pub(super) fn on() -> bool {
    setting().is_some()
}

/// `PALMLINE_PIPELINE_COLD`'s value: `Some(true)` for `1`, `on`, `true` or
/// `yes`, `Some(false)` for `0`, `off`, `false` or `no`; `None` (told by
/// the start itself) for anything else, `auto` and unset among them.
pub(super) fn parse_cold(value: Option<&str>) -> Option<bool> {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => Some(true),
        Some("0" | "off" | "false" | "no") => Some(false),
        _ => None,
    }
}

/// Pipelines the driver compiled before a start counts as cold: a warm
/// start compiles a handful (those its list lacks), a cold one thousands.
pub(super) const COLD_FROM: u64 = 256;

/// Whether a start whose hold compiled `compiled` pipelines anew and took
/// `from_disk` from their blobs (created from them, or passed over with them
/// on disk) is cold: at least [`COLD_FROM`] compiled, and more than came
/// from blobs. Measured: a cold start 2,571 compiled and 119 from blobs, a
/// warm one 6,092 created from blobs, 82,948 passed over and none compiled,
/// a start after a new program 6,000 from blobs (the old manifest).
pub(super) fn compiled_mostly(compiled: u64, from_disk: u64) -> bool {
    compiled >= COLD_FROM && compiled > from_disk
}

/// Whether this start is cold, decided once when the hold ends ([`decide_cold`]).
static COLD: OnceLock<bool> = OnceLock::new();

/// Decides whether this start is cold ([`compiled_mostly`], or
/// `PALMLINE_PIPELINE_COLD`) from what its hold made, and says so. Called
/// as the hold ends, before the title has its input, so that the world's
/// load is decided with it.
pub(super) fn decide_cold() {
    if !on() || COLD.get().is_some() {
        return;
    }
    use crate::pipeline::blobs::{LOADED, MADE, PASSED_OVER};
    let compiled = MADE.load(Ordering::Relaxed);
    let from_disk = LOADED.load(Ordering::Relaxed) + PASSED_OVER.load(Ordering::Relaxed);
    let asked = parse_cold(std::env::var("PALMLINE_PIPELINE_COLD").ok().as_deref());
    let cold = asked.unwrap_or_else(|| compiled_mostly(compiled, from_disk));
    let _ = COLD.set(cold);
    if cold {
        tracing::info!(
            compiled,
            from_disk,
            asked = ?asked,
            "pipelines: a cold start (the driver compiles them anew): the world waits for every pipeline the title \
             created before it, its world's load kept resident; every worker makes them from the menu on \
             (PALMLINE_PIPELINE_COLD=0: as a warm start)"
        );
    } else {
        tracing::info!(compiled, from_disk, asked = ?asked, "pipelines: a warm start (most come from their blobs)");
    }
}

/// Whether this start is cold ([`decide_cold`]; false until the hold ends).
pub(super) fn cold() -> bool {
    COLD.get().copied().unwrap_or(false)
}

/// Whether a creation of the title is kept for its world on a cold start:
/// a graphics pipeline (`computes` false) created in the world's load (the
/// render phases' detour placed, `hooked`, the hold over and the phases not
/// built yet). Made before the world begins and kept, as a draw of the
/// world's first minutes would otherwise compile it (`super::Pending::world`).
pub(super) fn cold_world_load(cold: bool, computes: bool, hooked: bool, holding: bool, phases_done: bool) -> bool {
    cold && !computes && hooked && !holding && !phases_done
}

/// The background's workers by default: a quarter of the logical
/// processors, 1 to 4.
pub(super) fn workers_for(logical: usize) -> usize {
    (logical / 4).clamp(1, 4)
}

/// The lane a pipeline queued with nothing asking for it goes to: the
/// background ([`super::workers::BACKGROUND`]) for a graphics pipeline queued
/// before the world runs (`before_play`, listed or created at the menu or
/// in the world's load) with the background on, unless it is kept for the
/// world's load (`world`); the queue the hold waits for (`QUEUED`) for the
/// rest.
pub(super) fn lane(on: bool, computes: bool, world: bool, before_play: bool) -> u8 {
    if on && !computes && !world && before_play {
        super::workers::BACKGROUND
    } else {
        super::workers::QUEUED
    }
}

/// Whether a pipeline goes to the background's first lane: one kept
/// resident because a draw of an earlier run (or the program's own lists)
/// had it, a played one, or a quad mask variant.
pub(super) fn kept_first(p: &Pending) -> bool {
    p.base.is_some() || p.played.load(Ordering::Relaxed) || keep_drawn_pipeline(&p.key)
}

/// `PALMLINE_PIPELINE_BACKGROUND_KEEP`: on unless `0`, `off`, `false` or `no`.
pub(super) fn parse_keep(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn keep_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_keep(std::env::var("PALMLINE_PIPELINE_BACKGROUND_KEEP").ok().as_deref()))
}

/// The memory (the lower of the free memory and the commit headroom) the
/// background leaves when it keeps pipelines resident.
pub(super) const KEEP_FLOOR: u64 = 8 << 30;

/// Whether the background keeps the next one it makes: asked for (`on`),
/// the memory `left` known and over [`KEEP_FLOOR`], the drawn pipelines'
/// guard on the commit headroom not tripped (`commit_low`), and the card
/// not short of room (`card_low`, [`card_low`]).
pub(super) fn may_keep(on: bool, left: Option<u64>, commit_low: bool, card_low: bool) -> bool {
    on && !commit_low && !card_low && left.is_some_and(|left| left > KEEP_FLOOR)
}

/// The card's room under its target (`crate::cardmem::headroom`) below which
/// the background keeps no more pipelines resident: a kept pipeline's code
/// lies in the card's memory outside the layer's pools (`residency`), some
/// 55 to 95 KB each, so tens of thousands of them fill a card whose budget
/// is already reached (seen on an Arc B580 under Linux, where the budget
/// fell from 9.5 to 7.3 GB while the kept count grew). Default 1 GiB;
/// `PALMLINE_PIPELINE_KEEP_CARD_MB=<MB>` sets it, `0` turns the check off.
pub(super) const KEEP_CARD_FLOOR_MB: u64 = 1024;

/// `PALMLINE_PIPELINE_KEEP_CARD_MB`: a number of MB (`0`: no check); unset
/// or not a number: [`KEEP_CARD_FLOOR_MB`].
pub(super) fn parse_card_floor(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(KEEP_CARD_FLOOR_MB) << 20
}

fn card_floor() -> u64 {
    static FLOOR: OnceLock<u64> = OnceLock::new();
    *FLOOR.get_or_init(|| parse_card_floor(std::env::var("PALMLINE_PIPELINE_KEEP_CARD_MB").ok().as_deref()))
}

/// Whether the card's room under its target is known and below `floor` (a
/// `floor` of 0: never). Unknown room (no figures from the system) is no
/// sign of a full card, as for the layer's other users of it.
pub(super) fn card_short(floor: u64, headroom: Option<u64>) -> bool {
    floor != 0 && headroom.is_some_and(|h| h < floor)
}

fn card_low() -> bool {
    let floor = card_floor();
    floor != 0 && card_short(floor, crate::cardmem::headroom())
}

thread_local! {
    /// The pipeline this background worker makes now is kept resident
    /// ([`keep_next`], `Pending::make`).
    static KEEPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the pipeline made on this thread now is kept for the background.
pub(super) fn keeps_here() -> bool {
    KEEPS.with(std::cell::Cell::get)
}

/// Decides, on a background worker, whether the graphics pipeline it makes
/// next is kept resident ([`may_keep`]), with the memory `left`.
pub(super) fn keep_next(computes: bool, left: Option<u64>) {
    let card = !computes && keep_on() && card_low();
    let keep = !computes
        && may_keep(keep_on(), left, super::residency::DRAWN_COMMIT_LOW.load(Ordering::Relaxed), card);
    if card {
        if !STOPPED_FOR_CARD.swap(true, Ordering::Relaxed) {
            tracing::info!(
                kept = KEPT.load(Ordering::Relaxed),
                floor_mb = card_floor() >> 20,
                "pipelines: the background keeps no more resident while the card's memory is short of room \
                 (PALMLINE_PIPELINE_KEEP_CARD_MB; those made meanwhile are released to their blobs)"
            );
        }
    } else if !keep && !computes && keep_on() && !STOPPED_KEEPING.swap(true, Ordering::Relaxed) {
        tracing::info!(
            kept = KEPT.load(Ordering::Relaxed),
            left_mb = left.map(|l| l >> 20),
            floor_mb = KEEP_FLOOR >> 20,
            "pipelines: the background keeps no more resident, the memory left is at its floor (those made are released to their blobs)"
        );
    }
    KEEPS.with(|k| k.set(keep));
}

/// The background stopped keeping pipelines for memory once (said once).
static STOPPED_KEEPING: AtomicBool = AtomicBool::new(false);

/// The background passed over keeping pipelines for the card's room once
/// (said once; it keeps again when the card has room).
static STOPPED_FOR_CARD: AtomicBool = AtomicBool::new(false);

/// Graphics pipelines the background made and kept resident.
pub(super) static KEPT: AtomicU64 = AtomicU64::new(0);

/// The process's private bytes when the background began, for what a
/// kept pipeline costs ([`bytes_each`]).
static PRIVATE_AT_START: AtomicU64 = AtomicU64::new(0);

/// What one pipeline the background kept costs the process, in bytes: the
/// growth of its private memory since the background began over those kept
/// (the title's own growth meanwhile counted in, so it errs high).
fn bytes_each() -> Option<u64> {
    let kept = KEPT.load(Ordering::Relaxed);
    // None too where the process has not grown since the background began:
    // after a first start's hold the driver's compilers gave back more than
    // the kept pipelines took (0 KB each, room for 43 billion, one cold run).
    let grown = crate::host::private_bytes().saturating_sub(PRIVATE_AT_START.load(Ordering::Relaxed));
    (kept >= 256 && grown > 0).then(|| grown / kept).filter(|&each| each > 0)
}

/// Pipelines in the background's queue now, those made there, and those
/// moved from it to the queue the title waits for.
pub(super) static WAITING: AtomicU64 = AtomicU64::new(0);
pub(super) static FINISHED: AtomicU64 = AtomicU64::new(0);
pub(super) static MOVED: AtomicU64 = AtomicU64::new(0);

/// One was queued in the background.
pub(super) fn queued_one() {
    WAITING.fetch_add(1, Ordering::Relaxed);
}

/// One left the background's queue for the queue the title waits for.
pub(super) fn left_one() {
    WAITING.fetch_sub(1, Ordering::Relaxed);
    MOVED.fetch_add(1, Ordering::Relaxed);
}

/// A background worker made one.
pub(super) fn finished_one() {
    FINISHED.fetch_add(1, Ordering::Relaxed);
    WAITING.fetch_sub(1, Ordering::Relaxed);
}

/// A background worker made `p`: counted as kept if it is resident now.
pub(super) fn made(p: &Pending) {
    if keeps_here() && p.made.get().is_some_and(Option::is_some) {
        KEPT.fetch_add(1, Ordering::Relaxed);
    }
    KEEPS.with(|k| k.set(false));
}

/// Those in the background's queue now.
pub(super) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// Made in the background, and of how many (made and still queued).
fn progress() -> (u64, u64) {
    let finished = FINISHED.load(Ordering::Relaxed);
    (finished, finished + WAITING.load(Ordering::Relaxed))
}

/// When the background's workers started; whether its end was said.
static STARTED: OnceLock<Instant> = OnceLock::new();
static SAID_DONE: AtomicBool = AtomicBool::new(false);

/// The title has its input: the background's workers start, once.
pub(super) fn start() {
    let Some(asked) = setting() else { return };
    if STARTED.get().is_some() {
        return;
    }
    let _ = STARTED.set(Instant::now());
    PRIVATE_AT_START.store(crate::host::private_bytes(), Ordering::Relaxed);
    // A cold start: what the hold left goes to the queue the render phases
    // wait for at once, made by every worker while the title shows its menu
    // (as light as at the hold), not by the background's few at low priority
    // until the start is pressed.
    if cold() {
        let moved = super::workers::promote_all();
        tracing::info!(
            moved,
            "pipelines: a cold start; what the menu's hold left is made from now on by every worker, and the world \
             waits for it"
        );
    }
    // The first lane by how recently a draw had each (the PC's drawn list,
    // most recent first, then the program's own), those with a mesh shader
    // first where equal.
    let ranks = crate::pipeline::created::drawn_ranks();
    super::workers::QUEUE.lock().unwrap_or_else(|e| e.into_inner()).order_background_kept(|p| {
        (ranks.get(&p.key).copied().unwrap_or(usize::MAX), !super::contention::has_mesh(p))
    });
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers = asked.unwrap_or_else(|| workers_for(logical));
    let mut started = 0;
    for _ in 0..workers {
        started += usize::from(super::workers::spawn_background_worker());
    }
    tracing::info!(
        workers = started,
        logical,
        queued = WAITING.load(Ordering::Relaxed),
        keep = keep_on(),
        "pipelines: the title has its input; the rest of them are made in the background, below the title's threads, \
         and kept resident while the memory lets (PALMLINE_PIPELINE_BACKGROUND_KEEP=0: released to their blobs)"
    );
}

/// Called by the progress thread every quarter second: says in the log how
/// far the background is (every [`SAY_EVERY`]) and when it is done. Nothing
/// of it is shown on the screen.
pub(super) fn tick() {
    let Some(began) = STARTED.get() else { return };
    let (made, of) = progress();
    let left = of - made;
    if left == 0 {
        if !SAID_DONE.swap(true, Ordering::Relaxed) {
            tracing::info!(
                made,
                kept_resident = KEPT.load(Ordering::Relaxed),
                kb_each = bytes_each().map(|b| b >> 10),
                private_mb = crate::host::private_bytes() >> 20,
                moved_to_the_title_s_queue = MOVED.load(Ordering::Relaxed),
                s = format_args!("{:.1}", began.elapsed().as_secs_f64()),
                loaded_with_blob = crate::pipeline::blobs::LOADED.load(Ordering::Relaxed),
                skipped_with_blob = crate::pipeline::blobs::PASSED_OVER.load(Ordering::Relaxed),
                created_without_blob = crate::pipeline::blobs::MADE.load(Ordering::Relaxed),
                "pipelines: the background has made every one queued there"
            );
        }
        return;
    }
    // More came after it was said (a creation in the menu): said again.
    SAID_DONE.store(false, Ordering::Relaxed);
    // How far it is: what a kept one costs, and how many more the memory
    // left over the floor would hold at that.
    static SAID_AT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    {
        let mut said = SAID_AT.lock().unwrap_or_else(|e| e.into_inner());
        if said.is_none_or(|at| at.elapsed() >= SAY_EVERY) {
            *said = Some(Instant::now());
            let each = bytes_each();
            let left = crate::host::available_physical_ram();
            tracing::info!(
                made,
                of,
                kept_resident = KEPT.load(Ordering::Relaxed),
                kb_each = each.map(|b| b >> 10),
                room_for = each.zip(left).map(|(e, l)| l.saturating_sub(KEEP_FLOOR) / e.max(1)),
                s = began.elapsed().as_secs(),
                "pipelines: the background so far"
            );
        }
    }
}

/// How often [`tick`] says how far the background is.
const SAY_EVERY: Duration = Duration::from_secs(30);

/// Lowers the calling thread's reads and writes to background priority
/// (`low`), or back to normal: `NtSetInformationThread`'s I/O priority,
/// looked up when first needed; where it is missing or refuses (Wine, older
/// Windows) nothing happens.
pub(super) fn set_own_io_priority(low: bool) {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    type NtSetInformationThread = unsafe extern "system" fn(HANDLE, i32, *const core::ffi::c_void, u32) -> i32;
    /// `ThreadIoPriority` of `THREADINFOCLASS`.
    const THREAD_IO_PRIORITY: i32 = 22;
    /// `IoPriorityLow` and `IoPriorityNormal`. Not `IoPriorityVeryLow` (what
    /// background mode sets): with the title streaming from the same drive
    /// in play, reads at that priority all but stopped (one run: 71,000 made
    /// in the three minutes before the world, 400 a minute in it).
    const LOW: u32 = 1;
    const NORMAL: u32 = 2;
    static SET: OnceLock<Option<NtSetInformationThread>> = OnceLock::new();
    let set = *SET.get_or_init(|| {
        // SAFETY: ntdll is loaded in every process; the name is a C string,
        // and the export, when there, has the signature above.
        unsafe {
            let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
            let ntdll = GetModuleHandleW(name.as_ptr());
            if ntdll.is_null() {
                return None;
            }
            GetProcAddress(ntdll, c"NtSetInformationThread".as_ptr().cast())
                .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, NtSetInformationThread>(f))
        }
    });
    let Some(set) = set else { return };
    let priority: u32 = if low { LOW } else { NORMAL };
    // SAFETY: this thread's pseudo handle; `priority` outlives the call; a
    // refusal changes nothing.
    unsafe {
        set(GetCurrentThread(), THREAD_IO_PRIORITY, (&raw const priority).cast(), size_of::<u32>() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COLD_FROM, KEEP_CARD_FLOOR_MB, KEEP_FLOOR, card_short, cold_world_load, compiled_mostly, lane, may_keep,
        parse_background, parse_card_floor, parse_cold, parse_keep, workers_for,
    };
    use crate::pipeline::make::workers::{BACKGROUND, QUEUED};

    #[test]
    fn the_background_is_on_unless_switched_off_and_a_number_is_its_workers() {
        assert_eq!(parse_background(None), Some(None));
        assert_eq!(parse_background(Some("")), Some(None));
        assert_eq!(parse_background(Some("1")), Some(None));
        assert_eq!(parse_background(Some(" on ")), Some(None));
        assert_eq!(parse_background(Some("3")), Some(Some(3)));
        assert_eq!(parse_background(Some("99")), Some(Some(16)));
        for off in ["0", "off", "FALSE", " no "] {
            assert_eq!(parse_background(Some(off)), None, "{off}");
        }
    }

    #[test]
    fn the_background_keeps_while_the_memory_left_is_over_its_floor() {
        assert!(parse_keep(None) && parse_keep(Some("1")) && !parse_keep(Some(" OFF ")) && !parse_keep(Some("0")));
        assert!(may_keep(true, Some(KEEP_FLOOR + 1), false, false));
        assert!(!may_keep(true, Some(KEEP_FLOOR), false, false));
        assert!(!may_keep(true, None, false, false), "unknown: released");
        assert!(!may_keep(true, Some(64 << 30), true, false), "the commit guard tripped");
        assert!(!may_keep(false, Some(64 << 30), false, false));
        assert!(!may_keep(true, Some(64 << 30), false, true), "the card is short of room");
    }

    #[test]
    fn the_card_floor_reads_its_switch_and_holds_unknown_room_as_room() {
        assert_eq!(parse_card_floor(None), KEEP_CARD_FLOOR_MB << 20);
        assert_eq!(parse_card_floor(Some("512")), 512 << 20);
        assert_eq!(parse_card_floor(Some(" 0 ")), 0);
        assert_eq!(parse_card_floor(Some("lots")), KEEP_CARD_FLOOR_MB << 20);
        let floor = 1 << 30;
        assert!(card_short(floor, Some(0)), "a card at its target");
        assert!(card_short(floor, Some(floor - 1)));
        assert!(!card_short(floor, Some(floor)));
        assert!(!card_short(floor, None), "no figures: no sign of a full card");
        assert!(!card_short(0, Some(0)), "0: the check is off");
    }

    #[test]
    fn the_cold_switch_is_told_by_the_start_unless_set() {
        assert_eq!(parse_cold(None), None);
        assert_eq!(parse_cold(Some("auto")), None);
        assert_eq!(parse_cold(Some(" 1 ")), Some(true));
        assert_eq!(parse_cold(Some("ON")), Some(true));
        assert_eq!(parse_cold(Some("0")), Some(false));
        assert_eq!(parse_cold(Some("no")), Some(false));
    }

    #[test]
    fn a_start_is_cold_when_its_hold_compiled_more_than_it_took_from_blobs() {
        // Measured: a cold start, a warm one, a start after a new program.
        assert!(compiled_mostly(2_571, 119));
        assert!(!compiled_mostly(0, 6_092 + 82_948));
        assert!(!compiled_mostly(12, 6_000));
        // A handful compiled with no blobs at all (a list of a few): not cold.
        assert!(!compiled_mostly(COLD_FROM - 1, 0));
        assert!(compiled_mostly(COLD_FROM, 0));
        assert!(!compiled_mostly(5_000, 5_000));
    }

    #[test]
    fn on_a_cold_start_the_world_s_graphics_creations_are_kept_for_it() {
        assert!(cold_world_load(true, false, true, false, false));
        assert!(!cold_world_load(false, false, true, false, false), "warm");
        assert!(!cold_world_load(true, true, true, false, false), "compute goes to the hold's queue anyway");
        assert!(!cold_world_load(true, false, false, false, false), "no detour: no world's load to tell");
        assert!(!cold_world_load(true, false, true, true, false), "at the menu's hold");
        assert!(!cold_world_load(true, false, true, false, true), "in play");
    }

    #[test]
    fn a_quarter_of_the_processors_work_in_the_background_one_to_four() {
        assert_eq!(workers_for(1), 1);
        assert_eq!(workers_for(4), 1);
        assert_eq!(workers_for(12), 3);
        assert_eq!(workers_for(16), 4);
        assert_eq!(workers_for(64), 4);
    }

    #[test]
    fn only_graphics_pipelines_queued_before_play_go_to_the_background() {
        assert_eq!(lane(true, false, false, true), BACKGROUND);
        assert_eq!(lane(true, true, false, true), QUEUED, "compute is needed now");
        assert_eq!(lane(true, false, true, true), QUEUED, "kept for the world's load");
        assert_eq!(lane(true, false, false, false), QUEUED, "created in play");
        assert_eq!(lane(false, false, false, true), QUEUED, "switched off");
    }
}
