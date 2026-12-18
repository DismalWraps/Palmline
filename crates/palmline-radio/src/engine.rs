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
//! - Between songs, a crossfade of [`CROSSFADE`]; after every N songs a DJ
//!   clip over the start of the next one (the song ducked by [`DUCK_DB`])
//!   or a jingle alone between them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::decode::Source;
use crate::files::{self, Gains};
use crate::gain::{CROSSFADE, DUCK_DB, DUCK_DOWN, DUCK_UP, FADE, Fader, RATE, db_to_gain, equal_power, replaygain_db, soft_clip};
use crate::output::Queue;
use crate::scan::{Station, file_title};
use crate::schedule::{Between, Clock, Rng, pick_clip};
use crate::{Notice, Notify, Shared};

/// Frames mixed at a time, and how far ahead of the output.
const BLOCK: usize = 480;
const LEAD: usize = RATE as usize * 150 / 1000;
/// How far each file is decoded ahead: past the crossfade, so a song's
/// end is known before the crossfade must begin.
const AHEAD: usize = RATE as usize * 5 / 2;
/// A song's length before it was measured.
const GUESS: f64 = 200.0;
/// How long a notice stays on screen.
const SHOWN: Duration = Duration::from_secs(3);
/// No in-game tick for this long: the game does not run (its menu, the map,
/// a loading screen).
const NO_TICK: Duration = Duration::from_millis(300);
/// A jingle's last moment, when the next song starts under it.
const JINGLE_TAIL: f32 = 0.1;
/// Songs tried in a row before a station is given up for now, and for how long.
const TRIES: usize = 5;
const RETRY: Duration = Duration::from_secs(60);

pub(crate) struct Library {
    pub root: PathBuf,
    pub stations: Vec<Station>,
    pub gains: Arc<Mutex<Gains>>,
    /// Lengths the files' containers gave when played, for those not
    /// measured yet.
    pub heard: Mutex<HashMap<PathBuf, f64>>,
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

    /// The frames left once its end is decoded, the delay included.
    fn left(&self) -> Option<usize> {
        self.src.remaining().map(|r| r + self.delay)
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
    /// The song that starts when the jingle ends.
    after_jingle: Option<usize>,
    dj: Option<Voice>,
    /// Frames until the DJ's clip starts, and which.
    dj_wait: Option<(usize, usize)>,
    duck: Fader,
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
    on: Option<On>,
    master: Fader,
    shown_until: Option<Instant>,
    presses: u32,
    retry_at: Option<Instant>,
    block: Vec<[f32; 2]>,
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
        let presses = shared.presses.load(Ordering::Acquire);
        Engine {
            lib,
            shared,
            ring,
            notify,
            rng,
            clocks,
            dj_every,
            last_clip,
            on: None,
            master: Fader::at(0.0),
            shown_until: None,
            presses,
            retry_at: None,
            block: vec![[0.0; 2]; BLOCK],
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
        let Some(voice) = self.open_song(st, song, pos, 1.0) else {
            tracing::warn!("radio: \"{name}\": none of its songs could be played; trying again in a minute");
            self.retry_at = Some(Instant::now() + RETRY);
            return;
        };
        self.retry_at = None;
        let (line, at) = (voice.line.clone(), voice.start);
        self.clocks[st].note(voice.song.unwrap_or(0), at, now);
        tracing::info!("radio: \"{name}\" on: {line} (joined at {}:{:02})", at as u64 / 60, at as u64 % 60);
        self.on = Some(On {
            station: st,
            song: Some(voice),
            next: None,
            jingle: None,
            after_jingle: None,
            dj: None,
            dj_wait: None,
            duck: Fader::at(1.0),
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
    /// open), noting it in the clock.
    fn open_song(&mut self, st: usize, mut song: usize, mut start: f64, level: f32) -> Option<Voice> {
        for _ in 0..TRIES.min(self.lib.stations[st].songs.len()).max(1) {
            let path = &self.lib.stations[st].songs[song];
            match Voice::open(&self.lib, path, Some(song), start, level) {
                Ok(v) => return Some(v),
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
        if let Some(on) = self.on.take()
            && let Some(v) = on.song.as_ref().or(on.next.as_ref())
        {
            self.clocks[on.station].note(v.song.unwrap_or(0), v.at(), now);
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
            v.src.fill(AHEAD);
        }
        let st = on.station;
        // The song ends: what comes between it and the next.
        if on.next.is_none() && on.jingle.is_none() && on.after_jingle.is_none() {
            let left = match &on.song {
                Some(v) => v.src.remaining().filter(|&r| r <= (CROSSFADE * RATE as f32) as usize),
                None => Some(0),
            };
            if let Some(left) = left {
                self.between(on, left);
            }
        }
        // The jingle's last moment: the next song starts under it.
        if let (Some(j), Some(song)) = (&on.jingle, on.after_jingle)
            && j.left().is_some_and(|r| r <= (JINGLE_TAIL * RATE as f32) as usize)
        {
            on.after_jingle = None;
            if let Some(mut v) = self.open_song(st, song, 0.0, 0.0) {
                v.level.to(1.0, JINGLE_TAIL);
                self.started(st, &v);
                on.next = Some(v);
            }
        }
        if let Some((wait, clip)) = on.dj_wait {
            if wait <= BLOCK {
                on.dj_wait = None;
                let path = self.lib.stations[st].dj[clip].clone();
                if let Some(v) = self.open_clip(path) {
                    on.duck.to(db_to_gain(DUCK_DB), DUCK_DOWN);
                    on.dj = Some(v);
                }
            } else {
                on.dj_wait = Some((wait - BLOCK, clip));
            }
        }
        if on.dj.as_ref().is_some_and(Voice::over) {
            on.dj = None;
            on.duck.to(1.0, DUCK_UP);
        }
        if on.jingle.as_ref().is_some_and(Voice::over) && on.after_jingle.is_none() {
            on.jingle = None;
        }
        if on.song.as_ref().is_none_or(Voice::over) && on.next.is_some() {
            on.song = on.next.take();
        } else if on.song.as_ref().is_some_and(Voice::over) && on.jingle.is_some() {
            on.song = None;
        }
    }

    /// The song has `left` frames: starts what follows it.
    fn between(&mut self, on: &mut On, left: usize) {
        let st = on.station;
        let fade = (left as f32 / RATE as f32).max(0.05);
        if let Some(v) = on.song.as_mut() {
            v.level.to(0.0, fade);
        }
        let station = &self.lib.stations[st];
        let (has_dj, has_jingles) = (!station.dj.is_empty(), !station.jingles.is_empty());
        let mut between = self.clocks[st].turns.after_song(has_dj, has_jingles);
        if between == Between::Jingle {
            let (dj_last, jingle_last) = self.last_clip[st];
            let pick = pick_clip(&mut self.rng, station.jingles.len(), jingle_last);
            let opened = pick.and_then(|i| self.open_clip(self.lib.stations[st].jingles[i].clone()).map(|v| (i, v)));
            match opened {
                Some((i, mut v)) => {
                    // Alone: it comes in as the song's fade ends.
                    v.delay = left.saturating_sub((JINGLE_TAIL * RATE as f32) as usize);
                    self.last_clip[st] = (dj_last, Some(i));
                    tracing::debug!("radio: \"{}\": jingle", self.lib.stations[st].name);
                    on.jingle = Some(v);
                    on.after_jingle = self.clocks[st].deck.next(&mut self.rng);
                    return;
                }
                None => between = Between::Nothing,
            }
        }
        let song = self.clocks[st].deck.next(&mut self.rng).unwrap_or(0);
        let Some(mut v) = self.open_song(st, song, 0.0, 0.0) else { return };
        v.level.to(1.0, fade);
        self.started(st, &v);
        on.next = Some(v);
        if between == Between::Dj {
            let (dj_last, jingle_last) = self.last_clip[st];
            if let Some(i) = pick_clip(&mut self.rng, self.lib.stations[st].dj.len(), dj_last) {
                self.last_clip[st] = (Some(i), jingle_last);
                on.dj_wait = Some((left, i));
            }
        }
    }

    /// A song begins: the log and the screen say which.
    fn started(&mut self, st: usize, v: &Voice) {
        let name = self.lib.stations[st].name.clone();
        tracing::info!("radio: \"{name}\": {}", v.line);
        self.shared.now_playing(&name, &v.title, v.artist.as_deref());
        if self.master.target() > 0.0 {
            self.show(Notice::Song { station: name, song: v.line.clone() });
        }
    }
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
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize};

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
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default() };
        let shared = Arc::new(Shared {
            selected: AtomicUsize::new(1),
            presses: AtomicU32::new(0),
            stations: 1,
            in_vehicle: AtomicBool::new(true),
            game_radio_on: AtomicBool::new(false),
            held: AtomicBool::new(false),
            last_tick: AtomicU64::new(0),
            epoch: Instant::now(),
            ignore_game_radio: AtomicBool::new(false),
            volume: AtomicU32::new(100),
            dj_every: AtomicU32::new(1),
            stop: Arc::new(AtomicBool::new(false)),
            in_game: false,
            now: Mutex::new(None),
        });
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
        let lib = Library { root: s.0.clone(), stations, gains: Default::default(), heard: Default::default() };
        let shared = Arc::new(Shared {
            selected: AtomicUsize::new(1),
            presses: AtomicU32::new(0),
            stations: 1,
            in_vehicle: AtomicBool::new(true),
            game_radio_on: AtomicBool::new(false),
            held: AtomicBool::new(false),
            last_tick: AtomicU64::new(0),
            epoch: Instant::now(),
            ignore_game_radio: AtomicBool::new(false),
            volume: AtomicU32::new(0),
            dj_every: AtomicU32::new(0),
            stop: Arc::new(AtomicBool::new(false)),
            in_game: true,
            now: Mutex::new(None),
        });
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
}
