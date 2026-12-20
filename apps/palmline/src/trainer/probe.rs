//! The trainer's developer probe (`PALMLINE_TRAINER_PROBE=<steps>`, off by
//! default): the research's probe plan run in the game, to tell the
//! candidates apart and to see the trainer's commands work, safest first.
//!
//! It runs on the title's update thread after the in-game tick (as the
//! trainer's actions), once a player is there, one step after another
//! [`GAP`] apart (the first `PALMLINE_TRAINER_PROBE_WAIT_S` seconds after
//! the player is seen, else [`GAP`]); a step that waits (for the player to
//! do something, or for the game to answer) goes on after its wait. Every
//! call is logged before it is made, with its arguments, and again with
//! what it gave back, so a crash leaves the call it died in as the last
//! line.
//!
//! Steps (`p<n>` or the name; `safe` is p0-p3, `cheats` p10-p13,
//! `lookread` p20-p22, `all` every step, p0-p26; a list
//! with commas, ranges as `p0-p3`; they run in this order whatever the
//! list's):
//!
//! - p0 `models`: the handshake (the hash a handler stores) of the three
//!   model readers; `IS_MODEL_A_VEHICLE` / `IS_MODEL_A_PED` on known
//!   hashes (comet 1/0, Lucia's model 0/1, a made-up hash 0/0, every cheat
//!   vehicle 1); `IS_MODEL_VALID` and `IS_MODEL_A_PED` on the story names.
//! - p1 `stream`: both checks once on the two story models (one is the
//!   player's, loaded), `REQUEST_MODEL` of comet and both story models;
//!   `HAS_MODEL_LOADED` and the candidate `HAS_MODEL_LOADED_A` on comet
//!   every tick for 300 ticks (their changes logged); the story models read
//!   again; then `SET_MODEL_AS_NO_LONGER_NEEDED` and both 300 ticks more.
//! - p2 `heading`: `GET_ENTITY_HEADING`, `SET_ENTITY_HEADING` a quarter
//!   turn on, read back, turned back.
//! - p3 `wanted`: `GET_WANTED_LEVEL`, set to 2 and read, 5 s later set to 0
//!   and read.
//! - p4 `spawn`: the game's vehicle-cheat spawn (`SPAWN_VEHICLE_HELPER`,
//!   checked by its bytes) of a comet, once without and once after
//!   `REQUEST_MODEL`, with the player's vehicle global around it.
//! - p5 `create`: the `CREATE_VEHICLE` candidate with a comet 5 m in front
//!   (z -200: on the ground), its token logged.
//! - p6 `seat`: sit in a vehicle; its handle is read from the two
//!   "vehicle of the player" candidates; leave it; both
//!   `SET_PED_INTO_VEHICLE` candidates seat the player as the driver, each
//!   read back from the vehicle global.
//! - p7 `waypoint`: every 16-byte getter candidate read, then again after
//!   [`MARKER_WAIT`] in which a map marker is placed; the ones that changed.
//! - p8 `ground`: the three ground-height candidates at the player's x, y.
//! - p9 `god`: per invincibility candidate: health, the candidate on, a
//!   10 m drop, health after landing, the candidate off.
//!
//! The trainer's own jobs on the game's task queue (`super::jobs`), each
//! skipped where its feature does not run; their lines carry the step's
//! label:
//!
//! - p10 `heal`: health read, a 10 m drop, health read after landing, the
//!   heal (its read-back), health read again.
//! - p11 `godmode`: god mode on (as its row), a 10 m drop, health read
//!   after landing, god mode off (its count of refills).
//! - p12 `seatspawn`: a vehicle from the game's factory with the player put
//!   in (the first cheat vehicle the game knows as one now, else a comet;
//!   the game knows only models that are registered); the vehicle the
//!   factory gave and the player's vehicle global compared.
//! - p13 `clothes`: what the player wears read; its first item (else
//!   outfit) taken off, read, put back on, read; the last reading compared
//!   with the first. With `PALMLINE_NO_NUDITY` on nothing is taken off.
//! - p14 `menuspawn`: an annihilator asked for as the F2 menu's row asks
//!   (`queue_action("spawn_annihilator")`: the model asked for first, then
//!   looked at until the game knows it as a vehicle); 12 s later the
//!   vehicle the factory gave, if any.
//! - p15 `redress`: 20 s after it begins "clothes off" and, 12 s later,
//!   "clothes on" as the menu's rows ask for them, outfits included; 12 s
//!   later what the player wears (time for pictures in between).
//!   Skipped with `PALMLINE_NO_NUDITY` on.
//! - p16 `catalog`: the vehicle page's list asked for as the F2 menu's
//!   opening asks (the game's own list by a job, else the cheat vehicles
//!   the game knows); 4 s later its count and first 15 entries (hash,
//!   name, make, class), its first vehicle asked for as its row asks; 12 s
//!   later the vehicle the factory gave, if any.
//!
//! Research for the GPS route drawn on the road (`gps`, reads only):
//!
//! - p17 `gps`: waits up to 60 s for a map waypoint (read from the game's
//!   waypoint object, nothing called), 5 s for its route; then dumps the
//!   waypoint, the player's place, the waypoint object and what its words
//!   point to, and searches the block of the game's systems the waypoint
//!   lies in, the image's `.data` and the places near copies of the
//!   waypoint's place for runs of points from the player to the waypoint;
//!   10 s later all again with what changed; then walks the heap for such
//!   runs (`PALMLINE_GPS_PROBE_HEAP=0`: not). What it says and why: `gps`.
//!
//! Research for the clothes left on by "clothes off":
//!
//! - p18 `strip`: what the player wears read and each worn record said;
//!   then every piece (outfits first) taken off on its own, [`STRIP_GAP`]
//!   apart, each followed by a reading, so the log shows which piece the
//!   game really drops; the records left said; then "clothes on" and a
//!   last reading. Skipped with `PALMLINE_NO_NUDITY` on.
//! - p19 `each`: the items `PALMLINE_TRAINER_PROBE_ITEMS` names (hex hashes,
//!   split by commas; else every item worn) each taken off for [`EACH_OFF`]
//!   and put back, [`EACH_ON`] apart, so a picture in each gap shows what
//!   the piece is. Skipped with `PALMLINE_NO_NUDITY` on.
//!
//! Research for "Lucia looks like Mandy" (the outfit route, `super::clothes::Look`),
//! each a job on the game's task queue that says every call before and
//! after; p20-p22 (`lookread`) change nothing on the player:
//!
//! - p20 `lookmodels` (L0): `cs_mandy`, `cs_monalisa`, Lucia's and Jason's
//!   models looked up: info, index, type, outfit key (+0x21c), clothing set
//!   (+0x264), clothing bucket.
//! - p21 `looktables` (L1): each one's own outfit table, every entry's words;
//!   whether the research's three state hashes are Mandy's.
//! - p22 `lookids` (L2): Mandy's outfit ids made (every entry and the state
//!   hashes), whether each is in memory, its record; those not in memory
//!   asked for with callbacks that only say they came; 6 s later in memory
//!   and records again. Lucia's model with Mandy's first outfit, too.
//! - p23 `look` (L3, L4; changes the player, not in `safe` or `lookread`):
//!   what she wears read and its records said; the look put on as its row
//!   does (Mandy, or `PALMLINE_TRAINER_PROBE_LOOK=monalisa`; her first
//!   outfit in use, or `PALMLINE_TRAINER_PROBE_LOOK_OUTFIT=<hex>`); read
//!   again [`LOOK_SHOW`] later (time for pictures); undone [`LOOK_KEEP`]
//!   after; read; the last reading compared with the first.
//!
//! The true change of the model (`super::body`), each call said before it
//! is made and with what it gave:
//!
//! - p24 `swapread` (changes nothing): whether `CHANGE_PLAYER_PED` and the
//!   code of its path passed their byte checks (nothing is called, never a
//!   handshake: its handler would take the hash as a handle), what the swap
//!   reads: the player's ped global, `PLAYER_PED_ID`, its model and entity
//!   id, the switch manager's pointer (the swap does nothing while it is
//!   null), whether the script lock can be taken here, the vehicle global.
//! - p25 `swap` (changes the player; not in `safe`): the swap as the row
//!   does it (`super::body`: a ped of the target model made by the spawn
//!   queue in the player's place, the player changed to it, the former ped
//!   deleted; a ped of the target model nearby gets the former model),
//!   read every second for [`swap_show`], then the same way back. The
//!   target: `PALMLINE_TRAINER_PROBE_SWAP=<model name or hex hash>` (`same`,
//!   the player's own model, is refused by the swap); by default the other
//!   player's model (Jason for Lucia, Lucia for Jason). The flags (slots 3-5):
//!   `PALMLINE_TRAINER_PROBE_SWAP_BOOLS=abc` (three `0`/`1`), all 0 by default.
//!   The camera (`super::camera`, lines `cam <when>: <fields>`): read every
//!   0.25 s for 3 s before the change is asked and while the ped is made,
//!   each tick for the first 8 ticks after the change, every 0.25 s to 10 s
//!   after it, then once a second to the end of the hold; after the change
//!   back each tick for 8 ticks, then every 0.25 s to 3 s; the swap's own
//!   ped's place with it (`old`, `oldpos`). After each change that took,
//!   the gameplay director's reset (`super::body`), with the reading right
//!   before and after the call; `PALMLINE_TRAINER_PROBE_SWAP_CAMRESET=0`
//!   leaves it out. p24 also says the camera's code checks and one reading.
//!
//! For runs that test the keyboard's driving (reads only):
//!
//! - p26 `drive`: every [`DRIVE_EVERY`] for `PALMLINE_TRAINER_PROBE_DRIVE_S`
//!   seconds (1 to 600, else 60) one line: the player's speed
//!   (`GET_ENTITY_SPEED`), place, the seat the input layer reads
//!   (`palmline_hle::vehicle::seat`), the camera director shown, what
//!   the keyboard pressed on the pad (gas RT, brake LT, the left stick's
//!   y, the handbrake A), and in a vehicle what the title makes of it: its
//!   gas, brake and handbrake inputs (`GET_CONTROL_NORMAL`, 0 where a
//!   script disabled one) and whether the vehicle's handbrake is on
//!   (`IS_VEHICLE_HANDBRAKE_ON`, also set by a script). Keys held by the
//!   input script (`PALMLINE_INPUT_SCRIPT`'s `key` steps) or by hand show
//!   in the speed. A car that stands while the keys give gas and no A, and
//!   the title's gas input reads 0 or its handbrake reads on, is held by
//!   the title, not by the keys.

mod gps;

use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_game::models::{CHEAT_VEHICLES, model_hash};
use palmline_modhost::command;

use palmline_game::trainer::{Feature, Piece};

use super::Game;
use super::body::{self, Ask};
use super::clothes::Worn;
use super::jobs::{self, Job, LookProbe};

/// The wait before the first step and between two steps.
pub(crate) const GAP: Duration = Duration::from_secs(5);
/// How long the waypoint step waits for a map marker.
pub(crate) const MARKER_WAIT: Duration = Duration::from_secs(40);
/// How long the seat step gives the player to get into or out of a vehicle.
pub(crate) const SEAT_WAIT: Duration = Duration::from_secs(10);
/// How long the each step leaves a piece off, then on.
const EACH_OFF: Duration = Duration::from_secs(4);
const EACH_ON: Duration = Duration::from_millis(1500);
/// The wait between two pieces of the strip step.
const STRIP_GAP: Duration = Duration::from_secs(2);
/// Ticks the stream step polls for.
const POLLS: u32 = 300;
/// How far the god-mode step drops the player.
const DROP: f32 = 10.0;
/// How long the look step waits for the look before its reading, then
/// keeps it before the undo.
const LOOK_SHOW: Duration = Duration::from_secs(10);
const LOOK_KEEP: Duration = Duration::from_secs(15);
/// How long the swap step reads the body it changed to, once a second.
/// The wait before the first step once a player is there:
/// `PALMLINE_TRAINER_PROBE_WAIT_S` (seconds, up to 600; the player can be
/// there while the world still loads), else [`GAP`].
fn first_wait() -> Duration {
    std::env::var("PALMLINE_TRAINER_PROBE_WAIT_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(GAP, |s| Duration::from_secs(s.min(600)))
}

/// How long p25 keeps the swapped body, in seconds: `PALMLINE_TRAINER_PROBE_SWAP_SHOW` (1 to 120),
/// else 10.
fn swap_show() -> u32 {
    std::env::var("PALMLINE_TRAINER_PROBE_SWAP_SHOW").ok().and_then(|v| v.trim().parse().ok()).map_or(10, |n: u32| n.clamp(1, 120))
}

/// A step of the probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    Models,
    Stream,
    Heading,
    Wanted,
    Spawn,
    Create,
    Seat,
    Waypoint,
    Ground,
    God,
    Heal,
    GodMode,
    SeatSpawn,
    Clothes,
    MenuSpawn,
    Redress,
    Catalog,
    Gps,
    Strip,
    Each,
    LookModels,
    LookTables,
    LookIds,
    Look,
    SwapRead,
    Swap,
    Drive,
}

impl Step {
    pub(crate) const ALL: [Step; 27] = [
        Step::Models,
        Step::Stream,
        Step::Heading,
        Step::Wanted,
        Step::Spawn,
        Step::Create,
        Step::Seat,
        Step::Waypoint,
        Step::Ground,
        Step::God,
        Step::Heal,
        Step::GodMode,
        Step::SeatSpawn,
        Step::Clothes,
        Step::MenuSpawn,
        Step::Redress,
        Step::Catalog,
        Step::Gps,
        Step::Strip,
        Step::Each,
        Step::LookModels,
        Step::LookTables,
        Step::LookIds,
        Step::Look,
        Step::SwapRead,
        Step::Swap,
        Step::Drive,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Step::Models => "models",
            Step::Stream => "stream",
            Step::Heading => "heading",
            Step::Wanted => "wanted",
            Step::Spawn => "spawn",
            Step::Create => "create",
            Step::Seat => "seat",
            Step::Waypoint => "waypoint",
            Step::Ground => "ground",
            Step::God => "god",
            Step::Heal => "heal",
            Step::GodMode => "godmode",
            Step::SeatSpawn => "seatspawn",
            Step::Clothes => "clothes",
            Step::MenuSpawn => "menuspawn",
            Step::Redress => "redress",
            Step::Catalog => "catalog",
            Step::Gps => "gps",
            Step::Strip => "strip",
            Step::Each => "each",
            Step::LookModels => "lookmodels",
            Step::LookTables => "looktables",
            Step::LookIds => "lookids",
            Step::Look => "look",
            Step::SwapRead => "swapread",
            Step::Swap => "swap",
            Step::Drive => "drive",
        }
    }

    pub(crate) fn number(self) -> usize {
        Step::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    /// `p3 wanted`, as the log names it.
    pub(crate) fn label(self) -> String {
        format!("p{} {}", self.number(), self.name())
    }

    fn from_token(t: &str) -> Option<Step> {
        let n = t.strip_prefix('p').unwrap_or(t);
        n.parse::<usize>().ok().and_then(|n| Step::ALL.get(n).copied()).or_else(|| Step::ALL.into_iter().find(|s| s.name() == t))
    }
}

/// The steps `value` names: `safe` (p0-p3), `cheats` (p10-p13), `lookread` (p20-p22), `all`, or a list of `p<n>`,
/// `<n>`, names and ranges (`p0-p3`), split by commas, spaces or `+`; in
/// the plan's order, each once.
pub(crate) fn parse_steps(value: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for token in value.split([',', ' ', '+', ';']).map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty()) {
        match token.as_str() {
            "safe" => out.extend(&Step::ALL[..4]),
            "cheats" => out.extend(&Step::ALL[10..14]),
            "lookread" => out.extend(&Step::ALL[20..23]),
            "all" => out.extend(Step::ALL),
            _ => {
                let range = token.split_once('-').map(|(a, b)| (Step::from_token(a), Step::from_token(b)));
                match range {
                    Some((Some(a), Some(b))) if a <= b => out.extend(&Step::ALL[a.number()..=b.number()]),
                    None if Step::from_token(&token).is_some() => out.extend(Step::from_token(&token)),
                    _ => {
                        return Err(format!(
                            "{token:?} is no step: use safe, cheats, lookread, all, or p0-p{} / {}",
                            Step::ALL.len() - 1,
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

/// What a phase of a step asks next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    /// The step's next phase after this long (zero: the next tick).
    Wait(Duration),
    /// The same phase again at the next tick.
    Again,
    /// The step is over.
    Done,
}

/// What steps keep between their phases.
#[derive(Debug, Default)]
struct Memory {
    heading: f32,
    polls: u32,
    loaded: [Option<u64>; 2],
    vehicle: Option<[u64; 2]>,
    getters: Vec<(u64, [u64; 2])>,
    health: i32,
    /// The piece the clothes step takes off and puts back.
    piece: Option<Piece>,
    /// The clothes step's first reading.
    first_worn: Option<Worn>,
    /// What the GPS step keeps.
    gps: Option<gps::State>,
    /// The strip step's pieces, and how many it asked off so far.
    strip: Vec<Piece>,
    strip_at: usize,
    /// What the swap step keeps.
    swap_run: Option<SwapRun>,
}

/// The probe's state.
pub(crate) struct Probe {
    steps: Vec<Step>,
    at: usize,
    phase: u32,
    /// The next phase runs at this time; `None` before a player was seen.
    next: Option<Instant>,
    memory: Memory,
    waiting_said: bool,
    over: bool,
}

/// The calls of one tick, each said before it is made and with what it gave.
struct Say<'a> {
    game: &'a mut dyn Game,
    say: &'a mut dyn FnMut(String),
    step: Step,
    /// The tick's time.
    now: Instant,
}

fn hex(slots: &[u64]) -> String {
    slots.iter().map(|s| format!("{s:#x}")).collect::<Vec<_>>().join(", ")
}

fn floats(slots: &[u64]) -> String {
    slots
        .iter()
        .map(|&s| format!("({:.3}, {:.3})", f32::from_bits(s as u32), f32::from_bits((s >> 32) as u32)))
        .collect::<Vec<_>>()
        .join(" ")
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

    /// A call, said before and after.
    fn call(&mut self, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
        let name = name_of(hash);
        self.line(format!("call {name} ({hash:#018x}) with [{}]", hex(args)));
        let r = self.game.call(hash, args, n);
        match &r {
            Some(r) => self.line(format!("{name} gave [{}]", hex(&r[..n]))),
            None => self.line(format!("{name} is not checked in this build: not called")),
        }
        r
    }

    /// A call said once before, not after (polls).
    fn quiet(&mut self, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
        self.game.call(hash, args, n)
    }

    fn coords(&mut self, ped: [u64; 2]) -> Option<[f32; 3]> {
        let r = self.call(c::GET_ENTITY_COORDS, &[ped[0], ped[1], 0], 2)?;
        let p = command::vec3(&r[..2]);
        self.line(format!("the player is at {:.2}, {:.2}, {:.2}", p[0], p[1], p[2]));
        Some(p)
    }

    fn vehicle_global(&mut self, when: &str) {
        match self.game.player_vehicle() {
            Some(v) => self.line(format!("player's vehicle global {when}: {v:#x}")),
            None => self.line(format!("player's vehicle global {when}: not known for this build")),
        }
    }
}

impl Probe {
    /// The probe over `steps`, run in the plan's order, each once.
    pub(crate) fn new(mut steps: Vec<Step>) -> Probe {
        steps.sort();
        steps.dedup();
        Probe { steps, at: 0, phase: 0, next: None, memory: Memory::default(), waiting_said: false, over: false }
    }

    /// Whether every step ran.
    #[cfg(test)]
    pub(crate) fn over(&self) -> bool {
        self.over
    }

    /// Once per in-game tick, on the title's update thread.
    pub(crate) fn tick(&mut self, game: &mut dyn Game, now: Instant, say: &mut dyn FnMut(String)) {
        if self.over {
            return;
        }
        if self.next.is_some_and(|t| now < t) {
            return;
        }
        let ped = game.call(c::PLAYER_PED_ID, &[], 2).map(|r| [r[0], r[1]]).filter(|p| *p != [0, 0]);
        let Some(ped) = ped else {
            if !self.waiting_said {
                say("waiting for a player in the game".to_owned());
                self.waiting_said = true;
            }
            return;
        };
        self.waiting_said = false;
        let Some(&step) = self.steps.get(self.at) else {
            self.over = true;
            return;
        };
        if self.next.is_none() {
            let first = first_wait();
            say(format!("a player is there (ped {:#x}:{:#x}); {} in {} s", ped[0], ped[1], step.label(), first.as_secs()));
            self.next = Some(now + first);
            return;
        }
        let mut s = Say { game, say, step, now };
        if self.phase == 0 && self.memory.polls == 0 {
            s.line("begins");
        }
        let flow = run(step, self.phase, ped, &mut self.memory, &mut s);
        match flow {
            Flow::Again => self.next = Some(now),
            Flow::Wait(d) => {
                self.phase += 1;
                self.memory.polls = 0;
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
                    None => {
                        (s.say)("every step ran; the probe is over".to_owned());
                        self.over = true;
                    }
                }
            }
        }
    }
}

fn run(step: Step, phase: u32, ped: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    match step {
        Step::Models => models(s),
        Step::Stream => stream(phase, m, s),
        Step::Heading => heading(phase, ped, m, s),
        Step::Wanted => wanted(phase, ped, s),
        Step::Spawn => spawn(phase, s),
        Step::Create => create(phase, ped, s),
        Step::Seat => seat(phase, ped, m, s),
        Step::Waypoint => waypoint(phase, m, s),
        Step::Ground => ground(ped, s),
        Step::God => god(phase, ped, m, s),
        Step::Heal => heal(phase, ped, s),
        Step::GodMode => god_mode(phase, ped, s),
        Step::SeatSpawn => seat_spawn(phase, s),
        Step::Clothes => clothes(phase, m, s),
        Step::MenuSpawn => menu_spawn(phase, s),
        Step::Redress => redress(phase, s),
        Step::Catalog => catalog(phase, s),
        Step::Gps => gps::step(ped, m, s),
        Step::Strip => strip(phase, m, s),
        Step::Each => each(phase, m, s),
        Step::LookModels | Step::LookTables | Step::LookIds => look_read(step, phase, s),
        Step::Look => look(phase, m, s),
        Step::SwapRead => swap_read(s),
        Step::Swap => swap(phase, m, s),
        Step::Drive => drive(phase, ped, s),
    }
}

/// How often p26 reads the player's speed.
const DRIVE_EVERY: Duration = Duration::from_millis(500);

/// How long p26 reads, in seconds: `PALMLINE_TRAINER_PROBE_DRIVE_S` (1 to 600), else 60.
fn drive_seconds() -> u32 {
    std::env::var("PALMLINE_TRAINER_PROBE_DRIVE_S").ok().and_then(|v| v.trim().parse().ok()).map_or(60, |n: u32| n.clamp(1, 600))
}

/// p26: the player's speed, place and seat, a line every [`DRIVE_EVERY`].
fn drive(phase: u32, ped: [u64; 2], s: &mut Say) -> Flow {
    let reads = drive_seconds() * 1000 / DRIVE_EVERY.as_millis() as u32;
    let speed = s.quiet(c::GET_ENTITY_SPEED, &[ped[0], ped[1]], 1).map(|r| f32::from_bits(r[0] as u32));
    let at = s.quiet(c::GET_ENTITY_COORDS, &[ped[0], ped[1], 0], 2).map(|r| command::vec3(&r[..2]));
    let seat = palmline_hle::vehicle::seat();
    let camera = palmline_hle::vehicle::camera_director();
    let (rt, lt, ly) = palmline_hle::modules::gameinput::keyboard_pad();
    let a = if palmline_hle::modules::gameinput::keyboard_pad_a() { "down" } else { "up" };
    let held = vehicle_hold(s, ped);
    let speed = speed.map_or_else(|| "not checked".to_owned(), |v| format!("{v:.2} m/s"));
    let at = at.map_or_else(|| "not checked".to_owned(), |p| format!("{:.1}, {:.1}, {:.1}", p[0], p[1], p[2]));
    s.line(format!(
        "read {}/{reads}: speed {speed}, at {at}, seat {seat:?}, camera {camera}, keys on the pad: RT {rt:.1} LT {lt:.1} left y {ly:.1} A {a}; {held}",
        phase + 1
    ));
    if phase + 1 >= reads { Flow::Done } else { Flow::Wait(DRIVE_EVERY) }
}

/// The title's inputs p26 reads for the player's controls: gas, brake, handbrake.
const DRIVE_INPUTS: [(&str, u32); 3] = [
    ("gas", palmline_hle::inputrules::joaat("INPUT_VEH_ACCELERATE")),
    ("brake", palmline_hle::inputrules::joaat("INPUT_VEH_BRAKE")),
    ("handbrake", palmline_hle::inputrules::joaat("INPUT_VEH_HANDBRAKE")),
];

/// p26 in a vehicle: what the title makes of the input (its gas, brake and
/// handbrake inputs) and whether the vehicle's handbrake is on; reads only.
fn vehicle_hold(s: &mut Say, ped: [u64; 2]) -> String {
    let vehicle = s.quiet(c::GET_VEHICLE_PED_IS_USING, &[ped[0], ped[1], 0], 2).map(|r| [r[0], r[1]]);
    let Some(v) = vehicle.filter(|v| *v != [0, 0]) else {
        return "no vehicle".to_owned();
    };
    let handbrake = match s.quiet(c::IS_VEHICLE_HANDBRAKE_ON, &[v[0], v[1]], 1) {
        Some(r) if r[0] & 0xFF != 0 => "on",
        Some(_) => "off",
        None => "not checked",
    };
    let inputs: Vec<String> = DRIVE_INPUTS
        .iter()
        .map(|&(name, input)| match s.quiet(c::GET_CONTROL_NORMAL, &[0, u64::from(input)], 1) {
            Some(r) => format!("{name} {:.2}", f32::from_bits(r[0] as u32)),
            None => format!("{name} not checked"),
        })
        .collect();
    format!("the title's inputs: {}; the vehicle's handbrake {handbrake}", inputs.join(", "))
}

/// p24: what the swap needs checked and reads, nothing changed.
fn swap_read(s: &mut Say) -> Flow {
    let runs = s.game.runs(Feature::BodySwap);
    let checked = s.game.has_command(c::CHANGE_PLAYER_PED);
    s.line(format!(
        "CHANGE_PLAYER_PED ({:#018x}): handler bytes and movabs {}; the true swap {} in this session",
        c::CHANGE_PLAYER_PED,
        if checked { "checked" } else { "NOT as expected (not called)" },
        if runs { "runs" } else { "does NOT run" }
    ));
    let names = palmline_game::title_code::BODY.iter().chain(palmline_game::title_code::BODY_READS).chain(palmline_game::title_code::PED_QUEUE);
    let (ok, bad): (Vec<&str>, Vec<&str>) = names.copied().partition(|n| s.game.code_checked(n));
    s.line(format!("title code checked: {}; not: {}", ok.join(", "), if bad.is_empty() { "none".to_owned() } else { bad.join(", ") }));
    for (hash, name) in [(c::RESET_ENTITY_ALPHA, "RESET_ENTITY_ALPHA"), (c::DELETE_ENTITY, "DELETE_ENTITY")] {
        let ok = s.game.has_command(hash);
        s.line(format!("{name}: {}", if ok { "checked" } else { "NOT checked" }));
    }
    let r = s.game.body_reading();
    s.line(format!("read: {}", r.line()));
    let st = s.game.swap_state();
    s.line(format!("the swap: busy {}, own model {:x?}, made ped played {:?}", st.busy, st.own, st.now));
    let mut names: Vec<&str> = palmline_game::title_code::CAMERA.iter().chain(palmline_game::title_code::CAMERA_READS).copied().collect();
    names.sort_unstable();
    names.dedup();
    let (ok, bad): (Vec<&str>, Vec<&str>) = names.into_iter().partition(|n| s.game.code_checked(n));
    let reset = palmline_game::title_code::CAMERA.iter().all(|n| ok.contains(n));
    s.line(format!(
        "camera code checked: {}; not: {}; the gameplay director's reset after a change {}",
        ok.join(", "),
        if bad.is_empty() { "none".to_owned() } else { bad.join(", ") },
        if reset { "can be called" } else { "is NOT called" }
    ));
    camera_line(s, "now", None);
    Flow::Done
}

/// The swap step's target model: `PALMLINE_TRAINER_PROBE_SWAP` (a model's
/// name, a hex hash, or `same`); else the other player's model.
fn swap_target(own: Option<u64>) -> Option<(u64, String)> {
    let lucia = model_hash("player_story000_00");
    let jason = model_hash("player_story000_01");
    let wanted = std::env::var("PALMLINE_TRAINER_PROBE_SWAP").unwrap_or_default().trim().to_owned();
    if wanted.is_empty() {
        let to = if own == Some(lucia) { jason } else { lucia };
        return Some((to, format!("{to:#018x} (the other player's, by default)")));
    }
    if wanted.eq_ignore_ascii_case("same") {
        return own.map(|m| (m, format!("{m:#018x} (the player's own, PALMLINE_TRAINER_PROBE_SWAP=same)")));
    }
    let hex = wanted.trim_start_matches("0x");
    if wanted.starts_with("0x") || (hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())) {
        return u64::from_str_radix(hex, 16).ok().map(|m| (m, format!("{m:#018x} (PALMLINE_TRAINER_PROBE_SWAP)")));
    }
    let m = model_hash(&wanted);
    Some((m, format!("{wanted} {m:#018x} (PALMLINE_TRAINER_PROBE_SWAP)")))
}

/// How p25 reads the camera (`super::camera`): every [`CAM_EVERY`] for
/// [`CAM_BEFORE`] before the change is asked and while the ped is made,
/// each tick for the first [`CAM_FRAMES`] ticks after each change, every
/// [`CAM_EVERY`] up to [`CAM_FINE`] after it, then once a second to the end
/// of the hold; after the change back up to [`CAM_AFTER_BACK`].
const CAM_EVERY: Duration = Duration::from_millis(250);
const CAM_BEFORE: Duration = Duration::from_secs(3);
const CAM_FINE: Duration = Duration::from_secs(10);
const CAM_FRAMES: u32 = 8;
const CAM_AFTER_BACK: Duration = Duration::from_secs(3);

/// Whether p25's changes reset the gameplay director:
/// `PALMLINE_TRAINER_PROBE_SWAP_CAMRESET=0` turns it off; on otherwise.
fn camera_reset_wanted() -> bool {
    std::env::var("PALMLINE_TRAINER_PROBE_SWAP_CAMRESET").map_or(true, |v| v.trim() != "0")
}

/// Where p25 is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwapStage {
    /// The camera read before the change is asked.
    Before,
    /// The ped for the change being made.
    Making,
    /// The changed body held.
    Shown,
    /// The way back being made.
    Back,
    /// The camera read after the change back.
    BackShown,
}

/// What p25 keeps between its ticks.
#[derive(Clone, Copy, Debug)]
struct SwapRun {
    stage: SwapStage,
    model: u64,
    flags: body::Flags,
    reset: bool,
    first: body::Reading,
    /// When the stage began, the next camera and body readings, and the
    /// ticks since the stage began.
    since: Instant,
    next_camera: Instant,
    next_body: Instant,
    ticks: u32,
}

impl SwapRun {
    fn stage(&mut self, stage: SwapStage, now: Instant) {
        *self = SwapRun { stage, since: now, next_camera: now, next_body: now + Duration::from_secs(1), ticks: 0, ..*self };
    }

    /// The camera said when its next reading is due, the one after `step` later.
    fn camera_every(&mut self, s: &mut Say, old: Option<usize>, when: &str, step: Duration) {
        if s.now >= self.next_camera {
            camera_line(s, when, old);
            self.next_camera = s.now + step;
        }
    }
}

/// The trainer's game as the camera reading's memory.
struct GameMemory<'a>(&'a mut dyn Game);

impl super::camera::Memory for GameMemory<'_> {
    fn checked(&mut self, name: &str) -> bool {
        self.0.code_checked(name)
    }
    fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool {
        self.0.peek(address, buf)
    }
}

/// The camera read and said: `cam <when>: <fields>`; `old`: a ped whose place is read too.
fn camera_line(s: &mut Say, when: &str, old: Option<usize>) {
    let Some((base, _)) = s.game.image() else {
        s.line(format!("cam {when}: not read (no image)"));
        return;
    };
    let r = super::camera::read(&mut GameMemory(&mut *s.game), base, old);
    s.line(format!("cam {when}: {}", r.line()));
}

/// p25: the player into a new ped of the target model, the camera read
/// before and after, back.
fn swap(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    if phase > 0 {
        return swap_run(m, s);
    }
    if !needs(s, Feature::BodySwap) {
        return Flow::Done;
    }
    let first = s.game.body_reading();
    s.line(format!("before: {}", first.line()));
    let Some((model, what)) = swap_target(first.model) else {
        s.line("no target: the player's model is not read".to_owned());
        return Flow::Done;
    };
    let flags = match std::env::var("PALMLINE_TRAINER_PROBE_SWAP_BOOLS") {
        Ok(v) => match body::parse_flags(&v) {
            Some(f) => f,
            None => {
                s.line(format!("PALMLINE_TRAINER_PROBE_SWAP_BOOLS={v:?} is not three 0/1 digits: the step ends"));
                return Flow::Done;
            }
        },
        Err(_) => body::FLAGS,
    };
    let reset = camera_reset_wanted();
    s.line(format!(
        "the player into a new ped of {what}, flags {flags:?} (slots 3, 4, 5), the gameplay director's reset after each change {} (PALMLINE_TRAINER_PROBE_SWAP_CAMRESET); the camera read for {} s first; the body held {} s, then back",
        if reset { "on" } else { "OFF" },
        CAM_BEFORE.as_secs(),
        swap_show()
    ));
    let now = s.now;
    let mut run = SwapRun { stage: SwapStage::Before, model, flags, reset, first, since: now, next_camera: now, next_body: now, ticks: 0 };
    run.camera_every(s, None, &format!("-{:.2} s", CAM_BEFORE.as_secs_f32()), CAM_EVERY);
    m.swap_run = Some(run);
    Flow::Wait(Duration::ZERO)
}

/// p25 after its start, once a tick.
fn swap_run(m: &mut Memory, s: &mut Say) -> Flow {
    let Some(run) = m.swap_run.as_mut() else { return Flow::Done };
    let label = Some(s.step.label());
    let now = s.now;
    let t = now.saturating_duration_since(run.since);
    let st = s.game.swap_state();
    // The former ped is deleted by the swap now: no old place to read.
    let old = None;
    run.ticks += 1;
    match run.stage {
        SwapStage::Before => {
            run.camera_every(s, old, &format!("-{:.2} s", CAM_BEFORE.saturating_sub(t).as_secs_f32()), CAM_EVERY);
            if t >= CAM_BEFORE {
                if let Err(why) = s.game.swap(Ask::To(run.model), run.flags, run.reset, label) {
                    s.line(format!("the swap did not start: {why}"));
                    return Flow::Done;
                }
                run.stage(SwapStage::Making, now);
            }
        }
        SwapStage::Making | SwapStage::Back if st.busy => {
            run.camera_every(s, old, &format!("while the ped is made, {:.2} s", t.as_secs_f32()), CAM_EVERY);
        }
        SwapStage::Making => {
            if st.now.is_none() {
                s.line("the player's ped was not changed: the step ends (the lines above say why)".to_owned());
                return Flow::Done;
            }
            s.line(format!("changed: own model {:x?}, the player is {:?}; time for pictures", st.own, st.now));
            run.stage(SwapStage::Shown, now);
            camera_line(s, "frame 0", old);
        }
        SwapStage::Shown => {
            if run.ticks <= CAM_FRAMES {
                camera_line(s, &format!("frame {} ({:.2} s)", run.ticks, t.as_secs_f32()), old);
            } else {
                let step = if t < CAM_FINE { CAM_EVERY } else { Duration::from_secs(1) };
                run.camera_every(s, old, &format!("+{:.2} s", t.as_secs_f32()), step);
            }
            if now >= run.next_body {
                let r = s.game.body_reading();
                s.line(format!("{} s: {}", t.as_secs(), r.line()));
                run.next_body = now + Duration::from_secs(1);
            }
            if t >= Duration::from_secs(swap_show().into()) {
                s.line("back to the own model, the same way".to_owned());
                if let Err(why) = s.game.swap(Ask::Back, run.flags, run.reset, label) {
                    s.line(format!("the way back did not start: {why} (the body row's undo can be tried)"));
                    return Flow::Done;
                }
                run.stage(SwapStage::Back, now);
            }
        }
        SwapStage::Back => {
            run.stage(SwapStage::BackShown, now);
            camera_line(s, "back, frame 0", old);
        }
        SwapStage::BackShown => {
            if run.ticks <= CAM_FRAMES {
                camera_line(s, &format!("back, frame {} ({:.2} s)", run.ticks, t.as_secs_f32()), old);
            } else {
                run.camera_every(s, old, &format!("back +{:.2} s", t.as_secs_f32()), CAM_EVERY);
            }
            if t >= CAM_AFTER_BACK {
                let r = s.game.body_reading();
                s.line(format!("after: {}", r.line()));
                let first = run.first;
                s.line(match (first.player, first.model) {
                    (Some(p), Some(model)) if r.player == Some(p) && r.model == Some(model) => "the player is the own ped again, as before".to_owned(),
                    (_, Some(model)) if r.model == Some(model) => "the player has the own model again, in a new ped (the swap deletes the former one)".to_owned(),
                    _ => format!("NOT as before: first {}", first.line()),
                });
                return Flow::Done;
            }
        }
    }
    Flow::Again
}

/// p20-p22: the look probe's reads, a job each (the title's functions run
/// on its task queue); the ids' step reads them again after their streaming.
fn look_read(step: Step, phase: u32, s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::ModelSwap) {
                return Flow::Done;
            }
            let what = match step {
                Step::LookModels => LookProbe::Models,
                Step::LookTables => LookProbe::Tables,
                _ => LookProbe::Ids { stream: true },
            };
            job(s, Job::LookProbe(what));
            Flow::Wait(Duration::from_secs(if step == Step::LookIds { 6 } else { 2 }))
        }
        1 if step == Step::LookIds => {
            job(s, Job::LookProbe(LookProbe::Ids { stream: false }));
            Flow::Wait(Duration::from_secs(2))
        }
        _ => Flow::Done,
    }
}

/// The look the look step puts on: its model (`PALMLINE_TRAINER_PROBE_LOOK`,
/// `mandy` or `monalisa`; Mandy by default) and outfit
/// (`PALMLINE_TRAINER_PROBE_LOOK_OUTFIT`, hex; the first in use by default).
fn look_wanted() -> (palmline_game::trainer::Look, Option<u32>) {
    use palmline_game::trainer::Look;
    let who = std::env::var("PALMLINE_TRAINER_PROBE_LOOK").unwrap_or_default().trim().to_ascii_lowercase();
    let look = if who == "monalisa" { Look::MonaLisa } else { Look::Mandy };
    let outfit = std::env::var("PALMLINE_TRAINER_PROBE_LOOK_OUTFIT")
        .ok()
        .and_then(|h| u32::from_str_radix(h.trim().trim_start_matches("0x"), 16).ok());
    (look, outfit)
}

/// p23: the look on (L3) and undone (L4), with readings around both.
fn look(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::ModelSwap) {
                return Flow::Done;
            }
            job(s, Job::ReadWorn);
            job(s, Job::DescribeWorn);
            s.line("the look goes on in 3 s (what she wears is read first)".to_owned());
            Flow::Wait(Duration::from_secs(3))
        }
        1 => {
            m.first_worn = s.game.worn();
            let (look, outfit) = look_wanted();
            let model = model_hash(look.model());
            s.line(format!(
                "{} ({model:#018x}) on Lucia as its row asks, outfit {}; read in {} s",
                look.model(),
                outfit.map_or("the first in use".to_owned(), |o| format!("{o:08x}")),
                LOOK_SHOW.as_secs()
            ));
            job(s, Job::Look { model, outfit });
            Flow::Wait(LOOK_SHOW)
        }
        2 => {
            job(s, Job::ReadWorn);
            job(s, Job::DescribeWorn);
            s.line(format!("the look should be on now: time for pictures; undone in {} s", LOOK_KEEP.as_secs()));
            Flow::Wait(LOOK_KEEP)
        }
        3 => {
            job(s, Job::LookUndo);
            Flow::Wait(Duration::from_secs(6))
        }
        4 => {
            job(s, Job::ReadWorn);
            Flow::Wait(Duration::from_secs(2))
        }
        _ => {
            let now = s.game.worn();
            s.line(match (now, m.first_worn.as_ref()) {
                (Some(now), Some(first)) if now.pieces().len() == first.pieces().len() && first.pieces().iter().all(|&p| now.has(p)) => {
                    "the player wears what she wore before the look".to_owned()
                }
                (Some(now), Some(first)) => format!("NOT as before: first {}, now {}", first.listing(), now.listing()),
                _ => "what the player wears cannot be read now".to_owned(),
            });
            Flow::Done
        }
    }
}

/// p19: each named item off for a moment and back on.
fn each(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::ClothesPiece) {
                return Flow::Done;
            }
            if palmline_hle::settings::no_nudity_on() {
                s.line("skipped: no nudity is on".to_owned());
                return Flow::Done;
            }
            job(s, Job::ReadWorn);
            Flow::Wait(Duration::from_secs(2))
        }
        1 => {
            let named: Vec<u32> = std::env::var("PALMLINE_TRAINER_PROBE_ITEMS")
                .unwrap_or_default()
                .split(',')
                .filter_map(|h| u32::from_str_radix(h.trim().trim_start_matches("0x"), 16).ok())
                .collect();
            let Some(w) = s.game.worn() else {
                s.line("no reading of what the player wears: the step ends");
                return Flow::Done;
            };
            let items = if named.is_empty() { w.items.clone() } else { named };
            m.strip = items.into_iter().map(|hash| Piece { hash, outfit: false }).collect();
            m.strip_at = 0;
            s.line(format!("{} items, each off for {} ms and on for {} ms", m.strip.len(), EACH_OFF.as_millis(), EACH_ON.as_millis()));
            Flow::Wait(Duration::ZERO)
        }
        p => {
            let Some(&piece) = m.strip.get(m.strip_at) else {
                job(s, Job::ReadWorn);
                return Flow::Done;
            };
            job(s, Job::Piece(piece));
            if p % 2 == 0 {
                s.line(format!("OFF {}", piece.id()));
                Flow::Wait(EACH_OFF)
            } else {
                s.line(format!("ON {}", piece.id()));
                m.strip_at += 1;
                Flow::Wait(EACH_ON)
            }
        }
    }
}

/// p18: every piece off on its own, each followed by a reading; then all back on.
fn strip(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::ClothesPiece) {
                return Flow::Done;
            }
            if palmline_hle::settings::no_nudity_on() {
                s.line("skipped: no nudity is on".to_owned());
                return Flow::Done;
            }
            job(s, Job::ReadWorn);
            job(s, Job::DescribeWorn);
            Flow::Wait(Duration::from_secs(2))
        }
        1 => {
            let Some(w) = s.game.worn() else {
                s.line("no reading of what the player wears: the step ends");
                return Flow::Done;
            };
            m.strip = w.pieces();
            m.strip_at = 0;
            s.line(format!("{} pieces taken off one at a time, {} s apart, each followed by a reading", m.strip.len(), STRIP_GAP.as_secs()));
            Flow::Wait(Duration::ZERO)
        }
        _ => {
            job(s, Job::ReadWorn);
            if let Some(&piece) = m.strip.get(m.strip_at) {
                m.strip_at += 1;
                s.line(format!("{} of {}: {} taken off", m.strip_at, m.strip.len(), piece.id()));
                job(s, Job::Piece(piece));
                return Flow::Wait(STRIP_GAP);
            }
            if m.strip_at == m.strip.len() {
                m.strip_at += 1;
                s.line("every piece asked off; the records left follow; then clothes on".to_owned());
                job(s, Job::DescribeWorn);
                job(s, Job::ClothesOn);
                return Flow::Wait(Duration::from_secs(6));
            }
            Flow::Done
        }
    }
}

/// How many of the vehicle list's entries the catalog step logs.
const CATALOG_SHOWN: usize = 15;

/// p16: the vehicle page's list read as the F2 menu's opening reads it;
/// its count and first entries said; its first vehicle spawned as its row
/// asks; 12 s later the vehicle the factory gave.
fn catalog(phase: u32, s: &mut Say) -> Flow {
    use super::catalog::List;
    match phase {
        0 => {
            if !needs(s, Feature::Spawn) {
                return Flow::Done;
            }
            let how = if s.game.runs(Feature::VehicleCatalog) {
                "the game's own list, by a job on its task queue"
            } else {
                "VehicleCatalog does not run: the cheat vehicles the game knows now, at the next tick"
            };
            s.line(format!("the vehicle list asked for as F2's opening asks ({how}); read in 4 s"));
            s.game.ask_for_vehicles();
            Flow::Wait(Duration::from_secs(4))
        }
        1 => {
            let Some(list) = s.game.vehicles() else {
                s.line("no vehicle list was read (the job's lines say why): the step ends");
                return Flow::Done;
            };
            let first = match &list {
                List::Game(entries) => {
                    s.line(format!("the game's own list: {} vehicles; the first {}:", entries.len(), entries.len().min(CATALOG_SHOWN)));
                    for (i, e) in entries.iter().take(CATALOG_SHOWN).enumerate() {
                        s.line(format!(
                            "  {:2}. {:#018x} {:?} make {:?} class {} {:?}",
                            i + 1,
                            e.hash,
                            e.name.as_deref().unwrap_or("(no name)"),
                            e.make.as_deref().unwrap_or("-"),
                            e.class,
                            e.class_label()
                        ));
                    }
                    entries.first().map(|e| e.spawn())
                }
                List::Known(known) => {
                    s.line(format!("the fallback list, the cheat vehicles the game knows now: {}", known.len()));
                    for v in known.iter().take(CATALOG_SHOWN) {
                        s.line(format!("  {:#018x} {}", v.hash, v.id()));
                    }
                    known.first().copied()
                }
            };
            let Some(v) = first else {
                s.line("the list is empty: nothing to spawn");
                return Flow::Done;
            };
            let id = palmline_game::trainer::Action::Spawn(v).id();
            let before = s.game.last_vehicle();
            s.line(format!("its first vehicle asked for as its row asks ({id}); the trainer's last vehicle before: {before:?}"));
            if let Err(e) = super::queue_action(&id) {
                s.line(format!("not queued: {e}"));
                return Flow::Done;
            }
            Flow::Wait(Duration::from_secs(12))
        }
        _ => {
            let now = s.game.last_vehicle();
            s.line(match now {
                Some(v) => format!("the trainer's last vehicle now: {v:#x} (the spawn's own lines say whether it is the first of the list)"),
                None => "the trainer has no vehicle: the spawn's lines say why".to_owned(),
            });
            Flow::Done
        }
    }
}

/// p15: everything off and on again as the menu's rows ask for it.
fn redress(phase: u32, s: &mut Say) -> Flow {
    let ask = |s: &mut Say, id: &str| {
        if let Err(e) = super::queue_action(id) {
            s.line(format!("{id} not queued: {e}"));
        }
    };
    match phase {
        0 => {
            if palmline_hle::settings::no_nudity_on() {
                s.line("skipped: no nudity is on".to_owned());
                return Flow::Done;
            }
            job(s, Job::ReadWorn);
            s.line("clothes off in 20 s (a picture of the player dressed first), on 12 s after".to_owned());
            Flow::Wait(Duration::from_secs(20))
        }
        1 => {
            s.line("clothes off as the menu asks".to_owned());
            ask(s, "clothes_off");
            Flow::Wait(Duration::from_secs(12))
        }
        2 => {
            ask(s, "clothes_on");
            s.line("clothes on asked; what the player wears is read in 12 s (refused pieces are tried again meanwhile)".to_owned());
            Flow::Wait(Duration::from_secs(12))
        }
        _ => {
            job(s, Job::ReadWorn);
            Flow::Done
        }
    }
}

/// p14: an annihilator as the F2 menu asks for it.
fn menu_spawn(phase: u32, s: &mut Say) -> Flow {
    match phase {
        0 => {
            let before = s.game.last_vehicle();
            s.line(format!("the menu's row spawn_annihilator asked for; the trainer's last vehicle before: {before:?}"));
            if let Err(e) = super::queue_action("spawn_annihilator") {
                s.line(format!("not queued: {e}"));
                return Flow::Done;
            }
            Flow::Wait(Duration::from_secs(12))
        }
        _ => {
            let now = s.game.last_vehicle();
            s.line(match now {
                Some(v) => format!("the trainer's last vehicle now: {v:#x} (the spawn's own lines say whether it is the annihilator)"),
                None => "the trainer has no vehicle: the spawn's lines say why".to_owned(),
            });
            Flow::Done
        }
    }
}

/// A bool result's byte.
fn flag(r: Option<[u64; command::MAX_RESULTS]>) -> Option<u64> {
    r.map(|r| r[0] & 0xFF)
}

fn models(s: &mut Say) -> Flow {
    for hash in [c::IS_MODEL_A_VEHICLE, c::IS_MODEL_A_PED, c::IS_MODEL_VALID] {
        let name = name_of(hash);
        s.line(format!("handshake of {name}: a negative count"));
        match s.game.handshake(hash) {
            Some(v) => s.line(format!(
                "{name} stored {v:#018x}: {}",
                if v == hash { "its hash, as the table says" } else { "NOT its hash" }
            )),
            None => s.line(format!("{name} is not checked in this build: not called")),
        }
    }
    let comet = model_hash("comet");
    let lucia = model_hash("player_story000_00");
    let mut checks: Vec<(u64, &str, u64, u64)> = vec![
        (c::IS_MODEL_A_VEHICLE, "comet", comet, 1),
        (c::IS_MODEL_A_PED, "comet", comet, 0),
        (c::IS_MODEL_A_PED, "player_story000_00", lucia, 1),
        (c::IS_MODEL_A_VEHICLE, "player_story000_00", lucia, 0),
        (c::IS_MODEL_A_VEHICLE, "a made-up hash", 0x1234, 0),
        (c::IS_MODEL_A_PED, "a made-up hash", 0x1234, 0),
    ];
    for v in CHEAT_VEHICLES {
        checks.push((c::IS_MODEL_A_VEHICLE, v.name.unwrap_or("an unnamed cheat vehicle"), v.hash, 1));
    }
    for (hash, what, model, want) in checks {
        let got = flag(s.call(hash, &[model], 1));
        s.line(format!(
            "{}({what}) = {got:?}, the reading says {want}: {}",
            name_of(hash),
            if got == Some(want) { "as read" } else { "NOT as read" }
        ));
    }
    let story = [
        "player_story000_00",
        "player_story000_01",
        "player_story000_02",
        "player_story000_03",
        "player_story000_04",
        "player_story000_05",
        "cs_mandy",
        "cs_lucia",
        "cs_monalisa",
        "ig_mandy",
    ];
    for name in story {
        let model = model_hash(name);
        let valid = flag(s.call(c::IS_MODEL_VALID, &[model], 1));
        let ped = flag(s.call(c::IS_MODEL_A_PED, &[model], 1));
        s.line(format!("{name} ({model:#018x}): valid {valid:?}, a ped {ped:?}"));
    }
    Flow::Done
}

/// One tick of polling `which` (a command and its arguments each): the
/// first poll said in full, then only changes; after [`POLLS`] ticks, what
/// each says, and the next phase.
fn poll(m: &mut Memory, s: &mut Say, which: &[(u64, Vec<u64>)]) -> Flow {
    if m.polls == 0 {
        let names: Vec<String> = which.iter().map(|(h, _)| name_of(*h)).collect();
        s.line(format!("polling {} every tick for {POLLS} ticks", names.join(" and ")));
    }
    for (i, (hash, args)) in which.iter().enumerate() {
        let now = if m.polls == 0 { flag(s.call(*hash, args, 1)) } else { flag(s.quiet(*hash, args, 1)) };
        if m.polls > 0 && now != m.loaded[i] {
            s.line(format!("{} {:?} -> {now:?} at tick {}", name_of(*hash), m.loaded[i], m.polls));
        }
        m.loaded[i] = now;
    }
    m.polls += 1;
    if m.polls < POLLS {
        return Flow::Again;
    }
    s.line(format!(
        "after {POLLS} ticks: {}",
        which.iter().enumerate().map(|(i, (h, _))| format!("{} {:?}", name_of(*h), m.loaded[i])).collect::<Vec<_>>().join(", ")
    ));
    Flow::Wait(Duration::ZERO)
}

fn stream(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    let comet = model_hash("comet");
    // HAS_MODEL_LOADED_B (with the model and two zero slots) crashed the title in the probe of
    // 2026-12-09: it is not polled any more.
    let candidates = [(c::HAS_MODEL_LOADED, vec![comet]), (c::HAS_MODEL_LOADED_A, vec![comet])];
    // The two story models: one is the player's own (loaded for certain),
    // so the right check says 1 for it; read once before they are asked
    // for and once 300 ticks after.
    let story = [model_hash("player_story000_00"), model_hash("player_story000_01")];
    let read_story = |s: &mut Say| {
        for model in story {
            s.call(c::HAS_MODEL_LOADED, &[model], 1);
            s.call(c::HAS_MODEL_LOADED_A, &[model], 1);
        }
    };
    match phase {
        0 => {
            read_story(s);
            s.call(c::REQUEST_MODEL, &[comet], 0);
            for model in story {
                s.call(c::REQUEST_MODEL, &[model], 0);
            }
            Flow::Wait(Duration::ZERO)
        }
        1 => poll(m, s, &candidates),
        2 => {
            read_story(s);
            for model in story {
                s.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[model], 0);
            }
            s.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[comet], 0);
            m.loaded = [None; 2];
            Flow::Wait(Duration::ZERO)
        }
        3 => match poll(m, s, &candidates) {
            Flow::Wait(_) => Flow::Done,
            f => f,
        },
        _ => Flow::Done,
    }
}

fn heading_of(s: &mut Say, ped: [u64; 2]) -> Option<f32> {
    let h = s.call(c::GET_ENTITY_HEADING, &[ped[0], ped[1]], 1).map(|r| f32::from_bits(r[0] as u32))?;
    s.line(format!("heading {h:.4} rad ({:.1} degrees)", h.to_degrees()));
    Some(h)
}

fn heading(phase: u32, ped: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    use std::f32::consts::{FRAC_PI_2, TAU};
    match phase {
        0 => {
            let Some(h) = heading_of(s, ped) else { return Flow::Done };
            m.heading = h;
            s.line("a quarter turn on: the player should turn by 90 degrees");
            s.call(c::SET_ENTITY_HEADING, &[ped[0], ped[1], command::float(h + FRAC_PI_2)], 0);
            Flow::Wait(Duration::from_secs(1))
        }
        1 => {
            if let Some(h) = heading_of(s, ped) {
                let turned = (h - m.heading).rem_euclid(TAU);
                s.line(format!(
                    "turned by {turned:.4} rad, the reading says 1.5708: {}",
                    if (turned - FRAC_PI_2).abs() < 0.02 { "as read" } else { "NOT as read" }
                ));
            }
            s.call(c::SET_ENTITY_HEADING, &[ped[0], ped[1], command::float(m.heading)], 0);
            Flow::Wait(Duration::from_secs(1))
        }
        _ => {
            heading_of(s, ped);
            Flow::Done
        }
    }
}

fn wanted(phase: u32, ped: [u64; 2], s: &mut Say) -> Flow {
    let level = |s: &mut Say| s.call(c::GET_WANTED_LEVEL, &[ped[0], ped[1]], 1).map(|r| r[0] as u32 as i32);
    match phase {
        0 => {
            let before = level(s);
            s.line(format!("wanted level {before:?}; setting 2"));
            s.call(c::SET_WANTED_LEVEL, &[ped[0], ped[1], command::int(2)], 0);
            let after = level(s);
            s.line(format!("wanted level now {after:?}, the reading says 2; the police should come; cleared in 5 s"));
            Flow::Wait(Duration::from_secs(5))
        }
        _ => {
            s.call(c::SET_WANTED_LEVEL, &[ped[0], ped[1], command::int(0)], 0);
            let after = level(s);
            s.line(format!("wanted level now {after:?}, the reading says 0; the stars should be gone"));
            Flow::Done
        }
    }
}

fn helper(s: &mut Say, model: u64) -> bool {
    s.line(format!("call {} ({model:#018x}) at its checked address: look for a comet in front of the player", c::SPAWN_VEHICLE_HELPER));
    let called = s.game.spawn_helper(model);
    s.line(if called { "the spawn function returned" } else { "the spawn function is not checked in this build: not called" });
    called
}

fn spawn(phase: u32, s: &mut Say) -> Flow {
    let comet = model_hash("comet");
    match phase {
        0 => {
            s.vehicle_global("before");
            s.line("first without REQUEST_MODEL (as the cheat does)");
            if !helper(s, comet) {
                return Flow::Done;
            }
            s.vehicle_global("after");
            Flow::Wait(Duration::from_secs(3))
        }
        1 => {
            s.line("now with the model asked for 2 s before");
            s.call(c::REQUEST_MODEL, &[comet], 0);
            Flow::Wait(Duration::from_secs(2))
        }
        _ => {
            helper(s, comet);
            s.vehicle_global("after");
            s.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[comet], 0);
            Flow::Done
        }
    }
}

/// CREATE_VEHICLE's 14 slots: the 0x60-byte description (model at +0, the
/// place at +0x20, the heading at +0x30, the flags zero), then a qword and
/// an int, both zero.
fn create_args(model: u64, place: [f32; 3], heading: f32) -> [u64; 14] {
    let mut a = [0u64; 14];
    a[0] = model;
    let [xy, z] = command::vec_slots(place);
    a[4] = xy;
    a[5] = z;
    a[6] = command::float(heading);
    a
}

fn create(phase: u32, ped: [u64; 2], s: &mut Say) -> Flow {
    let comet = model_hash("comet");
    match phase {
        0 => {
            s.call(c::REQUEST_MODEL, &[comet], 0);
            Flow::Wait(Duration::from_secs(2))
        }
        _ => {
            let Some(p) = s.coords(ped) else { return Flow::Done };
            let h = s.call(c::GET_ENTITY_HEADING, &[ped[0], ped[1]], 1).map_or(0.0, |r| f32::from_bits(r[0] as u32));
            // Five metres ahead if heading 0 faces +y (the older title's way); z -200: on the ground.
            let place = [p[0] - 5.0 * h.sin(), p[1] + 5.0 * h.cos(), -200.0];
            s.line(format!("a comet at {:.2}, {:.2} (z -200: put on the ground), heading {h:.3}", place[0], place[1]));
            let token = s.call(c::CREATE_VEHICLE, &create_args(comet, place, h), 1);
            s.line(format!("token {:?}; look for a comet ahead", token.map(|r| format!("{:#x}", r[0]))));
            s.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[comet], 0);
            Flow::Done
        }
    }
}

/// The two "vehicle of the player" candidates, and the first non-zero handle they give.
fn vehicle_of_player(s: &mut Say) -> Option<[u64; 2]> {
    s.vehicle_global("now");
    let mut found = None;
    for hash in c::VEHICLE_OF_PLAYER_CANDIDATES {
        if let Some(r) = s.call(hash, &[], 2)
            && (r[0] != 0 || r[1] != 0)
        {
            found = found.or(Some([r[0], r[1]]));
        }
    }
    found
}

fn seat(phase: u32, ped: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    let wait = SEAT_WAIT.as_secs();
    let seat_with = |s: &mut Say, m: &Memory, hash: u64| {
        let Some(v) = m.vehicle else { return };
        s.vehicle_global("before");
        s.call(hash, &[ped[0], ped[1], v[0], v[1], command::int(-1)], 0);
    };
    match phase {
        0 => {
            s.line(format!("get into any vehicle now: its handle is read in {wait} s"));
            Flow::Wait(SEAT_WAIT)
        }
        1 => {
            m.vehicle = vehicle_of_player(s);
            match m.vehicle {
                Some(v) => {
                    s.line(format!(
                        "vehicle handle {:#x}:{:#x}; leave the vehicle now: in {wait} s you are seated as its driver",
                        v[0], v[1]
                    ));
                    Flow::Wait(SEAT_WAIT)
                }
                None => {
                    s.line("no vehicle handle was read: the step ends");
                    Flow::Done
                }
            }
        }
        2 => {
            seat_with(s, m, c::SET_PED_INTO_VEHICLE);
            Flow::Wait(Duration::from_secs(2))
        }
        3 => {
            vehicle_of_player(s);
            s.line(format!("leave the vehicle again: in {wait} s the second candidate seats you"));
            Flow::Wait(SEAT_WAIT)
        }
        4 => {
            seat_with(s, m, c::SET_PED_INTO_VEHICLE_ALT);
            Flow::Wait(Duration::from_secs(2))
        }
        _ => {
            vehicle_of_player(s);
            Flow::Done
        }
    }
}

/// Getter candidates the waypoint step leaves out: called without arguments in the test save,
/// `0xA6519DD076800888`, `0xA7C8BB82E66EA20D` (both a read at 0x4) and `0xF011E5C26FC8F141` (at
/// 0x48) read through a null pointer and took the game down (2026-12-09, no marker placed yet):
/// they want an object the test save does not have, or arguments.
const GETTERS_THAT_CRASH: [u64; 3] = [0xA651_9DD0_7680_0888, 0xA7C8_BB82_E66E_A20D, 0xF011_E5C2_6FC8_F141];

fn waypoint(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    let read = |s: &mut Say| -> Vec<(u64, [u64; 2])> {
        c::VECTOR_GETTER_CANDIDATES
            .iter()
            .filter(|&&h| !GETTERS_THAT_CRASH.contains(&h))
            .filter_map(|&h| {
                let r = s.call(h, &[], 2)?;
                s.line(format!("{} as floats {}", name_of(h), floats(&r[..2])));
                Some((h, [r[0], r[1]]))
            })
            .collect()
    };
    match phase {
        0 => {
            m.getters = read(s);
            s.line(format!("place a map marker now (or move it): the getters are read again in {} s", MARKER_WAIT.as_secs()));
            Flow::Wait(MARKER_WAIT)
        }
        _ => {
            let again = read(s);
            let changed: Vec<String> = again
                .iter()
                .filter(|(h, v)| m.getters.iter().any(|(g, w)| g == h && w != v))
                .map(|(h, v)| format!("{} now {}", name_of(*h), floats(v)))
                .collect();
            s.line(if changed.is_empty() { "none changed".to_owned() } else { format!("changed: {}", changed.join("; ")) });
            Flow::Done
        }
    }
}

fn ground(ped: [u64; 2], s: &mut Say) -> Flow {
    let Some(p) = s.coords(ped) else { return Flow::Done };
    for &h in c::GROUND_Z_CANDIDATES {
        let args = command::vec_slots([p[0], p[1], 1000.0]);
        if let Some(r) = s.call(h, &args, 4) {
            s.line(format!("{} as floats {}; the player's z is {:.2}", name_of(h), floats(&r[..4]), p[2]));
        }
    }
    Flow::Done
}

fn god(phase: u32, ped: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    let i = (phase / 2) as usize;
    let Some(&cand) = c::GOD_MODE_CANDIDATES.get(i) else { return Flow::Done };
    let health = |s: &mut Say| s.call(c::GET_ENTITY_HEALTH, &[ped[0], ped[1]], 1).map(|r| r[0] as u32 as i32);
    if phase.is_multiple_of(2) {
        s.line(format!("candidate {} of {}: {}", i + 1, c::GOD_MODE_CANDIDATES.len(), name_of(cand)));
        m.health = health(s).unwrap_or(0);
        s.call(cand, &[ped[0], ped[1], 1], 0);
        let Some(p) = s.coords(ped) else { return Flow::Done };
        let [xy, z] = command::vec_slots([p[0], p[1], p[2] + DROP]);
        s.line(format!("dropped from {DROP} m: health is read in 6 s"));
        s.call(c::SET_ENTITY_COORDS, &[ped[0], ped[1], xy, z, 0, 0, 0, 0], 0);
        Flow::Wait(Duration::from_secs(6))
    } else {
        let after = health(s).unwrap_or(0);
        s.line(format!(
            "{}: health {} -> {after}: {}",
            name_of(cand),
            m.health,
            if after >= m.health { "kept (a god mode?)" } else { "lost" }
        ));
        s.call(cand, &[ped[0], ped[1], 0], 0);
        if i + 1 < c::GOD_MODE_CANDIDATES.len() { Flow::Wait(Duration::from_secs(2)) } else { Flow::Done }
    }
}

/// `job` queued for the game's task queue, its lines labelled with the step.
fn job(s: &mut Say, job: Job) {
    s.line(format!("{} queued for the game's task queue", jobs::name(job)));
    s.game.job(job, Some(s.step.label()));
}

/// Whether `feature` runs; if not, the step says so (and is skipped).
fn needs(s: &mut Say, feature: Feature) -> bool {
    let runs = s.game.runs(feature);
    if !runs {
        s.line(format!("{feature:?} does not run in this build: the step is skipped"));
    }
    runs
}

/// The player [`DROP`] metres up; false when the place cannot be read.
fn drop_player(ped: [u64; 2], s: &mut Say) -> bool {
    let Some(p) = s.coords(ped) else { return false };
    let [xy, z] = command::vec_slots([p[0], p[1], p[2] + DROP]);
    s.line(format!("dropped from {DROP} m"));
    s.call(c::SET_ENTITY_COORDS, &[ped[0], ped[1], xy, z, 0, 0, 0, 0], 0);
    true
}

fn heal(phase: u32, ped: [u64; 2], s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::Heal) {
                return Flow::Done;
            }
            job(s, Job::Health);
            if !drop_player(ped, s) {
                return Flow::Done;
            }
            s.line("health is read in 6 s, after the landing, then the player is healed");
            Flow::Wait(Duration::from_secs(6))
        }
        1 => {
            job(s, Job::Health);
            job(s, Job::Heal);
            Flow::Wait(Duration::from_secs(2))
        }
        _ => {
            job(s, Job::Health);
            Flow::Done
        }
    }
}

fn god_mode(phase: u32, ped: [u64; 2], s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::GodMode) {
                return Flow::Done;
            }
            s.line("god mode on, as its row turns it on");
            s.game.set_god(true);
            if !drop_player(ped, s) {
                s.game.set_god(false);
                return Flow::Done;
            }
            s.line("health is read in 6 s, after the landing: it should be at its most");
            Flow::Wait(Duration::from_secs(6))
        }
        1 => {
            job(s, Job::Health);
            Flow::Wait(Duration::from_secs(1))
        }
        _ => {
            s.line("god mode off");
            s.game.set_god(false);
            Flow::Done
        }
    }
}

/// The model the seat-spawn step spawns, chosen in its first phase.
static SEAT_MODEL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn seat_spawn(phase: u32, s: &mut Say) -> Flow {
    use std::sync::atomic::Ordering;
    let comet = SEAT_MODEL.load(Ordering::Relaxed);
    match phase {
        0 => {
            if !needs(s, Feature::SeatInVehicle) {
                return Flow::Done;
            }
            let known = CHEAT_VEHICLES.iter().find(|v| flag(s.call(c::IS_MODEL_A_VEHICLE, &[v.hash], 1)) == Some(1));
            let comet = match known {
                Some(v) => {
                    s.line(format!("the game knows {} ({:#018x}) as a vehicle now: that one", v.name.unwrap_or("an unnamed cheat vehicle"), v.hash));
                    v.hash
                }
                None => {
                    s.line("the game knows none of the cheat vehicles as one now: a comet".to_owned());
                    model_hash("comet")
                }
            };
            SEAT_MODEL.store(comet, Ordering::Relaxed);
            s.call(c::REQUEST_MODEL, &[comet], 0);
            Flow::Wait(Duration::from_secs(2))
        }
        1 => {
            s.vehicle_global("before");
            job(s, Job::Spawn { model: comet, seat: true });
            s.line(format!("the player should sit in the vehicle {comet:#018x} in a moment; read in 4 s"));
            Flow::Wait(Duration::from_secs(4))
        }
        _ => {
            s.vehicle_global("after");
            let made = s.game.last_vehicle();
            let global = s.game.player_vehicle();
            s.line(match (made, global) {
                (Some(v), Some(g)) if v as u64 == g => format!("the factory's vehicle {v:#x} is the player's vehicle global: seated"),
                (Some(v), Some(g)) => format!("the factory's vehicle {v:#x}, the player's vehicle global {g:#x}: not the same (or the global holds no address)"),
                (Some(v), None) => format!("the factory's vehicle {v:#x}; the player's vehicle global is not known"),
                (None, _) => "the factory gave no vehicle (its lines say why)".to_owned(),
            });
            s.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[comet], 0);
            Flow::Done
        }
    }
}

/// The piece the clothes step tries: the first item, else the first outfit.
fn first_piece(w: &Worn) -> Option<Piece> {
    let item = w.items.first().map(|&hash| Piece { hash, outfit: false });
    item.or_else(|| w.outfits.first().map(|&hash| Piece { hash, outfit: true }))
}

fn clothes(phase: u32, m: &mut Memory, s: &mut Say) -> Flow {
    match phase {
        0 => {
            if !needs(s, Feature::ClothesPiece) {
                return Flow::Done;
            }
            job(s, Job::ReadWorn);
            Flow::Wait(Duration::from_secs(2))
        }
        1 => {
            let Some(w) = s.game.worn() else {
                s.line("no reading of what the player wears: the step ends");
                return Flow::Done;
            };
            let Some(piece) = first_piece(&w) else {
                s.line("the reading finds nothing worn: the step ends");
                return Flow::Done;
            };
            s.line(format!("{} taken off: it should be gone in a moment", piece.id()));
            m.first_worn = Some(w);
            m.piece = Some(piece);
            job(s, Job::Piece(piece));
            Flow::Wait(Duration::from_secs(3))
        }
        2 => {
            let Some(piece) = m.piece else { return Flow::Done };
            job(s, Job::ReadWorn);
            s.line(format!("{} put back on", piece.id()));
            job(s, Job::Piece(piece));
            Flow::Wait(Duration::from_secs(3))
        }
        3 => {
            job(s, Job::ReadWorn);
            Flow::Wait(Duration::from_secs(2))
        }
        _ => {
            let now = s.game.worn();
            s.line(match (now, m.first_worn.as_ref()) {
                (Some(now), Some(first)) if now.pieces().len() == first.pieces().len() && first.pieces().iter().all(|&p| now.has(p)) => {
                    "the player wears what they wore before the step".to_owned()
                }
                (Some(now), Some(first)) => format!("NOT as before: first {}, now {}", first.listing(), now.listing()),
                _ => "what the player wears cannot be read now".to_owned(),
            });
            Flow::Done
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fake;
    use super::*;

    #[test]
    fn steps_are_named_by_number_name_range_or_preset_and_run_in_order() {
        assert_eq!(parse_steps("safe"), Ok(vec![Step::Models, Step::Stream, Step::Heading, Step::Wanted]));
        assert_eq!(parse_steps("all").map(|s| s.len()), Ok(27));
        assert_eq!(parse_steps("lookread"), Ok(vec![Step::LookModels, Step::LookTables, Step::LookIds]));
        assert_eq!(parse_steps("p23"), Ok(vec![Step::Look]));
        assert_eq!(parse_steps("look"), Ok(vec![Step::Look]));
        assert!(!parse_steps("safe").unwrap().contains(&Step::Look) && !parse_steps("lookread").unwrap().contains(&Step::Look));
        assert_eq!(parse_steps("cheats"), Ok(vec![Step::Heal, Step::GodMode, Step::SeatSpawn, Step::Clothes]));
        assert_eq!(parse_steps("p10,godmode"), Ok(vec![Step::Heal, Step::GodMode]));
        assert_eq!(parse_steps("p3,p0"), Ok(vec![Step::Models, Step::Wanted]), "safest first");
        assert_eq!(parse_steps("wanted models 0"), Ok(vec![Step::Models, Step::Wanted]), "each once");
        assert_eq!(parse_steps("P1-P2"), Ok(vec![Step::Stream, Step::Heading]));
        assert_eq!(parse_steps("4+god"), Ok(vec![Step::Spawn, Step::God]));
        assert_eq!(parse_steps("safe,spawn").map(|s| s.len()), Ok(5));
        assert_eq!(parse_steps("p14"), Ok(vec![Step::MenuSpawn]));
        assert_eq!(parse_steps("p15"), Ok(vec![Step::Redress]));
        assert_eq!(parse_steps("p16"), Ok(vec![Step::Catalog]));
        assert_eq!(parse_steps("catalog"), Ok(vec![Step::Catalog]));
        assert_eq!(parse_steps("p17"), Ok(vec![Step::Gps]));
        assert_eq!(parse_steps("gps"), Ok(vec![Step::Gps]));
        assert_eq!(parse_steps("p18"), Ok(vec![Step::Strip]));
        assert_eq!(parse_steps("strip"), Ok(vec![Step::Strip]));
        assert_eq!(parse_steps("each"), Ok(vec![Step::Each]));
        assert_eq!(parse_steps("p24"), Ok(vec![Step::SwapRead]));
        assert_eq!(parse_steps("swap"), Ok(vec![Step::Swap]));
        assert!(!parse_steps("safe").unwrap().contains(&Step::Swap));
        assert_eq!(parse_steps("p26"), Ok(vec![Step::Drive]));
        assert_eq!(parse_steps("drive"), Ok(vec![Step::Drive]));
        assert!(parse_steps("p27").is_err());
        assert!(parse_steps("p27").unwrap_err().contains("p0-p26"));
        assert!(parse_steps("fly").unwrap_err().contains("fly"));
        assert!(parse_steps("p3-p1").is_err());
        assert!(parse_steps(" , ").is_err());
        for s in Step::ALL {
            assert_eq!(Step::from_token(&format!("p{}", s.number())), Some(s));
            assert_eq!(Step::from_token(s.name()), Some(s));
        }
    }

    /// Runs the probe through its ticks, `every` apart, until it is over or `limit` ticks.
    fn drive(p: &mut Probe, game: &mut Fake, every: Duration, limit: usize) -> Vec<String> {
        let mut lines = Vec::new();
        let mut now = Instant::now();
        for _ in 0..limit {
            p.tick(game, now, &mut |l| lines.push(l));
            if p.over() {
                break;
            }
            now += every;
        }
        lines
    }

    #[test]
    fn the_drive_step_reads_speed_place_and_seat_every_half_second_for_its_time() {
        let mut game = Fake::with_player();
        game.answers.insert(c::GET_ENTITY_SPEED, vec![u64::from(12.5f32.to_bits())]);
        let mut p = Probe::new(vec![Step::Drive]);
        let lines = drive(&mut p, &mut game, DRIVE_EVERY, 400);
        let reads: Vec<&String> = lines.iter().filter(|l| l.starts_with("p26 drive: read ")).collect();
        assert_eq!(reads.len(), 120, "60 s by default");
        assert!(reads[0].starts_with("p26 drive: read 1/120: speed 12.50 m/s, at 0.0, 0.0, 0.0, seat None"), "{}", reads[0]);
        assert_eq!(game.called(c::GET_ENTITY_SPEED)[0], vec![0xAAAA, 0x0001_0002]);
        assert!(reads[0].ends_with("A up; no vehicle"), "{}", reads[0]);
        assert!(p.over());
    }

    #[test]
    fn the_drive_step_says_what_the_title_makes_of_the_input_in_a_vehicle() {
        let mut game = Fake::with_player();
        game.answers.insert(c::GET_VEHICLE_PED_IS_USING, vec![0xBBBB, 0x0003_0004]);
        game.answers.insert(c::IS_VEHICLE_HANDBRAKE_ON, vec![1]);
        game.answers.insert(c::GET_CONTROL_NORMAL, vec![u64::from(0.5f32.to_bits())]);
        let mut p = Probe::new(vec![Step::Drive]);
        let lines = drive(&mut p, &mut game, DRIVE_EVERY, 400);
        let read = lines.iter().find(|l| l.starts_with("p26 drive: read 1/")).expect("a reading");
        assert!(
            read.ends_with("the title's inputs: gas 0.50, brake 0.50, handbrake 0.50; the vehicle's handbrake on"),
            "{read}"
        );
        assert_eq!(game.called(c::GET_VEHICLE_PED_IS_USING)[0], vec![0xAAAA, 0x0001_0002, 0]);
        assert_eq!(game.called(c::IS_VEHICLE_HANDBRAKE_ON)[0], vec![0xBBBB, 0x0003_0004]);
        let asked: Vec<u64> = game.called(c::GET_CONTROL_NORMAL).iter().take(3).map(|a| a[1]).collect();
        assert_eq!(asked, DRIVE_INPUTS.iter().map(|&(_, i)| u64::from(i)).collect::<Vec<_>>());
        assert!(game.called(c::GET_CONTROL_NORMAL).iter().all(|a| a[0] == 0), "the player's controls");
    }

    #[test]
    fn the_drive_step_names_the_title_inputs_by_their_hashes() {
        // flying-cars and lightbar read the same inputs in the game by these names.
        assert_eq!(DRIVE_INPUTS[0].1, palmline_hle::inputrules::joaat("input_veh_accelerate"));
        assert_eq!(palmline_hle::inputrules::joaat("INPUT_VEH_MOVE_UD"), 0x8A81_C00C);
    }

    #[test]
    fn nothing_runs_without_a_player_and_the_first_step_waits_its_gap() {
        let mut game = Fake::default();
        let mut p = Probe::new(vec![Step::Wanted]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 20);
        assert_eq!(lines, ["waiting for a player in the game"], "said once");
        assert!(game.called(c::SET_WANTED_LEVEL).is_empty());
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Wanted]);
        let mut lines = Vec::new();
        let t0 = Instant::now();
        p.tick(&mut game, t0, &mut |l| lines.push(l));
        p.tick(&mut game, t0 + GAP / 2, &mut |l| lines.push(l));
        assert!(game.called(c::GET_WANTED_LEVEL).is_empty(), "not before the gap");
        p.tick(&mut game, t0 + GAP, &mut |l| lines.push(l));
        assert_eq!(game.called(c::SET_WANTED_LEVEL), [vec![0xAAAA, 0x0001_0002, 2]]);
        p.tick(&mut game, t0 + GAP + Duration::from_secs(4), &mut |l| lines.push(l));
        assert_eq!(game.called(c::SET_WANTED_LEVEL).len(), 1, "cleared after its 5 s");
        p.tick(&mut game, t0 + GAP + Duration::from_secs(5), &mut |l| lines.push(l));
        assert_eq!(game.called(c::SET_WANTED_LEVEL)[1], vec![0xAAAA, 0x0001_0002, 0]);
        assert!(p.over());
        let cleared = "p3 wanted: wanted level now Some(0), the reading says 0; the stars should be gone";
        assert!(lines.iter().any(|l| l == cleared), "{lines:#?}");
    }

    #[test]
    fn every_call_is_said_before_it_is_made() {
        let mut game = Fake::with_player();
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![1]);
        let mut p = Probe::new(vec![Step::Models]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 30);
        let call = "p0 models: call IS_MODEL_A_VEHICLE (0xd21824f5cab09d98) with [0xc39f87f8ecbda3fb]";
        let first = lines.iter().position(|l| l.starts_with(call));
        let answer = lines.iter().position(|l| l == "p0 models: IS_MODEL_A_VEHICLE gave [0x1]");
        assert!(first.is_some() && answer.is_some() && first < answer, "{lines:#?}");
        assert!(lines.iter().any(|l| l == "p0 models: IS_MODEL_A_VEHICLE stored 0xd21824f5cab09d98: its hash, as the table says"));
        assert!(lines.iter().any(|l| l.contains("IS_MODEL_A_VEHICLE(comet) = Some(1), the reading says 1: as read")));
        assert!(lines.iter().any(|l| l.contains("IS_MODEL_A_VEHICLE(a made-up hash) = Some(1), the reading says 0: NOT as read")));
        assert!(lines.iter().any(|l| l.starts_with("p0 models: cs_mandy (0x95460bfdb3907738): valid")));
        assert_eq!(lines.last().map(String::as_str), Some("every step ran; the probe is over"));
    }

    #[test]
    fn the_stream_step_polls_both_candidates_and_says_when_one_changes() {
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Stream]);
        let mut lines = Vec::new();
        let mut now = Instant::now();
        let tick = Duration::from_millis(16);
        for i in 0..2000 {
            if i == 100 {
                game.answers.insert(c::HAS_MODEL_LOADED_A, vec![1]);
            }
            p.tick(&mut game, now, &mut |l| lines.push(l));
            now += if i == 0 { GAP } else { tick };
            if p.over() {
                break;
            }
        }
        assert!(p.over(), "{lines:#?}");
        assert_eq!(game.called(c::REQUEST_MODEL).len(), 3);
        assert_eq!(game.called(c::REQUEST_MODEL)[0], [model_hash("comet")]);
        assert!(game.called(c::HAS_MODEL_LOADED_B).is_empty());
        assert_eq!(game.called(c::HAS_MODEL_LOADED_A).len(), 2 * POLLS as usize + 4);
        assert_eq!(game.called(c::HAS_MODEL_LOADED).len(), 2 * POLLS as usize + 4);
        assert!(lines.iter().any(|l| l.starts_with("p1 stream: HAS_MODEL_LOADED_A Some(0) -> Some(1) at tick")), "{lines:#?}");
        assert_eq!(game.called(c::SET_MODEL_AS_NO_LONGER_NEEDED).len(), 3);
        // Polls are said once, not per tick.
        assert!(lines.len() < 60, "{}", lines.len());
    }

    #[test]
    fn the_spawn_step_calls_the_checked_function_and_skips_it_unchecked() {
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Spawn]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 30);
        assert_eq!(game.spawned, [model_hash("comet"); 2], "{lines:#?}");
        assert_eq!(game.called(c::REQUEST_MODEL).len(), 1);
        let mut game = Fake { helper: false, ..Fake::with_player() };
        let mut p = Probe::new(vec![Step::Spawn]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 30);
        assert!(game.spawned.is_empty() && game.called(c::REQUEST_MODEL).is_empty());
        assert!(lines.iter().any(|l| l.contains("not checked in this build")));
    }

    #[test]
    fn create_vehicle_gets_its_fourteen_slots() {
        let a = create_args(0xC39F_87F8_ECBD_A3FB, [10.0, -20.0, -200.0], 1.5);
        assert_eq!(a.len(), 14);
        assert_eq!(a[0], 0xC39F_87F8_ECBD_A3FB);
        assert_eq!(command::vec3(&a[4..6]), [10.0, -20.0, -200.0]);
        assert_eq!(a[6], command::float(1.5));
        assert!(a[1..4].iter().chain(&a[7..]).all(|&x| x == 0), "flags, the qword and the int zero");
    }

    #[test]
    fn the_seat_step_uses_the_handle_read_and_ends_without_one() {
        let mut game = Fake::with_player();
        game.answers.insert(c::VEHICLE_OF_PLAYER_CANDIDATES[1], vec![0xBEEF, 0x0003_0004]);
        let mut p = Probe::new(vec![Step::Seat]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 120);
        assert!(p.over(), "{lines:#?}");
        let seat = vec![0xAAAA, 0x0001_0002, 0xBEEF, 0x0003_0004, 0xFFFF_FFFF];
        assert_eq!(game.called(c::SET_PED_INTO_VEHICLE), std::slice::from_ref(&seat));
        assert_eq!(game.called(c::SET_PED_INTO_VEHICLE_ALT), [seat]);
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Seat]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 120);
        assert!(game.called(c::SET_PED_INTO_VEHICLE).is_empty());
        assert!(lines.iter().any(|l| l.contains("no vehicle handle was read")));
    }

    #[test]
    fn the_god_step_tries_every_candidate_on_and_off() {
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::God]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 400);
        assert!(p.over(), "{lines:#?}");
        for &cand in c::GOD_MODE_CANDIDATES {
            assert_eq!(game.called(cand), [vec![0xAAAA, 0x0001_0002, 1], vec![0xAAAA, 0x0001_0002, 0]]);
        }
        assert_eq!(game.called(c::SET_ENTITY_COORDS).len(), c::GOD_MODE_CANDIDATES.len());
    }

    #[test]
    fn the_cheat_steps_queue_their_jobs_with_the_steps_label() {
        let mut game = Fake { live: vec![Feature::Heal, Feature::GodMode, Feature::SeatInVehicle], ..Fake::with_player() };
        let mut p = Probe::new(parse_steps("p10-p12").unwrap());
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 200);
        assert!(p.over(), "{lines:#?}");
        let comet = model_hash("comet");
        assert_eq!(game.queued(), [Job::Health, Job::Health, Job::Heal, Job::Health, Job::Health, Job::Spawn { model: comet, seat: true }]);
        assert_eq!(game.jobs[0].1.as_deref(), Some("p10 heal"));
        assert_eq!(game.god, [true, false]);
        assert_eq!(game.called(c::SET_ENTITY_COORDS).len(), 2, "a drop each for heal and god mode");
        assert!(lines.iter().any(|l| l == "p12 seatspawn: the factory gave no vehicle (its lines say why)"), "{lines:#?}");
    }

    #[test]
    fn the_clothes_step_takes_one_piece_off_and_puts_it_back() {
        let mut game = Fake { live: vec![Feature::ClothesPiece], ..Fake::with_player() };
        game.worn = Some(Worn { items: vec![0x11, 0x22], outfits: vec![0x99] });
        let mut p = Probe::new(vec![Step::Clothes]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 200);
        assert!(p.over(), "{lines:#?}");
        let item = Piece { hash: 0x11, outfit: false };
        assert_eq!(game.queued(), [Job::ReadWorn, Job::Piece(item), Job::ReadWorn, Job::Piece(item), Job::ReadWorn]);
        assert!(lines.iter().any(|l| l == "p13 clothes: the player wears what they wore before the step"), "{lines:#?}");
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Clothes]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 50);
        assert!(game.jobs.is_empty() && lines.iter().any(|l| l.contains("ClothesPiece does not run")));
    }

    #[test]
    fn the_look_steps_read_then_put_the_look_on_and_take_it_off() {
        let mut game = Fake { live: vec![Feature::ModelSwap], ..Fake::with_player() };
        game.worn = Some(Worn { items: vec![0x11], outfits: vec![0x99] });
        let mut p = Probe::new(parse_steps("lookread,look").unwrap());
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 400);
        assert!(p.over(), "{lines:#?}");
        let look = Job::Look { model: model_hash("cs_mandy"), outfit: None };
        assert_eq!(
            game.queued(),
            [
                Job::LookProbe(LookProbe::Models),
                Job::LookProbe(LookProbe::Tables),
                Job::LookProbe(LookProbe::Ids { stream: true }),
                Job::LookProbe(LookProbe::Ids { stream: false }),
                Job::ReadWorn,
                Job::DescribeWorn,
                look,
                Job::ReadWorn,
                Job::DescribeWorn,
                Job::LookUndo,
                Job::ReadWorn,
            ]
        );
        assert_eq!(game.jobs[0].1.as_deref(), Some("p20 lookmodels"));
        assert_eq!(game.jobs[6].1.as_deref(), Some("p23 look"));
        assert!(lines.iter().any(|l| l == "p23 look: the player wears what she wore before the look"), "{lines:#?}");
        assert!(game.calls.iter().all(|(h, _)| *h == c::PLAYER_PED_ID), "no command but the player's ped");
        let mut game = Fake::with_player();
        let mut p = Probe::new(parse_steps("lookread,look").unwrap());
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 400);
        assert!(game.jobs.is_empty() && lines.iter().any(|l| l.contains("ModelSwap does not run")), "{lines:#?}");
    }

    #[test]
    fn the_swap_steps_read_then_change_the_player_and_back() {
        use super::super::body::{Kept, Reading, State};
        let lucia = model_hash("player_story000_00");
        let jason = model_hash("player_story000_01");
        let mut game = Fake { live: vec![Feature::BodySwap], image: Some((0x1_0000_0000, 0x1000_0000)), ..Fake::with_player() };
        game.body = Reading { player: Some(0x1000), model: Some(jason), ..Reading::default() };
        // The stand-in has swapped at once.
        game.swap_state = State { busy: false, own: Some(jason), now: Some(Kept { ped: 0x2000, id: 2, model: lucia }) };
        let mut p = Probe::new(parse_steps("p24-p25").unwrap());
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 400);
        assert!(p.over(), "{lines:#?}");
        let asks: Vec<Ask> = game.swaps.iter().map(|s| s.0).collect();
        assert_eq!(asks, [Ask::To(lucia), Ask::Back], "Jason's default target is Lucia's model");
        assert!(game.swaps.iter().all(|s| s.1 == body::FLAGS && s.2 && s.3.as_deref() == Some("p25 swap")), "the director reset on by default");
        assert!(lines.iter().any(|l| l.starts_with("p24 swapread: CHANGE_PLAYER_PED")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.starts_with("p24 swapread: camera code checked:")), "{lines:#?}");
        assert_eq!(lines.iter().filter(|l| l.starts_with("p25 swap: ") && l.contains(" s: player's ped global")).count(), swap_show() as usize);
        assert!(lines.iter().any(|l| l == "p25 swap: the player is the own ped again, as before"), "{lines:#?}");
        // The camera: before the change, each tick after it, and after the change back.
        let cam = |prefix: &str| lines.iter().filter(|l| l.starts_with(&format!("p25 swap: cam {prefix}"))).count();
        assert_eq!(cam("-"), 4, "every tick of 1 s in the 3 s before: {lines:#?}");
        assert_eq!((cam("frame "), cam("back, frame ")), (1 + CAM_FRAMES as usize, 4), "{lines:#?}");
        assert!(lines.iter().any(|l| l.starts_with("p25 swap: cam +") && l.contains(" dirC26=")), "{lines:#?}");
        assert!(game.calls.iter().all(|(h, _)| *h == c::PLAYER_PED_ID), "nothing called by the probe itself");
        // Not changed: no way back asked. Without the feature: nothing asked.
        let mut game = Fake { live: vec![Feature::BodySwap], ..Fake::with_player() };
        let mut p = Probe::new(vec![Step::Swap]);
        drive(&mut p, &mut game, Duration::from_secs(1), 100);
        assert_eq!(game.swaps.len(), 1);
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Swap]);
        drive(&mut p, &mut game, Duration::from_secs(1), 100);
        assert!(game.swaps.is_empty());
    }

    #[test]
    fn the_catalog_step_asks_for_the_list_and_says_its_first_entries() {
        use super::super::catalog::{List, VehicleEntry};
        let entries: Vec<VehicleEntry> = (1..=20u64)
            .map(|i| VehicleEntry { hash: i, name: Some(format!("Car {i:02}")), make: None, class: 6, class_text: Some("Sports".to_owned()) })
            .collect();
        let mut game = Fake { live: vec![Feature::Spawn, Feature::VehicleCatalog], vehicles: Some(List::Game(entries)), ..Fake::with_player() };
        let mut p = Probe::new(vec![Step::Catalog]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 60);
        assert!(p.over(), "{lines:#?}");
        assert_eq!(game.vehicles_asked, 1);
        assert!(lines.iter().any(|l| l == "p16 catalog: the game's own list: 20 vehicles; the first 15:"), "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains("15. 0x000000000000000f \"Car 15\" make \"-\" class 6 \"Sports\"")), "{lines:#?}");
        assert!(!lines.iter().any(|l| l.contains("Car 16")));
        // The spawn goes through the menu's way (not queued here: the trainer is not started in a test).
        assert!(lines.iter().any(|l| l.contains("(spawn_0000000000000001)")), "{lines:#?}");
        let mut game = Fake::with_player();
        let mut p = Probe::new(vec![Step::Catalog]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 60);
        assert_eq!(game.vehicles_asked, 0);
        assert!(lines.iter().any(|l| l.contains("Spawn does not run")), "{lines:#?}");
    }

    /// The stand-in's memory: an image whose `.data` holds the waypoint's
    /// global (and, in its first page, a route), the waypoint object
    /// (`blip`: 0 for none) whose word at +0x40 points to a page that
    /// holds a copy of the waypoint's place, and a heap page with a route.
    fn gps_memory(game: &mut Fake, blip: u64) {
        use palmline_game::title_code as tc;
        let base = 0x1_4000_0000usize;
        let object = 0x2_0000_0000usize + tc::WAYPOINT_IN_SYSTEMS;
        let elsewhere = 0x2_8000_0000usize;
        let route = |from: f32| -> Vec<u8> { (0..20).flat_map(|i| [1000.0f32, from + 30.0 * i as f32, 12.0, 0.0]).flat_map(f32::to_le_bytes).collect() };
        game.image = Some((base, 0xB10_0000));
        let mut data = vec![0u8; 0x1000];
        data[0x100..0x100 + 20 * 16].copy_from_slice(&route(2000.0));
        let global = tc::WAYPOINT_GLOBAL - tc::DATA_SECTION;
        let mut data2 = vec![0u8; 0x1000];
        data2[global % 0x1000..global % 0x1000 + 8].copy_from_slice(&(object as u64).to_le_bytes());
        let mut obj = vec![0u8; 0x200];
        obj[tc::WAYPOINT_BLIP..tc::WAYPOINT_BLIP + 8].copy_from_slice(&blip.to_le_bytes());
        obj[tc::WAYPOINT_X..tc::WAYPOINT_X + 4].copy_from_slice(&1000.0f32.to_le_bytes());
        obj[tc::WAYPOINT_Y..tc::WAYPOINT_Y + 4].copy_from_slice(&2570.0f32.to_le_bytes());
        obj[0x40..0x48].copy_from_slice(&(elsewhere as u64).to_le_bytes());
        let mut there = vec![0u8; 0x1000];
        there[0x100..0x108].copy_from_slice(&[1000.0f32, 2570.0].map(f32::to_le_bytes).concat());
        let mut heap = vec![0u8; 0x2000];
        heap[0x800..0x800 + 20 * 16].copy_from_slice(&route(2010.0));
        game.memory = vec![
            (base + tc::DATA_SECTION, data),
            (base + tc::DATA_SECTION + global / 0x1000 * 0x1000, data2),
            (object, obj),
            (elsewhere, there),
            (0x3_0000_0000, heap),
        ];
        game.answers.insert(c::GET_ENTITY_COORDS, command::vec_slots([1003.0, 1990.0, 10.0]).to_vec());
    }

    #[test]
    fn the_gps_step_waits_for_the_waypoint_then_finds_the_routes() {
        let mut game = Fake::with_player();
        gps_memory(&mut game, 0);
        let mut p = Probe::new(vec![Step::Gps]);
        let mut lines = Vec::new();
        let mut now = Instant::now();
        for i in 0..400 {
            if i == 40 {
                gps_memory(&mut game, 0xB11B);
            }
            p.tick(&mut game, now, &mut |l| lines.push(l));
            if p.over() {
                break;
            }
            now += Duration::from_millis(250);
        }
        assert!(p.over(), "{lines:#?}");
        let has = |text: &str| lines.iter().any(|l| l.contains(text));
        assert!(has("p17 gps: waiting up to 60 s for a map waypoint"), "{lines:#?}");
        assert!(has("a waypoint is set at (1000.00, 2570.00) (object 0x200089fb0, blip 0xb11b)"), "{lines:#?}");
        assert!(has("dump 1: the box x 800..1203, y 1790..2770; the player is 580 m from the waypoint"), "{lines:#?}");
        assert!(has("dump 1 waypoint +0x000: "), "{lines:#?}");
        assert!(has("dump 1 waypoint +0x40 -> 0x280000000 +0x000: "), "{lines:#?}");
        // The route in `.data` (from 2000, 10 m from the player, to 2570).
        let data = lines.iter().find(|l| l.contains("dump 1 .data run at 0x1467e2100 (+0x100) 16 bytes apart, 20 points")).expect("the .data route");
        assert!(data.ends_with("END TO END"), "{data}");
        assert!(has("dump 1: 2 copies of the waypoint's place outside its object"), "{lines:#?}");
        assert!(has("dump 1 copy at 0x280000100 -0x40 +0x000: "), "{lines:#?}");
        // Dump 2: nothing moved.
        assert!(has("dump 2 waypoint: no word changed"), "{lines:#?}");
        assert!(has("dump 2 again 0x1467e2100: its ends are as they were"), "{lines:#?}");
        // The heap's route, and the walk's end.
        assert!(has("heap run at 0x300000800 (+0x800) 16 bytes apart, 20 points: first (1000.00, 2010.00, 12.00)"), "{lines:#?}");
        assert!(has("the heap walk is over:"), "{lines:#?}");
        assert!(has("heap again 0x300000800: its ends are as they were"), "{lines:#?}");
        // Nothing but the position was called.
        assert!(game.calls.iter().all(|(h, _)| *h == c::PLAYER_PED_ID || *h == c::GET_ENTITY_COORDS));
    }

    #[test]
    fn the_gps_step_ends_without_its_code_or_a_waypoint() {
        let mut game = Fake { code_missing: vec![palmline_game::title_code::WAYPOINT_ACTIVE], ..Fake::with_player() };
        gps_memory(&mut game, 0xB11B);
        let mut p = Probe::new(vec![Step::Gps]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 30);
        assert!(lines.iter().any(|l| l == "p17 gps: gps waypoint active did not pass its check: the waypoint cannot be read; the step ends"), "{lines:#?}");
        let mut game = Fake::with_player();
        gps_memory(&mut game, 0);
        let mut p = Probe::new(vec![Step::Gps]);
        let lines = drive(&mut p, &mut game, Duration::from_millis(500), 400);
        assert!(p.over(), "{lines:#?}");
        assert!(lines.iter().any(|l| l == "p17 gps: no waypoint was set in 60 s (object 0x200089fb0, blip 0x0): the step ends"), "{lines:#?}");
    }

    #[test]
    fn a_candidate_not_checked_is_not_called_and_said() {
        let mut game = Fake::with_player();
        game.unchecked.push(c::GROUND_Z_CANDIDATES[1]);
        let mut p = Probe::new(vec![Step::Ground, Step::Waypoint]);
        let lines = drive(&mut p, &mut game, Duration::from_secs(1), 200);
        assert!(p.over());
        assert!(game.called(c::GROUND_Z_CANDIDATES[1]).is_empty());
        assert_eq!(game.called(c::GROUND_Z_CANDIDATES[0]).len(), 1);
        assert!(lines.iter().any(|l| l == "p8 ground: GROUND_Z_15882A4E is not checked in this build: not called"), "{lines:#?}");
        assert_eq!(game.called(c::VECTOR_GETTER_CANDIDATES[0]).len(), 2, "before and after the marker");
        // Steps run in the plan's order: the waypoint (p7) before the ground (p8).
        let w = lines.iter().position(|l| l.starts_with("p7")).unwrap();
        let g = lines.iter().position(|l| l.starts_with("p8")).unwrap();
        assert!(w < g);
    }
}
