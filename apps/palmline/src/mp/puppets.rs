//! Puppets: the other players' peds in this game, behind a trait so the way
//! they are made, moved and removed can be swapped once a ped-creation
//! command is confirmed.
//!
//! - [`LogOnly`] (the default): no ped is made; the session logs each
//!   remote player's interpolated place instead. No creation candidate is
//!   ever called.
//! - [`ByCommands`] (only with `PALMLINE_MP_CREATE=<candidate>`): the chosen
//!   candidate makes the ped (`super::create`), `SET_ENTITY_COORDS` and
//!   `SET_ENTITY_HEADING` move it every tick to the place the interpolation
//!   buffer gives, `GET_ENTITY_COORDS` reads it back, and the
//!   `DELETE_ENTITY` candidate removes it. The legs do not move (no walk
//!   task is known): the ped slides in its pose.
//! - [`ByQueue`] (only with `PALMLINE_MP_CREATE=queue`): the ped asked of
//!   the game's spawn queue without a script (`super::queue`), taken at a
//!   later try once its callback gave it; moved, read and removed as
//!   [`ByCommands`] does. With `PALMLINE_MP_WALK=1` it walks instead
//!   ([`Walker`]): `TASK_GO_TO_PLACE` (candidate) to the place the buffer
//!   gives, at a walk, run or sprint by how far behind it is, and placed by
//!   `SET_ENTITY_COORDS` only when it is more than [`WALK_PLACE`] m off.
//!   With `PALMLINE_MP_MOTION=1` as well, a walking puppet's motion state is
//!   forced to walk, run or sprint when its pace changes and to idle when it
//!   arrives (`FORCE_PED_MOTION_STATE`, candidate).
//! - [`ByDirect`] (only with `PALMLINE_MP_CREATE=direct`): the ped made at
//!   once without a script (`super::direct`), dressed in its model's own
//!   first outfit (put on by a later tick when its asset streams first);
//!   moved, read, removed and walked as [`ByQueue`]'s.

use std::collections::HashMap;

use palmline_game::commands as c;
use palmline_modhost::command;

use super::create::{self, Creator};
use super::direct::{self, OutfitId};
use super::game::Game;
use super::local;
use super::queue;

/// A puppet in the game.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Puppet {
    pub handle: [u64; 2],
    pub model: u64,
}

/// How puppets are made, moved, read and removed.
pub(crate) trait Puppets: Send {
    /// What this way is, for the log.
    fn name(&self) -> String;
    /// Whether this way makes puppets at all.
    fn makes(&self) -> bool;
    /// A puppet of `model` at `at` facing `heading`; `None` when none was made.
    fn create(&mut self, game: &mut dyn Game, model: u64, at: [f32; 3], heading: f32, say: &mut dyn FnMut(String)) -> Option<Puppet>;
    /// A puppet asked by an earlier [`Puppets::create`] that is there now, taken without asking
    /// again; `None` while there is none (what went wrong is left to the next try).
    fn poll(&mut self, _game: &mut dyn Game, _say: &mut dyn FnMut(String)) -> Option<Puppet> {
        None
    }
    /// Moves it.
    fn place(&mut self, game: &mut dyn Game, p: &Puppet, at: [f32; 3], heading: f32);
    /// Where it is; `None` when it is gone.
    fn read(&mut self, game: &mut dyn Game, p: &Puppet) -> Option<[f32; 3]>;
    /// Removes it.
    fn delete(&mut self, game: &mut dyn Game, p: Puppet, say: &mut dyn FnMut(String));
}

/// No puppets: the session logs the remote players' places.
pub(crate) struct LogOnly;

impl Puppets for LogOnly {
    fn name(&self) -> String {
        "none (no confirmed ped creation: remote players are logged, not shown)".to_owned()
    }

    fn makes(&self) -> bool {
        false
    }

    fn create(&mut self, _: &mut dyn Game, _: u64, _: [f32; 3], _: f32, _: &mut dyn FnMut(String)) -> Option<Puppet> {
        None
    }

    fn place(&mut self, _: &mut dyn Game, _: &Puppet, _: [f32; 3], _: f32) {}

    fn read(&mut self, _: &mut dyn Game, _: &Puppet) -> Option<[f32; 3]> {
        None
    }

    fn delete(&mut self, _: &mut dyn Game, _: Puppet, _: &mut dyn FnMut(String)) {}
}

/// Puppets by script commands, with one creation candidate.
pub(crate) struct ByCommands {
    pub creator: &'static Creator,
    /// `PALMLINE_MP_KEY`: the model key for the `key` shape.
    pub key: Option<u32>,
}

impl Puppets for ByCommands {
    fn name(&self) -> String {
        format!("by script commands, made by the unconfirmed candidate {} (PALMLINE_MP_CREATE)", self.creator.label())
    }

    fn makes(&self) -> bool {
        true
    }

    fn create(&mut self, game: &mut dyn Game, model: u64, at: [f32; 3], heading: f32, say: &mut dyn FnMut(String)) -> Option<Puppet> {
        if !game.has(self.creator.hash) {
            say(format!("puppet: {} is not checked in this build: none made", self.creator.label()));
            return None;
        }
        if !game.script_running() {
            say(format!("puppet: {} works only while a game script runs, and none runs here: not called, none made", self.creator.label()));
            return None;
        }
        let Some(args) = create::args(self.creator, model, create::key_for(model, self.key), at, heading) else {
            say(format!("puppet: no u32 key known for model {model:#018x} (set PALMLINE_MP_KEY): none made"));
            return None;
        };
        say(format!("puppet: call {} with [{}]", self.creator.label(), hex(&args)));
        let r = game.call(self.creator.hash, &args, 1)?;
        say(format!("puppet: it gave [{}]", hex(&r)));
        let found = create::resolve(game, [r[0], r[1]], model, at, true, say);
        match found {
            Some(f) => {
                say(format!("puppet: made, {} (handle {:#x}:{:#x}) at {:?}", f.how, f.handle[0], f.handle[1], f.at));
                Some(Puppet { handle: f.handle, model })
            }
            None => {
                say("puppet: what came back is no entity near the place: none made".to_owned());
                None
            }
        }
    }

    fn place(&mut self, game: &mut dyn Game, p: &Puppet, at: [f32; 3], heading: f32) {
        place(game, p, at, heading);
    }

    fn read(&mut self, game: &mut dyn Game, p: &Puppet) -> Option<[f32; 3]> {
        read(game, p)
    }

    fn delete(&mut self, game: &mut dyn Game, p: Puppet, say: &mut dyn FnMut(String)) {
        delete(game, p, say);
    }
}

/// Puppets by the game's spawn queue, without a script. A try with no
/// request open asks one and makes nothing yet; every tick after it
/// ([`Puppets::poll`]) takes the ped its "created" callback gave (8 to 12
/// ticks later in the game), and the next try (the session tries again 10 s
/// later), when none came, drops the request and asks again. One request at a
/// time: a ped asked for one remote player may be taken by the next that
/// tries (it is moved to them at once).
#[derive(Default)]
pub(crate) struct ByQueue {
    /// The open request and its model.
    open: Option<(queue::Ticket, u64)>,
    /// Walking puppets (`PALMLINE_MP_WALK=1`); placed every tick without.
    pub(crate) walker: Option<Walker>,
}

impl ByQueue {
    /// Queue puppets, walking with a [`Walker`].
    pub(crate) fn with_walker(walker: Option<Walker>) -> ByQueue {
        ByQueue { open: None, walker }
    }
}

/// Further off than this (metres), a walking puppet is placed where it
/// belongs: it fell behind, or the player went where no path leads.
pub(crate) const WALK_PLACE: f32 = 3.0;
/// Nearer than this it has arrived: no new walk, its heading set.
const WALK_NEAR: f32 = 0.5;
/// A walk is asked again when its place moved this far, its pace changed,
/// or [`WALK_AGAIN`] ticks passed.
const WALK_MOVED: f32 = 0.5;
const WALK_AGAIN: u32 = 30;
/// A moving puppet walks to where its player will be this much later, so
/// it does not trail by the time its walk takes to answer.
const WALK_LEAD: f32 = 0.7;

/// How walking puppets are steered: per puppet the last walk asked.
#[derive(Default)]
pub(crate) struct Walker {
    walks: HashMap<[u64; 2], Walk>,
    /// `PALMLINE_MP_MOTION=1`: the motion state forced with the pace.
    pub(crate) motion: bool,
}

/// The motion state for a pace (1 walk, 2 run, 3 sprint; 0 idle).
fn motion_state(ratio: f32) -> u32 {
    if ratio >= 3.0 {
        c::MOTION_STATE_SPRINT
    } else if ratio >= 2.0 {
        c::MOTION_STATE_RUN
    } else if ratio >= 1.0 {
        c::MOTION_STATE_WALK
    } else {
        c::MOTION_STATE_IDLE
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Walk {
    to: Option<[f32; 3]>,
    ratio: f32,
    ticks: u32,
    /// The place it was given last and when: the player's speed.
    seen: Option<([f32; 3], std::time::Instant)>,
    velocity: [f32; 3],
    /// The motion state forced last (`PALMLINE_MP_MOTION=1`).
    forced: Option<u32>,
}

/// The pace for being `behind` metres behind, its player going `speed`
/// m/s: walk, run, sprint, whichever of the two asks more.
fn pace(behind: f32, speed: f32) -> f32 {
    let by_gap = if behind < 1.5 {
        1.0
    } else if behind < 2.5 {
        2.0
    } else {
        3.0
    };
    let by_speed = if speed < 2.2 {
        1.0
    } else if speed < 4.5 {
        2.0
    } else {
        3.0
    };
    f32::max(by_gap, by_speed)
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(&b).map(|(p, q)| (p - q) * (p - q)).sum::<f32>().sqrt()
}

impl Walker {
    /// Walking puppets; `motion`: their motion state forced with the pace.
    pub(crate) fn new(motion: bool) -> Walker {
        Walker { walks: HashMap::new(), motion }
    }

    /// `FORCE_PED_MOTION_STATE(ped, state, false, 0, false)` when it is not
    /// the state forced last (only with [`Walker::motion`]).
    fn force(motion: bool, w: &mut Walk, game: &mut dyn Game, p: &Puppet, state: u32) {
        if !motion || w.forced == Some(state) {
            return;
        }
        if game.call(c::FORCE_PED_MOTION_STATE, &[p.handle[0], p.handle[1], u64::from(state), 0, 0, 0], 1).is_some() {
            w.forced = Some(state);
        }
    }

    /// One tick of a puppet that should be at `at`, facing `heading`.
    fn steer(&mut self, game: &mut dyn Game, p: &Puppet, at: [f32; 3], heading: f32) {
        let w = self.walks.entry(p.handle).or_default();
        w.ticks = w.ticks.saturating_add(1);
        let clock = std::time::Instant::now();
        if let Some((was, then)) = w.seen {
            let dt = clock.duration_since(then).as_secs_f32();
            if dt >= 0.01 {
                let v = [(at[0] - was[0]) / dt, (at[1] - was[1]) / dt, 0.0];
                let speed = (v[0] * v[0] + v[1] * v[1]).sqrt();
                // A jump (a teleport, a new place) is no speed.
                w.velocity = if speed <= 12.0 { v } else { [0.0; 3] };
                w.seen = Some((at, clock));
            }
        } else {
            w.seen = Some((at, clock));
        }
        let Some(now) = read(game, p) else {
            place(game, p, at, heading);
            w.to = None;
            return;
        };
        let behind = distance(now, at);
        if behind > WALK_PLACE {
            place(game, p, at, heading);
            w.to = None;
            return;
        }
        let speed = (w.velocity[0] * w.velocity[0] + w.velocity[1] * w.velocity[1]).sqrt();
        let at = [at[0] + w.velocity[0] * WALK_LEAD, at[1] + w.velocity[1] * WALK_LEAD, at[2]];
        let behind = if speed > 0.3 { behind.max(WALK_NEAR) } else { behind };
        if behind < WALK_NEAR {
            if w.to.take().is_none() {
                game.call(c::SET_ENTITY_HEADING, &[p.handle[0], p.handle[1], command::float(heading)], 0);
            }
            Self::force(self.motion, w, game, p, c::MOTION_STATE_IDLE);
            return;
        }
        let ratio = pace(behind, speed);
        let due = w.to.is_none_or(|to| distance(to, at) > WALK_MOVED) || ratio != w.ratio || w.ticks >= WALK_AGAIN;
        if !due {
            return;
        }
        let [xy, z] = command::vec_slots(at);
        if game.call(c::TASK_GO_TO_PLACE, &[p.handle[0], p.handle[1], xy, z, command::float(ratio), command::float(0.0)], 0).is_none() {
            // Not checked in this build: placed as without walking.
            place(game, p, at, heading);
            return;
        }
        w.to = Some(at);
        w.ratio = ratio;
        w.ticks = 0;
        Self::force(self.motion, w, game, p, motion_state(ratio));
    }

    fn forget(&mut self, p: &Puppet) {
        self.walks.remove(&p.handle);
    }
}

impl Puppets for ByQueue {
    fn name(&self) -> String {
        "by the game's spawn queue without a script (PALMLINE_MP_CREATE=queue, unconfirmed), moved by script commands".to_owned()
    }

    fn makes(&self) -> bool {
        true
    }

    fn create(&mut self, game: &mut dyn Game, model: u64, at: [f32; 3], heading: f32, say: &mut dyn FnMut(String)) -> Option<Puppet> {
        if let Some((t, m)) = self.open.take() {
            let (heard, settled) = queue::settle(game, t, m);
            match settled {
                queue::Settled::Made { ped, handle, at: got } => {
                    say(format!("puppet: made by the queue, ped {ped:#x} (handle {:#x}:{:#x}) at {got:?}", handle[0], handle[1]));
                    return Some(Puppet { handle, model: m });
                }
                queue::Settled::Waiting => {
                    game.drop_queued(t);
                    say(format!("puppet: the queue gave no ped since the last try (wanted asked {} times): dropped, asked again", heard.asked));
                }
                queue::Settled::Failed(id) => say(format!("puppet: the queue gave up on request {id}: asked again")),
                queue::Settled::NotUsable { ped, why } => say(format!("puppet: the queue gave {ped:#x}, not taken ({why}): asked again")),
            }
        }
        match queue::ask(game, model, at, heading, &mut |l| say(format!("puppet: queue: {l}"))) {
            Ok(t) => {
                self.open = Some((t, model));
                say("puppet: asked of the spawn queue; taken once its callback gave it".to_owned());
            }
            Err(why) => say(format!("puppet: not asked of the spawn queue: {why}")),
        }
        None
    }

    fn poll(&mut self, game: &mut dyn Game, say: &mut dyn FnMut(String)) -> Option<Puppet> {
        let (t, m) = self.open?;
        let queue::Settled::Made { ped, handle, at } = queue::settle(game, t, m).1 else { return None };
        self.open = None;
        say(format!("puppet: made by the queue, ped {ped:#x} (handle {:#x}:{:#x}) at {at:?}", handle[0], handle[1]));
        Some(Puppet { handle, model: m })
    }

    fn place(&mut self, game: &mut dyn Game, p: &Puppet, at: [f32; 3], heading: f32) {
        match self.walker.as_mut() {
            Some(w) => w.steer(game, p, at, heading),
            None => place(game, p, at, heading),
        }
    }

    fn read(&mut self, game: &mut dyn Game, p: &Puppet) -> Option<[f32; 3]> {
        read(game, p)
    }

    fn delete(&mut self, game: &mut dyn Game, p: Puppet, say: &mut dyn FnMut(String)) {
        if let Some(w) = self.walker.as_mut() {
            w.forget(&p);
        }
        delete(game, p, say);
    }
}

/// Puppets made at once without a script (`super::direct`). A try makes
/// one in the same tick or none; an outfit whose asset streams first is put
/// on by a later tick ([`DRESS_TICKS`] at most).
#[derive(Default)]
pub(crate) struct ByDirect {
    /// Walking puppets (`PALMLINE_MP_WALK=1`); placed every tick without.
    pub(crate) walker: Option<Walker>,
    /// Outfits still to be put on, per puppet.
    dressing: HashMap<[u64; 2], Dressing>,
}

/// An outfit waiting for its asset.
#[derive(Debug, Clone, Copy)]
struct Dressing {
    ped: usize,
    outfit: u32,
    id: OutfitId,
    ticks: u32,
}

/// How many ticks a streaming outfit is waited for (about 10 s).
pub(crate) const DRESS_TICKS: u32 = 600;

impl ByDirect {
    /// Direct puppets, walking with a [`Walker`].
    pub(crate) fn with_walker(walker: Option<Walker>) -> ByDirect {
        ByDirect { walker, dressing: HashMap::new() }
    }

    /// A waiting outfit tried again; said once it is on or given up.
    fn dress(&mut self, game: &mut dyn Game, p: &Puppet) -> Option<String> {
        let d = self.dressing.get_mut(&p.handle)?;
        d.ticks += 1;
        let (ped, outfit, id, ticks) = (d.ped, d.outfit, d.id, d.ticks);
        let line = match direct::dress_later(game, ped, p.handle, p.model, &id) {
            Some(true) => format!("puppet: outfit {outfit:08x} put on after {ticks} ticks"),
            Some(false) if ticks < DRESS_TICKS => return None,
            Some(false) => format!("puppet: outfit {outfit:08x} not in memory after {ticks} ticks: given up"),
            None => format!("puppet: outfit {outfit:08x} given up (the ped is not the one made, or the outfit cannot be read)"),
        };
        self.dressing.remove(&p.handle);
        Some(line)
    }
}

impl Puppets for ByDirect {
    fn name(&self) -> String {
        "made at once without a script (PALMLINE_MP_CREATE=direct, unconfirmed), moved by script commands".to_owned()
    }

    fn makes(&self) -> bool {
        true
    }

    fn create(&mut self, game: &mut dyn Game, model: u64, at: [f32; 3], heading: f32, say: &mut dyn FnMut(String)) -> Option<Puppet> {
        let model = match (game.model_index(model).and_then(|(i, _)| game.model_loaded(i)), game.player_model()) {
            // Not in memory: the player's own model (certainly in memory), as GotTwoApples does.
            (Some(false), Some(own)) if own != model => {
                say(format!("puppet: model {model:#018x} is not in memory: the player's own model {own:#018x} instead"));
                own
            }
            _ => model,
        };
        match direct::make(game, model, at, heading, &mut |l| say(format!("puppet: direct: {l}"))) {
            Ok(made) => {
                if let direct::Dress::Waiting { outfit, id } = made.dress {
                    self.dressing.insert(made.handle, Dressing { ped: made.ped, outfit, id, ticks: 0 });
                }
                say(format!("puppet: made directly, ped {:#x} (handle {:#x}:{:#x}) at {:?}", made.ped, made.handle[0], made.handle[1], made.at));
                Some(Puppet { handle: made.handle, model })
            }
            Err(why) => {
                say(format!("puppet: none made directly: {why}"));
                None
            }
        }
    }

    fn place(&mut self, game: &mut dyn Game, p: &Puppet, at: [f32; 3], heading: f32) {
        match self.walker.as_mut() {
            Some(w) => w.steer(game, p, at, heading),
            None => place(game, p, at, heading),
        }
        if let Some(line) = self.dress(game, p) {
            tracing::info!("mp: {line}");
        }
    }

    fn read(&mut self, game: &mut dyn Game, p: &Puppet) -> Option<[f32; 3]> {
        read(game, p)
    }

    fn delete(&mut self, game: &mut dyn Game, p: Puppet, say: &mut dyn FnMut(String)) {
        if let Some(w) = self.walker.as_mut() {
            w.forget(&p);
        }
        self.dressing.remove(&p.handle);
        delete(game, p, say);
    }
}

/// A puppet moved by `SET_ENTITY_COORDS` and `SET_ENTITY_HEADING`.
fn place(game: &mut dyn Game, p: &Puppet, at: [f32; 3], heading: f32) {
    let [xy, z] = command::vec_slots(at);
    game.call(c::SET_ENTITY_COORDS, &[p.handle[0], p.handle[1], xy, z, 0, 0, 0, 0], 0);
    game.call(c::SET_ENTITY_HEADING, &[p.handle[0], p.handle[1], command::float(heading)], 0);
}

/// Where a puppet is; `None` when it is gone.
fn read(game: &mut dyn Game, p: &Puppet) -> Option<[f32; 3]> {
    local::coords(game, p.handle).filter(|at| *at != [0.0; 3])
}

/// A puppet removed by the `DELETE_ENTITY` candidate (never the player).
fn delete(game: &mut dyn Game, p: Puppet, say: &mut dyn FnMut(String)) {
    if local::player_ped(game) == Some(p.handle) {
        say("puppet: its handle is the player's: not deleted".to_owned());
        return;
    }
    say(format!("puppet: DELETE_ENTITY({:#x}:{:#x})", p.handle[0], p.handle[1]));
    game.call(c::DELETE_ENTITY, &[p.handle[0], p.handle[1]], 0);
}

pub(crate) fn hex(slots: &[u64]) -> String {
    slots.iter().map(|s| format!("{s:#x}")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::create::CREATORS;
    use crate::mp::game::tests::Fake;
    use palmline_game::models::model_hash;

    #[test]
    fn log_only_calls_nothing() {
        let mut game = Fake::with_player();
        let mut p = LogOnly;
        assert!(p.create(&mut game, 1, [0.0; 3], 0.0, &mut |_| {}).is_none());
        let puppet = Puppet { handle: [1, 2], model: 1 };
        p.place(&mut game, &puppet, [0.0; 3], 0.0);
        assert!(p.read(&mut game, &puppet).is_none());
        p.delete(&mut game, puppet, &mut |_| {});
        assert!(game.calls.is_empty());
    }

    #[test]
    fn by_commands_makes_moves_reads_and_deletes() {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        // The candidate returns an address whose entity has a handle near the place.
        game.answers.insert(CREATORS[0].hash, vec![0x2000]);
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let mut p = ByCommands { creator: &CREATORS[0], key: None };
        let mut lines = Vec::new();
        let puppet = p.create(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).expect("made");
        assert_eq!(game.called(CREATORS[0].hash)[0][0], u64::from(create::LUCIA_KEY));
        p.place(&mut game, &puppet, [14.0, 21.0, 5.0], 1.0);
        assert_eq!(p.read(&mut game, &puppet), Some([14.0, 21.0, 5.0]));
        p.delete(&mut game, puppet, &mut |l| lines.push(l));
        assert_eq!(game.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
        // Never the player's handle.
        let player = Puppet { handle: [0xAAAA, 0x0001_0002], model };
        p.delete(&mut game, player, &mut |l| lines.push(l));
        assert_eq!(game.called(c::DELETE_ENTITY).len(), 1);
    }

    #[test]
    fn without_a_key_or_a_checked_candidate_nothing_is_called() {
        let mut game = Fake::with_player();
        let other = model_hash("a_m_y_beach_01");
        let mut p = ByCommands { creator: &CREATORS[1], key: None };
        assert!(p.create(&mut game, other, [0.0; 3], 0.0, &mut |_| {}).is_none());
        game.unchecked.push(CREATORS[3].hash);
        let mut p = ByCommands { creator: &CREATORS[3], key: None };
        assert!(p.create(&mut game, other, [0.0; 3], 0.0, &mut |_| {}).is_none());
        assert!(CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()));
    }

    #[test]
    fn a_walking_puppet_walks_runs_and_is_placed_only_when_far_off() {
        let mut game = Fake::with_player();
        let mut p = ByQueue { walker: Some(Walker::default()), ..ByQueue::default() };
        let puppet = Puppet { handle: [0xB, 0xC], model: 1 };
        game.coords.insert([0xB, 0xC], [10.0, 0.0, 5.0]);
        let walks = |g: &Fake| g.called(c::TASK_GO_TO_PLACE);
        // 1 m behind: a walk to the place.
        p.place(&mut game, &puppet, [11.0, 0.0, 5.0], 0.0);
        assert_eq!(walks(&game).len(), 1);
        assert_eq!(command::vec3(&walks(&game)[0][2..4]), [11.0, 0.0, 5.0]);
        assert_eq!(f32::from_bits(walks(&game)[0][4] as u32), 1.0);
        // The same place again: not asked again.
        p.place(&mut game, &puppet, [11.1, 0.0, 5.0], 0.0);
        assert_eq!(walks(&game).len(), 1);
        // 2.2 m behind: a run.
        p.place(&mut game, &puppet, [12.2, 0.0, 5.0], 0.0);
        assert_eq!(walks(&game).len(), 2);
        assert_eq!(f32::from_bits(walks(&game)[1][4] as u32), 2.0);
        // Ten metres off: placed, no walk.
        p.place(&mut game, &puppet, [20.0, 0.0, 5.0], 0.5);
        assert_eq!(walks(&game).len(), 2);
        assert_eq!(game.called(c::SET_ENTITY_COORDS).len(), 1);
        assert_eq!(game.coords[&[0xB, 0xC]], [20.0, 0.0, 5.0]);
        // There: its heading set, nothing else.
        p.place(&mut game, &puppet, [20.1, 0.0, 5.0], 0.5);
        assert_eq!(walks(&game).len(), 2);
        assert_eq!(game.called(c::SET_ENTITY_COORDS).len(), 1);
        assert!(!game.called(c::SET_ENTITY_HEADING).is_empty());
        // Where the walk is not checked: placed as before.
        game.unchecked.push(c::TASK_GO_TO_PLACE);
        p.place(&mut game, &puppet, [21.0, 0.0, 5.0], 0.0);
        assert_eq!(game.called(c::SET_ENTITY_COORDS).len(), 2);
    }

    #[test]
    fn by_queue_asks_once_takes_the_ped_at_the_next_try_and_never_calls_a_candidate() {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        game.model_indexes.insert(model, (0x1234, 6));
        game.queue = Some(queue::SpawnQueue { manager: 0x5000, first: 1, second: 2 });
        game.queue_id = 3;
        let mut p = ByQueue::default();
        let mut lines = Vec::new();
        assert!(p.create(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).is_none());
        assert_eq!(game.queued.len(), 1);
        // Polled before the callback came: nothing, the request stays open.
        assert!(p.poll(&mut game, &mut |l| lines.push(l)).is_none());
        assert!(p.open.is_some());
        // No ped by the next try: dropped and asked again.
        assert!(p.create(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).is_none());
        assert_eq!((game.queued.len(), game.dropped.len()), (2, 1));
        // The callback gave a ped of the model: taken, nothing asked.
        game.heard = queue::Heard { ped: 0x2000, created_with: Some(3), ..queue::Heard::default() };
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        let puppet = p.create(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).expect("made");
        assert_eq!(puppet, Puppet { handle: [0xB, 0xC], model });
        assert_eq!(game.queued.len(), 2);
        // Taken by a poll as soon as the callback gave it, before the next try; once only.
        assert!(p.create(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).is_none());
        assert_eq!(p.poll(&mut game, &mut |l| lines.push(l)), Some(Puppet { handle: [0xB, 0xC], model }));
        assert!(p.open.is_none());
        assert!(p.poll(&mut game, &mut |l| lines.push(l)).is_none());
        assert!(CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()));
        // Without room nothing is asked.
        let mut game = Fake::with_player();
        game.model_indexes.insert(model, (0x1234, 6));
        game.queue = Some(queue::SpawnQueue { manager: 0x5000, first: 2, second: 2 });
        assert!(ByQueue::default().create(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).is_none());
        assert!(game.queued.is_empty());
    }

    #[test]
    fn by_direct_makes_dresses_later_moves_and_deletes_without_a_candidate() {
        let mut game = Fake { no_script: true, ..Fake::with_player() };
        let model = model_hash("player_story000_00");
        game.model_indexes.insert(model, (0x1234, 6));
        game.loaded.insert(0x1234, true);
        game.direct_ped = 0x2000;
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        game.outfits = vec![(0x2222, true)];
        let mut p = ByDirect::default();
        let mut lines = Vec::new();
        let puppet = p.create(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).expect("made");
        assert_eq!(puppet, Puppet { handle: [0xB, 0xC], model });
        assert_eq!(game.created.len(), 1);
        assert!(game.direct.contains(&"stream 0x2222".to_owned()), "{:?}", game.direct);
        // The outfit goes on by a tick once its asset is in memory; once.
        p.place(&mut game, &puppet, [14.0, 21.0, 5.0], 1.0);
        assert!(!game.direct.iter().any(|c| c.starts_with("equip")));
        game.outfit_ready = true;
        p.place(&mut game, &puppet, [14.0, 21.0, 5.0], 1.0);
        p.place(&mut game, &puppet, [14.0, 21.0, 5.0], 1.0);
        assert_eq!(game.direct.iter().filter(|c| c.starts_with("equip")).count(), 1);
        assert_eq!(p.read(&mut game, &puppet), Some([14.0, 21.0, 5.0]));
        p.delete(&mut game, puppet, &mut |l| lines.push(l));
        assert_eq!(game.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
        assert!(CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()));
        assert!(game.queued.is_empty(), "the spawn queue is not asked");
    }

    #[test]
    fn by_direct_takes_the_players_model_when_the_wanted_one_is_not_in_memory() {
        let mut game = Fake { no_script: true, ..Fake::with_player() };
        let own = model_hash("player_story000_00");
        let other = model_hash("player_story000_01");
        game.model_indexes.insert(own, (0x1234, 6));
        game.model_indexes.insert(other, (0x1235, 6));
        game.loaded.insert(0x1234, true);
        game.loaded.insert(0x1235, false);
        game.direct_ped = 0x2000;
        game.models.insert(0x2000, own);
        game.handles.insert(0x2000, [0xB, 0xC]);
        let puppet = ByDirect::default().create(&mut game, other, [0.0; 3], 0.0, &mut |_| {}).expect("made");
        assert_eq!(puppet.model, own);
        assert_eq!(game.created[0].0, 0x1234);
    }

    #[test]
    fn a_walking_puppet_with_motion_forces_its_state_once_per_pace() {
        let mut game = Fake::with_player();
        let mut p = ByDirect::with_walker(Some(Walker::new(true)));
        let puppet = Puppet { handle: [0xB, 0xC], model: 1 };
        game.coords.insert([0xB, 0xC], [10.0, 0.0, 5.0]);
        let forced = |g: &Fake| g.called(c::FORCE_PED_MOTION_STATE);
        p.place(&mut game, &puppet, [11.0, 0.0, 5.0], 0.0);
        assert_eq!(forced(&game), [vec![0xB, 0xC, u64::from(c::MOTION_STATE_WALK), 0, 0, 0]]);
        // The same pace again: not forced again.
        p.place(&mut game, &puppet, [11.1, 0.0, 5.0], 0.0);
        assert_eq!(forced(&game).len(), 1);
        // A run.
        p.place(&mut game, &puppet, [12.2, 0.0, 5.0], 0.0);
        assert_eq!(forced(&game)[1][2], u64::from(c::MOTION_STATE_RUN));
        // There: idle.
        game.coords.insert([0xB, 0xC], [12.2, 0.0, 5.0]);
        p.place(&mut game, &puppet, [12.2, 0.0, 5.0], 0.0);
        assert_eq!(forced(&game).last().unwrap()[2], u64::from(c::MOTION_STATE_IDLE));
        // Without the switch nothing is forced.
        let mut game = Fake::with_player();
        game.coords.insert([0xB, 0xC], [10.0, 0.0, 5.0]);
        let mut p = ByDirect::with_walker(Some(Walker::new(false)));
        p.place(&mut game, &puppet, [11.0, 0.0, 5.0], 0.0);
        assert!(forced(&game).is_empty());
        assert_eq!(game.called(c::TASK_GO_TO_PLACE).len(), 1);
    }

    #[test]
    fn without_a_running_game_script_no_candidate_is_called() {
        let mut game = Fake { no_script: true, ..Fake::with_player() };
        let lucia = model_hash("player_story000_00");
        let mut lines = Vec::new();
        for creator in &CREATORS {
            let mut p = ByCommands { creator, key: None };
            assert!(p.create(&mut game, lucia, [0.0; 3], 0.0, &mut |l| lines.push(l)).is_none());
        }
        assert!(CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()));
        assert!(lines.iter().all(|l| l.contains("none runs here")), "{lines:?}");
    }
}
