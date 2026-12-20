//! The car radio in the game (`palmline_radio`, `docs/radio.md`): the
//! player's song folders as stations, heard while the player sits in a
//! vehicle whose own radio is off.
//!
//! - What the game says comes from its radio object
//!   (`palmline_game::hooks::RadioState`, for the builds the table knows):
//!   after each in-game tick (`crate::hooks`' tick, on the game's update
//!   thread) the player's vehicle and the radio-on byte are read, each read
//!   through [`read`], which asks the address space first; the object is
//!   taken only while its first qword is the table's vtable. A build
//!   without the table's entry, or without the in-game tick: one line, and
//!   the radio stays off (the key then says so on screen). A failed check
//!   at run time: one line, and nothing plays while it fails.
//! - "Always" (`PALMLINE_RADIO_GAME_RADIO=any`) replaces the game's radio:
//!   while a station of ours is picked in a vehicle, the game's radio is
//!   switched off through its own script commands, and on again once ours
//!   is off ([`Replace`]), on the same thread after the tick.
//! - The tick itself tells the radio that the game runs: no tick for a
//!   moment (its pause menu, the map, a loading screen) holds the station.
//!   So does the F1 menu while it pauses the game.
//! - The key (`PALMLINE_RADIO_KEY`, `.` unless set) cycles the stations and
//!   off; it is taken from the game's input (`palmline_hle`'s gameinput).
//! - What the radio wants shown (the station, the song) is a short card in
//!   the game's menu look in the bottom left corner
//!   (`palmline_gpu::overlay::notice`, `palmline_gpu::overlay::look::card`).
//! - F1 > Mods (`crate::modmenu`) turns it on and off and changes its
//!   volume, how often the DJ speaks, its key and whether it gives way to
//!   the game's radio or replaces it, all at once ([`set_on`],
//!   [`set_volume`], [`set_dj_every`], [`set_key`], [`set_any`]). The menu
//!   keeps them in its own file
//!   (`palmline_hle::settings::kept`: `radio`, `radio_volume`,
//!   `radio_dj_every`, `radio_key`, `radio_game_radio`); a `PALMLINE_RADIO*`
//!   variable goes first and fixes its row. Off is the radio dropped: no
//!   thread, no key (the game has it again), no sound, nothing shown.
//! - `PALMLINE_RADIO_IN_MENU=1` (read at the start) puts the stations on
//!   the game's own radio wheel instead, as one station heard through the
//!   game's audio (`crate::radio_menu`); the key then picks which of ours
//!   that station plays. When that cannot go in, the radio plays on
//!   Palmline's own output as without the switch. Its row shows our own
//!   icon there unless `PALMLINE_RADIO_WHEEL_ICON=0` (`radio_menu::icon`).
//! - The spoken DJ (`palmline_radio::speech`): off for every station unless
//!   F1 > Mod settings turns it on for one (`radio_dj.<station>` in the
//!   menu's file, or `PALMLINE_RADIO_DJ_VOICE` for all); Piper and the voices
//!   where `PALMLINE_RADIO_PIPER` / `PALMLINE_RADIO_VOICES` (or the menu
//!   file's `radio_piper` / `radio_voices`) say, else in the radio folder's
//!   `_voice`. The language "auto" is Palmline's language (the one the game
//!   is given). While a station's DJ speaks, the game's clock is read every
//!   half minute for its time of day ([`CLOCK`]).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use palmline_gpu::overlay::{self, look::card::Card};
use palmline_hle::modules::gameinput;
use palmline_radio::lines::{Kind, Lang};
use palmline_radio::speech::{self, Choice};
use palmline_radio::{Notice, Output, Radio, Settings};

/// The key unless `PALMLINE_RADIO_KEY` names another: `.`, which neither
/// Palmline's keys nor the game's keyboard controls take (and the station
/// key of the series' earlier PC game).
pub(crate) const DEFAULT_KEY: u8 = 0xBE;

/// Each switch's variable and its key in the menu's own file.
pub(crate) const ON: (&str, &str) = ("PALMLINE_RADIO", "radio");
pub(crate) const VOLUME: (&str, &str) = ("PALMLINE_RADIO_VOLUME", "radio_volume");
pub(crate) const DJ_EVERY: (&str, &str) = ("PALMLINE_RADIO_DJ_EVERY", "radio_dj_every");
pub(crate) const KEY: (&str, &str) = ("PALMLINE_RADIO_KEY", "radio_key");
pub(crate) const GAME_RADIO: (&str, &str) = ("PALMLINE_RADIO_GAME_RADIO", "radio_game_radio");
pub(crate) const PIPER: (&str, &str) = ("PALMLINE_RADIO_PIPER", "radio_piper");
pub(crate) const VOICES: (&str, &str) = ("PALMLINE_RADIO_VOICES", "radio_voices");
pub(crate) const VOICE_EN: (&str, &str) = ("PALMLINE_RADIO_VOICE_EN", "radio_voice_en");
pub(crate) const VOICE_DE: (&str, &str) = ("PALMLINE_RADIO_VOICE_DE", "radio_voice_de");
pub(crate) const DUCK: (&str, &str) = ("PALMLINE_RADIO_DUCK_DB", "radio_duck_db");
/// The broadcast sound over the DJ's lines (on unless `0`).
pub(crate) const DJ_FX: (&str, &str) = ("PALMLINE_RADIO_DJ_FX", "radio_dj_fx");
/// The speaker of a voice of many people (`de_DE-mls-medium`), by its number.
pub(crate) const DJ_SPEAKER: (&str, &str) = ("PALMLINE_RADIO_DJ_SPEAKER", "radio_dj_speaker");
/// The spoken DJ for every station alike; each station's own is the menu file's
/// [`DJ_STATION`]`<station>`.
pub(crate) const DJ_VOICE: (&str, &str) = ("PALMLINE_RADIO_DJ_VOICE", "radio_dj_voice");
pub(crate) const DJ_STATION: &str = "radio_dj.";
const SWITCHES: [(&str, &str); 15] = [
    ON,
    VOLUME,
    DJ_EVERY,
    KEY,
    GAME_RADIO,
    crate::radio_menu::IN_MENU,
    crate::radio_menu::icon::SWITCH,
    PIPER,
    VOICES,
    VOICE_EN,
    VOICE_DE,
    DUCK,
    DJ_VOICE,
    DJ_FX,
    DJ_SPEAKER,
];

/// The menu file's key of a station's spoken DJ (`=` would end the key: `_` instead).
pub(crate) fn dj_key(station: &str) -> String {
    format!("{DJ_STATION}{}", station.replace(['=', '\r', '\n'], "_"))
}

/// A station's spoken DJ as set: `PALMLINE_RADIO_DJ_VOICE` for all, else its own in the menu file; off.
pub(crate) fn station_choice(station: &str) -> Choice {
    if let Some(c) = switch(DJ_VOICE.0).and_then(|v| Choice::parse(&v)) {
        return c;
    }
    palmline_hle::settings::kept(&dj_key(station)).and_then(|v| Choice::parse(&v)).unwrap_or_default()
}

/// The language "auto" speaks: Palmline's, where the DJ speaks it, else English.
fn auto_lang() -> Lang {
    Lang::from_tag(palmline_core::i18n::language()).unwrap_or(Lang::En)
}

/// The radio object's place in this build, made absolute.
struct Reader {
    base: usize,
    object: usize,
    vtable: usize,
    station: usize,
    on: usize,
    vehicle: usize,
}

/// What the start found, for the menu and for turning the radio on later.
struct Setup {
    /// Where the stations are; none without a data folder.
    root: Option<PathBuf>,
    /// Why the radio cannot play in this run (no data folder, a build it does not know).
    why_not: Option<String>,
    /// Where the spoken DJ's Piper and voices are (none without a data folder).
    speech: Option<speech::Config>,
}

/// What the radio runs with now (the menu changes it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub on: bool,
    pub volume: u32,
    pub dj_every: u32,
    pub key: u8,
    pub any: bool,
    /// How far the songs go down under the DJ, in dB.
    pub duck_db: u32,
    /// The DJ's lines made with the broadcast sound.
    pub dj_fx: bool,
}

static SETUP: OnceLock<Setup> = OnceLock::new();
static WANTED: Mutex<Option<Wanted>> = Mutex::new(None);
static RADIO: Mutex<Option<Arc<Radio>>> = Mutex::new(None);
static READER: OnceLock<Reader> = OnceLock::new();
/// The game's command that answers the hour of its clock (`GET_CLOCK_HOURS`), checked against
/// this build's image; read while a station's DJ speaks, for its time of day.
static CLOCK: OnceLock<usize> = OnceLock::new();
/// Why the radio does not run in this build, for the key's notice.
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);
/// The last state logged (bits: vehicle, on, station; 0xFF none yet, 0xFE the check failed).
static LOGGED: AtomicU8 = AtomicU8::new(0xFF);

fn lock<T>(m: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A switch's value: its variable's, else the menu's own file's.
fn switch(name: &str) -> Option<String> {
    if let Some(v) = std::env::var(name).ok().filter(|v| !v.trim().is_empty()) {
        return Some(v);
    }
    let (_, key) = SWITCHES.iter().find(|(var, _)| *var == name)?;
    palmline_hle::settings::kept(key)
}

/// The key a name stands for, or the default (said once in the log).
fn key_of(name: Option<String>) -> u8 {
    match name {
        Some(name) => gameinput::key_by_name(&name).unwrap_or_else(|| {
            tracing::warn!("radio: PALMLINE_RADIO_KEY={name} is no key name; {} is used", gameinput::key_name(DEFAULT_KEY));
            DEFAULT_KEY
        }),
        None => DEFAULT_KEY,
    }
}

/// Starts the radio for the build at `base` (`size` bytes mapped), with
/// stations in `<data_dir>/radio` unless `PALMLINE_RADIO_DIR` names
/// another folder. Call before the title runs, after the in-game tick's hook
/// and the settings (`palmline_hle::settings::load`).
pub fn start(blake3_hex: &str, base: usize, size: usize, data_dir: &Path) {
    gameinput::set_app_key(0, pressed);
    // `PALMLINE_RADIO` is read apart: off, the rest is still read for the menu.
    let settings = Settings::read(|name| if name == ON.0 { None } else { switch(name) }, Some(data_dir));
    let on = !palmline_radio::off_asked(switch(ON.0).as_deref());
    let key = key_of(switch(KEY.0));
    let mut wanted = Wanted {
        on,
        volume: palmline_radio::VOLUME,
        dj_every: palmline_radio::DJ_EVERY,
        key,
        any: false,
        duck_db: palmline_radio::DUCK_DB,
        dj_fx: true,
    };
    let settings = match settings {
        Ok(mut s) => {
            wanted = Wanted {
                volume: s.volume,
                dj_every: s.dj_every,
                any: s.ignore_game_radio,
                duck_db: s.duck_db,
                dj_fx: s.speech.fx,
                ..wanted
            };
            s.speech.auto_lang = auto_lang();
            s
        }
        Err(why) => {
            tracing::info!("radio: {why}");
            let _ = SETUP.set(Setup { root: None, why_not: Some(why), speech: None });
            *lock(&WANTED) = Some(wanted);
            return;
        }
    };
    *lock(&WANTED) = Some(wanted);
    if let Ok(list) = crate::hooks::verified_commands(blake3_hex, base, size)
        && let Some(v) = list.iter().find(|v| v.hash == palmline_game::commands::GET_CLOCK_HOURS)
    {
        let _ = CLOCK.set(v.address);
    }
    let state = palmline_game::hooks::hooks(blake3_hex)
        .and_then(|h| h.radio_state)
        .filter(|r| r.object % 8 == 0 && r.object + 8 <= size && r.vtable + 8 <= size);
    let why_not = match (state, crate::hooks::ingame_tick_hooked()) {
        (None, _) => Some("this game build has no radio state in the table"),
        (_, false) => Some("the in-game tick is not hooked for this build"),
        _ => None,
    };
    let _ = SETUP.set(Setup {
        root: Some(settings.root.clone()),
        why_not: why_not.map(str::to_owned),
        speech: Some(settings.speech.clone()),
    });
    if let Some(r) = state.filter(|_| why_not.is_none()) {
        let _ = READER.set(Reader {
            base,
            object: base + r.object,
            vtable: base + r.vtable,
            station: r.station,
            on: r.on,
            vehicle: r.vehicle,
        });
        arm_switch(blake3_hex, base, size);
    }
    if !on {
        tracing::info!("radio: off (PALMLINE_RADIO=0 or F1 > Mods); F1 > Mods turns it on");
        return;
    }
    if let Some(why) = why_not {
        if palmline_radio::scan::stations(&settings.root).is_empty() {
            tracing::info!("radio: no stations in {}; nothing plays", settings.root.display());
            return;
        }
        tracing::warn!("radio: off: {why} (the key {} says so on screen)", gameinput::key_name(key));
        UNAVAILABLE.store(true, Ordering::Release);
        gameinput::set_app_key_vk(key);
        return;
    }
    if crate::radio_menu::asked(switch(crate::radio_menu::IN_MENU.0).as_deref())
        && let Err(why) = crate::radio_menu::install(
            blake3_hex,
            base,
            size,
            crate::radio_menu::icon::wanted(switch(crate::radio_menu::icon::SWITCH.0).as_deref()),
        )
    {
        tracing::warn!("radio: not on the game's radio wheel ({why}); it plays on Palmline's own output instead");
    }
    if let Err(why) = launch(settings, key) {
        tracing::info!("radio: {why}; nothing plays");
    }
}

/// Starts the radio's threads with `settings`, gives it the key `key` and logs what plays.
fn launch(settings: Settings, key: u8) -> Result<(), String> {
    let (dir, dj_every, volume, any) = (settings.root.clone(), settings.dj_every, settings.volume, settings.ignore_game_radio);
    let speech_config = settings.speech.clone();
    let output = crate::radio_menu::feed().map_or(Output::System, Output::Game);
    let radio = Radio::start_with(settings, notify, output)?;
    let heard = if radio.in_game() {
        "as one station on the game's radio wheel, through the game's audio at the game's radio volume".to_owned()
    } else {
        format!("in a vehicle {}; volume {volume}", if any { always() } else { "while the game's own radio is off" })
    };
    tracing::info!(
        "radio: {} stations in {} ({}); {} cycles them{} (now {}); DJ or jingle every {} songs; heard {heard}",
        radio.names().len(),
        dir.display(),
        radio.names().join(", "),
        gameinput::key_name(key),
        if radio.in_game() { "" } else { " and off" },
        radio.picked().map_or_else(|| "off".to_owned(), |n| format!("\"{n}\"")),
        if dj_every == 0 { "never".to_owned() } else { dj_every.to_string() },
    );
    let mut speaking = Vec::new();
    for name in radio.names() {
        let choice = station_choice(name);
        radio.set_dj_voice(name, choice);
        if choice != Choice::Off {
            speaking.push(format!("\"{name}\" ({})", choice.as_text()));
        }
    }
    if !speaking.is_empty() {
        tracing::info!(
            "radio: the DJ speaks on {}; its lines are made in the background (Piper {}, voices in {})",
            speaking.join(", "),
            speech_config.piper.display(),
            speech_config.voices.display()
        );
    }
    *lock(&RADIO) = Some(Arc::new(radio));
    gameinput::set_app_key_vk(key);
    Ok(())
}

/// The radio running now, if it does.
fn running() -> Option<Arc<Radio>> {
    lock(&RADIO).clone()
}

/// How often the game's radio object is read: the mixer needs to know
/// within its 300 ms that the game still ticks, and a vehicle entered is
/// heard a tenth of a second later at most.
const READ_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// After each in-game tick, on the game's update thread; reads the game at
/// most every [`READ_EVERY`]. Nothing while the radio is off, unless the
/// game's radio is still to be switched on again ([`Replace`]).
pub(crate) fn tick() {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let Some(r) = READER.get() else { return };
    let radio = running();
    let switch = SWITCH.get();
    if radio.is_none() && (switch.is_none() || lock(&REPLACE).silenced.is_none()) {
        return;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        if last.is_some_and(|t| now.duration_since(t) < READ_EVERY) {
            return;
        }
        *last = Some(now);
    }
    let state = game_state(r);
    // On the game's radio wheel: heard while the game plays our station
    // there; the game's radio is never switched (ours is one of its stations).
    let in_game = radio.as_ref().is_some_and(|r| r.in_game());
    if let (Some(switch), Some((vehicle, on, _)), false) = (switch, state, in_game) {
        let replace = radio.as_ref().is_some_and(|r| r.ignore_game_radio() && r.picked().is_some());
        let turn = lock(&REPLACE).step(replace, vehicle, on);
        if let Some(turn) = turn {
            turn_game_radio(switch, turn);
        }
    }
    let Some(radio) = radio else { return };
    game_hour(&radio);
    let (vehicle, on, _) = state.unwrap_or((0, false, false));
    if in_game {
        // Heard while the game plays our station; the DJ's turns wait while
        // that is only a car in the world (the player on foot beside it).
        let (heard, players) = crate::radio_menu::tick(Some(&*radio)).unwrap_or((false, false));
        radio.game(heard, false);
        radio.set_listening(players && vehicle != 0);
    } else {
        radio.game(vehicle != 0, on);
    }
    radio.hold(palmline_hle::settings::pause_wanted());
    let code = match state {
        Some((v, o, s)) => u8::from(v != 0) | u8::from(o) << 1 | u8::from(s) << 2,
        None => 0xFE,
    };
    if LOGGED.swap(code, Ordering::Relaxed) != code {
        let yes = |b: bool| if b { "yes" } else { "no" };
        match state {
            Some((v, o, s)) => tracing::info!(
                "radio: game state: in a vehicle {}, game radio on {}, game station set {}",
                yes(v != 0),
                yes(o),
                yes(s)
            ),
            None => tracing::warn!(
                "radio: the game's radio object at title+{:#x} is not the expected one (its vtable is not title+{:#x}): \
                 nothing plays while that lasts",
                r.object - r.base,
                r.vtable - r.base
            ),
        }
    }
}

/// How often the game's clock is read while a station's DJ speaks.
const CLOCK_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// On the update thread after the tick: the hour of the game's clock for the
/// DJ's time of day, every [`CLOCK_EVERY`] while a station's DJ speaks and the
/// build's command is checked; an answer out of 0 to 23 is not taken.
fn game_hour(radio: &Radio) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let Some(&handler) = CLOCK.get() else { return };
    if !radio.dj_speaks() {
        return;
    }
    {
        let mut last = lock(&LAST);
        let now = std::time::Instant::now();
        if last.is_some_and(|t| now.duration_since(t) < CLOCK_EVERY) {
            return;
        }
        *last = Some(now);
    }
    // SAFETY: a handler of `GET_CLOCK_HOURS` (no slots, one int answer) the
    // running image proved at the start, on the title's update thread right
    // after its in-game tick, as the multiplayer world's clock reads it.
    let hour = unsafe { palmline_modhost::command::call(handler, &[], 1) }.ok().map(|r| r[0] as u32 as i32);
    radio.set_game_hour(hour.filter(|h| (0..24).contains(h)).map(|h| h as u8));
}

// ------------------------------------------------------------------ the menu

/// The radio as F1 > Mods shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub wanted: Wanted,
    /// Its threads run.
    pub running: bool,
    /// Why it cannot play in this run, if so.
    pub why_not: Option<String>,
    pub root: Option<PathBuf>,
    /// The stations in `root` (the running radio's, else as the folder has them now).
    pub stations: usize,
}

/// What the menu shows of the radio; none before [`start`].
pub(crate) fn status() -> Option<Status> {
    let wanted = (*lock(&WANTED))?;
    let setup = SETUP.get()?;
    let radio = running();
    let stations = match (&radio, &setup.root) {
        (Some(r), _) => r.names().len(),
        (None, Some(root)) => palmline_radio::scan::stations(root).len(),
        (None, None) => 0,
    };
    Some(Status { wanted, running: radio.is_some(), why_not: setup.why_not.clone(), root: setup.root.clone(), stations })
}

/// Changes what the radio runs with by `f`; none before [`start`].
fn change(f: impl FnOnce(&mut Wanted)) -> Option<Wanted> {
    let mut guard = lock(&WANTED);
    let w = guard.as_mut()?;
    f(w);
    Some(*w)
}

/// Turns the radio on or off at once, and keeps it for the next start. Off: the radio is
/// dropped (its threads end, nothing is shown, the game has its key again). On: it starts again
/// on a thread of its own (the folder is read anew). A note when it cannot play.
pub(crate) fn set_on(on: bool) -> Option<String> {
    let w = change(|w| w.on = on)?;
    palmline_hle::settings::ask_kept(ON.1, (!on).then_some("0"));
    if !on {
        stop();
        tracing::info!("radio: off (F1 > Mods)");
        return None;
    }
    let setup = SETUP.get()?;
    let Some(root) = setup.root.clone() else {
        return setup.why_not.clone();
    };
    if running().is_some() {
        return None;
    }
    if palmline_radio::scan::stations(&root).is_empty() {
        tracing::info!("radio: no stations in {}; nothing plays", root.display());
        return Some(palmline_core::i18n::format("modmenu.radio.no_stations", &[&root.display()]));
    }
    if READER.get().is_none() {
        // A build it does not know: the key says so, as at the start.
        UNAVAILABLE.store(true, Ordering::Release);
        gameinput::set_app_key_vk(w.key);
        return Some(palmline_core::i18n::text("radio.unavailable").to_owned());
    }
    let mut speech = setup.speech.clone().unwrap_or_else(|| speech::Config::in_root(&root));
    speech.auto_lang = auto_lang();
    speech.voice_en = switch(VOICE_EN.0);
    speech.voice_de = switch(VOICE_DE.0);
    speech.fx = w.dj_fx;
    let settings = Settings { root, dj_every: w.dj_every, volume: w.volume, ignore_game_radio: w.any, duck_db: w.duck_db, speech };
    let spawned = std::thread::Builder::new().name("radio: start".into()).spawn(move || {
        // Turned off again meanwhile: nothing starts.
        if !lock(&WANTED).is_some_and(|w| w.on) {
            return;
        }
        match launch(settings, w.key) {
            Ok(()) if !lock(&WANTED).is_some_and(|w| w.on) => stop(),
            Ok(()) => {}
            Err(why) => tracing::info!("radio: {why}; nothing plays"),
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("radio: not started: {e}");
    }
    None
}

/// The radio dropped: its threads end, nothing is shown, the game has its key again.
fn stop() {
    gameinput::set_app_key_vk(0);
    UNAVAILABLE.store(false, Ordering::Release);
    if lock(&RADIO).take().is_some() {
        overlay::notice(None);
    }
}

/// The volume (0 to 100), at once, kept for the next start.
pub(crate) fn set_volume(percent: u32) {
    let percent = percent.min(100);
    if change(|w| w.volume = percent).is_none() {
        return;
    }
    if let Some(r) = running() {
        r.set_volume(percent);
    }
    let text = percent.to_string();
    palmline_hle::settings::ask_kept(VOLUME.1, (percent != palmline_radio::VOLUME).then_some(text.as_str()));
    tracing::info!("radio: volume {percent} (F1 > Mods)");
}

/// A DJ clip or jingle after this many songs (0 never), from the next song's end on; kept.
pub(crate) fn set_dj_every(every: u32) {
    if change(|w| w.dj_every = every).is_none() {
        return;
    }
    if let Some(r) = running() {
        r.set_dj_every(every);
    }
    let text = every.to_string();
    palmline_hle::settings::ask_kept(DJ_EVERY.1, (every != palmline_radio::DJ_EVERY).then_some(text.as_str()));
    tracing::info!("radio: DJ or jingle every {every} songs (F1 > Mods)");
}

/// Whether the radio replaces the game's radio ("always"), at once; kept.
pub(crate) fn set_any(any: bool) {
    if change(|w| w.any = any).is_none() {
        return;
    }
    if let Some(r) = running() {
        r.set_ignore_game_radio(any);
    }
    palmline_hle::settings::ask_kept(GAME_RADIO.1, any.then_some("any"));
    tracing::info!("radio: heard in a vehicle {} (F1 > Mods)", if any { always() } else { "while the game's radio is off" });
}

/// What "always" does in this run, for the log.
fn always() -> &'static str {
    if SWITCH.get().is_some() {
        "in place of the game's radio, which is switched off meanwhile (PALMLINE_RADIO_GAME_RADIO=any)"
    } else {
        "beside the game's radio, whatever it does (PALMLINE_RADIO_GAME_RADIO=any; its switch is not proven in this build)"
    }
}

/// The key for the next station, at once (while the radio runs, or says it cannot); kept.
pub(crate) fn set_key(vk: u8) {
    if vk == 0 || change(|w| w.key = vk).is_none() {
        return;
    }
    if running().is_some() || UNAVAILABLE.load(Ordering::Acquire) {
        gameinput::set_app_key_vk(vk);
    }
    let name = gameinput::key_name(vk);
    palmline_hle::settings::ask_kept(KEY.1, (vk != DEFAULT_KEY).then_some(name.as_str()));
    tracing::info!("radio: {name} picks the next station (F1 > Mods)");
}

/// The spoken DJ as F1 > Mod settings shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DjStatus {
    /// Each station and whether its DJ speaks (the running radio's stations, else the folder's).
    pub stations: Vec<(String, Choice)>,
    /// `PALMLINE_RADIO_DJ_VOICE` (or its key in the menu's file) sets all.
    pub fixed_all: bool,
    pub piper: PathBuf,
    pub piper_found: bool,
    pub voices_dir: PathBuf,
    /// The voices found of English and of German, and the one each speaks with.
    pub voices: [(Vec<String>, Option<String>); 2],
    /// How far the lines are, while the radio runs.
    pub progress: Option<speech::Status>,
}

/// What the menu shows of the spoken DJ; none before [`start`] or without a radio folder.
pub(crate) fn dj_status() -> Option<DjStatus> {
    let setup = SETUP.get()?;
    let root = setup.root.as_ref()?;
    let config = setup.speech.clone().unwrap_or_else(|| speech::Config::in_root(root));
    let radio = running();
    let names: Vec<String> = match &radio {
        Some(r) => r.names().to_vec(),
        None => palmline_radio::scan::stations(root).into_iter().map(|s| s.name).collect(),
    };
    let stations = names.into_iter().map(|n| (n.clone(), station_choice(&n))).collect();
    let found = speech::voices(&config.voices);
    let mut now = config.clone();
    now.voice_en = switch(VOICE_EN.0);
    now.voice_de = switch(VOICE_DE.0);
    let of = |lang: Lang| {
        let names: Vec<String> = found.iter().filter(|v| v.lang == lang).map(|v| v.name.clone()).collect();
        (names, speech::voice_for(&now, &found, lang).map(|v| v.name.clone()))
    };
    Some(DjStatus {
        stations,
        fixed_all: switch(DJ_VOICE.0).is_some(),
        piper_found: speech::program(&config.piper).is_some(),
        piper: config.piper.clone(),
        voices_dir: config.voices.clone(),
        voices: [of(Lang::En), of(Lang::De)],
        progress: radio.map(|r| r.speech_status()),
    })
}

/// Whether the DJ of `station` speaks, and in which language, at once; kept.
pub(crate) fn set_dj_voice(station: &str, choice: Choice) {
    palmline_hle::settings::ask_kept(&dj_key(station), (choice != Choice::Off).then_some(choice.as_text()));
    if let Some(r) = running() {
        r.set_dj_voice(station, choice);
    }
    tracing::info!("radio: \"{station}\": the DJ speaks {} (F1 > Mods)", choice.as_text());
}

/// The voice the DJ speaks `lang` with (a voice file's name), at once; kept.
pub(crate) fn set_voice(lang: Lang, name: &str) {
    let key = if lang == Lang::En { VOICE_EN.1 } else { VOICE_DE.1 };
    palmline_hle::settings::ask_kept(key, Some(name));
    if let Some(r) = running() {
        r.set_voice(lang, Some(name));
    }
    tracing::info!("radio: the DJ speaks {} with {name} (F1 > Mods)", lang.tag());
}

/// How far the songs go down under the DJ, in dB, from the next line on; kept.
pub(crate) fn set_duck(db: u32) {
    let db = db.clamp(palmline_radio::DUCK_LEAST, palmline_radio::DUCK_MOST);
    if change(|w| w.duck_db = db).is_none() {
        return;
    }
    if let Some(r) = running() {
        r.set_duck_db(db);
    }
    let text = db.to_string();
    palmline_hle::settings::ask_kept(DUCK.1, (db != palmline_radio::DUCK_DB).then_some(text.as_str()));
    tracing::info!("radio: the songs go down {db} dB under the DJ (F1 > Mods)");
}

/// Whether the DJ's lines get the broadcast sound, from the next lines made on; kept.
pub(crate) fn set_dj_fx(on: bool) {
    if change(|w| w.dj_fx = on).is_none() {
        return;
    }
    if let Some(r) = running() {
        r.set_dj_fx(on);
    }
    palmline_hle::settings::ask_kept(DJ_FX.1, (!on).then_some("0"));
    tracing::info!("radio: the DJ's broadcast sound {} (F1 > Mods)", if on { "on" } else { "off" });
}

/// Plays a DJ line of `kind` now, for the menu; the note it shows.
pub(crate) fn preview(kind: Kind) -> String {
    let Some(radio) = running() else { return palmline_core::i18n::text("modmenu.radio.preview.off").to_owned() };
    match radio.preview(kind) {
        Ok(text) => {
            tracing::info!("radio: DJ line heard from the menu: {text}");
            palmline_core::i18n::format("modmenu.radio.preview.playing", &[&text])
        }
        Err(why) => palmline_core::i18n::format("modmenu.radio.preview.none", &[&why]),
    }
}

/// The player's vehicle (its address, 0 on foot), the radio-on byte and
/// whether a station plays for the player; `None` when the object fails its
/// check. No object yet (the game's start, a loading screen): on foot.
fn game_state(r: &Reader) -> Option<(usize, bool, bool)> {
    let object = read::<usize>(r.object)?;
    if object == 0 {
        return Some((0, false, false));
    }
    if read::<usize>(object)? != r.vtable {
        return None;
    }
    let vehicle = read::<usize>(object + r.vehicle)?;
    let on = read::<u8>(object + r.on)?;
    let station = read::<usize>(object + r.station)?;
    Some((vehicle, on == 1, station != 0))
}

// ------------------------------------------------- "always": in place of the game's radio

/// The game's own script commands that switch the player's vehicle radio
/// off and on again (one bool slot each, 0 as the game passes it; on
/// answers a bool). The game's race script calls them so: off when the
/// race's station is "off", on otherwise; both act on the radio of the
/// vehicle the radio object names ([`Reader::vehicle`]). Names and hashes
/// from VISE's native table, what they do from OpenRage's reading of the
/// executable (NOTICE.md); a handler is taken only once the running image
/// proves it (`crate::hooks::catalog_proven`).
const TURN_PLAYER_RADIO_OFF: u64 = 0xCCF4_C8D9_84F8_8D22;
const TURN_PLAYER_RADIO_ON: u64 = 0x5F75_7FE3_CEA9_DC72;

/// The proven handlers of [`TURN_PLAYER_RADIO_OFF`] and [`TURN_PLAYER_RADIO_ON`].
struct Switch {
    off: usize,
    on: usize,
}

static SWITCH: OnceLock<Switch> = OnceLock::new();
static REPLACE: Mutex<Replace> = Mutex::new(Replace { silenced: None, was_on: false });

/// Takes the game's radio switch from the commands the image at `base`
/// proves; without both, "always" plays beside the game's radio (said once).
fn arm_switch(blake3_hex: &str, base: usize, size: usize) {
    let (proven, _) = crate::hooks::catalog_proven(blake3_hex, base, size);
    let at = |hash: u64| proven.iter().find(|&&(h, _)| h == hash).map(|&(_, address)| address);
    match (at(TURN_PLAYER_RADIO_OFF), at(TURN_PLAYER_RADIO_ON)) {
        (Some(off), Some(on)) => {
            let _ = SWITCH.set(Switch { off, on });
        }
        _ => tracing::warn!(
            "radio: the game's commands that switch its radio are not proven in this build: with \"always\" \
             (PALMLINE_RADIO_GAME_RADIO=any) the station plays beside the game's radio, not in its place"
        ),
    }
}

/// What to ask of the game's radio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Off,
    On,
}

/// "Always" (`PALMLINE_RADIO_GAME_RADIO=any`) replaces the game's radio:
/// while a station of ours is picked and the player sits in a vehicle, the
/// game's radio is switched off whenever it comes on; once ours is off
/// again (the key's "off", F1 > Mods, the other mode), the radio of the
/// vehicle we switched off is switched on again, as the game had it, now or
/// when the player is back in that vehicle. A vehicle whose radio was off
/// already is left as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Replace {
    /// The vehicle (its address) whose radio we switched off and not yet on again.
    silenced: Option<usize>,
    /// The game's radio was on at the reading before.
    was_on: bool,
}

impl Replace {
    /// One reading of the game: `replace` (a station of ours is picked with
    /// "always"), the player's `vehicle` (0 on foot) and its radio-on byte.
    /// The game's radio is switched off when it was on in a vehicle not
    /// switched yet, or came on again; a switch that changes nothing is not
    /// asked again until the radio comes on anew.
    fn step(&mut self, replace: bool, vehicle: usize, on: bool) -> Option<Turn> {
        let came_on = on && !self.was_on;
        self.was_on = on;
        if vehicle == 0 {
            return None;
        }
        if replace {
            if on && (came_on || self.silenced != Some(vehicle)) {
                self.silenced = Some(vehicle);
                return Some(Turn::Off);
            }
            return None;
        }
        if self.silenced == Some(vehicle) {
            self.silenced = None;
            // Switched on meanwhile (the player, the game): nothing to give back.
            return (!on).then_some(Turn::On);
        }
        None
    }
}

/// Asks the game's radio `turn`, on the update thread after the in-game tick.
fn turn_game_radio(switch: &Switch, turn: Turn) {
    let (handler, results, what) = match turn {
        Turn::Off => (switch.off, 0, "off, our station plays in its place"),
        Turn::On => (switch.on, 1, "on again, as the game had it"),
    };
    // SAFETY: a handler the running image proved by its hash, given the one
    // bool slot it reads (0, as the game's own script passes it), on the
    // title's update thread right after its in-game tick.
    match unsafe { palmline_modhost::command::call(handler, &[0], results) } {
        Ok(_) => tracing::info!("radio: the game's radio switched {what}"),
        Err(e) => tracing::warn!("radio: the game's radio was not switched ({e:?})"),
    }
}

/// A value at `address`, or `None` where it cannot be read. Nothing below
/// the first 64 KiB is read.
///
/// Read by `ReadProcessMemory` on this process, which fails where the
/// memory is not readable, and costs a call: `VirtualQuery` (as before)
/// works out the extent of the region around the address, and in the
/// title's huge regions that walk took milliseconds a call, several a
/// frame (the frame rate halved with the radio on).
pub(crate) fn read<T: Copy>(address: usize) -> Option<T> {
    if address < 0x1_0000 || address.checked_add(size_of::<T>()).is_none() {
        return None;
    }
    read_here(address)
}

#[cfg(windows)]
fn read_here<T: Copy>(address: usize) -> Option<T> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut done = 0usize;
    // SAFETY: copies `size_of::<T>()` bytes of this process into `value`;
    // the call fails, writing nothing it reports as done, where they cannot
    // be read.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), address as *const _, value.as_mut_ptr().cast(), size_of::<T>(), &mut done)
    };
    // SAFETY: all its bytes were written; the values read here (addresses,
    // bytes) are valid for any bit pattern.
    (ok != 0 && done == size_of::<T>()).then(|| unsafe { value.assume_init() })
}

#[cfg(not(windows))]
fn read_here<T: Copy>(_address: usize) -> Option<T> {
    None
}

/// The key, on the input's poll thread.
fn pressed() {
    if let Some(radio) = running() {
        radio.cycle();
    } else if UNAVAILABLE.load(Ordering::Acquire) {
        overlay::notice(Some(Card { notes: vec![palmline_core::i18n::text("radio.unavailable").to_owned()], ..card(String::new()) }));
        let _ = std::thread::Builder::new().name("radio: notice".into()).spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(3));
            overlay::notice(None);
        });
    }
}

/// What the radio wants shown, from its mixer's thread.
fn notify(notice: Option<&Notice>) {
    let Some(n) = notice else {
        overlay::notice(None);
        return;
    };
    let card = match n {
        Notice::Picked { station: name, game_radio_on } => {
            let mut c = card(clip(name));
            if *game_radio_on {
                c.notes.push(palmline_core::i18n::text("radio.game_radio_on").to_owned());
            }
            c
        }
        Notice::Off => card(palmline_core::i18n::text("radio.off").to_owned()),
        Notice::Song { station: name, song } => Card { notes: vec![clip(song)], ..card(clip(name)) },
    };
    overlay::notice(Some(card));
}

/// The longest a name or song line shows (the card fits it to its width too).
const LONGEST: usize = 52;

/// The radio's card: its name over `title` (a station, "Radio off").
fn card(title: String) -> Card {
    Card { kicker: palmline_core::i18n::text("modmenu.builtin.radio").to_owned(), title, ..Card::default() }
}

/// `text` cut to [`LONGEST`] columns, with `...` where it was cut.
fn clip(text: &str) -> String {
    let width = palmline_core::i18n::char_width;
    if text.chars().map(width).sum::<usize>() <= LONGEST {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        if used + width(c) > LONGEST - 3 {
            break;
        }
        used += width(c);
        out.push(c);
    }
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut() {
        assert_eq!(clip("short"), "short");
        let long = "x".repeat(80);
        let cut = clip(&long);
        assert_eq!(cut.len(), LONGEST);
        assert!(cut.ends_with("..."));
    }

    #[test]
    fn nothing_is_read_below_the_first_64_kib() {
        assert_eq!(read::<u64>(0), None);
        assert_eq!(read::<u64>(0x8000), None);
        let here = 0x1234_5678_9abc_def0u64;
        assert_eq!(read::<u64>(&here as *const u64 as usize), Some(here));
    }

    fn fresh() -> Replace {
        Replace { silenced: None, was_on: false }
    }

    /// "Always": the game's radio goes off while ours plays in a vehicle,
    /// and on again when ours is off, in that vehicle.
    #[test]
    fn always_switches_the_game_radio_off_and_back_on() {
        let (car, mut r) = (0x1000usize, fresh());
        assert_eq!(r.step(true, 0, false), None, "on foot: nothing");
        assert_eq!(r.step(true, car, true), Some(Turn::Off), "in, the game's radio on: off");
        assert_eq!(r.step(true, car, true), None, "a switch that changed nothing is not asked again");
        assert_eq!(r.step(true, car, false), None);
        assert_eq!(r.step(true, car, true), Some(Turn::Off), "on again (the player, the game): off again");
        assert_eq!(r.step(true, car, false), None);
        assert_eq!(r.step(false, car, false), Some(Turn::On), "ours off: the game's back");
        assert_eq!(r.step(false, car, true), None);
        assert_eq!(r, Replace { silenced: None, was_on: true });
    }

    /// A vehicle whose radio was off stays off, whatever ours does.
    #[test]
    fn a_game_radio_that_was_off_is_left_off() {
        let (car, mut r) = (0x1000usize, fresh());
        assert_eq!(r.step(true, car, false), None);
        assert_eq!(r.step(false, car, false), None);
        assert_eq!(r.silenced, None);
    }

    /// Ours turned off on foot: the vehicle switched off gets its radio back
    /// when the player is in it again; another vehicle is not touched.
    #[test]
    fn the_radio_comes_back_in_the_vehicle_it_was_taken_from() {
        let (car, other, mut r) = (0x1000usize, 0x2000usize, fresh());
        assert_eq!(r.step(true, car, true), Some(Turn::Off));
        assert_eq!(r.step(true, 0, false), None, "out");
        assert_eq!(r.step(false, 0, false), None, "ours off on foot");
        assert_eq!(r.step(false, other, true), None, "another vehicle, its radio on: left as it is");
        assert_eq!(r.step(false, 0, false), None);
        assert_eq!(r.step(false, car, false), Some(Turn::On), "back in: on again");
        // The default mode never switches anything.
        let mut d = fresh();
        assert!([(car, true), (car, false), (0, false), (other, true)].iter().all(|&(v, on)| d.step(false, v, on).is_none()));
    }

    /// Switched on meanwhile by the player: nothing to give back.
    #[test]
    fn a_radio_switched_on_meanwhile_is_not_switched_again() {
        let (car, mut r) = (0x1000usize, fresh());
        assert_eq!(r.step(true, car, true), Some(Turn::Off));
        assert_eq!(r.step(true, car, false), None);
        // Ours goes off in the very reading the game's radio is on again.
        assert_eq!(r.step(false, car, true), None);
        assert_eq!(r.silenced, None);
    }

    #[test]
    fn the_default_key_is_the_period() {
        assert_eq!(gameinput::key_by_name("."), Some(DEFAULT_KEY));
        assert_eq!(gameinput::key_by_name("Period"), Some(DEFAULT_KEY));
    }

    /// Every switch has its key in the menu's file, each its own; before the start the menu
    /// changes nothing.
    #[test]
    fn the_switches_and_their_keys_in_the_menus_file() {
        for (var, key) in SWITCHES {
            assert!(var.starts_with("PALMLINE_RADIO") && key.starts_with("radio"), "{var} {key}");
            assert_eq!(SWITCHES.iter().filter(|(_, k)| *k == key).count(), 1, "{key}");
        }
        assert_eq!(key_of(None), DEFAULT_KEY);
        assert_eq!(key_of(Some("N".into())), b'N');
        assert_eq!(key_of(Some("no such key".into())), DEFAULT_KEY);
        if SETUP.get().is_none() {
            assert_eq!(status(), None);
            assert_eq!(set_on(true), None);
        }
    }
}
