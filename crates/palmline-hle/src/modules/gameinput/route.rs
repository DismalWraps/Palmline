//! Recorded routes, carried over from VIctory-RT: what host pad slot 0 read,
//! by the frames since the title's world began, written down in one run
//! (`PALMLINE_INPUT_RECORD=<file>`) and read in its place in others
//! (`PALMLINE_INPUT_REPLAY=<file>`), so that measured runs go the same way
//! without anyone playing. VIctory-RT's route files read as they are (the
//! buttons are GameInput's in both). A route holds the title's buttons: the
//! controls file's `[pad]` remap (`padmap`) is applied below it.
//!
//! A route counts from when the world began, not from the start: loading
//! takes a different time in every run. The world has begun when draws are
//! recorded at more than [`WORLD_DRAWS`] a second and [`WORLD_DRAWS_A_FRAME`]
//! a frame (menus and loading screens record a few dozen a frame; at a few
//! hundred frames a second, as the start screen ran once the start no longer
//! held it, that alone was over the rate a second, and routes began in the
//! menu). Before that slot 0 is what it would be without a route
//! (`PALMLINE_INPUT_SCRIPT`'s presses get the run past the menus).
//!
//! It counts in frames: the title's world goes on by the frame, so a route
//! read by the clock at another frame rate has the figure where the
//! recording's was not. A file without frame numbers is read by time.
//!
//! By frames alone it does not hold either: what the title loads and fades
//! in comes by the clock, and a run faster than the recording was ahead of
//! it there (a route recorded under VIctory-RT at 17 fps and read at 30 here
//! pressed to get into the car 9 s after the world began, not 17, and the
//! figure stayed outside, 2026-12-06). So a replay reads the route no
//! further than the recording had come at the same time since the world
//! began: the lesser of the frames since then and the frames the recording
//! had begun by then. (VIctory-RT held its frames back instead; here the
//! title keeps its own pace.)
//!
//! One line a change of the pad: `<ms> <buttons, hex> <left trigger> <right
//! trigger> <left x> <left y> <right x> <right y> <frame>`, `#` a comment.
//!
//! `PALMLINE_INPUT_INSERT=<file>`: a press put into a route while it is read, by
//! whoever watches the run (a script that sees the title's prompt to change
//! seats in the window's picture). The file holds one line, `<number>
//! <buttons, hex> <pressed> <held>` in the route's own count; when its
//! number changes, the route stands for `held`, and for `pressed` of them
//! the buttons are down. Then the route goes on where it stood.

use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{PadState, Source};

/// Draws a second from which the world counts as begun.
const WORLD_DRAWS: f64 = 1500.0;

/// Draws a frame from which the world counts as begun: its frames drew
/// 3,000 to 6,000 in the runs of 2026-12-13, the start screen 13.
const WORLD_DRAWS_A_FRAME: f64 = 300.0;

enum Mode {
    Record(std::io::BufWriter<std::fs::File>, Option<PadState>),
    /// The states by frame since the world began (true) or by milliseconds;
    /// by frames, the milliseconds since the world began at which each frame
    /// was first named in the recording.
    Replay(Vec<(u64, PadState)>, bool, Vec<u32>),
}

/// When each frame began in the recording: the first time a line names it;
/// the frames no line names between two that are named, evenly between
/// their times (a route has lines only where the pad changed: the 271
/// frames before the first press of a route were all frame 0's time, and a
/// faster replay took them as begun at once).
fn frame_times(text: &str) -> Vec<u32> {
    let mut times: Vec<u32> = Vec::new();
    for (ms, frame, _) in text.lines().filter_map(parse) {
        let (ms, Some(frame)) = (ms.min(u64::from(u32::MAX)) as u32, frame) else { continue };
        let frame = frame as usize;
        if frame >= times.len() && frame < 1 << 22 {
            let (from, last) = match times.len() {
                0 => (0, 0),
                n => (n - 1, times[n - 1]),
            };
            let ms = ms.max(last);
            let span = (frame - from).max(1) as u64;
            for k in times.len()..frame {
                times.push(last + ((u64::from(ms - last) * (k - from) as u64) / span) as u32);
            }
            times.push(ms);
        }
    }
    times
}

/// Frames the recording had begun `ms` after its world began (all of them
/// past its last line).
fn recorded_by(times: &[u32], ms: u64) -> u64 {
    match times.last() {
        Some(&last) if ms <= u64::from(last) => times.partition_point(|&t| u64::from(t) <= ms) as u64,
        _ => u64::MAX,
    }
}

/// A line of a route: milliseconds, the frame if the line has it, the pad.
fn parse(line: &str) -> Option<(u64, Option<u64>, PadState)> {
    let line = line.split('#').next()?;
    let mut words = line.split_whitespace();
    let ms = words.next()?.parse().ok()?;
    let buttons = u32::from_str_radix(words.next()?, 16).ok()?;
    let mut axis = || words.next()?.parse::<f32>().ok();
    let state = PadState {
        buttons,
        left_trigger: axis()?,
        right_trigger: axis()?,
        left_x: axis()?,
        left_y: axis()?,
        right_x: axis()?,
        right_y: axis()?,
    };
    Some((ms, words.next().and_then(|w| w.parse().ok()), state))
}

/// The states of a route's text, by frames if every line has one.
fn states(text: &str) -> (Vec<(u64, PadState)>, bool) {
    let read: Vec<(u64, Option<u64>, PadState)> = text.lines().filter_map(parse).collect();
    let frames = !read.is_empty() && read.iter().all(|s| s.1.is_some());
    let mut states: Vec<(u64, PadState)> =
        read.iter().map(|s| (if frames { s.1.unwrap_or(0) } else { s.0 }, s.2)).collect();
    states.sort_by_key(|s| s.0);
    (states, frames)
}

/// The state of a route at `now` (in its count): the last one at or before
/// it, at rest once `past` beyond the route's end.
fn at(states: &[(u64, PadState)], now: u64, past: u64) -> PadState {
    let next = states.partition_point(|s| s.0 <= now);
    match states.get(next.wrapping_sub(1)) {
        Some(&(at, state)) if next < states.len() || now < at + past => state,
        _ => PadState::default(),
    }
}

/// How long the draws must stay at [`WORLD_DRAWS`] or more before the world
/// counts as begun. A single quarter second over it is not enough: in run
/// pm1 (2026-12-06) one came at 1,609 a second just before ten seconds of
/// loading, the route's press to get into the car (17 s on) fell into the
/// loading, and the figure stayed outside.
const WORLD_HELD: Duration = Duration::from_secs(2);

/// When the world began and at which frame, once it has.
#[derive(Default)]
struct World {
    began: Option<(Instant, u64)>,
    /// The last count of draws, when it was taken and at which frame.
    last: Option<(Instant, u64, u64)>,
    /// Since when, and from which frame, every count has been at
    /// [`WORLD_DRAWS`] a second or more.
    high: Option<(Instant, u64)>,
}

impl World {
    fn look(&mut self) -> Option<(Instant, u64)> {
        if self.began.is_none() {
            let (now, drawn) = (Instant::now(), palmline_gpu::frame::draws_so_far());
            self.count(now, drawn, palmline_gpu::frame::current());
        }
        self.began
    }

    /// One look at the draws so far, `drawn` at `now`; `frame` is the
    /// title's frame. The world begins where the draws rose and stayed up
    /// for [`WORLD_HELD`]: the time and frame of the first count of those.
    fn count(&mut self, now: Instant, drawn: u64, frame: u64) {
        let Some((then, before, frame_before)) = self.last else {
            self.last = Some((now, drawn, frame));
            return;
        };
        if now - then < Duration::from_millis(250) {
            return;
        }
        self.last = Some((now, drawn, frame));
        let draws = drawn.saturating_sub(before) as f64;
        let rate = draws / (now - then).as_secs_f64();
        let a_frame = draws / frame.saturating_sub(frame_before).max(1) as f64;
        if rate < WORLD_DRAWS || a_frame < WORLD_DRAWS_A_FRAME {
            self.high = None;
            return;
        }
        let (since, first) = *self.high.get_or_insert((then, frame));
        if now - since >= WORLD_HELD {
            self.began = Some((since, first));
            tracing::info!(draws_a_second = rate as u64, frame = first, "input route: the world has begun");
        }
    }
}

/// What `PALMLINE_INPUT_INSERT` has put into the way: the place the way has
/// stood at since, with where it stands until; the buttons pressed
/// meanwhile (from, to, which); the frames the way has stood so far; the
/// number of the last line taken; the last look.
#[derive(Default)]
struct Inserted {
    hold: Option<(u64, u64)>,
    press: Option<(u64, u64, u32)>,
    stood: u64,
    seen: Option<u64>,
    looked: Option<Instant>,
}

impl Inserted {
    /// `at` is where the run is on the way without inserts; the result is
    /// where the route is read, and the buttons to show in place of the
    /// route's while it stands.
    fn apply(&mut self, file: &std::path::Path, at: u64) -> (u64, Option<u32>) {
        let now = Instant::now();
        if self.hold.is_none() && self.looked.is_none_or(|then| now - then >= Duration::from_millis(150)) {
            let first = self.looked.is_none();
            self.looked = Some(now);
            let line = std::fs::read_to_string(file).ok().and_then(|text| {
                let mut words = text.split_whitespace();
                let number: u64 = words.next()?.parse().ok()?;
                let buttons = u32::from_str_radix(words.next()?, 16).ok()?;
                let pressed: u64 = words.next()?.parse().ok()?;
                let held: u64 = words.next()?.parse().ok()?;
                Some((number, buttons, pressed, held))
            });
            match line {
                // (What the file holds when the run begins is an earlier run's.)
                Some((number, ..)) if first => self.seen = Some(number),
                Some((number, buttons, pressed, held)) if self.seen != Some(number) => {
                    self.seen = Some(number);
                    let held = held.max(pressed + 4).min(1 << 20);
                    self.hold = Some((at, at + held));
                    self.press = Some((at + 2, at + 2 + pressed, buttons));
                    tracing::info!(
                        number,
                        buttons = format_args!("{buttons:#x}"),
                        pressed,
                        held,
                        at,
                        "input route: a press put in, the route stands meanwhile (PALMLINE_INPUT_INSERT)"
                    );
                }
                _ => {}
            }
        }
        match self.hold {
            Some((from, to)) if at < to => {
                let buttons = self.press.filter(|p| p.0 <= at && at < p.1).map_or(0, |p| p.2);
                (from.saturating_sub(self.stood), Some(buttons))
            }
            Some((from, to)) => {
                self.stood += to - from;
                self.hold = None;
                (at.saturating_sub(self.stood), None)
            }
            None => (at.saturating_sub(self.stood), None),
        }
    }
}

/// The host's input with slot 0 written down, or read from a route.
struct Routed {
    host: Box<dyn Source>,
    mode: Mutex<Mode>,
    world: World,
    insert: Option<(std::path::PathBuf, Inserted)>,
}

impl Source for Routed {
    fn pad(&mut self, slot: usize) -> Option<PadState> {
        let host = self.host.pad(slot);
        if slot != 0 {
            return host;
        }
        let world = self.world.look();
        let mut mode = self.mode.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *mode {
            Mode::Record(file, last) => {
                let pad = host.unwrap_or_default();
                if let Some((began, first)) = world
                    && *last != Some(pad)
                {
                    *last = Some(pad);
                    let _ = writeln!(
                        file,
                        "{} {:x} {:.5} {:.5} {:.5} {:.5} {:.5} {:.5} {}",
                        began.elapsed().as_millis(),
                        pad.buttons,
                        pad.left_trigger,
                        pad.right_trigger,
                        pad.left_x,
                        pad.left_y,
                        pad.right_x,
                        pad.right_y,
                        palmline_gpu::frame::current().saturating_sub(first)
                    );
                    let _ = file.flush();
                }
                host
            }
            Mode::Replay(states, frames, times) => {
                let Some((began, first)) = world else {
                    return host;
                };
                // (Where the run is on the way, and how far past its end it is still held:
                // by frames, no further than the recording had come by this time.)
                let (now, past) = if *frames {
                    let ran = palmline_gpu::frame::current().saturating_sub(first);
                    (ran.min(recorded_by(times, began.elapsed().as_millis() as u64)), 60)
                } else {
                    (began.elapsed().as_millis() as u64, 2000)
                };
                let (now, inserted) = match &mut self.insert {
                    Some((file, state)) => state.apply(file, now),
                    None => (now, None),
                };
                let mut state = at(states, now, past);
                if let Some(buttons) = inserted {
                    state.buttons = buttons;
                }
                Some(state)
            }
        }
    }
    fn keys(&mut self) -> Vec<super::KeyState> {
        self.host.keys()
    }
    fn rumbler(&self) -> super::Rumbler {
        self.host.rumbler()
    }
    fn unmapped(&self, slot: usize, pad: PadState) -> PadState {
        self.host.unmapped(slot, pad)
    }
}

/// The host's input with slot 0 recorded or replayed as the environment
/// asks; the host's alone when neither is set or the file cannot be used.
pub(super) fn wrap(host: Box<dyn Source>) -> Box<dyn Source> {
    let mode = if let Some(path) = std::env::var_os("PALMLINE_INPUT_REPLAY").filter(|p| !p.is_empty()) {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let (states, frames) = states(&text);
                let times = if frames { frame_times(&text) } else { Vec::new() };
                tracing::info!(file = ?path, states = states.len(), by_frames = frames, "the pad reads a route once the world has begun (PALMLINE_INPUT_REPLAY)");
                Mode::Replay(states, frames, times)
            }
            Err(e) => {
                tracing::warn!(file = ?path, error = %e, "PALMLINE_INPUT_REPLAY: the route cannot be read; the pad is as it is");
                return host;
            }
        }
    } else if let Some(path) = std::env::var_os("PALMLINE_INPUT_RECORD").filter(|p| !p.is_empty()) {
        if let Some(folder) = std::path::Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        match std::fs::File::create(&path) {
            Ok(file) => {
                tracing::info!(file = ?path, "the pad's readings are written down once the world has begun (PALMLINE_INPUT_RECORD)");
                let mut file = std::io::BufWriter::new(file);
                let _ = writeln!(
                    file,
                    "# ms since the world began, buttons (hex), left trigger, right trigger, left x, left y, right x, right y, frames since the world began"
                );
                Mode::Record(file, None)
            }
            Err(e) => {
                tracing::warn!(file = ?path, error = %e, "PALMLINE_INPUT_RECORD: the file cannot be made");
                return host;
            }
        }
    } else {
        return host;
    };
    let insert = std::env::var_os("PALMLINE_INPUT_INSERT")
        .filter(|p| !p.is_empty())
        .map(|p| (std::path::PathBuf::from(p), Inserted::default()));
    Box::new(Routed { host, mode: Mutex::new(mode), world: World::default(), insert })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_read_by_frames_and_rest_past_their_end() {
        let text = "# head\n0 0 0 0 0 0 0 0 0\n100 4 0 0 0.5 0 0 0 3\n200 0 0 0 0 0 0 0 9\n";
        let (s, frames) = states(text);
        assert!(frames);
        assert_eq!(s.len(), 3);
        assert_eq!(at(&s, 2, 60).buttons, 0);
        assert_eq!(at(&s, 3, 60).buttons, 4);
        assert_eq!(at(&s, 8, 60).left_x, 0.5);
        assert_eq!(at(&s, 9, 60).left_x, 0.0);
        // A route held at its last state, then at rest.
        let (s, _) = states("0 4 0 0 0 0 0 0 0\n");
        assert_eq!(at(&s, 59, 60).buttons, 4);
        assert_eq!(at(&s, 60, 60).buttons, 0);
    }

    #[test]
    fn the_world_begins_only_where_the_draws_stay_up() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut world = World::default();
        // A menu, a quarter second at 1,609 a second (pm1), then loading;
        // a frame every 20 ms.
        for (ms, drawn) in [(0, 0), (500, 100), (750, 502), (10_750, 510), (11_000, 540)] {
            world.count(at(ms), drawn, ms / 20);
        }
        assert_eq!(world.began, None);
        // The world: 5,000 draws a second from 11 s on (100 a frame at
        // 50 fps, below a world's frame) and then 4,000 a frame at 30 fps,
        // held for two seconds.
        for ms in (11_250..=12_000).step_by(250) {
            world.count(at(ms), 540 + (ms - 11_000) * 5, ms / 20);
            assert_eq!(world.began, None, "{ms}");
        }
        let (drawn, frame) = (540 + 1_000 * 5, 12_000 / 20);
        for ms in (12_250..=14_000).step_by(250) {
            let frames = (ms - 12_000) * 30 / 1_000;
            world.count(at(ms), drawn + frames * 4_000, frame + frames);
            assert_eq!(world.began.is_some(), ms >= 14_000, "{ms}");
        }
        assert_eq!(world.began, Some((at(12_000), frame + 7)));
    }

    #[test]
    fn a_start_screen_at_hundreds_of_frames_a_second_is_not_the_world() {
        let start = Instant::now();
        let mut world = World::default();
        // 13 draws a frame at 257 frames a second: 3,341 a second.
        for i in 0..40u64 {
            let ms = i * 250;
            world.count(start + Duration::from_millis(ms), ms * 3_341 / 1_000, ms * 257 / 1_000);
        }
        assert_eq!(world.began, None);
    }

    #[test]
    fn a_faster_replay_waits_for_the_recordings_time() {
        // Frame 272 came 17 s after the world began in the recording.
        let text = "0 0 0 0 0 0 0 0 0\n17003 20 0 0 0 0 0 0 272\n18122 0 0 0 0 0 0 0 294\n";
        let t = frame_times(text);
        assert_eq!(t.len(), 295);
        // 9 s in, a run at 30 fps has begun 272 frames; the recording had begun
        // about half of them (frame k at 17003 * k / 272 ms).
        assert_eq!(recorded_by(&t, 9_000), 144);
        assert_eq!(t[136], 8501);
        assert_eq!(recorded_by(&t, 17_003), 273);
        assert_eq!(recorded_by(&t, 99_000), u64::MAX);
    }

    #[test]
    fn lines_without_frames_read_by_time() {
        let (s, frames) = states("0 4 0 0 0 0 0 0\n500 8 0 0 0 0 0 0\n");
        assert!(!frames);
        assert_eq!(at(&s, 499, 2000).buttons, 4);
        assert_eq!(at(&s, 500, 2000).buttons, 8);
    }
}
