//! Multiplayer in the running game: the game side of roadmap phase 1
//! (docs/multiplayer.md), on the transport of `palmline-net`. Off unless a
//! switch asks; nothing opens a socket otherwise.
//!
//! - `PALMLINE_MP=hub` with `PALMLINE_MP_TICKET=<bundle>` (from the
//!   launcher) joins a session the session server runs: the game talks to
//!   that server only, and no player learns another's IP address. The
//!   ticket names the lobby, the seat and the player's name.
//! - `PALMLINE_MP=host[:<port>]` hosts a direct session (peer to peer, one
//!   player hosts; port 27650), `PALMLINE_MP=join:<address>[:<port>]` joins
//!   one, for a LAN or a VPN: there everyone who joins sees the host's IP
//!   address (the log warns); `PALMLINE_MP_PASSWORD`, `PALMLINE_MP_NAME`
//!   (the nickname); `PALMLINE_MP_UPNP=1`: a host asks its own router for
//!   its UDP port.
//! - Each in-game tick (`hooks::mod_tick::after_tick`, on the update
//!   thread): the local player read and sent 20 times a second
//!   (`local`); the host's clock and weather sent once a second, a joined
//!   player's set to the host's (`world`); the remote players interpolated
//!   100 ms back and shown by puppets, or logged where no puppet is made
//!   (`puppets`, `session`).
//! - Puppets: no ped-creation command is confirmed, so by default none is
//!   made and the remote players' places are logged. `PALMLINE_MP_CREATE=
//!   <candidate>` (`create`; one of the research's ranks 1, 1b, 1c, 2) makes
//!   them with that unconfirmed candidate; `PALMLINE_MP_CREATE=queue` by
//!   the game's spawn queue without a script (`queue`, unconfirmed too);
//!   `PALMLINE_MP_CREATE=direct` made at once without a script or the queue
//!   (`direct`, unconfirmed).
//! - `PALMLINE_MP_GHOST=circle|echo|join`: the one-PC test (`ghost`), a
//!   second player in this process over 127.0.0.1, ending by itself with a
//!   PASS or FAIL line.
//! - `PALMLINE_MP_PROBE=<steps>`: the probe that tells the candidates apart
//!   in the game (`probe`).
//! - With a session the title's saves, storage, settings and achievements
//!   live in a sandbox made anew from the story's at each start
//!   (`sandbox`, chosen in `run`), so a session never writes the story's.
//!
//! What is called is checked first ([`start`], `game::arm`): the script
//! commands by their bytes, the title code by its bytes (through the
//! trainer's check). The trainer is not switched off here; later stages
//! (the online field, its own save) will.

// `create`, `game`, `local` and `queue` are the trainer's too: its true
// change of the model (`trainer/body.rs`) makes its ped by the spawn queue.
pub(crate) mod create;
mod direct;
pub(crate) mod game;
mod ghost;
pub(crate) mod local;
mod probe;
mod puppets;
pub(crate) mod queue;
pub(crate) mod sandbox;
mod session;
mod world;

use std::net::ToSocketAddrs;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use game::Armed;
use session::{Plan, Session};

static ARMED: OnceLock<Armed> = OnceLock::new();
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static PROBE: Mutex<Option<probe::Probe>> = Mutex::new(None);
/// What a session is opened with when the probe's m10 asks for the ghost.
static GHOST_PLAN: Mutex<Option<(Plan, Option<&'static create::Creator>, Option<u32>)>> = Mutex::new(None);

fn session() -> MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

fn probe() -> MutexGuard<'static, Option<probe::Probe>> {
    PROBE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// The game's BLAKE3 as bytes (zeros where the hex is not 64 digits).
fn blake3_bytes(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    if hex.len() == 64 {
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap_or(0);
        }
    }
    out
}

/// A u32 in hex (`0x` optional).
fn parse_key(v: &str) -> Option<u32> {
    u32::from_str_radix(v.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

/// `PALMLINE_MP_WALK=1`: a walker (with `PALMLINE_MP_MOTION=1` its motion forced).
fn walker() -> Option<puppets::Walker> {
    let on = |name: &str| var(name).is_some_and(|v| v.trim() == "1");
    let walker = on("PALMLINE_MP_WALK").then(|| puppets::Walker::new(on("PALMLINE_MP_MOTION")));
    match &walker {
        Some(w) => tracing::info!(
            "multiplayer: puppets walk (PALMLINE_MP_WALK=1): TASK_GO_TO_PLACE (candidate), placed only when more than {} m off{}",
            puppets::WALK_PLACE,
            if w.motion { "; their motion state forced with the pace (PALMLINE_MP_MOTION=1, FORCE_PED_MOTION_STATE, candidate)" } else { "" }
        ),
        None if on("PALMLINE_MP_MOTION") => tracing::warn!("multiplayer: PALMLINE_MP_MOTION=1 needs PALMLINE_MP_WALK=1: left out"),
        None => {}
    }
    walker
}

fn puppets_for(creator: Option<&'static create::Creator>, key: Option<u32>) -> Box<dyn puppets::Puppets> {
    match creator {
        Some(creator) if creator.shape == create::Shape::Queue => Box::new(puppets::ByQueue::with_walker(walker())),
        Some(creator) if creator.shape == create::Shape::Direct => Box::new(puppets::ByDirect::with_walker(walker())),
        Some(creator) => Box::new(puppets::ByCommands { creator, key }),
        None => Box::new(puppets::LogOnly),
    }
}

/// With a multiplayer switch set: checks what multiplayer calls against
/// the image at `base` (`size` bytes mapped) and arms the session, the
/// ghost test or the probe. Call once before the title runs, after
/// `trainer::start` (whose check of the title code it takes).
pub fn start(blake3_hex: &str, base: usize, size: usize) {
    let (mp, ghost, steps) = (var("PALMLINE_MP"), var("PALMLINE_MP_GHOST"), var("PALMLINE_MP_PROBE"));
    if mp.is_none() && ghost.is_none() && steps.as_deref().is_none_or(|s| s == "0") {
        return;
    }
    let creator = match var("PALMLINE_MP_CREATE").map(|v| create::parse_creator(&v)) {
        Some(Ok(cr)) => Some(cr),
        Some(Err(e)) => {
            tracing::warn!("multiplayer: PALMLINE_MP_CREATE: {e}; no ped is made");
            None
        }
        None => None,
    };
    let key = var("PALMLINE_MP_KEY").and_then(|v| {
        let k = parse_key(&v);
        if k.is_none() {
            tracing::warn!("multiplayer: PALMLINE_MP_KEY={v:?} is no hex u32; left out");
        }
        k
    });
    if !crate::hooks::ingame_tick_hooked() {
        tracing::warn!("multiplayer: the in-game tick is not hooked for this build: nothing runs");
        return;
    }
    let armed = game::arm(blake3_hex, base, size);
    let checked = armed.calls.len();
    let usable = armed.calls.contains_key(&palmline_game::commands::PLAYER_PED_ID);
    tracing::info!(
        "multiplayer: {checked} script commands checked, {} of {} pieces of title code{}",
        armed.code.len(),
        game::groups().collect::<std::collections::BTreeSet<_>>().len(),
        if armed.problems.is_empty() { String::new() } else { format!("; not taken: {}", armed.problems.join("; ")) }
    );
    if !usable {
        tracing::warn!("multiplayer: the script commands are not checked for this build: nothing runs");
        return;
    }
    let ghost = match ghost.as_deref().map(ghost::parse_mode) {
        Some(Ok(g)) => g,
        Some(Err(e)) => {
            tracing::warn!("multiplayer: PALMLINE_MP_GHOST: {e}; no ghost");
            None
        }
        None => None,
    };
    let hub = mp.as_deref().is_some_and(|v| v.trim().eq_ignore_ascii_case("hub"));
    let parsed = if hub {
        Some(session::hub_role(var("PALMLINE_MP_TICKET").as_deref(), palmline_net::hub::unix_now()).map(Some))
    } else {
        mp.as_deref().map(|v| session::parse_role(v, |name, port| (name, port).to_socket_addrs().ok()?.next()))
    };
    let role = match parsed {
        Some(Ok(r)) => r,
        Some(Err(e)) => {
            tracing::warn!("multiplayer: PALMLINE_MP: {e}; no session");
            None
        }
        None => None,
    };
    match &role {
        Some(session::Role::Host { .. }) => tracing::warn!(
            "multiplayer: a DIRECT session: everyone who joins sees this PC's IP address. Sessions through the session server \
             (PALMLINE_MP=hub with a ticket from the launcher) keep it hidden"
        ),
        Some(session::Role::Join(_)) => tracing::warn!(
            "multiplayer: a DIRECT join: the host sees this PC's IP address, and this PC the host's. Sessions through the session \
             server (PALMLINE_MP=hub) keep both hidden"
        ),
        Some(session::Role::Hub(_)) if var("PALMLINE_MP_PASSWORD").is_some() => {
            tracing::warn!("multiplayer: PALMLINE_MP_PASSWORD is left out: a hub session is secured by its ticket")
        }
        _ => {}
    }
    let plan = |role, ghost| Plan {
        role,
        ghost,
        password: var("PALMLINE_MP_PASSWORD"),
        nickname: var("PALMLINE_MP_NAME").filter(|n| palmline_net::wire::valid_nickname(n)),
        blake3: blake3_bytes(blake3_hex),
        upnp: var("PALMLINE_MP_UPNP").as_deref() == Some("1"),
    };
    if var("PALMLINE_MP_UPNP").as_deref() == Some("1") && !matches!(role, Some(session::Role::Host { .. })) {
        tracing::warn!("multiplayer: PALMLINE_MP_UPNP=1 asks the router only for a host (PALMLINE_MP=host): left out");
    }
    if ghost.is_some() && role.is_some() {
        tracing::warn!("multiplayer: PALMLINE_MP_GHOST runs its own loopback session: PALMLINE_MP is left out");
    }
    if ghost.is_some() || role.is_some() {
        let p = plan(if ghost.is_some() { None } else { role }, ghost);
        tracing::info!(
            "multiplayer: {} once a player is in the game; puppets: {}",
            match (&p.ghost, &p.role) {
                (Some(g), _) => format!("the ghost test ({}) starts", g.name()),
                (None, Some(session::Role::Host { port })) => format!("hosting on port {port}"),
                (None, Some(session::Role::Join(a))) => format!("joining {a}"),
                (None, Some(session::Role::Hub(b))) => format!("joining session {} ({} lobby) through the session server", b.session, b.lobby.name()),
                (None, None) => String::new(),
            },
            creator.map_or_else(|| "none, remote players are logged (no confirmed ped creation)".to_owned(), |c| format!("made by the UNCONFIRMED candidate {}", c.label()))
        );
        *session() = Some(Session::new(p, puppets_for(creator, key)));
    } else {
        *GHOST_PLAN.lock().unwrap_or_else(PoisonError::into_inner) = Some((plan(None, Some(ghost::Mode::Circle)), creator, key));
    }
    if let Some(value) = steps.filter(|s| s != "0") {
        match probe::parse_steps(&value) {
            Ok(steps) => {
                tracing::info!(
                    "multiplayer probe (PALMLINE_MP_PROBE={value}): steps {}, once a player is there, {} s apart; ped creation: {}",
                    steps.iter().map(|s| s.label()).collect::<Vec<_>>().join(", "),
                    probe::GAP.as_secs(),
                    creator.map_or_else(|| "none (PALMLINE_MP_CREATE not set)".to_owned(), |c| c.label())
                );
                *probe() = Some(probe::Probe::new(steps, creator, key));
            }
            Err(e) => tracing::warn!("multiplayer probe (PALMLINE_MP_PROBE={value}): not run: {e}"),
        }
    }
    let _ = ARMED.set(armed);
}

/// After each in-game tick, on the title's update thread: the probe's step,
/// then the session's tick.
pub(crate) fn tick() {
    let Some(armed) = ARMED.get() else { return };
    let mut game = game::Live(armed);
    let now = Instant::now();
    let mut wants_ghost = false;
    if let Some(p) = probe().as_mut() {
        p.tick(&mut game, now, &mut |line| tracing::info!("mp probe: {line}"));
        wants_ghost = std::mem::take(&mut p.wants_ghost);
    }
    let mut s = session();
    if wants_ghost
        && s.as_ref().is_none_or(|s| s.over)
        && let Some((plan, creator, key)) = GHOST_PLAN.lock().unwrap_or_else(PoisonError::into_inner).take()
    {
        *s = Some(Session::new(plan, puppets_for(creator, key)));
    }
    if let Some(s) = s.as_mut() {
        s.tick(&mut game, now, &mut |line| tracing::info!("mp: {line}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_hash_and_the_key_read_from_hex() {
        let b = blake3_bytes("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93");
        assert_eq!((b[0], b[31]), (0xb9, 0x93));
        assert_eq!(blake3_bytes("00"), [0; 32]);
        assert_eq!(parse_key("0xE472B687"), Some(0xE472_B687));
        assert_eq!(parse_key("e472b687"), Some(0xE472_B687));
        assert_eq!(parse_key("lucia"), None);
    }

    #[test]
    fn without_start_a_tick_does_nothing() {
        tick();
        assert!(session().is_none());
    }
}
