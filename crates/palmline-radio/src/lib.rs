//! The car radio: the player's own songs, one folder a station, played like
//! a live station in a vehicle whose own radio is off, with DJ
//! announcements and jingles between songs (`docs/radio.md`).
//!
//! The folder is `<data dir>/radio` (`PALMLINE_RADIO_DIR` names another);
//! see `crate::scan` for what in it counts. This crate knows nothing of the
//! game: the app tells it, from the game's update thread, whether the
//! player sits in a vehicle and whether the game's own radio is on
//! ([`Radio::game`], which also says that the game ticks), and whether the
//! F1 menu holds the game ([`Radio::hold`]); the key cycles the stations
//! ([`Radio::cycle`]); what is worth a line on screen comes back through
//! the [`Notify`] function given at the start. The volume, how often the DJ
//! speaks and whether the game's radio silences it change while it plays
//! ([`Radio::set_volume`], [`Radio::set_dj_every`],
//! [`Radio::set_ignore_game_radio`]); off is the radio dropped.
//!
//! Threads of its own: the mixer (`crate::engine`), the output
//! (`crate::output`, WASAPI on Windows), and the loudness measurement in
//! the background (`crate::analyze`). Heard through the game's own radio
//! instead ([`Output::Game`], `docs/radio.md`), there is no output thread:
//! the game's mixer takes the frames from a [`feed::GameFeed`], the app
//! tells [`Radio::game`] whether the game plays the station, and
//! [`Radio::now_playing`] says what the game's radio is to show. [`clip`] plays a short sound once
//! through the same output (the achievements' chime), apart from the radio.

mod analyze;
pub mod clip;
mod decode;
mod engine;
pub mod feed;
pub mod files;
pub mod gain;
pub mod intro;
pub mod lines;
mod loudness;
mod output;
pub mod scan;
pub mod schedule;
pub mod speech;
pub mod style;
mod voicefx;
#[cfg(windows)]
mod wasapi;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What is worth a short line on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The key picked a station; with the game's radio on, it is not heard.
    Picked { station: String, game_radio_on: bool },
    /// The key turned the radio off.
    Off,
    /// A song began, or the station was tuned in.
    Song { station: String, song: String },
}

/// Shows a notice (`Some`) or takes it away (`None`), from the mixer's thread.
pub type Notify = fn(Option<&Notice>);

/// Where the radio is heard.
#[derive(Clone)]
pub enum Output {
    /// Palmline's own sound output, beside the game's sound.
    System,
    /// Through the game's own radio, which takes the frames from the feed.
    /// There the station never is "off" (the game's radio wheel picks it or
    /// not), and the game's radio volume applies instead of ours.
    Game(Arc<feed::GameFeed>),
}

/// What plays now, for the game's radio to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub station: String,
    /// The song's title, or its file's name.
    pub title: String,
    pub artist: Option<String>,
    /// Counts up with each change.
    pub generation: u32,
}

/// Whether a value of `PALMLINE_RADIO` turns the radio off: `0`, `off`,
/// `false` or `no`, any case.
pub fn off_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// The switches, read at the start (the menu changes all but the folder later).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub root: PathBuf,
    /// A DJ clip or jingle after this many songs; 0 never.
    pub dj_every: u32,
    /// 0 to 100.
    pub volume: u32,
    /// Play in any vehicle, whatever the game's own radio does ("always";
    /// the app then switches the game's radio off meanwhile, to replace it).
    pub ignore_game_radio: bool,
    /// How far the songs go down under the DJ, in dB.
    pub duck_db: u32,
    /// The spoken DJ's Piper and voices (each station's choice comes later:
    /// [`Radio::set_dj_voice`]).
    pub speech: speech::Config,
}

pub const DJ_EVERY: u32 = 2;
pub const VOLUME: u32 = 70;
/// How far the songs go down under the DJ by default, and the range offered.
pub const DUCK_DB: u32 = 9;
pub const DUCK_LEAST: u32 = 6;
pub const DUCK_MOST: u32 = 12;

impl Settings {
    /// The switches from `var` (the environment's `PALMLINE_RADIO*`), with
    /// the data folder `data_dir`; `Err` says why the radio is off.
    pub fn read(var: impl Fn(&str) -> Option<String>, data_dir: Option<&Path>) -> Result<Settings, String> {
        let flag = |name: &str| var(name).map(|v| v.trim().to_ascii_lowercase());
        if off_asked(var("PALMLINE_RADIO").as_deref()) {
            return Err("off (PALMLINE_RADIO=0)".to_owned());
        }
        let root = match var("PALMLINE_RADIO_DIR").map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => data_dir.ok_or("no data folder (PALMLINE_DATA_DIR) and no PALMLINE_RADIO_DIR")?.join("radio"),
        };
        let number = |name: &str, default: u32, most: u32| {
            flag(name).and_then(|v| v.parse::<u32>().ok()).map_or(default, |n| n.min(most))
        };
        let path = |name: &str| var(name).map(|v| v.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty()).map(PathBuf::from);
        let text = |name: &str| var(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let mut speech = speech::Config::in_root(&root);
        if let Some(p) = path("PALMLINE_RADIO_PIPER") {
            speech.piper = p;
        }
        if let Some(p) = path("PALMLINE_RADIO_VOICES") {
            speech.voices = p;
        }
        speech.voice_en = text("PALMLINE_RADIO_VOICE_EN");
        speech.voice_de = text("PALMLINE_RADIO_VOICE_DE");
        speech.every_station = text("PALMLINE_RADIO_DJ_VOICE").and_then(|v| speech::Choice::parse(&v));
        speech.fx = !off_asked(var("PALMLINE_RADIO_DJ_FX").as_deref());
        // The speaker of a voice of many people (`de_DE-mls-medium`), by its number.
        speech.speaker = flag("PALMLINE_RADIO_DJ_SPEAKER").and_then(|v| v.parse().ok());
        Ok(Settings {
            dj_every: number("PALMLINE_RADIO_DJ_EVERY", DJ_EVERY, 100),
            volume: number("PALMLINE_RADIO_VOLUME", VOLUME, 100),
            ignore_game_radio: flag("PALMLINE_RADIO_GAME_RADIO").is_some_and(|v| v == "any"),
            duck_db: number("PALMLINE_RADIO_DUCK_DB", DUCK_DB, DUCK_MOST).max(DUCK_LEAST),
            speech,
            root,
        })
    }
}

/// What the app tells and the mixer reads.
pub(crate) struct Shared {
    /// The station picked: 0 off, else its index + 1.
    selected: AtomicUsize,
    /// Changes of the pick by the key, for the mixer to say so.
    presses: AtomicU32,
    stations: usize,
    in_vehicle: AtomicBool,
    game_radio_on: AtomicBool,
    /// Through the game: the player's own radio plays the station (not a
    /// car in the world nearby); the DJ's turns wait while not.
    listening: AtomicBool,
    /// The F1 menu holds the game.
    held: AtomicBool,
    /// The last in-game tick, in milliseconds since `epoch` (+1; 0 never).
    last_tick: AtomicU64,
    epoch: Instant,
    /// Play whatever the game's radio does.
    ignore_game_radio: AtomicBool,
    /// The volume, 0 to 100.
    volume: AtomicU32,
    /// A DJ clip or jingle after this many songs; 0 never.
    dj_every: AtomicU32,
    stop: Arc<AtomicBool>,
    /// Heard through the game's radio ([`Output::Game`]).
    in_game: bool,
    /// What plays now (none before the first tune-in).
    now: Mutex<Option<NowPlaying>>,
    /// Each station's spoken DJ, and a count up with each change of them.
    dj_voices: Mutex<Vec<speech::Choice>>,
    dj_gen: AtomicU32,
    /// Each station's song playing and those decided to come next (the
    /// mixer's queue), for the DJ's lines to be made for them first.
    upcoming: Mutex<Vec<Vec<usize>>>,
    /// The voice of each language by name (English, German); none: the first found.
    voice_names: Mutex<[Option<String>; 2]>,
    /// How far the songs go down under the DJ, in dB.
    duck_db: AtomicU32,
    /// The DJ's lines made with the broadcast sound (`crate::voicefx`).
    dj_fx: AtomicBool,
    /// The hour of the game's clock; [`NO_HOUR`] when not known (the
    /// computer's clock then).
    game_hour: AtomicU32,
}

/// No hour of the game's clock known.
const NO_HOUR: u32 = u32::MAX;

impl Shared {
    /// What is shared before anything plays, for `stations` stations.
    fn new(settings: &Settings, stations: usize, selected: usize, in_game: bool) -> Shared {
        Shared {
            selected: AtomicUsize::new(selected),
            presses: AtomicU32::new(0),
            stations,
            in_vehicle: AtomicBool::new(false),
            game_radio_on: AtomicBool::new(false),
            listening: AtomicBool::new(true),
            held: AtomicBool::new(false),
            last_tick: AtomicU64::new(0),
            epoch: Instant::now(),
            ignore_game_radio: AtomicBool::new(settings.ignore_game_radio),
            volume: AtomicU32::new(settings.volume.min(100)),
            dj_every: AtomicU32::new(settings.dj_every),
            stop: Arc::new(AtomicBool::new(false)),
            in_game,
            now: Mutex::new(None),
            dj_voices: Mutex::new(vec![speech::Choice::Off; stations]),
            dj_gen: AtomicU32::new(0),
            upcoming: Mutex::new(vec![Vec::new(); stations]),
            voice_names: Mutex::new([settings.speech.voice_en.clone(), settings.speech.voice_de.clone()]),
            duck_db: AtomicU32::new(settings.duck_db.clamp(DUCK_LEAST, DUCK_MOST)),
            dj_fx: AtomicBool::new(settings.speech.fx),
            game_hour: AtomicU32::new(NO_HOUR),
        }
    }

    fn picked(&self) -> Option<usize> {
        self.selected.load(Ordering::Acquire).checked_sub(1).filter(|&i| i < self.stations)
    }

    /// Each station's spoken DJ; `every` (set for all) goes first.
    pub(crate) fn dj_choices(&self, every: Option<speech::Choice>) -> Vec<speech::Choice> {
        let own = self.dj_voices.lock().unwrap_or_else(PoisonError::into_inner).clone();
        match every {
            Some(c) => vec![c; own.len()],
            None => own,
        }
    }

    /// The hour now: the game's clock's, else the computer's.
    pub(crate) fn hour(&self) -> u8 {
        match self.game_hour.load(Ordering::Acquire) {
            h if h < 24 => h as u8,
            _ => local_hour(),
        }
    }

    fn since_tick(&self) -> Option<Duration> {
        let at = self.last_tick.load(Ordering::Acquire).checked_sub(1)?;
        Some(self.epoch.elapsed().saturating_sub(Duration::from_millis(at)))
    }

    /// A song began, or a station was tuned in.
    fn now_playing(&self, station: &str, title: &str, artist: Option<&str>) {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = now.as_ref().map_or(1, |n| n.generation.wrapping_add(1));
        *now = Some(NowPlaying { station: station.to_owned(), title: title.to_owned(), artist: artist.map(str::to_owned), generation });
    }

    /// The next pick after `selected` (0 off, else index + 1): after the last
    /// station off, after off the first; through the game, never off.
    fn next(&self, selected: usize) -> usize {
        match (self.in_game, self.stations) {
            (_, 0) => 0,
            (true, n) => selected % n + 1,
            (false, n) => (selected + 1) % (n + 1),
        }
    }
}

/// The running radio.
pub struct Radio {
    shared: Arc<Shared>,
    names: Vec<String>,
    root: PathBuf,
    /// The spoken DJ's lines made so far.
    speech: Arc<Mutex<speech::Ready>>,
    every_station: Option<speech::Choice>,
}

impl Radio {
    /// Finds the stations and starts the threads. `Err` (no folder, no
    /// songs, no output on this system) says why it does not run.
    pub fn start(settings: Settings, notify: Notify) -> Result<Radio, String> {
        Radio::start_with(settings, notify, Output::System)
    }

    /// As [`Radio::start`], heard where `output` says.
    pub fn start_with(settings: Settings, notify: Notify, output: Output) -> Result<Radio, String> {
        let stations = scan::stations(&settings.root);
        if stations.is_empty() {
            return Err(format!(
                "no stations in {} (a station is a folder in it with songs: mp3, ogg, flac, wav, m4a)",
                settings.root.display()
            ));
        }
        let sink = match &output {
            Output::System => {
                Some(output::system_sink().ok_or_else(|| "no sound output of Palmline's on this system".to_owned())?)
            }
            Output::Game(_) => None,
        };
        let in_game = sink.is_none();
        let names: Vec<String> = stations.iter().map(|s| s.name.clone()).collect();
        let picked = match files::read_state(&settings.root) {
            Some(Some(name)) => names.iter().position(|n| *n == name).map_or(1, |i| i + 1),
            // Through the game, the wheel switches it off: the first station.
            Some(None) if !in_game => 0,
            _ => 1,
        };
        let shared = Arc::new(Shared::new(&settings, stations.len(), picked, in_game));
        let stop = shared.stop.clone();
        let mut gains = files::Gains::read(&settings.root);
        // Every file, the picked station's first, for the measurement.
        let mut all: Vec<PathBuf> = Vec::new();
        let first = picked.saturating_sub(1);
        for s in stations.iter().skip(first).chain(stations.iter().take(first)) {
            all.extend(s.songs.iter().chain(&s.dj).chain(&s.jingles).cloned());
        }
        gains.keep_only(&settings.root, &all);
        let gains = Arc::new(Mutex::new(gains));
        let ring = Arc::new(output::Ring::default());
        let queue: Arc<dyn output::Queue> = match &output {
            Output::System => ring.clone() as Arc<dyn output::Queue>,
            Output::Game(feed) => feed.clone() as Arc<dyn output::Queue>,
        };
        let ready: Arc<Mutex<speech::Ready>> = Default::default();
        let prep = speech::Prep {
            root: settings.root.clone(),
            stations: stations.clone(),
            config: settings.speech.clone(),
            shared: shared.clone(),
            ready: ready.clone(),
            writer: Box::new(lines::Templates),
        };
        let lib = engine::Library {
            root: settings.root.clone(),
            stations,
            gains: gains.clone(),
            heard: Default::default(),
            speech: ready.clone(),
            speech_for_all: settings.speech.every_station,
        };
        let engine = engine::Engine::new(lib, shared.clone(), queue, notify);
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(format!("radio: {name}")).spawn(f).map(drop).map_err(|e| e.to_string())
        };
        spawn("mixer", Box::new(move || engine.run()))?;
        if let Some(sink) = sink {
            let (r, s) = (ring.clone(), stop.clone());
            spawn("output", Box::new(move || output::run(sink, r, s)))?;
        }
        let (root, s) = (settings.root.clone(), stop.clone());
        spawn("loudness", Box::new(move || analyze::run(root, all, gains, s)))?;
        spawn("speech", Box::new(move || prep.run()))?;
        Ok(Radio { shared, names, root: settings.root, speech: ready, every_station: settings.speech.every_station })
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The station picked now, if any.
    pub fn picked(&self) -> Option<&str> {
        self.shared.picked().map(|i| self.names[i].as_str())
    }

    /// The key: the next station, after the last one off, after off the
    /// first (through the game: after the last the first).
    pub fn cycle(&self) {
        let s = &self.shared;
        let _ = s.selected.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| Some(s.next(v)));
        s.presses.fetch_add(1, Ordering::AcqRel);
    }

    /// Heard through the game's radio ([`Output::Game`]).
    pub fn in_game(&self) -> bool {
        self.shared.in_game
    }

    /// What plays now (the station tuned in last and its song); none
    /// before the first tune-in.
    pub fn now_playing(&self) -> Option<NowPlaying> {
        self.shared.now.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// From the game's update thread, after a tick: where the player is.
    pub fn game(&self, in_vehicle: bool, game_radio_on: bool) {
        let s = &self.shared;
        s.in_vehicle.store(in_vehicle, Ordering::Release);
        s.game_radio_on.store(game_radio_on, Ordering::Release);
        s.last_tick.store(s.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
    }

    /// Through the game, after [`Radio::game`]: whether the player's own
    /// radio plays the station. While not (a car in the world plays it, the
    /// player nearby on foot), the music goes on, the DJ's turns wait for
    /// the next change the player hears.
    pub fn set_listening(&self, listening: bool) {
        self.shared.listening.store(listening, Ordering::Release);
    }

    /// Whether the F1 menu holds the game.
    pub fn hold(&self, held: bool) {
        self.shared.held.store(held, Ordering::Release);
    }

    /// The volume, 0 to 100 (more is 100); heard from the next block on.
    pub fn set_volume(&self, percent: u32) {
        self.shared.volume.store(percent.min(100), Ordering::Release);
    }

    /// A DJ clip or jingle after this many songs (0 never), from the next song's end on.
    pub fn set_dj_every(&self, every: u32) {
        self.shared.dj_every.store(every, Ordering::Release);
    }

    /// Play whatever the game's radio does (`true`), or only while it is off.
    pub fn set_ignore_game_radio(&self, any: bool) {
        self.shared.ignore_game_radio.store(any, Ordering::Release);
    }

    pub fn volume(&self) -> u32 {
        self.shared.volume.load(Ordering::Acquire)
    }

    pub fn dj_every(&self) -> u32 {
        self.shared.dj_every.load(Ordering::Acquire)
    }

    pub fn ignore_game_radio(&self) -> bool {
        self.shared.ignore_game_radio.load(Ordering::Acquire)
    }

    /// Whether the DJ of `station` (by name) speaks, and in which language;
    /// its lines are made in the background from now on. `false`: no such station.
    pub fn set_dj_voice(&self, station: &str, choice: speech::Choice) -> bool {
        let Some(i) = self.names.iter().position(|n| n == station) else { return false };
        let mut v = self.shared.dj_voices.lock().unwrap_or_else(PoisonError::into_inner);
        if v[i] != choice {
            v[i] = choice;
            self.shared.dj_gen.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// The voice the DJ speaks `lang` with, by its file's name without
    /// `.onnx` (`None`: the first of the language found); lines in that
    /// language are made anew from now on.
    pub fn set_voice(&self, lang: lines::Lang, name: Option<&str>) {
        let i = lang as usize;
        let mut v = self.shared.voice_names.lock().unwrap_or_else(PoisonError::into_inner);
        let name = name.map(str::to_owned);
        if v[i] != name {
            v[i] = name;
            self.shared.dj_gen.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// The spoken DJ of `station` (`PALMLINE_RADIO_DJ_VOICE` first, when set).
    pub fn dj_voice(&self, station: &str) -> speech::Choice {
        let i = self.names.iter().position(|n| n == station);
        let own = i.map_or(speech::Choice::Off, |i| self.shared.dj_voices.lock().unwrap_or_else(PoisonError::into_inner)[i]);
        self.every_station.unwrap_or(own)
    }

    /// How far the songs go down under the DJ, in dB (within the range offered); from the next line on.
    pub fn set_duck_db(&self, db: u32) {
        self.shared.duck_db.store(db.clamp(DUCK_LEAST, DUCK_MOST), Ordering::Release);
    }

    pub fn duck_db(&self) -> u32 {
        self.shared.duck_db.load(Ordering::Acquire)
    }

    /// Whether the DJ's lines get the broadcast sound; lines are made anew
    /// that way from now on (those made before either way are kept).
    pub fn set_dj_fx(&self, on: bool) {
        if self.shared.dj_fx.swap(on, Ordering::AcqRel) != on {
            self.shared.dj_gen.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn dj_fx(&self) -> bool {
        self.shared.dj_fx.load(Ordering::Acquire)
    }

    /// The hour of the game's clock (0 to 23), for the DJ's time of day;
    /// `None`: not known (the computer's clock then).
    pub fn set_game_hour(&self, hour: Option<u8>) {
        self.shared.game_hour.store(hour.filter(|&h| h < 24).map_or(NO_HOUR, u32::from), Ordering::Release);
    }

    /// Whether any station's DJ is to speak.
    pub fn dj_speaks(&self) -> bool {
        self.shared.dj_choices(self.every_station).iter().any(|c| *c != speech::Choice::Off)
    }

    /// How far the spoken DJ's lines are, for the menu.
    pub fn speech_status(&self) -> speech::Status {
        let r = speech::lock(&self.speech);
        speech::Status { ready: r.lines(), wanted: r.wanted, problem: r.problem.clone() }
    }

    /// Plays a line of `kind` now, apart from the station (as the
    /// achievements' chime plays), from the picked station when its DJ
    /// speaks, else from the first that does; the line's text, or why none.
    pub fn preview(&self, kind: lines::Kind) -> Result<String, String> {
        let clip = {
            let r = speech::lock(&self.speech);
            let speaks = |i: usize| r.stations.get(i).is_some_and(speech::StationReady::any);
            let st = self.shared.picked().filter(|&i| speaks(i)).or_else(|| (0..r.stations.len()).find(|&i| speaks(i)));
            let Some(st) = st else {
                return Err(match &r.problem {
                    Some(why) => why.clone(),
                    None => "no station's DJ has lines ready yet".to_owned(),
                });
            };
            let of_kind = r.stations[st].of_kind(kind);
            if of_kind.is_empty() {
                return Err("none of that kind ready yet".to_owned());
            }
            let pick = (self.shared.epoch.elapsed().as_nanos() as usize) % of_kind.len();
            of_kind[pick].clone()
        };
        let bytes = std::fs::read(&clip.path).map_err(|e| e.to_string())?;
        let frames = clip::decode(bytes, "wav")?;
        let scaled: Vec<[f32; 2]> = frames.iter().map(|&[l, r]| [l * clip.gain, r * clip.gain]).collect();
        clip::play(scaled.into(), self.volume());
        Ok(clip.text)
    }
}

/// The hour of the computer's clock, in its time zone.
#[cfg(windows)]
fn local_hour() -> u8 {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t = SYSTEMTIME { wYear: 0, wMonth: 0, wDayOfWeek: 0, wDay: 0, wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
    // SAFETY: fills the SYSTEMTIME given, ours.
    unsafe { GetLocalTime(&mut t) };
    (t.wHour % 24) as u8
}

/// The hour of the computer's clock (in UTC: the standard library knows no time zones).
#[cfg(not(windows))]
fn local_hour() -> u8 {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    ((s / 3600) % 24) as u8
}

impl Drop for Radio {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
impl Shared {
    /// What is shared, for `stations` stations, the first picked, with the default settings.
    pub(crate) fn for_test(stations: usize, in_game: bool) -> Shared {
        let settings = Settings {
            root: PathBuf::new(),
            dj_every: DJ_EVERY,
            volume: VOLUME,
            ignore_game_radio: false,
            duck_db: DUCK_DB,
            speech: speech::Config::in_root(Path::new("")),
        };
        Shared::new(&settings, stations, 1, in_game)
    }
}

#[cfg(test)]
pub(crate) mod scratch {
    use std::path::PathBuf;

    /// A folder of its own under the system's temporary folder, removed
    /// when dropped.
    pub(crate) struct Scratch(pub PathBuf);

    impl Scratch {
        pub(crate) fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("palmline-radio-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        pub(crate) fn file(&self, rel: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(vars: &[(&str, &str)], data: Option<&Path>) -> Result<Settings, String> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Settings::read(|name| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()), data)
    }

    #[test]
    fn the_switches_and_their_defaults() {
        let data = Path::new("data");
        let s = read(&[], Some(data)).unwrap();
        let root = data.join("radio");
        let speech = speech::Config::in_root(&root);
        assert_eq!(s, Settings { root, dj_every: 2, volume: 70, ignore_game_radio: false, duck_db: DUCK_DB, speech });
        assert_eq!(s.speech.piper, data.join("radio").join("_voice").join("piper"));
        let s = read(
            &[
                ("PALMLINE_RADIO_DIR", "elsewhere"),
                ("PALMLINE_RADIO_DJ_EVERY", "0"),
                ("PALMLINE_RADIO_VOLUME", "150"),
                ("PALMLINE_RADIO_GAME_RADIO", "ANY"),
                ("PALMLINE_RADIO_DUCK_DB", "40"),
                ("PALMLINE_RADIO_PIPER", "\"tools/piper\""),
                ("PALMLINE_RADIO_VOICES", "voices"),
                ("PALMLINE_RADIO_VOICE_DE", "de_DE-x-high"),
                ("PALMLINE_RADIO_DJ_VOICE", "de"),
                ("PALMLINE_RADIO_DJ_FX", "0"),
                ("PALMLINE_RADIO_DJ_SPEAKER", " 42 "),
            ],
            None,
        )
        .unwrap();
        let speech = speech::Config {
            piper: PathBuf::from("tools/piper"),
            voices: PathBuf::from("voices"),
            voice_en: None,
            voice_de: Some("de_DE-x-high".into()),
            auto_lang: lines::Lang::En,
            every_station: Some(speech::Choice::Lang(lines::Lang::De)),
            fx: false,
            speaker: Some(42),
        };
        let want = Settings { root: PathBuf::from("elsewhere"), dj_every: 0, volume: 100, ignore_game_radio: true, duck_db: DUCK_MOST, speech };
        assert_eq!(s, want);
        assert_eq!(read(&[("PALMLINE_RADIO_DUCK_DB", "1")], Some(data)).unwrap().duck_db, DUCK_LEAST);
        assert!(read(&[("PALMLINE_RADIO", "0")], Some(data)).is_err());
        assert!(read(&[("PALMLINE_RADIO", "1")], Some(data)).is_ok());
        assert!(read(&[], None).is_err(), "no folder to look in");
        assert_eq!(read(&[("PALMLINE_RADIO_VOLUME", "loud")], Some(data)).unwrap().volume, 70);
        assert_eq!(read(&[("PALMLINE_RADIO_DJ_SPEAKER", "loud")], Some(data)).unwrap().speech.speaker, None, "no number: the default");
    }

    #[test]
    fn the_key_cycles_through_the_stations_and_off() {
        let shared = {
            let s = Shared::for_test(2, false);
            s.stop.store(true, Ordering::Release);
            Arc::new(s)
        };
        let radio = Radio { shared, names: vec!["a".into(), "b".into()], root: PathBuf::new(), speech: Default::default(), every_station: None };
        let mut seen = vec![radio.picked().map(str::to_owned)];
        for _ in 0..4 {
            radio.cycle();
            seen.push(radio.picked().map(str::to_owned));
        }
        let s = |x: &str| Some(x.to_owned());
        assert_eq!(seen, [s("a"), s("b"), None, s("a"), s("b")]);
        assert_eq!(radio.shared.presses.load(Ordering::Acquire), 4);
        assert_eq!(radio.shared.since_tick(), None, "no tick yet");
        radio.game(true, false);
        assert!(radio.shared.since_tick().unwrap() < Duration::from_secs(1));
    }

    /// The menu's changes reach the shared state the mixer reads; the volume stays within 100.
    #[test]
    fn the_settings_change_while_it_plays() {
        let shared = {
            let s = Shared::for_test(1, false);
            s.stop.store(true, Ordering::Release);
            Arc::new(s)
        };
        let radio = Radio { shared, names: vec!["a".into()], root: PathBuf::new(), speech: Default::default(), every_station: None };
        assert_eq!((radio.volume(), radio.dj_every(), radio.ignore_game_radio()), (VOLUME, DJ_EVERY, false));
        radio.set_volume(150);
        radio.set_dj_every(0);
        radio.set_ignore_game_radio(true);
        assert_eq!((radio.volume(), radio.dj_every(), radio.ignore_game_radio()), (100, 0, true));
        radio.set_volume(35);
        assert_eq!(radio.volume(), 35);
    }

    /// Through the game the key never turns the radio off (the game's radio
    /// wheel does), and what plays counts up with each change.
    #[test]
    fn through_the_game_the_key_skips_off() {
        let shared = {
            let s = Shared::for_test(3, true);
            s.stop.store(true, Ordering::Release);
            Arc::new(s)
        };
        let radio = Radio { shared, names: vec!["a".into(), "b".into(), "c".into()], root: PathBuf::new(), speech: Default::default(), every_station: None };
        assert!(radio.in_game());
        let mut seen = vec![];
        for _ in 0..4 {
            radio.cycle();
            seen.push(radio.picked().map(str::to_owned));
        }
        let s = |x: &str| Some(x.to_owned());
        assert_eq!(seen, [s("b"), s("c"), s("a"), s("b")]);
        assert_eq!(radio.shared.next(0), 1, "from off (an old .state) to the first");
        assert_eq!(radio.now_playing(), None);
        radio.shared.now_playing("a", "Song", Some("Band"));
        radio.shared.now_playing("a", "Next", None);
        let now = radio.now_playing().unwrap();
        assert_eq!((now.station.as_str(), now.title.as_str(), now.artist, now.generation), ("a", "Next", None, 2));
    }

    /// Each station has its own spoken DJ, off at first; a change is counted
    /// for the background (once), as is another voice; the duck stays in its
    /// range; the game's hour goes first when it is one.
    #[test]
    fn each_station_has_its_own_dj() {
        use speech::Choice;
        let shared = Arc::new(Shared::for_test(2, false));
        let mut radio = Radio { shared, names: vec!["a".into(), "b".into()], root: PathBuf::new(), speech: Default::default(), every_station: None };
        let generation = || radio.shared.dj_gen.load(Ordering::Acquire);
        assert_eq!((radio.dj_voice("a"), radio.dj_voice("b")), (Choice::Off, Choice::Off));
        assert!(!radio.dj_speaks());
        assert!(radio.set_dj_voice("b", Choice::Lang(lines::Lang::De)));
        assert!(!radio.set_dj_voice("no such station", Choice::Auto));
        assert_eq!(generation(), 1);
        radio.set_dj_voice("b", Choice::Lang(lines::Lang::De));
        assert_eq!(generation(), 1, "no change, not counted");
        assert!(radio.dj_speaks());
        assert_eq!(radio.dj_voice("b"), Choice::Lang(lines::Lang::De));
        radio.set_voice(lines::Lang::En, Some("en_US-x"));
        assert_eq!(generation(), 2);
        radio.set_duck_db(40);
        assert_eq!(radio.duck_db(), DUCK_MOST);
        radio.set_duck_db(1);
        assert_eq!(radio.duck_db(), DUCK_LEAST);
        assert!(radio.dj_fx(), "the broadcast sound on by default");
        radio.set_dj_fx(false);
        assert_eq!(generation(), 3, "lines made anew without it");
        radio.set_dj_fx(false);
        assert_eq!(generation(), 3);
        radio.set_game_hour(Some(13));
        assert_eq!(radio.shared.hour(), 13);
        radio.set_game_hour(Some(30));
        assert!(radio.shared.hour() < 24, "not an hour: the computer's clock");
        assert!(radio.preview(lines::Kind::Intro).is_err(), "nothing made yet");
        assert_eq!(radio.speech_status(), speech::Status::default());
        radio.every_station = Some(Choice::Off);
        assert_eq!(radio.dj_voice("b"), Choice::Off, "the variable goes first");
        assert!(!radio.dj_speaks());
    }

    #[test]
    fn what_turns_it_off() {
        for v in ["0", "off", " OFF ", "false", "no"] {
            assert!(off_asked(Some(v)), "{v}");
        }
        for v in [None, Some("1"), Some("on"), Some("")] {
            assert!(!off_asked(v), "{v:?}");
        }
    }
}
