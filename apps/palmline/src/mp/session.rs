//! The running session in the game: opened at the first tick with a player
//! (so the character is known), then each tick the network, the local
//! player sent at the crate's rate, the host's world sent or a player's
//! applied, the remote players driven (puppets) or logged, and the ghost
//! test's side when one runs.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_game::models::model_hash;
use palmline_net::interp::{PLAYER_HZ, WORLD_HZ};
use palmline_net::{
    Bundle, Character, Client, DEFAULT_PORT, Host, HostConfig, HubJoinConfig, HubRole, Identity, JoinConfig, PlayerId, PlayerInfo, PlayerState,
    SendClock, SessionEvent, SnapshotBuffer,
};

use super::game::Game;
use super::ghost::{self, Ghost, Seen, View};
use super::local::{self, Local};
use super::puppets::{Puppet, Puppets};
use super::world::{self, Applier};

/// What `PALMLINE_MP` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Role {
    Host { port: u16 },
    Join(SocketAddr),
    /// A session the session server runs, joined with the launcher's ticket.
    Hub(Box<Bundle>),
}

/// Everything a session is opened with.
pub(crate) struct Plan {
    pub role: Option<Role>,
    pub ghost: Option<ghost::Mode>,
    pub password: Option<String>,
    pub nickname: Option<String>,
    pub blake3: [u8; 32],
    /// `PALMLINE_MP_UPNP=1`: a host asks its own router for its UDP port.
    pub upnp: bool,
}

/// The story models: Lucia's and Jason's.
pub(crate) fn story_model(c: Character) -> u64 {
    model_hash(match c {
        Character::Lucia => "player_story000_00",
        Character::Jason => "player_story000_01",
    })
}

/// The character a model is (Jason when it is neither).
pub(crate) fn character_of(model: Option<u64>) -> Character {
    if model == Some(story_model(Character::Lucia)) { Character::Lucia } else { Character::Jason }
}

/// Most tries to make one remote player's puppet, and the wait between.
const PUPPET_TRIES: u32 = 3;
const PUPPET_RETRY: f64 = 10.0;
/// A remote player's line, this often (seconds).
const LINE_EVERY: f64 = 2.0;

/// Our end of the session.
enum Net {
    Host(Box<Host>),
    Client(Box<Client>),
}

impl Net {
    fn update(&mut self, dt: Duration) -> Vec<SessionEvent> {
        match self {
            Net::Host(h) => h.update(dt),
            Net::Client(c) => c.update(dt),
        }
    }

    /// Our player id: 0 hosting, the host's answer joined.
    fn me(&self) -> Option<PlayerId> {
        match self {
            Net::Host(_) => Some(PlayerId(0)),
            Net::Client(c) => c.player_id(),
        }
    }

    fn send_player(&mut self, s: PlayerState) {
        match self {
            Net::Host(h) => h.send_player(s),
            Net::Client(c) => c.send_player(s),
        }
    }

    fn close(&mut self) {
        match self {
            Net::Host(h) => h.shutdown(),
            Net::Client(c) => c.disconnect(),
        }
    }
}

/// A remote player as this game sees them.
struct Remote {
    info: Option<PlayerInfo>,
    buffer: SnapshotBuffer<PlayerState>,
    puppet: Option<Puppet>,
    tries: u32,
    retry_at: f64,
    line_at: f64,
    /// This tick's interpolated state and the puppet's read-back.
    sample: Option<PlayerState>,
    puppet_at: Option<[f32; 3]>,
}

impl Remote {
    fn new() -> Remote {
        Remote {
            info: None,
            buffer: SnapshotBuffer::default(),
            puppet: None,
            tries: 0,
            retry_at: 0.0,
            line_at: 0.0,
            sample: None,
            puppet_at: None,
        }
    }

    fn name(&self, id: u8) -> String {
        match &self.info {
            Some(i) => format!("player {id} {:?} ({:?})", i.nickname, i.character),
            None => format!("player {id}"),
        }
    }
}

/// The session's state.
pub(crate) struct Session {
    plan: Plan,
    clock: Instant,
    last: Option<Instant>,
    net: Option<Net>,
    pub(crate) over: bool,
    waiting_said: bool,
    local: Local,
    send: SendClock,
    world_send: SendClock,
    world_seq: u32,
    applier: Applier,
    puppets: Box<dyn Puppets>,
    remotes: BTreeMap<u8, Remote>,
    ghost: Option<Ghost>,
    identity: Option<Identity>,
    own_model: Option<u64>,
    /// Models asked for (`REQUEST_MODEL`), let go at the end.
    requested: Vec<u64>,
    /// The router's port for a host with `PALMLINE_MP_UPNP=1`, taken back
    /// at the end.
    portmap: Option<palmline_net::portmap::Keeper>,
}

impl Session {
    pub(crate) fn new(plan: Plan, puppets: Box<dyn Puppets>) -> Session {
        Session {
            plan,
            clock: Instant::now(),
            last: None,
            net: None,
            over: false,
            waiting_said: false,
            local: Local::default(),
            send: SendClock::new(PLAYER_HZ),
            world_send: SendClock::new(WORLD_HZ),
            world_seq: 0,
            applier: Applier::default(),
            puppets,
            remotes: BTreeMap::new(),
            ghost: None,
            identity: None,
            own_model: None,
            requested: Vec::new(),
            portmap: None,
        }
    }

    /// Our identity, from the player's model.
    fn identity(&self, model: Option<u64>) -> Identity {
        let character = character_of(model);
        let hosting = self.plan.ghost.is_some_and(|g| g != ghost::Mode::Join) || matches!(self.plan.role, Some(Role::Host { .. }));
        let nickname = match &self.plan.role {
            // A hub session's name is the ticket's.
            Some(Role::Hub(b)) if self.plan.ghost.is_none() => b.name.clone(),
            _ => self.plan.nickname.clone().unwrap_or_else(|| if hosting { "Host" } else { "Player" }.to_owned()),
        };
        Identity {
            nickname,
            character,
            palmline_version: env!("CARGO_PKG_VERSION").to_owned(),
            game_blake3: self.plan.blake3,
            mods: Vec::new(),
        }
    }

    /// Opens the session (and the ghost's) at session time `t`.
    fn open(&mut self, game: &mut dyn Game, t: f64, say: &mut dyn FnMut(String)) -> Result<(), String> {
        let model = game.player_model();
        self.own_model = model;
        let id = self.identity(model);
        let host = |bind: SocketAddr, id: &Identity, password: Option<String>| {
            Host::start(HostConfig {
                bind,
                max_players: 4,
                rules: Default::default(),
                identity: id.clone(),
                password,
                session_name: format!("{}'s session", id.nickname),
                discovery: None,
            })
            .map_err(|e| e.to_string())
        };
        let loopback: SocketAddr = "127.0.0.1:0".parse().expect("an address");
        let net = match (self.plan.ghost, &self.plan.role) {
            (Some(ghost::Mode::Join), _) => {
                let g = Ghost::host(&id, t)?;
                let addr = g.addr().ok_or("the ghost has no address")?;
                say(format!("ghost (join): the ghost hosts on {addr}; the game joins it"));
                self.ghost = Some(g);
                Net::Client(Box::new(Client::join(JoinConfig { host: addr, identity: id.clone(), password: None }).map_err(|e| e.to_string())?))
            }
            (Some(mode), _) => {
                let h = host(loopback, &id, None)?;
                let addr = h.local_addr();
                say(format!("ghost ({}): the game hosts on {addr} (loopback only); the ghost joins it", mode.name()));
                self.ghost = Some(Ghost::join(mode, addr, &id, t, self.puppets.makes())?);
                Net::Host(Box::new(h))
            }
            (None, Some(Role::Host { port })) => {
                let h = host(SocketAddr::from(([0, 0, 0, 0], *port)), &id, self.plan.password.clone())?;
                say(format!(
                    "hosting on {} as {:?} ({:?}){}; others join with PALMLINE_MP=join:<this PC's address>:{port}",
                    h.local_addr(),
                    id.nickname,
                    id.character,
                    if self.plan.password.is_some() { ", with a password" } else { ", WITHOUT a password (LAN or VPN only)" }
                ));
                if self.plan.upnp {
                    // Only this network's router is asked, on a thread of its
                    // own; no address goes to any player.
                    let port = h.local_addr().port();
                    say(format!("UPnP (PALMLINE_MP_UPNP=1): asking this network's router to forward UDP port {port}; its answer follows in the log"));
                    self.portmap = Some(palmline_net::portmap::Keeper::start(port));
                }
                Net::Host(Box::new(h))
            }
            (None, Some(Role::Join(addr))) => {
                say(format!("joining {addr} as {:?} ({:?})", id.nickname, id.character));
                Net::Client(Box::new(
                    Client::join(JoinConfig { host: *addr, identity: id.clone(), password: self.plan.password.clone() })
                        .map_err(|e| e.to_string())?,
                ))
            }
            (None, Some(Role::Hub(bundle))) => {
                say(format!(
                    "connecting to the session server: session {}, {} lobby, as {:?}{}",
                    bundle.session,
                    bundle.lobby.name(),
                    bundle.name,
                    if bundle.role == HubRole::Lead { "; this game's clock and weather go to the others" } else { "" }
                ));
                Net::Client(Box::new(
                    Client::join_hub(HubJoinConfig { bundle: (**bundle).clone(), identity: id.clone() }).map_err(|e| e.to_string())?,
                ))
            }
            (None, None) => return Err("nothing asked".to_owned()),
        };
        say(format!("puppets: {}", self.puppets.name()));
        self.identity = Some(id);
        self.net = Some(net);
        Ok(())
    }

    /// One tick at `now`, on the update thread after the in-game tick.
    pub(crate) fn tick(&mut self, game: &mut dyn Game, now: Instant, say: &mut dyn FnMut(String)) {
        if self.over {
            return;
        }
        let dt = self.last.map_or(Duration::ZERO, |l| now.saturating_duration_since(l));
        self.last = Some(now);
        let t = now.saturating_duration_since(self.clock).as_secs_f64();
        let reading = local::read(game);
        if let Some(r) = &reading {
            self.local.update(t, r);
        }
        if self.net.is_none() {
            if reading.is_none() {
                if !self.waiting_said {
                    say("waiting for a player in the game before the session opens".to_owned());
                    self.waiting_said = true;
                }
                return;
            }
            if let Err(e) = self.open(game, t, say) {
                say(format!("the session did not open: {e}"));
                self.end(game, say);
                return;
            }
        }
        // The ghost first: it is the other PC.
        if let Some(g) = &mut self.ghost {
            let join = g.mode() == ghost::Mode::Join;
            let clock = if join { world::read_clock(game).map(|(h, m, _, _)| (h, m)) } else { None };
            let weathers = if join { game.weathers().unwrap_or_default() } else { Vec::new() };
            let current = if join { world::read_weather(game).map(|w| w.to) } else { None };
            let seen = Seen { reading: reading.as_ref(), clock, weathers: &weathers, current };
            g.tick(dt, t, &seen, &mut |l| say(format!("ghost: {l}")));
        }
        let Some(net) = &mut self.net else { return };
        let events = net.update(dt);
        let me = net.me();
        for e in events {
            self.event(game, e, t, me, say);
            if self.over {
                return;
            }
        }
        let Some(net) = &mut self.net else { return };
        if let (Some(r), Some(_)) = (&reading, me)
            && self.send.due(dt)
            && let Some(s) = self.local.state((t * 1000.0) as u64 as u32, r)
        {
            net.send_player(s);
        }
        // The host's clock and weather, or a hub session's lead's.
        let leads = match net {
            Net::Host(_) => true,
            Net::Client(c) => c.is_lead(),
        };
        if leads && self.world_send.due(dt) {
            self.world_seq += 1;
            if let Some(w) = world::read_world(game, self.world_seq, (t * 1000.0) as u64 as u32) {
                match net {
                    Net::Host(h) => h.send_world(w),
                    Net::Client(c) => c.send_world(w),
                }
            }
        }
        self.drive(game, t, say);
        self.ghost_checks(game, t, say);
    }

    fn event(&mut self, game: &mut dyn Game, e: SessionEvent, t: f64, me: Option<PlayerId>, say: &mut dyn FnMut(String)) {
        match e {
            SessionEvent::Joined { you, players, .. } => {
                say(format!("joined as player {}; {} in the session", you.0, players.len()));
                for p in players.into_iter().filter(|p| p.id != you) {
                    let id = p.id.0;
                    self.remotes.entry(id).or_insert_with(Remote::new).info = Some(p);
                }
            }
            SessionEvent::PlayerJoined(p) => {
                say(format!("player {} {:?} ({:?}) joined", p.id.0, p.tag(), p.character));
                let id = p.id.0;
                self.remotes.entry(id).or_insert_with(Remote::new).info = Some(p);
            }
            SessionEvent::PlayerLeft(id) => {
                say(format!("player {} left", id.0));
                self.remove(game, id.0, say);
            }
            SessionEvent::Player(s) => {
                if Some(s.player) != me {
                    self.remotes.entry(s.player.0).or_insert_with(Remote::new).buffer.push(t, s);
                }
            }
            SessionEvent::World(w) => {
                if !matches!(self.net, Some(Net::Host(_))) {
                    self.applier.apply(game, &w, &mut |l| say(format!("host's world: {l}")));
                }
            }
            SessionEvent::Dropped { player, why } => {
                say(format!("dropped {}: {why}", player.map_or_else(|| "a connection".to_owned(), |p| format!("player {}", p.0))));
                if let Some(p) = player {
                    self.remove(game, p.0, say);
                }
            }
            SessionEvent::Rejected(r) => {
                say(format!("the host refused us: {r:?}"));
                self.end(game, say);
            }
            SessionEvent::Disconnected(why) => {
                say(format!("disconnected: {why}"));
                self.end(game, say);
            }
            SessionEvent::Vehicle(_)
            | SessionEvent::VehicleGone { .. }
            | SessionEvent::VehicleTransferred { .. }
            | SessionEvent::VehicleClaimDenied { .. }
            | SessionEvent::Shot(_)
            | SessionEvent::Hit(_)
            | SessionEvent::Vitals { .. }
            | SessionEvent::Died { .. } => {}
        }
    }

    fn remove(&mut self, game: &mut dyn Game, id: u8, say: &mut dyn FnMut(String)) {
        if let Some(r) = self.remotes.remove(&id)
            && let Some(p) = r.puppet
        {
            self.puppets.delete(game, p, say);
        }
    }

    /// The model for a remote player's puppet: their character's when it
    /// is in memory (`HAS_MODEL_LOADED`; the game keeps both story models
    /// loaded, the lead's probe of 2026-12-11), else the local player's own
    /// (certainly loaded), and their character's asked for.
    fn puppet_model(&mut self, game: &mut dyn Game, character: Character) -> Option<u64> {
        let wanted = story_model(character);
        let is_ped = game.call(c::IS_MODEL_A_PED, &[wanted], 1).is_some_and(|r| r[0] & 0xFF == 1);
        if is_ped {
            if game.call(c::HAS_MODEL_LOADED, &[wanted], 1).is_some_and(|r| r[0] & 0xFF == 1) {
                return Some(wanted);
            }
            if !self.requested.contains(&wanted) && game.call(c::REQUEST_MODEL, &[wanted], 0).is_some() {
                self.requested.push(wanted);
            }
        }
        self.own_model
    }

    /// The remote players: each one's place now, its puppet made, moved and
    /// read, or a line.
    fn drive(&mut self, game: &mut dyn Game, t: f64, say: &mut dyn FnMut(String)) {
        let ids: Vec<u8> = self.remotes.keys().copied().collect();
        for id in ids {
            let (sample, character) = {
                let r = self.remotes.get_mut(&id).expect("listed");
                r.sample = r.buffer.sample(t);
                r.puppet_at = None;
                (r.sample, r.info.as_ref().map_or(Character::Jason, |i| i.character))
            };
            let Some(s) = sample else { continue };
            if self.puppets.makes() {
                let due = {
                    let r = &self.remotes[&id];
                    r.puppet.is_none() && r.tries < PUPPET_TRIES && t >= r.retry_at
                };
                if due && let Some(model) = self.puppet_model(game, character) {
                    let name = self.remotes[&id].name(id);
                    let made = self.puppets.create(game, model, s.position, s.heading, &mut |l| say(format!("{name}: {l}")));
                    let r = self.remotes.get_mut(&id).expect("listed");
                    r.tries += 1;
                    r.retry_at = t + PUPPET_RETRY;
                    r.puppet = made;
                    if made.is_none() && r.tries == PUPPET_TRIES {
                        say(format!("{name}: no puppet after {PUPPET_TRIES} tries: logged instead"));
                    }
                }
                // A puppet asked at a try may come ticks later: taken then, not at the next try.
                if self.remotes[&id].puppet.is_none() {
                    let name = self.remotes[&id].name(id);
                    if let Some(p) = self.puppets.poll(game, &mut |l| say(format!("{name}: {l}"))) {
                        self.remotes.get_mut(&id).expect("listed").puppet = Some(p);
                    }
                }
                let puppet = self.remotes[&id].puppet;
                if let Some(p) = puppet {
                    self.puppets.place(game, &p, s.position, s.heading);
                    let at = self.puppets.read(game, &p);
                    let r = self.remotes.get_mut(&id).expect("listed");
                    r.puppet_at = at;
                    if at.is_none() {
                        say(format!("{}: its puppet is gone", r.name(id)));
                        r.puppet = None;
                    }
                }
            }
            let r = self.remotes.get_mut(&id).expect("listed");
            if t >= r.line_at {
                r.line_at = t + LINE_EVERY;
                let p = s.position;
                say(format!(
                    "{} at {:.2}, {:.2}, {:.2}, heading {:.2}, {:?}{}",
                    r.name(id),
                    p[0],
                    p[1],
                    p[2],
                    s.heading,
                    s.anim.motion,
                    match (r.puppet, r.puppet_at) {
                        (Some(_), Some(a)) => format!("; its puppet at {:.2}, {:.2}, {:.2}", a[0], a[1], a[2]),
                        _ => " (interpolated; no puppet)".to_owned(),
                    }
                ));
            }
        }
    }

    /// The ghost's view of this tick, and its end.
    fn ghost_checks(&mut self, game: &mut dyn Game, t: f64, say: &mut dyn FnMut(String)) {
        let Some(g) = &mut self.ghost else { return };
        let join = g.mode() == ghost::Mode::Join;
        let remote = g.player().and_then(|id| self.remotes.get(&id.0));
        let view = View {
            sample: remote.and_then(|r| r.sample),
            puppet: remote.and_then(|r| r.puppet.map(|_| r.puppet_at)),
            clock: if join { world::read_clock(game).map(|(h, m, _, _)| (h, m)) } else { None },
            weather: if join { world::read_weather(game) } else { None },
            joined: self.net.as_ref().and_then(Net::me).is_some(),
        };
        g.observe(t, &view);
        if g.due(t) {
            say(format!("ghost: {}", g.verdict()));
            say("ghost: the test is over; the session closes".to_owned());
            self.end(game, say);
        }
    }

    /// Ends the session: puppets deleted, models let go, sockets closed.
    pub(crate) fn end(&mut self, game: &mut dyn Game, say: &mut dyn FnMut(String)) {
        if self.over {
            return;
        }
        let ids: Vec<u8> = self.remotes.keys().copied().collect();
        for id in ids {
            self.remove(game, id, say);
        }
        for m in std::mem::take(&mut self.requested) {
            game.call(c::SET_MODEL_AS_NO_LONGER_NEEDED, &[m], 0);
        }
        if let Some(n) = &mut self.net {
            n.close();
        }
        // The router's port taken back (waited for a few seconds at most).
        if let Some(mut k) = self.portmap.take() {
            k.stop();
        }
        if let Some(g) = &mut self.ghost {
            g.close();
        }
        self.over = true;
        say("the session is over".to_owned());
    }
}

/// `PALMLINE_MP=hub`'s role: the bundle in `PALMLINE_MP_TICKET`, checked
/// (format, expiry, connect token) at `now` (unix seconds).
pub(crate) fn hub_role(ticket: Option<&str>, now: u64) -> Result<Role, String> {
    let text = ticket
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or("PALMLINE_MP=hub needs PALMLINE_MP_TICKET, the session ticket from the launcher")?;
    Ok(Role::Hub(Box::new(Bundle::from_text(text, now)?)))
}

/// `PALMLINE_MP`'s value: `host`, `host:<port>`, `join:<address>`
/// (`<ip>`, `<ip>:<port>`, `[<ipv6>]:<port>` or `<name>[:<port>]`, the port
/// 27650 when left out); `None` off. `resolve` turns a name into an address.
pub(crate) fn parse_role(value: &str, resolve: impl Fn(&str, u16) -> Option<SocketAddr>) -> Result<Option<Role>, String> {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    if matches!(lower.as_str(), "" | "0" | "off" | "no" | "false") {
        return Ok(None);
    }
    if lower == "host" {
        return Ok(Some(Role::Host { port: DEFAULT_PORT }));
    }
    if let Some(port) = lower.strip_prefix("host:") {
        let port = port.parse::<u16>().ok().filter(|&p| p >= 1024).ok_or_else(|| format!("{port:?} is no port from 1024 to 65535"))?;
        return Ok(Some(Role::Host { port }));
    }
    if let Some(addr) = v.get(5..).filter(|_| lower.starts_with("join:")).map(str::trim) {
        if addr.is_empty() {
            return Err("join: needs an address".to_owned());
        }
        if let Ok(a) = addr.parse::<SocketAddr>() {
            return Ok(Some(Role::Join(a)));
        }
        if let Ok(ip) = addr.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>() {
            return Ok(Some(Role::Join(SocketAddr::new(ip, DEFAULT_PORT))));
        }
        let (name, port) = match addr.rsplit_once(':') {
            Some((n, p)) => (n, p.parse::<u16>().map_err(|_| format!("{p:?} is no port"))?),
            None => (addr, DEFAULT_PORT),
        };
        return resolve(name, port).map(|a| Some(Role::Join(a))).ok_or_else(|| format!("{name:?} could not be resolved"));
    }
    Err(format!("{v:?}: use host, host:<port> or join:<address>[:<port>]"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::game::tests::Fake;
    use crate::mp::puppets::LogOnly;

    #[test]
    fn the_role_parses() {
        let none = |_: &str, _: u16| None;
        assert_eq!(parse_role("", none), Ok(None));
        assert_eq!(parse_role("off", none), Ok(None));
        assert_eq!(parse_role("host", none), Ok(Some(Role::Host { port: 27650 })));
        assert_eq!(parse_role("HOST:28000", none), Ok(Some(Role::Host { port: 28000 })));
        assert!(parse_role("host:80", none).is_err());
        assert_eq!(parse_role("join:192.168.1.5", none), Ok(Some(Role::Join("192.168.1.5:27650".parse().unwrap()))));
        assert_eq!(parse_role("join:10.0.0.2:28000", none), Ok(Some(Role::Join("10.0.0.2:28000".parse().unwrap()))));
        assert_eq!(parse_role("join:[::1]:28000", none), Ok(Some(Role::Join("[::1]:28000".parse().unwrap()))));
        assert_eq!(parse_role("join:::1", none), Ok(Some(Role::Join("[::1]:27650".parse().unwrap()))));
        let named = |n: &str, p: u16| (n == "pc.lan").then(|| SocketAddr::from(([10, 0, 0, 9], p)));
        assert_eq!(parse_role("join:pc.lan", named), Ok(Some(Role::Join("10.0.0.9:27650".parse().unwrap()))));
        assert_eq!(parse_role("join:pc.lan:28001", named), Ok(Some(Role::Join("10.0.0.9:28001".parse().unwrap()))));
        assert!(parse_role("join:other.lan", named).is_err());
        assert!(parse_role("join:", none).is_err());
        assert!(parse_role("serve", none).is_err());
    }

    fn hub_bundle(expires_in: u64, role: HubRole) -> Bundle {
        use palmline_net::hub::{self, HubIdentity, LobbyType};
        let now = hub::unix_now();
        let identity = HubIdentity {
            account: 5,
            session: 9,
            lobby: LobbyType::Friends,
            role,
            avatar: 0,
            name: "Möwe".into(),
            crew_tag: String::new(),
        };
        let key = hub::session_netcode_key(&[1; 32], 9);
        Bundle {
            role,
            lobby: LobbyType::Friends,
            mods_allowed: false,
            // A port nobody listens on: the session keeps asking to be bound.
            hub: "127.0.0.1:9".into(),
            session: 9,
            peer: 1,
            expires: now + expires_in,
            name: "Möwe".into(),
            crew_tag: String::new(),
            ticket: vec![1; 112],
            connect_token: hub::connect_token(&key, 1, &identity, Duration::from_secs(now), 600).unwrap(),
        }
    }

    #[test]
    fn the_hub_role_reads_the_ticket() {
        let now = palmline_net::hub::unix_now();
        assert!(hub_role(None, now).unwrap_err().contains("PALMLINE_MP_TICKET"));
        assert!(hub_role(Some("  "), now).is_err());
        assert!(hub_role(Some("not a ticket!"), now).is_err());
        let b = hub_bundle(600, HubRole::Member);
        assert_eq!(hub_role(Some(&b.to_text()), now), Ok(Role::Hub(Box::new(b.clone()))));
        assert!(hub_role(Some(&b.to_text()), b.expires).unwrap_err().contains("expired"));
    }

    /// A hub session opens with the ticket's name and keeps asking the
    /// session server to bind it; nothing is created in the game.
    #[test]
    fn a_hub_session_opens_with_the_tickets_name() {
        let mut game = Fake::with_player();
        let b = hub_bundle(600, HubRole::Lead);
        let plan = Plan { role: Some(Role::Hub(Box::new(b))), ghost: None, password: None, nickname: Some("Other".into()), blake3: [3; 32], upnp: false };
        let mut s = Session::new(plan, Box::new(LogOnly));
        let mut lines = Vec::new();
        for _ in 0..5 {
            s.tick(&mut game, Instant::now(), &mut |l| lines.push(l));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(lines.iter().any(|l| l.contains("connecting to the session server") && l.contains("Möwe")), "{lines:?}");
        assert_eq!(s.identity.as_ref().unwrap().nickname, "Möwe");
        assert!(!s.over, "{lines:?}");
        s.end(&mut game, &mut |l| lines.push(l));
        assert!(s.over);
    }

    #[test]
    fn the_character_follows_the_model() {
        assert_eq!(character_of(Some(story_model(Character::Lucia))), Character::Lucia);
        assert_eq!(character_of(Some(story_model(Character::Jason))), Character::Jason);
        assert_eq!(character_of(None), Character::Jason);
    }

    fn plan(ghost: Option<ghost::Mode>) -> Plan {
        Plan { role: None, ghost, password: None, nickname: None, blake3: [3; 32], upnp: false }
    }

    /// The circle ghost end to end through the session, with a stand-in
    /// game and log-only puppets: the session opens on loopback, takes the
    /// ghost's states and logs them; no creation candidate is called.
    #[test]
    fn a_circle_ghost_session_runs_without_creating_anything() {
        let mut game = Fake::with_player();
        game.answers.insert(c::GET_CLOCK_HOURS, vec![10]);
        let mut s = Session::new(plan(Some(ghost::Mode::Circle)), Box::new(LogOnly));
        let mut lines = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(16));
            s.tick(&mut game, Instant::now(), &mut |l| lines.push(l));
        }
        assert!(lines.iter().any(|l| l.contains("the ghost joins it")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("player 1") && l.contains("no puppet")), "{lines:?}");
        let ghost = s.ghost.as_ref().unwrap();
        assert!(ghost.player().is_some());
        for cr in palmline_game::commands::CREATE_PED_CANDIDATES {
            assert!(game.called(cr).is_empty());
        }
        s.end(&mut game, &mut |l| lines.push(l));
        assert!(s.over);
    }

    /// With a creation candidate chosen: the ghost's puppet is made once (of
    /// the player's own model, the ghost's not being loaded), moved every
    /// tick, read back, and deleted at the end.
    #[test]
    fn a_circle_ghost_session_with_puppets_makes_moves_and_deletes_one() {
        use crate::mp::create::CREATORS;
        use crate::mp::puppets::ByCommands;
        let mut game = Fake::with_player();
        game.answers.insert(c::GET_CLOCK_HOURS, vec![10]);
        let own = story_model(Character::Lucia);
        game.answers.insert(CREATORS[3].hash, vec![0x2000]);
        game.models.insert(0x2000, own);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [10.0, 20.0, 5.0]);
        let mut s = Session::new(plan(Some(ghost::Mode::Circle)), Box::new(ByCommands { creator: &CREATORS[3], key: None }));
        let mut lines = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(16));
            s.tick(&mut game, Instant::now(), &mut |l| lines.push(l));
        }
        assert_eq!(game.called(CREATORS[3].hash).len(), 1, "{lines:?}");
        assert_eq!(game.called(CREATORS[3].hash)[0][0], own, "the player's own model");
        assert!(game.called(c::SET_ENTITY_COORDS).len() > 20);
        assert!(game.called(c::SET_ENTITY_COORDS).iter().all(|a| a[..2] == [0xB, 0xC]), "only the puppet is moved");
        assert!(lines.iter().any(|l| l.contains("its puppet at")), "{lines:?}");
        s.end(&mut game, &mut |l| lines.push(l));
        assert_eq!(game.called(c::DELETE_ENTITY), [vec![0xB, 0xC]]);
    }

    /// A puppet's model: the remote player's character's when
    /// `HAS_MODEL_LOADED` says so (not the candidate `HAS_MODEL_LOADED_A`),
    /// else the player's own, the character's asked for once.
    #[test]
    fn the_puppet_takes_the_remote_characters_model_once_it_is_loaded() {
        let mut game = Fake::with_player();
        let jason = story_model(Character::Jason);
        let own = story_model(Character::Lucia);
        game.answers.insert(c::IS_MODEL_A_PED, vec![1]);
        game.answers.insert(c::HAS_MODEL_LOADED_A, vec![1]);
        game.answers.insert(c::HAS_MODEL_LOADED, vec![0]);
        let mut s = Session::new(plan(None), Box::new(LogOnly));
        s.own_model = Some(own);
        assert_eq!(s.puppet_model(&mut game, Character::Jason), Some(own), "HAS_MODEL_LOADED_A is no gate");
        assert_eq!(s.puppet_model(&mut game, Character::Jason), Some(own));
        assert_eq!(game.called(c::REQUEST_MODEL), [vec![jason]], "asked once");
        assert!(game.called(c::SET_MODEL_AS_NO_LONGER_NEEDED).is_empty());
        game.answers.insert(c::HAS_MODEL_LOADED, vec![1]);
        assert_eq!(s.puppet_model(&mut game, Character::Jason), Some(jason));
        assert_eq!(game.called(c::HAS_MODEL_LOADED).len(), 3);
    }

    /// The join ghost: the game joins the ghost's loopback session and sets
    /// its clock (6 hours on) and a weather of its table from the ghost's world.
    #[test]
    fn a_join_ghost_session_applies_the_ghosts_world() {
        let mut game = Fake::with_player();
        game.answers.insert(c::GET_CLOCK_HOURS, vec![10]);
        game.answers.insert(c::GET_CLOCK_MINUTES, vec![0]);
        game.weathers = Some(vec![0x1111, 0x2222]);
        let mut s = Session::new(plan(Some(ghost::Mode::Join)), Box::new(LogOnly));
        let mut lines = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(16));
            s.tick(&mut game, Instant::now(), &mut |l| lines.push(l));
        }
        assert!(lines.iter().any(|l| l.starts_with("joined as player 1")), "{lines:?}");
        assert!(game.called(c::SET_CLOCK_TIME).contains(&vec![16, 0, 0, 0]), "{lines:?}");
        assert!(game.called(c::SET_CURR_WEATHER_STATE).contains(&vec![0x1111, 0x1111, 0, 0]), "{lines:?}");
        s.end(&mut game, &mut |l| lines.push(l));
    }

    #[test]
    fn without_a_player_no_socket_opens() {
        let mut game = Fake::default();
        let mut s = Session::new(plan(Some(ghost::Mode::Circle)), Box::new(LogOnly));
        let mut lines = Vec::new();
        s.tick(&mut game, Instant::now(), &mut |l| lines.push(l));
        s.tick(&mut game, Instant::now(), &mut |l| lines.push(l));
        assert!(s.net.is_none() && s.ghost.is_none());
        assert_eq!(lines.len(), 1, "{lines:?}");
    }
}
