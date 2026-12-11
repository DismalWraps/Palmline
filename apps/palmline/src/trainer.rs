//! Palmline's own trainer in the running game: the F2 menu's play pages
//! (`pages`) ask for its actions, and hotkey slots name them as
//! `palmline:<action>`; they run on the title's update thread, never on the
//! input's thread.
//!
//! - [`start`], before the title runs: the build's script commands
//!   (`palmline_game::commands`, the same all-or-none check as the mod
//!   host's), its candidates (each alone), the internal functions (by their
//!   first bytes and a known call) and the title's code the jobs call
//!   (`palmline_game::title_code`, by its bytes) are checked against the
//!   image. Which features run follows from that
//!   (`palmline_game::trainer::Feature`); the others are greyed with the
//!   reason. One line says what runs.
//! - Two ways in, after each in-game tick ([`tick`], from
//!   `hooks::mod_tick::after_tick`):
//!   - script commands run right there, as the mod host's do: the wanted
//!     level cleared (`SET_WANTED_LEVEL` 0, read back), a vehicle's model
//!     asked for (`REQUEST_MODEL`) and, once the game knows it as a vehicle
//!     (looked at every [`SPAWN_AFTER`], [`SPAWN_TRIES`] times), the game's
//!     own vehicle-cheat spawn or a job for its factory;
//!   - the title's internal functions run as jobs (`jobs`) on the game's
//!     task queue, phase 4, where the game's own cheats run (`phase`): heal,
//!     god mode's refill, a vehicle from the game's factory and the player
//!     put into it, the clothes taken off and put back, the "no nudity"
//!     guard (`PALMLINE_NO_NUDITY`, `clothes`), and a look (Lucia in
//!     another woman's own outfit, `clothes::Look`) put on and undone.
//!
//!   Why the jobs do not run right after the tick as the commands do: the
//!   heal, the factory, the warp and the wardrobe are the functions the
//!   game's cheat menu calls from its phase-4 tasks, with the state that
//!   phase sets up; ReVictory (VGLALALA/ReVictory-RDNA3, `rv/cheats.rs`),
//!   from which they are ported, hands them there too. The task-queue
//!   function runs a closure at once when the calling thread has no task
//!   queues or is in that phase already, so where the update thread is not
//!   a queued thread this is the same direct call as after the tick; the
//!   first run logs which way this game took.
//! - The vehicle page lists the game's own list of the vehicles it has
//!   registered now, with the game's names and classes (`catalog`): read by
//!   a job each time the F2 menu opens (and by its row), shown in the open
//!   menu at the next tick. Where its code did not pass the check or the
//!   list cannot be read, the cheat vehicles `IS_MODEL_A_VEHICLE` says 1
//!   for are listed instead, and why is logged once.
//! - A true change of the model (`body`: Jason becomes a new ped of
//!   another story model, by the game's own `CHANGE_PLAYER_PED`, and back)
//!   runs after the tick as the script commands do, over several ticks
//!   while the game's spawn queue makes the ped; a change of the player's
//!   ped makes the wardrobe forget what it took off and a look.
//! - Each action logs a line before its calls and one with what it read back.
//! - `PALMLINE_TRAINER_PROBE=<steps>`: the developer probe (`probe`), off by
//!   default.

mod body;
mod camera;
pub(crate) mod catalog;
mod clothes;
mod jobs;
mod live;
pub(crate) mod pages;
mod phase;
mod probe;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_game::title_code as tc;
use palmline_game::trainer::{Action, Feature, Missing, Piece, Support};
use palmline_game::waypoint::Waypoint;
use palmline_modhost::command;

use clothes::Worn;
use jobs::{Job, Queued};

pub(crate) use pages::{hotkey_choices, play_pages};
/// Reads of the title's memory that cannot fault (the multiplayer side reads the player's model and the weather table).
pub(crate) use live::{peek, peek_into};

/// How long a spawn waits after asking for the model before the spawn
/// itself, which makes nothing while the model is not in memory yet.
const SPAWN_AFTER: Duration = Duration::from_millis(1500);
/// How often a spawn looks again whether the game knows its model as a
/// vehicle, [`SPAWN_AFTER`] apart. The game knows a model only while it is
/// registered (in memory or asked for): `IS_MODEL_A_VEHICLE` says 0 for a
/// vehicle that is not, also for the cheat vehicles (the probe of
/// 2026-12-09: only the sanchez, which was in memory, said 1). So a spawn
/// asks for the model first and looks only afterwards.
const SPAWN_TRIES: u32 = 6;
/// How long a model asked for a factory spawn is kept after the job is queued.
const RELEASE_AFTER: Duration = Duration::from_secs(5);
/// Most actions waiting for the next tick, and most jobs waiting for the task queue.
const QUEUE_MAX: usize = 16;
/// God mode's refill, this often.
const REFILL_EVERY: Duration = Duration::from_millis(100);
/// The "no nudity" guard's check, this often.
const GUARD_EVERY: Duration = Duration::from_secs(1);
/// How often "clothes off"'s next stage is asked while it is under way
/// (and the look's, while it waits for the base outfit).
const STRIP_EVERY: Duration = Duration::from_millis(200);
/// Refused clothing tried again, this often (`live::refused_waiting`).
const RETRY_EVERY: Duration = Duration::from_millis(250);

/// What the trainer calls in the game. The live one calls the checked
/// handlers and queues the jobs; the tests' one is a stand-in.
pub(crate) trait Game {
    /// A checked command (or candidate) by its hash; `None` when it is not
    /// checked in this build (nothing is called then).
    fn call(&mut self, hash: u64, args: &[u64], n_results: usize) -> Option<[u64; command::MAX_RESULTS]>;
    /// The handshake of a checked command: the hash it stores.
    fn handshake(&mut self, hash: u64) -> Option<u64>;
    /// The game's vehicle-cheat spawn of `model`; false when it is not checked.
    fn spawn_helper(&mut self, model: u64) -> bool;
    /// The global with the player's vehicle; `None` when not known.
    fn player_vehicle(&mut self) -> Option<u64>;
    /// Whether `feature` runs in this session.
    fn runs(&mut self, feature: Feature) -> bool;
    /// `job` for the game's task queue; `probe`: the probe step that asks.
    fn job(&mut self, job: Job, probe: Option<String>);
    /// The vehicle the trainer spawned last, as the factory gave it.
    fn last_vehicle(&mut self) -> Option<usize>;
    /// The last reading of what the player wears.
    fn worn(&mut self) -> Option<Worn>;
    /// God mode on or off (as its row does).
    fn set_god(&mut self, on: bool);
    /// The vehicle page's list asked for again (as the F2 menu's opening does).
    fn ask_for_vehicles(&mut self);
    /// The vehicle page's list, the last one read.
    fn vehicles(&mut self) -> Option<catalog::List>;
    /// The map waypoint as the game keeps it ([`waypoint`]); `None` where
    /// its code did not pass the check or it cannot be read.
    fn waypoint(&mut self) -> Option<Waypoint>;
    /// The title's image: its base and size; `None` before [`start`].
    fn image(&mut self) -> Option<(usize, usize)>;
    /// Whether the piece of title code `name` (`palmline_game::title_code`) passed its check.
    fn code_checked(&mut self, name: &str) -> bool;
    /// `buf.len()` bytes at `address` into `buf`, by reads that cannot
    /// fault; false where they cannot all be read.
    fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool;
    /// The next region of plain readable and writable memory at or after
    /// `from` and below `below` (`live::region_after`): start and length.
    fn region_after(&mut self, from: usize, below: usize) -> Option<(usize, usize)>;
    /// Whether the command or candidate `hash` passed its check (nothing is called).
    fn has_command(&mut self, hash: u64) -> bool;
    /// A true change of the model asked (`body`), started at once; `Err`:
    /// why not (logged too). `reset`: the gameplay director reset after a
    /// change that took. `probe`: the probe step that asks.
    fn swap(&mut self, ask: body::Ask, flags: body::Flags, reset: bool, probe: Option<String>) -> Result<(), String>;
    /// The swap's state.
    fn swap_state(&mut self) -> body::State;
    /// The player as the swap reads it.
    fn body_reading(&mut self) -> body::Reading;
}

/// What passed the check, set once before the title runs.
struct Armed {
    base: usize,
    /// The image's size.
    size: usize,
    /// Checked commands and candidates: hash to name and address.
    calls: HashMap<u64, (&'static str, usize)>,
    /// The main list's hashes (what the menu's features may use).
    list: Vec<u64>,
    /// The candidates' hashes that passed their check (only the trainer's
    /// own features that name them call them).
    candidates: Vec<u64>,
    table: bool,
    tick: bool,
    /// The checked internal functions: name and address.
    functions: Vec<(&'static str, usize)>,
    /// The title's checked code: name and address.
    code: Vec<(&'static str, usize)>,
    /// The names of both, for [`Support`].
    function_names: Vec<&'static str>,
    player_vehicle: Option<usize>,
    /// What the true swap calls and reads, as multiplayer's game side
    /// (`crate::mp::game`) takes it: every checked command, candidate and
    /// piece of title code.
    body: crate::mp::game::Armed,
}

static ARMED: OnceLock<Armed> = OnceLock::new();
/// The true swap's memory (`body`).
static SWAP: Mutex<body::Swap> = Mutex::new(body::Swap::new());

/// The player's model as the last tick read it (0: not read).
static PLAYER_MODEL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The character the player plays at heart: the own model while a swap
/// is played, else the player's model at the last tick; `None` before a reading.
fn base_model() -> Option<u64> {
    swap().state().own.or_else(|| Some(PLAYER_MODEL.load(std::sync::atomic::Ordering::Relaxed)).filter(|&m| m != 0))
}

fn swap() -> MutexGuard<'static, body::Swap> {
    SWAP.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The log's prefix for the swap's lines: the probe step's, or the trainer's.
fn swap_say(asker: Option<&str>) -> impl FnMut(String) + '_ {
    move |line: String| match asker {
        Some(step) => tracing::info!("trainer probe: {step}: {line}"),
        None => tracing::info!("trainer: body: {line}"),
    }
}

/// Actions asked for from other threads, the spawns waiting for their
/// model, the toggles, and when the upkeep's jobs are due.
#[derive(Default)]
struct Queue {
    asked: Vec<Action>,
    /// A spawn waiting for its model: the action, the model, when it is
    /// looked at next, and how often it was looked at.
    spawns: Vec<(Action, u64, Instant, u32)>,
    /// Models asked for a factory spawn, let go at that time.
    releases: Vec<(u64, Instant)>,
    god: bool,
    seat_after: bool,
    refill_at: Option<Instant>,
    guard_at: Option<Instant>,
    retry_at: Option<Instant>,
    strip_at: Option<Instant>,
    look_at: Option<Instant>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    asked: Vec::new(),
    spawns: Vec::new(),
    releases: Vec::new(),
    god: false,
    seat_after: false,
    refill_at: None,
    guard_at: None,
    retry_at: None,
    strip_at: None,
    look_at: None,
});
static PROBE: Mutex<Option<probe::Probe>> = Mutex::new(None);
/// The jobs waiting for the game's task queue.
static JOBS: Mutex<Vec<Queued>> = Mutex::new(Vec::new());
/// What the jobs keep (the wardrobe, god mode's count); held only while jobs run.
static STATE: Mutex<Option<jobs::State>> = Mutex::new(None);

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn waiting_jobs() -> MutexGuard<'static, Vec<Queued>> {
    JOBS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn state() -> MutexGuard<'static, Option<jobs::State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `job` queued for the task queue, unless the same job waits already
/// (from the same asker) or too many do.
fn push_job(job: Job, probe: Option<String>) {
    let mut jobs = waiting_jobs();
    let q = Queued { job, probe };
    if jobs.len() < QUEUE_MAX && !jobs.contains(&q) {
        jobs.push(q);
    }
}

/// The base and the checked title code, for `live`; `None` before [`start`].
pub(crate) fn armed_code() -> Option<(usize, &'static [(&'static str, usize)])> {
    ARMED.get().map(|a| (a.base, a.code.as_slice()))
}

/// The live game: the checked handlers at their addresses.
struct Handlers<'a>(&'a Armed);

impl Game for Handlers<'_> {
    fn call(&mut self, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
        let &(_, address) = self.0.calls.get(&hash)?;
        // SAFETY: a handler checked against this image at the start, called by
        // the trainer with the slots its reading says, on the title's update
        // thread after its in-game tick (`tick`'s only caller).
        unsafe { command::call(address, args, n) }.ok()
    }

    fn handshake(&mut self, hash: u64) -> Option<u64> {
        let &(_, address) = self.0.calls.get(&hash)?;
        // SAFETY: as above; the probe gives it only handlers that read a model
        // by its hash, for which the hash in the first slot is an unknown model.
        unsafe { command::handshake(address, 1) }.ok()
    }

    fn spawn_helper(&mut self, model: u64) -> bool {
        let Some(&(_, address)) = self.0.functions.iter().find(|(n, _)| *n == c::SPAWN_VEHICLE_HELPER) else { return false };
        // SAFETY: the function checked against this image by its first bytes and
        // the title's own call of it with a model hash; called as the title's
        // vehicle cheats call it, on the update thread, with a model hash.
        let f: extern "system" fn(u64) = unsafe { std::mem::transmute::<usize, extern "system" fn(u64)>(address) };
        f(model);
        true
    }

    fn player_vehicle(&mut self) -> Option<u64> {
        let address = self.0.player_vehicle?;
        // SAFETY: an aligned global inside the mapped image (checked at the
        // start), read only.
        Some(unsafe { (address as *const u64).read_volatile() })
    }

    fn runs(&mut self, feature: Feature) -> bool {
        feature.missing(&support_of(self.0)).is_none()
    }

    fn job(&mut self, job: Job, probe: Option<String>) {
        push_job(job, probe);
    }

    fn last_vehicle(&mut self) -> Option<usize> {
        live::last_spawned_address()
    }

    fn worn(&mut self) -> Option<Worn> {
        state().as_ref().and_then(|s| s.wardrobe.last.clone())
    }

    fn set_god(&mut self, on: bool) {
        queue().god = on;
        push_job(Job::God(on), None);
    }

    fn ask_for_vehicles(&mut self) {
        ask_for_vehicles();
    }

    fn vehicles(&mut self) -> Option<catalog::List> {
        state().as_ref().and_then(|s| s.vehicles.clone())
    }

    fn waypoint(&mut self) -> Option<Waypoint> {
        waypoint()
    }

    fn image(&mut self) -> Option<(usize, usize)> {
        Some((self.0.base, self.0.size))
    }

    fn code_checked(&mut self, name: &str) -> bool {
        self.0.code.iter().any(|(n, _)| *n == name)
    }

    fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool {
        live::peek_into(address, buf)
    }

    fn region_after(&mut self, from: usize, below: usize) -> Option<(usize, usize)> {
        live::region_after(from, below)
    }

    fn has_command(&mut self, hash: u64) -> bool {
        self.0.calls.contains_key(&hash)
    }

    fn swap(&mut self, ask: body::Ask, flags: body::Flags, reset: bool, probe: Option<String>) -> Result<(), String> {
        let mut game = crate::mp::game::Live(&self.0.body);
        let mut s = swap();
        s.asker.clone_from(&probe);
        s.no_camera_reset = !reset;
        s.ask(&mut game, ask, flags, Instant::now(), &mut swap_say(probe.as_deref()))
    }

    fn swap_state(&mut self) -> body::State {
        swap().state()
    }

    fn body_reading(&mut self) -> body::Reading {
        body::read(&mut crate::mp::game::Live(&self.0.body))
    }
}

/// Once per tick: the true swap's ped being made looked at; after a change
/// of the player's ped the wardrobe forgets what the trainer took off and a
/// look (they were the other ped's).
fn swap_tick(armed: &Armed, now: Instant) {
    {
        use crate::mp::game::Game as _;
        let mut g = crate::mp::game::Live(&armed.body);
        let model = g.player_entity().and_then(|p| g.entity_model(p)).unwrap_or(0);
        PLAYER_MODEL.store(model, std::sync::atomic::Ordering::Relaxed);
    }
    let changed = {
        let mut s = swap();
        if s.state().busy {
            let asker = s.asker.clone();
            s.tick(&mut crate::mp::game::Live(&armed.body), now, &mut swap_say(asker.as_deref()));
        }
        std::mem::take(&mut s.changed)
    };
    if changed {
        if let Some(st) = state().as_mut() {
            st.wardrobe = clothes::Wardrobe::default();
        }
        tracing::info!("trainer: the player's ped changed: what the trainer took off and a look are forgotten");
    }
}

/// The map waypoint as the game keeps it: its object, whether one is set
/// and where (`palmline_game::waypoint`, read from memory, nothing
/// called). `None` before [`start`], where the waypoint's code
/// (`title_code::WAYPOINT`) did not pass its check, or while it cannot be
/// read. For the trainer's and multiplayer's use; the place is
/// [`Waypoint::place`].
pub(crate) fn waypoint() -> Option<Waypoint> {
    let a = ARMED.get()?;
    if !tc::WAYPOINT.iter().all(|name| a.code.iter().any(|(n, _)| n == name)) {
        return None;
    }
    palmline_game::waypoint::read(a.base, live::peek)
}

/// How often the GPS route is read and handed to the layer's band on the
/// road (`palmline_gpu::gps_line`).
const GPS_ROUTE_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// Every [`GPS_ROUTE_EVERY`]: the game's GPS route to the waypoint
/// (`palmline_game::gps_route`, read from memory, nothing called) handed to
/// the layer, which draws it on the road; none where its code
/// (`title_code::GPS_ROUTE`) did not pass its check, it cannot be read, or
/// the band is not wanted.
fn gps_route_handed(a: &Armed, now: Instant) {
    static LAST: Mutex<Option<(Instant, Vec<palmline_game::gps_route::Point>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if last.as_ref().is_some_and(|(at, _)| now.duration_since(*at) < GPS_ROUTE_EVERY) {
        return;
    }
    let (at, points) = last.get_or_insert_with(|| (now, Vec::new()));
    *at = now;
    let had = !points.is_empty();
    let checked = tc::GPS_ROUTE.iter().all(|name| a.code.iter().any(|(n, _)| n == name));
    if !checked || !palmline_gpu::gps_line::wanted() || !palmline_game::gps_route::read(a.base, 0, live::peek_into, points) {
        points.clear();
    }
    if had || !points.is_empty() {
        palmline_gpu::gps_line::set_route(points);
    }
}

/// Checks what the trainer calls against the image at `base` (`size` bytes
/// mapped) and arms it, and the probe when `PALMLINE_TRAINER_PROBE` asks.
/// Call once before the title runs, after `hooks::reflex` and the mod host.
pub fn start(blake3_hex: &str, base: usize, size: usize) {
    let tick = crate::hooks::ingame_tick_hooked();
    let mut calls = HashMap::new();
    let mut list = Vec::new();
    let mut candidates = Vec::new();
    let mut functions = Vec::new();
    let mut code = Vec::new();
    let mut player_vehicle = None;
    let mut problems = Vec::new();
    let table = match crate::hooks::verified_commands(blake3_hex, base, size) {
        Ok(verified) => {
            for v in verified {
                calls.insert(v.hash, (v.name, v.address));
                list.push(v.hash);
            }
            true
        }
        Err(e) => {
            problems.push(e.clone());
            false
        }
    };
    // SAFETY: the image is mapped at `base` for `size` bytes, readable, and
    // no title code runs yet that could change it.
    let read = |rva: usize, len: usize| -> Option<&'static [u8]> {
        (rva.checked_add(len)? <= size).then(|| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, len) })
    };
    if let Some(t) = c::commands(blake3_hex).filter(|_| table) {
        for cand in t.candidates {
            match c::verify_one(cand, &read) {
                Ok(()) => {
                    calls.insert(cand.hash, (cand.name, base + cand.handler));
                    candidates.push(cand.hash);
                }
                Err(e) => problems.push(e.to_string()),
            }
        }
        for f in t.functions {
            match c::verify_function(f, &read) {
                Ok(()) => functions.push((f.name, base + f.rva)),
                Err(e) => problems.push(e.to_string()),
            }
        }
        player_vehicle = t.player_vehicle_global.filter(|&g| g % 8 == 0 && g + 8 <= size).map(|g| base + g);
    }
    let code_total = tc::build(blake3_hex).map_or(0, |b| b.code.len());
    for entry in tc::build(blake3_hex).map_or(&[][..], |b| b.code) {
        match tc::verify_code(entry, &read) {
            Ok(()) => code.push((entry.name, base + entry.rva)),
            Err(e) => problems.push(e.to_string()),
        }
    }
    let at = |name: &str| code.iter().find(|(n, _)| *n == name).map(|&(_, a)| a);
    if let (Some(run), Some(copy), Some(nothing)) = (at(tc::TASK_QUEUE), at(tc::CLOSURE_COPY), at(tc::EMPTY_FUNCTION)) {
        phase::arm(run, copy, nothing);
    }
    let function_names = functions.iter().chain(&code).map(|(n, _)| *n).collect();
    let body = crate::mp::game::Armed { base, calls: calls.clone(), code: code.clone(), player_vehicle, problems: Vec::new() };
    let armed = Armed { base, size, calls, list, candidates, table, tick, functions, code, function_names, player_vehicle, body };
    let support = support_of(&armed);
    let live: Vec<String> = Feature::ALL.iter().filter(|f| f.missing(&support).is_none()).map(|f| format!("{f:?}")).collect();
    let runs = if live.is_empty() { "nothing runs in this build".to_owned() } else { format!("{} run when asked", live.join(", ")) };
    tracing::info!(
        "trainer: {runs} ({} commands and {} candidates checked, {} of {} functions, {} of {code_total} pieces of title code){}",
        armed.list.len(),
        armed.calls.len() - armed.list.len(),
        armed.functions.len(),
        c::commands(blake3_hex).map_or(0, |t| t.functions.len()),
        armed.code.len(),
        if problems.is_empty() { String::new() } else { format!("; not taken: {}", problems.join("; ")) }
    );
    if !tick {
        tracing::warn!("trainer: the in-game tick is not hooked for this build: no trainer action runs");
    }
    *state() = Some(jobs::State::default());
    let wanted = std::env::var("PALMLINE_TRAINER_PROBE").ok();
    if let Some(value) = wanted.as_deref().map(str::trim).filter(|v| !v.is_empty() && *v != "0") {
        match probe::parse_steps(value) {
            Ok(steps) if tick && table => {
                tracing::info!(
                    "trainer probe (PALMLINE_TRAINER_PROBE={value}): steps {} after each in-game tick, once a player is there, {} s apart",
                    steps.iter().map(|s| s.label()).collect::<Vec<_>>().join(", "),
                    probe::GAP.as_secs()
                );
                *PROBE.lock().unwrap_or_else(PoisonError::into_inner) = Some(probe::Probe::new(steps));
            }
            Ok(_) => tracing::warn!("trainer probe (PALMLINE_TRAINER_PROBE={value}): not run: no checked commands or no in-game tick"),
            Err(e) => tracing::warn!("trainer probe (PALMLINE_TRAINER_PROBE={value}): not run: {e}"),
        }
    }
    let _ = ARMED.set(armed);
}

fn support_of(a: &Armed) -> Support<'_> {
    Support { tick: a.tick, table: a.table, commands: &a.list, candidates: &a.candidates, functions: &a.function_names }
}

/// Why `feature` does not run in this session; `None`: it runs. Before
/// [`start`] (or without it), nothing runs.
pub(crate) fn missing(feature: Feature) -> Option<Missing> {
    match ARMED.get() {
        Some(a) => feature.missing(&support_of(a)),
        None => feature.missing(&Support::default()),
    }
}

/// What the pages show beside the rows: the toggles, the switch, the
/// pieces of the last reading.
fn now_state() -> pages::Now {
    let (god, seat_after) = {
        let q = queue();
        (q.god, q.seat_after)
    };
    let (pieces, vehicles, look, no_outfits) = state().as_ref().map_or((None, None, None, Vec::new()), |s| {
        (s.wardrobe.rows(), s.vehicles.clone(), s.wardrobe.look.as_ref().map(|l| (l.model, l.index, l.count)), s.no_outfits.clone())
    });
    let body = swap().state().now.map(|k| k.model);
    let player = base_model();
    pages::Now { god, seat_after, no_nudity: palmline_hle::settings::no_nudity_on(), pieces, vehicles, look, body, player, no_outfits }
}

/// From any thread, when the F2 menu opens: the vehicle page's list read
/// again (it shows in the open menu once it is read).
pub(crate) fn menu_opens() {
    ask_for_vehicles();
}

/// The vehicle page's list read again: the game's own list by a job where
/// its code passed the check; else (and where the job cannot read it) the
/// cheat vehicles the game knows as vehicles now, at the next tick. Nothing
/// where spawning does not run at all.
fn ask_for_vehicles() {
    if missing(Feature::Spawn).is_some() {
        return;
    }
    match missing(Feature::VehicleCatalog) {
        None => push_job(Job::Vehicles, None),
        Some(m) => {
            let why = match m {
                Missing::Failed(name) => format!("{name} did not pass its byte check"),
                other => format!("the vehicle list does not run in this build ({other:?})"),
            };
            if let Some(s) = state().as_mut() {
                s.vehicles_fallback = Some(why);
            }
        }
    }
}

/// The cheat vehicles the game knows as vehicles now (`IS_MODEL_A_VEHICLE`
/// says 1): the vehicle page's list where the game's own cannot be read.
fn known_cheat_vehicles(game: &mut dyn Game) -> Vec<palmline_game::models::CheatVehicle> {
    let mut known = Vec::new();
    for v in palmline_game::models::CHEAT_VEHICLES {
        if game.call(c::IS_MODEL_A_VEHICLE, &[v.hash], 1).map(|r| r[0] & 0xFF) == Some(1) {
            known.push(*v);
        }
    }
    known
}

/// When a job (or the menu) asked for it: the cheat vehicles the game knows
/// listed in place of the game's own list; why the game's list is not read
/// said once a session.
fn vehicles_fallback(game: &mut dyn Game, state: &mut jobs::State, say: &mut dyn FnMut(String)) {
    let Some(why) = state.vehicles_fallback.take() else { return };
    let known = known_cheat_vehicles(game);
    if !state.fallback_said {
        state.fallback_said = true;
        say(format!(
            "vehicle list: the game's own list is not read ({why}); the vehicle page lists the cheat vehicles the game knows as vehicles now: {} of {} (said once)",
            known.len(),
            palmline_game::models::CHEAT_VEHICLES.len()
        ));
    }
    state.set_vehicles(catalog::List::Known(known));
}

/// A new reading of what the player wears, for the pages the next time
/// they are built (asked when the F2 menu opens).
fn ask_for_a_reading() {
    if missing(Feature::ClothesPiece).is_none() {
        push_job(Job::Peek, None);
    }
}

/// Whether the trainer took `piece` off and it is not back yet.
fn taken(piece: Piece) -> bool {
    state().as_ref().is_some_and(|s| s.wardrobe.is_taken(piece))
}

/// From any thread: runs the action `id` (a menu row's, or a slot's after
/// `palmline:`) at the next in-game tick; a toggle turns at once. An error
/// says at once why not.
pub(crate) fn queue_action(id: &str) -> Result<(), String> {
    queue_parsed(Action::parse(id).ok_or_else(|| palmline_core::i18n::format("trainer.error.unknown", &[&id]))?)
}

/// [`queue_action`] for an action already made.
fn queue_parsed(action: Action) -> Result<(), String> {
    if let Some(m) = missing(action.feature()) {
        return Err(pages::why(action.feature(), &m));
    }
    // "Clothes off" keeps the underwear on; a single piece may be underwear.
    let takes_off = match action {
        Action::Piece(p) => !taken(p),
        _ => false,
    };
    if takes_off && palmline_hle::settings::no_nudity_on() {
        return Err(palmline_core::i18n::text("trainer.why.no_nudity").to_owned());
    }
    if action == Action::RefreshVehicles {
        tracing::info!("trainer: the vehicle list is read again");
        ask_for_vehicles();
        return Ok(());
    }
    let mut q = queue();
    match action {
        Action::GodMode => {
            q.god = !q.god;
            // Turned back before the tick: nothing to say.
            match q.asked.iter().position(|a| *a == Action::GodMode) {
                Some(i) => {
                    q.asked.remove(i);
                }
                None => q.asked.push(action),
            }
            return Ok(());
        }
        Action::SeatAfterSpawn => {
            q.seat_after = !q.seat_after;
            tracing::info!("trainer: sit in a spawned vehicle {}", if q.seat_after { "on" } else { "off" });
            return Ok(());
        }
        _ => {}
    }
    if q.asked.len() >= QUEUE_MAX {
        return Err(palmline_core::i18n::text("trainer.error.full").to_owned());
    }
    q.asked.push(action);
    Ok(())
}

/// The character page as the F2 menu shows it, for the bridge
/// (`crate::bridge`) that gives it to the built-in mod menu by Raxu: the
/// page's name and its rows, in the player's language.
pub(crate) fn character_page() -> (String, Vec<pages::BridgeRow>) {
    (palmline_core::i18n::text("trainer.page.character").to_owned(), pages::bridge_rows(&missing, &now_state(), &characters()))
}

/// The characters the bridge offers: the story characters named by hand,
/// then those the game's files named (`crate::raxu_data::story_names`),
/// minors and chance matches left out (`palmline_game::models::characters`).
fn characters() -> Vec<palmline_game::models::Character> {
    let found = crate::raxu_data::story_names();
    palmline_game::models::characters(found.iter().map(String::as_str))
}

/// The action a bridge row asks with the model `choice` (empty for a row
/// without models), as the row's base character allows when `base` (the
/// model the player plays at heart) is known; `Err`: why not. A model
/// beside the story characters named by hand is taken only when the page
/// offers it now ([`characters`]).
pub(crate) fn character_action(row: &str, choice: &str, base: Option<u64>) -> Result<Action, String> {
    character_action_in(row, choice, base, &characters())
}

/// [`character_action`] with the characters offered.
fn character_action_in(row: &str, choice: &str, base: Option<u64>, offered: &[palmline_game::models::Character]) -> Result<Action, String> {
    use palmline_game::models::{STORY_MODELS, model_hash};
    use palmline_game::trainer::{Body, LOOK_BODY, Look};
    let unknown = || palmline_core::i18n::format("trainer.error.unknown", &[&row]);
    let only_for = |model: &str, who: &str| match base {
        Some(b) if b != model_hash(model) => Err(palmline_core::i18n::format("trainer.why.other_body", &[&who])),
        _ => Ok(()),
    };
    // A story character the game's files named, offered now (never a player's).
    let found = |choice: &str| offered.iter().find(|c| !c.known && !c.player && c.model == choice);
    match row {
        "look_undo" => Ok(Action::LookUndo),
        "body_undo" => Ok(Action::BodyUndo),
        "look_lucia" => {
            let who = STORY_MODELS.iter().find(|m| m.model == LOOK_BODY).map_or(LOOK_BODY, |m| m.who);
            only_for(LOOK_BODY, who)?;
            Look::of_model(choice)
                .map(Action::Look)
                .or_else(|| found(choice).map(|c| Action::LookModel(model_hash(&c.model))))
                .ok_or_else(|| palmline_core::i18n::format("trainer.error.unknown", &[&choice]))
        }
        _ => {
            let player = match row.strip_prefix("swap_").and_then(|who| Action::parse(&format!("body_{who}"))) {
                Some(Action::Body(b)) => b,
                _ => return Err(unknown()),
            };
            let story = STORY_MODELS.iter().find(|m| m.player && m.model == player.model()).ok_or_else(unknown)?;
            only_for(story.model, story.who)?;
            Body::of_model(choice)
                .filter(|&b| b != player)
                .map(Action::Body)
                .or_else(|| found(choice).map(|c| Action::BodyModel(model_hash(&c.model))))
                .ok_or_else(|| palmline_core::i18n::format("trainer.error.unknown", &[&choice]))
        }
    }
}

/// From any thread: a bridge row run with the model `choice`, queued as
/// [`queue_action`] queues it; any other row is refused, as an unknown one is.
pub(crate) fn queue_character(row: &str, choice: &str) -> Result<(), String> {
    queue_parsed(character_action(row, choice, base_model())?)
}

/// After each in-game tick, on the title's update thread: the actions asked
/// for since, the spawns whose model had its time, the upkeep's jobs, a
/// probe step, then the jobs handed to the game's task queue (with no
/// trainer lock held: the game may run them before the hand-off returns).
pub(crate) fn tick() {
    let Some(armed) = ARMED.get() else { return };
    let mut game = Handlers(armed);
    let now = Instant::now();
    gps_route_handed(armed, now);
    let stripping = state().as_ref().is_some_and(|s| s.wardrobe.strip.is_some());
    let looking = state().as_ref().is_some_and(|s| s.wardrobe.look.as_ref().is_some_and(|l| l.swap.is_some()));
    {
        let mut q = queue();
        run_queued(&mut game, &mut q, now, &mut |line| tracing::info!("trainer: {line}"));
        upkeep(&mut game, &mut q, now, palmline_hle::settings::no_nudity_on());
        if stripping && q.strip_at.is_none_or(|t| now >= t) {
            push_job(Job::StripStep, None);
            q.strip_at = Some(now + STRIP_EVERY);
        }
        if looking && q.look_at.is_none_or(|t| now >= t) {
            push_job(Job::LookStep, None);
            q.look_at = Some(now + STRIP_EVERY);
        }
    }
    if let Some(s) = state().as_mut() {
        vehicles_fallback(&mut game, s, &mut |line| tracing::info!("trainer: {line}"));
    }
    if let Some(p) = PROBE.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        p.tick(&mut game, now, &mut |line| tracing::info!("trainer probe: {line}"));
    }
    swap_tick(armed, now);
    if !waiting_jobs().is_empty() {
        phase::hand();
    }
    // A new vehicle list shows in the open F2 menu, with no trainer lock held
    // (the menu's lock comes first, then the pages take the trainer's).
    let changed = state().as_mut().is_some_and(|s| std::mem::take(&mut s.vehicles_changed));
    if changed {
        crate::modmenu::play_changed();
    }
}

/// On the game's task queue (`phase`): every job waiting, with the live
/// title functions. No tick lock is held here, and the callbacks the jobs
/// cause take none of the locks held here.
pub(crate) fn run_jobs() {
    let waiting = std::mem::take(&mut *waiting_jobs());
    if waiting.is_empty() {
        return;
    }
    let Some(mut live) = live::from_armed() else { return };
    let session = jobs::Session { no_nudity: palmline_hle::settings::no_nudity_on() };
    let mut guard = state();
    let state = guard.get_or_insert_with(jobs::State::default);
    let now = Instant::now();
    for q in waiting {
        let mut say = |line: String| match &q.probe {
            Some(step) => tracing::info!("trainer probe: {step}: {line}"),
            None => tracing::info!("trainer: {line}"),
        };
        jobs::run(&mut live, state, q.job, session, now, &mut say);
    }
}

/// God mode's refills and the "no nudity" guard's checks, when due; the
/// models of factory spawns let go.
fn upkeep(game: &mut dyn Game, q: &mut Queue, now: Instant, no_nudity: bool) {
    let due = |at: Option<Instant>| at.is_none_or(|t| now >= t);
    if q.god && due(q.refill_at) && game.runs(Feature::GodMode) {
        game.job(Job::GodRefill, None);
        q.refill_at = Some(now + REFILL_EVERY);
    }
    if no_nudity && due(q.guard_at) && game.runs(Feature::ClothesOn) {
        game.job(Job::Guard, None);
        q.guard_at = Some(now + GUARD_EVERY);
    }
    if live::refused_waiting() && due(q.retry_at) && game.runs(Feature::ClothesOn) {
        game.job(Job::RetryRefused, None);
        q.retry_at = Some(now + RETRY_EVERY);
    }
    let (due_now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut q.releases).into_iter().partition(|r| r.1 <= now);
    q.releases = later;
    for (model, _) in due_now {
        game.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[model], 0);
    }
}

/// The player's ped handle, or `None` while there is none.
fn player_ped(game: &mut dyn Game) -> Option<[u64; 2]> {
    let r = game.call(c::PLAYER_PED_ID, &[], 2)?;
    (r[0] != 0 || r[1] != 0).then_some([r[0], r[1]])
}

/// The ped's wanted level.
fn wanted_level(game: &mut dyn Game, ped: [u64; 2]) -> Option<i32> {
    game.call(c::GET_WANTED_LEVEL, &[ped[0], ped[1]], 1).map(|r| r[0] as u32 as i32)
}

fn action_name(a: &Action) -> String {
    match a {
        Action::Spawn(v) => format!("spawn {}", v.id()),
        a => a.id(),
    }
}

/// The job an action is, for those that are one.
fn job_of(a: Action, god: bool) -> Option<Job> {
    Some(match a {
        Action::Heal => Job::Heal,
        Action::GodMode => Job::God(god),
        Action::Seat => Job::Seat,
        Action::ClothesOff => Job::ClothesOff,
        Action::ClothesOn => Job::ClothesOn,
        Action::Piece(p) => Job::Piece(p),
        Action::Look(l) => Job::Look { model: palmline_game::models::model_hash(l.model()), outfit: None },
        Action::LookModel(model) => Job::Look { model, outfit: None },
        Action::LookUndo => Job::LookUndo,
        Action::ClearWanted
        | Action::Spawn(_)
        | Action::SeatAfterSpawn
        | Action::RefreshVehicles
        | Action::Body(_)
        | Action::BodyModel(_)
        | Action::BodyUndo => return None,
    })
}

/// A body row's or slot's ask (`action`): the player (whoever it is) into
/// a new ped of the model `to`, or (`None`) the own model back; both ways (`body`).
fn body_asked(game: &mut dyn Game, action: Action, to: Option<u64>, say: &mut dyn FnMut(String)) {
    let ask = to.map_or(body::Ask::Back, body::Ask::To);
    say(format!("{}: a true change of the model both ways (CHANGE_PLAYER_PED, the peds made by the spawn queue)", action.id()));
    let _ = game.swap(ask, body::FLAGS, true, None);
}

/// Runs what was asked, and the spawns that are due; says each to `say`.
fn run_queued(game: &mut dyn Game, q: &mut Queue, now: Instant, say: &mut dyn FnMut(String)) {
    for action in std::mem::take(&mut q.asked) {
        if let Some(job) = job_of(action, q.god) {
            say(format!("{}: queued for the game's task queue", jobs::name(job)));
            game.job(job, None);
            continue;
        }
        let Some(ped) = player_ped(game) else {
            say(format!("{}: not run: no player in the game", action_name(&action)));
            continue;
        };
        match action {
            Action::ClearWanted => {
                say("clear the wanted level: GET_WANTED_LEVEL, SET_WANTED_LEVEL(player, 0), GET_WANTED_LEVEL".to_owned());
                let before = wanted_level(game, ped);
                let set = game.call(c::SET_WANTED_LEVEL, &[ped[0], ped[1], command::int(0)], 0);
                let after = wanted_level(game, ped);
                match (before, set, after) {
                    (Some(b), Some(_), Some(a)) => say(format!("wanted level {b} -> {a}")),
                    _ => say("the wanted level was not changed: a command is not checked".to_owned()),
                }
            }
            Action::Spawn(v) => {
                if q.spawns.len() >= QUEUE_MAX {
                    say(format!("spawn {}: not run: {QUEUE_MAX} spawns already wait", v.id()));
                    continue;
                }
                let vehicle = game.call(c::IS_MODEL_A_VEHICLE, &[v.hash], 1).map(|r| r[0] & 0xFF);
                say(format!(
                    "spawn {}: IS_MODEL_A_VEHICLE({:#018x}) says {vehicle:?} before it is asked for; REQUEST_MODEL, then looked at every {} ms, at most {SPAWN_TRIES} times",
                    v.id(),
                    v.hash,
                    SPAWN_AFTER.as_millis()
                ));
                game.call(c::REQUEST_MODEL, &[v.hash], 0);
                q.spawns.push((action, v.hash, now + SPAWN_AFTER, 0));
            }
            Action::Body(b) => body_asked(game, action, Some(palmline_game::models::model_hash(b.model())), say),
            Action::BodyModel(model) => body_asked(game, action, Some(model), say),
            Action::BodyUndo => body_asked(game, action, None, say),
            _ => {}
        }
    }
    let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut q.spawns).into_iter().partition(|s| s.2 <= now);
    q.spawns = waiting;
    for (action, model, _, tries) in due {
        if player_ped(game).is_none() {
            say(format!("{}: not run: no player in the game", action_name(&action)));
            game.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[model], 0);
            continue;
        }
        let vehicle = game.call(c::IS_MODEL_A_VEHICLE, &[model], 1).map(|r| r[0] & 0xFF);
        if vehicle != Some(1) {
            if tries + 1 < SPAWN_TRIES {
                q.spawns.push((action, model, now + SPAWN_AFTER, tries + 1));
                continue;
            }
            let waited = SPAWN_AFTER.as_secs_f32() * SPAWN_TRIES as f32;
            say(format!(
                "{}: not made: the game does not know {model:#018x} as a vehicle {waited:.1} s after it was asked for (IS_MODEL_A_VEHICLE says {vehicle:?}): not here now, or not in this game",
                action_name(&action)
            ));
            game.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[model], 0);
            continue;
        }
        if tries > 0 {
            say(format!("{}: the game knows {model:#018x} as a vehicle after {} looks", action_name(&action), tries + 1));
        }
        if game.runs(Feature::SeatInVehicle) {
            say(format!("{}: the game's vehicle factory, on the task queue", action_name(&action)));
            game.job(Job::Spawn { model, seat: q.seat_after }, None);
            q.releases.push((model, now + RELEASE_AFTER));
            continue;
        }
        say(format!("{}: the game's vehicle-cheat spawn of {model:#018x}", action_name(&action)));
        let spawned = game.spawn_helper(model);
        game.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[model], 0);
        say(if spawned {
            format!("{}: asked; in front of the player unless the model was not loaded yet (then ask again)", action_name(&action))
        } else {
            format!("{}: not run: the spawn function is not checked", action_name(&action))
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use palmline_game::models::{CHEAT_VEHICLES, model_hash};

    /// A stand-in game: answers by hash, records every call and job.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub answers: HashMap<u64, Vec<u64>>,
        pub calls: Vec<(u64, Vec<u64>)>,
        pub spawned: Vec<u64>,
        pub unchecked: Vec<u64>,
        pub helper: bool,
        pub vehicle: u64,
        /// The features that run (the factory, the jobs).
        pub live: Vec<Feature>,
        pub jobs: Vec<(Job, Option<String>)>,
        pub last: Option<usize>,
        pub worn: Option<Worn>,
        pub god: Vec<bool>,
        /// The vehicle page's list, and how often it was asked for.
        pub vehicles: Option<catalog::List>,
        pub vehicles_asked: u32,
        /// Memory by address (each piece read whole or not at all), and the
        /// image's base and size within it.
        pub memory: Vec<(usize, Vec<u8>)>,
        pub image: Option<(usize, usize)>,
        /// Title code that did not pass its check.
        pub code_missing: Vec<&'static str>,
        /// The swaps asked, and what they give.
        pub swaps: Vec<(body::Ask, body::Flags, bool, Option<String>)>,
        pub swap_refused: Option<String>,
        pub swap_state: body::State,
        pub body: body::Reading,
    }

    impl Fake {
        pub(crate) fn with_player() -> Fake {
            let mut f = Fake { helper: true, ..Fake::default() };
            f.answers.insert(c::PLAYER_PED_ID, vec![0xAAAA, 0x0001_0002]);
            f
        }

        pub(crate) fn called(&self, hash: u64) -> Vec<Vec<u64>> {
            self.calls.iter().filter(|(h, _)| *h == hash).map(|(_, a)| a.clone()).collect()
        }

        pub(crate) fn queued(&self) -> Vec<Job> {
            self.jobs.iter().map(|(j, _)| *j).collect()
        }
    }

    impl Game for Fake {
        fn call(&mut self, hash: u64, args: &[u64], _n: usize) -> Option<[u64; command::MAX_RESULTS]> {
            if self.unchecked.contains(&hash) {
                return None;
            }
            self.calls.push((hash, args.to_vec()));
            if hash == c::SET_WANTED_LEVEL {
                self.answers.insert(c::GET_WANTED_LEVEL, vec![args[2]]);
            }
            let mut out = [0u64; command::MAX_RESULTS];
            if let Some(a) = self.answers.get(&hash) {
                out[..a.len()].copy_from_slice(a);
            }
            Some(out)
        }

        fn handshake(&mut self, hash: u64) -> Option<u64> {
            (!self.unchecked.contains(&hash)).then_some(hash)
        }

        fn spawn_helper(&mut self, model: u64) -> bool {
            if self.helper {
                self.spawned.push(model);
            }
            self.helper
        }

        fn player_vehicle(&mut self) -> Option<u64> {
            Some(self.vehicle)
        }

        fn runs(&mut self, feature: Feature) -> bool {
            self.live.contains(&feature)
        }

        fn job(&mut self, job: Job, probe: Option<String>) {
            self.jobs.push((job, probe));
        }

        fn last_vehicle(&mut self) -> Option<usize> {
            self.last
        }

        fn worn(&mut self) -> Option<Worn> {
            self.worn.clone()
        }

        fn set_god(&mut self, on: bool) {
            self.god.push(on);
        }

        fn ask_for_vehicles(&mut self) {
            self.vehicles_asked += 1;
        }

        fn vehicles(&mut self) -> Option<catalog::List> {
            self.vehicles.clone()
        }

        fn waypoint(&mut self) -> Option<Waypoint> {
            if tc::WAYPOINT.iter().any(|n| self.code_missing.contains(n)) {
                return None;
            }
            let base = self.image?.0;
            palmline_game::waypoint::read(base, |at, n| {
                let mut b = [0u8; 8];
                self.peek_at(at, &mut b[..n.min(8)]).then(|| u64::from_le_bytes(b))
            })
        }

        fn image(&mut self) -> Option<(usize, usize)> {
            self.image
        }

        fn code_checked(&mut self, name: &str) -> bool {
            self.image.is_some() && !self.code_missing.contains(&name)
        }

        fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool {
            self.peek_at(address, buf)
        }

        fn region_after(&mut self, from: usize, below: usize) -> Option<(usize, usize)> {
            let (base, size) = self.image.unwrap_or((0, 0));
            let mut pieces: Vec<(usize, usize)> = self.memory.iter().map(|(a, b)| (*a, a + b.len())).filter(|&(a, _)| a < base || a >= base + size).collect();
            pieces.sort_unstable();
            pieces.into_iter().filter(|&(_, end)| end > from).map(|(a, end)| (a.max(from), end.min(below))).find(|&(a, end)| a < end).map(|(a, end)| (a, end - a))
        }

        fn has_command(&mut self, hash: u64) -> bool {
            !self.unchecked.contains(&hash)
        }

        fn swap(&mut self, ask: body::Ask, flags: body::Flags, reset: bool, probe: Option<String>) -> Result<(), String> {
            self.swaps.push((ask, flags, reset, probe));
            self.swap_refused.clone().map_or(Ok(()), Err)
        }

        fn swap_state(&mut self) -> body::State {
            self.swap_state
        }

        fn body_reading(&mut self) -> body::Reading {
            self.body
        }
    }

    impl Fake {
        /// `buf.len()` bytes at `at` from one piece of [`Fake::memory`].
        fn peek_at(&self, at: usize, buf: &mut [u8]) -> bool {
            for (start, bytes) in &self.memory {
                if at >= *start && at + buf.len() <= start + bytes.len() {
                    buf.copy_from_slice(&bytes[at - start..at - start + buf.len()]);
                    return true;
                }
            }
            false
        }
    }

    fn go(game: &mut Fake, q: &mut Queue, now: Instant) -> Vec<String> {
        let mut lines = Vec::new();
        run_queued(game, q, now, &mut |l| lines.push(l));
        lines
    }

    #[test]
    fn clearing_the_wanted_level_sets_0_for_the_players_ped_and_reads_it_back() {
        let mut game = Fake::with_player();
        game.answers.insert(c::GET_WANTED_LEVEL, vec![3]);
        let mut q = Queue::default();
        q.asked.push(Action::ClearWanted);
        let lines = go(&mut game, &mut q, Instant::now());
        assert_eq!(game.called(c::SET_WANTED_LEVEL), [vec![0xAAAA, 0x0001_0002, 0]]);
        assert_eq!(lines.last().map(String::as_str), Some("wanted level 3 -> 0"));
    }

    #[test]
    fn a_spawn_asks_for_the_model_then_spawns_after_its_wait_and_lets_it_go() {
        let mut game = Fake::with_player();
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![1]);
        let comet = Action::parse("spawn_comet").unwrap();
        let mut q = Queue::default();
        q.asked.push(comet);
        let t0 = Instant::now();
        let mut lines = go(&mut game, &mut q, t0);
        assert_eq!(game.called(c::REQUEST_MODEL), [vec![model_hash("comet")]]);
        assert!(game.spawned.is_empty(), "not before the model had its time");
        lines.extend(go(&mut game, &mut q, t0 + SPAWN_AFTER / 2));
        assert!(game.spawned.is_empty());
        lines.extend(go(&mut game, &mut q, t0 + SPAWN_AFTER));
        assert_eq!(game.spawned, [model_hash("comet")]);
        assert_eq!(game.called(c::SET_MODEL_AS_NO_LONGER_NEEDED), [vec![model_hash("comet")]]);
        assert!(q.spawns.is_empty());
        assert!(lines.iter().any(|l| l.contains("vehicle-cheat spawn")), "{lines:?}");
    }

    #[test]
    fn with_the_factory_a_spawn_is_a_job_and_its_model_is_let_go_later() {
        let mut game = Fake { live: vec![Feature::SeatInVehicle], ..Fake::with_player() };
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![1]);
        let mut q = Queue { seat_after: true, ..Queue::default() };
        q.asked.push(Action::parse("spawn_comet").unwrap());
        let t0 = Instant::now();
        go(&mut game, &mut q, t0);
        go(&mut game, &mut q, t0 + SPAWN_AFTER);
        assert!(game.spawned.is_empty(), "not the cheat's spawn");
        assert_eq!(game.queued(), [Job::Spawn { model: model_hash("comet"), seat: true }]);
        assert!(game.called(c::SET_MODEL_AS_NO_LONGER_NEEDED).is_empty(), "the job needs it still");
        upkeep(&mut game, &mut q, t0 + SPAWN_AFTER + RELEASE_AFTER, false);
        assert_eq!(game.called(c::SET_MODEL_AS_NO_LONGER_NEEDED), [vec![model_hash("comet")]]);
        assert!(q.releases.is_empty());
    }

    #[test]
    fn the_jobs_actions_go_to_the_task_queue_without_a_command() {
        let mut game = Fake::default();
        let mut q = Queue { god: true, ..Queue::default() };
        let piece = Piece { hash: 0x1234, outfit: false };
        let mandy = palmline_game::trainer::Look::Mandy;
        q.asked.extend([
            Action::Heal,
            Action::GodMode,
            Action::Seat,
            Action::ClothesOff,
            Action::ClothesOn,
            Action::Piece(piece),
            Action::Look(mandy),
            Action::LookUndo,
            Action::LookModel(model_hash("cs_bert")),
        ]);
        let lines = go(&mut game, &mut q, Instant::now());
        let look = Job::Look { model: model_hash("cs_mandy"), outfit: None };
        let bert = Job::Look { model: model_hash("cs_bert"), outfit: None };
        assert_eq!(game.queued(), [Job::Heal, Job::God(true), Job::Seat, Job::ClothesOff, Job::ClothesOn, Job::Piece(piece), look, Job::LookUndo, bert]);
        assert!(game.calls.is_empty(), "no player check: the job does its own");
        assert_eq!(lines[0], "heal: queued for the game's task queue");
    }

    #[test]
    fn a_body_row_asks_the_swap_for_whoever_plays_and_its_undo_asks_back() {
        use palmline_game::trainer::Body;
        let mut game = Fake::with_player();
        game.body = body::Reading { model: Some(model_hash("player_story000_00")), ..body::Reading::default() };
        let mut q = Queue::default();
        let bert = model_hash("cs_bert");
        q.asked.extend([Action::Body(Body::Mandy), Action::BodyUndo, Action::Body(Body::Jason), Action::BodyModel(bert)]);
        let lines = go(&mut game, &mut q, Instant::now());
        let asks: Vec<body::Ask> = game.swaps.iter().map(|s| s.0).collect();
        assert_eq!(
            asks,
            [body::Ask::To(model_hash("cs_mandy")), body::Ask::Back, body::Ask::To(model_hash("player_story000_01")), body::Ask::To(bert)],
            "{lines:?}"
        );
        assert!(game.swaps.iter().all(|s| s.1 == body::FLAGS && s.2 && s.3.is_none()));
        assert!(game.jobs.is_empty());
    }

    #[test]
    fn a_found_character_runs_only_while_the_page_offers_it() {
        use palmline_game::models::characters;
        let offered = characters(["cs_bert", "cs_kid", "cs_lucia"]);
        let (lucia, jason, bert) = (Some(model_hash("player_story000_00")), Some(model_hash("player_story000_01")), model_hash("cs_bert"));
        let act = |row: &str, choice: &str, base: Option<u64>| character_action_in(row, choice, base, &offered);
        assert_eq!(act("swap_lucia", "cs_bert", lucia), Ok(Action::BodyModel(bert)));
        assert_eq!(act("swap_jason", "cs_bert", jason), Ok(Action::BodyModel(bert)));
        assert!(act("swap_jason", "cs_bert", lucia).is_err(), "Jason's row while Lucia plays");
        assert_eq!(act("look_lucia", "cs_bert", lucia), Ok(Action::LookModel(bert)));
        assert!(act("look_lucia", "cs_bert", jason).is_err());
        assert_eq!(act("swap_lucia", "cs_lucia", lucia), Ok(Action::BodyModel(model_hash("cs_lucia"))), "another model of hers");
        // Not offered: a child's model, one not found, a player's model by another name.
        for choice in ["cs_kid", "cs_wyman", "CS_BERT", "player_story000_00"] {
            assert!(act("swap_lucia", choice, lucia).is_err(), "{choice}");
            assert!(act("look_lucia", choice, lucia).is_err(), "{choice}");
        }
        // The hand-written ones stay their own actions.
        assert_eq!(act("swap_lucia", "cs_mandy", lucia), Ok(Action::Body(palmline_game::trainer::Body::Mandy)));
        // Without a list found, only those.
        assert!(character_action_in("swap_lucia", "cs_bert", lucia, &characters([])).is_err());
    }

    #[test]
    fn the_upkeep_refills_while_god_mode_is_on_and_guards_while_no_nudity_is() {
        let mut game = Fake { live: vec![Feature::GodMode, Feature::ClothesOn], ..Fake::default() };
        let mut q = Queue::default();
        let t0 = Instant::now();
        upkeep(&mut game, &mut q, t0, false);
        assert!(game.jobs.is_empty(), "both off");
        q.god = true;
        upkeep(&mut game, &mut q, t0, true);
        upkeep(&mut game, &mut q, t0 + REFILL_EVERY / 2, true);
        assert_eq!(game.queued(), [Job::GodRefill, Job::Guard]);
        upkeep(&mut game, &mut q, t0 + REFILL_EVERY, true);
        assert_eq!(game.queued(), [Job::GodRefill, Job::Guard, Job::GodRefill], "the guard once a second");
        upkeep(&mut game, &mut q, t0 + GUARD_EVERY, true);
        assert_eq!(game.queued().last(), Some(&Job::Guard));
        let mut game = Fake::default();
        upkeep(&mut game, &mut q, t0 + GUARD_EVERY * 5, true);
        assert!(game.jobs.is_empty(), "nothing for features that do not run");
    }

    #[test]
    fn nothing_spawns_without_a_player_or_for_a_model_the_game_never_knows() {
        let mut game = Fake::default();
        let mut q = Queue::default();
        q.asked.push(Action::Spawn(CHEAT_VEHICLES[0]));
        let lines = go(&mut game, &mut q, Instant::now());
        assert!(lines[0].contains("no player"));
        let mut game = Fake::with_player();
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![0]);
        q.asked.push(Action::Spawn(CHEAT_VEHICLES[0]));
        let t0 = Instant::now();
        let mut lines = go(&mut game, &mut q, t0);
        assert_eq!(game.called(c::REQUEST_MODEL).len(), 1, "asked for before it is judged");
        for i in 1..=SPAWN_TRIES {
            lines.extend(go(&mut game, &mut q, t0 + SPAWN_AFTER * i));
        }
        assert!(q.spawns.is_empty() && game.spawned.is_empty());
        assert_eq!(game.called(c::SET_MODEL_AS_NO_LONGER_NEEDED).len(), 1);
        assert!(lines.last().unwrap().contains("does not know"), "{lines:?}");
    }

    #[test]
    fn a_model_the_game_knows_only_after_it_was_asked_for_spawns() {
        let mut game = Fake { live: vec![Feature::SeatInVehicle], ..Fake::with_player() };
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![0]);
        let mut q = Queue::default();
        q.asked.push(Action::Spawn(CHEAT_VEHICLES[0]));
        let t0 = Instant::now();
        go(&mut game, &mut q, t0);
        go(&mut game, &mut q, t0 + SPAWN_AFTER);
        assert!(game.queued().is_empty(), "not known yet: looked at again later");
        assert_eq!(q.spawns.len(), 1);
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![1]);
        let lines = go(&mut game, &mut q, t0 + SPAWN_AFTER * 2);
        assert_eq!(game.queued(), [Job::Spawn { model: CHEAT_VEHICLES[0].hash, seat: false }]);
        assert!(lines.iter().any(|l| l.contains("after 2 looks")), "{lines:?}");
    }

    #[test]
    fn without_start_nothing_is_queued() {
        let e = queue_action("clear_wanted").unwrap_err();
        assert!(!e.is_empty());
        assert!(queue_action("heal").is_err());
        assert!(queue_action("fly").unwrap_err().contains("fly"));
        assert!(queue_action("refresh_vehicles").is_err());
        assert!(queue_action("spawn_0123456789abcdef").is_err(), "a model by its hash parses, and does not run without start");
    }

    #[test]
    fn where_the_games_list_is_not_read_the_known_cheat_vehicles_are_listed_and_why_is_said_once() {
        let mut game = Fake::with_player();
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![0]);
        let mut state = jobs::State::default();
        let mut lines = Vec::new();
        vehicles_fallback(&mut game, &mut state, &mut |l| lines.push(l));
        assert!(game.calls.is_empty() && state.vehicles.is_none(), "nothing asked: nothing done");
        state.vehicles_fallback = Some("localized text did not pass its byte check".to_owned());
        vehicles_fallback(&mut game, &mut state, &mut |l| lines.push(l));
        assert_eq!(game.called(c::IS_MODEL_A_VEHICLE).len(), CHEAT_VEHICLES.len());
        assert_eq!(state.vehicles, Some(catalog::List::Known(Vec::new())));
        assert!(state.vehicles_changed && state.vehicles_fallback.is_none());
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("localized text did not pass") && lines[0].contains("0 of 8"), "{lines:?}");
        // Again: the list is made again, the reason not said again.
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![1]);
        state.vehicles_fallback = Some("again".to_owned());
        vehicles_fallback(&mut game, &mut state, &mut |l| lines.push(l));
        assert_eq!(lines.len(), 1, "said once");
        assert_eq!(state.vehicles, Some(catalog::List::Known(CHEAT_VEHICLES.to_vec())));
    }

    #[test]
    fn a_vehicle_of_the_games_list_spawns_by_its_hash_on_the_same_path() {
        let mut game = Fake { live: vec![Feature::SeatInVehicle], ..Fake::with_player() };
        game.answers.insert(c::IS_MODEL_A_VEHICLE, vec![1]);
        let mut q = Queue::default();
        q.asked.push(Action::parse("spawn_0123456789abcdef").unwrap());
        let t0 = Instant::now();
        go(&mut game, &mut q, t0);
        assert_eq!(game.called(c::REQUEST_MODEL), [vec![0x0123_4567_89AB_CDEF]]);
        go(&mut game, &mut q, t0 + SPAWN_AFTER);
        assert_eq!(game.queued(), [Job::Spawn { model: 0x0123_4567_89AB_CDEF, seat: false }]);
    }
}
