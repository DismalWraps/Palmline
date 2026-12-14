// SPDX-License-Identifier: GPL-3.0-or-later
//! Sessions: one player hosts, the others join by address (or find the host
//! with [`crate::discovery`]). Transport: renet's channels over netcode's
//! UDP connections.
//!
//! - **Handshake.** After netcode connects, the joining side sends `Hello`
//!   (protocol version, Palmline version, game BLAKE3, nickname, character,
//!   mods). The host answers `Welcome` or `Reject`, then tells everyone
//!   `PlayerJoined`. A connection that has not sent a good `Hello` within
//!   [`HELLO_TIMEOUT`] is dropped.
//! - **Authority.** A player's transform comes only from that player; the
//!   host stamps the sender's id on what it relays. A vehicle's state comes
//!   from its owner. Clock and weather come only from the host.
//! - **Vehicles change hands through the host.** A player claims another's
//!   vehicle (`VehicleClaim`); the host grants the first claim
//!   (`VehicleTransfer` to everyone: the vehicle's old identity, owner and
//!   id, becomes the new one) or refuses it (`VehicleDenied`). The old
//!   identity falls silent: its owner's sends are dropped here, the host
//!   drops what still arrives under it, and receivers ignore late states
//!   of it for [`STALE_WINDOW`].
//! - **Combat.** Shots travel for show only. A hit is the shooter's word:
//!   the host forwards it to the target alone, only when the rules allow
//!   PvP and the two are within weapon range of each other as last seen;
//!   the target's game applies it and reports its vitals and its death.
//! - **Limits.** Message size per channel (`wire`), a message rate per
//!   connection ([`MAX_CONTROL_PER_SEC`], [`MAX_STATE_PER_SEC`]), renet's
//!   channel memory caps. A connection over a limit, or sending a message it
//!   may not send, is dropped.
//! - **Password.** With one, every packet is encrypted and authenticated
//!   (netcode: XChaCha20-Poly1305 for the connect token, ChaCha20-Poly1305
//!   per packet) with a key both sides derive from it; a wrong password
//!   gets no answer. Without one, packets are plain: for a LAN or a VPN.
//!   In direct sessions the joining players see the host's address.
//! - **Hub seat.** [`Host::start_hub`] runs the same session logic inside a
//!   hub (`crate::hub`): no socket and no player of its own, players known
//!   by virtual addresses and by the identity of their tickets (account,
//!   name, crew tag), the lead's clock and weather relayed, an
//!   [`Inspector`] asked before anything is relayed. [`Client::join_hub`]
//!   joins such a session with a launcher's bundle.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use renet::{ChannelConfig, ClientId, ConnectionConfig, RenetClient, RenetServer, SendType, ServerEvent};
use renet_netcode::{ClientAuthentication, ConnectToken, NetcodeClientTransport, ServerAuthentication, ServerConfig};

use crate::discovery::{Announce, LanResponder};
use crate::hub::{self, Bundle, HubIdentity, HubLink, HubRole, LinkStats};
use crate::transport::{ServerIo, ServerTransport};
use crate::wire::{
    self, BodyPart, Channel, Character, ClaimDenied, DecodeError, Hello, Hit, Message, PlayerId, PlayerInfo, PlayerState, PROTOCOL_VERSION, Reject,
    RejectReason, SessionRules, Shot, VehicleId, VehicleState, Welcome, WorldState,
};

/// The default UDP port of a session.
pub const DEFAULT_PORT: u16 = 27650;
/// netcode's protocol id for Palmline sessions. It stays the same across
/// protocol versions, so that a mismatch gets a `Reject` that says so
/// instead of silence.
pub const NETCODE_PROTOCOL_ID: u64 = u64::from_le_bytes(*b"PLMLNET1");
/// How long a connection may take to send its `Hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long joining may take before it is given up.
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Control messages a connection may send per second (hits included).
pub const MAX_CONTROL_PER_SEC: u32 = 40;
/// State messages a connection may send per second (players, vehicles, shots).
pub const MAX_STATE_PER_SEC: u32 = 120;
/// The most vehicles a player may have at once; states of more are not
/// relayed and claims beyond it are refused.
pub const MAX_VEHICLES_PER_PLAYER: usize = 64;
/// How long a vehicle's old identity stays silenced after it changed hands:
/// longer than a state message may be late.
pub const STALE_WINDOW: Duration = Duration::from_secs(2);
/// How long a rejected connection is kept so the `Reject` gets through.
const CLOSE_GRACE: Duration = Duration::from_millis(500);

/// The address netcode's host list carries in password sessions (see
/// [`password_token`]); never connected to.
const SESSION_MARKER: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0));

/// Who a player is: what the joining side or the host says about itself.
#[derive(Debug, Clone)]
pub struct Identity {
    pub nickname: String,
    pub character: Character,
    /// Palmline's version; host and players must run the same.
    pub palmline_version: String,
    /// BLAKE3 of the game executable; host and players must run the same.
    pub game_blake3: [u8; 32],
    /// Ids of the mods running: shown to the others, not enforced.
    pub mods: Vec<String>,
}

/// A host's settings.
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Where to listen, e.g. `0.0.0.0:27650`.
    pub bind: SocketAddr,
    /// The most players, the host included (2 to [`wire::MAX_PLAYERS`]).
    pub max_players: usize,
    pub rules: SessionRules,
    pub identity: Identity,
    pub password: Option<String>,
    /// The session's name in LAN discovery.
    pub session_name: String,
    /// Answer LAN discovery on this address (opt-in), e.g. `0.0.0.0:27651`.
    pub discovery: Option<SocketAddr>,
}

/// A joining player's settings.
#[derive(Debug, Clone)]
pub struct JoinConfig {
    pub host: SocketAddr,
    pub identity: Identity,
    pub password: Option<String>,
}

/// A hub session's settings (the hub's side): no player of its own.
#[derive(Debug, Clone)]
pub struct HubHostConfig {
    pub session: u64,
    /// The session's netcode key (`hub::session_netcode_key`).
    pub netcode_key: [u8; 32],
    /// The most players (1 to [`wire::MAX_PLAYERS`]).
    pub max_players: usize,
    pub rules: SessionRules,
}

/// A player's settings for a hub session.
#[derive(Debug, Clone)]
pub struct HubJoinConfig {
    pub bundle: Bundle,
    /// The nickname is replaced by the ticket's name.
    pub identity: Identity,
}

/// What a hub checks before the session relays a player's message
/// (plausibility: speed, teleports; progress counting).
pub trait Inspector: Send {
    /// A message of a joined player, before it is relayed.
    fn inspect(&mut self, player: PlayerId, message: &Message, now: Instant) -> Verdict;
    /// A player was taken in.
    fn joined(&mut self, _info: &PlayerInfo) {}
    /// A player left or was dropped.
    fn left(&mut self, _player: PlayerId) {}
}

/// An inspector's ruling on one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Relay,
    /// Not relayed; the player stays.
    Drop,
    /// The player is dropped, and why.
    Kick(String),
}

/// The hub's part of a host.
struct HubSeat {
    session: u64,
    /// The lead's connection: its clock and weather go to the others.
    lead: Option<ClientId>,
    /// The first player's Palmline version and game build: the others' must match.
    pinned: Option<(String, [u8; 32])>,
    /// The tickets' identities, by connection.
    identities: HashMap<ClientId, HubIdentity>,
}

/// What happened in a session since the last update.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// The host took us in (joining side).
    Joined { you: PlayerId, rules: SessionRules, players: Vec<PlayerInfo> },
    /// The host turned us away (joining side).
    Rejected(Reject),
    PlayerJoined(PlayerInfo),
    PlayerLeft(PlayerId),
    Player(PlayerState),
    Vehicle(VehicleState),
    VehicleGone { owner: PlayerId, vehicle: VehicleId },
    /// The host gave a vehicle to another player (everyone hears it, the
    /// host too): from now on `to` is its identity and its new owner sends
    /// its state. The old owner stops driving it; its sends under the old
    /// id are dropped until it lets go of the id with `vehicle_gone`.
    VehicleTransferred { from: (PlayerId, VehicleId), to: (PlayerId, VehicleId) },
    /// The host refused our claim (joining side).
    VehicleClaimDenied { owner: PlayerId, vehicle: VehicleId, reason: ClaimDenied },
    World(WorldState),
    /// Another player's shot, to show.
    Shot(Shot),
    /// Another player hit us: ours to apply (the host checked the rules
    /// and the range).
    Hit(Hit),
    /// Another player's health and armour.
    Vitals { player: PlayerId, health: u16, armour: u16 },
    /// A player died, and who killed it.
    Died { player: PlayerId, killer: Option<PlayerId>, weapon: u32 },
    /// A connection was dropped by the host for breaking a rule (host side).
    Dropped { player: Option<PlayerId>, why: String },
    /// The session ended for us (joining side), and why.
    Disconnected(String),
}

/// Why a session could not start.
#[derive(Debug)]
pub enum NetError {
    Io(std::io::Error),
    Config(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::Io(e) => write!(f, "network: {e}"),
            NetError::Config(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for NetError {}

impl From<std::io::Error> for NetError {
    fn from(e: std::io::Error) -> Self {
        NetError::Io(e)
    }
}

fn unix_now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// The 32-byte session key of a password: BLAKE3's key derivation, then
/// 2^16 rounds of keyed BLAKE3 so a guess costs more. Use a long password.
pub fn session_key(password: &str) -> [u8; 32] {
    let mut key = blake3::derive_key("palmline-net 2026-12 session key v1", password.as_bytes());
    for _ in 0..(1 << 16) {
        key = *blake3::keyed_hash(&key, password.as_bytes()).as_bytes();
    }
    key
}

/// The connect token a joining player makes itself in a password session:
/// netcode wants the host's address in the token's list and the host to
/// find one of its own in it. The host cannot know the address it is
/// reached at (NAT, VPN), so both sides put [`SESSION_MARKER`] in: the
/// token is still bound to the session key.
fn password_token(host: SocketAddr, client_id: u64, key: &[u8; 32]) -> Result<ConnectToken, NetError> {
    ConnectToken::generate(unix_now(), NETCODE_PROTOCOL_ID, 300, client_id, 15, vec![host, SESSION_MARKER], None, key)
        .map_err(|e| NetError::Config(format!("connect token: {e}")))
}

/// Channel memory: what a side may hold of the other's messages.
fn connection_config() -> ConnectionConfig {
    let channels = |control_bytes: usize, state_bytes: usize| {
        vec![
            ChannelConfig {
                channel_id: Channel::Control.id(),
                max_memory_usage_bytes: control_bytes,
                send_type: SendType::ReliableOrdered { resend_time: Duration::from_millis(200) },
            },
            ChannelConfig { channel_id: Channel::State.id(), max_memory_usage_bytes: state_bytes, send_type: SendType::Unreliable },
        ]
    };
    ConnectionConfig {
        available_bytes_per_tick: 60_000,
        server_channels_config: channels(256 * 1024, 256 * 1024),
        client_channels_config: channels(64 * 1024, 64 * 1024),
    }
}

/// Counts a connection's messages per second.
#[derive(Debug, Clone)]
struct RateWindow {
    start: Instant,
    control: u32,
    state: u32,
}

impl RateWindow {
    fn new(now: Instant) -> RateWindow {
        RateWindow { start: now, control: 0, state: 0 }
    }

    /// Counts one message: whether it is within the limit.
    fn count(&mut self, now: Instant, channel: Channel) -> bool {
        if now.duration_since(self.start) >= Duration::from_secs(1) {
            *self = RateWindow::new(now);
        }
        match channel {
            Channel::Control => {
                self.control += 1;
                self.control <= MAX_CONTROL_PER_SEC
            }
            Channel::State => {
                self.state += 1;
                self.state <= MAX_STATE_PER_SEC
            }
        }
    }
}

#[derive(Debug, Clone)]
enum PeerState {
    AwaitingHello { since: Instant },
    Joined(PlayerId),
    /// Rejected or dropped: messages ignored, disconnected at `at`.
    Closing { at: Instant },
}

#[derive(Debug, Clone)]
struct Peer {
    state: PeerState,
    rate: RateWindow,
}

/// The hosting side of a session. It is a player too (id 0).
pub struct Host {
    server: RenetServer,
    transport: ServerTransport,
    discovery: Option<LanResponder>,
    config: HostConfig,
    peers: HashMap<ClientId, Peer>,
    players: BTreeMap<PlayerId, (PlayerInfo, Option<ClientId>)>,
    addr: SocketAddr,
    /// Every vehicle whose state is relayed now: (owner, id).
    vehicles: BTreeSet<(PlayerId, VehicleId)>,
    /// Old identities of vehicles that changed hands, and when.
    moved: Vec<((PlayerId, VehicleId), Instant)>,
    /// Ids of the host's own that it gave away and has not let go of.
    given_away: HashSet<VehicleId>,
    /// Events of the host's own calls, for the next update.
    pending: Vec<SessionEvent>,
    /// Each player's last place, for the range of hits.
    places: HashMap<PlayerId, [f32; 3]>,
    /// Set when a hub runs the session.
    hub: Option<HubSeat>,
    inspector: Option<Box<dyn Inspector>>,
}

impl Host {
    /// Opens the session: binds the UDP port (and the discovery port, when
    /// asked for).
    pub fn start(config: HostConfig) -> Result<Host, NetError> {
        if !(2..=wire::MAX_PLAYERS).contains(&config.max_players) {
            return Err(NetError::Config(format!("max_players must be 2 to {}", wire::MAX_PLAYERS)));
        }
        if !wire::valid_nickname(&config.identity.nickname) {
            return Err(NetError::Config("the nickname must be 1 to 24 characters".to_owned()));
        }
        let socket = UdpSocket::bind(config.bind)?;
        let addr = socket.local_addr()?;
        let (authentication, public_addresses) = match &config.password {
            Some(p) => (ServerAuthentication::Secure { private_key: session_key(p) }, vec![SESSION_MARKER]),
            None => (ServerAuthentication::Unsecure, vec![addr]),
        };
        let server_config = ServerConfig {
            current_time: unix_now(),
            max_clients: config.max_players - 1,
            protocol_id: NETCODE_PROTOCOL_ID,
            public_addresses,
            authentication,
        };
        let transport = ServerTransport::new(server_config, ServerIo::Udp(socket))?;
        let discovery = config.discovery.map(LanResponder::bind).transpose()?;
        let me = PlayerInfo::new(PlayerId(0), config.identity.nickname.clone(), config.identity.character);
        let mut players = BTreeMap::new();
        players.insert(me.id, (me, None));
        Ok(Host {
            server: RenetServer::new(connection_config()),
            transport,
            discovery,
            config,
            peers: HashMap::new(),
            players,
            addr,
            vehicles: BTreeSet::new(),
            moved: Vec::new(),
            given_away: HashSet::new(),
            pending: Vec::new(),
            places: HashMap::new(),
            hub: None,
            inspector: None,
        })
    }

    /// Opens a session run by a hub: no socket and no player of its own.
    /// [`Host::hub_deliver`] brings it its datagrams, [`Host::hub_outgoing`]
    /// takes what it sends. Players are known by their tickets' identities;
    /// a `Hello` must carry the ticket's name.
    pub fn start_hub(config: HubHostConfig) -> Result<Host, NetError> {
        if !(1..=wire::MAX_PLAYERS).contains(&config.max_players) {
            return Err(NetError::Config(format!("max_players must be 1 to {}", wire::MAX_PLAYERS)));
        }
        let server_config = ServerConfig {
            current_time: unix_now(),
            max_clients: config.max_players,
            protocol_id: NETCODE_PROTOCOL_ID,
            public_addresses: vec![hub::HUB_MARKER],
            authentication: ServerAuthentication::Secure { private_key: config.netcode_key },
        };
        let transport = ServerTransport::new(server_config, ServerIo::Hub { inbox: Default::default(), outbox: Vec::new() })?;
        let identity = Identity {
            nickname: "hub".to_owned(),
            character: Character::Jason,
            palmline_version: String::new(),
            game_blake3: [0; 32],
            mods: Vec::new(),
        };
        Ok(Host {
            server: RenetServer::new(connection_config()),
            transport,
            discovery: None,
            config: HostConfig {
                bind: hub::HUB_MARKER,
                max_players: config.max_players,
                rules: config.rules,
                identity,
                password: None,
                session_name: format!("hub session {}", config.session),
                discovery: None,
            },
            peers: HashMap::new(),
            players: BTreeMap::new(),
            addr: hub::HUB_MARKER,
            vehicles: BTreeSet::new(),
            moved: Vec::new(),
            given_away: HashSet::new(),
            pending: Vec::new(),
            places: HashMap::new(),
            hub: Some(HubSeat { session: config.session, lead: None, pinned: None, identities: HashMap::new() }),
            inspector: None,
        })
    }

    /// Whether a hub runs this session.
    pub fn is_hub(&self) -> bool {
        self.hub.is_some()
    }

    /// Sets what checks the players' messages before they are relayed.
    pub fn set_inspector(&mut self, inspector: Box<dyn Inspector>) {
        self.inspector = Some(inspector);
    }

    /// Hub: a netcode packet of peer `peer`.
    pub fn hub_deliver(&mut self, peer: u16, packet: &[u8]) {
        self.transport.deliver(hub::peer_addr(peer), packet);
    }

    /// Hub: what the session sends, by peer.
    pub fn hub_outgoing(&mut self) -> Vec<(u16, Vec<u8>)> {
        self.transport.take_outgoing().into_iter().filter_map(|(addr, bytes)| Some((hub::peer_of(addr)?, bytes))).collect()
    }

    /// Hub: peer `peer` is gone (silent, kicked, bound elsewhere): its
    /// connection ends now; `PlayerLeft` follows with the next update.
    pub fn hub_drop(&mut self, peer: u16) {
        let client = u64::from(peer);
        if self.transport.client_addr(client).is_some() {
            self.transport.disconnect(client, &mut self.server);
        }
    }

    /// The player of a connection (in hub sessions the connection is the peer number).
    pub fn player_of(&self, client: ClientId) -> Option<PlayerId> {
        match self.peers.get(&client).map(|p| &p.state) {
            Some(PeerState::Joined(id)) => Some(*id),
            _ => None,
        }
    }

    /// The connection of a player (`None` for the host itself).
    pub fn client_of(&self, player: PlayerId) -> Option<ClientId> {
        self.players.get(&player).and_then(|(_, c)| *c)
    }

    /// The addresses the session knows its connections by: virtual ones
    /// (`fd50:6c6d::/96`) in hub sessions.
    pub fn client_addrs(&self) -> Vec<SocketAddr> {
        self.transport.client_addrs()
    }

    /// Hub: takes a new connection's identity from its ticket (the connect
    /// token's user data): whether it holds (this session, its own seat).
    fn seat(&mut self, client: ClientId) -> bool {
        let identity = self.transport.user_data(client).and_then(|d| HubIdentity::from_user_data(&d));
        let addr_ok = self.transport.client_addr(client).and_then(hub::peer_of).map(u64::from) == Some(client);
        let Some(seat) = &mut self.hub else { return true };
        match identity {
            Some(id) if addr_ok && id.session == seat.session => {
                if id.role == HubRole::Lead && seat.lead.is_none() {
                    seat.lead = Some(client);
                }
                seat.identities.insert(client, id);
                true
            }
            _ => false,
        }
    }

    /// The address the session listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The LAN discovery address, when it answers.
    pub fn discovery_addr(&self) -> Option<SocketAddr> {
        self.discovery.as_ref().and_then(|d| d.local_addr().ok())
    }

    /// Everyone in the session, the host first.
    pub fn players(&self) -> Vec<PlayerInfo> {
        self.players.values().map(|(p, _)| p.clone()).collect()
    }

    fn send_to(&mut self, client: ClientId, message: &Message) {
        self.server.send_message(client, message.channel().id(), wire::encode(message));
    }

    /// Sends to every joined player but `except`.
    fn broadcast(&mut self, message: &Message, except: Option<ClientId>) {
        let bytes = wire::encode(message);
        let targets: Vec<ClientId> = self
            .players
            .values()
            .filter_map(|(_, client)| *client)
            .filter(|c| Some(*c) != except)
            .collect();
        for client in targets {
            self.server.send_message(client, message.channel().id(), bytes.clone());
        }
    }

    /// The host's own player state.
    pub fn send_player(&mut self, mut state: PlayerState) {
        if self.hub.is_some() {
            return;
        }
        state.player = PlayerId(0);
        self.places.insert(state.player, state.position);
        self.broadcast(&Message::Player(state), None);
    }

    /// A shot of the host's, to show.
    pub fn send_shot(&mut self, mut shot: Shot) {
        if self.hub.is_some() {
            return;
        }
        shot.shooter = PlayerId(0);
        self.broadcast(&Message::Shot(shot), None);
    }

    /// The host hit a player: forwarded when the rules and the range allow.
    pub fn hit(&mut self, target: PlayerId, weapon: u32, damage: u16, part: BodyPart) -> bool {
        if self.hub.is_some() {
            return false;
        }
        let hit = Hit { shooter: PlayerId(0), target, weapon, damage: damage.clamp(1, wire::MAX_DAMAGE), part };
        self.forward_hit(hit, &mut Vec::new())
    }

    /// The host's health and armour, when they change.
    pub fn send_vitals(&mut self, health: u16, armour: u16) {
        if self.hub.is_some() {
            return;
        }
        let (health, armour) = (health.min(wire::MAX_HEALTH), armour.min(wire::MAX_HEALTH));
        self.broadcast(&Message::Vitals { player: PlayerId(0), health, armour }, None);
    }

    /// The host died, killed by `killer` if a player did it.
    pub fn died(&mut self, killer: Option<PlayerId>, weapon: u32) {
        if self.hub.is_some() {
            return;
        }
        let killer = killer.filter(|k| *k != PlayerId(0) && self.players.contains_key(k));
        self.broadcast(&Message::Died { player: PlayerId(0), killer, weapon }, None);
    }

    /// Forwards a hit to its target alone (an event when the target is the
    /// host): only with PvP on, a target in the session that is not the
    /// shooter, and the two within weapon range as last seen.
    fn forward_hit(&mut self, hit: Hit, events: &mut Vec<SessionEvent>) -> bool {
        if !self.config.rules.pvp || hit.target == hit.shooter {
            return false;
        }
        let Some(target) = self.players.get(&hit.target).map(|(_, c)| *c) else { return false };
        if let (Some(a), Some(b)) = (self.places.get(&hit.shooter), self.places.get(&hit.target))
            && wire::distance(a, b) > wire::MAX_WEAPON_RANGE
        {
            return false;
        }
        match target {
            Some(client) => self.send_to(client, &Message::Hit(hit)),
            None => events.push(SessionEvent::Hit(hit)),
        }
        true
    }

    /// A vehicle the host drives (dropped for an id it gave away).
    pub fn send_vehicle(&mut self, mut state: VehicleState) {
        if self.hub.is_some() {
            return;
        }
        state.owner = PlayerId(0);
        if !self.given_away.contains(&state.vehicle) && self.track_vehicle((state.owner, state.vehicle), Instant::now()) {
            self.broadcast(&Message::Vehicle(state), None);
        }
    }

    /// A vehicle of the host's that is gone, or one it gave away whose id
    /// it lets go of (nothing to tell then).
    pub fn vehicle_gone(&mut self, vehicle: VehicleId) {
        if self.given_away.remove(&vehicle) || self.hub.is_some() {
            return;
        }
        if self.vehicles.remove(&(PlayerId(0), vehicle)) {
            self.broadcast(&Message::VehicleGone { owner: PlayerId(0), vehicle }, None);
        }
    }

    /// Takes another player's vehicle for the host to drive as its own
    /// `new_id`. Granted at once (the event comes with the next update) or
    /// refused with the reason.
    pub fn claim_vehicle(&mut self, owner: PlayerId, vehicle: VehicleId, new_id: VehicleId) -> Result<(), ClaimDenied> {
        if self.hub.is_some() {
            return Err(ClaimDenied::Unknown);
        }
        if self.given_away.contains(&new_id) {
            return Err(ClaimDenied::IdTaken);
        }
        let (from, to) = self.grant(PlayerId(0), owner, vehicle, new_id, Instant::now())?;
        self.pending.push(SessionEvent::VehicleTransferred { from, to });
        Ok(())
    }

    fn vehicle_count(&self, owner: PlayerId) -> usize {
        self.vehicles.range((owner, VehicleId(0))..=(owner, VehicleId(u16::MAX))).count()
    }

    /// Whether an identity changed hands within [`STALE_WINDOW`].
    fn just_moved(&mut self, key: (PlayerId, VehicleId), now: Instant) -> bool {
        self.moved.retain(|(_, at)| now.duration_since(*at) < STALE_WINDOW);
        self.moved.iter().any(|(k, _)| *k == key)
    }

    /// Notes a vehicle whose state came in: whether to relay it (not an
    /// identity that just changed hands, not beyond the per-player count).
    fn track_vehicle(&mut self, key: (PlayerId, VehicleId), now: Instant) -> bool {
        if self.just_moved(key, now) {
            return false;
        }
        if self.vehicles.contains(&key) {
            return true;
        }
        if self.vehicle_count(key.0) >= MAX_VEHICLES_PER_PLAYER {
            return false;
        }
        self.vehicles.insert(key);
        true
    }

    /// The host's ruling on a claim, first come first served: on a grant
    /// everyone is told and the old identity falls silent.
    fn grant(
        &mut self,
        claimant: PlayerId,
        owner: PlayerId,
        vehicle: VehicleId,
        new_id: VehicleId,
        now: Instant,
    ) -> Result<((PlayerId, VehicleId), (PlayerId, VehicleId)), ClaimDenied> {
        let (from, to) = ((owner, vehicle), (claimant, new_id));
        if owner == claimant {
            return Err(ClaimDenied::Own);
        }
        if !self.vehicles.contains(&from) {
            return Err(ClaimDenied::Unknown);
        }
        if self.vehicles.contains(&to) || self.just_moved(to, now) {
            return Err(ClaimDenied::IdTaken);
        }
        if self.vehicle_count(claimant) >= MAX_VEHICLES_PER_PLAYER {
            return Err(ClaimDenied::TooMany);
        }
        self.vehicles.remove(&from);
        self.vehicles.insert(to);
        self.moved.push((from, now));
        if owner == PlayerId(0) {
            self.given_away.insert(vehicle);
        }
        self.broadcast(&Message::VehicleTransfer { from, to }, None);
        tracing::info!(from_owner = owner.0, from_id = vehicle.0, to_owner = claimant.0, to_id = new_id.0, "multiplayer: a vehicle changed hands");
        Ok((from, to))
    }

    /// The clock and weather, for everyone.
    pub fn send_world(&mut self, world: WorldState) {
        self.broadcast(&Message::World(world), None);
    }

    /// Removes a player.
    pub fn kick(&mut self, player: PlayerId) {
        if let Some(client) = self.players.get(&player).and_then(|(_, c)| *c) {
            self.close(client, RejectReason::Misbehaved, Instant::now());
        }
    }

    /// Ends the session: tells everyone and disconnects them.
    pub fn shutdown(&mut self) {
        self.broadcast(&Message::Reject(Reject { reason: RejectReason::Closing, host_protocol: PROTOCOL_VERSION }), None);
        self.transport.send_packets(&mut self.server);
        self.transport.disconnect_all(&mut self.server);
    }

    /// Sends `Reject(reason)` and drops the connection shortly after.
    fn close(&mut self, client: ClientId, reason: RejectReason, now: Instant) {
        self.send_to(client, &Message::Reject(Reject { reason, host_protocol: PROTOCOL_VERSION }));
        self.leave(client);
        if let Some(peer) = self.peers.get_mut(&client) {
            peer.state = PeerState::Closing { at: now + CLOSE_GRACE };
        }
    }

    /// Takes a connection's player out of the session and tells the rest.
    fn leave(&mut self, client: ClientId) -> Option<PlayerId> {
        let id = self.players.iter().find(|(_, (_, c))| *c == Some(client)).map(|(id, _)| *id)?;
        self.players.remove(&id);
        self.places.remove(&id);
        if let Some(i) = &mut self.inspector {
            i.left(id);
        }
        self.vehicles.retain(|(owner, _)| *owner != id);
        self.broadcast(&Message::PlayerLeft(id), None);
        Some(id)
    }

    fn drop_peer(&mut self, client: ClientId, why: String, now: Instant, events: &mut Vec<SessionEvent>) {
        let player = match self.peers.get(&client).map(|p| &p.state) {
            Some(PeerState::Joined(id)) => Some(*id),
            _ => None,
        };
        self.close(client, RejectReason::Misbehaved, now);
        if let Some(id) = player {
            events.push(SessionEvent::PlayerLeft(id));
        }
        events.push(SessionEvent::Dropped { player, why });
    }

    /// Checks a `Hello`: the player's info, or why not. In hub sessions the
    /// name must be the ticket's, an account is in at most once, and the
    /// first player's version and game build are everyone's.
    fn admit(&self, client: ClientId, hello: &Hello) -> Result<PlayerInfo, RejectReason> {
        let (account, crew_tag) = match &self.hub {
            Some(seat) => {
                let id = seat.identities.get(&client).ok_or(RejectReason::Identity)?;
                if hello.nickname != id.name || self.players.values().any(|(p, _)| p.account == id.account) {
                    return Err(RejectReason::Identity);
                }
                if let Some((version, game)) = &seat.pinned {
                    if hello.palmline_version != *version {
                        return Err(RejectReason::PalmlineMismatch);
                    }
                    if hello.game_blake3 != *game {
                        return Err(RejectReason::GameMismatch);
                    }
                }
                (id.account, id.crew_tag.clone())
            }
            None => {
                if hello.palmline_version != self.config.identity.palmline_version {
                    return Err(RejectReason::PalmlineMismatch);
                }
                if hello.game_blake3 != self.config.identity.game_blake3 {
                    return Err(RejectReason::GameMismatch);
                }
                if self.players.values().any(|(p, _)| p.nickname.to_lowercase() == hello.nickname.to_lowercase()) {
                    return Err(RejectReason::NicknameTaken);
                }
                (0, String::new())
            }
        };
        if self.players.len() >= self.config.max_players {
            return Err(RejectReason::Full);
        }
        let id = (0..wire::MAX_PLAYERS as u8).map(PlayerId).find(|id| !self.players.contains_key(id)).ok_or(RejectReason::Full)?;
        Ok(PlayerInfo { id, nickname: hello.nickname.clone(), character: hello.character, account, crew_tag })
    }

    /// One step: receives, answers, relays, sends. Call it every frame with
    /// the time since the last call.
    pub fn update(&mut self, dt: Duration) -> Vec<SessionEvent> {
        let now = Instant::now();
        let mut events = std::mem::take(&mut self.pending);
        self.server.update(dt);
        if let Err(e) = self.transport.update(dt, &mut self.server) {
            tracing::warn!("multiplayer host: {e}");
        }
        while let Some(event) = self.server.get_event() {
            match event {
                ServerEvent::ClientConnected { client_id } => {
                    self.peers.insert(client_id, Peer { state: PeerState::AwaitingHello { since: now }, rate: RateWindow::new(now) });
                    if !self.seat(client_id) {
                        self.close(client_id, RejectReason::Identity, now);
                    }
                }
                ServerEvent::ClientDisconnected { client_id, .. } => {
                    if let Some(seat) = &mut self.hub {
                        seat.identities.remove(&client_id);
                        if seat.lead == Some(client_id) {
                            seat.lead = None;
                        }
                    }
                    let joined = matches!(self.peers.remove(&client_id).map(|p| p.state), Some(PeerState::Joined(_)));
                    if let Some(id) = self.leave(client_id).filter(|_| joined) {
                        events.push(SessionEvent::PlayerLeft(id));
                    }
                }
            }
        }

        let clients: Vec<ClientId> = self.peers.keys().copied().collect();
        for client in clients {
            for channel in [Channel::Control, Channel::State] {
                while let Some(bytes) = self.server.receive_message(client, channel.id()) {
                    let Some(peer) = self.peers.get_mut(&client) else { break };
                    if matches!(peer.state, PeerState::Closing { .. }) {
                        continue;
                    }
                    if !peer.rate.count(now, channel) {
                        self.drop_peer(client, format!("more than the allowed {channel:?} messages per second"), now, &mut events);
                        break;
                    }
                    self.receive(client, channel, &bytes, now, &mut events);
                }
            }
            match self.peers.get(&client).map(|p| p.state.clone()) {
                Some(PeerState::AwaitingHello { since }) if now.duration_since(since) > HELLO_TIMEOUT => {
                    self.drop_peer(client, "no join request in time".to_owned(), now, &mut events);
                }
                Some(PeerState::Closing { at }) if now >= at => {
                    self.server.disconnect(client);
                }
                _ => {}
            }
        }

        if let Some(discovery) = &mut self.discovery {
            let announce = Announce {
                port: self.addr.port(),
                players: self.players.len() as u8,
                max_players: self.config.max_players as u8,
                password: self.config.password.is_some(),
                name: self.config.session_name.clone(),
            };
            discovery.poll(&announce);
        }
        self.transport.send_packets(&mut self.server);
        events
    }

    fn receive(&mut self, client: ClientId, channel: Channel, bytes: &[u8], now: Instant, events: &mut Vec<SessionEvent>) {
        let state = self.peers.get(&client).map(|p| p.state.clone());
        let message = match wire::decode(channel, bytes) {
            Ok(m) => m,
            Err(DecodeError::Version(_)) if matches!(state, Some(PeerState::AwaitingHello { .. })) => {
                self.close(client, RejectReason::ProtocolMismatch, now);
                return;
            }
            Err(e) => {
                self.drop_peer(client, format!("bad message: {e}"), now, events);
                return;
            }
        };
        if let (Some(PeerState::Joined(id)), Some(inspector)) = (&state, &mut self.inspector) {
            match inspector.inspect(*id, &message, now) {
                Verdict::Relay => {}
                Verdict::Drop => return,
                Verdict::Kick(why) => {
                    self.drop_peer(client, why, now, events);
                    return;
                }
            }
        }
        match (state, message) {
            (Some(PeerState::AwaitingHello { .. }), Message::Hello(hello)) => match self.admit(client, &hello) {
                Ok(info) => {
                    let id = info.id;
                    if let Some(seat) = &mut self.hub
                        && seat.pinned.is_none()
                    {
                        seat.pinned = Some((hello.palmline_version.clone(), hello.game_blake3));
                    }
                    if let Some(i) = &mut self.inspector {
                        i.joined(&info);
                    }
                    self.broadcast(&Message::PlayerJoined(info.clone()), None);
                    self.players.insert(id, (info.clone(), Some(client)));
                    if let Some(peer) = self.peers.get_mut(&client) {
                        peer.state = PeerState::Joined(id);
                    }
                    let welcome = Welcome { you: id, rules: self.config.rules, players: self.players() };
                    self.send_to(client, &Message::Welcome(welcome));
                    tracing::info!(player = id.0, mods = hello.mods.len(), "multiplayer: {} joined", info.nickname);
                    events.push(SessionEvent::PlayerJoined(info));
                }
                Err(reason) => self.close(client, reason, now),
            },
            (Some(PeerState::Joined(id)), Message::Player(mut state)) => {
                state.player = id;
                self.places.insert(id, state.position);
                self.broadcast(&Message::Player(state), Some(client));
                events.push(SessionEvent::Player(state));
            }
            (Some(PeerState::Joined(id)), Message::Vehicle(mut state)) => {
                state.owner = id;
                if self.track_vehicle((id, state.vehicle), now) {
                    self.broadcast(&Message::Vehicle(state), Some(client));
                    events.push(SessionEvent::Vehicle(state));
                }
            }
            (Some(PeerState::Joined(id)), Message::VehicleGone { vehicle, .. }) => {
                // An id given away is only let go of: nobody else knows it.
                if self.vehicles.remove(&(id, vehicle)) {
                    self.broadcast(&Message::VehicleGone { owner: id, vehicle }, Some(client));
                    events.push(SessionEvent::VehicleGone { owner: id, vehicle });
                }
            }
            (Some(PeerState::Joined(id)), Message::VehicleClaim { owner, vehicle, new_id }) => {
                match self.grant(id, owner, vehicle, new_id, now) {
                    Ok((from, to)) => events.push(SessionEvent::VehicleTransferred { from, to }),
                    Err(reason) => self.send_to(client, &Message::VehicleDenied { owner, vehicle, reason }),
                }
            }
            (Some(PeerState::Joined(id)), Message::Shot(mut shot)) => {
                shot.shooter = id;
                // A shot from far off the shooter's last place is not shown.
                if self.places.get(&id).is_none_or(|at| wire::distance(at, &shot.from) <= 50.0) {
                    self.broadcast(&Message::Shot(shot), Some(client));
                    events.push(SessionEvent::Shot(shot));
                }
            }
            (Some(PeerState::Joined(id)), Message::Hit(mut hit)) => {
                hit.shooter = id;
                self.forward_hit(hit, events);
            }
            (Some(PeerState::Joined(id)), Message::Vitals { health, armour, .. }) => {
                self.broadcast(&Message::Vitals { player: id, health, armour }, Some(client));
                events.push(SessionEvent::Vitals { player: id, health, armour });
            }
            (Some(PeerState::Joined(id)), Message::Died { killer, weapon, .. }) => {
                let killer = killer.filter(|k| *k != id && self.players.contains_key(k));
                self.broadcast(&Message::Died { player: id, killer, weapon }, Some(client));
                events.push(SessionEvent::Died { player: id, killer, weapon });
            }
            // A hub session's clock and weather come from its lead.
            (Some(PeerState::Joined(_)), Message::World(w)) if self.hub.as_ref().is_some_and(|s| s.lead == Some(client)) => {
                self.broadcast(&Message::World(w), Some(client));
                events.push(SessionEvent::World(w));
            }
            (_, other) => {
                let what = format!("{other:?}");
                let name = what.split(['(', ' ', '{']).next().unwrap_or("message").to_owned();
                self.drop_peer(client, format!("sent {name}, which it may not send now"), now, events);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ClientState {
    Connecting,
    AwaitingWelcome,
    Joined(PlayerId),
    Closed,
}

/// A player's end of the network: its own netcode socket (direct) or the
/// hub link.
enum ClientLink {
    Direct(Box<NetcodeClientTransport>),
    Hub(Box<HubLink>),
}

impl ClientLink {
    fn update(&mut self, dt: Duration, client: &mut RenetClient) -> Result<(), String> {
        match self {
            ClientLink::Direct(t) => t.update(dt, client).map_err(|e| e.to_string()),
            ClientLink::Hub(h) => h.update(dt, client),
        }
    }

    fn send_packets(&mut self, client: &mut RenetClient) -> Result<(), String> {
        match self {
            ClientLink::Direct(t) => t.send_packets(client).map_err(|e| e.to_string()),
            ClientLink::Hub(h) => h.send_packets(client),
        }
    }

    fn disconnect(&mut self) {
        match self {
            ClientLink::Direct(t) => t.disconnect(),
            ClientLink::Hub(h) => h.disconnect(),
        }
    }
}

/// The joining side of a session.
pub struct Client {
    client: RenetClient,
    transport: ClientLink,
    /// How long joining may take (longer through a hub: the session may
    /// not be open yet).
    join_timeout: Duration,
    /// A hub session's lead: its clock and weather go to the others.
    lead: bool,
    identity: Identity,
    state: ClientState,
    started: Instant,
    /// The session's rules, once joined.
    rules: SessionRules,
    /// Our ids the host gave to others, not yet let go of.
    given_away: HashSet<VehicleId>,
    /// Others' vehicle identities that changed hands, and when.
    stale: Vec<((PlayerId, VehicleId), Instant)>,
}

impl Client {
    /// Starts joining the session at `config.host`. [`Client::update`]
    /// reports `Joined`, `Rejected` or `Disconnected`.
    pub fn join(config: JoinConfig) -> Result<Client, NetError> {
        if !wire::valid_nickname(&config.identity.nickname) {
            return Err(NetError::Config("the nickname must be 1 to 24 characters".to_owned()));
        }
        let bind: SocketAddr = if config.host.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().expect("an address");
        let socket = UdpSocket::bind(bind)?;
        let client_id = u64::from_le_bytes(renet_netcode::generate_random_bytes::<8>());
        let authentication = match &config.password {
            Some(p) => ClientAuthentication::Secure { connect_token: password_token(config.host, client_id, &session_key(p))? },
            None => ClientAuthentication::Unsecure {
                protocol_id: NETCODE_PROTOCOL_ID,
                client_id,
                server_addr: config.host,
                user_data: None,
            },
        };
        let transport = NetcodeClientTransport::new(unix_now(), authentication, socket)
            .map_err(|e| NetError::Config(format!("netcode: {e}")))?;
        Ok(Client {
            client: RenetClient::new(connection_config()),
            transport: ClientLink::Direct(Box::new(transport)),
            join_timeout: JOIN_TIMEOUT,
            lead: false,
            identity: config.identity,
            state: ClientState::Connecting,
            started: Instant::now(),
            rules: SessionRules::default(),
            given_away: HashSet::new(),
            stale: Vec::new(),
        })
    }

    /// Starts joining a hub session with a launcher's bundle: the game
    /// talks to the hub only. The ticket's name is the nickname.
    /// [`Client::update`] reports `Joined`, `Rejected` or `Disconnected`.
    pub fn join_hub(config: HubJoinConfig) -> Result<Client, NetError> {
        let mut identity = config.identity;
        identity.nickname = config.bundle.name.clone();
        if !wire::valid_nickname(&identity.nickname) {
            return Err(NetError::Config("the ticket's name must be 1 to 24 characters".to_owned()));
        }
        let link = HubLink::new(&config.bundle, unix_now()).map_err(NetError::Config)?;
        Ok(Client {
            client: RenetClient::new(connection_config()),
            transport: ClientLink::Hub(Box::new(link)),
            join_timeout: hub::BIND_WAIT + JOIN_TIMEOUT,
            lead: config.bundle.role == HubRole::Lead,
            identity,
            state: ClientState::Connecting,
            started: Instant::now(),
            rules: SessionRules::default(),
            given_away: HashSet::new(),
            stale: Vec::new(),
        })
    }

    /// Whether we lead a hub session: our clock and weather go to the others.
    pub fn is_lead(&self) -> bool {
        self.lead
    }

    /// The clock and weather, from a hub session's lead (only once joined).
    pub fn send_world(&mut self, world: WorldState) {
        if self.lead && self.player_id().is_some() {
            self.send(&Message::World(world));
        }
    }

    /// The bytes and datagrams of a hub session's link.
    pub fn link_stats(&self) -> Option<LinkStats> {
        match &self.transport {
            ClientLink::Hub(h) => Some(h.stats()),
            ClientLink::Direct(_) => None,
        }
    }

    /// The local address of a hub session's link.
    pub fn hub_local_addr(&self) -> Option<SocketAddr> {
        match &self.transport {
            ClientLink::Hub(h) => h.local_addr().ok(),
            ClientLink::Direct(_) => None,
        }
    }

    /// Moves a hub session's link to a new local port, as a NAT that changed
    /// its mapping would (for tests of `REBIND`).
    #[doc(hidden)]
    pub fn hub_move_socket(&mut self) -> std::io::Result<()> {
        match &mut self.transport {
            ClientLink::Hub(h) => h.move_socket(),
            ClientLink::Direct(_) => Ok(()),
        }
    }

    /// Our player id, once joined.
    pub fn player_id(&self) -> Option<PlayerId> {
        match self.state {
            ClientState::Joined(id) => Some(id),
            _ => None,
        }
    }

    /// Whether the session is over for us.
    pub fn is_closed(&self) -> bool {
        self.state == ClientState::Closed
    }

    fn send(&mut self, message: &Message) {
        if self.client.is_connected() {
            self.client.send_message(message.channel().id(), wire::encode(message));
        }
    }

    /// Our player's state (only once joined).
    pub fn send_player(&mut self, state: PlayerState) {
        if self.player_id().is_some() {
            self.send(&Message::Player(state));
        }
    }

    /// A vehicle we drive (only once joined; dropped for an id the host
    /// gave to another player).
    pub fn send_vehicle(&mut self, state: VehicleState) {
        if self.player_id().is_some() && !self.given_away.contains(&state.vehicle) {
            self.send(&Message::Vehicle(state));
        }
    }

    /// A vehicle of ours that is gone, or one the host gave away whose id
    /// we let go of (nothing to tell then).
    pub fn vehicle_gone(&mut self, vehicle: VehicleId) {
        if self.given_away.remove(&vehicle) {
            return;
        }
        if let Some(owner) = self.player_id() {
            self.send(&Message::VehicleGone { owner, vehicle });
        }
    }

    /// A shot of ours, to show (only once joined).
    pub fn send_shot(&mut self, shot: Shot) {
        if self.player_id().is_some() {
            self.send(&Message::Shot(shot));
        }
    }

    /// We hit another player. False when it is not sent: not joined, PvP
    /// off, or ourselves. The host may still drop it (out of range).
    pub fn hit(&mut self, target: PlayerId, weapon: u32, damage: u16, part: BodyPart) -> bool {
        match self.player_id() {
            Some(me) if self.rules.pvp && target != me => {
                let damage = damage.clamp(1, wire::MAX_DAMAGE);
                self.send(&Message::Hit(Hit { shooter: me, target, weapon, damage, part }));
                true
            }
            _ => false,
        }
    }

    /// Our health and armour, when they change (at most a few times a
    /// second: control messages count against the rate limit).
    pub fn send_vitals(&mut self, health: u16, armour: u16) {
        if let Some(player) = self.player_id() {
            let (health, armour) = (health.min(wire::MAX_HEALTH), armour.min(wire::MAX_HEALTH));
            self.send(&Message::Vitals { player, health, armour });
        }
    }

    /// We died, killed by `killer` if a player did it.
    pub fn died(&mut self, killer: Option<PlayerId>, weapon: u32) {
        if let Some(player) = self.player_id() {
            self.send(&Message::Died { player, killer: killer.filter(|k| *k != player), weapon });
        }
    }

    /// Asks the host for another player's vehicle, to drive it as our
    /// `new_id`. The answer comes as `VehicleTransferred` (to everyone) or
    /// `VehicleClaimDenied`. False when it cannot be asked: not joined, our
    /// own vehicle, or `new_id` one we gave away and have not let go of.
    pub fn claim_vehicle(&mut self, owner: PlayerId, vehicle: VehicleId, new_id: VehicleId) -> bool {
        match self.player_id() {
            Some(me) if me != owner && !self.given_away.contains(&new_id) => {
                self.send(&Message::VehicleClaim { owner, vehicle, new_id });
                true
            }
            _ => false,
        }
    }

    /// Leaves the session.
    pub fn disconnect(&mut self) {
        self.client.disconnect();
        self.transport.disconnect();
        self.state = ClientState::Closed;
    }

    fn close(&mut self, why: String, events: &mut Vec<SessionEvent>) {
        if self.state != ClientState::Closed {
            self.transport.disconnect();
            self.state = ClientState::Closed;
            events.push(SessionEvent::Disconnected(why));
        }
    }

    /// One step: receives, sends. Call it every frame with the time since
    /// the last call.
    pub fn update(&mut self, dt: Duration) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        if self.state == ClientState::Closed {
            return events;
        }
        let now = Instant::now();
        self.stale.retain(|(_, at)| now.duration_since(*at) < STALE_WINDOW);
        self.client.update(dt);
        if let Err(e) = self.transport.update(dt, &mut self.client) {
            let hub = matches!(self.transport, ClientLink::Hub(_));
            let why = match self.state {
                ClientState::Connecting if hub => format!("no connection to the session server: {e}"),
                ClientState::Connecting => format!("no connection to the host ({e}): wrong address or password, or the port is blocked"),
                _ => format!("connection lost: {e}"),
            };
            self.close(why, &mut events);
            return events;
        }
        if self.state == ClientState::Connecting {
            if self.client.is_connected() {
                let hello = Hello {
                    protocol: PROTOCOL_VERSION,
                    palmline_version: self.identity.palmline_version.clone(),
                    game_blake3: self.identity.game_blake3,
                    nickname: self.identity.nickname.clone(),
                    character: self.identity.character,
                    mods: self.identity.mods.clone(),
                };
                self.client.send_message(Channel::Control.id(), wire::encode(&Message::Hello(hello)));
                self.state = ClientState::AwaitingWelcome;
            } else if self.started.elapsed() > self.join_timeout {
                self.close("no answer from the host: wrong address or password, or the port is blocked".to_owned(), &mut events);
                return events;
            }
        }
        for channel in [Channel::Control, Channel::State] {
            while let Some(bytes) = self.client.receive_message(channel.id()) {
                let message = match wire::decode(channel, &bytes) {
                    Ok(m) => m,
                    Err(e) => {
                        self.close(format!("the host sent a bad message: {e}"), &mut events);
                        return events;
                    }
                };
                match (self.state.clone(), message) {
                    (ClientState::AwaitingWelcome, Message::Welcome(w)) => {
                        self.state = ClientState::Joined(w.you);
                        self.rules = w.rules;
                        events.push(SessionEvent::Joined { you: w.you, rules: w.rules, players: w.players });
                    }
                    (_, Message::Reject(r)) => {
                        events.push(SessionEvent::Rejected(r));
                        self.close(r.reason.to_string(), &mut events);
                        return events;
                    }
                    (ClientState::Joined(me), Message::PlayerJoined(p)) if p.id != me => events.push(SessionEvent::PlayerJoined(p)),
                    (ClientState::Joined(me), Message::PlayerLeft(id)) if id != me => events.push(SessionEvent::PlayerLeft(id)),
                    (ClientState::Joined(me), Message::Player(p)) if p.player != me => events.push(SessionEvent::Player(p)),
                    (ClientState::Joined(me), Message::Vehicle(v)) if v.owner != me => {
                        if !self.stale.iter().any(|(k, _)| *k == (v.owner, v.vehicle)) {
                            events.push(SessionEvent::Vehicle(v));
                        }
                    }
                    (ClientState::Joined(_), Message::VehicleGone { owner, vehicle }) => {
                        events.push(SessionEvent::VehicleGone { owner, vehicle })
                    }
                    (ClientState::Joined(me), Message::VehicleTransfer { from, to }) => {
                        if from.0 == me {
                            self.given_away.insert(from.1);
                        }
                        self.stale.push((from, now));
                        events.push(SessionEvent::VehicleTransferred { from, to });
                    }
                    (ClientState::Joined(_), Message::VehicleDenied { owner, vehicle, reason }) => {
                        events.push(SessionEvent::VehicleClaimDenied { owner, vehicle, reason })
                    }
                    (ClientState::Joined(me), Message::Shot(s)) if s.shooter != me => events.push(SessionEvent::Shot(s)),
                    (ClientState::Joined(me), Message::Hit(h)) if h.target == me && h.shooter != me => events.push(SessionEvent::Hit(h)),
                    (ClientState::Joined(me), Message::Vitals { player, health, armour }) if player != me => {
                        events.push(SessionEvent::Vitals { player, health, armour })
                    }
                    (ClientState::Joined(_), Message::Died { player, killer, weapon }) => {
                        events.push(SessionEvent::Died { player, killer, weapon })
                    }
                    (ClientState::Joined(_), Message::World(w)) => events.push(SessionEvent::World(w)),
                    // Joins before our Welcome, echoes of ourselves: nothing to do.
                    (_, Message::PlayerJoined(_) | Message::PlayerLeft(_) | Message::Player(_) | Message::Vehicle(_) | Message::Shot(_)) => {}
                    (_, other) => {
                        self.close(format!("the host sent {other:?} out of turn"), &mut events);
                        return events;
                    }
                }
            }
        }
        if self.client.is_disconnected() {
            let why = self.client.disconnect_reason().map_or_else(|| "disconnected".to_owned(), |r| r.to_string());
            self.close(why, &mut events);
            return events;
        }
        if let Err(e) = self.transport.send_packets(&mut self.client) {
            self.close(format!("connection lost: {e}"), &mut events);
        }
        events
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.state != ClientState::Closed {
            self.transport.disconnect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_key_depends_on_the_password_only() {
        assert_eq!(session_key("hunter2"), session_key("hunter2"));
        assert_ne!(session_key("hunter2"), session_key("hunter3"));
    }

    #[test]
    fn the_rate_window_counts_per_second() {
        let start = Instant::now();
        let mut w = RateWindow::new(start);
        for _ in 0..MAX_CONTROL_PER_SEC {
            assert!(w.count(start, Channel::Control));
        }
        assert!(!w.count(start, Channel::Control));
        assert!(w.count(start + Duration::from_millis(1001), Channel::Control));
    }
}
