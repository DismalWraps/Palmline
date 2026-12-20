//! The mixer's thread: decides what plays, decodes it and mixes it into
//! the queue the output plays from, about 150 ms ahead.
//!
//! - Heard: the picked station, while the player sits in a vehicle with
//!   the game's own radio off and the game ticks. Every change fades over
//!   [`FADE`]. The game not ticking (its pause menu, the map, a loading
//!   screen) or the F1 menu holds the station where it is: faded out, then
//!   nothing decoded until the game runs again. Leaving the vehicle, the
//!   game's radio coming on, another station picked: faded out, and the
//!   station's place kept in its clock, which runs on.
//! - Tuned in, a station joins its clock (`crate::schedule::Clock`): the
//!   song it would be playing, that far in.
//! - Through the game, the game no longer playing the station (the player
//!   got out, another station, the radio off) takes no more frames: after
//!   [`GRACE`] the station goes on unheard like the others, its clock
//!   keeping the time since it was last heard.
//! - Between songs, never silence: every change is an equal-power
//!   crossfade of [`CROSSFADE`], in whatever order the songs come. The
//!   silence at a song's start and end, and a quiet outro far under the
//!   song's own level, are taken off (`crate::decode::silent_head`,
//!   `crate::decode::tail_of`), so the crossfade is over the music. The
//!   next song is opened as the change is decided, its start decoded
//!   before the crossfade.
//! - The DJ's turn is never used up unheard: a turn that comes while the
//!   player does not hear the station (on foot by a car that plays it, the
//!   station running on unheard), finds nothing ready to say, or is still
//!   speaking from the change before, goes to the next change heard
//!   (`crate::schedule::Turns::owe`).
//! - The change is decided [`DECIDE`] before the song's audible end
//!   ([`Plan`]): the next song (decided ahead in the station's queue, whose
//!   next songs are shared for the DJ's lines to be made first), and what
//!   comes over it. After every N songs a DJ clip or a jingle; both always
//!   over music, the songs ducked under them (by the duck setting, 9 dB
//!   unless changed). A jingle starts with the crossfade, the next song
//!   coming up under its end.
//! - The spoken DJ (`crate::speech`), where a station has it on and lines
//!   are ready: in a DJ's turn mostly a line of the songs, an intro line
//!   over the next song's intro (when the song has an intro window,
//!   `crate::intro`, the line fits in) or a back-announce of the song
//!   ending, over its last seconds and on into the crossfade; now and then
//!   an ident or a line of the time of day, placed like a back-announce.
//!   Nothing ready: the change goes without a line, never waiting for one.
//!   A station with recorded `_dj` clips too takes either at random. The
//!   lines heard last of each kind do not come again soon
//!   (`crate::lines::Recent`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::decode::{MOST_HEAD, MOST_TAIL, Source};
use crate::files::{self, Gains};
use crate::gain::{CROSSFADE, DUCK_DOWN, DUCK_UP, FADE, Fader, RATE, db_to_gain, equal_power, replaygain_db, soft_clip};
use crate::lines::{Daypart, Recent};
use crate::output::Queue;
use crate::scan::{Station, file_title};
use crate::schedule::{Between, Clock, Rng, pick_clip};
use crate::speech::{self, Choice, Clip};
use crate::{Notice, Notify, Shared};

/// Frames mixed at a time, and how far ahead of the output.
const BLOCK: usize = 480;
const LEAD: usize = RATE as usize * 150 / 1000;
/// How long before a song's audible end the change is decided: the
/// crossfade, and the most a line over the old song's end starts before it.
const DECIDE: usize = ((CROSSFADE + TALK_BEFORE + 0.5) * RATE as f32) as usize;
/// How far each file is decoded ahead: past [`DECIDE`] and the most
/// silence taken off a song's end, so that its end is known in time.
const AHEAD: usize = DECIDE + MOST_TAIL + RATE as usize / 2;
/// Decoded at most a block, so a new file fills up over a moment, not at once.
const FILL_STEP: usize = BLOCK * 8;
/// A song's length before it was measured.
const GUESS: f64 = 200.0;
/// How long a notice stays on screen.
const SHOWN: Duration = Duration::from_secs(3);
/// No in-game tick for this long: the game does not run (its menu, the map,
/// a loading screen).
const NO_TICK: Duration = Duration::from_millis(300);
/// Songs tried in a row before a station is given up for now, and for how long.
const TRIES: usize = 5;
const RETRY: Duration = Duration::from_secs(60);
/// A spoken line starts this long after the song began to go down under it.
const PRE_DUCK: f32 = 0.15;
/// A line over the old song's end: the share of it spoken before the
/// crossfade, at most [`TALK_BEFORE`]; the rest goes over the crossfade.
const BEFORE_SHARE: f32 = 0.6;
const TALK_BEFORE: f32 = 4.0;
/// Room left between an intro line's end and the voice of the song coming in.
const ROOM: f32 = 0.3;
/// In a DJ's turn: how often an ident (or a line of the time of day) comes
/// though a line of the songs is ready; of those, how often a line of the
/// time of day; with an intro and a back-announce ready, how often the intro.
const IDENT_SHARE: f64 = 0.15;
const DAY_SHARE: f64 = 0.5;
const INTRO_SHARE: f64 = 0.55;
/// The songs decided ahead after the next one, their lines made early too.
const LOOK_AHEAD: usize = 2;
/// Through the game: not played by it for this long, the station goes on
/// unheard (a shorter break, as when the game changes its carrier song,
/// goes on where it stood).
const GRACE: f64 = 2.0;
/// A song's start or end taken off is logged from this many frames on.
const SAID: usize = RATE as usize / 2;

fn frames(seconds: f32) -> usize {
    (seconds.max(0.0) * RATE as f32) as usize
}

fn seconds(frames: usize) -> f64 {
    frames as f64 / RATE as f64
}

/// A place in a song as the log has it: `3:21.4`.
fn at_clock(s: f64) -> String {
    let s = s.max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
}

/// What the spoken DJ says in a turn.
#[derive(Debug, Clone, PartialEq)]
enum Talk {
    /// Over the next song's intro (which ends that many seconds in).
    Intro(Clip, f32),
    /// Over the old song's end and on into the crossfade.
    Outro(Clip),
}

/// The DJ's clip waiting to start.
#[derive(Debug, Clone, PartialEq)]
enum Pending {
    /// One of the station's `_dj` files.
    Recorded(usize),
    Spoken(Clip),
}

/// The song change ahead, decided [`DECIDE`] before the old song's end.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    next: usize,
    /// Over the next song's start, as the old one is gone: a spoken intro
    /// line (and where the song's intro ends) or a recorded `_dj` clip.
    intro: Option<(Pending, Option<f32>)>,
    /// A jingle over the change.
    jingle: Option<usize>,
}

pub(crate) struct Library {
    pub root: PathBuf,
    pub stations: Vec<Station>,
    pub gains: Arc<Mutex<Gains>>,
    /// Lengths the files' containers gave when played, for those not
    /// measured yet.
    pub heard: Mutex<HashMap<PathBuf, f64>>,
    /// The spoken DJ's lines made so far (`crate::speech`).
    pub speech: Arc<Mutex<speech::Ready>>,
    /// The spoken DJ set for every station alike (`PALMLINE_RADIO_DJ_VOICE`).
    pub speech_for_all: Option<Choice>,
}

impl Library {
    fn gains(&self) -> std::sync::MutexGuard<'_, Gains> {
        self.gains.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn length(&self, path: &Path) -> f64 {
        let measured = self.gains().get(&self.root, path).map(|g| g.seconds);
        let heard = || self.heard.lock().unwrap_or_else(PoisonError::into_inner).get(path).copied();
        measured.or_else(heard).filter(|&s| s > 1.0).unwrap_or(GUESS)
    }

    /// The gain of a file: measured, else its ReplayGain tag, else none.
    fn gain(&self, path: &Path, tagged: Option<f32>) -> f32 {
        let db = match self.gains().get(&self.root, path) {
            Some(g) => g.db,
            None => tagged.map_or(0.0, replaygain_db),
        };
        db_to_gain(db)
    }
}

/// One file playing.
struct Voice {
    src: Source,
    /// The song's index in its station; none for a clip.
    song: Option<usize>,
    gain: f32,
    level: Fader,
    /// Seconds into the file it started at, and frames played since.
    start: f64,
    played: u64,
    /// Frames of silence before it starts.
    delay: usize,
    line: String,
    /// What the game's radio shows of it: the title (or the file's name)
    /// and the artist.
    title: String,
    artist: Option<String>,
}

impl Voice {
    fn open(lib: &Library, path: &Path, song: Option<usize>, start: f64, level: f32) -> Result<Voice, String> {
        let src = Source::open(path, start)?;
        if let Some(seconds) = src.seconds() {
            lib.heard.lock().unwrap_or_else(PoisonError::into_inner).insert(path.to_owned(), seconds);
        }
        let gain = lib.gain(path, src.tags().replaygain);
        let line = src.tags().line(&file_title(path));
        let title = src.tags().title.clone().unwrap_or_else(|| file_title(path));
        let artist = src.tags().artist.clone();
        Ok(Voice { src, song, gain, level: Fader::at(level), start, played: 0, delay: 0, line, title, artist })
    }

    fn at(&self) -> f64 {
        self.start + self.played as f64 / RATE as f64
    }

    /// Faded out, or nothing left.
    fn over(&self) -> bool {
        self.src.done() || (self.level.value == 0.0 && self.level.target() == 0.0)
    }

    /// The frames left before the silence at its end, once its end is
    /// decoded, the delay included.
    fn audible_left(&self) -> Option<usize> {
        self.src.audible_left().map(|r| r + self.delay)
    }

    fn frame(&mut self, extra: f32) -> [f32; 2] {
        if self.delay > 0 {
            self.delay -= 1;
            return [0.0; 2];
        }
        let g = self.gain * equal_power(self.level.step()) * extra;
        match self.src.pop() {
            Some(f) => {
                self.played += 1;
                [f[0] * g, f[1] * g]
            }
            None => [0.0; 2],
        }
    }
}

/// The station being played (or held).
struct On {
    station: usize,
    song: Option<Voice>,
    next: Option<Voice>,
    jingle: Option<Voice>,
    dj: Option<Voice>,
    /// Frames until the DJ's clip starts, and which.
    dj_wait: Option<(usize, Pending)>,
    duck: Fader,
    /// The change ahead, once decided.
    plan: Option<Plan>,
    /// The next song of the plan, opened as it was decided: its start is
    /// decoded (and its silence found) before the crossfade.
    coming: Option<Voice>,
}

pub(crate) struct Engine {
    pub lib: Library,
    pub shared: Arc<Shared>,
    pub ring: Arc<dyn Queue>,
    pub notify: Notify,
    pub rng: Rng,
    pub clocks: Vec<Clock>,
    /// How often the DJ speaks as the clocks have it (`Shared::dj_every` changes it).
    dj_every: u32,
    last_clip: Vec<(Option<usize>, Option<usize>)>,
    /// Each station's spoken lines heard last: intros, back-announces, idents.
    recent: Vec<[Recent; 3]>,
    on: Option<On>,
    master: Fader,
    shown_until: Option<Instant>,
    presses: u32,
    retry_at: Option<Instant>,
    block: Vec<[f32; 2]>,
    /// The player hears the station now (heard, and through the game the
    /// player's own radio plays it).
    listening: bool,
    /// Through the game: since when the game has not played the station.
    unheard_since: Option<f64>,
}

impl Engine {
    pub fn new(lib: Library, shared: Arc<Shared>, ring: Arc<dyn Queue>, notify: Notify) -> Engine {
        let dj_every = shared.dj_every.load(Ordering::Acquire);
        let mut rng = Rng::new(seed());
        let clocks = lib
            .stations
            .iter()
            .map(|s| Clock::start(s.songs.len(), dj_every, &mut rng, 0.0, |i| lib.length(&s.songs[i])))
            .collect();
        let last_clip = vec![(None, None); lib.stations.len()];
        let recent = vec![Default::default(); lib.stations.len()];
        let presses = shared.presses.load(Ordering::Acquire);
        let mut e = Engine {
            lib,
            shared,
            ring,
            notify,
            rng,
            clocks,
            dj_every,
            last_clip,
            recent,
            on: None,
            master: Fader::at(0.0),
            shown_until: None,
            presses,
            retry_at: None,
            block: vec![[0.0; 2]; BLOCK],
            listening: false,
            unheard_since: None,
        };
        for st in 0..e.clocks.len() {
            let song = e.clocks[st].song;
            e.publish_upcoming(st, Some(song), None);
        }
        e
    }

    /// The songs station `st` plays now and next (and a few after, decided
    /// ahead now), for the DJ's lines to be made for them first.
    fn publish_upcoming(&mut self, st: usize, now: Option<usize>, next: Option<usize>) {
        let mut list: Vec<usize> = now.into_iter().chain(next).collect();
        list.extend(self.clocks[st].deck.upcoming(LOOK_AHEAD, &mut self.rng));
        if let Some(slot) = speech::lock(&self.shared.upcoming).get_mut(st) {
            *slot = list;
        }
    }

    fn now(&self) -> f64 {
        self.shared.epoch.elapsed().as_secs_f64()
    }

    fn show(&mut self, notice: Notice) {
        (self.notify)(Some(&notice));
        self.shown_until = Some(Instant::now() + SHOWN);
    }

    pub fn run(mut self) {
        while !self.shared.stop.load(Ordering::Acquire) {
            self.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.ring.set_active(false);
    }

    fn step(&mut self) {
        let s = self.shared.clone();
        let picked = s.picked();
        let in_vehicle = s.in_vehicle.load(Ordering::Acquire);
        let game_radio = s.game_radio_on.load(Ordering::Acquire) && !s.ignore_game_radio.load(Ordering::Acquire);
        let every = s.dj_every.load(Ordering::Acquire);
        if every != self.dj_every {
            self.dj_every = every;
            for c in &mut self.clocks {
                c.turns.set_every(every);
            }
        }
        let ticking = !s.held.load(Ordering::Acquire) && s.since_tick().is_some_and(|d| d < NO_TICK);
        let wanted = picked.filter(|_| in_vehicle && !game_radio);

        let presses = s.presses.load(Ordering::Acquire);
        if presses != self.presses {
            self.presses = presses;
            self.picked_now(picked, in_vehicle && game_radio);
        }
        if let Some(until) = self.shown_until
            && Instant::now() >= until
        {
            self.shown_until = None;
            (self.notify)(None);
        }

        if self.on.is_none()
            && ticking
            && let Some(st) = wanted
            && self.retry_at.is_none_or(|t| Instant::now() >= t)
        {
            self.tune(st);
        }
        let Some(on_station) = self.on.as_ref().map(|o| o.station) else {
            self.ring.set_active(self.ring.len() > 0);
            return;
        };
        let heard = wanted == Some(on_station) && ticking;
        self.listening = heard && s.listening.load(Ordering::Acquire);
        // Through the game, the game no longer plays the station: it takes no
        // frames, and the mixer would stand still where it was. After a
        // moment the station goes on unheard, from when that began.
        if s.in_game && wanted != Some(on_station) {
            let now = self.now();
            let since = *self.unheard_since.get_or_insert(now);
            if now - since >= GRACE {
                tracing::info!(
                    "radio: \"{}\": the game has not played it for {GRACE:.0} s: it goes on unheard, its clock keeping time",
                    self.lib.stations[on_station].name
                );
                self.off_at(since);
                return;
            }
        } else {
            self.unheard_since = None;
        }
        let target = if heard { 1.0 } else { 0.0 };
        if self.master.target() != target {
            self.master.to(target, FADE);
        }
        if !heard && self.master.value == 0.0 {
            if wanted != Some(on_station) {
                self.off();
            }
            // Held (the game does not run): nothing is decoded until it does.
            self.ring.set_active(self.ring.len() > 0);
            return;
        }
        self.ring.set_active(true);
        while self.ring.len() < LEAD {
            if !self.render() {
                break;
            }
        }
    }

    /// The key picked a station (or off): say so, and keep it for the next start.
    fn picked_now(&mut self, picked: Option<usize>, game_radio_on: bool) {
        let name = picked.map(|i| self.lib.stations[i].name.clone());
        match &name {
            Some(n) => tracing::info!("radio: station \"{n}\" picked"),
            None => tracing::info!("radio: off"),
        }
        if let Err(e) = files::write_state(&self.lib.root, name.as_deref()) {
            tracing::warn!("radio: .state not written: {e}");
        }
        self.show(match name {
            Some(station) => Notice::Picked { station, game_radio_on },
            None => Notice::Off,
        });
    }

    /// Joins station `st` where its clock says.
    fn tune(&mut self, st: usize) {
        let now = self.now();
        let (song, pos) = {
            let lib = &self.lib;
            let station = &lib.stations[st];
            let clock = &mut self.clocks[st];
            clock.advance(now, CROSSFADE as f64, &mut self.rng, |i| lib.length(&station.songs[i]));
            if clock.pos > lib.length(&station.songs[clock.song]) - CROSSFADE as f64 - 1.0 {
                (clock.deck.next(&mut self.rng).unwrap_or(0), 0.0)
            } else {
                (clock.song, clock.pos)
            }
        };
        let name = self.lib.stations[st].name.clone();
        let Some(voice) = self.open_song(st, song, pos, 1.0, true) else {
            tracing::warn!("radio: \"{name}\": none of its songs could be played; trying again in a minute");
            self.retry_at = Some(Instant::now() + RETRY);
            return;
        };
        self.retry_at = None;
        self.publish_upcoming(st, voice.song, None);
        let (line, at) = (voice.line.clone(), voice.start);
        self.clocks[st].note(voice.song.unwrap_or(0), at, now);
        let head = trimmed_head(&voice);
        tracing::info!("radio: \"{name}\" on: {line} (joined at {}:{:02}){head}", at as u64 / 60, at as u64 % 60);
        self.on = Some(On {
            station: st,
            song: Some(voice),
            next: None,
            jingle: None,
            dj: None,
            dj_wait: None,
            duck: Fader::at(1.0),
            plan: None,
            coming: None,
        });
        self.master = Fader::at(0.0);
        self.master.to(1.0, FADE);
        self.ring.tuned();
        if let Some(v) = self.on.as_ref().and_then(|o| o.song.as_ref()) {
            self.shared.now_playing(&name, &v.title, v.artist.as_deref());
        }
        self.show(Notice::Song { station: name, song: line });
    }

    /// Opens song `song` of station `st` (or the next ones, if it does not
    /// open). From its start, with `skip`, the silence before its first
    /// sound is taken off now ([`skip_head`]; else that is left to
    /// the caller, once its start is decoded).
    fn open_song(&mut self, st: usize, mut song: usize, mut start: f64, level: f32, skip: bool) -> Option<Voice> {
        for _ in 0..TRIES.min(self.lib.stations[st].songs.len()).max(1) {
            let path = &self.lib.stations[st].songs[song];
            match Voice::open(&self.lib, path, Some(song), start, level) {
                Ok(mut v) => {
                    if skip {
                        skip_head(&mut v);
                    }
                    return Some(v);
                }
                Err(e) => tracing::warn!("radio: {} not played: {e}", files::key(&self.lib.root, path)),
            }
            song = self.clocks[st].deck.next(&mut self.rng).unwrap_or(0);
            start = 0.0;
        }
        None
    }

    fn open_clip(&self, path: PathBuf) -> Option<Voice> {
        match Voice::open(&self.lib, &path, None, 0.0, 1.0) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!("radio: {} not played: {e}", files::key(&self.lib.root, &path));
                None
            }
        }
    }

    /// The station stops being heard: its place stays in its clock.
    fn off(&mut self) {
        let now = self.now();
        self.off_at(now);
    }

    /// The station stopped being heard at `at` (the radio's own time): its
    /// place then stays in its clock, which runs on from there.
    fn off_at(&mut self, at: f64) {
        self.unheard_since = None;
        if let Some(on) = self.on.take()
            && let Some(v) = on.song.as_ref().or(on.next.as_ref())
        {
            self.clocks[on.station].note(v.song.unwrap_or(0), v.at(), at);
        }
        // The queue keeps the fade's last frames: they play out.
    }

    /// Mixes one block into the queue; `false` when there is nothing to play.
    fn render(&mut self) -> bool {
        let Some(mut on) = self.on.take() else { return false };
        self.advance(&mut on);
        if on.song.is_none() && on.next.is_none() && on.jingle.is_none() {
            // Nothing opened: the station is given up for a while.
            tracing::warn!("radio: \"{}\": no song could be played; trying again in a minute", self.lib.stations[on.station].name);
            self.on = Some(on);
            self.off();
            self.retry_at = Some(Instant::now() + RETRY);
            return false;
        }
        // Through the game its own radio volume applies, not ours.
        let volume = if self.shared.in_game { 1.0 } else { crate::gain::volume_gain(self.shared.volume.load(Ordering::Acquire)) };
        for out in self.block.iter_mut() {
            let m = self.master.step() * volume;
            let duck = on.duck.step();
            let mut acc = [0.0f32; 2];
            for v in [&mut on.song, &mut on.next].into_iter().flatten() {
                let f = v.frame(duck);
                acc = [acc[0] + f[0], acc[1] + f[1]];
            }
            for v in [&mut on.jingle, &mut on.dj].into_iter().flatten() {
                let f = v.frame(1.0);
                acc = [acc[0] + f[0], acc[1] + f[1]];
            }
            *out = [soft_clip(acc[0] * m), soft_clip(acc[1] * m)];
        }
        self.ring.push(&self.block);
        let now = self.now();
        if let Some(v) = on.song.as_ref() {
            self.clocks[on.station].note(v.song.unwrap_or(0), v.at(), now);
        }
        self.on = Some(on);
        true
    }

    /// Before a block: decoding ahead, and what starts or ends now.
    fn advance(&mut self, on: &mut On) {
        for v in [&mut on.song, &mut on.next, &mut on.jingle, &mut on.dj].into_iter().flatten() {
            let want = AHEAD.min(v.src.queued() + FILL_STEP);
            v.src.fill(want);
        }
        // The next song: its start, as far as silence is looked for there.
        if let Some(v) = on.coming.as_mut() {
            v.src.fill((MOST_HEAD + 1).min(v.src.queued() + FILL_STEP));
        }
        let st = on.station;
        // The song nears its audible end: the change is decided, then made as the crossfade begins.
        if on.next.is_none() {
            let left = match &on.song {
                Some(v) => v.audible_left(),
                None => Some(0),
            };
            if let Some(left) = left {
                if on.plan.is_none() && left <= DECIDE {
                    self.plan(on, left);
                }
                if on.plan.is_some() && left <= frames(CROSSFADE) {
                    self.change(on, left);
                }
            }
        }
        if let Some((wait, pending)) = on.dj_wait.take() {
            if wait <= BLOCK && !self.listening {
                // Nobody would hear it: the turn goes to the next change heard.
                self.clocks[st].turns.owe(Between::Dj);
                tracing::info!(
                    "radio: \"{}\": the DJ's line left for the next change: the player does not hear the station now",
                    self.lib.stations[st].name
                );
            } else if wait <= BLOCK {
                let voice = match pending {
                    Pending::Recorded(clip) => self.open_clip(self.lib.stations[st].dj[clip].clone()),
                    Pending::Spoken(clip) => self.open_spoken(st, &clip).map(|mut v| {
                        // The song goes down first, the voice comes in on its way.
                        v.delay = frames(PRE_DUCK);
                        v
                    }),
                };
                if let Some(v) = voice {
                    on.duck.to(self.duck_gain(), DUCK_DOWN);
                    on.dj = Some(v);
                }
            } else {
                on.dj_wait = Some((wait - BLOCK, pending));
            }
        }
        if on.dj.as_ref().is_some_and(Voice::over) {
            on.dj = None;
        }
        if on.jingle.as_ref().is_some_and(Voice::over) {
            on.jingle = None;
        }
        // Nothing over the songs any more: they come back up.
        if on.dj.is_none() && on.jingle.is_none() && on.duck.target() < 1.0 {
            on.duck.to(1.0, DUCK_UP);
        }
        if on.song.as_ref().is_none_or(Voice::over) && on.next.is_some() {
            on.song = on.next.take();
        }
    }

    /// Decides the change ahead, `left` frames before the song's audible
    /// end: the next song, and what comes over the change. A line over the
    /// old song's end is set to start now.
    fn plan(&mut self, on: &mut On, left: usize) {
        let st = on.station;
        let spoken = self.speaks(st);
        let station = &self.lib.stations[st];
        let (recorded, jingles) = (station.dj.len(), station.jingles.len());
        let name = station.name.clone();
        let turns = &mut self.clocks[st].turns;
        let between = if self.listening {
            turns.after_song(recorded > 0 || spoken, jingles > 0)
        } else {
            // Nobody hears this change: a turn that comes now waits for one heard.
            let owed = turns.owes();
            turns.unheard_song();
            if !owed && turns.owes() {
                tracing::info!("radio: \"{name}\": the DJ's turn goes to the next change: the player does not hear the station now");
            }
            Between::Nothing
        };
        let mut next = self.clocks[st].deck.next(&mut self.rng).unwrap_or(0);
        // Opened now, its start decoded before the crossfade (one that does
        // not open is passed over for the next).
        on.coming = self.open_song(st, next, 0.0, 0.0, false);
        if let Some(song) = on.coming.as_ref().and_then(|v| v.song) {
            next = song;
        }
        let prev = on.song.as_ref().and_then(|v| v.song);
        let mut plan = Plan { next, intro: None, jingle: None };
        // Still speaking from the change before (a short song): no other line now.
        let busy = on.dj.is_some() || on.dj_wait.is_some();
        match between {
            Between::Jingle => plan.jingle = pick_clip(&mut self.rng, jingles, self.last_clip[st].1),
            Between::Dj if busy => {
                self.clocks[st].turns.owe(Between::Dj);
                tracing::info!("radio: \"{name}\": the DJ's turn goes to the next change: the line of the change before is not over");
            }
            Between::Dj => {
                // A station with recorded clips too: either, at random.
                if spoken && (recorded == 0 || self.rng.below(2) == 0) {
                    match self.talk(st, prev, next) {
                        Some(Talk::Intro(clip, end)) => plan.intro = Some((Pending::Spoken(clip), Some(end))),
                        Some(Talk::Outro(clip)) => {
                            // Over the old song's end and on into the crossfade, the songs ducked under it.
                            let before = (clip.seconds * BEFORE_SHARE).min(TALK_BEFORE) + PRE_DUCK;
                            let wait = left.saturating_sub(frames(CROSSFADE) + frames(before));
                            on.dj_wait = Some((wait, Pending::Spoken(clip)));
                        }
                        None => {}
                    }
                }
                // A recorded clip: the turn's, or in place of a spoken line that was not there.
                if plan.intro.is_none() && on.dj_wait.is_none() {
                    let (dj_last, jingle_last) = self.last_clip[st];
                    if let Some(i) = pick_clip(&mut self.rng, recorded, dj_last) {
                        self.last_clip[st] = (Some(i), jingle_last);
                        plan.intro = Some((Pending::Recorded(i), None));
                    }
                }
                if plan.intro.is_none() && on.dj_wait.is_none() {
                    // Nothing to say yet: the music goes on, the DJ waits for the next change.
                    self.clocks[st].turns.owe(Between::Dj);
                }
            }
            _ => {}
        }
        self.publish_upcoming(st, prev, Some(next));
        on.plan = Some(plan);
    }

    /// The crossfade begins, `left` frames before the song's audible end:
    /// the old song goes down as the next comes up over the same time, a
    /// jingle over both if one is planned.
    fn change(&mut self, on: &mut On, left: usize) {
        let st = on.station;
        let Some(plan) = on.plan.take() else { return };
        let fade = (left as f32 / RATE as f32).max(0.05);
        let name = self.lib.stations[st].name.clone();
        // For the log: where the old song ends audibly, and what was taken off its end.
        let ending = on.song.as_ref().map(|v| {
            let tail = v.src.tail().unwrap_or_default();
            let end = v.at() + seconds(left.saturating_sub(v.delay));
            let file = v.at() + seconds(v.src.remaining().unwrap_or(0));
            let cut = match tail.frames() {
                n if n <= SAID => String::new(),
                n if tail.quiet > tail.silent => format!(", a quiet outro taken off its last {:.1} s", seconds(n)),
                n => format!(", {:.1} s of silence taken off its end", seconds(n)),
            };
            format!("\"{}\" ends audibly at {} of {}{cut}", v.line, at_clock(end), at_clock(file))
        });
        if let Some(v) = on.song.as_mut() {
            v.level.to(0.0, fade);
        }
        // A jingle from now on, the songs ducked under it: the next song
        // comes up under its end, at the latest as the old one is gone.
        let mut delay = 0;
        let mut over = String::new();
        if let Some(i) = plan.jingle
            && let Some(mut j) = self.open_clip(self.lib.stations[st].jingles[i].clone())
        {
            j.src.skip_head(MOST_HEAD);
            j.src.fill(AHEAD);
            let length = j.src.audible_left().unwrap_or(AHEAD);
            delay = length.saturating_sub(frames(fade)).min(left);
            on.duck.to(self.duck_gain(), DUCK_DOWN);
            self.last_clip[st].1 = Some(i);
            over = format!("; a jingle over it, the next song in after {:.1} s", seconds(delay));
            on.jingle = Some(j);
        }
        // The next song as opened when the change was decided, its start
        // decoded meanwhile; opened now if it was not.
        let coming = on.coming.take().filter(|v| v.song == Some(plan.next));
        let Some(mut v) = coming.or_else(|| self.open_song(st, plan.next, 0.0, 0.0, false)) else { return };
        skip_head(&mut v);
        v.delay = delay;
        v.level.to(1.0, fade);
        let dj = if on.dj.is_some() {
            "; the DJ speaks over it".to_string()
        } else if let Some((wait, _)) = &on.dj_wait {
            format!("; the DJ's line in {:.1} s", seconds(*wait))
        } else {
            String::new()
        };
        over.push_str(&dj);
        if let Some((pending, window)) = plan.intro {
            // The song it was made for, its intro still long enough once its silence is off.
            let fits = match (&pending, window) {
                (Pending::Spoken(clip), Some(end)) => {
                    v.song == Some(plan.next) && v.start as f32 + fade + PRE_DUCK + clip.seconds + ROOM <= end
                }
                _ => true,
            };
            if fits {
                over.push_str(&format!("; the DJ over the next song's start, in {:.1} s", seconds(left) + PRE_DUCK as f64));
                on.dj_wait = Some((left, pending));
            } else {
                // The music goes on; the DJ waits for the next change.
                self.clocks[st].turns.owe(Between::Dj);
                over.push_str("; the intro line left for the next change (the song came in later than its window allows)");
            }
        }
        if let Some(ending) = ending {
            tracing::info!("radio: \"{name}\": change: {ending}; crossfade {fade:.1} s{over}");
        }
        self.started(st, &v);
        on.next = Some(v);
    }

    /// Whether station `st` has its spoken DJ on and lines of it ready.
    fn speaks(&self, st: usize) -> bool {
        let on = self.shared.dj_choices(self.lib.speech_for_all).get(st).is_some_and(|c| *c != Choice::Off);
        on && speech::lock(&self.lib.speech).stations.get(st).is_some_and(speech::StationReady::any)
    }

    /// The gain the songs go down to under the DJ.
    fn duck_gain(&self) -> f32 {
        db_to_gain(-(self.shared.duck_db.load(Ordering::Acquire) as f32))
    }

    /// What the spoken DJ of station `st` says in its turn between song
    /// `prev` (the one ending, if known) and song `next`: mostly a line of
    /// the songs, an intro over `next`'s intro when one fits its window or a
    /// back-announce of `prev`; now and then, or when neither is ready, an
    /// ident or a line of the time of day; none when nothing is ready. The
    /// log says which, and why a line of the songs was not there.
    fn talk(&mut self, st: usize, prev: Option<usize>, next: usize) -> Option<Talk> {
        let part = Daypart::of_hour(self.shared.hour());
        let station = &self.lib.stations[st];
        let song = |i: Option<usize>| i.and_then(|i| station.songs.get(i)).map_or_else(|| "-".to_string(), |p| file_title(p));
        let ready = speech::lock(&self.lib.speech);
        let sr = ready.stations.get(st)?;
        // The line starts as the old song is gone, and ends before the voice of the new one.
        let starts = CROSSFADE + PRE_DUCK;
        let window = sr.windows.get(&next).copied();
        let (intros, no_intro) = match (sr.intros.get(&next), window) {
            (None, _) => (Vec::new(), "its intro lines are not made yet".to_string()),
            (Some(_), None) => (Vec::new(), "it has no intro without singing".to_string()),
            (Some(list), Some(end)) => {
                let fit = speech::suited(list.iter().filter(|c| starts + c.seconds + ROOM <= end), part);
                let why = if fit.is_empty() { format!("its intro ({end:.1} s) is too short for its lines") } else { String::new() };
                (fit, why)
            }
        };
        let (backs, no_back) = match prev.map(|p| sr.backs.get(&p)) {
            None => (Vec::new(), "no song before".to_string()),
            Some(None) => (Vec::new(), "its back-announces are not made yet".to_string()),
            Some(Some(list)) => (speech::suited(list, part), String::new()),
        };
        let day = &sr.days[part.index()];
        let idents: Vec<&Clip> =
            if !day.is_empty() && (sr.idents.is_empty() || self.rng.unit() < DAY_SHARE) { day.iter().collect() } else { speech::suited(&sr.idents, part) };
        let now_and_then = self.rng.unit() < IDENT_SHARE && !idents.is_empty();
        // 0 an intro, 1 a back-announce, 2 an ident (the kinds of `Recent`).
        let which = match (!intros.is_empty(), !backs.is_empty()) {
            _ if now_and_then => 2,
            (true, true) => usize::from(self.rng.unit() >= INTRO_SHARE),
            (true, false) => 0,
            (false, true) => 1,
            (false, false) => 2,
        };
        let name = &station.name;
        let (next_name, prev_name) = (song(Some(next)), song(prev));
        let list = match which {
            0 => {
                let also = if backs.is_empty() { format!(" (no back-announce of \"{prev_name}\": {no_back})") } else { String::new() };
                tracing::info!("radio: \"{name}\": the DJ's turn: an intro of \"{next_name}\"{also}");
                &intros
            }
            1 => {
                let also = if intros.is_empty() { format!(" (no intro of \"{next_name}\": {no_intro})") } else { String::new() };
                tracing::info!("radio: \"{name}\": the DJ's turn: a back-announce of \"{prev_name}\"{also}");
                &backs
            }
            _ if now_and_then => {
                tracing::info!("radio: \"{name}\": the DJ's turn: an ident (now and then)");
                &idents
            }
            _ => {
                let what = if idents.is_empty() { "nothing ready: the music goes on, the turn waits for the next change" } else { "an ident" };
                tracing::info!(
                    "radio: \"{name}\": the DJ's turn: {what}; no line of the songs (no intro of \"{next_name}\": {no_intro}; no back-announce of \"{prev_name}\": {no_back})"
                );
                &idents
            }
        };
        let ids: Vec<u32> = list.iter().map(|c| c.id).collect();
        let i = self.recent[st][which].pick(&mut self.rng, &ids)?;
        let clip = list[i].clone();
        Some(match window {
            Some(end) if which == 0 => Talk::Intro(clip, end),
            _ => Talk::Outro(clip),
        })
    }

    /// A spoken line of station `st` as a voice, at the gain that makes it as loud as the songs.
    fn open_spoken(&self, st: usize, clip: &Clip) -> Option<Voice> {
        let mut v = self.open_clip(clip.path.clone())?;
        v.gain = clip.gain;
        tracing::info!("radio: \"{}\": DJ: {}", self.lib.stations[st].name, clip.text);
        Some(v)
    }

    /// A song begins: the log and the screen say which.
    fn started(&mut self, st: usize, v: &Voice) {
        let name = self.lib.stations[st].name.clone();
        tracing::info!("radio: \"{name}\": {}{}", v.line, trimmed_head(v));
        self.shared.now_playing(&name, &v.title, v.artist.as_deref());
        if self.master.target() > 0.0 {
            self.show(Notice::Song { station: name, song: v.line.clone() });
        }
    }
}

/// A song opened at its start (in its first moment: it plays from its
/// start): the silence before its first sound taken off.
fn skip_head(v: &mut Voice) {
    // Not seeked (`Source::open`): the file plays from 0. Once only.
    if v.start <= 0.5 && v.played == 0 && v.src.head() == 0 {
        v.start = seconds(v.src.skip_head(MOST_HEAD));
    }
}

/// For the log: the silence taken off a song's start, when worth saying.
fn trimmed_head(v: &Voice) -> String {
    let head = v.src.head();
    if head > SAID { format!(" ({:.1} s of silence taken off its start)", seconds(head)) } else { String::new() }
}

fn seed() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    t.as_nanos() as u64 ^ (std::process::id() as u64) << 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use crate::output::Ring;
    use crate::speech::StationReady;

    static SEEN: Mutex<Vec<Notice>> = Mutex::new(Vec::new());

    fn note(n: Option<&Notice>) {
        if let Some(n) = n {
            SEEN.lock().unwrap().push(n.clone());
        }
    }

    /// A station of three short songs, an announcement and a jingle, played
    /// through for a while: songs follow each other, the DJ and the jingle
    /// take turns, something is heard, and the station's place moves on.
    #[test]
    fn a_station_plays_through_with_dj_and_jingle() {
        let s = Scratch::new("engine");
        for (rel, secs, amp) in [("S/a.wav", 3.0, 0.3), ("S/b.wav", 3.0, 0.3), ("S/c.wav", 3.0, 0.3), ("S/_dj/hi.wav", 1.0, 0.3), ("S/_jingles/j.wav", 1.0, 0.3)] {
            let path = s.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::decode::tests::write_wav(&path, 48_000, secs, amp);
        }
        let stations = crate::scan::stations(&s.0);
        assert_eq!(stations.len(), 1);
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default(), speech: Default::default(), speech_for_all: None };
        let shared = {
            let s = Shared::for_test(1, false);
            s.in_vehicle.store(true, Ordering::Release);
            s.volume.store(100, Ordering::Release);
            s.dj_every.store(1, Ordering::Release);
            Arc::new(s)
        };
        let ring = Arc::new(Ring::default());
        let mut e = Engine::new(lib, shared.clone(), ring.clone(), note);
        let mut heard = 0usize;
        let mut loudest = 0.0f32;
        let mut out = vec![[0.0f32; 2]; LEAD * 2];
        // About 20 s of sound, the game ticking all along.
        for _ in 0..(20 * RATE as usize / LEAD) {
            shared.last_tick.store(shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
            e.step();
            let n = ring.pull(&mut out);
            heard += n;
            loudest = out[..n].iter().fold(loudest, |m, f| m.max(f[0].abs()));
        }
        assert!(heard >= 19 * RATE as usize, "{heard} frames");
        assert!(loudest > 0.1 && loudest <= 1.0, "{loudest}");
        let songs = SEEN.lock().unwrap().iter().filter(|n| matches!(n, Notice::Song { .. })).count();
        assert!(songs >= 5, "{songs} songs in 20 s of 3 s songs");
        assert_eq!(e.last_clip[0].0, Some(0), "the DJ spoke");
        assert_eq!(e.last_clip[0].1, Some(0), "a jingle played");
        // Out of the vehicle: faded out, and the place kept.
        shared.in_vehicle.store(false, Ordering::Release);
        for _ in 0..10 {
            shared.last_tick.store(shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
            e.step();
            ring.pull(&mut out);
        }
        assert!(e.on.is_none(), "stopped after the fade");
        assert!(!ring.active.load(Ordering::Acquire) || !ring.is_empty());
        assert!(e.clocks[0].at > 0.0);
    }

    /// Through the game: the frames go to the game's feed at full level
    /// (the volume is the game's), and what plays is there for its radio
    /// to show.
    #[test]
    fn through_the_game_the_feed_gets_the_station() {
        let s = Scratch::new("engine-game");
        let path = s.0.join("S/Some Song.wav");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::decode::tests::write_wav(&path, 48_000, 2.0, 0.3);
        let stations = crate::scan::stations(&s.0);
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default(), speech: Default::default(), speech_for_all: None };
        let shared = {
            let s = Shared::for_test(1, true);
            s.in_vehicle.store(true, Ordering::Release);
            s.volume.store(0, Ordering::Release);
            s.dj_every.store(0, Ordering::Release);
            Arc::new(s)
        };
        let feed = Arc::new(crate::feed::GameFeed::default());
        let mut e = Engine::new(lib, shared.clone(), feed.clone(), note);
        let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
        let mut loudest = 0.0f32;
        for _ in 0..40 {
            shared.last_tick.store(shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
            e.step();
            while feed.queued() > 1024 && feed.take(&mut l, &mut r) {
                loudest = l.iter().fold(loudest, |m, x| m.max(x.abs()));
            }
        }
        assert!(loudest > 0.1, "heard at the game's level whatever our volume: {loudest}");
        let now = shared.now.lock().unwrap().clone().unwrap();
        assert_eq!((now.station.as_str(), now.title.as_str(), now.artist), ("S", "Some Song", None));
    }

    /// Plays station 0 of `e` for `seconds`, the game ticking, and gives what was heard.
    fn play(e: &mut Engine, ring: &Ring, seconds: f32) -> Vec<[f32; 2]> {
        let mut heard = Vec::new();
        let mut out = vec![[0.0f32; 2]; LEAD * 2];
        while heard.len() < (seconds * RATE as f32) as usize {
            e.shared.last_tick.store(e.shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
            e.step();
            let n = ring.pull(&mut out);
            heard.extend_from_slice(&out[..n]);
        }
        heard
    }

    /// The songs are a steady level (no tone to beat against itself), the
    /// DJ's line is silence: what is heard while it speaks is the song
    /// ducked. It goes down by the duck setting (9 dB) smoothly, not in a
    /// step, stays there for the line, and comes back up slower.
    #[test]
    fn the_song_ducks_smoothly_under_an_intro_line() {
        let s = Scratch::new("engine-duck");
        let level = 0.25f32;
        for rel in ["S/a.wav", "S/b.wav"] {
            // Long enough that the song is back up before the next crossfade.
            crate::decode::tests::write_wav_mono(&s.0.join(rel), 48_000, &vec![level; 48_000 * 9], None);
        }
        let line = s.0.join(".dj").join("line.wav");
        crate::decode::tests::write_wav_mono(&line, 48_000, &vec![0.0; 48_000 * 2], None);
        let stations = crate::scan::stations(&s.0);
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default(), speech: Default::default(), speech_for_all: None };
        {
            let clip = Clip { path: line, seconds: 2.0, gain: 1.0, id: 1, text: "Next up".into(), mood: crate::style::Mood::Plain };
            let mut st = StationReady { voice: "en:test".into(), ..StationReady::default() };
            for i in 0..2 {
                st.intros.insert(i, vec![clip.clone()]);
                st.windows.insert(i, 6.0);
            }
            speech::lock(&lib.speech).stations = vec![st];
        }
        let shared = Arc::new(Shared::for_test(1, false));
        shared.in_vehicle.store(true, Ordering::Release);
        shared.volume.store(100, Ordering::Release);
        shared.dj_every.store(1, Ordering::Release);
        shared.dj_voices.lock().unwrap()[0] = Choice::Auto;
        let ring = Arc::new(Ring::default());
        let mut e = Engine::new(lib, shared.clone(), ring.clone(), note);
        e.rng = Rng::new(1);
        let heard: Vec<f32> = play(&mut e, &ring, 40.0).iter().map(|f| f[0]).collect();
        let ducked = level * db_to_gain(-(crate::DUCK_DB as f32));
        // Each stretch at the ducked level for at least a second and a half.
        let near = |x: f32, to: f32| (x - to).abs() < 0.004;
        let mut stretches = Vec::new();
        let mut i = 0;
        while i < heard.len() {
            if near(heard[i], ducked) {
                let from = i;
                while i < heard.len() && near(heard[i], ducked) {
                    i += 1;
                }
                if i - from > 48_000 * 3 / 2 {
                    stretches.push((from, i));
                }
            }
            i += 1;
        }
        assert!(!stretches.is_empty(), "the song never went down under the DJ");
        for (from, to) in stretches {
            // Down: from the full level to the ducked one over about DUCK_DOWN, every frame a small step.
            let top = (0..from).rev().find(|&j| heard[j] >= level * 0.98).expect("full before");
            let down = (from - top) as f32 / RATE as f32;
            assert!((0.2..0.4).contains(&down), "went down in {down} s");
            assert!(heard[top..from].windows(2).all(|w| w[1] <= w[0] + 1e-6 && w[0] - w[1] < 0.002), "down in steps");
            // The line's length at the bottom, the PRE_DUCK lead included.
            let held = (to - from) as f32 / RATE as f32;
            assert!(held > 1.8 && held < 2.6, "held for {held} s");
            // Up again over about DUCK_UP.
            if let Some(back) = (to..heard.len()).find(|&j| heard[j] >= level * 0.98) {
                let up = (back - to) as f32 / RATE as f32;
                assert!((0.45..0.8).contains(&up), "came up in {up} s");
            }
        }
    }

    /// A song of a steady tone at 48 kHz: `head` and `tail` seconds of
    /// silence around `body` seconds of it.
    fn tone_song(path: &Path, hz: f32, head: f32, body: f32, tail: f32) {
        let r = RATE as f32;
        let tau = std::f32::consts::TAU;
        let mut x = vec![0.0f32; (head * r) as usize];
        x.extend((0..(body * r) as usize).map(|i| 0.3 * (tau * hz * i as f32 / r).sin()));
        x.extend(std::iter::repeat_n(0.0, (tail * r) as usize));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::decode::tests::write_wav_mono(path, 48_000, &x, None);
    }

    /// The level of one tone of [`tone_song`] (its RMS).
    const ONE: f32 = 0.3 * std::f32::consts::FRAC_1_SQRT_2;

    /// The level (RMS) of the left side, in windows of 50 ms.
    fn levels(heard: &[[f32; 2]]) -> Vec<f32> {
        heard.chunks(RATE as usize / 20).map(|w| (w.iter().map(|f| f[0] * f[0]).sum::<f32>() / w.len() as f32).sqrt()).collect()
    }

    /// Three songs of tones with silence before and after; a station of
    /// them heard from its first song's start, the DJ every `every` songs
    /// with the lines `ready`.
    fn tone_station(name: &str, ready: Option<StationReady>, every: u32) -> (Scratch, Engine, Arc<Ring>) {
        tone_station_with(name, ready, every, 2.5)
    }

    /// As [`tone_station`], each song ending in `tail` seconds of silence.
    fn tone_station_with(name: &str, ready: Option<StationReady>, every: u32, tail: f32) -> (Scratch, Engine, Arc<Ring>) {
        let s = Scratch::new(name);
        for (file, hz) in [("a.wav", 440.0), ("b.wav", 660.0), ("c.wav", 550.0)] {
            tone_song(&s.0.join("S").join(file), hz, 1.0, 9.0, tail);
        }
        let stations = crate::scan::stations(&s.0);
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default(), speech: Default::default(), speech_for_all: None };
        if let Some(r) = ready {
            speech::lock(&lib.speech).stations = vec![r];
        }
        let shared = Arc::new(Shared::for_test(1, false));
        shared.in_vehicle.store(true, Ordering::Release);
        shared.volume.store(100, Ordering::Release);
        shared.dj_every.store(every, Ordering::Release);
        shared.dj_voices.lock().unwrap()[0] = Choice::Auto;
        let ring = Arc::new(Ring::default());
        let mut e = Engine::new(lib, shared, ring.clone(), note);
        e.rng = Rng::new(3);
        e.clocks[0].pos = 0.0;
        (s, e, ring)
    }

    /// Plays station 0 of `e` for `seconds` as [`play`] does, `watch`ing the
    /// mixer after every step.
    fn play_watching(e: &mut Engine, ring: &Ring, seconds: f32, mut watch: impl FnMut(&Engine)) -> Vec<[f32; 2]> {
        let mut heard = Vec::new();
        let mut out = vec![[0.0f32; 2]; LEAD * 2];
        while heard.len() < (seconds * RATE as f32) as usize {
            e.shared.last_tick.store(e.shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
            e.step();
            watch(e);
            let n = ring.pull(&mut out);
            heard.extend_from_slice(&out[..n]);
        }
        heard
    }

    /// The level stays that of one song all through, from the first second
    /// on: no gap at a change though every song has silence at both ends
    /// (taken off), and the crossfade keeps the power of one song.
    fn assert_no_gap(heard: &[[f32; 2]], low: f32) {
        for (k, l) in levels(heard).iter().enumerate().skip(20) {
            assert!(*l > low && *l < ONE * 1.12, "at {:.2} s the level is {l} (one song: {ONE})", k as f32 / 20.0);
        }
    }

    /// Every change is a crossfade over the music, in the shuffled order
    /// too: never a gap, never louder than one song.
    #[test]
    fn every_change_is_a_crossfade_without_a_gap() {
        let (_s, mut e, ring) = tone_station("engine-flow", None, 0);
        let mut changes = 0;
        let mut was_next = false;
        let heard = play_watching(&mut e, &ring, 45.0, |e| {
            let next = e.on.as_ref().is_some_and(|o| o.next.is_some());
            changes += usize::from(next && !was_next);
            was_next = next;
        });
        assert!(changes >= 4, "{changes} changes in 45 s of 9 s songs");
        assert_no_gap(&heard, ONE * 0.85);
    }

    /// Songs ending in 7 s of silence (more than was ever taken off before;
    /// "Knossi - Alge" ends in 6.7 s): each change is decided by where the
    /// music stops, the crossfade over its last seconds, never a gap.
    #[test]
    fn a_long_silent_tail_crosses_where_the_music_stops() {
        let (_s, mut e, ring) = tone_station_with("engine-silent-tail", None, 0, 7.0);
        let mut starts = Vec::new();
        let mut was_next = false;
        let heard = play_watching(&mut e, &ring, 45.0, |e| {
            let Some(on) = e.on.as_ref() else { return };
            if let Some(new) = on.next.as_ref()
                && !was_next
            {
                // Where the old song was as the change began (the step mixed on past it).
                let came = new.played as f64 / RATE as f64;
                starts.push(on.song.as_ref().unwrap().at() - came);
            }
            was_next = on.next.is_some();
        });
        assert!(starts.len() >= 3, "{starts:?}");
        // The music of each file ends at 10 s (1 s of silence, 9 s of it):
        // the crossfade starts its length before that, the tail's margin after.
        let want = 10.0 + seconds(crate::decode::TAIL_MARGIN) - CROSSFADE as f64;
        for at in &starts {
            assert!((at - want).abs() < 0.05, "crossfade from {at:.2} s into the song, not {want:.2}");
        }
        assert_no_gap(&heard, ONE * 0.85);
    }

    /// With the DJ every second song, the turn that comes while the player
    /// does not hear the station (on foot by a car that plays it) is not used
    /// up: the first change the player hears has it.
    #[test]
    fn a_dj_turn_unheard_goes_to_the_next_change_heard() {
        let s0 = Scratch::new("engine-unheard-line");
        let line = s0.0.join("line.wav");
        crate::decode::tests::write_wav_mono(&line, 48_000, &vec![0.0; 48_000], None);
        let clip = Clip { path: line, seconds: 1.0, gain: 1.0, id: 1, text: "That was it".into(), mood: crate::style::Mood::Plain };
        let mut ready = StationReady { voice: "en:test".into(), ..StationReady::default() };
        for i in 0..3 {
            ready.backs.insert(i, vec![clip.clone()]);
        }
        let (_s, mut e, ring) = tone_station("engine-unheard", Some(ready), 2);
        e.shared.listening.store(false, Ordering::Release);
        let (mut changes, mut was_next) = (0, false);
        let mut spoke_at = Vec::new();
        play_watching(&mut e, &ring, 50.0, |e| {
            let Some(on) = e.on.as_ref() else { return };
            if on.next.is_some() && !was_next {
                changes += 1;
                // The second change (a turn) went by unheard; from now on the player listens.
                if changes == 2 {
                    assert!(e.clocks[0].turns.owes(), "the unheard turn is owed");
                    e.shared.listening.store(true, Ordering::Release);
                }
            }
            was_next = on.next.is_some();
            if on.dj.is_some() && spoke_at.last() != Some(&changes) {
                spoke_at.push(changes);
            }
        });
        assert!(changes >= 4, "{changes} changes");
        // Spoken before the third change (the turn owed), not the fourth (the rhythm's own).
        assert_eq!(spoke_at.first(), Some(&2), "the DJ spoke after changes {spoke_at:?}");
    }

    /// Through the game: the game stops playing the station (it takes no
    /// frames). A short break goes on where it stood; a longer one leaves
    /// the station running unheard, and back it is joined as far on as the
    /// time that passed.
    #[test]
    fn through_the_game_an_unheard_station_keeps_time() {
        let s = Scratch::new("engine-keeps-time");
        for f in ["a.wav", "b.wav"] {
            tone_song(&s.0.join("S").join(f), 440.0, 0.0, 30.0, 0.0);
        }
        let stations = crate::scan::stations(&s.0);
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default(), speech: Default::default(), speech_for_all: None };
        let shared = Arc::new(Shared::for_test(1, true));
        shared.in_vehicle.store(true, Ordering::Release);
        shared.dj_every.store(0, Ordering::Release);
        let feed = Arc::new(crate::feed::GameFeed::default());
        let mut e = Engine::new(lib, shared.clone(), feed.clone(), note);
        e.clocks[0].pos = 1.0;
        let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
        let mut run = |e: &mut Engine, seconds: f32, played: bool| {
            let until = Instant::now() + Duration::from_secs_f32(seconds);
            while Instant::now() < until {
                shared.last_tick.store(shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
                shared.in_vehicle.store(played, Ordering::Release);
                e.step();
                while played && feed.queued() > 1024 && feed.take(&mut l, &mut r) {}
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let at = |e: &Engine| e.on.as_ref().and_then(|o| o.song.as_ref()).map(Voice::at);
        run(&mut e, 0.3, true);
        assert!(at(&e).is_some(), "playing");
        // A short break: where it stood (its first step fills the queue).
        run(&mut e, 0.05, false);
        let before = at(&e).unwrap();
        run(&mut e, 0.5, false);
        assert_eq!(at(&e), Some(before), "held through a short break");
        assert!(e.on.is_some());
        run(&mut e, 0.1, true);
        // A longer one: it goes on unheard.
        run(&mut e, 0.05, false);
        let before = at(&e).unwrap();
        run(&mut e, GRACE as f32 + 0.6, false);
        assert!(e.on.is_none(), "the station runs on unheard");
        // One step back on: where it joins. (More steps here would add what
        // the test drains at once, faster than the game plays it, and an
        // optimised build drains more of it.)
        shared.last_tick.store(shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
        shared.in_vehicle.store(true, Ordering::Release);
        e.step();
        let back = at(&e).expect("joined again");
        let gone = back - before;
        assert!(gone > GRACE + 0.4 && gone < GRACE + 1.5, "joined {gone:.2} s further on");
    }

    /// The DJ's lines (silence here, so what is heard is the music under
    /// them) start over the old song's end and go on into the crossfade:
    /// the music never stops under them, it only goes down.
    #[test]
    fn the_dj_speaks_over_music_never_into_silence() {
        let s0 = Scratch::new("engine-over-lines");
        let line = s0.0.join("line.wav");
        crate::decode::tests::write_wav_mono(&line, 48_000, &vec![0.0; 48_000 * 3], None);
        let clip = Clip { path: line, seconds: 3.0, gain: 1.0, id: 1, text: "That was it".into(), mood: crate::style::Mood::Plain };
        let mut ready = StationReady { voice: "en:test".into(), ..StationReady::default() };
        for i in 0..3 {
            ready.backs.insert(i, vec![clip.clone()]);
        }
        let (_s, mut e, ring) = tone_station("engine-over", Some(ready), 1);
        let (mut spoke, mut before_the_change) = (0, 0);
        let heard = play_watching(&mut e, &ring, 45.0, |e| {
            let Some(on) = e.on.as_ref() else { return };
            if on.dj.is_some() {
                spoke += 1;
                let music = [&on.song, &on.next].into_iter().flatten().any(|v| !v.over() && v.level.target() + v.level.value > 0.0);
                assert!(music, "the DJ speaks with no song under it");
                before_the_change += usize::from(on.next.is_none());
            }
        });
        assert!(spoke > 0 && before_the_change > 0, "the DJ spoke {spoke} times, {before_the_change} before a change");
        // Ducked under the line, never under that.
        let ducked = ONE * db_to_gain(-(crate::DUCK_DB as f32));
        assert_no_gap(&heard, ducked * 0.8);
        let low = levels(&heard).iter().filter(|l| (*l - ducked).abs() < ducked * 0.15).count();
        assert!(low >= 40, "ducked for {low} windows of 50 ms");
    }

    /// The DJ on but nothing ready for these songs: the change goes as ever,
    /// without a line and without waiting for one.
    #[test]
    fn with_no_line_ready_the_change_goes_without_the_dj() {
        let s0 = Scratch::new("engine-none-ready-line");
        let line = s0.0.join("line.wav");
        crate::decode::tests::write_wav_mono(&line, 48_000, &vec![0.0; 48_000], None);
        let clip = Clip { path: line, seconds: 1.0, gain: 1.0, id: 1, text: "Elsewhere".into(), mood: crate::style::Mood::Plain };
        let mut ready = StationReady { voice: "en:test".into(), ..StationReady::default() };
        // Lines of a song the station does not have.
        ready.intros.insert(99, vec![clip.clone()]);
        ready.backs.insert(99, vec![clip]);
        let (_s, mut e, ring) = tone_station("engine-none-ready", Some(ready), 1);
        assert!(e.speaks(0));
        let mut changes = 0;
        let mut was_next = false;
        let heard = play_watching(&mut e, &ring, 40.0, |e| {
            let Some(on) = e.on.as_ref() else { return };
            assert!(on.dj.is_none() && on.dj_wait.is_none() && on.duck.target() == 1.0, "a line with none ready");
            changes += usize::from(on.next.is_some() && !was_next);
            was_next = on.next.is_some();
        });
        assert!(changes >= 3, "{changes} changes");
        assert_no_gap(&heard, ONE * 0.85);
    }

    /// The songs coming are decided ahead and shared: the one that comes
    /// next is the one after the playing song in what was shared before.
    #[test]
    fn the_next_song_is_the_one_shared_ahead() {
        let (_s, mut e, ring) = tone_station("engine-ahead", None, 0);
        let shared = e.shared.clone();
        let mut last = speech::lock(&shared.upcoming)[0].clone();
        assert_eq!(last.len(), 1 + LOOK_AHEAD, "{last:?}");
        assert_eq!(last[0], e.clocks[0].song);
        let mut planned = 0;
        let mut seen = None;
        play_watching(&mut e, &ring, 45.0, |e| {
            let Some(on) = e.on.as_ref() else { return };
            if let Some(p) = &on.plan
                && seen != Some(p.next)
            {
                let now = on.song.as_ref().and_then(|v| v.song).unwrap();
                let at = last.iter().position(|&s| s == now).expect("the playing song was shared");
                assert_eq!(Some(&p.next), last.get(at + 1), "now {now}, shared {last:?}");
                seen = Some(p.next);
                planned += 1;
                last = speech::lock(&e.shared.upcoming)[0].clone();
                assert_eq!(last[..2], [now, p.next]);
            }
        });
        assert!(planned >= 3, "{planned} changes planned");
    }

    /// A sample mix of two song changes with the DJ, to listen to without
    /// the game: three songs given (`PALMLINE_RADIO_FLOW_FILES`, `;`
    /// between), copied into a station in `PALMLINE_RADIO_FLOW_WORK`, its
    /// lines made by the real Piper. Heard from 28 s into the first song:
    /// at its end a back-announce of it over its last seconds and the
    /// crossfade, at the second song's end an intro line over the third
    /// one's start (its intro taken as 12 s long). Writes
    /// `flow-mix-<lang>.wav` and `flow-mix-<lang>.txt`, what came when.
    #[test]
    #[ignore = "needs Piper, voices and songs; writes WAV files"]
    fn flow_sample_mix() {
        use crate::schedule::{Deck, Turns};
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let out = PathBuf::from(var("PALMLINE_RADIO_DJ_SAMPLES"));
        let work = PathBuf::from(var("PALMLINE_RADIO_FLOW_WORK"));
        let files: Vec<PathBuf> = var("PALMLINE_RADIO_FLOW_FILES").split(';').map(PathBuf::from).collect();
        assert_eq!(files.len(), 3, "three songs");
        std::fs::create_dir_all(&out).unwrap();
        for (lang, station) in [(crate::lines::Lang::En, "Palm FM"), (crate::lines::Lang::De, "Radio Sonnenküste")] {
            let root = work.join(lang.tag());
            let dir = root.join(station);
            std::fs::create_dir_all(&dir).unwrap();
            for (k, f) in files.iter().enumerate() {
                let to = dir.join(format!("{} {}", k + 1, f.file_name().unwrap().to_string_lossy()));
                if !to.is_file() {
                    std::fs::copy(f, &to).unwrap();
                }
            }
            let stations = crate::scan::stations(&root);
            let mut config = speech::Config::in_root(&root);
            config.piper = PathBuf::from(var("PALMLINE_RADIO_PIPER"));
            config.voices = PathBuf::from(var("PALMLINE_RADIO_VOICES"));
            let shared = Arc::new(Shared::for_test(1, false));
            shared.dj_voices.lock().unwrap()[0] = Choice::Lang(lang);
            let made: Arc<Mutex<speech::Ready>> = Default::default();
            let prep = speech::Prep { root: root.clone(), stations: stations.clone(), config, shared: shared.clone(), ready: made.clone(), writer: Box::new(crate::lines::Templates) };
            prep.prepare();
            // Only what the two changes are to show.
            let all = speech::lock(&made).stations[0].clone();
            assert!(all.any(), "no lines made: {:?}", speech::lock(&made).problem);
            let only = |m: &HashMap<usize, Vec<Clip>>, i: usize| m.get(&i).map(|l| HashMap::from([(i, l.clone())])).unwrap_or_default();
            let shown = StationReady { voice: all.voice.clone(), backs: only(&all.backs, 0), intros: only(&all.intros, 2), windows: HashMap::from([(2, 12.0)]), ..StationReady::default() };
            let ready = Arc::new(Mutex::new(speech::Ready { stations: vec![shown], ..speech::Ready::default() }));
            let mut gains = Gains::default();
            for p in &stations[0].songs {
                let m = crate::decode::measure(p, || true).unwrap();
                let (size, modified) = files::stamp(p).unwrap();
                let g = files::Gain { size, modified, db: crate::gain::loudness_gain_db(m.lufs), seconds: m.seconds, source: files::Source::Measured };
                gains.by_key.insert(files::key(&root, p), g);
            }
            let lib = Library { root: root.clone(), stations: stations.clone(), gains: Arc::new(Mutex::new(gains)), heard: Default::default(), speech: ready, speech_for_all: None };
            shared.in_vehicle.store(true, Ordering::Release);
            shared.volume.store(100, Ordering::Release);
            shared.dj_every.store(1, Ordering::Release);
            let ring = Arc::new(Ring::default());
            let mut e = Engine::new(lib, shared.clone(), ring.clone(), note);
            // The songs in the folder's order: a shuffle that has them so.
            let (mut rng, mut deck) = (0..)
                .map(|seed| (Rng::new(seed), Deck::new(3)))
                .find(|(r, d)| {
                    let (mut r, mut d) = (r.clone(), d.clone());
                    (0..3).map(|_| d.next(&mut r).unwrap()).eq(0..3)
                })
                .unwrap();
            assert_eq!(deck.next(&mut rng), Some(0));
            e.rng = rng;
            // At 28 s now (the lines took their time: the clock would have moved on).
            let now = e.now();
            e.clocks[0] = Clock { deck, turns: Turns::new(1), song: 0, pos: 28.0, at: now };
            e.publish_upcoming(0, Some(0), None);
            let mut log = String::new();
            let (mut dj, mut next, mut song) = (false, false, None);
            let mut at = 0usize;
            let heard = {
                let mut heard = Vec::new();
                let mut out_block = vec![[0.0f32; 2]; LEAD * 2];
                while heard.len() < 66 * RATE as usize {
                    e.shared.last_tick.store(e.shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
                    e.step();
                    if let Some(on) = e.on.as_ref() {
                        let t = at as f32 / RATE as f32;
                        let name = |v: &Option<Voice>| v.as_ref().map_or(String::new(), |v| v.title.clone());
                        if on.dj.is_some() != dj {
                            dj = on.dj.is_some();
                            log.push_str(&format!("{t:6.2} s  DJ {}\n", if dj { "starts" } else { "ends" }));
                        }
                        if on.next.is_some() != next {
                            next = on.next.is_some();
                            if next {
                                log.push_str(&format!("{t:6.2} s  crossfade from \"{}\" to \"{}\"\n", name(&on.song), name(&on.next)));
                            }
                        }
                        let now = on.song.as_ref().map(|v| v.title.clone());
                        if now != song {
                            log.push_str(&format!("{t:6.2} s  playing \"{}\"\n", now.clone().unwrap_or_default()));
                            song = now;
                        }
                    }
                    let n = ring.pull(&mut out_block);
                    at += n;
                    heard.extend_from_slice(&out_block[..n]);
                }
                heard
            };
            let quietest = levels(&heard).iter().skip(20).fold(f32::MAX, |m, &l| m.min(l));
            log.push_str(&format!("quietest 50 ms after the first second: {:.1} dBFS RMS\n", 20.0 * quietest.max(1e-9).log10()));
            let path = out.join(format!("flow-mix-{}.wav", lang.tag()));
            write_stereo(&path, &heard);
            std::fs::write(out.join(format!("flow-mix-{}.txt", lang.tag())), &log).unwrap();
            println!("{}\n{log}", path.display());
        }
    }

    /// A sample mix of two song changes of real songs, to listen to and to
    /// measure: three songs given (`PALMLINE_RADIO_GAP_FILES`, `;` between;
    /// the first ending in a quiet outro, the second in a long silence),
    /// copied into a station in `PALMLINE_RADIO_FLOW_WORK`, the DJ's lines
    /// made by the real Piper (English). Heard from the first song's start
    /// (as a song plays after a change): a back-announce of each of the first two over its end and
    /// on into the crossfade. Writes `gap-mix-en.wav` (all of it), the two
    /// changes alone (`gap-change-1.wav`, `gap-change-2.wav`, 25 s before
    /// and after) and `gap-mix-en.txt`, what came when.
    #[test]
    #[ignore = "needs Piper, voices and songs; writes WAV files"]
    fn gap_sample_mix() {
        use crate::schedule::{Deck, Turns};
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let out = PathBuf::from(var("PALMLINE_RADIO_DJ_SAMPLES"));
        let work = PathBuf::from(var("PALMLINE_RADIO_FLOW_WORK"));
        let files: Vec<PathBuf> = var("PALMLINE_RADIO_GAP_FILES").split(';').map(PathBuf::from).collect();
        assert_eq!(files.len(), 3, "three songs");
        std::fs::create_dir_all(&out).unwrap();
        let lang = crate::lines::Lang::En;
        let root = work.join("gap");
        let dir = root.join("Palm FM");
        std::fs::create_dir_all(&dir).unwrap();
        for (k, f) in files.iter().enumerate() {
            let to = dir.join(format!("{} {}", k + 1, f.file_name().unwrap().to_string_lossy()));
            if !to.is_file() {
                std::fs::copy(f, &to).unwrap();
            }
        }
        let stations = crate::scan::stations(&root);
        let mut config = speech::Config::in_root(&root);
        config.piper = PathBuf::from(var("PALMLINE_RADIO_PIPER"));
        config.voices = PathBuf::from(var("PALMLINE_RADIO_VOICES"));
        let shared = Arc::new(Shared::for_test(1, false));
        shared.dj_voices.lock().unwrap()[0] = Choice::Lang(lang);
        let made: Arc<Mutex<speech::Ready>> = Default::default();
        let prep = speech::Prep { root: root.clone(), stations: stations.clone(), config, shared: shared.clone(), ready: made.clone(), writer: Box::new(crate::lines::Templates) };
        prep.prepare();
        let all = speech::lock(&made).stations[0].clone();
        assert!(all.any(), "no lines made: {:?}", speech::lock(&made).problem);
        // Back-announces of the first two songs only: a line over each change.
        let backs: HashMap<usize, Vec<Clip>> = (0..2).filter_map(|i| all.backs.get(&i).map(|l| (i, l.clone()))).collect();
        assert_eq!(backs.len(), 2, "back-announces of both");
        let shown = StationReady { voice: all.voice.clone(), backs, ..StationReady::default() };
        let ready = Arc::new(Mutex::new(speech::Ready { stations: vec![shown], ..speech::Ready::default() }));
        let mut gains = Gains::default();
        let mut lengths = Vec::new();
        for p in &stations[0].songs {
            let m = crate::decode::measure(p, || true).unwrap();
            let (size, modified) = files::stamp(p).unwrap();
            let g = files::Gain { size, modified, db: crate::gain::loudness_gain_db(m.lufs), seconds: m.seconds, source: files::Source::Measured };
            gains.by_key.insert(files::key(&root, p), g);
            lengths.push(m.seconds);
        }
        let lib = Library { root: root.clone(), stations: stations.clone(), gains: Arc::new(Mutex::new(gains)), heard: Default::default(), speech: ready, speech_for_all: None };
        shared.in_vehicle.store(true, Ordering::Release);
        shared.volume.store(100, Ordering::Release);
        shared.dj_every.store(1, Ordering::Release);
        let ring = Arc::new(Ring::default());
        let mut e = Engine::new(lib, shared.clone(), ring.clone(), note);
        let (mut rng, mut deck) = (0..)
            .map(|seed| (Rng::new(seed), Deck::new(3)))
            .find(|(r, d)| {
                let (mut r, mut d) = (r.clone(), d.clone());
                (0..3).map(|_| d.next(&mut r).unwrap()).eq(0..3)
            })
            .unwrap();
        assert_eq!(deck.next(&mut rng), Some(0));
        e.rng = rng;
        let now = e.now();
        e.clocks[0] = Clock { deck, turns: Turns::new(1), song: 0, pos: 0.0, at: now };
        e.publish_upcoming(0, Some(0), None);
        let mut log = String::new();
        let (mut dj, mut next, mut changes) = (false, false, Vec::new());
        let mut heard = Vec::new();
        let mut out_block = vec![[0.0f32; 2]; LEAD * 2];
        loop {
            e.shared.last_tick.store(e.shared.epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
            e.step();
            let t = heard.len() as f64 / RATE as f64;
            if let Some(on) = e.on.as_ref() {
                if on.dj.is_some() != dj {
                    dj = on.dj.is_some();
                    log.push_str(&format!("{t:7.2} s  DJ {}\n", if dj { "starts" } else { "ends" }));
                }
                if on.next.is_some() != next {
                    next = on.next.is_some();
                    if let (true, Some(old), Some(new)) = (next, on.song.as_ref(), on.next.as_ref()) {
                        // Where the change began (the step mixed on past it).
                        let came = new.played as f64 / RATE as f64;
                        let at = old.at() - came;
                        let tail = old.src.tail().unwrap_or_default();
                        let file = old.at() + old.src.remaining().unwrap_or(0) as f64 / RATE as f64;
                        let when = t - came;
                        log.push_str(&format!(
                            "{when:7.2} s  crossfade from \"{}\" ({} of {}; {:.1} s taken off its end: silence {:.1} s, quiet outro {:.1} s) to \"{}\" ({:.2} s of silence taken off its start)\n",
                            old.title,
                            at_clock(at),
                            at_clock(file),
                            seconds(tail.frames()),
                            seconds(tail.silent),
                            seconds(tail.quiet),
                            new.title,
                            seconds(new.src.head()),
                        ));
                        changes.push(when);
                    }
                }
            }
            let n = ring.pull(&mut out_block);
            heard.extend_from_slice(&out_block[..n]);
            if changes.len() >= 2 && t > changes[1] + 30.0 {
                break;
            }
            assert!(t < 900.0, "two changes in 900 s");
        }
        let quietest = levels(&heard).iter().skip(20).fold(f32::MAX, |m, &l| m.min(l));
        log.push_str(&format!("quietest 50 ms after the first second: {:.1} dBFS RMS\n", 20.0 * quietest.max(1e-9).log10()));
        write_stereo(&out.join("gap-mix-en.wav"), &heard);
        for (k, at) in changes.iter().enumerate() {
            let from = ((at - 25.0).max(0.0) * RATE as f64) as usize;
            let to = (((at + 25.0) * RATE as f64) as usize).min(heard.len());
            write_stereo(&out.join(format!("gap-change-{}.wav", k + 1)), &heard[from..to]);
            log.push_str(&format!("gap-change-{}.wav: {:.2} s to {:.2} s of the mix\n", k + 1, from as f64 / RATE as f64, to as f64 / RATE as f64));
        }
        std::fs::write(out.join("gap-mix-en.txt"), &log).unwrap();
        println!("{log}");
    }

    /// A short piece of made-up music at 22.05 kHz: chords and a soft beat
    /// for `intro` seconds, then a "voice" (two notes that come and go like
    /// syllables) over them for `rest` seconds; a fade at both ends.
    fn music(intro: f32, rest: f32, root_hz: f32) -> Vec<f32> {
        let rate = 22_050.0f32;
        let n = ((intro + rest) * rate) as usize;
        let mut noise = 777u32;
        let tau = std::f32::consts::TAU;
        (0..n)
            .map(|i| {
                let t = i as f32 / rate;
                // Four chords, two seconds each.
                let chord = [1.0f32, 1.25, 1.5, 1.335][((t / 2.0) as usize) % 4];
                let f = root_hz * chord;
                let pad = 0.08 * ((tau * f * t).sin() + (tau * f * 1.26 * t).sin() + (tau * f * 1.5 * t).sin());
                let beat_t = t % 0.5;
                let kick = 0.35 * (-beat_t * 18.0).exp() * (tau * (55.0 + 60.0 * (-beat_t * 30.0).exp()) * beat_t).sin();
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hat_t = (t + 0.25) % 0.5;
                let hat = 0.03 * (-hat_t * 60.0).exp() * ((noise >> 8) as f32 / (1u32 << 24) as f32 - 0.5);
                let mut x = pad + kick + hat;
                if t >= intro {
                    let syllables = (0.5 + 0.5 * (tau * 3.7 * t).sin()).powi(2);
                    let note = root_hz * 4.0 * if ((t * 1.25) as usize).is_multiple_of(2) { 1.0 } else { 1.122 };
                    let vibrato = 1.0 + 0.006 * (tau * 5.5 * t).sin();
                    x += 0.22 * syllables * ((tau * note * vibrato * t).sin() + 0.4 * (tau * note * 2.0 * vibrato * t).sin());
                }
                let fade = (t / 0.3).min(1.0) * (((intro + rest) - t) / 1.0).clamp(0.0, 1.0);
                x * fade
            })
            .collect()
    }

    /// Writes `frames` (48 kHz stereo) as a 16-bit WAV file.
    fn write_stereo(path: &Path, frames: &[[f32; 2]]) {
        let data: Vec<u8> = frames.iter().flat_map(|f| f.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect::<Vec<u8>>()).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&RATE.to_le_bytes());
        b.extend_from_slice(&(RATE * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// Sample mixes to listen to without the game: a station of made-up
    /// songs, its DJ's lines made by the real Piper, played through the
    /// mixer as in a vehicle and written to WAV files. Run by hand:
    /// `PALMLINE_RADIO_DJ_SAMPLES=<folder> PALMLINE_RADIO_PIPER=<piper folder>
    /// PALMLINE_RADIO_VOICES=<voices folder> cargo test -p palmline-radio
    /// dj_sample_mixes -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs Piper and voices; writes WAV files"]
    fn dj_sample_mixes() {
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let out = PathBuf::from(var("PALMLINE_RADIO_DJ_SAMPLES"));
        let songs = [
            ("01 Neon Harbor.wav", "Neon Harbor (Remastered 2011)", "The Night Shift", 8.0, 20.0, 110.0),
            ("02 Palm Avenue.wav", "Palm Avenue - Radio Edit", "Coastline feat. Mara Vey", 0.0, 22.0, 130.0),
            ("03 Midnight Run.wav", "Midnight Run", "Velvet Static", 6.0, 18.0, 98.0),
            ("04 Sunset Drive.wav", "Sunset Drive [Extended Mix]", "Lumen & The Coast", 10.0, 16.0, 123.0),
        ];
        for (lang, station) in [(crate::lines::Lang::En, "Palm FM"), (crate::lines::Lang::De, "Radio Sonnenküste")] {
            let root = out.join(format!("radio-{}", lang.tag()));
            for (file, title, artist, intro, rest, hz) in songs {
                crate::decode::tests::write_wav_mono(&root.join(station).join(file), 22_050, &music(intro, rest, hz), Some((title, artist)));
            }
            let stations = crate::scan::stations(&root);
            let mut config = speech::Config::in_root(&root);
            config.piper = PathBuf::from(var("PALMLINE_RADIO_PIPER"));
            config.voices = PathBuf::from(var("PALMLINE_RADIO_VOICES"));
            let shared = Arc::new(Shared::for_test(1, false));
            shared.dj_voices.lock().unwrap()[0] = Choice::Lang(lang);
            let ready: Arc<Mutex<speech::Ready>> = Default::default();
            let prep = speech::Prep {
                root: root.clone(),
                stations: stations.clone(),
                config,
                shared: shared.clone(),
                ready: ready.clone(),
                writer: Box::new(crate::lines::Templates),
            };
            let started = Instant::now();
            prep.prepare();
            {
                let r = speech::lock(&ready);
                let st = &r.stations[0];
                println!("{station}: {} lines in {:.1} s; intro windows {:?}; problem {:?}", st.lines(), started.elapsed().as_secs_f32(), st.windows, r.problem);
                assert!(st.any(), "no lines made: {:?}", r.problem);
            }
            // The songs brought to the station's loudness, as the background measurement would.
            let mut gains = Gains::default();
            for p in &stations[0].songs {
                let m = crate::decode::measure(p, || true).unwrap();
                let (size, modified) = files::stamp(p).unwrap();
                let g = files::Gain { size, modified, db: crate::gain::loudness_gain_db(m.lufs), seconds: m.seconds, source: files::Source::Measured };
                gains.by_key.insert(files::key(&root, p), g);
            }
            for take in 1..=2 {
                let gains = Arc::new(Mutex::new(gains.clone()));
                let lib = Library { root: root.clone(), stations: stations.clone(), gains, heard: Default::default(), speech: ready.clone(), speech_for_all: None };
                shared.in_vehicle.store(true, Ordering::Release);
                shared.volume.store(100, Ordering::Release);
                shared.dj_every.store(1, Ordering::Release);
                let ring = Arc::new(Ring::default());
                let mut e = Engine::new(lib, shared.clone(), ring.clone(), note);
                e.rng = Rng::new(take);
                // From the first song's start.
                e.clocks[0].pos = 0.0;
                let heard = play(&mut e, &ring, 110.0);
                let path = out.join(format!("dj-mix-{}-{take}.wav", lang.tag()));
                write_stereo(&path, &heard);
                println!("{}", path.display());
            }
        }
    }
}
