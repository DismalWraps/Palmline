//! The car radio as a station on the game's own radio wheel, heard through
//! the game's own audio (`PALMLINE_RADIO_IN_MENU=1`, `docs/radio.md`): one
//! more entry on the wheel, next to the game's stations, that plays the
//! station picked of the player's radio folder (the key `.` picks the next
//! one), with its song's title and artist on the wheel. Facts and method:
//! `palmline_game::hooks::RadioMenu` (c4k3ss's radio mod, NOTICE.md).
//!
//! - Before the title runs ([`install`]): the wave players' first vtable
//!   entry and three detours (the song lines' two key helpers and the text
//!   lookup). Until our station exists they only pass through.
//! - On the update thread after the in-game tick ([`tick`], every 100 ms):
//!   once the game's radio has its stations and wheel rows (and a few
//!   seconds after that), a copy of an idle wheel station in memory of
//!   ours joins the wheel's end, and the row of a station that is not on
//!   the wheel is given to it ([`insert`]). A radio object made anew (a
//!   loaded game) gets a new copy.
//! - The game plays our station like its own: it runs wave players for a
//!   song of the copied station (the carrier), and after each mixer tick of
//!   one of those ([`generate`]) its channel buffers are written over with
//!   256 frames of ours from the radio's feed (`palmline_radio::feed`). All
//!   wave players of the station in one tick get the same block; while the
//!   carrier changes songs, the outgoing one gets silence ([`outgoing`]).
//! - The wheel's text: its row's name, the song's title and artist are our
//!   text objects, made with the vtable of the row's own text object as the
//!   lookup returns it ([`lookup`]); if the lookup never shows it (the
//!   wheel's name may be read another way), a one-time scan of the game's
//!   memory finds that text object and points it at our name ([`scan`]).
//!   The name is the station's that is picked (the folder's name); each
//!   time it becomes ours or changes, the wheel is told to read its rows
//!   again (it keeps the texts it read until then).
//! - Heard (the radio's mixer runs): the player's radio plays our station,
//!   or the game ran our wave players in the last 600 ms (the car the player
//!   got out of, a radio in the world tuned to it).
//! - The row's icon: our own (the project's icon, [`icon`]) in place of the
//!   one borrowed from a game station, unless `PALMLINE_RADIO_WHEEL_ICON=0`.
//!
//! Nothing here runs with `PALMLINE_RADIO_IN_MENU` off, and nothing is
//! patched while the game's own copy of the method (vi_radio) is loaded.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use palmline_game::hooks::RadioMenu;
use palmline_radio::feed::GameFeed;

pub(crate) mod icon;

/// The switch and its key in the menu's own file.
pub(crate) const IN_MENU: (&str, &str) = ("PALMLINE_RADIO_IN_MENU", "radio_in_menu");

/// Whether a value of the switch turns the path on (`1`, `on`, `true`, `yes`).
pub(crate) fn asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// The game's hash of a name (lower case, one-at-a-time).
pub(crate) const fn joaat(name: &str) -> u32 {
    let b = name.as_bytes();
    let mut h: u32 = 0;
    let mut i = 0;
    while i < b.len() {
        h = h.wrapping_add(b[i].to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Our station's hash (its asset record and its wheel row).
const STATION_HASH: u32 = joaat("palmline_radio_station");
/// The song lines' keys: a base and the next [`KEYS`], one per song (the
/// wheel reads a line again only when its key changes).
const TITLE_KEYS: u32 = joaat("palmline_radio_song_title");
const ARTIST_KEYS: u32 = joaat("palmline_radio_song_artist");
const KEYS: u32 = 64;
/// The name shown while no station is picked.
const NAME: &str = "Palmline Radio";

/// Frames a mixer tick, and how long a wave player's channel buffer is.
const FRAMES: usize = 256;
const SLOT_BYTES: usize = FRAMES * 4;
/// The most channels of a wave player written.
const MOST_CHANNELS: usize = 8;
/// A headroom past this many dB is not one: the block is left as it is.
const HEADROOM_MOST: f32 = 24.0;
/// Waits for another wave player's block of the same tick before silence.
const SPINS: u32 = 20_000;
/// The game ran our wave players this recently: some radio plays the station.
const PLAYS_WINDOW: Duration = Duration::from_millis(600);
/// After the game's radio has what the insert needs, this long first.
const SETTLE: Duration = Duration::from_secs(5);
/// How often the wheel is checked for our station, and looked at for
/// whether it can go there (each look reads every station's record).
const CHECK_EVERY: Duration = Duration::from_secs(2);
const TRY_EVERY: Duration = Duration::from_secs(1);
/// After the insert, how long the lookup has to show the row's text
/// object before the memory is scanned for it.
const SCAN_AFTER: Duration = Duration::from_secs(5);

/// The facts made absolute.
struct Game {
    base: usize,
    size: usize,
    /// The global holding the radio object, and the object's vtable.
    object: usize,
    vtable: usize,
    /// In the object: the station the game says plays, and the player's vehicle.
    current: usize,
    vehicle: usize,
    m: RadioMenu,
}

static GAME: OnceLock<Game> = OnceLock::new();
static FEED: OnceLock<Arc<GameFeed>> = OnceLock::new();
/// Our station on the wheel (0 none yet).
static STATION: AtomicUsize = AtomicUsize::new(0);
/// The functions as they were.
static GENERATE: AtomicUsize = AtomicUsize::new(0);
static TITLE_KEY: AtomicUsize = AtomicUsize::new(0);
static ARTIST_KEY: AtomicUsize = AtomicUsize::new(0);
static LOOKUP: AtomicUsize = AtomicUsize::new(0);
/// Our text page ([`texts`]) and the text objects' vtable once known.
static TEXTS: AtomicUsize = AtomicUsize::new(0);
static TEXT_VTABLE: AtomicUsize = AtomicUsize::new(0);
/// The wheel still shows a name it read before ours was in place: it is
/// told to read its rows again at the next tick.
static NAME_STALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Counts for the log.
static HITS: AtomicU64 = AtomicU64::new(0);
static MUTED: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);
static OVERLAPS: AtomicU64 = AtomicU64::new(0);

// ------------------------------------------------------------------ texts

/// Our text page: three text objects (a vtable and a string pointer each)
/// for the station's name, the song's title and its artist, the song's
/// number (u32; its key is the base + this mod [`KEYS`]) and their strings.
mod texts {
    pub const NAME_OBJ: usize = 0x0;
    pub const TITLE_OBJ: usize = 0x10;
    pub const ARTIST_OBJ: usize = 0x20;
    pub const SONG: usize = 0x40;
    pub const NAME: usize = 0x100;
    pub const TITLE: usize = 0x200;
    pub const ARTIST: usize = 0x400;
    pub const NAME_ROOM: usize = 0x100;
    pub const LINE_ROOM: usize = 0x200;
    pub const SIZE: usize = 0x1000;
}

/// `text` as a C string in `room` bytes at `at`: cut at a character's end,
/// NUL after it and over the rest.
fn put_text(at: &mut [u8], text: &str) {
    let mut n = text.len().min(at.len().saturating_sub(1));
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    at[..n].copy_from_slice(&text.as_bytes()[..n]);
    at[n..].fill(0);
}

/// Writes `text` into the string at `offset` of our text page.
fn set_text(offset: usize, room: usize, text: &str) {
    let page = TEXTS.load(Ordering::Acquire);
    if page == 0 {
        return;
    }
    // SAFETY: our own page of `texts::SIZE` bytes, never freed; the game
    // may read the string meanwhile (a line torn for a frame at worst, and
    // always ended within its room).
    let at = unsafe { std::slice::from_raw_parts_mut((page + offset) as *mut u8, room) };
    put_text(at, text);
}

/// A song began: its lines, then a new number (new keys: the wheel reads them again).
fn set_song(title: &str, artist: &str) {
    set_text(texts::TITLE, texts::LINE_ROOM, title);
    set_text(texts::ARTIST, texts::LINE_ROOM, artist);
    let page = TEXTS.load(Ordering::Acquire);
    if page != 0 {
        // SAFETY: our page; a u32 the hooks read.
        let song = unsafe { &*((page + texts::SONG) as *const AtomicU32) };
        song.fetch_add(1, Ordering::AcqRel);
    }
}

fn song_number() -> u32 {
    let page = TEXTS.load(Ordering::Acquire);
    if page == 0 {
        return 0;
    }
    // SAFETY: our page.
    unsafe { &*((page + texts::SONG) as *const AtomicU32) }.load(Ordering::Acquire) % KEYS
}

/// Gives our three text objects the vtable `vt` (of a text object of the
/// game's), then lets the hooks hand them out.
fn learn_vtable(vt: usize, how: &str) {
    let page = TEXTS.load(Ordering::Acquire);
    if page == 0 || TEXT_VTABLE.load(Ordering::Acquire) != 0 {
        return;
    }
    for (obj, text) in [(texts::NAME_OBJ, texts::NAME), (texts::TITLE_OBJ, texts::TITLE), (texts::ARTIST_OBJ, texts::ARTIST)] {
        // SAFETY: our page; nothing reads these objects before TEXT_VTABLE is set below.
        unsafe {
            ((page + obj) as *mut usize).write(vt);
            ((page + obj + 8) as *mut usize).write(page + text);
        }
    }
    if TEXT_VTABLE.compare_exchange(0, vt, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        tracing::info!("radio: the wheel's name and song lines of our station are ours from now on ({how})");
    }
}

// ------------------------------------------------------------------ install

/// Puts the hooks in for the build at `base` (`size` bytes) and gives the
/// feed the radio is to play into; with `own_icon` our row gets our own
/// icon ([`icon`]). Call before the title runs. `Err` says why the wheel is
/// left alone (the radio then plays on Palmline's own output, as without
/// the switch).
pub(crate) fn install(blake3_hex: &str, base: usize, size: usize, own_icon: bool) -> Result<Arc<GameFeed>, String> {
    if let Some(feed) = FEED.get() {
        return Ok(feed.clone());
    }
    let hooks = palmline_game::hooks::hooks(blake3_hex).ok_or("no facts for this game build")?;
    let (Some(state), Some(m)) = (hooks.radio_state, hooks.radio_menu) else {
        return Err("no radio wheel facts for this game build".to_owned());
    };
    if let Some(name) = vi_radio_loaded() {
        return Err(format!("{name} is loaded and puts its own station on the wheel the same way"));
    }
    let fits = |rva: usize, n: usize| rva.checked_add(n).is_some_and(|end| end <= size);
    let all = [
        (state.object, 8),
        (state.vtable, 8),
        (m.emitter, 16),
        (m.wave_vtable, 8),
        (m.generate, 16),
        (m.mix, 8),
        (m.engine, 8),
        (m.title_key.rva, 16),
        (m.artist_key.rva, 16),
        (m.text_lookup.rva, 16),
    ];
    if let Some((rva, _)) = all.iter().find(|&&(rva, n)| !fits(rva, n)) {
        return Err(format!("title+{rva:#x} is outside the image"));
    }
    let slot = base + m.wave_vtable;
    let generate = base + m.generate;
    // SAFETY: inside the mapped image (checked above), 8-aligned in its vtable.
    let now = unsafe { (slot as *const usize).read_unaligned() };
    if now != generate {
        return Err(format!(
            "the wave players' first vtable entry is title+{:#x}, not title+{:#x} (another build or another hook)",
            now.wrapping_sub(base),
            m.generate
        ));
    }
    let page = alloc_page(texts::SIZE).ok_or("no memory for the wheel's texts")?;
    TEXTS.store(page, Ordering::Release);
    set_text(texts::NAME, texts::NAME_ROOM, NAME);
    let _ = GAME.set(Game {
        base,
        size,
        object: base + state.object,
        vtable: base + state.vtable,
        current: state.station,
        vehicle: state.vehicle,
        m,
    });
    // The lookup first: our keys must resolve before the helpers hand them out.
    for (f, hook, original, what) in [
        (&m.text_lookup, lookup as *const () as usize, &LOOKUP, "the text lookup"),
        (&m.title_key, title_key as *const () as usize, &TITLE_KEY, "the song title's key"),
        (&m.artist_key, artist_key as *const () as usize, &ARTIST_KEY, "the song artist's key"),
    ] {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet; `detour` compares the entry,
        // whole instructions with no relative operand.
        unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) }
            .map_err(|e| format!("{what} at title+{:#x} not hooked: {e}", f.rva))?;
    }
    GENERATE.store(generate, Ordering::Release);
    // SAFETY: the vtable entry checked above, in the mapped image; one
    // aligned qword, written before the title runs.
    unsafe { palmline_loader::patch(slot, &generate.to_le_bytes(), &(wave_player as *const () as usize).to_le_bytes()) }
        .map_err(|e| format!("the wave players' vtable not changed: {e}"))?;
    let feed = FEED.get_or_init(|| Arc::new(GameFeed::default())).clone();
    if !own_icon {
        tracing::info!("radio: our station's wheel row shows a borrowed icon (PALMLINE_RADIO_WHEEL_ICON=0)");
    } else if let Err(why) = icon::install(m.icon, base, size) {
        tracing::warn!("radio: our own wheel icon is off ({why}); the row shows a borrowed icon");
    }
    tracing::info!(
        "radio: on the game's radio wheel (PALMLINE_RADIO_IN_MENU): hooks in; our station joins the wheel once the game's radio \
         is there, and plays through the game's audio"
    );
    Ok(feed)
}

/// The feed, when the wheel's path is in.
pub(crate) fn feed() -> Option<Arc<GameFeed>> {
    FEED.get().cloned()
}

/// The name of a loaded copy of the community radio mod that does the same.
#[cfg(windows)]
fn vi_radio_loaded() -> Option<&'static str> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    ["vi_radio.asi", "vi_radio.dll"].into_iter().find(|name| {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated name; no reference is taken.
        !unsafe { GetModuleHandleW(wide.as_ptr()) }.is_null()
    })
}

#[cfg(not(windows))]
fn vi_radio_loaded() -> Option<&'static str> {
    None
}

#[cfg(windows)]
fn alloc_page(size: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    // SAFETY: a fresh allocation of our own, never freed.
    let p = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    (!p.is_null()).then_some(p as usize)
}

#[cfg(not(windows))]
fn alloc_page(_size: usize) -> Option<usize> {
    None
}

// ------------------------------------------------------------------ the hooks

#[inline]
unsafe fn rq(a: usize) -> usize {
    // SAFETY: by the caller, a readable qword.
    unsafe { (a as *const usize).read_unaligned() }
}

#[inline]
unsafe fn rd(a: usize) -> u32 {
    // SAFETY: by the caller.
    unsafe { (a as *const u32).read_unaligned() }
}

#[inline]
unsafe fn rw(a: usize) -> u16 {
    // SAFETY: by the caller.
    unsafe { (a as *const u16).read_unaligned() }
}

/// The station the player's car radio is tuned to (driver or passenger)
/// and whether it plays; without a car radio, the radio object's own
/// answer (playing whenever set). Game pointers read as the game's own
/// helpers read them, on a title thread.
unsafe fn player_station(g: &Game, object: usize) -> (usize, bool) {
    // SAFETY: the radio object checked by its vtable by the callers; its
    // vehicle and the emitter are the game's own pointers.
    unsafe {
        let vehicle = rq(object + g.vehicle);
        if vehicle != 0 {
            let emitter: unsafe extern "system" fn(usize, u32, u32) -> usize = std::mem::transmute(g.base + g.m.emitter);
            let em = emitter(vehicle, 1, 0);
            if em != 0 {
                return (rq(em + g.m.emitter_station), rd(em + g.m.emitter_state) == g.m.playing);
            }
        }
        let current = rq(object + g.current);
        (current, current != 0)
    }
}

/// The radio object, if the global holds one with its vtable.
unsafe fn radio_object(g: &Game) -> usize {
    // SAFETY: the global is in the mapped image; the object's first qword
    // is read only when the pointer is not null.
    unsafe {
        let object = rq(g.object);
        if object == 0 || rq(object) != g.vtable { 0 } else { object }
    }
}

/// The player's radio is tuned to our station, playing or not (as the
/// song line helpers read it).
unsafe fn ours_tuned() -> bool {
    let station = STATION.load(Ordering::Acquire);
    let Some(g) = GAME.get() else { return false };
    if station == 0 {
        return false;
    }
    // SAFETY: on the title's thread that asks for the song lines.
    unsafe {
        let object = radio_object(g);
        object != 0 && player_station(g, object).0 == station
    }
}

/// Our key for a song line: from `base`, while our text objects can be
/// handed out; 0 (no song) until then.
fn our_key(base: u32) -> u32 {
    if TEXT_VTABLE.load(Ordering::Acquire) == 0 { 0 } else { base.wrapping_add(song_number()) }
}

type KeyFn = unsafe extern "system" fn(usize, usize, usize, usize) -> u32;

unsafe extern "system" fn title_key(a: usize, b: usize, c: usize, d: usize) -> u32 {
    // SAFETY: the function as it was, with the arguments it was given.
    let key = unsafe { std::mem::transmute::<usize, KeyFn>(TITLE_KEY.load(Ordering::Acquire))(a, b, c, d) };
    // SAFETY: on the title's thread.
    if unsafe { ours_tuned() } { our_key(TITLE_KEYS) } else { key }
}

unsafe extern "system" fn artist_key(a: usize, b: usize, c: usize, d: usize) -> u32 {
    // SAFETY: as in `title_key`.
    let key = unsafe { std::mem::transmute::<usize, KeyFn>(ARTIST_KEY.load(Ordering::Acquire))(a, b, c, d) };
    // SAFETY: on the title's thread.
    if unsafe { ours_tuned() } { our_key(ARTIST_KEYS) } else { key }
}

type LookupFn = unsafe extern "system" fn(usize, u32, usize, usize) -> usize;

/// The text lookup: our song lines for our keys; for the row we took, our
/// name (and, the first time, the vtable of the game's text object).
unsafe extern "system" fn lookup(context: usize, key: u32, flags: usize, out: usize) -> usize {
    let page = TEXTS.load(Ordering::Acquire);
    if TEXT_VTABLE.load(Ordering::Acquire) != 0 {
        if key.wrapping_sub(TITLE_KEYS) < KEYS {
            return page + texts::TITLE_OBJ;
        }
        if key.wrapping_sub(ARTIST_KEYS) < KEYS {
            return page + texts::ARTIST_OBJ;
        }
    }
    // SAFETY: the function as it was, with the arguments it was given.
    let found = unsafe { std::mem::transmute::<usize, LookupFn>(LOOKUP.load(Ordering::Acquire))(context, key, flags, out) };
    let Some(g) = GAME.get() else { return found };
    if key != g.m.donor_text || found == 0 || STATION.load(Ordering::Acquire) == 0 {
        return found;
    }
    if TEXT_VTABLE.load(Ordering::Acquire) == 0
        && let Some(vt) = text_object(g, found)
    {
        learn_vtable(vt, "from the game's text lookup");
    }
    if TEXT_VTABLE.load(Ordering::Acquire) != 0 { page + texts::NAME_OBJ } else { found }
}

/// The vtable of `obj` if it is a text object: a vtable in the image, then
/// a pointer to a short readable string.
fn text_object(g: &Game, obj: usize) -> Option<usize> {
    let vt = crate::radio::read::<usize>(obj)?;
    let text = crate::radio::read::<usize>(obj + 8)?;
    (vt > g.base && vt < g.base + g.size && vt % 8 == 0 && readable_text(text).is_some()).then_some(vt)
}

/// The string at `at`, if it is one of 1 to 63 bytes of UTF-8.
fn readable_text(at: usize) -> Option<String> {
    let bytes = crate::radio::read::<[u8; 64]>(at)?;
    let n = bytes.iter().position(|&b| b == 0).filter(|&n| n > 0)?;
    std::str::from_utf8(&bytes[..n]).ok().map(str::to_owned)
}

// ------------------------------------------------------------------ the audio

/// The block of one mixer tick: left, right and their mean (for a one
/// channel wave player), by the tick's parity.
struct Blocks(UnsafeCell<[[f32; FRAMES * 3]; 2]>);
// SAFETY: a block is written only by the one wave player that won its
// tick ([`CLOCK`]) before it says so ([`READY`]); the others read it after.
unsafe impl Sync for Blocks {}
static BLOCKS: Blocks = Blocks(UnsafeCell::new([[0.0; FRAMES * 3]; 2]));
static SILENT: [f32; FRAMES * 3] = [0.0; FRAMES * 3];
/// The tick whose block is being made, and the one whose block is ready.
static CLOCK: AtomicU32 = AtomicU32::new(u32::MAX);
static READY: AtomicU32 = AtomicU32::new(u32::MAX);
/// The wave players of ours in the tick being counted.
static TICK_AT: AtomicU32 = AtomicU32::new(0);
static TICK_N: AtomicU32 = AtomicU32::new(0);
static TICK_WP: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static TICK_HEADROOM: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// The one of the tick before that played alone, and the one silenced now.
static SOLO: AtomicUsize = AtomicUsize::new(0);
static MUTE: AtomicUsize = AtomicUsize::new(0);

/// The wave player that gets silence in the next tick, from the tick before
/// (`gap`: none of ours ran in between): with exactly two of ours (`wp`,
/// their headroom `h` as f32 bits) of different songs, the one that had
/// been playing alone (`solo`) is the carrier's outgoing song, which ends a
/// moment after the next one starts. Anything else (the same song twice is
/// another radio of the station) keeps ours in all of them.
fn outgoing(n: u32, wp: [usize; 2], h: [u32; 2], solo: usize, gap: bool) -> usize {
    let real = |b: u32| {
        let h = f32::from_bits(b);
        h.is_finite() && h.abs() <= HEADROOM_MOST
    };
    if gap || n != 2 || solo == 0 || wp[0] == wp[1] || h[0] == h[1] || !real(h[0]) || !real(h[1]) {
        return 0;
    }
    if wp[0] == solo {
        wp[0]
    } else if wp[1] == solo {
        wp[1]
    } else {
        0
    }
}

/// The tick's first wave player of ours, before its block: the tick before
/// is counted, and who is silenced in this one.
fn close_tick(tick: u32) {
    let at = TICK_AT.swap(tick, Ordering::AcqRel);
    let n = TICK_N.swap(0, Ordering::AcqRel);
    let gap = tick.wrapping_sub(at) > 1;
    let wp = [TICK_WP[0].load(Ordering::Relaxed), TICK_WP[1].load(Ordering::Relaxed)];
    let h = [TICK_HEADROOM[0].load(Ordering::Relaxed), TICK_HEADROOM[1].load(Ordering::Relaxed)];
    MUTE.store(outgoing(n, wp, h, SOLO.load(Ordering::Relaxed), gap), Ordering::Relaxed);
    if gap {
        SOLO.store(0, Ordering::Relaxed);
    } else if n == 1 {
        SOLO.store(wp[0], Ordering::Relaxed);
    }
    if n >= 2 {
        OVERLAPS.fetch_add(1, Ordering::Relaxed);
    }
}

/// The game's wave player decode, then ours over it for our station.
type GenerateFn = unsafe extern "system" fn(usize, usize, usize, usize) -> usize;

unsafe extern "system" fn wave_player(wp: usize, b: usize, c: usize, d: usize) -> usize {
    // SAFETY: the function as it was, with the arguments it was given.
    let made = unsafe { std::mem::transmute::<usize, GenerateFn>(GENERATE.load(Ordering::Acquire))(wp, b, c, d) };
    if made & 0xFF != 0 {
        // SAFETY: a wave player the game just ran, on its mixer thread.
        unsafe { over(wp) };
    }
    made
}

/// Writes our block over what wave player `wp` just made, if it plays for
/// our station.
unsafe fn over(wp: usize) {
    let station = STATION.load(Ordering::Acquire);
    if station == 0 {
        return;
    }
    let (Some(g), Some(feed)) = (GAME.get(), FEED.get()) else { return };
    // SAFETY: our station (memory of ours) and the game's wave player, its
    // mixer and engine globals in the image, the buffers they point at; as
    // the game's own decode reads and writes them, on its mixer thread.
    unsafe {
        let sound = rw(station + g.m.station_sound);
        if sound == 0xFFFF || rw(wp + g.m.wave_sound) != sound {
            return;
        }
        let mix = rq(g.base + g.m.mix);
        let engine = rq(g.base + g.m.engine);
        if mix == 0 || engine == 0 {
            return;
        }
        let buffers = rq(mix + g.m.mix_buffers);
        if buffers == 0 {
            return;
        }
        let tick = rd(engine + g.m.mix_tick);
        HITS.fetch_add(1, Ordering::Relaxed);
        let cell = BLOCKS.0.get();
        let parity = (tick & 1) as usize;
        let old = CLOCK.load(Ordering::Acquire);
        let mut lost = false;
        if old != tick && CLOCK.compare_exchange(old, tick, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            close_tick(tick);
            let block = &mut (*cell)[parity];
            let (left, rest) = block.split_at_mut(FRAMES);
            let (right, mono) = rest.split_at_mut(FRAMES);
            feed.take(left, right);
            for k in 0..FRAMES {
                mono[k] = (left[k] + right[k]) * 0.5;
            }
            READY.store(tick, Ordering::Release);
        } else {
            let mut n = 0;
            while READY.load(Ordering::Acquire) != tick {
                n += 1;
                if n > SPINS {
                    LOST.fetch_add(1, Ordering::Relaxed);
                    lost = true;
                    break;
                }
                std::hint::spin_loop();
            }
        }
        let headroom = (wp as *const f32).byte_add(g.m.wave_headroom).read_unaligned();
        if !lost && TICK_AT.load(Ordering::Acquire) == tick {
            let i = TICK_N.fetch_add(1, Ordering::AcqRel) as usize;
            if i < 2 {
                TICK_WP[i].store(wp, Ordering::Relaxed);
                TICK_HEADROOM[i].store(headroom.to_bits(), Ordering::Relaxed);
            }
        }
        let muted = !lost && wp == MUTE.load(Ordering::Relaxed);
        if muted {
            MUTED.fetch_add(1, Ordering::Relaxed);
        }
        let block: &[f32; FRAMES * 3] = if lost || muted { &SILENT } else { &(*cell)[parity] };
        // The game plays the wave at minus its song's headroom: ours is raised by it.
        let gain = if headroom.is_finite() && headroom.abs() <= HEADROOM_MOST { 10f32.powf(headroom / 20.0) } else { 1.0 };
        let channels = (rw(wp + g.m.wave_channels) as usize).min(MOST_CHANNELS);
        for i in 0..channels {
            let slot = rw(wp + g.m.wave_slots + 2 * i);
            if slot == 0xFFFF {
                continue;
            }
            let from = if channels == 1 { 2 * FRAMES } else { (i & 1) * FRAMES };
            let to = (buffers + slot as usize * SLOT_BYTES) as *mut f32;
            for k in 0..FRAMES {
                to.add(k).write_unaligned(block[from + k] * gain);
            }
        }
    }
}

// ------------------------------------------------------------------ the wheel

/// What the update thread keeps between ticks.
struct Wheel {
    /// The radio object our station was put into.
    object: usize,
    /// When the game's radio first had what the insert needs (for [`SETTLE`]).
    ready_since: Option<Instant>,
    /// The last check that our station is on the wheel, and the last look
    /// whether it can go there.
    checked: Option<Instant>,
    tried: Option<Instant>,
    /// When our station joined the wheel (for [`SCAN_AFTER`]).
    inserted: Option<Instant>,
    /// The last insert's failure, said once.
    failed: Option<String>,
    /// Since when the game's radio is there and our station not on its
    /// wheel, and whether that was said.
    waiting_since: Option<Instant>,
    waiting_said: bool,
    scan_started: bool,
    /// The wave player count and when it last moved.
    hits: u64,
    hits_at: Option<Instant>,
    heard: bool,
    /// The player's own radio plays our station.
    players: bool,
    /// The song shown (its number in the radio's count).
    shown: u32,
    /// The station's name written last.
    name: String,
    /// Our wheel row, as last found (0 none).
    row: usize,
}

static WHEEL: Mutex<Wheel> = Mutex::new(Wheel {
    object: 0,
    ready_since: None,
    checked: None,
    tried: None,
    inserted: None,
    failed: None,
    waiting_since: None,
    waiting_said: false,
    scan_started: false,
    hits: 0,
    hits_at: None,
    heard: false,
    players: false,
    shown: 0,
    name: String::new(),
    row: 0,
});

/// On the update thread after the in-game tick (every 100 ms): our station
/// onto the wheel when it can go there, what plays onto the wheel's lines,
/// whether the game plays our station, and whether the player's own radio
/// does (not only a car in the world nearby) (`None` before [`install`]).
pub(crate) fn tick(radio: Option<&palmline_radio::Radio>) -> Option<(bool, bool)> {
    let g = GAME.get()?;
    let mut w = WHEEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Instant::now();
    let object = crate::radio::read::<usize>(g.object).unwrap_or(0);
    let valid = object != 0 && crate::radio::read::<usize>(object) == Some(g.vtable);
    if valid && radio.is_some() {
        place(g, &mut w, object, now);
    }
    if let Some(radio) = radio {
        let np = radio.now_playing();
        if let Some(np) = &np
            && np.generation != w.shown
        {
            w.shown = np.generation;
            set_song(&np.title, np.artist.as_deref().unwrap_or(""));
        }
        // The station's own name: the one playing, else the one picked.
        let name = np.as_ref().map(|n| n.station.as_str()).or(radio.picked()).unwrap_or(NAME);
        if name != w.name {
            set_text(texts::NAME, texts::NAME_ROOM, name);
            w.name = name.to_owned();
            NAME_STALE.store(true, Ordering::Release);
        }
    }
    let hits = HITS.load(Ordering::Relaxed);
    if hits != w.hits {
        w.hits = hits;
        w.hits_at = Some(now);
    }
    let station = STATION.load(Ordering::Acquire);
    // Our name in place (the lookup's text object, or the game's pointed at ours): the wheel
    // reads its rows again, as it does after our row went in.
    if valid && station != 0 && TEXT_VTABLE.load(Ordering::Acquire) != 0 && NAME_STALE.swap(false, Ordering::AcqRel) {
        // SAFETY: the radio object checked by its vtable; on the update thread.
        unsafe { ((object + g.m.changed) as *mut u32).write_unaligned(0x0001_0001) };
        tracing::info!("radio: the wheel reads its rows again for our station's name {:?}", w.name);
    }
    if valid && station != 0 && icon::active() {
        if !our_row(g, object, w.row) {
            w.row = find_row(g, object).map(|(at, _)| at).filter(|&at| our_row(g, object, at)).unwrap_or(0);
        }
        icon::tick(object, g.m.changed, (w.row != 0).then_some(w.row));
    }
    // SAFETY: the radio object checked by its vtable; on the update thread.
    let (tuned, playing) = if valid && station != 0 { unsafe { player_station(g, object) } } else { (0, false) };
    let players = station != 0 && tuned == station && playing;
    let heard = players || (station != 0 && w.hits_at.is_some_and(|t| now.duration_since(t) < PLAYS_WINDOW));
    if players != w.players {
        w.players = players;
        let yes = if players { "is on" } else { "is not on" };
        tracing::info!("radio: the player's own radio {yes} our station");
    }
    if heard != w.heard {
        w.heard = heard;
        if heard {
            tracing::info!("radio: the game plays our station on its radio");
        } else {
            let feed = FEED.get();
            tracing::info!(
                "radio: the game stopped playing our station (so far: blocks {}, underruns {}, wave player runs {}, ticks with \
                 two of them {}, outgoing carrier song silenced {} times, waits given up {})",
                feed.map_or(0, |f| f.blocks.load(Ordering::Relaxed)),
                feed.map_or(0, |f| f.underruns.load(Ordering::Relaxed)),
                hits,
                OVERLAPS.load(Ordering::Relaxed),
                MUTED.load(Ordering::Relaxed),
                LOST.load(Ordering::Relaxed),
            );
        }
    }
    if let Some(at) = w.inserted
        && !w.scan_started
        && TEXT_VTABLE.load(Ordering::Acquire) == 0
        && now.duration_since(at) >= SCAN_AFTER
    {
        w.scan_started = true;
        let (donor, base, size) = (g.m.donor_text, g.base, g.size);
        let spawned = std::thread::Builder::new().name("radio: wheel text".into()).spawn(move || scan(donor, base, size));
        if let Err(e) = spawned {
            tracing::warn!("radio: the wheel's text not looked for: {e}");
        }
    }
    Some((heard, players))
}

/// How long the game's radio may be there without our station before the
/// log says why.
const WAIT_SAID: Duration = Duration::from_secs(120);

/// Our station onto the wheel of the radio object `object`, if it is not
/// there and the game's radio is ready for it.
fn place(g: &Game, w: &mut Wheel, object: usize, now: Instant) {
    let station = STATION.load(Ordering::Acquire);
    if station != 0 {
        if w.checked.is_some_and(|t| now.duration_since(t) < CHECK_EVERY) && w.object == object {
            return;
        }
        w.checked = Some(now);
        if w.object == object && on_wheel(g, object, station) {
            return;
        }
        tracing::info!("radio: our station is no longer on the game's radio wheel (the game's radio was made anew); it joins again");
        STATION.store(0, Ordering::Release);
        w.ready_since = None;
        w.waiting_since = None;
        w.waiting_said = false;
    } else if w.tried.is_some_and(|t| now.duration_since(t) < TRY_EVERY) {
        return;
    }
    w.tried = Some(now);
    // A station of ours on the wheel already (the game kept it): taken as it is.
    if let Some((_, wheel, list)) = stations(g, object)
        && let Some(&ours) = list.iter().take(wheel).find(|&&s| s != 0 && hash_of(g, s) == Some(STATION_HASH))
    {
        w.object = object;
        w.checked = Some(now);
        STATION.store(ours, Ordering::Release);
        tracing::info!("radio: our station is on the game's radio wheel");
        return;
    }
    if let Err(why) = ready(g, object) {
        w.ready_since = None;
        let since = *w.waiting_since.get_or_insert(now);
        if !w.waiting_said && now.duration_since(since) >= WAIT_SAID {
            w.waiting_said = true;
            tracing::warn!("radio: our station is not on the game's radio wheel yet: {why}");
        }
        return;
    }
    let since = *w.ready_since.get_or_insert(now);
    if now.duration_since(since) < SETTLE {
        return;
    }
    match insert(g, object) {
        Ok((station, slot, wheel)) => {
            w.object = object;
            w.checked = Some(now);
            w.inserted = Some(now);
            w.failed = None;
            w.waiting_since = None;
            STATION.store(station, Ordering::Release);
            match row(g, object) {
                Ok(()) => tracing::info!(
                    "radio: our station joined the game's radio wheel (slot {slot} of {wheel}, a copy of station {:#010x}, the row \
                     of station {:#010x})",
                    g.m.template,
                    g.m.donor_row
                ),
                Err(e) => tracing::warn!("radio: our station is on the wheel without its row ({e}): it may show no name"),
            }
        }
        Err(e) => {
            if w.failed.as_deref() != Some(e.as_str()) {
                tracing::warn!("radio: our station not put on the game's radio wheel: {e}; trying again");
                w.failed = Some(e);
            }
            w.ready_since = None;
        }
    }
}

/// The stations of the list: (count, wheel, pointers), read with checks.
fn stations(g: &Game, object: usize) -> Option<(usize, usize, Vec<usize>)> {
    let count = crate::radio::read::<u32>(object + g.m.count)? as usize;
    let wheel = crate::radio::read::<u32>(object + g.m.wheel)? as usize;
    let list = crate::radio::read::<[usize; 256]>(object + g.m.list)?;
    Some((count, wheel, list[..count.min(256)].to_vec()))
}

fn on_wheel(g: &Game, object: usize, station: usize) -> bool {
    stations(g, object).is_some_and(|(_, wheel, list)| list.iter().take(wheel).any(|&s| s == station))
}

/// A station's hash, from its asset record.
fn hash_of(g: &Game, station: usize) -> Option<u32> {
    let asset = crate::radio::read::<usize>(station + g.m.station_asset)?;
    crate::radio::read::<u32>(asset.checked_add(g.m.asset_hash)?)
}

/// The template station, if the list holds it in the layout the copy expects.
fn template(g: &Game, list: &[usize]) -> Option<usize> {
    let st = list.iter().copied().find(|&s| s != 0 && hash_of(g, s) == Some(g.m.template))?;
    let links = g.m.station_links.iter().all(|&(at, to)| crate::radio::read::<usize>(st + at) == Some(st + to));
    let asset = crate::radio::read::<usize>(st + g.m.station_asset).is_some_and(|a| a != 0);
    (links && asset).then_some(st)
}

/// The list as the method was proven with: more stations or wheel entries
/// than that is not the list it knows (and a list of 256 has no room).
fn window(count: usize, wheel: usize) -> bool {
    (100..255).contains(&count) && (20..=24).contains(&wheel) && wheel < count
}

/// Whether the insert can go in now; `Err` says what is missing.
fn ready(g: &Game, object: usize) -> Result<(), String> {
    let (count, wheel, list) = stations(g, object).ok_or("the station list cannot be read")?;
    if !window(count, wheel) {
        return Err(format!("{count} stations, {wheel} on the wheel"));
    }
    if list.iter().any(|&s| s != 0 && hash_of(g, s) == Some(STATION_HASH)) {
        return Err("a station with our hash is in the list off the wheel".to_owned());
    }
    template(g, &list).ok_or("the station to copy is not in the list in the known layout")?;
    find_row(g, object).ok_or("the wheel's rows are not there")?;
    Ok(())
}

/// Whether `at` is our row in the radio object's rows now.
fn our_row(g: &Game, object: usize, at: usize) -> bool {
    let Some(rows) = crate::radio::read::<usize>(object + g.m.rows).filter(|&r| r != 0) else { return false };
    let n = (crate::radio::read::<u32>(object + g.m.row_count).unwrap_or(0) & 0xFFFF) as usize;
    at >= rows && at < rows + n * 0x18 && (at - rows).is_multiple_of(0x18) && crate::radio::read::<u32>(at) == Some(STATION_HASH)
}

/// The row given to ours: ours already, or the donor's. (address, rows' start)
fn find_row(g: &Game, object: usize) -> Option<(usize, usize)> {
    let rows = crate::radio::read::<usize>(object + g.m.rows).filter(|&r| r != 0)?;
    let n = (crate::radio::read::<u32>(object + g.m.row_count)? & 0xFFFF) as usize;
    let mut donor = None;
    for i in 0..n {
        let hash = crate::radio::read::<u32>(rows + i * 0x18)?;
        if hash == STATION_HASH {
            return Some((rows + i * 0x18, rows));
        }
        if hash == g.m.donor_row {
            donor = Some((rows + i * 0x18, rows));
        }
    }
    donor
}

/// The copy of the template, made and inserted at the wheel's end:
/// (the copy, its slot, the wheel's new length).
fn insert(g: &Game, object: usize) -> Result<(usize, usize, usize), String> {
    let (count, wheel, list) = stations(g, object).ok_or("the station list cannot be read")?;
    if !window(count, wheel) {
        return Err(format!("{count} stations, {wheel} on the wheel"));
    }
    let template = template(g, &list).ok_or("the station to copy is gone")?;
    let m = &g.m;
    let asset_at = (m.station_size + 0xFF) & !0xFF;
    let station_bytes = copy_out(template, m.station_size).ok_or("the station to copy cannot be read")?;
    let template_asset = crate::radio::read::<usize>(template + m.station_asset).ok_or("its asset cannot be read")?;
    // The asset record is read past its end at most up to its room (the
    // next block's header ends it), which may not all be there.
    let mut asset_bytes = vec![0u8; m.asset_room];
    let got = copy_some(template_asset, &mut asset_bytes);
    if got < m.asset_hash + 4 {
        return Err("its asset cannot be read".to_owned());
    }
    let page = alloc_page(asset_at + m.asset_room).ok_or("no memory for the station")?;
    let asset = clone_asset(m, &asset_bytes[..got]);
    let station = clone_station(m, &station_bytes, page, page + asset_at);
    // SAFETY: our fresh page, big enough for both.
    unsafe {
        std::ptr::copy_nonoverlapping(station.as_ptr(), page as *mut u8, station.len());
        std::ptr::copy_nonoverlapping(asset.as_ptr(), (page + asset_at) as *mut u8, asset.len());
    }
    // SAFETY: the radio object checked by its vtable and the list read
    // just now, on the update thread; the list has room past `count`
    // (`ready`: fewer than 255 of 256). As the method puts a station in:
    // the first one past the wheel moves to the list's end, ours takes
    // its place, and the change flag tells the game.
    unsafe {
        let list_at = object + m.list;
        ((list_at + 8 * count) as *mut usize).write_unaligned(list[wheel]);
        ((object + m.count) as *mut u32).write_unaligned((count + 1) as u32);
        ((list_at + 8 * wheel) as *mut usize).write_unaligned(page);
        ((object + m.wheel) as *mut u32).write_unaligned((wheel + 1) as u32);
        ((object + m.changed) as *mut u32).write_unaligned(1);
    }
    Ok((page, wheel, wheel + 1))
}

/// The wheel row of the donor given to our station: our hash, the donor's
/// text key, the template's icon.
fn row(g: &Game, object: usize) -> Result<(), String> {
    let (at, rows) = find_row(g, object).ok_or("neither our row nor the donor's is there")?;
    let n = (crate::radio::read::<u32>(object + g.m.row_count).unwrap_or(0) & 0xFFFF) as usize;
    let icon = (0..n)
        .find(|&i| crate::radio::read::<u32>(rows + i * 0x18) == Some(g.m.template))
        .and_then(|i| crate::radio::read::<usize>(rows + i * 0x18 + 8))
        .unwrap_or(0);
    if crate::radio::read::<u32>(at) == Some(g.m.donor_row)
        && let Some(own) = crate::radio::read::<u64>(at + 8)
    {
        // Whether another row of the wheel shows the donor row's icon too (its slot is then not
        // the donor's alone, and our texture there would change that row's icon as well).
        let shared = (0..n).any(|i| {
            let r = rows + i * 0x18;
            r != at && crate::radio::read::<u64>(r + 8) == Some(own)
        });
        icon::row_given(own, if icon != 0 { icon as u64 } else { own }, shared);
    }
    // SAFETY: a row of the wheel's table, read just now; on the update thread.
    unsafe {
        (at as *mut u32).write_unaligned(STATION_HASH);
        ((at + 4) as *mut u32).write_unaligned(g.m.donor_text);
        if icon != 0 {
            ((at + 8) as *mut usize).write_unaligned(icon);
        }
        ((object + g.m.changed) as *mut u32).write_unaligned(0x0001_0001);
    }
    Ok(())
}

/// The template station's bytes made a fresh station of ours at `page`,
/// with its asset record at `asset`.
fn clone_station(m: &RadioMenu, template: &[u8], page: usize, asset: usize) -> Vec<u8> {
    let mut st = template.to_vec();
    for &(from, to) in m.station_cleared {
        st[from..to].fill(0);
    }
    for &(at, value, width) in m.station_set {
        st[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
    }
    for &(at, to) in m.station_links {
        st[at..at + 8].copy_from_slice(&((page + to) as u64).to_le_bytes());
    }
    st[m.station_asset..m.station_asset + 8].copy_from_slice(&(asset as u64).to_le_bytes());
    st
}

/// The template's asset record made ours: cut where the next block
/// begins, our hash, no songs, no submix effect.
fn clone_asset(m: &RadioMenu, template: &[u8]) -> Vec<u8> {
    let mut a = template.to_vec();
    a.resize(m.asset_room, 0);
    let end = (m.asset_end_from..m.asset_room.saturating_sub(5))
        .find(|&k| m.asset_end.iter().all(|&(at, b)| a[k + at] == b))
        .unwrap_or(m.asset_room)
        .min(template.len());
    a[end..].fill(0);
    if end > m.asset_songs_past {
        a[m.asset_songs..end].fill(0);
    }
    for &(from, to) in m.asset_cleared {
        a[from..to].fill(0);
    }
    for &(at, value) in m.asset_set {
        a[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    a[m.asset_hash..m.asset_hash + 4].copy_from_slice(&STATION_HASH.to_le_bytes());
    a
}

/// `n` bytes at `at`, all of them or none.
fn copy_out(at: usize, n: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; n];
    (copy_some(at, &mut out) == n).then_some(out)
}

/// As many bytes at `at` as can be read into `out`, in steps of 64 (the
/// rest past a region's end stays zero); the count read.
fn copy_some(at: usize, out: &mut [u8]) -> usize {
    let mut done = 0;
    while done < out.len() {
        let n = 64.min(out.len() - done);
        if !read_into(at + done, &mut out[done..done + n]) {
            break;
        }
        done += n;
    }
    done
}

#[cfg(windows)]
fn read_into(at: usize, out: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if at < 0x1_0000 {
        return false;
    }
    let mut got = 0usize;
    // SAFETY: copies into `out`; fails where the memory cannot be read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut got) };
    ok != 0 && got == out.len()
}

#[cfg(not(windows))]
fn read_into(_at: usize, _out: &mut [u8]) -> bool {
    false
}

// ------------------------------------------------------------------ the scan

/// The text object of the row we took, looked for in the game's memory
/// when the lookup has not shown it: an entry of the game's text table
/// (key, 0, object) whose object holds that row's English name. Found, our
/// text objects get its vtable, and its string becomes our name (so the
/// wheel shows ours however it reads it). Once, on a thread of its own,
/// read with `ReadProcessMemory` (memory freed meanwhile fails, never
/// faults); memory the card writes into is passed over.
fn scan(key: u32, base: usize, size: usize) {
    lower_priority();
    let t0 = Instant::now();
    let (found, read) = find_entry(key, |obj| {
        let vt = crate::radio::read::<usize>(obj)?;
        let text = crate::radio::read::<usize>(obj + 8)?;
        (vt > base && vt < base + size && readable_text(text).as_deref() == Some("The Vault")).then_some(vt)
    });
    let mib = read >> 20;
    match found {
        Some((obj, vt)) => {
            let page = TEXTS.load(Ordering::Acquire);
            // SAFETY: the game's text object found just now ({vtable,
            // string}); its string pointer becomes our name's, which lives
            // as long as the process.
            unsafe { ((obj + 8) as *mut usize).write_unaligned(page + texts::NAME) };
            learn_vtable(vt, "found by a scan of the game's memory");
            // The wheel read the row's old text already: it reads it again at the next tick.
            NAME_STALE.store(true, Ordering::Release);
            tracing::info!("radio: the wheel's name of our station set ({mib} MiB looked through in {:.1} s)", t0.elapsed().as_secs_f32());
        }
        None if TEXT_VTABLE.load(Ordering::Acquire) != 0 => {}
        None => tracing::warn!(
            "radio: the text of the wheel row we took was not found ({mib} MiB looked through): our station shows that row's \
             name and no song lines until the wheel has shown it once"
        ),
    }
}

/// Looks through the process' readable memory for an entry (`key`, 0, an
/// object `accept` takes): the object and what `accept` said, and the bytes
/// read. Stops when the lookup has taught the vtable meanwhile.
fn find_entry(key: u32, accept: impl Fn(usize) -> Option<usize>) -> (Option<(usize, usize)>, usize) {
    const CHUNK: usize = 1 << 20;
    let mut buf = vec![0u8; CHUNK + 16];
    let mut read = 0usize;
    let mut at = 0x1_0000usize;
    while let Some((start, len)) = next_region(at) {
        at = start + len;
        let mut off = 0;
        while off < len {
            if TEXT_VTABLE.load(Ordering::Acquire) != 0 {
                return (None, read);
            }
            let want = (len - off).min(CHUNK + 16);
            let got = copy_some_big(start + off, &mut buf[..want]);
            read += got;
            if let Some(found) = entries(&buf[..got], key).find_map(|obj| accept(obj).map(|v| (obj, v))) {
                return (Some(found), read);
            }
            off += CHUNK;
            if read % (64 << 20) < CHUNK {
                std::thread::yield_now();
            }
        }
    }
    (None, read)
}

/// The objects of the entries (`key`, 0, object) at 8-byte steps of `bytes`.
fn entries(bytes: &[u8], key: u32) -> impl Iterator<Item = usize> + '_ {
    (0..bytes.len().saturating_sub(15)).step_by(8).filter_map(move |i| {
        let k = u32::from_le_bytes(bytes[i..i + 4].try_into().ok()?);
        let zero = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?);
        let obj = usize::from_le_bytes(bytes[i + 8..i + 16].try_into().ok()?);
        (k == key && zero == 0 && obj > 0x1_0000).then_some(obj)
    })
}

/// One read of up to a chunk, partial reads counted.
#[cfg(windows)]
fn copy_some_big(at: usize, out: &mut [u8]) -> usize {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut got = 0usize;
    // SAFETY: copies into `out`; a partial copy says how much.
    unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut got) };
    got
}

#[cfg(not(windows))]
fn copy_some_big(_at: usize, _out: &mut [u8]) -> usize {
    0
}

/// The next committed, readable, cached region of private or mapped memory
/// at or after `from`: (start, length).
#[cfg(windows)]
fn next_region(from: usize) -> Option<(usize, usize)> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_GUARD,
        PAGE_NOCACHE, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOMBINE, VirtualQuery,
    };
    let mut at = from;
    while at < 0x7FFF_FFFF_0000 {
        // SAFETY: plain query of our own address space.
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { VirtualQuery(at as *const _, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            return None;
        }
        let (start, len) = (mbi.BaseAddress as usize, mbi.RegionSize);
        let readable = mbi.Protect & (PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE) != 0
            && mbi.Protect & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE) == 0;
        if mbi.State == MEM_COMMIT && (mbi.Type == MEM_PRIVATE || mbi.Type == MEM_MAPPED) && readable {
            return Some((start, len));
        }
        at = start.checked_add(len)?;
    }
    None
}

#[cfg(not(windows))]
fn next_region(_from: usize) -> Option<(usize, usize)> {
    None
}

#[cfg(windows)]
fn lower_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: this thread's own priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
}

#[cfg(not(windows))]
fn lower_priority() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> RadioMenu {
        palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD).and_then(|h| h.radio_menu).expect("the build's facts")
    }

    #[test]
    fn the_switch() {
        for v in ["1", "on", " TRUE ", "yes"] {
            assert!(asked(Some(v)), "{v}");
        }
        for v in [None, Some("0"), Some("off"), Some("")] {
            assert!(!asked(v), "{v:?}");
        }
    }

    /// The game's hash as its own tables have it (the template's name is
    /// not known, but the method's own station name is).
    #[test]
    fn the_hash_is_the_games() {
        assert_eq!(joaat("vip_radio_custom"), 0xF60C_F1EA);
        assert_eq!(joaat("VIP_RADIO_CUSTOM"), 0xF60C_F1EA, "lower case first");
        assert_ne!(STATION_HASH, facts().template);
        assert_ne!(STATION_HASH, facts().donor_row);
        assert!(TITLE_KEYS.abs_diff(ARTIST_KEYS) >= KEYS, "the two key ranges do not overlap");
    }

    #[test]
    fn texts_are_cut_on_a_character_and_ended() {
        let mut room = [0xAAu8; 8];
        put_text(&mut room, "abc");
        assert_eq!(&room, b"abc\0\0\0\0\0");
        put_text(&mut room, "abcdefghij");
        assert_eq!(&room, b"abcdefg\0");
        put_text(&mut room, "abcdef\u{e9}");
        assert_eq!(&room, b"abcdef\0\0", "the two-byte letter does not fit whole");
    }

    /// The copy of a station: the runtime fields of a fresh one, its links
    /// into itself at its new place, its asset record ours.
    #[test]
    fn a_station_copy_is_fresh_and_points_at_itself() {
        let m = facts();
        let template: Vec<u8> = (0..m.station_size).map(|i| (i % 251) as u8 + 1).collect();
        let (page, asset) = (0x7000_0000usize, 0x7000_0700usize);
        let st = clone_station(&m, &template, page, asset);
        assert_eq!(st.len(), m.station_size);
        let q = |at: usize| u64::from_le_bytes(st[at..at + 8].try_into().unwrap());
        let d = |at: usize| u32::from_le_bytes(st[at..at + 4].try_into().unwrap());
        assert_eq!(q(0), page as u64);
        assert_eq!(q(0x18), (page + 0x20) as u64);
        assert_eq!(q(0x190), (page + 0x198) as u64);
        assert_eq!(q(0x268), (page + 0x270) as u64);
        assert_eq!(q(m.station_asset), asset as u64);
        assert_eq!(u16::from_le_bytes([st[8], st[9]]), 0xFFFF, "no sound id: the game gives one");
        assert_eq!(d(0x14), 0);
        assert!(st[0x20..0x120].iter().all(|&b| b == 0));
        assert_eq!(q(0x330), 0xFFFF_FFFF);
        assert_eq!((q(0x340), q(0x348)), (0x7F, 0x7F));
        assert_eq!(q(0x3A0), 0xBFF0_0000_0000_0000);
        assert!(st[0x3E7..0x60A].iter().all(|&b| b == 0));
        assert_eq!(d(0x61C), 0xFFFF_FFFF);
        assert_eq!(st[0x10], template[0x10], "the rest as the template has it");
    }

    #[test]
    fn an_asset_copy_is_cut_at_the_next_block_and_has_no_songs() {
        let m = facts();
        let mut a: Vec<u8> = (0..0x100).map(|i| (i % 200) as u8 + 1).collect();
        // The next block's header at 0x90.
        a[0x90..0x95].copy_from_slice(&[0x10, 0x55, 0xA0, 0xAA, 0xAA]);
        let c = clone_asset(&m, &a);
        assert_eq!(c.len(), m.asset_room);
        let d = |at: usize| u32::from_le_bytes(c[at..at + 4].try_into().unwrap());
        assert_eq!(d(8), STATION_HASH);
        assert_eq!(d(0x14), 0xFFFF_FFFF);
        assert_eq!(d(0x2C), 0xFFFF_FFFF, "no submix effect");
        assert!(c[0x18..0x2C].iter().chain(&c[0x30..0x90]).all(|&b| b == 0), "no songs, no references");
        assert!(c[0x90..].iter().all(|&b| b == 0), "nothing past the record");
        assert_eq!(&c[..8], &a[..8]);
        // A short record (none past 0x48) keeps what follows its header.
        let mut short: Vec<u8> = vec![7; 0x100];
        short[0x46..0x4B].copy_from_slice(&[0x10, 0, 0xA0, 0xAA, 0xAA]);
        let c = clone_asset(&m, &short);
        assert_eq!(&c[0x40..0x46], &[7; 6]);
        assert!(c[0x46..].iter().all(|&b| b == 0));
    }

    #[test]
    fn only_the_carriers_outgoing_song_is_silenced() {
        let (a, b) = (2.67f32.to_bits(), 2.16f32.to_bits());
        assert_eq!(outgoing(2, [1, 2], [a, b], 1, false), 1, "the next song started: the one from before goes quiet");
        assert_eq!(outgoing(2, [2, 1], [b, a], 1, false), 1, "whatever order they ran in");
        assert_eq!(outgoing(2, [1, 2], [a, a], 1, false), 0, "the same song: another radio of the station keeps ours");
        assert_eq!(outgoing(2, [1, 2], [a, b], 3, false), 0, "neither was playing before");
        assert_eq!(outgoing(2, [1, 2], [a, b], 0, false), 0, "nothing known from before");
        assert_eq!(outgoing(2, [1, 2], [a, b], 1, true), 0, "none of ours in between");
        assert_eq!(outgoing(3, [1, 2], [a, b], 1, false), 0, "three: keep all");
        assert_eq!(outgoing(1, [1, 0], [a, 0], 1, false), 0, "one alone");
        assert_eq!(outgoing(2, [1, 1], [a, b], 1, false), 0, "one wave player twice");
        assert_eq!(outgoing(2, [1, 2], [f32::NAN.to_bits(), b], 1, false), 0, "not a headroom");
        assert_eq!(outgoing(2, [1, 2], [a, 99f32.to_bits()], 1, false), 0, "not a headroom");
    }

    /// The text table's entries are found at 8-byte steps, a key followed by
    /// a zero and an object; others are passed over.
    #[test]
    fn text_entries_are_found_by_key() {
        let key = 0x6C6E_7C4Au32;
        let mut bytes = vec![0u8; 64];
        let put = |b: &mut Vec<u8>, at: usize, k: u32, z: u32, obj: u64| {
            b[at..at + 4].copy_from_slice(&k.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&z.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&obj.to_le_bytes());
        };
        put(&mut bytes, 0, key, 1, 0x1234_5678);
        put(&mut bytes, 16, key, 0, 0x2000_0000);
        put(&mut bytes, 36, key, 0, 0x3000_0000);
        put(&mut bytes, 48, key, 0, 0x10);
        let found: Vec<usize> = entries(&bytes, key).collect();
        assert_eq!(found, [0x2000_0000], "not after a non-zero, not off 8 bytes, not a small number");
    }

    /// A scan over memory of this process finds an entry whose object the
    /// check takes, also one across a chunk's edge.
    #[cfg(windows)]
    #[test]
    fn the_scan_finds_an_entry_in_memory() {
        let size = 3usize << 20;
        let region = alloc_page(size).unwrap();
        let key = 0x5EED_C0DEu32;
        let obj = region + 0x2000;
        let entry = region + (1 << 20) - 8;
        // SAFETY: our own fresh region.
        unsafe {
            ((entry) as *mut u32).write(key);
            ((entry + 4) as *mut u32).write(0);
            ((entry + 8) as *mut usize).write(obj);
        }
        let (found, read) = find_entry(key, |o| (o == obj).then_some(42));
        assert_eq!(found, Some((obj, 42)));
        assert!(read > 0);
        let (none, _) = find_entry(0x5EED_C0DF, |o| (o == obj).then_some(1));
        assert_eq!(none, None, "another key");
    }

    #[test]
    fn the_list_window() {
        assert!(window(141, 23));
        assert!(!window(255, 23), "no room for one more");
        assert!(!window(141, 25));
        assert!(!window(99, 20));
        assert!(!window(100, 19));
    }

    /// Memory of our own laid out as the game's radio object, its station
    /// list, wheel rows and stations: the station goes in at the wheel's
    /// end, the donor's row becomes ours, and a second look finds it there.
    #[cfg(windows)]
    #[test]
    fn our_station_joins_a_wheel_laid_out_as_the_games() {
        let m = facts();
        let leak = |n: usize| -> usize { Box::leak(vec![0u64; n.div_ceil(8)].into_boxed_slice()).as_mut_ptr() as usize };
        let put_q = |at: usize, v: usize| unsafe { (at as *mut usize).write_unaligned(v) };
        let put_d = |at: usize, v: u32| unsafe { (at as *mut u32).write_unaligned(v) };
        let get_q = |at: usize| unsafe { (at as *const usize).read_unaligned() };
        let get_d = |at: usize| unsafe { (at as *const u32).read_unaligned() };
        let (count, wheel) = (130usize, 22usize);
        let object = leak(0x1000);
        let rows = leak(0x18 * 40);
        put_q(object + m.rows, rows);
        put_d(object + m.row_count, 40);
        put_d(rows + 0x18 * 30, m.template);
        put_q(rows + 0x18 * 30 + 8, 0xC0FFEE);
        put_d(rows + 0x18 * 35, m.donor_row);
        put_d(rows + 0x18 * 35 + 4, 0x1234);
        let mut stations = vec![];
        for i in 0..count {
            let st = leak(m.station_size);
            let asset = leak(m.asset_room);
            put_q(st + m.station_asset, asset);
            put_d(asset + m.asset_hash, if i == 7 { m.template } else { 0x1000 + i as u32 });
            if i == 7 {
                for &(at, to) in m.station_links {
                    put_q(st + at, st + to);
                }
                // The next block's header past a short record.
                let header = [0x10u8, 0, 0xA0, 0xAA, 0xAA];
                unsafe { std::ptr::copy_nonoverlapping(header.as_ptr(), (asset + 0x80) as *mut u8, 5) };
            }
            put_q(object + m.list + 8 * i, st);
            stations.push(st);
        }
        put_d(object + m.count, count as u32);
        put_d(object + m.wheel, wheel as u32);
        let g = Game { base: 0, size: 0, object: 0, vtable: 0, current: 0, vehicle: 0, m };
        assert_eq!(ready(&g, object), Ok(()));
        let (page, slot, len) = insert(&g, object).unwrap();
        assert_eq!((slot, len), (wheel, wheel + 1));
        assert_eq!(get_q(object + m.list + 8 * wheel), page, "ours at the wheel's end");
        assert_eq!(get_q(object + m.list + 8 * count), stations[wheel], "the one it displaced at the list's end");
        assert_eq!((get_d(object + m.count), get_d(object + m.wheel)), (count as u32 + 1, wheel as u32 + 1));
        assert_eq!(get_d(object + m.changed), 1);
        assert_eq!(hash_of(&g, page), Some(STATION_HASH));
        assert_eq!(get_q(page), page, "its links point into itself");
        assert!(on_wheel(&g, object, page));
        row(&g, object).unwrap();
        assert_eq!(get_d(rows + 0x18 * 35), STATION_HASH);
        assert_eq!(get_d(rows + 0x18 * 35 + 4), m.donor_text);
        assert_eq!(get_q(rows + 0x18 * 35 + 8), 0xC0FFEE, "the template's icon");
        assert_eq!(get_d(object + m.changed), 0x0001_0001);
        assert!(ready(&g, object).is_err(), "not twice");
        assert_eq!(find_row(&g, object).map(|r| r.0), Some(rows + 0x18 * 35), "the row is found as ours again");
    }

    #[test]
    fn our_keys_wait_for_the_text_objects() {
        if TEXT_VTABLE.load(Ordering::Acquire) == 0 {
            assert_eq!(our_key(TITLE_KEYS), 0, "no song lines before the vtable is known");
        }
    }
}
