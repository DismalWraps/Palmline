//! The multiplayer probe (`PALMLINE_MP_PROBE=<steps>`, developer switch,
//! off by default): the research's plan M0-M10 in the game, safest first.
//!
//! As the trainer's probe: on the update thread after the in-game tick,
//! once a player is there, steps [`GAP`] apart; every call is logged before
//! it is made and with what it gave, so a crash leaves its call as the last
//! line. Steps (`m<n>` or the name; `safe` is m0-m3 and m5, `puppet`
//! m6-m10, `all` m0-m11; lists with commas, ranges `m0-m3`):
//!
//! - m0 `handshake`: the hash each of `GET_CLOCK_SECONDS`, `GET_NEXT_WEATHER`
//!   and `GET_PREV_WEATHER` stores (getters without arguments only; never a
//!   command taking a pointer, handle, key or weather hash).
//! - m1 `local`: the player's place, heading, speed, motion and vehicle,
//!   once a second for 10 s (walk, run, get into a car).
//! - m2 `clock`: hour, minute, second and the pause, once a second for 5 s.
//! - m3 `weather-read`: `GET_CURR_WEATHER_STATE` into three locals, compared
//!   with `GET_PREV_WEATHER` / `GET_NEXT_WEATHER` and the game's table.
//! - m4 `weather-set`: another weather of the table set at once and read
//!   back; 5 s later the saved one set back. Only table hashes are set.
//! - m5 `models`: the player's model (read from its ped), `IS_MODEL_A_PED`
//!   and `HAS_MODEL_LOADED_A` for it, Lucia and Jason; the other character
//!   asked for (`REQUEST_MODEL`) and polled for 300 ticks.
//! - m6 `create` (Lucia's model whoever the player is with
//!   `PALMLINE_MP_PROBE_MODEL=lucia`): ONE ped-creation candidate (`PALMLINE_MP_CREATE`, one per
//!   run) with the player's own model 3 m to the player's right; what it
//!   returns tried as a handle, an address and an entity id (`super::create`)
//!   at once and for 300 ticks. Without `PALMLINE_MP_CREATE` nothing is
//!   called. With `PALMLINE_MP_CREATE=queue` no command: the model asked
//!   for and awaited, then a ped asked of the game's spawn queue without a
//!   script (`super::queue`), its callbacks watched for 600 ticks (then
//!   the request is dropped), and the ped they give read as a handle.
//! - m7 `drive`: the puppet moved every tick for 20 s along a 2.5 m circle
//!   around the player, read back; the errors.
//! - m8 `walk`: `TASK_GO_TO_PLACE` (candidate) on the puppet: 6 m away from
//!   the player at a walk (1.0) for 10 s, then back at a run (2.0) for 8 s;
//!   its place every half second; per leg how far it went, how fast, how far
//!   short, and its biggest half-second step (a walk, a jump, or nothing).
//!   The task's last float is `PALMLINE_MP_PROBE_WALK_F` (0 by default).
//! - m9 `keep`: the mission-entity candidate on the puppet, then its place
//!   every 5 s for 60 s (walk 200 m away and back).
//! - m10 `delete`: the `DELETE_ENTITY` candidate on the puppet, read again.
//! - m11 `ghost`: the one-PC test (`PALMLINE_MP_GHOST=circle`) started.
//!
//! A puppet left at the end is deleted.

use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_modhost::command;
use palmline_net::Character;

use super::create::{self, Creator};
use super::direct;
use super::game::Game;
use super::ghost::{self, circle_at, quantile};
use super::local::{self, Local};
use super::puppets::hex;
use super::queue;
use super::session::story_model;
use super::world;

/// The wait before the first step and between two steps.
pub(crate) const GAP: Duration = Duration::from_secs(5);
/// Ticks the polls run.
const POLLS: u32 = 300;
/// Ticks m6 watches the spawn queue's callbacks before it drops its request.
const QUEUE_POLLS: u32 = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    Handshake,
    Local,
    Clock,
    WeatherRead,
    WeatherSet,
    Models,
    Create,
    Drive,
    Walk,
    Keep,
    Delete,
    Ghost,
}

impl Step {
    pub(crate) const ALL: [Step; 12] = [
        Step::Handshake,
        Step::Local,
        Step::Clock,
        Step::WeatherRead,
        Step::WeatherSet,
        Step::Models,
        Step::Create,
        Step::Drive,
        Step::Walk,
        Step::Keep,
        Step::Delete,
        Step::Ghost,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Step::Handshake => "handshake",
            Step::Local => "local",
            Step::Clock => "clock",
            Step::WeatherRead => "weather-read",
            Step::WeatherSet => "weather-set",
            Step::Models => "models",
            Step::Create => "create",
            Step::Drive => "drive",
            Step::Walk => "walk",
            Step::Keep => "keep",
            Step::Delete => "delete",
            Step::Ghost => "ghost",
        }
    }

    fn number(self) -> usize {
        Step::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    pub(crate) fn label(self) -> String {
        format!("m{} {}", self.number(), self.name())
    }

    fn from_token(t: &str) -> Option<Step> {
        let n = t.strip_prefix('m').unwrap_or(t);
        n.parse::<usize>().ok().and_then(|n| Step::ALL.get(n).copied()).or_else(|| Step::ALL.into_iter().find(|s| s.name() == t))
    }
}

/// The steps `value` names, in the plan's order, each once.
pub(crate) fn parse_steps(value: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for token in value.split([',', ' ', '+', ';']).map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty()) {
        match token.as_str() {
            "safe" => out.extend([Step::Handshake, Step::Local, Step::Clock, Step::WeatherRead, Step::Models]),
            "puppet" => out.extend(&Step::ALL[6..11]),
            "all" => out.extend(Step::ALL),
            _ => {
                // A name may hold a '-' (weather-read): whole tokens first.
                if let Some(s) = Step::from_token(&token) {
                    out.push(s);
                    continue;
                }
                match token.split_once('-').map(|(a, b)| (Step::from_token(a), Step::from_token(b))) {
                    Some((Some(a), Some(b))) if a <= b => out.extend(&Step::ALL[a.number()..=b.number()]),
                    _ => {
                        return Err(format!(
                            "{token:?} is no step: use safe, puppet, all, or m0-m11 / {}",
                            Step::ALL.iter().map(|s| s.name()).collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    if out.is_empty() {
        return Err("no step named".to_owned());
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Wait(Duration),
    Again,
    Done,
}

/// What a step keeps between its phases.
#[derive(Default)]
struct Memory {
    started: Option<Instant>,
    line_at: Option<Instant>,
    polls: u32,
    local: Local,
    saved: Option<world::Weather>,
    set: Option<u32>,
    flag: Option<u64>,
    model: u64,
    want: [f32; 3],
    result: [u64; 2],
    center: [f32; 3],
    errors: Vec<f32>,
    heading_errors: Vec<f32>,
    /// m6 by the spawn queue: the request, and what its callbacks said last.
    ticket: Option<queue::Ticket>,
    heard: queue::Heard,
    /// m8: the leg it is on.
    walk: Walk,
}

/// m8's legs: the move blend ratio and how long each runs.
const WALK_LEGS: [(f32, Duration); 2] = [(1.0, Duration::from_secs(10)), (2.0, Duration::from_secs(8))];
/// How far m8's first leg goes, away from the player.
const WALK_DISTANCE: f32 = 6.0;
/// A half-second step longer than this is a jump, not a walk or a run.
const WALK_JUMP: f32 = 4.0;

/// m8's leg in progress.
#[derive(Default)]
struct Walk {
    leg: usize,
    began: Option<Instant>,
    to: [f32; 3],
    last: Option<[f32; 3]>,
    moved: f32,
    biggest: f32,
}

/// The probe's state.
pub(crate) struct Probe {
    steps: Vec<Step>,
    at: usize,
    phase: u32,
    next: Option<Instant>,
    memory: Memory,
    creator: Option<&'static Creator>,
    key: Option<u32>,
    /// The ped m6 made, kept for m7-m10.
    puppet: Option<[u64; 2]>,
    waiting_said: bool,
    pub(crate) over: bool,
    /// m11 asks for the ghost.
    pub(crate) wants_ghost: bool,
}

struct Say<'a> {
    game: &'a mut dyn Game,
    say: &'a mut dyn FnMut(String),
    step: Step,
}

fn name_of(hash: u64) -> String {
    let t = c::commands("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93");
    t.and_then(|t| t.list.iter().chain(t.candidates).find(|x| x.hash == hash).map(|x| x.name.to_owned()))
        .unwrap_or_else(|| format!("{hash:#018x}"))
}

impl Say<'_> {
    fn line(&mut self, text: impl Into<String>) {
        (self.say)(format!("{}: {}", self.step.label(), text.into()));
    }

    /// A call, said before and after (all eight result slots).
    fn call(&mut self, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
        let name = name_of(hash);
        self.line(format!("call {name} ({hash:#018x}) with [{}]", hex(args)));
        let r = self.game.call(hash, args, n);
        match &r {
            Some(r) => self.line(format!("{name} gave [{}]", hex(r))),
            None => self.line(format!("{name} is not checked in this build: not called")),
        }
        r
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(&b).map(|(p, q)| (p - q) * (p - q)).sum::<f32>().sqrt()
}

impl Probe {
    pub(crate) fn new(mut steps: Vec<Step>, creator: Option<&'static Creator>, key: Option<u32>) -> Probe {
        steps.sort();
        steps.dedup();
        Probe {
            steps,
            at: 0,
            phase: 0,
            next: None,
            memory: Memory::default(),
            creator,
            key,
            puppet: None,
            waiting_said: false,
            over: false,
            wants_ghost: false,
        }
    }

    /// Once per in-game tick, on the title's update thread.
    pub(crate) fn tick(&mut self, game: &mut dyn Game, now: Instant, say: &mut dyn FnMut(String)) {
        if self.over || self.next.is_some_and(|t| now < t) {
            return;
        }
        let Some(ped) = local::player_ped(game) else {
            if !self.waiting_said {
                say("waiting for a player in the game".to_owned());
                self.waiting_said = true;
            }
            return;
        };
        self.waiting_said = false;
        let Some(&step) = self.steps.get(self.at) else {
            self.finish(game, say);
            return;
        };
        if self.next.is_none() {
            say(format!("a player is there (ped {:#x}:{:#x}); {} in {} s", ped[0], ped[1], step.label(), GAP.as_secs()));
            self.next = Some(now + GAP);
            return;
        }
        let mut s = Say { game, say, step };
        if self.phase == 0 && self.memory.polls == 0 && self.memory.started.is_none() {
            s.line("begins");
        }
        let flow = self.run(step, ped, now, &mut s);
        match flow {
            Flow::Again => self.next = Some(now),
            Flow::Wait(d) => {
                self.phase += 1;
                self.memory.polls = 0;
                self.memory.started = None;
                self.next = Some(now + d);
            }
            Flow::Done => {
                s.line("done");
                self.at += 1;
                self.phase = 0;
                self.memory = Memory::default();
                self.next = Some(now + GAP);
                match self.steps.get(self.at) {
                    Some(next) => (s.say)(format!("{} in {} s", next.label(), GAP.as_secs())),
                    None => self.finish(s.game, s.say),
                }
            }
        }
    }

    /// The end: a puppet left is deleted.
    fn finish(&mut self, game: &mut dyn Game, say: &mut dyn FnMut(String)) {
        if self.over {
            return;
        }
        if self.puppet.is_some() && std::env::var("PALMLINE_MP_PROBE_KEEP").is_ok_and(|v| v.trim() == "1") {
            say("PALMLINE_MP_PROBE_KEEP=1: the puppet left stays in the world, not deleted".to_owned());
            self.puppet = None;
        }
        if let Some(p) = self.puppet.take() {
            let mut s = Say { game, say, step: Step::Delete };
            s.line("the puppet left at the end is deleted");
            delete(p, &mut s);
        }
        say("every step ran; the probe is over".to_owned());
        self.over = true;
    }

    fn run(&mut self, step: Step, ped: [u64; 2], now: Instant, s: &mut Say) -> Flow {
        let m = &mut self.memory;
        match step {
            Step::Handshake => handshake(s),
            Step::Local => local_step(now, m, s),
            Step::Clock => clock(now, m, s),
            Step::WeatherRead => weather_read(s),
            Step::WeatherSet => weather_set(self.phase, m, s),
            Step::Models => models(self.phase, m, s),
            Step::Create => {
                let (flow, made) = create_step(self.phase, ped, m, self.creator, self.key, s);
                if made.is_some() {
                    self.puppet = made;
                }
                flow
            }
            Step::Drive => match self.puppet {
                Some(p) => drive(now, ped, p, m, s),
                None => no_puppet(s),
            },
            Step::Walk => match self.puppet {
                Some(p) => walk(now, ped, p, m, s),
                None => no_puppet(s),
            },
            Step::Keep => match self.puppet {
                Some(p) => keep(self.phase, now, ped, p, m, s),
                None => no_puppet(s),
            },
            Step::Delete => match self.puppet.take() {
                Some(p) => {
                    delete(p, s);
                    Flow::Done
                }
                None => no_puppet(s),
            },
            Step::Ghost => {
                s.line(format!("the one-PC test starts (as PALMLINE_MP_GHOST=circle, {} s)", ghost::RUN.as_secs()));
                self.wants_ghost = true;
                Flow::Done
            }
        }
    }
}

fn no_puppet(s: &mut Say) -> Flow {
    s.line("no puppet from m6 create: skipped");
    Flow::Done
}

/// Whether a line is due now (the next one `every` later).
fn line_due(now: Instant, m: &mut Memory, every: Duration) -> bool {
    if m.line_at.is_none_or(|t| now >= t) {
        m.line_at = Some(now + every);
        true
    } else {
        false
    }
}

fn handshake(s: &mut Say) -> Flow {
    for hash in [c::GET_CLOCK_SECONDS, c::GET_NEXT_WEATHER, c::GET_PREV_WEATHER] {
        let name = name_of(hash);
        s.line(format!("handshake of {name}: a negative count"));
        match s.game.handshake(hash) {
            Some(v) => s.line(format!("{name} stored {v:#018x}: {}", if v == hash { "its hash, as the table says" } else { "NOT its hash" })),
            None => s.line(format!("{name} is not checked in this build: not called")),
        }
    }
    Flow::Done
}

fn local_step(now: Instant, m: &mut Memory, s: &mut Say) -> Flow {
    let started = *m.started.get_or_insert(now);
    if m.polls == 0 {
        s.line("walk, run, get into a vehicle: the readings for 10 s, one line a second");
    }
    m.polls += 1;
    let t = now.duration_since(started).as_secs_f64();
    if let Some(r) = local::read(s.game) {
        m.local.update(t, &r);
        if line_due(now, m, Duration::from_secs(1)) {
            let v = m.local.velocity();
            let speed = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            let (motion, blend) = local::motion(v, r.in_vehicle);
            let vehicle = s.game.player_vehicle();
            s.line(format!(
                "at {:.2}, {:.2}, {:.2}, heading {:.3} rad, speed {speed:.2} m/s, {motion:?} (blend {blend}), vehicle global {vehicle:#x?}",
                r.position[0], r.position[1], r.position[2], r.heading
            ));
        }
    }
    if t < 10.0 { Flow::Again } else { Flow::Done }
}

fn clock(now: Instant, m: &mut Memory, s: &mut Say) -> Flow {
    let started = *m.started.get_or_insert(now);
    if line_due(now, m, Duration::from_secs(1)) {
        let r = world::read_clock(s.game);
        let seconds = s.game.call(c::GET_CLOCK_SECONDS, &[], 1).map(|r| r[0] as u32 as i32);
        s.line(format!("clock (h, m, s, paused) {r:?}; GET_CLOCK_SECONDS alone {seconds:?}"));
    }
    if now.duration_since(started) < Duration::from_secs(5) { Flow::Again } else { Flow::Done }
}

fn table_line(s: &mut Say) -> Vec<u32> {
    let table = s.game.weathers();
    match &table {
        Some(t) => s.line(format!("the game's weather table: {} weathers [{}]", t.len(), t.iter().map(|h| format!("{h:#010x}")).collect::<Vec<_>>().join(", "))),
        None => s.line("the game's weather table cannot be read (its code differs, or the count is off)"),
    }
    table.unwrap_or_default()
}

fn weather_now(s: &mut Say) -> Option<world::Weather> {
    s.line("call GET_CURR_WEATHER_STATE with three pointers to our own locals");
    let w = world::read_weather(s.game);
    s.line(format!("GET_CURR_WEATHER_STATE gave {w:x?}"));
    w
}

fn weather_read(s: &mut Say) -> Flow {
    let table = table_line(s);
    let w = weather_now(s);
    let prev = s.call(c::GET_PREV_WEATHER, &[], 1).map(|r| r[0] as u32);
    let next = s.call(c::GET_NEXT_WEATHER, &[], 1).map(|r| r[0] as u32);
    if let Some(w) = w {
        s.line(format!(
            "from {:#010x} (prev {prev:x?}: {}), to {:#010x} (next {next:x?}: {}), mix {:.3}; both in the table: {}",
            w.from,
            if prev == Some(w.from) { "same" } else { "DIFFERENT" },
            w.to,
            if next == Some(w.to) { "same" } else { "DIFFERENT" },
            w.mix,
            world::weather_known(w.from, &table) && world::weather_known(w.to, &table)
        ));
    }
    Flow::Done
}

fn weather_set(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    match phase {
        0 => {
            let table = table_line(s);
            let Some(now) = weather_now(s) else {
                s.line("the weather cannot be read: nothing is set");
                return Flow::Done;
            };
            let Some(&other) = table.iter().find(|&&h| h != 0 && h != now.to && h != now.from) else {
                s.line("no other weather in the table: nothing is set");
                return Flow::Done;
            };
            m.saved = Some(now);
            m.set = Some(other);
            s.line(format!("another weather of the table, {other:#010x}, set at once: the sky should change"));
            s.call(c::SET_CURR_WEATHER_STATE, &[u64::from(other), u64::from(other), command::float(0.0), 0], 0);
            Flow::Wait(Duration::from_secs(2))
        }
        1 => {
            let w = weather_now(s);
            let want = m.set.unwrap_or(0);
            s.line(format!(
                "read back {w:x?}, set was {want:#010x}: {}; set back in 5 s",
                if w.is_some_and(|w| w.from == want && w.to == want) { "as read" } else { "NOT as read" }
            ));
            Flow::Wait(Duration::from_secs(5))
        }
        _ => {
            let table = s.game.weathers().unwrap_or_default();
            if let Some(w) = m.saved.filter(|w| world::weather_known(w.from, &table) && world::weather_known(w.to, &table)) {
                s.call(c::SET_CURR_WEATHER_STATE, &[u64::from(w.from), u64::from(w.to), command::float(w.mix), 0], 0);
                let back = weather_now(s);
                s.line(format!("set back to {w:x?}; read {back:x?}"));
            } else {
                s.line("the saved weather is not in the table: not set back");
            }
            Flow::Done
        }
    }
}

fn models(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    let flag = |r: Option<[u64; command::MAX_RESULTS]>| r.map(|r| r[0] & 0xFF);
    match phase {
        0 => {
            let own = s.game.player_model();
            s.line(format!("the player's model, read from its ped (+0x20 -> +0x60): {own:#018x?}"));
            let lucia = story_model(Character::Lucia);
            let jason = story_model(Character::Jason);
            let mut list = vec![("player_story000_00 (Lucia)", lucia), ("player_story000_01 (Jason)", jason)];
            if let Some(own) = own {
                list.insert(0, ("the player's own", own));
            }
            for (what, model) in list {
                let ped = flag(s.call(c::IS_MODEL_A_PED, &[model], 1));
                let loaded = flag(s.call(c::HAS_MODEL_LOADED_A, &[model], 1));
                s.line(format!("{what} {model:#018x}: a ped {ped:?}, loaded (A) {loaded:?}"));
            }
            let other = if own == Some(lucia) { jason } else { lucia };
            m.model = other;
            s.call(c::REQUEST_MODEL, &[other], 0);
            Flow::Wait(Duration::ZERO)
        }
        1 => {
            let now = flag(s.game.call(c::HAS_MODEL_LOADED_A, &[m.model], 1));
            if m.polls == 0 {
                s.line(format!("polling HAS_MODEL_LOADED_A({:#018x}) every tick for {POLLS} ticks; now {now:?}", m.model));
            } else if now != m.flag {
                s.line(format!("HAS_MODEL_LOADED_A {:?} -> {now:?} at tick {}", m.flag, m.polls));
            }
            m.flag = now;
            m.polls += 1;
            if m.polls < POLLS {
                return Flow::Again;
            }
            s.line(format!("after {POLLS} ticks: {now:?}"));
            s.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[m.model], 0);
            Flow::Done
        }
        _ => Flow::Done,
    }
}

/// m6: one candidate, the player's model 3 m to the right; returns the
/// puppet's handle once one is found.
fn create_step(phase: u32, ped: [u64; 2], m: &mut Memory, creator: Option<&'static Creator>, key: Option<u32>, s: &mut Say) -> (Flow, Option<[u64; 2]>) {
    let Some(creator) = creator else {
        s.line("PALMLINE_MP_CREATE is not set: no ped-creation candidate is called (one per run: 1, 1b, 1c, 2 or queue)");
        return (Flow::Done, None);
    };
    if creator.shape == create::Shape::Queue {
        return queue_step(phase, ped, m, s);
    }
    if creator.shape == create::Shape::Direct {
        return direct_step(ped, s);
    }
    match phase {
        0 => {
            if !s.game.has(creator.hash) {
                s.line(format!("{} is not checked in this build: not called", creator.label()));
                return (Flow::Done, None);
            }
            if !s.game.script_running() {
                s.line(format!("{} works only while a game script runs on the thread, and none runs here: not called", creator.label()));
                return (Flow::Done, None);
            }
            // PALMLINE_MP_PROBE_MODEL=lucia: Lucia's model, whose key is known,
            // whoever the player is (m5 asks for it before when the player is Jason).
            let lucia = std::env::var("PALMLINE_MP_PROBE_MODEL").is_ok_and(|v| v.trim().eq_ignore_ascii_case("lucia"));
            let Some(model) = (if lucia { Some(story_model(Character::Lucia)) } else { s.game.player_model() }) else {
                s.line("the player's model cannot be read: not called");
                return (Flow::Done, None);
            };
            if lucia {
                let loaded = s.call(c::HAS_MODEL_LOADED_A, &[model], 1).map(|r| r[0] & 0xFF);
                s.line(format!("PALMLINE_MP_PROBE_MODEL=lucia: Lucia's model {model:#018x}, loaded (A) {loaded:?}"));
            }
            let Some(at) = local::coords(s.game, ped) else { return (Flow::Done, None) };
            let heading = local::heading(s.game, ped).unwrap_or(0.0);
            let want = create::beside(at, heading, 3.0);
            let k = create::key_for(model, key);
            let Some(args) = create::args(creator, model, k, want, heading) else {
                s.line(format!("no u32 key is known for the model {model:#018x} (only Lucia's): set PALMLINE_MP_KEY=<hex>; not called"));
                return (Flow::Done, None);
            };
            s.line(format!(
                "{} ({:?} shape) with the model {model:#018x}{} at {:.2}, {:.2}, {:.2} (3 m right of the player at {:.2}, {:.2}, {:.2}), heading {heading:.3}",
                creator.label(),
                creator.shape,
                k.map_or_else(String::new, |k| format!(", key {k:#010x}")),
                want[0],
                want[1],
                want[2],
                at[0],
                at[1],
                at[2]
            ));
            let Some(r) = s.call(creator.hash, &args, 1) else { return (Flow::Done, None) };
            m.model = model;
            m.want = want;
            m.result = [r[0], r[1]];
            s.line("look for a ped 3 m to the player's right; what came back is tried as an entity now and every tick for 300 ticks");
            let found = create::resolve(s.game, m.result, model, want, false, &mut |l| (s.say)(format!("{}: {l}", s.step.label())));
            match found {
                Some(f) => {
                    s.line(format!("FOUND {} at once: handle {:#x}:{:#x} at {:?} (wanted {want:?})", f.how, f.handle[0], f.handle[1], f.at));
                    (Flow::Done, Some(f.handle))
                }
                None => (Flow::Wait(Duration::ZERO), None),
            }
        }
        _ => {
            m.polls += 1;
            let found = create::resolve(s.game, m.result, m.model, m.want, true, &mut |_| {});
            if let Some(f) = found {
                s.line(format!("FOUND {} after {} ticks: handle {:#x}:{:#x} at {:?}", f.how, m.polls, f.handle[0], f.handle[1], f.at));
                return (Flow::Done, Some(f.handle));
            }
            if m.polls < POLLS {
                return (Flow::Again, None);
            }
            s.line(format!(
                "after {POLLS} ticks what came back ([{}]) is no entity near the place; a ped seen there cannot be deleted without its handle",
                hex(&m.result)
            ));
            (Flow::Done, None)
        }
    }
}

/// m6 with `PALMLINE_MP_CREATE=direct`: a ped of the model made at once 3 m
/// to the player's right (`super::direct`, no script, no queue), in this
/// tick; an outfit that has to stream first is not put on later here.
fn direct_step(ped: [u64; 2], s: &mut Say) -> (Flow, Option<[u64; 2]>) {
    s.line("direct: a ped made at once, without a game script and without the spawn queue");
    let Some(model) = probe_model(s) else {
        s.line("direct: the player's model cannot be read: nothing called");
        return (Flow::Done, None);
    };
    let Some(at) = local::coords(s.game, ped) else { return (Flow::Done, None) };
    let heading = local::heading(s.game, ped).unwrap_or(0.0);
    let want = create::beside(at, heading, 3.0);
    let label = s.step.label();
    match direct::make(s.game, model, want, heading, &mut |l| (s.say)(format!("{label}: direct: {l}"))) {
        Ok(made) => {
            s.line(format!(
                "FOUND directly: ped {:#x}, handle {:#x}:{:#x} at {:?} (wanted {want:?}), dress {:?}; look for it 3 m to the player's right",
                made.ped, made.handle[0], made.handle[1], made.at, made.dress
            ));
            (Flow::Done, Some(made.handle))
        }
        Err(why) => {
            s.line(format!("direct: none made: {why}"));
            (Flow::Done, None)
        }
    }
}

/// The model m6 makes: Lucia's with `PALMLINE_MP_PROBE_MODEL=lucia`, else the player's own.
fn probe_model(s: &mut Say) -> Option<u64> {
    let lucia = std::env::var("PALMLINE_MP_PROBE_MODEL").is_ok_and(|v| v.trim().eq_ignore_ascii_case("lucia"));
    if lucia { Some(story_model(Character::Lucia)) } else { s.game.player_model() }
}

/// m6 with `PALMLINE_MP_CREATE=queue`: the model asked for and awaited, a
/// ped of it asked of the game's spawn queue 3 m to the player's right
/// (`super::queue`, no script), then its callbacks watched for
/// [`QUEUE_POLLS`] ticks; the ped they give turned into a handle and read.
fn queue_step(phase: u32, ped: [u64; 2], m: &mut Memory, s: &mut Say) -> (Flow, Option<[u64; 2]>) {
    let loaded = |s: &mut Say, model: u64| s.game.call(c::HAS_MODEL_LOADED_A, &[model], 1).map(|r| r[0] & 0xFF);
    match phase {
        0 => {
            s.line("queue: a ped asked of the game's spawn queue, without a game script (Route B); the probe's own closures get the answer");
            let Some(model) = probe_model(s) else {
                s.line("queue: the player's model cannot be read: nothing asked");
                return (Flow::Done, None);
            };
            m.model = model;
            let now = loaded(s, model);
            s.line(format!("queue: model {model:#018x}, loaded (A) {now:?}; REQUEST_MODEL, then HAS_MODEL_LOADED_A every tick for {POLLS} ticks"));
            s.call(c::REQUEST_MODEL, &[model], 0);
            (Flow::Wait(Duration::ZERO), None)
        }
        1 => {
            let now = loaded(s, m.model);
            m.polls += 1;
            if now != Some(1) {
                if m.polls < POLLS {
                    return (Flow::Again, None);
                }
                // HAS_MODEL_LOADED_A says 0 even for the model the player
                // wears (2026-12-09), so it is no gate: the queue streams a
                // model that is not there itself, or refuses with -1.
                s.line(format!("queue: after {POLLS} ticks HAS_MODEL_LOADED_A still says {now:?} (it does for the player's own model too): asked anyway"));
            } else {
                s.line(format!("queue: the model is loaded (tick {})", m.polls));
            }
            let Some(at) = local::coords(s.game, ped) else {
                s.line("queue: the player's place cannot be read: nothing asked");
                return (Flow::Done, None);
            };
            let heading = local::heading(s.game, ped).unwrap_or(0.0);
            let want = create::beside(at, heading, 3.0);
            m.want = want;
            s.line(format!(
                "queue: the place {:.2}, {:.2}, {:.2} (3 m right of the player at {:.2}, {:.2}, {:.2}), heading {heading:.3} rad",
                want[0], want[1], want[2], at[0], at[1], at[2]
            ));
            let asked = queue::ask(s.game, m.model, want, heading, &mut |l| (s.say)(format!("{}: queue: {l}", s.step.label())));
            match asked {
                Ok(t) => {
                    m.ticket = Some(t);
                    s.line(format!("queue: asked; watching the callbacks every tick for {QUEUE_POLLS} ticks"));
                    (Flow::Wait(Duration::ZERO), None)
                }
                Err(why) => {
                    s.line(format!("queue: not asked: {why}"));
                    (Flow::Done, None)
                }
            }
        }
        _ => {
            let Some(t) = m.ticket else { return (Flow::Done, None) };
            m.polls += 1;
            let (heard, settled) = queue::settle(s.game, t, m.model);
            // A line when a callback first speaks, and every 100 ticks ("wanted" may be asked each tick).
            let last = m.heard;
            if (heard.ped, heard.created_with, heard.failed) != (last.ped, last.created_with, last.failed)
                || (heard.asked > 0) != (last.asked > 0)
                || m.polls.is_multiple_of(100)
            {
                s.line(format!(
                    "queue: tick {}: wanted asked {} times, created {}, failed {}",
                    m.polls,
                    heard.asked,
                    if heard.ped == 0 { "not yet".to_owned() } else { format!("ped {:#x} (with {:#x?})", heard.ped, heard.created_with) },
                    heard.failed.map_or_else(|| "no".to_owned(), |id| format!("request {id}"))
                ));
                m.heard = heard;
            }
            match settled {
                queue::Settled::Made { ped: p, handle, at } => {
                    s.line(format!(
                        "FOUND by the queue after {} ticks: ped {p:#x}, handle {:#x}:{:#x} at {at:.2?}, {:.2} m from the place wanted",
                        m.polls,
                        handle[0],
                        handle[1],
                        distance(at, m.want)
                    ));
                    (Flow::Done, Some(handle))
                }
                queue::Settled::Failed(id) => {
                    s.line(format!("queue: the game gave up on request {id} (\"failed\"): no ped"));
                    (Flow::Done, None)
                }
                queue::Settled::NotUsable { ped: p, why } => {
                    s.line(format!("queue: \"created\" gave {p:#x}, not taken: {why}"));
                    (Flow::Done, None)
                }
                queue::Settled::Waiting if m.polls < QUEUE_POLLS => (Flow::Again, None),
                queue::Settled::Waiting => {
                    s.game.drop_queued(t);
                    s.line(format!(
                        "queue: no callback gave a ped after {QUEUE_POLLS} ticks (wanted asked {} times): the request is dropped (\"wanted\" answers no from now on)",
                        heard.asked
                    ));
                    (Flow::Done, None)
                }
            }
        }
    }
}

fn drive(now: Instant, ped: [u64; 2], p: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    let started = match m.started {
        Some(t) => t,
        None => {
            let Some(at) = local::coords(s.game, ped) else { return Flow::Done };
            m.center = at;
            s.line(format!("the puppet moved every tick along a {} m circle around the player for 20 s, read back each tick", ghost::RADIUS));
            *m.started.insert(now)
        }
    };
    let t = now.duration_since(started).as_secs_f32();
    let (target, heading, _) = circle_at(m.center, t);
    let [xy, z] = command::vec_slots(target);
    s.game.call(c::SET_ENTITY_COORDS, &[p[0], p[1], xy, z, 0, 0, 0, 0], 0);
    s.game.call(c::SET_ENTITY_HEADING, &[p[0], p[1], command::float(heading)], 0);
    let at = local::coords(s.game, p);
    let h = local::heading(s.game, p);
    if let Some(at) = at {
        m.errors.push(distance(at, target));
    }
    if let Some(h) = h {
        m.heading_errors.push(local::wire_angle(h - heading).abs());
    }
    if line_due(now, m, Duration::from_secs(1)) {
        s.line(format!("set {target:.2?} heading {heading:.3}; read {at:.2?} heading {h:.3?}"));
    }
    if t < 20.0 {
        return Flow::Again;
    }
    s.line(format!(
        "{} ticks: place error median {:?} m, p95 {:?} m; heading error median {:?} rad (the research expects under 0.3 m and exact headings)",
        m.errors.len(),
        quantile(&m.errors, 0.5),
        quantile(&m.errors, 0.95),
        quantile(&m.heading_errors, 0.5)
    ));
    Flow::Done
}

/// The task's last float for m8: `PALMLINE_MP_PROBE_WALK_F`, else 0.
fn walk_float() -> f32 {
    std::env::var("PALMLINE_MP_PROBE_WALK_F").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// m8: the walk candidate on the puppet, leg by leg (away at a walk, back at
/// a run), its place every half second.
fn walk(now: Instant, ped: [u64; 2], p: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    if m.walk.leg == 0 && m.walk.began.is_none() && m.center == [0.0; 3] {
        let (Some(at), Some(me)) = (local::coords(s.game, p), local::coords(s.game, ped)) else {
            s.line("the puppet or the player reads no place: skipped");
            return Flow::Done;
        };
        let away = [at[0] - me[0], at[1] - me[1]];
        let len = (away[0] * away[0] + away[1] * away[1]).sqrt();
        let dir = if len > 0.1 { [away[0] / len, away[1] / len] } else { [1.0, 0.0] };
        m.center = at;
        m.want = [at[0] + dir[0] * WALK_DISTANCE, at[1] + dir[1] * WALK_DISTANCE, at[2]];
        s.line(format!(
            "the puppet at {at:.2?} goes {WALK_DISTANCE} m away from the player to {:.2?} at a walk, then back at a run; the task's last float {}",
            m.want,
            walk_float()
        ));
    }
    m.started.get_or_insert(now);
    let (ratio, length) = WALK_LEGS[m.walk.leg];
    let began = match m.walk.began {
        Some(t) => t,
        None => {
            let to = if m.walk.leg == 0 { m.want } else { m.center };
            let [xy, z] = command::vec_slots(to);
            if s.call(c::TASK_GO_TO_PLACE, &[p[0], p[1], xy, z, command::float(ratio), command::float(walk_float())], 0).is_none() {
                return Flow::Done;
            }
            m.walk.to = to;
            m.walk.last = local::coords(s.game, p);
            m.walk.moved = 0.0;
            m.walk.biggest = 0.0;
            m.line_at = Some(now + Duration::from_millis(500));
            *m.walk.began.insert(now)
        }
    };
    let t = now.duration_since(began);
    if line_due(now, m, Duration::from_millis(500)) {
        let at = local::coords(s.game, p);
        if let (Some(at), Some(last)) = (at, m.walk.last) {
            let step = distance(at, last);
            m.walk.moved += step;
            m.walk.biggest = m.walk.biggest.max(step);
        }
        if at.is_some() {
            m.walk.last = at;
        }
        let left = at.map(|a| distance(a, m.walk.to));
        s.line(format!("leg {} +{:.1} s: reads {at:.2?}, {left:.2?} m to go", m.walk.leg + 1, t.as_secs_f32()));
    }
    if t < length {
        return Flow::Again;
    }
    let short = m.walk.last.map(|a| distance(a, m.walk.to));
    let verdict = if m.walk.moved < 0.5 {
        "it did not move"
    } else if m.walk.biggest > WALK_JUMP {
        "it jumped (no walk)"
    } else {
        "it went by itself, step by step"
    };
    s.line(format!(
        "leg {} (ratio {ratio}): went {:.2} m in {} s ({:.2} m/s), {short:.2?} m short of the place, biggest half-second step {:.2} m: {verdict}",
        m.walk.leg + 1,
        m.walk.moved,
        length.as_secs(),
        m.walk.moved / length.as_secs_f32(),
        m.walk.biggest
    ));
    m.walk.leg += 1;
    m.walk.began = None;
    if m.walk.leg < WALK_LEGS.len() { Flow::Again } else { Flow::Done }
}

fn keep(phase: u32, now: Instant, ped: [u64; 2], p: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    if phase == 0 {
        s.line("walk 200 m away and come back: the puppet's place every 5 s for 60 s");
        return Flow::Wait(Duration::ZERO);
    }
    let started = *m.started.get_or_insert(now);
    if line_due(now, m, Duration::from_secs(5)) {
        let at = local::coords(s.game, p);
        let me = local::coords(s.game, ped);
        let d = at.zip(me).map(|(a, b)| distance(a, b));
        s.line(format!("the puppet reads {at:.2?}, {d:.1?} m from the player"));
    }
    if now.duration_since(started) < Duration::from_secs(60) { Flow::Again } else { Flow::Done }
}

fn delete(p: [u64; 2], s: &mut Say) {
    if local::player_ped(s.game) == Some(p) {
        s.line("the handle is the player's: not deleted");
        return;
    }
    s.call(c::DELETE_ENTITY, &[p[0], p[1]], 0);
    let at = local::coords(s.game, p);
    s.line(format!("after DELETE_ENTITY its handle reads {at:?} (zeros or nothing: gone)"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::create::CREATORS;
    use crate::mp::game::tests::Fake;
    use palmline_game::models::model_hash;

    #[test]
    fn the_steps_parse_in_the_plans_order() {
        assert_eq!(parse_steps("safe").unwrap(), [Step::Handshake, Step::Local, Step::Clock, Step::WeatherRead, Step::Models]);
        assert_eq!(parse_steps("m6, m0").unwrap(), [Step::Handshake, Step::Create]);
        assert_eq!(parse_steps("weather-read").unwrap(), [Step::WeatherRead]);
        assert_eq!(parse_steps("m3-m5").unwrap(), [Step::WeatherRead, Step::WeatherSet, Step::Models]);
        assert_eq!(parse_steps("puppet").unwrap(), [Step::Create, Step::Drive, Step::Walk, Step::Keep, Step::Delete]);
        assert_eq!(parse_steps("all").unwrap().len(), 12);
        assert_eq!(parse_steps("11").unwrap(), [Step::Ghost]);
        assert_eq!(parse_steps("m8").unwrap(), [Step::Walk]);
        assert_eq!(parse_steps("create,walk,delete").unwrap(), [Step::Create, Step::Walk, Step::Delete]);
        for bad in ["", "m12", "fly", "m5-m3"] {
            assert!(parse_steps(bad).is_err(), "{bad}");
        }
    }

    /// Runs the probe on `game` until it is over (or `ticks` ran), the clock
    /// stepping 20 ms a tick.
    fn run(probe: &mut Probe, game: &mut Fake, ticks: u32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut now = Instant::now();
        for _ in 0..ticks {
            probe.tick(game, now, &mut |l| lines.push(l));
            if probe.over {
                break;
            }
            now += Duration::from_millis(20);
        }
        lines
    }

    #[test]
    fn without_a_chosen_candidate_create_calls_none() {
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Create, Step::Drive, Step::Delete], None, None);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over, "{lines:?}");
        assert!(CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()));
        assert!(game.called(c::DELETE_ENTITY).is_empty());
        assert!(lines.iter().any(|l| l.contains("PALMLINE_MP_CREATE is not set")));
    }

    #[test]
    fn create_calls_one_candidate_finds_the_ped_drives_and_deletes_it() {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        // The candidate gives an address; that entity's handle reads near the place.
        game.answers.insert(CREATORS[3].hash, vec![0x2000]);
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let mut p = Probe::new(vec![Step::Create, Step::Drive, Step::Delete], Some(&CREATORS[3]), None);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over, "{lines:?}");
        assert_eq!(game.called(CREATORS[3].hash).len(), 1, "one call");
        assert!(CREATORS[..3].iter().all(|cr| game.called(cr.hash).is_empty()), "only the chosen one");
        assert!(lines.iter().any(|l| l.contains("FOUND as an address")), "{lines:?}");
        assert!(game.called(c::SET_ENTITY_COORDS).iter().all(|a| a[..2] == [0xB, 0xC]), "only the puppet is moved");
        assert!(game.called(c::SET_ENTITY_COORDS).len() > 100);
        assert_eq!(game.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
    }

    #[test]
    fn the_walk_sends_the_puppet_away_from_the_player_and_back() {
        let mut game = Fake::with_player();
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let mut p = Probe::new(vec![Step::Walk], None, None);
        p.puppet = Some([0xB, 0xC]);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over, "{lines:?}");
        let calls = game.called(c::TASK_GO_TO_PLACE);
        assert_eq!(calls.len(), 2, "{lines:#?}");
        assert!(calls.iter().all(|a| a[..2] == [0xB, 0xC]), "only the puppet walks");
        assert_eq!(command::vec3(&calls[0][2..4]), [19.0, 20.0, 5.0], "6 m on, away from the player");
        assert_eq!(command::vec3(&calls[1][2..4]), [13.0, 20.0, 5.0], "back where it stood");
        assert_eq!(f32::from_bits(calls[0][4] as u32), 1.0);
        assert_eq!(f32::from_bits(calls[1][4] as u32), 2.0);
        assert_eq!(lines.iter().filter(|l| l.contains("it did not move")).count(), 2, "{lines:#?}");
        assert_eq!(lines.iter().filter(|l| l.ends_with("m8 walk: begins")).count(), 1, "{lines:#?}");
        assert!(game.called(c::SET_ENTITY_COORDS).is_empty(), "the walk never places it");
    }

    #[test]
    fn the_walk_is_skipped_where_its_command_is_not_checked() {
        let mut game = Fake::with_player();
        game.unchecked.push(c::TASK_GO_TO_PLACE);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let mut p = Probe::new(vec![Step::Walk], None, None);
        p.puppet = Some([0xB, 0xC]);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over && lines.iter().any(|l| l.contains("is not checked in this build")), "{lines:#?}");
    }

    #[test]
    fn a_puppet_left_at_the_end_is_deleted_and_the_player_never_is() {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        game.answers.insert(CREATORS[0].hash, vec![0x2000]);
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let mut p = Probe::new(vec![Step::Create], Some(&CREATORS[0]), None);
        run(&mut p, &mut game, 5000);
        assert_eq!(game.called(CREATORS[0].hash)[0][0], u64::from(create::LUCIA_KEY));
        assert_eq!(game.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
        // A candidate that hands back the player's own handle: nothing found, nothing deleted.
        let mut game = Fake::with_player();
        game.answers.insert(CREATORS[3].hash, vec![0xAAAA, 0x0001_0002]);
        let mut p = Probe::new(vec![Step::Create, Step::Delete], Some(&CREATORS[3]), None);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over, "{lines:?}");
        assert!(game.called(c::DELETE_ENTITY).is_empty());
    }

    /// A fake whose spawn queue answers and whose model is loaded.
    fn queue_ready() -> (Fake, u64) {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        game.answers.insert(c::HAS_MODEL_LOADED_A, vec![1]);
        game.model_indexes.insert(model, (0x1234, 6));
        game.queue = Some(queue::SpawnQueue { manager: 0x5000, first: 1, second: 2 });
        game.queue_id = 5;
        (game, model)
    }

    #[test]
    fn create_by_the_queue_asks_once_finds_the_ped_drives_and_deletes_it() {
        let (mut game, model) = queue_ready();
        game.heard = queue::Heard { ped: 0x2000, created_with: Some(5), asked: 2, failed: None };
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let mut p = Probe::new(vec![Step::Create, Step::Drive, Step::Delete], Some(&create::QUEUE), None);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over, "{lines:?}");
        assert_eq!(game.queued.len(), 1, "one request");
        assert_eq!(game.called(c::REQUEST_MODEL), [vec![model]]);
        assert!(CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()), "no candidate command");
        assert!(lines.iter().any(|l| l.contains("FOUND by the queue")), "{lines:?}");
        assert!(game.called(c::SET_ENTITY_COORDS).iter().all(|a| a[..2] == [0xB, 0xC]), "only the puppet is moved");
        assert_eq!(game.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
    }

    #[test]
    fn create_by_the_queue_gives_up_and_drops_its_request_when_no_callback_comes() {
        let (mut game, _) = queue_ready();
        let mut p = Probe::new(vec![Step::Create, Step::Delete], Some(&create::QUEUE), None);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over, "{lines:?}");
        assert_eq!((game.queued.len(), game.dropped.len()), (1, 1));
        assert!(game.called(c::DELETE_ENTITY).is_empty());
        assert!(lines.iter().any(|l| l.contains("no callback gave a ped after 600 ticks")), "{lines:?}");
    }

    #[test]
    fn create_by_the_queue_asks_nothing_without_room_and_asks_past_the_loaded_flag() {
        let (mut game, _) = queue_ready();
        game.queue = Some(queue::SpawnQueue { manager: 0x5000, first: 2, second: 2 });
        let mut p = Probe::new(vec![Step::Create], Some(&create::QUEUE), None);
        let lines = run(&mut p, &mut game, 5000);
        assert!(p.over && game.queued.is_empty(), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("no room")), "{lines:?}");
        let (mut game, _) = queue_ready();
        game.answers.insert(c::HAS_MODEL_LOADED_A, vec![0]);
        let mut p = Probe::new(vec![Step::Create], Some(&create::QUEUE), None);
        let lines = run(&mut p, &mut game, 5000);
        // HAS_MODEL_LOADED_A says 0 for the player's own model in the game: no gate.
        assert!(!game.queued.is_empty(), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("asked anyway")), "{lines:?}");
    }

    #[test]
    fn the_weather_set_uses_table_hashes_only() {
        let mut game = Fake::with_player();
        game.weathers = None;
        let mut p = Probe::new(vec![Step::WeatherSet], None, None);
        run(&mut p, &mut game, 2000);
        assert!(game.called(c::SET_CURR_WEATHER_STATE).is_empty(), "no table: nothing set");
        let mut game = Fake::with_player();
        game.weathers = Some(vec![0x1111, 0x2222]);
        let mut p = Probe::new(vec![Step::WeatherSet], None, None);
        run(&mut p, &mut game, 2000);
        // The fake's weather reads 0 -> 0: 0x1111 is set; the saved 0/0 is no table hash, not set back.
        assert_eq!(game.called(c::SET_CURR_WEATHER_STATE), [vec![0x1111, 0x1111, command::float(0.0), 0]]);
    }

    #[test]
    fn the_handshake_is_only_for_the_argumentless_getters() {
        let mut game = Fake::with_player();
        let mut p = Probe::new(parse_steps("all").unwrap(), None, None);
        let lines = run(&mut p, &mut game, 20_000);
        assert!(p.over, "{}", lines.join("\n"));
        assert!(p.wants_ghost);
        let handshakes: Vec<&String> = lines.iter().filter(|l| l.contains("handshake of")).collect();
        assert_eq!(handshakes.len(), 3);
        for name in ["GET_CURR_WEATHER_STATE", "SET_CURR_WEATHER_STATE", "DELETE_ENTITY", "CREATE_PED"] {
            assert!(!handshakes.iter().any(|l| l.contains(name)), "{name}");
        }
    }
}
