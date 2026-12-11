//! The trainer's true change of the model, both ways ("Lucia mit Mandy
//! tauschen"): the player becomes a new ped of another model in the same
//! place, by the game's own change of the player's ped (`CHANGE_PLAYER_PED`,
//! `palmline_game::title_code::BODY`), and the former ped is deleted; a ped
//! of that model near the player (a story character of a mission, say) gets
//! the player's former model in its place. Nothing is left behind twice.
//! It runs on the title's update thread after the in-game tick, as the
//! script commands do, never on the task queue.
//!
//! A swap to model M, the player of model A:
//! 1. Refused while the player sits in a vehicle (the player's vehicle
//!    global), while the switch manager's global is null (the game's change
//!    writes into the object it points to), while this thread cannot take
//!    the script lock the command's handler takes, and when the player is
//!    of M already. Whether a cutscene runs cannot be read cheaply: not
//!    checked. When `HAS_MODEL_LOADED` says M is not in memory (any story
//!    character's model the bridge offers, not only the players'), it is
//!    asked for (`REQUEST_MODEL`) and waited for, at most [`LOAD_WAIT`]
//!    (the spawn queue is asked anyway after that: it may stream it
//!    itself, or refuse); then the checks of this step again. The model is
//!    let go (`SET_MODEL_AS_NO_LONGER_NEEDED`) once the swap is done.
//! 2. The ped pool is walked for peds of M (`BodyGame::peds_of_model`: each
//!    slot's entity read back through its id); the nearest within [`NEAR`] m
//!    of the player is remembered, if there is one.
//! 3. A ped of M asked of the game's spawn queue (`crate::mp::queue`) at the
//!    player's place and heading. It is never moved afterwards: a ped moved
//!    every tick and then left alone lost the GPU device in the multiplayer
//!    probe (`docs/multiplayer.md`).
//! 4. Once it is there (at most [`MADE_WAIT`]): `CHANGE_PLAYER_PED(0, its
//!    handle, the three flags)`, said before and read back after (the
//!    player's ped global, its handle and model). Only when the read-back
//!    says the player is the new ped: the gameplay director's reset (see
//!    below), then the former ped deleted (`DELETE_ENTITY`, never the
//!    player's current ped). A change that did not take deletes the new ped
//!    and leaves the player as it was.
//! 5. Then, if a ped of M stood near (and is still that ped): a ped of A
//!    asked of the spawn queue at its place and heading; once that one
//!    stands, the ped of M is deleted. If it is gone meanwhile, the made ped
//!    is deleted too. If none of M stood near, nothing else is made.
//!
//! The undo is a swap to the model the player had before the first swap,
//! the same way (a ped of that model nearby, the one step 5 made, say, gets
//! the player's model of now). The story's own peds a swap deletes are made
//! anew, not kept: a mission that holds the old one may not find it.
//!
//! The three flags (slots 3-5) by our reading of the game's code, low
//! confidence on their purpose: slot 3 and slot 4 go to the game's change
//! of the player's ped as its own two flags (slot 3 decides whether parts
//! of the new ped's state are reset, slot 4 is handed to the population-type
//! handover of both peds); slot 5 stays in the caller: set, the old ped gets
//! a queued task of its own and skips the refresh the new one gets. The
//! game's own deferred change packs them as bits 1, 2 and 4. The trainer
//! passes all false ([`FLAGS`]), the plainest path.
//!
//! The camera: after the change the gameplay camera stayed at the old place
//! (2026-12-11). After every change that took the gameplay director's reset
//! is called once, as the game's respawn does
//! (`palmline_game::title_code::CAMERA`): on this thread, right after
//! `CHANGE_PLAYER_PED` returned; only where all of its code passed, the
//! director's global is not null and no switch camera is active (the
//! respawn's own guard). The reset only sets the director's flag
//! (`+0xc26`); its next update destroys its cameras and makes them anew
//! for the ped the camera follows. The camera reading (`super::camera`)
//! is said right before the call and right after it.
//!
//! The walk of the ped pool follows the mod menu by Raxu (`third_party/
//! raxu-menu`, `core/src/people.rs` `peds_near`; worldsmith by
//! worldsmithh): pool 3 of the entity pools, its slot count at
//! `title_code::POOL_COUNT`; ours takes the player's own pool and reads
//! every live slot's entity back through its id before using it.

use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_game::title_code as tc;
use palmline_modhost::command;

use crate::mp::game::Game as MpGame;
use crate::mp::queue::{self, Settled, Ticket};
use crate::mp::local;

use super::camera;

/// How long a ped asked of the spawn queue is waited for (it came 8-12
/// ticks after the ask in the multiplayer probe).
pub(crate) const MADE_WAIT: Duration = Duration::from_secs(5);
/// How near (metres, on the ground) a ped of the target model must stand to
/// get the player's former model.
pub(crate) const NEAR: f32 = 50.0;
/// Most slots of the ped pool walked.
pub(crate) const POOL_MOST: u32 = 4096;
/// How long a model the swap asked for is waited for to be in memory.
pub(crate) const LOAD_WAIT: Duration = Duration::from_secs(10);

/// What the swap reads beside multiplayer's calls.
pub(crate) trait BodyGame: MpGame {
    /// The pointer at the switch manager's global; `None` while it is null,
    /// cannot be read, or its code did not pass the check.
    fn switch_manager(&mut self) -> Option<usize>;
    /// Whether this thread can take the script lock the command's handler
    /// takes (the title's thread-local block reads at the lock's owner id).
    fn lock_ready(&mut self) -> bool;
    /// An entity's id (`title_code::ENTITY_ID`).
    fn entity_id(&mut self, entity: usize) -> Option<u32>;
    /// The camera read (`super::camera`); `old`: a ped whose place is read too.
    fn camera(&mut self, old: Option<usize>) -> camera::Reading;
    /// The gameplay director's reset called once; `Err`: why it was not.
    fn director_reset(&mut self) -> Result<(), String>;
    /// The peds of `model` in the player's entity pool, each read back
    /// through its id; `Err`: why the pool cannot be walked.
    fn peds_of_model(&mut self, model: u64) -> Result<Vec<usize>, String>;
}

/// The three bools of `CHANGE_PLAYER_PED` (slots 3, 4 and 5).
pub(crate) type Flags = [bool; 3];
/// What the trainer passes.
pub(crate) const FLAGS: Flags = [false; 3];

/// Flags from three digits `0`/`1` (`"001"`: slot 5 set).
pub(crate) fn parse_flags(s: &str) -> Option<Flags> {
    let b = s.trim().as_bytes();
    if b.len() != 3 || !b.iter().all(|&x| x == b'0' || x == b'1') {
        return None;
    }
    Some([b[0] == b'1', b[1] == b'1', b[2] == b'1'])
}

fn flag_text(f: Flags) -> String {
    f.iter().map(|&x| if x { '1' } else { '0' }).collect()
}

/// What is asked of the swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// The player becomes a new ped of this model.
    To(u64),
    /// The player's own model back.
    Back,
}

/// A ped the swap remembers: its address, entity id and model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub ped: usize,
    pub id: u32,
    pub model: u64,
}

/// The swap as the pages and the probe see it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct State {
    /// A ped is being made.
    pub busy: bool,
    /// The player's model before the first swap, while another is played.
    pub own: Option<u64>,
    /// The ped the swap made that the player is now.
    pub now: Option<Kept>,
}

/// One reading for the log (the probe's `swapread`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    /// The player's ped global.
    pub player: Option<usize>,
    /// `PLAYER_PED_ID`.
    pub handle: Option<[u64; 2]>,
    pub model: Option<u64>,
    pub id: Option<u32>,
    /// The switch manager's pointer (`None`: null or not read).
    pub manager: Option<usize>,
    pub lock_ready: bool,
    /// The player's vehicle global (zero on foot).
    pub vehicle: Option<u64>,
}

impl Reading {
    pub(crate) fn line(&self) -> String {
        format!(
            "player's ped global {}, PLAYER_PED_ID {}, model {}, entity id {}; switch manager {}; script lock {}; vehicle global {}",
            self.player.map_or("null or not read".to_owned(), |p| format!("{p:#x}")),
            self.handle.map_or("none".to_owned(), |h| format!("{:#x}:{:#x}", h[0], h[1])),
            self.model.map_or("not read".to_owned(), |m| format!("{m:#018x}")),
            self.id.map_or("not read".to_owned(), |i| format!("{i:#x}")),
            self.manager.map_or("null or not read".to_owned(), |m| format!("{m:#x} (its object at {:#x})", m + tc::SWITCH_MANAGER_OFFSET)),
            if self.lock_ready { "can be taken here" } else { "CANNOT be taken here" },
            self.vehicle.map_or("not read".to_owned(), |v| format!("{v:#x}")),
        )
    }
}

/// The player now, read.
pub(crate) fn read(game: &mut dyn BodyGame) -> Reading {
    let player = game.player_entity();
    Reading {
        player,
        handle: local::player_ped(game),
        model: player.and_then(|p| game.entity_model(p)),
        id: player.and_then(|p| game.entity_id(p)),
        manager: game.switch_manager(),
        lock_ready: game.lock_ready(),
        vehicle: game.player_vehicle(),
    }
}

/// What a ped being made is for.
#[derive(Clone, Copy, Debug)]
enum Role {
    /// The player's new body: `old` is the player's ped it replaces (deleted
    /// once the change is read back), `other` a ped of the new model near
    /// the player, which then gets the former model.
    Player { old: Kept, other: Option<Kept> },
    /// A ped of the player's former model in the place of `other`, which is
    /// deleted once it stands.
    Other { other: Kept },
}

/// A ped being made.
#[derive(Clone, Copy, Debug)]
struct Making {
    ticket: Ticket,
    model: u64,
    since: Instant,
    flags: Flags,
    role: Role,
}

/// A swap that waits for its model to be in memory.
#[derive(Clone, Copy, Debug)]
struct Loading {
    ask: Ask,
    model: u64,
    since: Instant,
    flags: Flags,
}

/// The swap's memory.
#[derive(Debug, Default)]
pub(crate) struct Swap {
    own: Option<u64>,
    now: Option<Kept>,
    making: Option<Making>,
    loading: Option<Loading>,
    /// The model the swap asked for (`REQUEST_MODEL`), let go once it is done.
    requested: Option<u64>,
    /// Who asked last (a probe step's label), for the log.
    pub asker: Option<String>,
    /// The player's ped changed since this was last taken.
    pub changed: bool,
    /// No reset of the gameplay director after a change (the probe's
    /// `PALMLINE_TRAINER_PROBE_SWAP_CAMRESET=0`); the rows always reset.
    pub no_camera_reset: bool,
}

/// A call said before it is made and with what it gave.
fn call(game: &mut dyn BodyGame, say: &mut dyn FnMut(String), name: &str, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
    let hex = |s: &[u64]| s.iter().map(|x| format!("{x:#x}")).collect::<Vec<_>>().join(", ");
    say(format!("call {name} with [{}]", hex(args)));
    let r = game.call(hash, args, n);
    match &r {
        Some(r) => say(format!("{name} gave [{}]", hex(&r[..n]))),
        None => say(format!("{name} is not checked in this build: not called")),
    }
    r
}

/// Why the player's ped cannot be changed now; `None`: it can.
fn refusal(game: &mut dyn BodyGame, say: &mut dyn FnMut(String)) -> Option<String> {
    match game.player_vehicle() {
        Some(0) => {}
        Some(v) => return Some(format!("the player sits in a vehicle ({v:#x}); get out first")),
        None => say("the player's vehicle global cannot be read: not refused for it".to_owned()),
    }
    if game.switch_manager().is_none() {
        return Some("the switch manager's global is null or cannot be read (the game's change writes into its object)".to_owned());
    }
    if !game.lock_ready() {
        return Some("this thread cannot take the script lock (no title thread-local block)".to_owned());
    }
    None
}

/// The ground distance of two places.
fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Swap {
    pub(crate) const fn new() -> Swap {
        Swap { own: None, now: None, making: None, loading: None, requested: None, asker: None, changed: false, no_camera_reset: false }
    }

    pub(crate) fn state(&self) -> State {
        State { busy: self.making.is_some() || self.loading.is_some(), own: self.own, now: self.now }
    }

    /// Starts what `ask` asks; `Err` says why not (said too).
    pub(crate) fn ask(
        &mut self,
        game: &mut dyn BodyGame,
        ask: Ask,
        flags: Flags,
        now: Instant,
        say: &mut dyn FnMut(String),
    ) -> Result<(), String> {
        if self.making.is_some() || self.loading.is_some() {
            let why = "a ped for a swap is still being made".to_owned();
            say(format!("not run: {why}"));
            return Err(why);
        }
        let r = self.start(game, ask, flags, now, false, say);
        if let Err(why) = &r {
            say(format!("not run: {why}"));
            self.release(game, say);
        }
        r
    }

    /// The model asked for by the swap let go, if it asked for one.
    fn release(&mut self, game: &mut dyn BodyGame, say: &mut dyn FnMut(String)) {
        if let Some(model) = self.requested.take() {
            call(game, say, "SET_MODEL_AS_NO_LONGER_NEEDED", c::SET_MODEL_AS_NO_LONGER_NEEDED, &[model], 0);
        }
    }

    /// The checks, then the ped asked of the spawn queue; or, while the
    /// model is not in memory (and `loaded_or_waited` is not set), the model
    /// asked for and waited for ([`Swap::tick`] starts again).
    fn start(
        &mut self,
        game: &mut dyn BodyGame,
        ask: Ask,
        flags: Flags,
        now: Instant,
        loaded_or_waited: bool,
        say: &mut dyn FnMut(String),
    ) -> Result<(), String> {
        let r = read(game);
        say(format!("before: {}", r.line()));
        let (Some(player), Some(handle)) = (r.player, r.handle) else { return Err("no player in the game".to_owned()) };
        if let Some(why) = refusal(game, say) {
            return Err(why);
        }
        let model = match ask {
            Ask::To(model) => model,
            Ask::Back => self.own.ok_or("the player has the own model: nothing to undo")?,
        };
        let Some(old_model) = r.model else { return Err("the player's model cannot be read".to_owned()) };
        if old_model == model {
            return Err(format!("the player is of {model:#018x} already"));
        }
        if !loaded_or_waited && in_memory(game, model) == Some(false) {
            if game.model_index(model).is_none() {
                return Err(format!("the model {model:#018x} is not registered in the game"));
            }
            call(game, say, "REQUEST_MODEL", c::REQUEST_MODEL, &[model], 0);
            self.requested = Some(model);
            self.loading = Some(Loading { ask, model, since: now, flags });
            say(format!("the model {model:#018x} is not in memory: asked for, waited for at most {} s", LOAD_WAIT.as_secs()));
            return Ok(());
        }
        let at = local::coords(game, handle).ok_or("the player's place cannot be read")?;
        let heading = local::heading(game, handle).unwrap_or(0.0);
        let other = self.near(game, model, player, at, say);
        say(format!(
            "a ped of {model:#018x} asked of the spawn queue at the player's place ({:.2}, {:.2}, {:.2}), heading {heading:.2}; flags {}",
            at[0],
            at[1],
            at[2],
            flag_text(flags)
        ));
        let ticket = queue::ask(game, model, at, heading, say)?;
        let old = Kept { ped: player, id: r.id.unwrap_or(0), model: old_model };
        self.making = Some(Making { ticket, model, since: now, flags, role: Role::Player { old, other } });
        Ok(())
    }

    /// The nearest ped of `model` within [`NEAR`] m of `at`, not the player's.
    fn near(&self, game: &mut dyn BodyGame, model: u64, player: usize, at: [f32; 3], say: &mut dyn FnMut(String)) -> Option<Kept> {
        let peds = match game.peds_of_model(model) {
            Ok(p) => p,
            Err(why) => {
                say(format!("peds of {model:#018x} near the player not looked for: {why}; none gets the player's model"));
                return None;
            }
        };
        let mut best: Option<(f32, Kept)> = None;
        for &ped in peds.iter().filter(|&&p| p != player) {
            let (Some(h), Some(id)) = (game.handle_of(ped), game.entity_id(ped)) else { continue };
            let Some(place) = local::coords(game, h) else { continue };
            let d = distance(place, at);
            if d <= NEAR && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, Kept { ped, id, model }));
            }
        }
        match best {
            Some((d, k)) => say(format!("{} ped(s) of {model:#018x} in the pool; the nearest, {:#x}, {d:.1} m away, gets the player's model", peds.len(), k.ped)),
            None => say(format!("{} ped(s) of {model:#018x} in the pool, none within {NEAR} m: nothing else is made", peds.len())),
        }
        best.map(|(_, k)| k)
    }

    /// The kept ped `k` if it is still that ped (by its id, its address and
    /// its model), with its handle now.
    fn alive(&self, game: &mut dyn BodyGame, k: Kept) -> Option<(usize, [u64; 2])> {
        let ped = game.entity_by_id(k.id).filter(|&p| p == k.ped)?;
        game.entity_model(ped).filter(|&m| m == k.model)?;
        Some((ped, game.handle_of(ped)?))
    }

    /// Once per tick: the model waited for, or the ped being made looked
    /// at; once it is there, the change (or the other ped replaced).
    pub(crate) fn tick(&mut self, game: &mut dyn BodyGame, now: Instant, say: &mut dyn FnMut(String)) {
        if let Some(l) = self.loading {
            let waited = now.saturating_duration_since(l.since);
            let there = in_memory(game, l.model) != Some(false);
            if !there && waited < LOAD_WAIT {
                return;
            }
            self.loading = None;
            say(if there {
                format!("the model {:#018x} is in memory after {:.1} s: the swap goes on", l.model, waited.as_secs_f32())
            } else {
                format!("the model {:#018x} is not in memory after {} s: the spawn queue is asked anyway (it may stream it itself)", l.model, LOAD_WAIT.as_secs())
            });
            if let Err(why) = self.start(game, l.ask, l.flags, now, true, say) {
                say(format!("not run: {why}"));
                self.release(game, say);
            }
            return;
        }
        let Some(m) = self.making else { return };
        let (heard, settled) = queue::settle(game, m.ticket, m.model);
        let gave_up = |say: &mut dyn FnMut(String), what: String| match m.role {
            Role::Player { .. } => say(format!("{what}; nothing changed")),
            Role::Other { other } => say(format!("{what}; the ped {:#x} keeps its model {:#018x} (it is there twice now)", other.ped, other.model)),
        };
        match settled {
            Settled::Waiting => {
                if now.saturating_duration_since(m.since) >= MADE_WAIT {
                    game.drop_queued(m.ticket);
                    self.making = None;
                    self.release(game, say);
                    gave_up(say, format!("no ped of {:#018x} came in {} s (\"wanted\" asked {} times): dropped", m.model, MADE_WAIT.as_secs(), heard.asked));
                }
            }
            Settled::Failed(id) => {
                self.making = None;
                self.release(game, say);
                gave_up(say, format!("the spawn queue gave request {id} up"));
            }
            Settled::NotUsable { ped, why } => {
                self.making = None;
                self.release(game, say);
                gave_up(say, format!("the spawn queue gave {ped:#x}, not usable: {why}"));
            }
            Settled::Made { ped, handle, at } => {
                self.making = None;
                self.release(game, say);
                say(format!(
                    "the ped {ped:#x} (handle {:#x}:{:#x}) stands at {:.2}, {:.2}, {:.2}, {:.1} s after the ask",
                    handle[0],
                    handle[1],
                    at[0],
                    at[1],
                    at[2],
                    now.saturating_duration_since(m.since).as_secs_f32()
                ));
                match m.role {
                    Role::Player { old, other } => {
                        if let Some(why) = refusal(game, say) {
                            say(format!("not changed: {why}; the made ped is deleted"));
                            delete(game, handle, say);
                            return;
                        }
                        self.change(game, ped, handle, old, other, m.flags, now, say);
                    }
                    Role::Other { other } => match self.alive(game, other) {
                        Some((_, h)) => {
                            say(format!("the ped {ped:#x} of the player's former model stands in the place of {:#x}, which is deleted", other.ped));
                            delete(game, h, say);
                        }
                        None => {
                            say(format!("the ped {:#x} is gone meanwhile: the made ped is deleted too", other.ped));
                            delete(game, handle, say);
                        }
                    },
                }
            }
        }
    }

    /// The player's ped changed to `ped` (`handle`); once read back, the
    /// former ped `old` deleted and `other` replaced by one of `old`'s model.
    #[allow(clippy::too_many_arguments)]
    fn change(
        &mut self,
        game: &mut dyn BodyGame,
        ped: usize,
        handle: [u64; 2],
        old: Kept,
        other: Option<Kept>,
        flags: Flags,
        now: Instant,
        say: &mut dyn FnMut(String),
    ) {
        let before = read(game);
        if before.player != Some(old.ped) {
            say(format!("the player's ped is {:?} now, not {:#x} as asked: not changed; the made ped is deleted", before.player, old.ped));
            delete(game, handle, say);
            return;
        }
        let args = [0, handle[0], handle[1], u64::from(flags[0]), u64::from(flags[1]), u64::from(flags[2])];
        let r = call(game, say, "CHANGE_PLAYER_PED", c::CHANGE_PLAYER_PED, &args, 1);
        let after = read(game);
        say(format!("after: {}", after.line()));
        if after.player != Some(ped) || after.handle != Some(handle) {
            say(format!("the player's ped did not change (the command gave {:?}): the made ped is deleted, the player stays", r.map(|r| r[0] & 0xFF)));
            delete(game, handle, say);
            return;
        }
        self.changed = true;
        self.reset_camera(game, Some(old.ped), say);
        // The change is read back (the ped global and PLAYER_PED_ID name the
        // new ped): only now the former body goes.
        match self.alive(game, old) {
            Some((_, h)) => {
                say(format!("the change is read back (the player is {ped:#x}): the former ped {:#x} of {:#018x} is deleted", old.ped, old.model));
                delete(game, h, say);
            }
            None => say(format!("the former ped {:#x} is not there any more: nothing to delete", old.ped)),
        }
        let new = Kept { ped, id: after.id.unwrap_or(0), model: after.model.unwrap_or(0) };
        let own = *self.own.get_or_insert(old.model);
        if new.model == own {
            self.own = None;
            self.now = None;
            say("the player has the own model again".to_owned());
        } else {
            self.now = Some(new);
            say(format!("the player is the ped {ped:#x} of {:#018x} now (own model {own:#018x})", new.model));
        }
        let Some(other) = other else { return };
        let Some((_, h)) = self.alive(game, other) else {
            say(format!("the ped {:#x} of {:#018x} is gone meanwhile: nothing else is made", other.ped, other.model));
            return;
        };
        let (Some(at), heading) = (local::coords(game, h), local::heading(game, h).unwrap_or(0.0)) else {
            say(format!("the place of {:#x} cannot be read: it keeps its model (it is there twice now)", other.ped));
            return;
        };
        say(format!(
            "a ped of the player's former model {:#018x} asked of the spawn queue in the place of {:#x} ({:.2}, {:.2}, {:.2}), heading {heading:.2}",
            old.model, other.ped, at[0], at[1], at[2]
        ));
        match queue::ask(game, old.model, at, heading, say) {
            Ok(ticket) => self.making = Some(Making { ticket, model: old.model, since: now, flags, role: Role::Other { other } }),
            Err(why) => say(format!("not asked: {why}; the ped {:#x} keeps its model (it is there twice now)", other.ped)),
        }
    }

    /// After a change that took: the gameplay director's reset, once, the
    /// camera read right before and right after the call. `old`: the ped
    /// the player was.
    fn reset_camera(&self, game: &mut dyn BodyGame, old: Option<usize>, say: &mut dyn FnMut(String)) {
        if self.no_camera_reset {
            say("the gameplay director's reset is off (PALMLINE_TRAINER_PROBE_SWAP_CAMRESET=0): not called".to_owned());
            return;
        }
        say(format!("camera before the reset: {}", game.camera(old).line()));
        match game.director_reset() {
            Ok(()) => say(format!(
                "the gameplay director's reset called (its flag +0xc26 set; its next update makes the camera anew); camera after the call: {}",
                game.camera(old).line()
            )),
            Err(why) => say(format!("the gameplay director's reset not called: {why}")),
        }
    }
}

/// Whether `model` is in memory (`HAS_MODEL_LOADED`); `None` where the
/// command is not checked in this build.
fn in_memory(game: &mut dyn BodyGame, model: u64) -> Option<bool> {
    game.call(c::HAS_MODEL_LOADED, &[model], 1).map(|r| r[0] & 0xFF == 1)
}

/// `DELETE_ENTITY` of `handle`, never of the player's current ped.
fn delete(game: &mut dyn BodyGame, handle: [u64; 2], say: &mut dyn FnMut(String)) {
    if local::player_ped(game) == Some(handle) {
        say("the ped to delete is the player's: not deleted".to_owned());
        return;
    }
    call(game, say, "DELETE_ENTITY", c::DELETE_ENTITY, &[handle[0], handle[1]], 0);
}

impl BodyGame for crate::mp::game::Live<'_> {
    fn switch_manager(&mut self) -> Option<usize> {
        if !self.0.code.iter().any(|(n, _)| *n == tc::SWITCH_MANAGER) {
            return None;
        }
        crate::trainer::peek(self.0.base + tc::SWITCH_MANAGER_GLOBAL, 8).map(|v| v as usize).filter(|&p| p != 0)
    }

    fn lock_ready(&mut self) -> bool {
        queue::title_block().is_some_and(|b| crate::trainer::peek(b + 0x1454, 4).is_some())
            && crate::trainer::peek(self.0.base + tc::SCRIPT_LOCK_GLOBAL, 8).is_some()
    }

    fn entity_id(&mut self, entity: usize) -> Option<u32> {
        crate::trainer::peek(entity.checked_add(tc::ENTITY_ID)?, 4).map(|v| v as u32)
    }

    fn camera(&mut self, old: Option<usize>) -> camera::Reading {
        camera::read(&mut camera::Live(&self.0.code), self.0.base, old)
    }

    fn director_reset(&mut self) -> Result<(), String> {
        let code = &self.0.code;
        let missing: Vec<&str> = tc::CAMERA.iter().copied().filter(|n| !code.iter().any(|(c, _)| c == n)).collect();
        if !missing.is_empty() {
            return Err(format!("its code is not as expected in this build: {}", missing.join(", ")));
        }
        let Some(&(_, reset)) = code.iter().find(|(n, _)| *n == tc::DIRECTOR_RESET) else { return Err("no reset".to_owned()) };
        let peek_ptr = |a: usize| crate::trainer::peek(a, 8).map(|v| v as usize).filter(|&p| p != 0);
        // The respawn's own guard: no reset while a switch camera is active.
        if let Some(switch) = peek_ptr(self.0.base + tc::SWITCH_CAMERA_GLOBAL) {
            let flags = crate::trainer::peek(switch + tc::SWITCH_CAMERA_FLAGS, 1).ok_or("the switch camera's flags cannot be read")?;
            let count = crate::trainer::peek(switch + tc::SWITCH_CAMERA_COUNT, 4).ok_or("the switch camera's count cannot be read")? as u32 as i32;
            if flags & 1 != 0 && count > 0 {
                return Err(format!("a switch camera is active ({switch:#x}, count {count}): the game's respawn does not reset then either"));
            }
        }
        // The reset reads the director's global and writes into it unchecked.
        let director = peek_ptr(self.0.base + tc::GAMEPLAY_DIRECTOR_GLOBAL).ok_or("the gameplay director's global is null or cannot be read")?;
        crate::trainer::peek(director + tc::DIRECTOR_RESET_FLAG, 1).ok_or("the director's reset flag cannot be read")?;
        type Reset = unsafe extern "system" fn();
        // SAFETY: the function checked by its bytes whole (the director's
        // getter, then one byte stored at +0xc26 of it), with the getter and
        // the store checked whole too; the director's global read as not
        // null and its flag as readable just now; called on the title's
        // update thread after its in-game tick, as `CHANGE_PLAYER_PED` is,
        // where the game's script commands (and its respawn, which calls
        // the same reset) run.
        let f: Reset = unsafe { std::mem::transmute::<usize, Reset>(reset) };
        unsafe { f() };
        Ok(())
    }

    fn peds_of_model(&mut self, model: u64) -> Result<Vec<usize>, String> {
        if ![tc::RESOLVE_ENTITY_ID, tc::ENTITY_ID_POOL].iter().all(|n| self.0.code.iter().any(|(c, _)| c == n)) {
            return Err("the entity ids' code did not pass its check".to_owned());
        }
        let peek = |a: usize, n: usize| crate::trainer::peek(a, n);
        let player = self.player_entity().ok_or("no player")?;
        let id = self.entity_id(player).ok_or("the player's entity id cannot be read")?;
        let index = ((id >> 17) & 0x1F) as usize;
        let pool = peek(self.0.base + tc::ENTITY_POOLS_GLOBAL + index * 8, 8).map(|v| v as usize).filter(|&p| p != 0).ok_or("the player's entity pool cannot be read")?;
        let read = |off: usize, n: usize| peek(pool + off, n).ok_or(format!("pool {index} at {pool:#x}: +{off:#x} cannot be read"));
        let items = read(tc::POOL_ITEMS, 8)? as usize;
        let size = read(tc::POOL_ITEM_SIZE, 4)? as u32 as usize;
        let count = read(tc::POOL_COUNT, 4)? as u32;
        let flags = read(tc::POOL_FLAGS, 8)? as usize;
        let live = read(tc::POOL_LIVE, 4)? as u32;
        if items == 0 || flags == 0 || live == 0 || !(1..=0x4_0000).contains(&size) {
            return Err(format!("pool {index} at {pool:#x} does not read as one (items {items:#x}, size {size:#x}, flags {flags:#x}, live {live:#x})"));
        }
        let mut out = Vec::new();
        for slot in 0..count.min(POOL_MOST) as usize {
            let Some(f) = peek(flags + slot * 4, 4).map(|v| v as u32) else { continue };
            if f & live != live {
                continue;
            }
            let entity = items + slot * size;
            if self.entity_model(entity) != Some(model) {
                continue;
            }
            // Only what its own id resolves back to (as the game resolves it).
            if self.entity_id(entity).and_then(|i| self.entity_by_id(i)) == Some(entity) {
                out.push(entity);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mp::game::tests::Fake as MpFake;
    use crate::mp::queue::{Heard, Matrix, SpawnQueue};
    use palmline_game::models::model_hash;
    use std::collections::HashMap;

    /// Multiplayer's stand-in with the swap's reads; `CHANGE_PLAYER_PED`
    /// makes the ped its handle names the player when `changes` is set.
    pub(crate) struct Fake {
        pub mp: MpFake,
        pub manager: Option<usize>,
        pub lock: bool,
        pub entity_ids: HashMap<usize, u32>,
        pub changes: bool,
        /// The director's resets called; `Some`: refused, and why.
        pub resets: u32,
        pub reset_refused: Option<String>,
    }

    impl Fake {
        pub(crate) fn new() -> Fake {
            let mut mp = MpFake::with_player();
            let jason = model_hash("player_story000_01");
            mp.models.insert(0x1000, jason);
            mp.handles.insert(0x1000, [0xAAAA, 0x0001_0002]);
            mp.ids.insert(0x77, 0x1000);
            mp.model_indexes.insert(model_hash("cs_mandy"), (0x1234, 6));
            mp.model_indexes.insert(jason, (0x1235, 6));
            mp.queue = Some(SpawnQueue { manager: 0x5000, first: 3, second: 9 });
            mp.queue_id = 7;
            mp.answers.insert(c::GET_ENTITY_HEADING, vec![0]);
            mp.answers.insert(c::HAS_MODEL_LOADED, vec![1]);
            Fake { mp, manager: Some(0x9000), lock: true, entity_ids: [(0x1000, 0x77)].into_iter().collect(), changes: true, resets: 0, reset_refused: None }
        }

        /// The spawn queue's "created" gave `ped` of `model` with `handle`.
        pub(crate) fn made(&mut self, ped: usize, model: u64, handle: [u64; 2], id: u32) {
            self.mp.heard = Heard { ped, created_with: Some(7), ..Heard::default() };
            self.mp.models.insert(ped, model);
            self.mp.handles.insert(ped, handle);
            self.mp.coords.insert(handle, [11.0, 20.0, 5.0]);
            self.mp.ids.insert(id, ped);
            self.entity_ids.insert(ped, id);
        }

        /// A ped of `model` standing at `at`, not made by the swap.
        pub(crate) fn npc(&mut self, ped: usize, model: u64, handle: [u64; 2], id: u32, at: [f32; 3]) {
            self.mp.models.insert(ped, model);
            self.mp.handles.insert(ped, handle);
            self.mp.coords.insert(handle, at);
            self.mp.ids.insert(id, ped);
            self.entity_ids.insert(ped, id);
        }
    }

    impl MpGame for Fake {
        fn call(&mut self, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
            let r = self.mp.call(hash, args, n);
            if hash == c::CHANGE_PLAYER_PED && self.changes {
                let to = [args[1], args[2]];
                if let Some((&ped, _)) = self.mp.handles.iter().find(|(_, h)| **h == to) {
                    self.mp.player = Some(ped);
                    self.mp.answers.insert(c::PLAYER_PED_ID, to.to_vec());
                }
            }
            if hash == c::DELETE_ENTITY {
                let gone = [args[0], args[1]];
                if let Some((&ped, _)) = self.mp.handles.iter().find(|(_, h)| **h == gone) {
                    self.mp.handles.remove(&ped);
                    self.mp.ids.retain(|_, p| *p != ped);
                }
            }
            r
        }
        fn handshake(&mut self, hash: u64) -> Option<u64> {
            self.mp.handshake(hash)
        }
        fn has(&self, hash: u64) -> bool {
            self.mp.has(hash)
        }
        fn player_vehicle(&mut self) -> Option<u64> {
            self.mp.player_vehicle()
        }
        fn player_entity(&mut self) -> Option<usize> {
            self.mp.player_entity()
        }
        fn entity_model(&mut self, entity: usize) -> Option<u64> {
            self.mp.entity_model(entity)
        }
        fn weathers(&mut self) -> Option<Vec<u32>> {
            None
        }
        fn set_weather_now(&mut self, _index: u32, _lock: bool) -> Option<()> {
            None
        }
        fn script_running(&mut self) -> bool {
            false
        }
        fn entity_by_id(&mut self, id: u32) -> Option<usize> {
            self.mp.entity_by_id(id)
        }
        fn handle_of(&mut self, entity: usize) -> Option<[u64; 2]> {
            self.mp.handle_of(entity)
        }
        fn model_index(&mut self, model: u64) -> Option<(u32, u8)> {
            self.mp.model_index(model)
        }
        fn spawn_queue(&mut self) -> Option<SpawnQueue> {
            self.mp.spawn_queue()
        }
        fn queue_ped(&mut self, index: u32, m: &Matrix) -> Result<(i32, Ticket), String> {
            self.mp.queue_ped(index, m)
        }
        fn heard(&mut self, ticket: Ticket) -> Heard {
            self.mp.heard(ticket)
        }
        fn drop_queued(&mut self, ticket: Ticket) {
            self.mp.drop_queued(ticket)
        }
    }

    impl BodyGame for Fake {
        fn switch_manager(&mut self) -> Option<usize> {
            self.manager
        }
        fn lock_ready(&mut self) -> bool {
            self.lock
        }
        fn entity_id(&mut self, entity: usize) -> Option<u32> {
            self.entity_ids.get(&entity).copied()
        }
        fn camera(&mut self, old: Option<usize>) -> camera::Reading {
            camera::Reading { player: self.mp.player, old, ..camera::Reading::default() }
        }
        fn director_reset(&mut self) -> Result<(), String> {
            match &self.reset_refused {
                Some(why) => Err(why.clone()),
                None => {
                    self.resets += 1;
                    Ok(())
                }
            }
        }
        fn peds_of_model(&mut self, model: u64) -> Result<Vec<usize>, String> {
            let mut peds: Vec<usize> = self.mp.models.iter().filter(|(e, m)| **m == model && self.mp.handles.contains_key(e)).map(|(e, _)| *e).collect();
            peds.sort_unstable();
            Ok(peds)
        }
    }

    #[test]
    fn flags_read_as_three_digits() {
        assert_eq!(parse_flags("000"), Some([false; 3]));
        assert_eq!(parse_flags(" 101 "), Some([true, false, true]));
        for bad in ["", "01", "0101", "abc", "002"] {
            assert_eq!(parse_flags(bad), None, "{bad}");
        }
    }

    const JASON_HANDLE: [u64; 2] = [0xAAAA, 0x0001_0002];

    #[test]
    fn a_swap_makes_a_ped_in_place_changes_deletes_the_former_and_undoes() {
        let mut game = Fake::new();
        let mut s = Swap::default();
        let mut log = Vec::new();
        let now = Instant::now();
        let (mandy, jason) = (model_hash("cs_mandy"), model_hash("player_story000_01"));
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |l| log.push(l)).unwrap();
        assert!(s.state().busy);
        // Made in the player's place (10, 20, 5).
        assert_eq!(game.mp.queued.len(), 1);
        assert_eq!(game.mp.queued[0].1[3][..3], [10.0, 20.0, 5.0]);
        // Nothing yet: nothing called.
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert!(game.mp.called(c::CHANGE_PLAYER_PED).is_empty());
        game.made(0x2000, mandy, [0xB, 0xC], 0x88);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.mp.called(c::CHANGE_PLAYER_PED), [vec![0, 0xB, 0xC, 0, 0, 0]]);
        assert_eq!(game.mp.player, Some(0x2000));
        assert!(s.changed);
        // The former body deleted only after the change was read back.
        assert_eq!(game.mp.called(c::DELETE_ENTITY), [JASON_HANDLE.to_vec()]);
        let change = log.iter().position(|l| l.starts_with("call CHANGE_PLAYER_PED")).unwrap();
        let deleted = log.iter().position(|l| l.starts_with("call DELETE_ENTITY")).unwrap();
        assert!(change < deleted && log[change..deleted].iter().any(|l| l.starts_with("the change is read back")), "{log:#?}");
        assert!(log.iter().any(|l| l.contains("none within")), "no Mandy near: nothing else made\n{log:#?}");
        assert_eq!(game.mp.queued.len(), 1);
        let st = s.state();
        assert_eq!(st.own, Some(jason));
        assert_eq!(st.now.map(|k| (k.ped, k.model)), Some((0x2000, mandy)));
        // The undo: the same way back, a new Jason in Mandy's place, Mandy deleted.
        s.ask(&mut game, Ask::Back, FLAGS, now, &mut |l| log.push(l)).unwrap();
        game.made(0x3000, jason, [0xD, 0xE], 0x99);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.mp.player, Some(0x3000));
        assert_eq!(game.mp.called(c::DELETE_ENTITY).last(), Some(&vec![0xB, 0xC]));
        assert_eq!(s.state(), State::default());
        assert!(s.ask(&mut game, Ask::Back, FLAGS, now, &mut |l| log.push(l)).is_err(), "nothing to undo");
    }

    #[test]
    fn a_ped_of_the_model_nearby_gets_the_former_model_and_is_deleted() {
        let mut game = Fake::new();
        let mut s = Swap::default();
        let mut log = Vec::new();
        let now = Instant::now();
        let (mandy, jason) = (model_hash("cs_mandy"), model_hash("player_story000_01"));
        game.npc(0x5000, mandy, [0x50, 0x51], 0x55, [30.0, 20.0, 5.0]);
        game.npc(0x6000, mandy, [0x60, 0x61], 0x66, [500.0, 20.0, 5.0]);
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |l| log.push(l)).unwrap();
        game.made(0x2000, mandy, [0xB, 0xC], 0x88);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.mp.player, Some(0x2000));
        // Then a Jason asked in the near Mandy's place, she still there.
        assert!(s.state().busy);
        assert_eq!(game.mp.queued.len(), 2);
        assert_eq!(game.mp.queued[1].1[3][..3], [30.0, 20.0, 5.0]);
        assert_eq!(game.mp.called(c::DELETE_ENTITY), [JASON_HANDLE.to_vec()]);
        game.made(0x7000, jason, [0x70, 0x71], 0x7A);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.mp.called(c::DELETE_ENTITY), [JASON_HANDLE.to_vec(), vec![0x50, 0x51]], "{log:#?}");
        assert!(game.mp.handles.contains_key(&0x6000), "the far Mandy stays");
        assert!(!s.state().busy);
        assert_eq!(s.state().own, Some(jason));
    }

    #[test]
    fn the_other_gone_meanwhile_deletes_the_made_one_too() {
        let mut game = Fake::new();
        let mut s = Swap::default();
        let now = Instant::now();
        let (mandy, jason) = (model_hash("cs_mandy"), model_hash("player_story000_01"));
        game.npc(0x5000, mandy, [0x50, 0x51], 0x55, [30.0, 20.0, 5.0]);
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |_| {}).unwrap();
        game.made(0x2000, mandy, [0xB, 0xC], 0x88);
        s.tick(&mut game, now, &mut |_| {});
        game.mp.ids.remove(&0x55);
        game.made(0x7000, jason, [0x70, 0x71], 0x7A);
        s.tick(&mut game, now, &mut |_| {});
        assert_eq!(game.mp.called(c::DELETE_ENTITY), [JASON_HANDLE.to_vec(), vec![0x70, 0x71]]);
    }

    #[test]
    fn the_director_is_reset_once_after_each_change_that_took() {
        let (mandy, jason) = (model_hash("cs_mandy"), model_hash("player_story000_01"));
        let mut game = Fake::new();
        let mut s = Swap::default();
        let mut log = Vec::new();
        let now = Instant::now();
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |l| log.push(l)).unwrap();
        game.made(0x2000, mandy, [0xB, 0xC], 0x88);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.resets, 1);
        // The camera read before and after the call, the former ped's place with it.
        let before = log.iter().position(|l| l.starts_with("camera before the reset: player=0x2000 ")).expect("before");
        assert!(log[before].contains(" old=0x1000 "), "{log:#?}");
        assert!(log[before + 1].starts_with("the gameplay director's reset called") && log[before + 1].contains("camera after the call: player=0x2000"), "{log:#?}");
        s.ask(&mut game, Ask::Back, FLAGS, now, &mut |_| {}).unwrap();
        game.made(0x3000, jason, [0xD, 0xE], 0x99);
        s.tick(&mut game, now, &mut |_| {});
        assert_eq!(game.resets, 2, "after the change back too");
        // A change that did not take: none, and nothing of the player deleted.
        game.changes = false;
        let deleted = game.mp.called(c::DELETE_ENTITY).len();
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |_| {}).unwrap();
        game.made(0x4000, mandy, [0xF, 0x10], 0xAA);
        s.tick(&mut game, now, &mut |_| {});
        assert_eq!(game.resets, 2);
        assert_eq!(game.mp.called(c::DELETE_ENTITY)[deleted..], [vec![0xF, 0x10]], "only the made one");
        // Off: none, and said; refused: said, the swap goes on.
        game.changes = true;
        s.no_camera_reset = true;
        let mut log = Vec::new();
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |_| {}).unwrap();
        game.made(0x5000, mandy, [0x11, 0x12], 0xBB);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.resets, 2);
        assert!(log.iter().any(|l| l.contains("reset is off")), "{log:#?}");
        s.no_camera_reset = false;
        game.reset_refused = Some("a switch camera is active".to_owned());
        let mut log = Vec::new();
        s.ask(&mut game, Ask::Back, FLAGS, now, &mut |l| log.push(l)).unwrap();
        game.made(0x6000, jason, [0x13, 0x14], 0xCC);
        s.tick(&mut game, now, &mut |l| log.push(l));
        assert_eq!(game.mp.player, Some(0x6000));
        assert!(log.iter().any(|l| l == "the gameplay director's reset not called: a switch camera is active"), "{log:#?}");
    }

    #[test]
    fn refused_in_a_vehicle_without_the_manager_or_the_lock_or_as_the_same_model() {
        let mandy = model_hash("cs_mandy");
        for change in 0..4 {
            let mut game = Fake::new();
            let to = match change {
                0 => {
                    game.mp.vehicle = 0x5555;
                    mandy
                }
                1 => {
                    game.manager = None;
                    mandy
                }
                2 => {
                    game.lock = false;
                    mandy
                }
                _ => model_hash("player_story000_01"),
            };
            let mut s = Swap::default();
            assert!(s.ask(&mut game, Ask::To(to), FLAGS, Instant::now(), &mut |_| {}).is_err(), "{change}");
            assert!(game.mp.queued.is_empty());
        }
    }

    #[test]
    fn a_ped_that_does_not_come_is_dropped_and_a_failed_change_deletes_only_the_made_one() {
        let mandy = model_hash("cs_mandy");
        let mut game = Fake::new();
        let mut s = Swap::default();
        let now = Instant::now();
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |_| {}).unwrap();
        s.tick(&mut game, now + MADE_WAIT, &mut |_| {});
        assert_eq!(game.mp.dropped.len(), 1);
        assert!(!s.state().busy);
        // The command gives no change: the made ped deleted, the player kept.
        game.changes = false;
        s.ask(&mut game, Ask::To(mandy), FLAGS, now, &mut |_| {}).unwrap();
        game.made(0x2000, mandy, [0xB, 0xC], 0x88);
        s.tick(&mut game, now, &mut |_| {});
        assert_eq!(game.mp.player, Some(0x1000));
        assert_eq!(game.mp.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
        assert_eq!(s.state(), State::default());
        assert!(!s.changed);
    }

    #[test]
    fn a_model_not_in_memory_is_asked_for_waited_for_and_let_go() {
        // Any story character's model, as the bridge offers them.
        let bert = model_hash("cs_bert");
        let mut game = Fake::new();
        game.mp.model_indexes.insert(bert, (0x1240, 6));
        game.mp.answers.insert(c::HAS_MODEL_LOADED, vec![0]);
        let mut s = Swap::default();
        let mut log = Vec::new();
        let t0 = Instant::now();
        s.ask(&mut game, Ask::To(bert), FLAGS, t0, &mut |l| log.push(l)).unwrap();
        assert_eq!(game.mp.called(c::REQUEST_MODEL), [vec![bert]]);
        assert!(game.mp.queued.is_empty(), "not before it is in memory");
        assert!(s.state().busy);
        assert!(s.ask(&mut game, Ask::To(bert), FLAGS, t0, &mut |_| {}).is_err(), "one swap at a time");
        s.tick(&mut game, t0 + Duration::from_secs(1), &mut |l| log.push(l));
        assert!(game.mp.queued.is_empty());
        game.mp.answers.insert(c::HAS_MODEL_LOADED, vec![1]);
        s.tick(&mut game, t0 + Duration::from_secs(2), &mut |l| log.push(l));
        assert_eq!(game.mp.queued.len(), 1, "{log:#?}");
        assert!(game.mp.called(c::SET_MODEL_AS_NO_LONGER_NEEDED).is_empty(), "kept while the ped is made");
        game.made(0x2000, bert, [0xB, 0xC], 0x88);
        s.tick(&mut game, t0 + Duration::from_secs(2), &mut |l| log.push(l));
        assert_eq!(game.mp.player, Some(0x2000));
        assert_eq!(game.mp.called(c::SET_MODEL_AS_NO_LONGER_NEEDED), [vec![bert]]);
        assert_eq!(game.mp.called(c::REQUEST_MODEL).len(), 1);
        // Not in memory after the wait: asked anyway; the queue refusing lets it go too.
        let mut game = Fake::new();
        game.mp.model_indexes.insert(bert, (0x1240, 6));
        game.mp.answers.insert(c::HAS_MODEL_LOADED, vec![0]);
        game.mp.queue_id = -1;
        let mut s = Swap::default();
        s.ask(&mut game, Ask::To(bert), FLAGS, t0, &mut |_| {}).unwrap();
        let mut log = Vec::new();
        s.tick(&mut game, t0 + LOAD_WAIT, &mut |l| log.push(l));
        assert!(log.iter().any(|l| l.contains("asked anyway")), "{log:#?}");
        assert_eq!(game.mp.queued.len(), 1);
        assert!(!s.state().busy);
        assert_eq!(game.mp.called(c::SET_MODEL_AS_NO_LONGER_NEEDED), [vec![bert]]);
        // Meanwhile in a vehicle: the checks again, refused, let go.
        let mut game = Fake::new();
        game.mp.model_indexes.insert(bert, (0x1240, 6));
        game.mp.answers.insert(c::HAS_MODEL_LOADED, vec![0]);
        let mut s = Swap::default();
        s.ask(&mut game, Ask::To(bert), FLAGS, t0, &mut |_| {}).unwrap();
        game.mp.vehicle = 0x5555;
        game.mp.answers.insert(c::HAS_MODEL_LOADED, vec![1]);
        s.tick(&mut game, t0 + Duration::from_secs(1), &mut |_| {});
        assert!(game.mp.queued.is_empty());
        assert!(!s.state().busy);
        assert_eq!(game.mp.called(c::SET_MODEL_AS_NO_LONGER_NEEDED), [vec![bert]]);
        // A model the game does not have: refused at once, nothing asked for.
        let mut game = Fake::new();
        game.mp.answers.insert(c::HAS_MODEL_LOADED, vec![0]);
        let mut s = Swap::default();
        assert!(s.ask(&mut game, Ask::To(model_hash("cs_nobody")), FLAGS, t0, &mut |_| {}).is_err());
        assert!(game.mp.called(c::REQUEST_MODEL).is_empty());
        // Where HAS_MODEL_LOADED is not checked: as before, straight to the queue.
        let mut game = Fake::new();
        game.mp.model_indexes.insert(bert, (0x1240, 6));
        game.mp.unchecked.push(c::HAS_MODEL_LOADED);
        let mut s = Swap::default();
        s.ask(&mut game, Ask::To(bert), FLAGS, t0, &mut |_| {}).unwrap();
        assert_eq!(game.mp.queued.len(), 1);
        assert!(game.mp.called(c::REQUEST_MODEL).is_empty());
    }

    #[test]
    fn the_flags_go_to_slots_three_to_five() {
        let mandy = model_hash("cs_mandy");
        let mut game = Fake::new();
        let mut s = Swap::default();
        let now = Instant::now();
        s.ask(&mut game, Ask::To(mandy), [true, false, true], now, &mut |_| {}).unwrap();
        game.made(0x2000, mandy, [0xB, 0xC], 0x88);
        s.tick(&mut game, now, &mut |_| {});
        assert_eq!(game.mp.called(c::CHANGE_PLAYER_PED), [vec![0, 0xB, 0xC, 1, 0, 1]]);
    }
}
