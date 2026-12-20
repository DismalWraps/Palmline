//! The spoken DJ: lines (`crate::lines`) turned into speech by Piper, an
//! offline text-to-speech program run as a tool of its own, ahead of time
//! and kept on disk, for the mixer (`crate::engine`) to play between songs
//! and over their intros.
//!
//! - **Off by default**, per station ([`Choice`]): off, on in the game's
//!   language, English, German. Turned on, a station's lines are made in
//!   the background: its idents first, then for each song a few intros and
//!   back-announces from its tags, and the song's intro window
//!   (`crate::intro`).
//! - **Piper** is found where [`Config::piper`] says (the program or its
//!   folder); the voices are `*.onnx` files with their `*.onnx.json` in
//!   [`Config::voices`], their language from their names (`de_DE-...`,
//!   `en_US-...`). Without the program or a voice for the language, the
//!   station plays as before and one line says why.
//! - **The style**: each line is spoken in a style of its kind and the time
//!   of day it is made for (`crate::style`): one Piper a style's settings,
//!   a few at most, each line its own small change of pace and pitch.
//! - **The sound**: Piper's line is given a broadcast sound
//!   (`crate::voicefx`) before it is kept, unless that is off.
//! - **The cache** is the folder [`CACHE`] in the radio folder: one WAV file
//!   a line, named by a number made from the line's text, the voice (its
//!   file's name, size and time) and how it was made (the broadcast sound),
//!   so changed tags or another voice make new ones and the old ones are
//!   not used. `clips.tsv` keeps each
//!   one's length and loudness gain (measured as the songs are, so the voice
//!   is as loud as the station), `intros.tsv` each song's intro window.
//! - **Low priority**: one thread at the lowest priority, and Piper itself
//!   started at idle priority without a window; one Piper a voice takes the
//!   lines one by one (its JSON input). The mixer never waits for it: what
//!   is ready is used, the rest comes later.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::Shared;
use crate::files::{key, stamp, write_whole};
use crate::gain::{db_to_gain, loudness_gain_db};
use crate::lines::{Ask, Daypart, Kind, Lang, Song, Writer};
use crate::scan::{Station, file_title};
use crate::style::{Emotions, Mood, Preset, Style};

/// The cache's folder in the radio folder (a name starting with `.` is no station).
pub const CACHE: &str = ".dj";
const CLIPS: &str = "clips.tsv";
const INTROS: &str = "intros.tsv";

/// Intros and back-announces made for each song.
pub const INTROS_A_SONG: usize = 3;
pub const BACKS_A_SONG: usize = 2;

/// Whether a station's DJ speaks, and in which language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    #[default]
    Off,
    /// In the game's language (English for one the DJ does not speak).
    Auto,
    Lang(Lang),
}

impl Choice {
    pub const ALL: [Choice; 4] = [Choice::Off, Choice::Auto, Choice::Lang(Lang::En), Choice::Lang(Lang::De)];

    /// `off`, `auto` (also `on`, `1`), or a language (`en`, `de`).
    pub fn parse(text: &str) -> Option<Choice> {
        let t = text.trim().to_ascii_lowercase();
        match t.as_str() {
            "off" | "0" | "no" | "false" => Some(Choice::Off),
            "auto" | "on" | "1" | "yes" | "true" => Some(Choice::Auto),
            _ => Lang::from_tag(&t).map(Choice::Lang),
        }
    }

    pub fn as_text(self) -> &'static str {
        match self {
            Choice::Off => "off",
            Choice::Auto => "auto",
            Choice::Lang(l) => l.tag(),
        }
    }

    /// The language spoken, `auto` being the game's; none when off.
    pub fn lang(self, auto: Lang) -> Option<Lang> {
        match self {
            Choice::Off => None,
            Choice::Auto => Some(auto),
            Choice::Lang(l) => Some(l),
        }
    }
}

/// Where Piper and the voices are, and which voices speak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The Piper program, or a folder with it (directly or in `piper\`).
    pub piper: PathBuf,
    /// The folder of the voices.
    pub voices: PathBuf,
    /// The voice of each language by its file's name without `.onnx`; none:
    /// the first of the language found.
    pub voice_en: Option<String>,
    pub voice_de: Option<String>,
    /// The language of [`Choice::Auto`]: the game's, where known.
    pub auto_lang: Lang,
    /// Set for every station alike (`PALMLINE_RADIO_DJ_VOICE`), over each one's own.
    pub every_station: Option<Choice>,
    /// The broadcast sound over each line (`crate::voicefx`; `PALMLINE_RADIO_DJ_FX`, on unless `0`).
    pub fx: bool,
    /// The speaker of a voice of many speakers that are not emotions (its
    /// number, from 0; `PALMLINE_RADIO_DJ_SPEAKER`); none: the voice's own
    /// default ([`VoiceFile::fixed_speaker`]).
    pub speaker: Option<u32>,
}

/// The folder in the radio folder for Piper and the voices when no setting names one.
pub const TOOLS: &str = "_voice";

impl Config {
    /// Piper in `<root>\_voice\piper`, the voices in `<root>\_voice\voices`, English.
    pub fn in_root(root: &Path) -> Config {
        Config {
            piper: root.join(TOOLS).join("piper"),
            voices: root.join(TOOLS).join("voices"),
            voice_en: None,
            voice_de: None,
            auto_lang: Lang::En,
            every_station: None,
            fx: true,
            speaker: None,
        }
    }

    pub fn voice_name(&self, lang: Lang) -> Option<&str> {
        match lang {
            Lang::En => self.voice_en.as_deref(),
            Lang::De => self.voice_de.as_deref(),
        }
    }
}

/// A voice found in the voices folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceFile {
    /// Its file's name without `.onnx`.
    pub name: String,
    pub path: PathBuf,
    pub lang: Lang,
    size: u64,
    modified: u64,
    /// Its speakers by name and id (its `.onnx.json`'s `speaker_id_map`); none for a voice of one.
    pub speakers: Vec<(String, u32)>,
    /// The speaker every line is made by, for a voice of many speakers that
    /// are not emotions (set by [`tools`]); none: one speaker, or emotions.
    pub speaker: Option<u32>,
}

/// The voices taken first for a language when none is picked, before an
/// emotional one: German `de_DE-mls-medium` (CC BY 4.0).
pub const PREFERRED: [&str; 1] = ["de_DE-mls-medium"];

/// The speaker of `de_DE-mls-medium` taken unless `PALMLINE_RADIO_DJ_SPEAKER`
/// names another (picked by measure from eight: no clipping, a middle pace,
/// the widest pitch range; `docs/radio.md`).
pub const MLS_SPEAKER: u32 = 196;

impl VoiceFile {
    /// Its speakers as emotions, when they are (`crate::style::Emotions`).
    pub fn emotions(&self) -> Option<Emotions> {
        Emotions::from_speakers(&self.speakers)
    }

    /// The one speaker its lines are made by: for a voice of many speakers
    /// that are not emotions (as `de_DE-mls-medium`, 236 people), `wanted`
    /// when it is one of them, else its default ([`MLS_SPEAKER`] for that
    /// voice, the first for another); none for a voice of one speaker or of
    /// emotions (those pick a speaker a line).
    pub fn fixed_speaker(&self, wanted: Option<u32>) -> Option<u32> {
        if self.speakers.len() <= 1 || self.emotions().is_some() {
            return None;
        }
        let has = |id: u32| self.speakers.iter().any(|(_, i)| *i == id);
        let default = if self.name.eq_ignore_ascii_case("de_DE-mls-medium") && has(MLS_SPEAKER) { MLS_SPEAKER } else { self.speakers[0].1 };
        Some(wanted.filter(|&id| has(id)).unwrap_or(default))
    }
}

/// The voices in `dir`: `*.onnx` files with their `*.onnx.json` beside them,
/// of a language the DJ speaks, by name.
pub fn voices(dir: &Path) -> Vec<VoiceFile> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<VoiceFile> = read
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let file = path.file_name()?.to_str()?;
            let name = file.strip_suffix(".onnx")?.to_owned();
            let config = path.with_file_name(format!("{file}.json"));
            if !config.is_file() {
                return None;
            }
            let lang = Lang::from_tag(&name)?;
            let (size, modified) = stamp(&path)?;
            let speakers = std::fs::read_to_string(&config).map(|t| speaker_map(&t)).unwrap_or_default();
            Some(VoiceFile { name, path, lang, size, modified, speakers, speaker: None })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The voice of `lang`: the one `config` names if it is there, else one of
/// [`PREFERRED`], else the first whose speakers are emotions (it speaks
/// livelier), else the first found.
pub fn voice_for<'a>(config: &Config, found: &'a [VoiceFile], lang: Lang) -> Option<&'a VoiceFile> {
    let of_lang = || found.iter().filter(|v| v.lang == lang);
    let named = |n: &str| of_lang().find(|v| v.name.eq_ignore_ascii_case(n));
    config
        .voice_name(lang)
        .and_then(named)
        .or_else(|| PREFERRED.iter().find_map(|n| named(n)))
        .or_else(|| of_lang().find(|v| v.emotions().is_some()))
        .or_else(|| of_lang().next())
}

/// The style a line of `kind` in `mood` (`seed` from its text) is made in
/// with `voice`: of its kind and mood; by a speaker of an emotional voice
/// (`emotions`), or by the one speaker set for a voice of many people.
pub fn line_style(voice: &VoiceFile, emotions: Option<&Emotions>, kind: Kind, mood: Mood, seed: u64) -> Style {
    let plain = Style { speaker: voice.speaker, ..Style::of(kind, mood, seed) };
    emotions.map_or(plain, |e| plain.with_emotions(e, kind, mood, seed))
}

/// The speakers in a voice's `.onnx.json` (`"speaker_id_map": {"name": id,
/// ...}`), by id; none where there is no such map or it cannot be read.
fn speaker_map(json: &str) -> Vec<(String, u32)> {
    let Some(at) = json.find("\"speaker_id_map\"") else { return Vec::new() };
    let rest = &json[at + "\"speaker_id_map\"".len()..];
    let Some(open) = rest.find('{') else { return Vec::new() };
    if !rest[..open].trim().trim_start_matches(':').trim().is_empty() {
        return Vec::new();
    }
    let Some(close) = rest[open..].find('}') else { return Vec::new() };
    let mut out: Vec<(String, u32)> = rest[open + 1..open + close]
        .split(',')
        .filter_map(|pair| {
            let (name, id) = pair.split_once(':')?;
            let name = name.trim().strip_prefix('"')?.strip_suffix('"')?;
            Some((name.to_owned(), id.trim().parse().ok()?))
        })
        .collect();
    out.sort_by_key(|(_, id)| *id);
    out
}

/// The Piper program `piper` names: the file itself, or `piper(.exe)` in
/// that folder or in its `piper` folder.
pub fn program(piper: &Path) -> Option<PathBuf> {
    if piper.is_file() {
        return Some(piper.to_owned());
    }
    let exe = if cfg!(windows) { "piper.exe" } else { "piper" };
    [piper.join(exe), piper.join("piper").join(exe)].into_iter().find(|p| p.is_file())
}

/// The program and the voice the DJ speaks `lang` with, or why it cannot.
pub fn tools(config: &Config, lang: Lang) -> Result<(PathBuf, VoiceFile), String> {
    let program = program(&config.piper).ok_or_else(|| format!("Piper not found in {}", config.piper.display()))?;
    let found = voices(&config.voices);
    let mut voice = voice_for(config, &found, lang)
        .ok_or_else(|| format!("no {} voice (*.onnx with its .onnx.json) in {}", lang.tag(), config.voices.display()))?
        .clone();
    voice.speaker = voice.fixed_speaker(config.speaker);
    Ok((program, voice))
}

/// The number a line of `text` in `voice` is kept under: FNV-1a over both
/// and over how it is made (its style, the broadcast sound on, `fx`, and
/// its version).
pub fn clip_key(text: &str, voice: &VoiceFile, fx: bool, style: &Style) -> u64 {
    let made = if fx { format!("fx{}", crate::voicefx::VERSION) } else { "dry".to_owned() };
    let style = style.tag();
    seed_of(&format!("dj2\0{}\0{}\0{}\0{made}\0{style}\0{text}", voice.name, voice.size, voice.modified))
}

/// A number of a text of its own (for the order of a song's lines).
pub fn seed_of(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn clip_file(key: u64) -> String {
    format!("{key:016x}.wav")
}

/// A made line's length and gain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ClipInfo {
    pub seconds: f32,
    pub db: f32,
}

/// A song's intro window as measured, for the song as it was then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct IntroInfo {
    pub size: u64,
    pub modified: u64,
    pub end: Option<f32>,
}

/// The cache's two lists.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Index {
    pub clips: HashMap<u64, ClipInfo>,
    pub intros: HashMap<String, IntroInfo>,
}

impl Index {
    pub fn parse(clips: &str, intros: &str) -> Index {
        let fields = |l: &str| l.split('\t').map(str::to_owned).collect::<Vec<_>>();
        let lines = |t: &str| t.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(fields).collect::<Vec<_>>();
        let mut out = Index::default();
        for f in lines(clips) {
            if let [k, s, d] = &f[..]
                && let (Ok(k), Ok(seconds), Ok(db)) = (u64::from_str_radix(k, 16), s.parse::<f32>(), d.parse::<f32>())
                && seconds.is_finite()
                && db.is_finite()
            {
                out.clips.insert(k, ClipInfo { seconds, db });
            }
        }
        for f in lines(intros) {
            if let [k, size, m, e] = &f[..]
                && let (Ok(size), Ok(modified)) = (size.parse(), m.parse())
            {
                let end = if e == "-" { None } else { e.parse::<f32>().ok().filter(|v| v.is_finite()) };
                out.intros.insert(k.clone(), IntroInfo { size, modified, end });
            }
        }
        out
    }

    pub fn format(&self) -> (String, String) {
        let mut clips: Vec<_> = self.clips.iter().collect();
        clips.sort_by_key(|(k, _)| **k);
        let mut c = String::from("# Palmline car radio, spoken DJ: clip\tseconds\tgain_db\n");
        for (k, i) in clips {
            c.push_str(&format!("{k:016x}\t{:.3}\t{:.2}\n", i.seconds, i.db));
        }
        let mut intros: Vec<_> = self.intros.iter().collect();
        intros.sort_by(|a, b| a.0.cmp(b.0));
        let mut t = String::from("# Palmline car radio, spoken DJ: path\tsize\tmodified\tintro_end_seconds (- none)\n");
        for (k, i) in intros {
            let end = i.end.map_or("-".to_owned(), |e| format!("{e:.2}"));
            t.push_str(&format!("{k}\t{}\t{}\t{end}\n", i.size, i.modified));
        }
        (c, t)
    }

    pub fn read(dir: &Path) -> Index {
        let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        Index::parse(&text(CLIPS), &text(INTROS))
    }

    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        let (c, t) = self.format();
        write_whole(&dir.join(CLIPS), c.as_bytes())?;
        write_whole(&dir.join(INTROS), t.as_bytes())
    }

    /// The intro window kept for `path`, if the file has not changed since.
    pub fn intro(&self, root: &Path, path: &Path) -> Option<Option<f32>> {
        let i = self.intros.get(&key(root, path))?;
        let (size, modified) = stamp(path)?;
        (i.size == size && i.modified == modified).then_some(i.end)
    }
}

/// A line ready to play.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Clip {
    pub path: PathBuf,
    pub seconds: f32,
    pub gain: f32,
    pub id: u32,
    pub text: String,
    /// The time of day it was made for.
    pub mood: Mood,
}

/// The clips of `list` whose mood suits the time of day `part`; all of
/// them when none does.
pub(crate) fn suited<'a>(list: impl IntoIterator<Item = &'a Clip>, part: Daypart) -> Vec<&'a Clip> {
    let all: Vec<&Clip> = list.into_iter().collect();
    let fit: Vec<&Clip> = all.iter().copied().filter(|c| c.mood.fits(part)).collect();
    if fit.is_empty() { all } else { fit }
}

/// What is ready of a station.
#[derive(Debug, Default, Clone)]
pub(crate) struct StationReady {
    /// The language and voice it was made in (empty: none yet).
    pub voice: String,
    pub intros: HashMap<usize, Vec<Clip>>,
    pub backs: HashMap<usize, Vec<Clip>>,
    pub idents: Vec<Clip>,
    pub days: [Vec<Clip>; 4],
    /// The songs' intro windows (seconds from their start), where they have one.
    pub windows: HashMap<usize, f32>,
}

impl StationReady {
    pub fn lines(&self) -> usize {
        self.intros.values().chain(self.backs.values()).map(Vec::len).sum::<usize>()
            + self.idents.len()
            + self.days.iter().map(Vec::len).sum::<usize>()
    }

    pub fn any(&self) -> bool {
        !self.idents.is_empty() || !self.backs.is_empty() || !self.intros.is_empty()
    }

    /// The lines of `kind` ready, from any song.
    pub fn of_kind(&self, kind: Kind) -> Vec<&Clip> {
        match kind {
            Kind::Intro => self.intros.values().flatten().collect(),
            Kind::Back => self.backs.values().flatten().collect(),
            Kind::Ident => self.idents.iter().chain(self.days.iter().flatten()).collect(),
        }
    }
}

/// What the background has made, shared with the mixer.
#[derive(Debug, Default)]
pub(crate) struct Ready {
    pub stations: Vec<StationReady>,
    /// Lines wanted for the stations that speak (an estimate before their songs were read).
    pub wanted: usize,
    /// Why a station that is to speak does not, if one does not.
    pub problem: Option<String>,
}

impl Ready {
    pub fn lines(&self) -> usize {
        self.stations.iter().map(StationReady::lines).sum()
    }
}

/// How the DJ is, for the menu.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    /// Lines made and wanted for the stations that speak.
    pub ready: usize,
    pub wanted: usize,
    /// Why a station that is to speak does not.
    pub problem: Option<String>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A line to make, and where it goes once made.
#[derive(Debug, Clone)]
struct Job {
    text: String,
    id: u32,
    key: u64,
    slot: Slot,
    /// With the broadcast sound (`crate::voicefx`).
    fx: bool,
    style: Style,
    mood: Mood,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Intro(usize),
    Back(usize),
    Ident,
    Day(Daypart),
}

/// What the background makes next for a station.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// A song's lines; `soon` when the station plays it now or next.
    Song { song: usize, soon: bool },
    Idents,
    End,
}

/// The songs the station plays now and next (`soon`, from the mixer's
/// queue decided ahead) first, then the idents, then the other songs in
/// the folder's order (from `folder` on, which moves past those done).
fn next_up(soon: &[usize], done: &[bool], idents_done: bool, folder: &mut usize) -> Next {
    if let Some(&song) = soon.iter().find(|&&i| i < done.len() && !done[i]) {
        return Next::Song { song, soon: true };
    }
    if !idents_done {
        return Next::Idents;
    }
    while *folder < done.len() && done[*folder] {
        *folder += 1;
    }
    if *folder < done.len() { Next::Song { song: *folder, soon: false } } else { Next::End }
}

/// How a pass over the stations ended.
#[derive(Debug, PartialEq, Eq)]
enum Pass {
    Done,
    /// A station's choice changed meanwhile: from the start.
    Changed,
    Stopped,
}

/// The background thread that makes the speech.
pub(crate) struct Prep {
    pub root: PathBuf,
    pub stations: Vec<Station>,
    pub config: Config,
    pub shared: Arc<Shared>,
    pub ready: Arc<Mutex<Ready>>,
    pub writer: Box<dyn Writer>,
}

/// Lines made before the lists are written to disk again.
const SAVE_EVERY: usize = 25;

impl Prep {
    fn stopped(&self) -> bool {
        self.shared.stop.load(Ordering::Acquire)
    }

    fn dir(&self) -> PathBuf {
        self.root.join(CACHE)
    }

    /// Waits for a station to be turned on (or another change), then makes
    /// what is missing; again after each change.
    pub fn run(self) {
        crate::analyze::lowest_priority();
        lock(&self.ready).stations = vec![StationReady::default(); self.stations.len()];
        let mut index = Index::read(&self.dir());
        let mut done = None;
        let mut said = HashSet::new();
        while !self.stopped() {
            let generation = self.shared.dj_gen.load(Ordering::Acquire);
            if done == Some(generation) {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            match self.pass(generation, &mut index, &mut said) {
                Pass::Done => done = Some(generation),
                Pass::Changed => {}
                Pass::Stopped => break,
            }
        }
    }

    fn changed(&self, generation: u32) -> bool {
        self.shared.dj_gen.load(Ordering::Acquire) != generation
    }

    fn pass(&self, generation: u32, index: &mut Index, said: &mut HashSet<String>) -> Pass {
        let choices = self.shared.dj_choices(self.config.every_station);
        // The voices as the menu has them now.
        let mut config = self.config.clone();
        [config.voice_en, config.voice_de] = lock(&self.shared.voice_names).clone();
        let langs: Vec<Option<Lang>> = choices.iter().map(|c| c.lang(self.config.auto_lang)).collect();
        // What is wanted, roughly: every ident and line of the day, and a few lines a song.
        let idents = |l: Lang| {
            crate::lines::templates(l, Kind::Ident, None).len()
                + Daypart::ALL.iter().map(|&d| crate::lines::templates(l, Kind::Ident, Some(d)).len()).sum::<usize>()
        };
        let wanted = self
            .stations
            .iter()
            .zip(&langs)
            .filter_map(|(s, l)| l.map(|l| idents(l) + s.songs.len() * (INTROS_A_SONG + BACKS_A_SONG)))
            .sum();
        {
            let mut r = lock(&self.ready);
            r.wanted = wanted;
            r.problem = None;
            for (st, l) in langs.iter().enumerate() {
                if l.is_none() && r.stations[st].any() {
                    r.stations[st] = StationReady::default();
                }
            }
        }
        // The picked station first.
        let picked = self.shared.picked();
        let order = picked.into_iter().chain((0..self.stations.len()).filter(|&i| Some(i) != picked));
        let mut made = 0usize;
        for st in order {
            let Some(lang) = langs[st] else { continue };
            let name = &self.stations[st].name;
            let (program, voice) = match tools(&config, lang) {
                Ok(t) => t,
                Err(why) => {
                    if said.insert(why.clone()) {
                        tracing::info!("radio: \"{name}\": the DJ does not speak ({why}); the station plays as before");
                    }
                    let mut r = lock(&self.ready);
                    r.problem = Some(why);
                    r.stations[st] = StationReady::default();
                    continue;
                }
            };
            if let Err(e) = std::fs::create_dir_all(self.dir()) {
                let why = format!("{} cannot be made ({e})", self.dir().display());
                if said.insert(why.clone()) {
                    tracing::warn!("radio: the DJ does not speak: {why}");
                }
                lock(&self.ready).problem = Some(why);
                return Pass::Done;
            }
            let fx = self.shared.dj_fx.load(Ordering::Acquire);
            let speaker = voice.speaker.map_or(String::new(), |s| format!("#{s}"));
            let voice_id = format!("{}:{}{speaker}:{}", lang.tag(), voice.name, if fx { "fx" } else { "dry" });
            {
                let mut r = lock(&self.ready);
                if r.stations[st].voice != voice_id {
                    r.stations[st] = StationReady { voice: voice_id.clone(), ..StationReady::default() };
                }
            }
            let started = Instant::now();
            let before = made;
            let mut piper = Speakers::new(program, voice.path.clone());
            match self.station(st, lang, &voice, fx, &mut piper, index, &mut made, generation) {
                Pass::Done => {}
                other => {
                    self.save(index);
                    return other;
                }
            }
            drop(piper);
            self.save(index);
            let now = lock(&self.ready).stations[st].lines();
            tracing::info!(
                "radio: \"{name}\": the DJ has {now} lines in {} ({}{}) ready ({} of them made now, in {:.0} s; kept in {})",
                lang.tag(),
                voice.name,
                voice.speaker.map_or(String::new(), |s| format!(", speaker {s}")),
                made - before,
                started.elapsed().as_secs_f32(),
                CACHE
            );
        }
        Pass::Done
    }

    fn save(&self, index: &Index) {
        if let Err(e) = index.write(&self.dir()) {
            tracing::warn!("radio: the DJ's lists in {} not written: {e}", self.dir().display());
        }
    }

    /// Makes what is missing of station `st` in `lang`.
    #[allow(clippy::too_many_arguments)]
    fn station(
        &self,
        st: usize,
        lang: Lang,
        voice: &VoiceFile,
        fx: bool,
        piper: &mut Speakers,
        index: &mut Index,
        made: &mut usize,
        generation: u32,
    ) -> Pass {
        let station = &self.stations[st];
        let name = station.name.as_str();
        let mut jobs = Vec::new();
        // A line as a job: its style from its kind and mood, its spread from its text.
        let emotions = voice.emotions();
        let job = |line: crate::lines::Line, slot, kind, mood| {
            let style = line_style(voice, emotions.as_ref(), kind, mood, seed_of(&line.text));
            Job { key: clip_key(&line.text, voice, fx, &style), text: line.text, id: line.id, slot, fx, style, mood }
        };
        let ask = |kind, daypart| Ask { kind, lang, station: name, song: None, daypart, count: usize::MAX, seed: 0 };
        let mut done = vec![false; station.songs.len()];
        let (mut folder, mut idents) = (0, false);
        loop {
            if self.stopped() {
                return Pass::Stopped;
            }
            if self.changed(generation) {
                return Pass::Changed;
            }
            // The songs the station plays now and next first: their lines are the ones heard soon.
            let soon = lock(&self.shared.upcoming).get(st).cloned().unwrap_or_default();
            let (i, soon) = match next_up(&soon, &done, idents, &mut folder) {
                Next::Song { song, soon } => (song, soon),
                Next::Idents => {
                    // The idents, all of them, and those of the times of day.
                    idents = true;
                    for (k, line) in self.writer.write(&ask(Kind::Ident, None)).into_iter().enumerate() {
                        jobs.push(job(line, Slot::Ident, Kind::Ident, Mood::of_ident(k)));
                    }
                    for d in Daypart::ALL {
                        for line in self.writer.write(&ask(Kind::Ident, Some(d))) {
                            jobs.push(job(line, Slot::Day(d), Kind::Ident, Mood::of_daypart(d)));
                        }
                    }
                    if let Some(p) = self.make(st, &mut jobs, piper, index, made, generation) {
                        return p;
                    }
                    continue;
                }
                Next::End => break,
            };
            done[i] = true;
            let path = &station.songs[i];
            // Its intro window.
            let window = match index.intro(&self.root, path) {
                Some(w) => w,
                None => {
                    let pause = || {
                        std::thread::sleep(Duration::from_millis(2));
                        !self.stopped()
                    };
                    let w = match crate::decode::head_mono(path, crate::intro::LOOKED_AT, pause) {
                        Ok((rate, samples)) => crate::intro::window(&samples, rate),
                        Err(e) if e == "stopped" => return Pass::Stopped,
                        Err(_) => None,
                    };
                    if let Some((size, modified)) = stamp(path) {
                        index.intros.insert(key(&self.root, path), IntroInfo { size, modified, end: w });
                    }
                    w
                }
            };
            if let Some(end) = window {
                lock(&self.ready).stations[st].windows.insert(i, end);
            }
            // Its lines, from its tags.
            let tags = crate::decode::tags(path).unwrap_or_default();
            let song = Song::from_tags(tags.title.as_deref(), tags.artist.as_deref(), &file_title(path));
            let seed = seed_of(&key(&self.root, path));
            for (kind, count) in [(Kind::Intro, INTROS_A_SONG), (Kind::Back, BACKS_A_SONG)] {
                let asked = Ask { kind, lang, station: name, song: Some(&song), daypart: None, count, seed };
                for (k, line) in self.writer.write(&asked).into_iter().enumerate() {
                    let slot = if kind == Kind::Intro { Slot::Intro(i) } else { Slot::Back(i) };
                    jobs.push(job(line, slot, kind, Mood::of_song_line(kind, k)));
                }
            }
            if soon {
                // Heard soon: the lines of this time of day first.
                let part = Daypart::of_hour(self.shared.hour());
                jobs.sort_by_key(|j| !j.mood.fits(part));
            }
            let (started, before) = (Instant::now(), *made);
            if let Some(p) = self.make(st, &mut jobs, piper, index, made, generation) {
                return p;
            }
            if soon && *made > before {
                tracing::info!(
                    "radio: \"{name}\": the DJ's lines of \"{}\", played now or next, made ({} in {:.1} s)",
                    file_title(path),
                    *made - before,
                    started.elapsed().as_secs_f32()
                );
            }
        }
        Pass::Done
    }

    /// Makes `jobs` (those not kept already) and hands them to the mixer;
    /// `Some` when the pass is to end.
    fn make(
        &self,
        st: usize,
        jobs: &mut Vec<Job>,
        piper: &mut Speakers,
        index: &mut Index,
        made: &mut usize,
        generation: u32,
    ) -> Option<Pass> {
        let dir = self.dir();
        for job in jobs.drain(..) {
            if self.stopped() {
                return Some(Pass::Stopped);
            }
            if self.changed(generation) {
                return Some(Pass::Changed);
            }
            let path = dir.join(clip_file(job.key));
            let info = match index.clips.get(&job.key) {
                Some(&i) if path.is_file() => Some(i),
                _ => self.speak(&job.text, &path, piper, job.fx, &job.style).inspect(|&i| {
                    index.clips.insert(job.key, i);
                    *made += 1;
                    if made.is_multiple_of(SAVE_EVERY) {
                        self.save(index);
                    }
                }),
            };
            let Some(info) = info else {
                if let Some(why) = piper.broken() {
                    tracing::warn!("radio: \"{}\": the DJ stops speaking for now: {why}", self.stations[st].name);
                    lock(&self.ready).problem = Some(why);
                    return Some(Pass::Done);
                }
                continue;
            };
            let clip = Clip { path, seconds: info.seconds, gain: db_to_gain(info.db), id: job.id, text: job.text, mood: job.mood };
            let mut r = lock(&self.ready);
            let s = &mut r.stations[st];
            let list = match job.slot {
                Slot::Intro(i) => s.intros.entry(i).or_default(),
                Slot::Back(i) => s.backs.entry(i).or_default(),
                Slot::Ident => &mut s.idents,
                Slot::Day(d) => &mut s.days[d.index()],
            };
            if !list.iter().any(|c| c.path == clip.path) {
                list.push(clip);
            }
        }
        None
    }

    /// One line spoken into `path` in `style`: Piper's sound (in a file of
    /// its own first), given the broadcast sound when `fx`, written and measured.
    fn speak(&self, text: &str, path: &Path, piper: &mut Speakers, fx: bool, style: &Style) -> Option<ClipInfo> {
        let raw = path.with_extension("piper.wav");
        let _ = std::fs::remove_file(&raw);
        let made = match piper.speak(text, &raw, style) {
            Ok(()) => self.finish(&raw, path, fx, style),
            Err(e) => {
                tracing::debug!("radio: the DJ's line {text:?} not made: {e}");
                None
            }
        };
        let _ = std::fs::remove_file(&raw);
        made
    }

    /// Piper's file `raw` as the line kept in `path`, and its length and
    /// gain. Its rate is written off by the style's spread, so that it plays
    /// that much faster or slower (and higher or lower).
    fn finish(&self, raw: &Path, path: &Path, fx: bool, style: &Style) -> Option<ClipInfo> {
        let (rate, samples) = crate::decode::head_mono(raw, LONGEST_LINE, || !self.stopped()).ok()?;
        if rate == 0 || (samples.len() as f32) < SHORTEST_LINE * rate as f32 {
            return None;
        }
        let out = if fx { crate::voicefx::process(&samples, rate) } else { samples };
        let heard = style.rate(rate);
        let lufs = crate::voicefx::loudness(&out, heard);
        write_whole(path, &crate::voicefx::wav_mono16(&out, heard)).ok()?;
        Some(ClipInfo { seconds: out.len() as f32 / heard as f32, db: loudness_gain_db(lufs) })
    }
}

#[cfg(test)]
impl Prep {
    /// One pass over the stations, here and now (the tests, the sample mixes).
    pub(crate) fn prepare(&self) {
        lock(&self.ready).stations = vec![StationReady::default(); self.stations.len()];
        let mut index = Index::read(&self.dir());
        let mut said = HashSet::new();
        let generation = self.shared.dj_gen.load(Ordering::Acquire);
        let _ = self.pass(generation, &mut index, &mut said);
    }
}

/// The longest line read back from Piper, and the shortest kept, in seconds.
const LONGEST_LINE: f32 = 60.0;
const SHORTEST_LINE: f32 = 0.2;

/// How long one line may take Piper.
const ONE_LINE: Duration = Duration::from_secs(60);

/// The Pipers of one voice, one a preset (a few at most), each started at
/// its first line and ended when dropped.
struct Speakers {
    program: PathBuf,
    voice: PathBuf,
    each: Vec<Speaker>,
}

impl Speakers {
    fn new(program: PathBuf, voice: PathBuf) -> Speakers {
        Speakers { program, voice, each: Vec::new() }
    }

    /// Speaks `text` in `style` into the WAV file `out`.
    fn speak(&mut self, text: &str, out: &Path, style: &Style) -> Result<(), String> {
        let at = match self.each.iter().position(|s| s.preset == style.preset) {
            Some(i) => i,
            None => {
                self.each.push(Speaker::new(self.program.clone(), self.voice.clone(), style.preset));
                self.each.len() - 1
            }
        };
        self.each[at].speak(text, out, style.speaker)
    }

    /// Why a Piper failed, if one did: no more lines from these.
    fn broken(&self) -> Option<String> {
        self.each.iter().find_map(|s| s.broken.clone())
    }
}

/// One Piper for one voice and preset, started at the first line and ended when dropped.
struct Speaker {
    program: PathBuf,
    voice: PathBuf,
    preset: Preset,
    running: Option<Running>,
    /// Set once Piper failed: no more lines from it.
    broken: Option<String>,
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    answers: Receiver<String>,
}

impl Speaker {
    fn new(program: PathBuf, voice: PathBuf, preset: Preset) -> Speaker {
        Speaker { program, voice, preset, running: None, broken: None }
    }

    fn start(&self) -> Result<Running, String> {
        let mut cmd = Command::new(&self.program);
        cmd.arg("--model").arg(&self.voice).arg("--json-input").arg("--quiet").args(self.preset.args());
        if let Some(dir) = self.program.parent() {
            cmd.current_dir(dir);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window, and only the time the processor has left over.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
            cmd.creation_flags(CREATE_NO_WINDOW | IDLE_PRIORITY_CLASS);
        }
        let mut child = cmd.spawn().map_err(|e| format!("Piper ({}) did not start: {e}", self.program.display()))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err("Piper's input and output are not there".to_owned());
        };
        let (tx, answers) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("radio: piper".into()).spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        if let Err(e) = spawned {
            let _ = child.kill();
            return Err(format!("no thread for Piper's output ({e})"));
        }
        Ok(Running { child, stdin, answers })
    }

    /// Speaks `text` into the WAV file `out`, by `speaker` of the voice when given.
    fn speak(&mut self, text: &str, out: &Path, speaker: Option<u32>) -> Result<(), String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        if self.running.is_none() {
            match self.start() {
                Ok(r) => self.running = Some(r),
                Err(why) => {
                    self.broken = Some(why.clone());
                    return Err(why);
                }
            }
        }
        let Some(r) = self.running.as_mut() else { return Err("Piper is not running".to_owned()) };
        let request = request(text, out, speaker);
        let sent = r.stdin.write_all(request.as_bytes()).and_then(|()| r.stdin.flush());
        let answer = match sent {
            Ok(()) => r.answers.recv_timeout(ONE_LINE),
            Err(e) => {
                let why = format!("Piper stopped taking lines ({e})");
                self.broken = Some(why.clone());
                return Err(why);
            }
        };
        match answer {
            Ok(_) if out.is_file() => Ok(()),
            Ok(_) => Err("Piper made no file".to_owned()),
            Err(RecvTimeoutError::Timeout) => {
                let why = format!("Piper gave no answer in {} s", ONE_LINE.as_secs());
                self.broken = Some(why.clone());
                Err(why)
            }
            Err(RecvTimeoutError::Disconnected) => {
                let why = "Piper ended".to_owned();
                self.broken = Some(why.clone());
                Err(why)
            }
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        if let Some(Running { mut child, stdin, .. }) = self.running.take() {
            // Its input closed, it ends by itself; a moment later it is ended.
            drop(stdin);
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// One line of Piper's JSON input: its text, its file, and its speaker
/// when given (the only things Piper 2023.11.14-2 takes per line).
fn request(text: &str, out: &Path, speaker: Option<u32>) -> String {
    let speaker = speaker.map_or(String::new(), |s| format!(", \"speaker_id\": {s}"));
    format!("{{\"text\": {}, \"output_file\": {}{speaker}}}\n", json(text), json(&out.to_string_lossy()))
}

/// `text` as a JSON string.
fn json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    fn voice(name: &str, size: u64) -> VoiceFile {
        let lang = Lang::from_tag(name).unwrap();
        VoiceFile { name: name.into(), path: PathBuf::from(format!("{name}.onnx")), lang, size, modified: 7, speakers: Vec::new(), speaker: None }
    }

    /// The key changes with the text and with the voice (its name, its file), and only then.
    #[test]
    fn the_cache_key_is_the_text_and_the_voice() {
        let v = voice("en_US-norman-medium", 100);
        let s = Style::of(Kind::Intro, Mood::Plain, 7);
        let k = clip_key("Next up, Song by Band.", &v, true, &s);
        assert_eq!(k, clip_key("Next up, Song by Band.", &v, true, &s), "the same each time");
        assert_ne!(k, clip_key("Next up, Song by Other Band.", &v, true, &s), "changed tags");
        assert_ne!(k, clip_key("Next up, Song by Band.", &voice("en_US-other-medium", 100), true, &s), "another voice");
        assert_ne!(k, clip_key("Next up, Song by Band.", &voice("en_US-norman-medium", 101), true, &s), "the voice's file replaced");
        assert_ne!(k, clip_key("Next up, Song by Band.", &v, false, &s), "without the broadcast sound");
        assert_ne!(k, clip_key("Next up, Song by Band.", &v, true, &Style::of(Kind::Intro, Mood::Calm, 7)), "another style");
        assert_eq!(clip_file(0xab), "00000000000000ab.wav");
        assert_ne!(seed_of("Rock/a.mp3"), seed_of("Rock/b.mp3"));
    }

    #[test]
    fn the_lists_round_trip_and_bad_lines_are_passed_over() {
        let mut i = Index::default();
        i.clips.insert(0x1234, ClipInfo { seconds: 2.5, db: 4.25 });
        i.intros.insert("Rock/a.mp3".into(), IntroInfo { size: 10, modified: 20, end: Some(7.5) });
        i.intros.insert("Rock/b.mp3".into(), IntroInfo { size: 11, modified: 21, end: None });
        let (c, t) = i.format();
        assert_eq!(Index::parse(&c, &t), i);
        let bad = Index::parse("zz\t1\t2\n12\tx\t3\n13\t1\n", "a\t1\t2\n");
        assert!(bad.clips.is_empty() && bad.intros.is_empty());
        let s = Scratch::new("speech-index");
        i.write(&s.0).unwrap();
        assert_eq!(Index::read(&s.0), i);
        // A changed song's window is measured again.
        s.file("Rock/a.mp3");
        let path = s.0.join("Rock").join("a.mp3");
        let (size, modified) = stamp(&path).unwrap();
        i.intros.insert("Rock/a.mp3".into(), IntroInfo { size, modified, end: Some(6.0) });
        assert_eq!(i.intro(&s.0, &path), Some(Some(6.0)));
        std::fs::write(&path, b"changed").unwrap();
        assert_eq!(i.intro(&s.0, &path), None);
    }

    #[test]
    fn choices_read_and_written() {
        for c in Choice::ALL {
            assert_eq!(Choice::parse(c.as_text()), Some(c));
        }
        assert_eq!(Choice::parse("ON"), Some(Choice::Auto));
        assert_eq!(Choice::parse("de-DE"), Some(Choice::Lang(Lang::De)));
        assert_eq!(Choice::parse("klingon"), None);
        assert_eq!(Choice::Auto.lang(Lang::De), Some(Lang::De));
        assert_eq!(Choice::Off.lang(Lang::De), None);
    }

    /// The voices of a folder by language, the one named first; Piper in its
    /// folder or below it; and why not, when either is missing.
    #[test]
    fn piper_and_the_voices_are_found_or_said_missing() {
        let s = Scratch::new("speech-tools");
        let mut config = Config::in_root(&s.0);
        let err = tools(&config, Lang::En).unwrap_err();
        assert!(err.contains("Piper not found"), "{err}");
        let exe = if cfg!(windows) { "piper.exe" } else { "piper" };
        s.file(&format!("_voice/piper/piper/{exe}"));
        let err = tools(&config, Lang::En).unwrap_err();
        assert!(err.contains("no en voice"), "{err}");
        for f in ["en_US-b-medium.onnx", "en_US-b-medium.onnx.json", "en_GB-a-low.onnx", "en_GB-a-low.onnx.json", "de_DE-c-high.onnx", "de_DE-c-high.onnx.json", "en_US-nojson.onnx", "fr_FR-x.onnx", "fr_FR-x.onnx.json"] {
            s.file(&format!("_voice/voices/{f}"));
        }
        let found = voices(&config.voices);
        assert_eq!(found.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["de_DE-c-high", "en_GB-a-low", "en_US-b-medium"]);
        let (program, en) = tools(&config, Lang::En).unwrap();
        assert!(program.ends_with(Path::new("piper").join(exe)));
        assert_eq!(en.name, "en_GB-a-low", "the first of its language");
        config.voice_en = Some("en_US-b-medium".into());
        assert_eq!(tools(&config, Lang::En).unwrap().1.name, "en_US-b-medium", "the one named");
        config.voice_en = Some("gone".into());
        assert_eq!(tools(&config, Lang::En).unwrap().1.name, "en_GB-a-low", "named but not there: the first");
        assert_eq!(tools(&config, Lang::De).unwrap().1.lang, Lang::De);
        // The program named directly.
        config.piper = s.0.join("_voice").join("piper").join("piper").join(exe);
        assert!(tools(&config, Lang::De).is_ok());
        // An emotional voice goes first for its language unless another is named.
        let map = r#"{"num_speakers": 3, "speaker_id_map": {"amused": 0, "neutral": 1, "sleepy": 2}, "x": {}}"#;
        std::fs::write(s.0.join("_voice/voices/de_DE-d_emotional-medium.onnx"), b"x").unwrap();
        std::fs::write(s.0.join("_voice/voices/de_DE-d_emotional-medium.onnx.json"), map).unwrap();
        let de = tools(&config, Lang::De).unwrap().1;
        assert_eq!(de.name, "de_DE-d_emotional-medium");
        assert_eq!(de.speakers, [("amused".to_owned(), 0), ("neutral".to_owned(), 1), ("sleepy".to_owned(), 2)]);
        config.voice_de = Some("de_DE-c-high".into());
        assert_eq!(tools(&config, Lang::De).unwrap().1.name, "de_DE-c-high", "the one named");
    }

    /// `de_DE-mls-medium` (236 people, no emotions) goes first for German,
    /// before an emotional voice; its lines are all made by one speaker,
    /// the one set if it has it, else its default, and Piper is told so.
    #[test]
    fn the_mls_voice_goes_first_with_one_speaker() {
        let s = Scratch::new("speech-mls");
        let exe = if cfg!(windows) { "piper.exe" } else { "piper" };
        s.file(&format!("_voice/piper/{exe}"));
        let mut config = Config::in_root(&s.0);
        let emotional = r#"{"speaker_id_map": {"amused": 0, "neutral": 1}}"#;
        let ids: Vec<String> = (0..236).map(|i| format!("\"{}\": {i}", 2422 + 7 * i)).collect();
        let mls = format!("{{\"num_speakers\": 236, \"speaker_id_map\": {{{}}}, \"inference\": {{}}}}", ids.join(", "));
        std::fs::create_dir_all(&config.voices).unwrap();
        for (name, json) in [("de_DE-thorsten_emotional-medium", emotional.to_owned()), ("de_DE-thorsten-high", "{}".to_owned())] {
            std::fs::write(s.0.join(format!("_voice/voices/{name}.onnx")), b"x").unwrap();
            std::fs::write(s.0.join(format!("_voice/voices/{name}.onnx.json")), json).unwrap();
        }
        // Without it, the Thorsten voices a player may still have speak as before.
        let de = tools(&config, Lang::De).unwrap().1;
        assert_eq!((de.name.as_str(), de.speaker), ("de_DE-thorsten_emotional-medium", None));
        std::fs::write(s.0.join("_voice/voices/de_DE-mls-medium.onnx"), b"x").unwrap();
        std::fs::write(s.0.join("_voice/voices/de_DE-mls-medium.onnx.json"), &mls).unwrap();
        let de = tools(&config, Lang::De).unwrap().1;
        assert_eq!(de.name, "de_DE-mls-medium", "mls first");
        assert_eq!(de.speakers.len(), 236);
        assert_eq!(de.emotions(), None, "many people, no emotions");
        assert_eq!(de.speaker, Some(MLS_SPEAKER), "its default speaker");
        // Each line by that speaker, whatever its kind and mood, and Piper is told it.
        for (kind, mood) in [(Kind::Intro, Mood::Bright), (Kind::Back, Mood::Plain), (Kind::Ident, Mood::Calm)] {
            let style = line_style(&de, de.emotions().as_ref(), kind, mood, 99);
            assert_eq!(style.speaker, Some(MLS_SPEAKER));
            assert_ne!(style.preset, Preset::Hushed, "no hushed speakers to match");
            assert!(request("Hallo", Path::new("a.wav"), style.speaker).contains(&format!("\"speaker_id\": {MLS_SPEAKER}")));
        }
        // Another speaker set; one it does not have: the default.
        config.speaker = Some(17);
        let de = tools(&config, Lang::De).unwrap().1;
        assert_eq!(de.speaker, Some(17));
        let other = line_style(&de, None, Kind::Intro, Mood::Plain, 99);
        assert_ne!(clip_key("Hallo", &de, true, &other), clip_key("Hallo", &de, true, &Style { speaker: Some(MLS_SPEAKER), ..other }), "made anew for another speaker");
        config.speaker = Some(500);
        assert_eq!(tools(&config, Lang::De).unwrap().1.speaker, Some(MLS_SPEAKER));
        // Named, the emotional one speaks, by its emotions, not a fixed speaker.
        config.voice_de = Some("de_DE-thorsten_emotional-medium".into());
        let de = tools(&config, Lang::De).unwrap().1;
        assert_eq!(de.speaker, None);
        assert_eq!(line_style(&de, de.emotions().as_ref(), Kind::Back, Mood::Plain, 1).speaker, Some(1), "neutral");
        // A voice of one speaker: none named to Piper.
        config.voice_de = Some("de_DE-thorsten-high".into());
        let de = tools(&config, Lang::De).unwrap().1;
        assert_eq!(de.speaker, None);
        assert_eq!(line_style(&de, None, Kind::Intro, Mood::Plain, 1).speaker, None);
    }

    /// The speakers of a voice's settings, and none where there are none.
    #[test]
    fn the_speakers_are_read_from_the_voices_settings() {
        let map = speaker_map(r#"{"num_speakers": 2, "speaker_id_map": { "b": 1 , "a" : 0 }, "inference": {"noise_scale": 0.667}}"#);
        assert_eq!(map, [("a".to_owned(), 0), ("b".to_owned(), 1)]);
        assert!(speaker_map(r#"{"num_speakers": 1, "speaker_id_map": {}}"#).is_empty());
        assert!(speaker_map(r#"{"num_speakers": 1}"#).is_empty());
        assert!(speaker_map("x").is_empty());
        assert!(speaker_map(r#"{"speaker_id_map": "oops", "y": {"a": 1}}"#).is_empty());
    }

    /// Piper's input line, with a speaker only when one is given.
    #[test]
    fn a_request_names_the_speaker_when_given() {
        let out = Path::new("a.wav");
        assert_eq!(request("Hi", out, None), "{\"text\": \"Hi\", \"output_file\": \"a.wav\"}\n");
        assert_eq!(request("Hi", out, Some(5)), "{\"text\": \"Hi\", \"output_file\": \"a.wav\", \"speaker_id\": 5}\n");
    }

    /// The lines of the hour's mood are taken, all when none suits.
    #[test]
    fn lines_suit_the_hour() {
        let clip = |id, mood| Clip { path: PathBuf::new(), seconds: 1.0, gain: 1.0, id, text: String::new(), mood };
        let list = [clip(1, Mood::Bright), clip(2, Mood::Plain), clip(3, Mood::Calm)];
        let ids = |v: Vec<&Clip>| v.iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(suited(&list, Daypart::Morning)), [1, 2]);
        assert_eq!(ids(suited(&list, Daypart::Evening)), [2, 3]);
        assert_eq!(ids(suited(&list, Daypart::Night)), [3]);
        assert_eq!(ids(suited(&list[..2], Daypart::Night)), [1, 2], "none calm: all");
    }

    /// Sample lines to listen to without the game: for each language a few
    /// lines of each style, made as the DJ makes them (its speaking style,
    /// the emotional voice where there is one, the broadcast sound), and for
    /// an emotional voice one line by each speaker used, into the folder
    /// `PALMLINE_RADIO_DJ_SAMPLES`, with `texts.tsv` naming each line. Run
    /// by hand: `PALMLINE_RADIO_DJ_SAMPLES=<folder>
    /// PALMLINE_RADIO_PIPER=<piper folder> PALMLINE_RADIO_VOICES=<voices
    /// folder> cargo test -p palmline-radio dj_style_samples -- --ignored`.
    #[test]
    #[ignore = "needs Piper and voices; writes WAV files"]
    fn dj_style_samples() {
        use crate::lines::Templates;
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let out = PathBuf::from(var("PALMLINE_RADIO_DJ_SAMPLES"));
        std::fs::create_dir_all(&out).unwrap();
        let mut config = Config::in_root(&out);
        config.piper = PathBuf::from(var("PALMLINE_RADIO_PIPER"));
        config.voices = PathBuf::from(var("PALMLINE_RADIO_VOICES"));
        let shared = Arc::new(Shared::for_test(0, false));
        let prep = Prep { root: out.clone(), stations: Vec::new(), config: config.clone(), shared, ready: Default::default(), writer: Box::new(Templates) };
        let song = Song::from_tags(Some("Neon Harbor"), Some("The Night Shift"), "x");
        let mut texts = String::from("file\tvoice\tstyle\ttext\n");
        let mut make = |file: String, text: &str, style: Style, voice: &VoiceFile, piper: &mut Speakers| {
            let made = prep.speak(text, &out.join(&file), piper, true, &style);
            assert!(made.is_some(), "{file}: {:?}", piper.broken());
            texts.push_str(&format!("{file}\t{}\t{}\t{text}\n", voice.name, style.tag()));
        };
        let cases = [
            ("ident", Kind::Ident, Mood::Plain, None),
            ("ident-morning", Kind::Ident, Mood::Bright, Some(Daypart::Morning)),
            ("intro-bright", Kind::Intro, Mood::Bright, None),
            ("intro", Kind::Intro, Mood::Plain, None),
            ("back", Kind::Back, Mood::Plain, None),
            ("ident-night", Kind::Ident, Mood::Calm, Some(Daypart::Night)),
            ("back-night", Kind::Back, Mood::Calm, None),
        ];
        for lang in Lang::ALL {
            let (program, voice) = tools(&config, lang).unwrap();
            let emotions = voice.emotions();
            let mut piper = Speakers::new(program, voice.path.clone());
            for (name, kind, mood, daypart) in cases {
                let ask = Ask { kind, lang, station: "Palm FM", song: Some(&song), daypart, count: 3, seed: seed_of(name) >> 8 };
                for (k, line) in Templates.write(&ask).into_iter().enumerate() {
                    let seed = seed_of(&line.text);
                    let plain = Style::of(kind, mood, seed);
                    let style = emotions.as_ref().map_or(plain, |e| plain.with_emotions(e, kind, mood, seed));
                    make(format!("{}-{name}-{}-after.wav", lang.tag(), k + 1), &line.text, style, &voice, &mut piper);
                }
            }
            if let Some(e) = emotions {
                let text = crate::lines::fill("Na, noch wach? Hier ist {station} – und gleich kommt {title}!", "Palm FM", Some(&song), lang);
                for (who, id, preset) in [("neutral", Some(e.neutral), Preset::Upbeat), ("amused", e.amused, Preset::Upbeat), ("surprised", e.surprised, Preset::Upbeat), ("sleepy", e.sleepy, Preset::Hushed), ("whisper", e.whisper, Preset::Hushed)] {
                    let Some(id) = id else { continue };
                    make(format!("{}-speaker-{who}-after.wav", lang.tag()), &text, Style { preset, speaker: Some(id), spread: 0 }, &voice, &mut piper);
                }
            }
        }
        std::fs::write(out.join("texts.tsv"), texts).unwrap();
    }

    /// The pitch of a voice in `samples` at `rate` (the median of its loud
    /// stretches, in Hz, from their autocorrelation); none when hardly
    /// anything is voiced.
    fn pitch(samples: &[f32], rate: u32) -> Option<f32> {
        let f0s = pitches(samples, rate);
        if f0s.len() < 5 {
            return None;
        }
        Some(f0s[f0s.len() / 2])
    }

    /// The pitch of each voiced stretch of `samples` at `rate`, in Hz, low to high.
    fn pitches(samples: &[f32], rate: u32) -> Vec<f32> {
        // At half the rate: enough for a speaking voice.
        let x: Vec<f32> = samples.chunks(2).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
        let rate = rate as usize / 2;
        let (win, lo, hi) = (rate / 25, rate / 400, rate / 60);
        let loudest = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let mut f0s = Vec::new();
        let mut at = 0;
        while at + win + hi < x.len() {
            let w = &x[at..at + win + hi];
            let energy: f32 = w[..win].iter().map(|v| v * v).sum();
            if (energy / win as f32).sqrt() > loudest * 0.1 {
                let r: Vec<f32> = (lo..=hi)
                    .map(|lag| {
                        let c: f32 = (0..win).map(|i| w[i] * w[i + lag]).sum();
                        let e: f32 = (0..win).map(|i| w[i + lag] * w[i + lag]).sum();
                        c / (energy * e).sqrt().max(1e-9)
                    })
                    .collect();
                let best = r.iter().fold(0.0f32, |m, &v| m.max(v));
                // The shortest period nearly as alike as the best: no octave down.
                if best > 0.6
                    && let Some(k) = r.iter().position(|&v| v >= best * 0.9)
                {
                    f0s.push(rate as f32 / (lo + k) as f32);
                }
            }
            at += win / 2;
        }
        f0s.sort_by(f32::total_cmp);
        f0s
    }

    /// The speakers of `de_DE-mls-medium` side by side: the same two DJ lines
    /// (an intro with a song's title, a back-announce), made as the DJ makes
    /// them (speaking style, the broadcast sound), by eight of its speakers
    /// (four low and four high voices, by the pitch of a probe of every
    /// seventh), one WAV file a speaker, and `speakers.tsv` with what was
    /// measured of each: Piper's peak and clipped share, the lines' length
    /// (the same text: the pace), the median pitch and its range (10th to
    /// 90th percentile, in semitones). The pick printed: no clipping, a pace
    /// near the middle, the widest pitch range. Run by hand:
    /// `PALMLINE_RADIO_DJ_SAMPLES=<out> PALMLINE_RADIO_PIPER=<piper folder>
    /// PALMLINE_RADIO_VOICES=<folder with the mls voice> cargo test -p
    /// palmline-radio mls_speaker_samples -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs Piper and de_DE-mls-medium; writes WAV files"]
    fn mls_speaker_samples() {
        use crate::lines::Templates;
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let out = PathBuf::from(var("PALMLINE_RADIO_DJ_SAMPLES"));
        let work = out.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mut config = Config::in_root(&out);
        config.piper = PathBuf::from(var("PALMLINE_RADIO_PIPER"));
        config.voices = PathBuf::from(var("PALMLINE_RADIO_VOICES"));
        config.voice_de = Some("de_DE-mls-medium".into());
        let (program, voice) = tools(&config, Lang::De).unwrap();
        assert_eq!(voice.name, "de_DE-mls-medium");
        let shared = Arc::new(Shared::for_test(0, false));
        let prep = Prep { root: out.clone(), stations: Vec::new(), config: config.clone(), shared, ready: Default::default(), writer: Box::new(Templates) };
        let song = Song::from_tags(Some("Warnung"), Some("Kontra K"), "x");
        let lines: Vec<(Kind, Mood, String)> = [(Kind::Intro, Mood::Bright), (Kind::Back, Mood::Plain)]
            .iter()
            .map(|&(kind, mood)| {
                let ask = Ask { kind, lang: Lang::De, station: "Palm FM", song: Some(&song), daypart: None, count: 1, seed: 7 };
                (kind, mood, Templates.write(&ask).remove(0).text)
            })
            .collect();
        let mut piper = Speakers::new(program, voice.path.clone());
        // Every seventh speaker's pitch, on Piper's own sound.
        let mut heard: Vec<(u32, f32)> = Vec::new();
        for (_, id) in voice.speakers.iter().step_by(7) {
            let raw = work.join("probe.wav");
            let style = Style { preset: Preset::Upbeat, speaker: Some(*id), spread: 0 };
            if piper.speak(&lines[0].2, &raw, &style).is_err() {
                continue;
            }
            let Ok((rate, x)) = crate::decode::head_mono(&raw, 20.0, || true) else { continue };
            if let Some(p) = pitch(&x, rate) {
                heard.push((*id, p));
            }
        }
        let mut who: Vec<(u32, &str)> = Vec::new();
        for (to, tag) in [(110.0f32, "low"), (200.0, "high")] {
            let mut near = heard.clone();
            near.sort_by(|a, b| (a.1 - to).abs().total_cmp(&(b.1 - to).abs()));
            who.extend(near.into_iter().take(4).map(|(id, _)| (id, tag)));
        }
        let mut table = String::from("file\tspeaker\tname\tvoice\tpiper_peak\tclipped_share\theard_peak\tseconds\tpitch_hz\tpitch_range_semitones\n");
        let mut rows: Vec<(u32, f32, f32, f32)> = Vec::new();
        for (id, tag) in who {
            let mut v = voice.clone();
            v.speaker = Some(id);
            let (mut all, mut raw_all, mut rate) = (Vec::new(), Vec::new(), 22_050);
            let mut seconds = 0.0f32;
            for (k, (kind, mood, text)) in lines.iter().enumerate() {
                let mut style = line_style(&v, None, *kind, *mood, seed_of(text));
                style.spread = 0;
                let raw = work.join(format!("raw{k}.wav"));
                piper.speak(text, &raw, &style).unwrap();
                raw_all.extend(crate::decode::head_mono(&raw, 60.0, || true).unwrap().1);
                let one = work.join(format!("line{k}.wav"));
                let made = prep.speak(text, &one, &mut piper, true, &style).unwrap_or_else(|| panic!("{id}: {:?}", piper.broken()));
                seconds += made.seconds;
                let (r, x) = crate::decode::head_mono(&one, 60.0, || true).unwrap();
                rate = r;
                all.extend(x);
                all.extend(std::iter::repeat_n(0.0, r as usize * 7 / 10));
            }
            let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let clipped = raw_all.iter().filter(|v| v.abs() >= 0.99).count() as f32 / raw_all.len() as f32;
            let f0 = pitches(&raw_all, rate);
            let (median, range) = if f0.len() >= 5 {
                let at = |q: f32| f0[((f0.len() - 1) as f32 * q) as usize];
                (at(0.5), 12.0 * (at(0.9) / at(0.1)).log2())
            } else {
                (0.0, 0.0)
            };
            let file = format!("mls-speaker-{id:03}.wav");
            std::fs::write(out.join(&file), crate::voicefx::wav_mono16(&all, rate)).unwrap();
            let name = voice.speakers.iter().find(|(_, i)| *i == id).map_or("", |(n, _)| n.as_str());
            table.push_str(&format!("{file}\t{id}\t{name}\t{tag}\t{:.3}\t{clipped:.5}\t{:.3}\t{seconds:.2}\t{median:.0}\t{range:.1}\n", peak(&raw_all), peak(&all)));
            rows.push((id, clipped, seconds, range));
        }
        // The pick: no clipping, a pace within a tenth of the middle one, the widest range.
        let mut paces: Vec<f32> = rows.iter().map(|r| r.2).collect();
        paces.sort_by(f32::total_cmp);
        let middle = paces[paces.len() / 2];
        let pick = rows
            .iter()
            .filter(|r| r.1 < 0.0005 && (r.2 / middle - 1.0).abs() <= 0.1)
            .max_by(|a, b| a.3.total_cmp(&b.3))
            .map(|r| r.0);
        table.push_str(&format!("# pick by measure (not by ear): speaker {pick:?}; the middle pace {middle:.2} s for both lines\n"));
        let texts: String = lines.iter().enumerate().map(|(k, (_, _, t))| format!("{}\t{t}\n", k + 1)).collect();
        std::fs::write(out.join("speakers.tsv"), &table).unwrap();
        std::fs::write(out.join("lines.tsv"), texts).unwrap();
        println!("{table}");
        let _ = std::fs::remove_dir_all(&work);
    }

    /// The English candidate voices side by side: the same four DJ lines
    /// (a morning ident, an intro, a back-announce, a night ident) with the
    /// speaking styles and the broadcast sound, one WAV file a voice (of a
    /// voice of many speakers, three low and three high ones by pitch). Run
    /// by hand: `PALMLINE_RADIO_DJ_SAMPLES=<out> PALMLINE_RADIO_PIPER=<piper
    /// folder> PALMLINE_RADIO_EN_CANDIDATES=<voices> cargo test -p
    /// palmline-radio en_voice_samples -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs Piper and the candidate voices; writes WAV files"]
    fn en_voice_samples() {
        use crate::lines::Templates;
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let out = PathBuf::from(var("PALMLINE_RADIO_DJ_SAMPLES"));
        let dir = PathBuf::from(var("PALMLINE_RADIO_EN_CANDIDATES"));
        let program = program(&PathBuf::from(var("PALMLINE_RADIO_PIPER"))).expect("no Piper there");
        let work = out.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let shared = Arc::new(Shared::for_test(0, false));
        let prep = Prep { root: out.clone(), stations: Vec::new(), config: Config::in_root(&out), shared, ready: Default::default(), writer: Box::new(Templates) };
        let song = Song::from_tags(Some("Neon Harbor"), Some("The Night Shift"), "x");
        let cases = [(Kind::Ident, Mood::Bright, Some(Daypart::Morning)), (Kind::Intro, Mood::Bright, None), (Kind::Back, Mood::Plain, None), (Kind::Ident, Mood::Calm, Some(Daypart::Night))];
        let lines: Vec<(Kind, Mood, String)> = cases
            .iter()
            .map(|&(kind, mood, daypart)| {
                let ask = Ask { kind, lang: Lang::En, station: "Palm FM", song: Some(&song), daypart, count: 1, seed: 7 };
                (kind, mood, Templates.write(&ask).remove(0).text)
            })
            .collect();
        let mut table = String::from("file\tvoice\tspeaker\tpitch_hz\n");
        for voice in voices(&dir).into_iter().filter(|v| v.lang == Lang::En) {
            let mut piper = Speakers::new(program.clone(), voice.path.clone());
            let mut who: Vec<(String, Option<u32>, Option<f32>)> = Vec::new();
            if voice.speakers.len() <= 1 {
                who.push((String::new(), None, None));
            } else {
                // Some of its speakers heard, every so many: their pitch.
                let step = (voice.speakers.len() / 32).max(1);
                let mut heard: Vec<(String, u32, f32)> = Vec::new();
                for (name, id) in voice.speakers.iter().step_by(step) {
                    let raw = work.join("probe.wav");
                    let style = Style { preset: Preset::Upbeat, speaker: Some(*id), spread: 0 };
                    if piper.speak(&lines[1].2, &raw, &style).is_err() {
                        continue;
                    }
                    let Ok((rate, s)) = crate::decode::head_mono(&raw, 20.0, || true) else { continue };
                    if let Some(p) = pitch(&s, rate) {
                        heard.push((name.clone(), *id, p));
                    }
                }
                for (to, tag) in [(105.0f32, "m"), (205.0, "f")] {
                    let mut near = heard.clone();
                    near.sort_by(|a, b| (a.2 - to).abs().total_cmp(&(b.2 - to).abs()));
                    for (name, id, p) in near.into_iter().take(3) {
                        who.push((format!("{name}-{tag}"), Some(id), Some(p)));
                    }
                }
            }
            for (tag, speaker, p) in who {
                let file = if tag.is_empty() { format!("{}.wav", voice.name) } else { format!("{}-{tag}.wav", voice.name) };
                let mut all: Vec<f32> = Vec::new();
                let mut rate = 22_050;
                for (k, (kind, mood, text)) in lines.iter().enumerate() {
                    let mut style = Style::of(*kind, *mood, seed_of(text));
                    style.speaker = speaker;
                    style.spread = 0;
                    let one = work.join(format!("line{k}.wav"));
                    prep.speak(text, &one, &mut piper, true, &style).unwrap_or_else(|| panic!("{file}: {:?}", piper.broken()));
                    let (r, s) = crate::decode::head_mono(&one, 60.0, || true).unwrap();
                    rate = r;
                    all.extend(s);
                    all.extend(std::iter::repeat_n(0.0, r as usize * 7 / 10));
                }
                let probe = p.map_or(String::new(), |p| format!("{p:.0}"));
                std::fs::write(out.join(&file), crate::voicefx::wav_mono16(&all, rate)).unwrap();
                table.push_str(&format!("{file}\t{}\t{}\t{probe}\n", voice.name, speaker.map_or(String::new(), |s| s.to_string())));
                println!("{file}");
            }
        }
        std::fs::write(out.join("speakers.tsv"), table).unwrap();
        let texts: String = lines.iter().enumerate().map(|(k, (_, _, t))| format!("{}\t{t}\n", k + 1)).collect();
        std::fs::write(out.join("lines.tsv"), texts).unwrap();
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn the_songs_heard_soon_are_made_first() {
        let mut done = vec![false; 6];
        let mut folder = 0;
        let mut order = Vec::new();
        let mut idents = false;
        // Songs 4 and 2 play now and next; 4 is done meanwhile, then 5 comes into the queue.
        let queue = |step: usize| if step < 4 { vec![4, 2] } else { vec![2, 5] };
        for step in 0..20 {
            match next_up(&queue(step), &done, idents, &mut folder) {
                Next::Song { song, soon } => {
                    done[song] = true;
                    order.push((song, soon));
                }
                Next::Idents => {
                    idents = true;
                    order.push((usize::MAX, false));
                }
                Next::End => break,
            }
        }
        let i = usize::MAX;
        assert_eq!(order, [(4, true), (2, true), (i, false), (0, false), (5, true), (1, false), (3, false)]);
        // A queue naming songs that are not there (a station changed) is passed over.
        let mut f = 0;
        assert_eq!(next_up(&[9], &[true, false], true, &mut f), Next::Song { song: 1, soon: false });
        assert_eq!(next_up(&[], &[true, true], true, &mut f), Next::End);
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json(r#"He said "hi" \ C:\x"#), r#""He said \"hi\" \\ C:\\x""#);
        assert_eq!(json("a\nb\u{1}"), "\"a\\nb\\u0001\"");
        assert_eq!(json("Grüße"), "\"Grüße\"");
    }
}
