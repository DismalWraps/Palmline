// SPDX-License-Identifier: GPL-3.0-or-later
//! The messages and their bytes.
//!
//! Every message is a tag byte and its fields, little-endian, nothing
//! between them. The decoder reads only what a message may hold: a message
//! longer than its limit, a field out of range, bytes left over, a string
//! that is not clean UTF-8: each is an error, and the session drops the
//! peer that sent it. Nothing in a message is code, a path or a command;
//! each field maps to one value the game side may set.
//!
//! **Frozen across versions** (so that two versions can tell each other
//! they differ): `Hello` starts with the tag, `PLMP` and the protocol
//! version; `Reject` is the tag, the reason byte and the host's protocol
//! version.

use std::fmt;

/// The protocol version. Two sides of another version do not play
/// together; the host says so with [`RejectReason::ProtocolMismatch`].
/// Version 3: a player's account and crew tag travel in [`PlayerInfo`]
/// (hub sessions take them from the ticket's user data).
pub const PROTOCOL_VERSION: u16 = 3;
/// The bytes after `Hello`'s tag.
pub const HELLO_MAGIC: [u8; 4] = *b"PLMP";

/// The most bytes of a control message (handshake, joins, leaves).
pub const MAX_CONTROL_BYTES: usize = 8 * 1024;
/// The most bytes of a state message (player, vehicle, world).
pub const MAX_STATE_BYTES: usize = 128;
/// The most players of a session, the host included.
pub const MAX_PLAYERS: usize = 16;
/// Nicknames: 1 to 24 characters, at most 64 bytes.
pub const MAX_NICKNAME_CHARS: usize = 24;
/// The most mods a `Hello` lists, each id at most 64 bytes.
pub const MAX_MODS: usize = 64;
/// Crew tags: 0 to 4 ASCII letters or digits.
pub const MAX_CREW_TAG_CHARS: usize = 4;

/// Map bounds a position must lie in (metres, generous).
pub const MAP_HALF_EXTENT: f32 = 20_000.0;
pub const MIN_Z: f32 = -1_000.0;
pub const MAX_Z: f32 = 5_000.0;
/// The fastest a ped may move (m/s).
pub const MAX_PED_SPEED: f32 = 100.0;
/// The fastest a vehicle may move (m/s).
pub const MAX_VEHICLE_SPEED: f32 = 300.0;
/// The farthest a shot may reach (m).
pub const MAX_WEAPON_RANGE: f32 = 2_000.0;
/// The most damage one hit may do.
pub const MAX_DAMAGE: u16 = 1_000;
/// The most health or armour a player may report.
pub const MAX_HEALTH: u16 = 10_000;

/// A player's number in a session: 0 is the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlayerId(pub u8);

/// A vehicle's number, unique per owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VehicleId(pub u16);

/// The story character a player plays as (a custom character comes later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Character {
    Jason,
    Lucia,
}

impl Character {
    fn code(self) -> u8 {
        match self {
            Character::Jason => 0,
            Character::Lucia => 1,
        }
    }

    fn from_code(code: u8) -> Option<Character> {
        match code {
            0 => Some(Character::Jason),
            1 => Some(Character::Lucia),
            _ => None,
        }
    }
}

/// What a joining player says about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Hello {
    pub protocol: u16,
    /// Palmline's version; the host requires its own.
    pub palmline_version: String,
    /// BLAKE3 of the game executable; the host requires its own.
    pub game_blake3: [u8; 32],
    pub nickname: String,
    pub character: Character,
    /// The ids of the mods it runs: shown, not enforced.
    pub mods: Vec<String>,
}

/// A player of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfo {
    pub id: PlayerId,
    pub nickname: String,
    pub character: Character,
    /// The player's public account number from a hub ticket; 0 in direct
    /// sessions (no accounts there).
    pub account: u64,
    /// The active crew's tag from a hub ticket ("" without one).
    pub crew_tag: String,
}

impl PlayerInfo {
    /// A player without an account (direct sessions).
    pub fn new(id: PlayerId, nickname: impl Into<String>, character: Character) -> PlayerInfo {
        PlayerInfo { id, nickname: nickname.into(), character, account: 0, crew_tag: String::new() }
    }

    /// The name tag: `[TAG] Name` with a crew, else the name.
    pub fn tag(&self) -> String {
        if self.crew_tag.is_empty() { self.nickname.clone() } else { format!("[{}] {}", self.crew_tag, self.nickname) }
    }
}

/// The rules the host sets; clients honour them (no anti-cheat).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionRules {
    /// Whether trainer actions are allowed.
    pub trainer_allowed: bool,
    /// Whether players may hurt each other (the host forwards no hit
    /// otherwise).
    pub pvp: bool,
}

impl SessionRules {
    fn flags(self) -> u8 {
        u8::from(self.trainer_allowed) | u8::from(self.pvp) << 1
    }

    fn from_flags(flags: u8) -> Option<SessionRules> {
        (flags & !0b11 == 0).then_some(SessionRules { trainer_allowed: flags & 1 != 0, pvp: flags & 2 != 0 })
    }
}

/// The host's answer to a good `Hello`.
#[derive(Debug, Clone, PartialEq)]
pub struct Welcome {
    pub you: PlayerId,
    pub rules: SessionRules,
    /// Everyone in the session, you included.
    pub players: Vec<PlayerInfo>,
}

/// Why the host does not take a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    ProtocolMismatch,
    PalmlineMismatch,
    GameMismatch,
    Full,
    BadHello,
    NicknameTaken,
    /// It broke the protocol or its limits.
    Misbehaved,
    /// The host ended the session.
    Closing,
    /// Hub sessions: the join request does not match the ticket (name,
    /// account, session), or the account is in the session already.
    Identity,
}

impl RejectReason {
    fn code(self) -> u8 {
        match self {
            RejectReason::ProtocolMismatch => 1,
            RejectReason::PalmlineMismatch => 2,
            RejectReason::GameMismatch => 3,
            RejectReason::Full => 4,
            RejectReason::BadHello => 5,
            RejectReason::NicknameTaken => 6,
            RejectReason::Misbehaved => 7,
            RejectReason::Closing => 8,
            RejectReason::Identity => 9,
        }
    }

    fn from_code(code: u8) -> Option<RejectReason> {
        Some(match code {
            1 => RejectReason::ProtocolMismatch,
            2 => RejectReason::PalmlineMismatch,
            3 => RejectReason::GameMismatch,
            4 => RejectReason::Full,
            5 => RejectReason::BadHello,
            6 => RejectReason::NicknameTaken,
            7 => RejectReason::Misbehaved,
            8 => RejectReason::Closing,
            9 => RejectReason::Identity,
            _ => return None,
        })
    }
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RejectReason::ProtocolMismatch => "the host runs another multiplayer protocol version",
            RejectReason::PalmlineMismatch => "the host runs another Palmline version",
            RejectReason::GameMismatch => "the host runs another game build",
            RejectReason::Full => "the session is full",
            RejectReason::BadHello => "the join request was not understood",
            RejectReason::NicknameTaken => "the nickname is taken in this session",
            RejectReason::Misbehaved => "the connection broke the protocol's rules",
            RejectReason::Closing => "the host ended the session",
            RejectReason::Identity => "the join request does not match the session ticket",
        })
    }
}

/// The host turns a player away, and with which protocol version it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reject {
    pub reason: RejectReason,
    pub host_protocol: u16,
}

/// How a ped moves, roughly (enough to pick the puppet's gait).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Idle,
    Walk,
    Run,
    Sprint,
    Jump,
    Fall,
    Swim,
    Ragdoll,
    InVehicle,
}

impl Motion {
    const ALL: [Motion; 9] =
        [Motion::Idle, Motion::Walk, Motion::Run, Motion::Sprint, Motion::Jump, Motion::Fall, Motion::Swim, Motion::Ragdoll, Motion::InVehicle];

    fn code(self) -> u8 {
        Motion::ALL.iter().position(|m| *m == self).unwrap_or(0) as u8
    }

    fn from_code(code: u8) -> Option<Motion> {
        Motion::ALL.get(code as usize).copied()
    }
}

/// The animation state that travels with a player's transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anim {
    pub motion: Motion,
    /// Move blend, 0 (still) to 3 (sprint).
    pub move_blend: f32,
    pub aiming: bool,
    pub crouching: bool,
    /// The weapon in hand, by the game's hash; 0 for none.
    pub weapon: u32,
}

impl Default for Anim {
    fn default() -> Anim {
        Anim { motion: Motion::Idle, move_blend: 0.0, aiming: false, crouching: false, weapon: 0 }
    }
}

/// A player's transform and animation: sent by its owner, unreliable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerState {
    /// Whose: set by the host when it relays (a client's own value is ignored).
    pub player: PlayerId,
    /// Counts up per message of this player (old ones are dropped).
    pub seq: u32,
    /// The sender's clock in milliseconds (for interpolation).
    pub time_ms: u32,
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    /// Radians, -π to π.
    pub heading: f32,
    pub anim: Anim,
    /// The vehicle and seat (-1 driver) it sits in.
    pub vehicle: Option<(VehicleId, i8)>,
}

/// A vehicle's state: sent by its owner (the driver), unreliable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleState {
    /// Set by the host when it relays.
    pub owner: PlayerId,
    pub vehicle: VehicleId,
    pub seq: u32,
    pub time_ms: u32,
    /// The model, by the game's hash.
    pub model: u32,
    pub position: [f32; 3],
    /// Rotation as a unit quaternion x, y, z, w.
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    /// -1 (left) to 1 (right).
    pub steer: f32,
    /// 0 to 1.
    pub throttle: f32,
    /// 0 to 1.
    pub brake: f32,
    pub engine_on: bool,
    pub lights_on: bool,
    pub siren_on: bool,
    pub horn: bool,
    /// Primary and secondary colour indices.
    pub colours: [u8; 2],
}

/// Where a hit landed, roughly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyPart {
    Body,
    Head,
    Limb,
}

impl BodyPart {
    fn code(self) -> u8 {
        match self {
            BodyPart::Body => 0,
            BodyPart::Head => 1,
            BodyPart::Limb => 2,
        }
    }

    fn from_code(code: u8) -> Option<BodyPart> {
        Some(match code {
            0 => BodyPart::Body,
            1 => BodyPart::Head,
            2 => BodyPart::Limb,
            _ => return None,
        })
    }
}

/// A shot, for the others to see and hear (no damage): sent by the
/// shooter, unreliable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shot {
    /// Set by the host when it relays.
    pub shooter: PlayerId,
    pub seq: u32,
    pub time_ms: u32,
    /// The weapon, by the game's hash.
    pub weapon: u32,
    /// The muzzle and where the shot ended, at most [`MAX_WEAPON_RANGE`] apart.
    pub from: [f32; 3],
    pub to: [f32; 3],
}

/// A shooter's hit on another player: sent by the shooter, forwarded by
/// the host to the target only; the target's game applies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    /// Set by the host when it forwards.
    pub shooter: PlayerId,
    pub target: PlayerId,
    pub weapon: u32,
    /// 1 to [`MAX_DAMAGE`]; the pellets of one shot summed.
    pub damage: u16,
    pub part: BodyPart,
}

/// The clock and weather: sent by the host only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldState {
    pub seq: u32,
    pub time_ms: u32,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub clock_paused: bool,
    /// The game's weather hashes; the transition from `weather` to `next_weather`, 0 to 1.
    pub weather: u32,
    pub next_weather: u32,
    pub transition: f32,
}

/// Why the host refuses a vehicle claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimDenied {
    /// The host knows no such vehicle now: never sent, gone, or another
    /// player's claim came first.
    Unknown,
    /// The claimant owns it already.
    Own,
    /// The claimant already uses the new id.
    IdTaken,
    /// The claimant has as many vehicles as a player may have.
    TooMany,
}

impl ClaimDenied {
    fn code(self) -> u8 {
        match self {
            ClaimDenied::Unknown => 1,
            ClaimDenied::Own => 2,
            ClaimDenied::IdTaken => 3,
            ClaimDenied::TooMany => 4,
        }
    }

    fn from_code(code: u8) -> Option<ClaimDenied> {
        Some(match code {
            1 => ClaimDenied::Unknown,
            2 => ClaimDenied::Own,
            3 => ClaimDenied::IdTaken,
            4 => ClaimDenied::TooMany,
            _ => return None,
        })
    }
}

impl fmt::Display for ClaimDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ClaimDenied::Unknown => "the host knows no such vehicle (gone, or someone else took it first)",
            ClaimDenied::Own => "the vehicle is yours already",
            ClaimDenied::IdTaken => "you use that vehicle id already",
            ClaimDenied::TooMany => "you have as many vehicles as a player may have",
        })
    }
}

/// Every message of the protocol.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    // Control: reliable, ordered.
    Hello(Hello),
    Welcome(Welcome),
    Reject(Reject),
    PlayerJoined(PlayerInfo),
    PlayerLeft(PlayerId),
    VehicleGone { owner: PlayerId, vehicle: VehicleId },
    /// A player asks the host for another's vehicle, to drive it as its
    /// own `new_id` (player to host).
    VehicleClaim { owner: PlayerId, vehicle: VehicleId, new_id: VehicleId },
    /// The host gave a vehicle to another player: `from` is its old
    /// identity, `to` its new one (host to everyone).
    VehicleTransfer { from: (PlayerId, VehicleId), to: (PlayerId, VehicleId) },
    /// The host refused a claim (host to the claimant).
    VehicleDenied { owner: PlayerId, vehicle: VehicleId, reason: ClaimDenied },
    Hit(Hit),
    /// A player's health and armour, sent by the player when they change.
    Vitals { player: PlayerId, health: u16, armour: u16 },
    /// A player died: sent by that player; who killed it, if a player did.
    Died { player: PlayerId, killer: Option<PlayerId>, weapon: u32 },
    // State: unreliable.
    Player(PlayerState),
    Vehicle(VehicleState),
    World(WorldState),
    Shot(Shot),
}

const TAG_HELLO: u8 = 1;
const TAG_WELCOME: u8 = 2;
const TAG_REJECT: u8 = 3;
const TAG_JOINED: u8 = 4;
const TAG_LEFT: u8 = 5;
const TAG_VEHICLE_GONE: u8 = 6;
const TAG_VEHICLE_CLAIM: u8 = 7;
const TAG_VEHICLE_TRANSFER: u8 = 8;
const TAG_VEHICLE_DENIED: u8 = 9;
const TAG_PLAYER: u8 = 10;
const TAG_VEHICLE: u8 = 11;
const TAG_WORLD: u8 = 12;
const TAG_SHOT: u8 = 13;
const TAG_HIT: u8 = 20;
const TAG_VITALS: u8 = 21;
const TAG_DIED: u8 = 22;

/// The channel a message travels on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Reliable, ordered: handshake, joins, leaves.
    Control,
    /// Unreliable: transforms, clock, weather.
    State,
}

impl Channel {
    pub fn id(self) -> u8 {
        match self {
            Channel::Control => 0,
            Channel::State => 1,
        }
    }

    pub fn limit(self) -> usize {
        match self {
            Channel::Control => MAX_CONTROL_BYTES,
            Channel::State => MAX_STATE_BYTES,
        }
    }
}

impl Message {
    pub fn channel(&self) -> Channel {
        match self {
            Message::Player(_) | Message::Vehicle(_) | Message::World(_) | Message::Shot(_) => Channel::State,
            _ => Channel::Control,
        }
    }
}

/// Why bytes are not a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Longer than the channel allows.
    TooLong(usize),
    /// Ends inside a field.
    Truncated,
    /// Bytes after the message.
    Trailing(usize),
    UnknownTag(u8),
    /// A `Hello` of another protocol version (the version it gives).
    Version(u16),
    /// A field out of its range: which one.
    Field(&'static str),
    /// The message does not belong on this channel.
    WrongChannel,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::TooLong(n) => write!(f, "message of {n} bytes is longer than allowed"),
            DecodeError::Truncated => f.write_str("message ends early"),
            DecodeError::Trailing(n) => write!(f, "{n} bytes after the message"),
            DecodeError::UnknownTag(t) => write!(f, "unknown message tag {t}"),
            DecodeError::Version(v) => write!(f, "protocol version {v}"),
            DecodeError::Field(name) => write!(f, "field {name} out of range"),
            DecodeError::WrongChannel => f.write_str("message on the wrong channel"),
        }
    }
}

impl std::error::Error for DecodeError {}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        for x in v {
            self.f32(*x);
        }
    }
    fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    /// A string of at most 255 bytes (longer ones are cut at a char boundary).
    fn str(&mut self, s: &str) {
        let mut end = s.len().min(255);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u8(end as u8);
        self.0.extend_from_slice(&s.as_bytes()[..end]);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.at.checked_add(n).ok_or(DecodeError::Truncated)?;
        let bytes = self.data.get(self.at..end).ok_or(DecodeError::Truncated)?;
        self.at = end;
        Ok(bytes)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
    /// A finite float.
    fn f32(&mut self, field: &'static str) -> Result<f32, DecodeError> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes"));
        if v.is_finite() { Ok(v) } else { Err(DecodeError::Field(field)) }
    }
    fn f32s<const N: usize>(&mut self, field: &'static str) -> Result<[f32; N], DecodeError> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32(field)?;
        }
        Ok(out)
    }
    fn bool(&mut self, field: &'static str) -> Result<bool, DecodeError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::Field(field)),
        }
    }
    /// A string of at most `max` bytes, UTF-8 without control characters.
    fn str(&mut self, max: usize, field: &'static str) -> Result<String, DecodeError> {
        let len = self.u8()? as usize;
        if len > max {
            return Err(DecodeError::Field(field));
        }
        let s = std::str::from_utf8(self.take(len)?).map_err(|_| DecodeError::Field(field))?;
        if s.chars().any(char::is_control) {
            return Err(DecodeError::Field(field));
        }
        Ok(s.to_owned())
    }
    fn range(&mut self, field: &'static str, lo: f32, hi: f32) -> Result<f32, DecodeError> {
        let v = self.f32(field)?;
        if (lo..=hi).contains(&v) { Ok(v) } else { Err(DecodeError::Field(field)) }
    }
}

/// Whether a nickname is acceptable: 1 to 24 characters, no control
/// characters, not only spaces.
pub fn valid_nickname(name: &str) -> bool {
    let n = name.chars().count();
    (1..=MAX_NICKNAME_CHARS).contains(&n) && name.len() <= 64 && !name.chars().any(char::is_control) && !name.trim().is_empty()
}

/// Whether a crew tag is acceptable: empty, or 1 to 4 ASCII letters or digits.
pub fn valid_crew_tag(tag: &str) -> bool {
    tag.len() <= MAX_CREW_TAG_CHARS && tag.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn position_ok(p: &[f32; 3]) -> bool {
    p[0].abs() <= MAP_HALF_EXTENT && p[1].abs() <= MAP_HALF_EXTENT && (MIN_Z..=MAX_Z).contains(&p[2])
}

fn speed(v: &[f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// The distance between two places.
pub fn distance(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    speed(&[a[0] - b[0], a[1] - b[1], a[2] - b[2]])
}

fn player_info(w: &mut Writer, p: &PlayerInfo) {
    w.u8(p.id.0);
    w.str(&p.nickname);
    w.u8(p.character.code());
    w.u64(p.account);
    w.str(if valid_crew_tag(&p.crew_tag) { &p.crew_tag } else { "" });
}

/// A player id within the session's range.
fn read_player(r: &mut Reader<'_>, field: &'static str) -> Result<PlayerId, DecodeError> {
    let id = r.u8()?;
    if id as usize >= MAX_PLAYERS {
        return Err(DecodeError::Field(field));
    }
    Ok(PlayerId(id))
}

fn read_player_info(r: &mut Reader<'_>) -> Result<PlayerInfo, DecodeError> {
    let id = PlayerId(r.u8()?);
    if id.0 as usize >= MAX_PLAYERS {
        return Err(DecodeError::Field("player"));
    }
    let nickname = r.str(64, "nickname")?;
    if !valid_nickname(&nickname) {
        return Err(DecodeError::Field("nickname"));
    }
    let character = Character::from_code(r.u8()?).ok_or(DecodeError::Field("character"))?;
    let account = r.u64()?;
    let crew_tag = r.str(MAX_CREW_TAG_CHARS, "crew_tag")?;
    if !valid_crew_tag(&crew_tag) {
        return Err(DecodeError::Field("crew_tag"));
    }
    Ok(PlayerInfo { id, nickname, character, account, crew_tag })
}

/// The bytes of a message.
pub fn encode(message: &Message) -> Vec<u8> {
    let mut w = Writer(Vec::with_capacity(64));
    match message {
        Message::Hello(h) => {
            w.u8(TAG_HELLO);
            w.0.extend_from_slice(&HELLO_MAGIC);
            w.u16(h.protocol);
            w.str(&h.palmline_version);
            w.0.extend_from_slice(&h.game_blake3);
            w.str(&h.nickname);
            w.u8(h.character.code());
            w.u8(h.mods.len().min(MAX_MODS) as u8);
            for m in h.mods.iter().take(MAX_MODS) {
                w.str(m);
            }
        }
        Message::Welcome(welcome) => {
            w.u8(TAG_WELCOME);
            w.u8(welcome.you.0);
            w.u8(welcome.rules.flags());
            w.u8(welcome.players.len().min(MAX_PLAYERS) as u8);
            for p in welcome.players.iter().take(MAX_PLAYERS) {
                player_info(&mut w, p);
            }
        }
        Message::Reject(r) => {
            w.u8(TAG_REJECT);
            w.u8(r.reason.code());
            w.u16(r.host_protocol);
        }
        Message::PlayerJoined(p) => {
            w.u8(TAG_JOINED);
            player_info(&mut w, p);
        }
        Message::PlayerLeft(id) => {
            w.u8(TAG_LEFT);
            w.u8(id.0);
        }
        Message::VehicleGone { owner, vehicle } => {
            w.u8(TAG_VEHICLE_GONE);
            w.u8(owner.0);
            w.u16(vehicle.0);
        }
        Message::VehicleClaim { owner, vehicle, new_id } => {
            w.u8(TAG_VEHICLE_CLAIM);
            w.u8(owner.0);
            w.u16(vehicle.0);
            w.u16(new_id.0);
        }
        Message::VehicleTransfer { from, to } => {
            w.u8(TAG_VEHICLE_TRANSFER);
            w.u8(from.0.0);
            w.u16(from.1.0);
            w.u8(to.0.0);
            w.u16(to.1.0);
        }
        Message::VehicleDenied { owner, vehicle, reason } => {
            w.u8(TAG_VEHICLE_DENIED);
            w.u8(owner.0);
            w.u16(vehicle.0);
            w.u8(reason.code());
        }
        Message::Hit(h) => {
            w.u8(TAG_HIT);
            w.u8(h.shooter.0);
            w.u8(h.target.0);
            w.u32(h.weapon);
            w.u16(h.damage);
            w.u8(h.part.code());
        }
        Message::Vitals { player, health, armour } => {
            w.u8(TAG_VITALS);
            w.u8(player.0);
            w.u16(*health);
            w.u16(*armour);
        }
        Message::Died { player, killer, weapon } => {
            w.u8(TAG_DIED);
            w.u8(player.0);
            w.u8(killer.map_or(u8::MAX, |k| k.0));
            w.u32(*weapon);
        }
        Message::Player(p) => {
            w.u8(TAG_PLAYER);
            w.u8(p.player.0);
            w.u32(p.seq);
            w.u32(p.time_ms);
            w.f32s(&p.position);
            w.f32s(&p.velocity);
            w.f32(p.heading);
            w.u8(p.anim.motion.code());
            w.f32(p.anim.move_blend);
            w.u8(u8::from(p.anim.aiming) | (u8::from(p.anim.crouching) << 1));
            w.u32(p.anim.weapon);
            match p.vehicle {
                Some((vehicle, seat)) => {
                    w.u8(1);
                    w.u16(vehicle.0);
                    w.u8(seat as u8);
                }
                None => w.u8(0),
            }
        }
        Message::Vehicle(v) => {
            w.u8(TAG_VEHICLE);
            w.u8(v.owner.0);
            w.u16(v.vehicle.0);
            w.u32(v.seq);
            w.u32(v.time_ms);
            w.u32(v.model);
            w.f32s(&v.position);
            w.f32s(&v.rotation);
            w.f32s(&v.velocity);
            w.f32s(&v.angular_velocity);
            w.f32(v.steer);
            w.f32(v.throttle);
            w.f32(v.brake);
            w.u8(u8::from(v.engine_on) | u8::from(v.lights_on) << 1 | u8::from(v.siren_on) << 2 | u8::from(v.horn) << 3);
            w.u8(v.colours[0]);
            w.u8(v.colours[1]);
        }
        Message::World(world) => {
            w.u8(TAG_WORLD);
            w.u32(world.seq);
            w.u32(world.time_ms);
            w.u8(world.hour);
            w.u8(world.minute);
            w.u8(world.second);
            w.bool(world.clock_paused);
            w.u32(world.weather);
            w.u32(world.next_weather);
            w.f32(world.transition);
        }
        Message::Shot(s) => {
            w.u8(TAG_SHOT);
            w.u8(s.shooter.0);
            w.u32(s.seq);
            w.u32(s.time_ms);
            w.u32(s.weapon);
            w.f32s(&s.from);
            w.f32s(&s.to);
        }
    }
    w.0
}

/// Reads a message that came on `channel`: checked against the channel's
/// limit, every field against its range.
pub fn decode(channel: Channel, data: &[u8]) -> Result<Message, DecodeError> {
    if data.len() > channel.limit() {
        return Err(DecodeError::TooLong(data.len()));
    }
    let mut r = Reader { data, at: 0 };
    let message = match r.u8()? {
        TAG_HELLO => {
            if r.take(4)? != HELLO_MAGIC {
                return Err(DecodeError::Field("magic"));
            }
            let protocol = r.u16()?;
            if protocol != PROTOCOL_VERSION {
                return Err(DecodeError::Version(protocol));
            }
            let palmline_version = r.str(32, "palmline_version")?;
            let game_blake3: [u8; 32] = r.take(32)?.try_into().expect("32 bytes");
            let nickname = r.str(64, "nickname")?;
            if !valid_nickname(&nickname) {
                return Err(DecodeError::Field("nickname"));
            }
            let character = Character::from_code(r.u8()?).ok_or(DecodeError::Field("character"))?;
            let count = r.u8()? as usize;
            if count > MAX_MODS {
                return Err(DecodeError::Field("mods"));
            }
            let mut mods = Vec::with_capacity(count);
            for _ in 0..count {
                mods.push(r.str(64, "mods")?);
            }
            Message::Hello(Hello { protocol, palmline_version, game_blake3, nickname, character, mods })
        }
        TAG_WELCOME => {
            let you = PlayerId(r.u8()?);
            let rules = SessionRules::from_flags(r.u8()?).ok_or(DecodeError::Field("rules"))?;
            let count = r.u8()? as usize;
            if count == 0 || count > MAX_PLAYERS || you.0 as usize >= MAX_PLAYERS {
                return Err(DecodeError::Field("players"));
            }
            let mut players = Vec::with_capacity(count);
            for _ in 0..count {
                players.push(read_player_info(&mut r)?);
            }
            Message::Welcome(Welcome { you, rules, players })
        }
        TAG_REJECT => {
            let reason = RejectReason::from_code(r.u8()?).ok_or(DecodeError::Field("reason"))?;
            Message::Reject(Reject { reason, host_protocol: r.u16()? })
        }
        TAG_JOINED => Message::PlayerJoined(read_player_info(&mut r)?),
        TAG_LEFT => {
            let id = r.u8()?;
            if id as usize >= MAX_PLAYERS {
                return Err(DecodeError::Field("player"));
            }
            Message::PlayerLeft(PlayerId(id))
        }
        TAG_VEHICLE_GONE => {
            let owner = PlayerId(r.u8()?);
            if owner.0 as usize >= MAX_PLAYERS {
                return Err(DecodeError::Field("owner"));
            }
            Message::VehicleGone { owner, vehicle: VehicleId(r.u16()?) }
        }
        TAG_VEHICLE_CLAIM => {
            let owner = read_player(&mut r, "owner")?;
            Message::VehicleClaim { owner, vehicle: VehicleId(r.u16()?), new_id: VehicleId(r.u16()?) }
        }
        TAG_VEHICLE_TRANSFER => {
            let from = (read_player(&mut r, "from")?, VehicleId(r.u16()?));
            let to = (read_player(&mut r, "to")?, VehicleId(r.u16()?));
            if from.0 == to.0 {
                return Err(DecodeError::Field("to"));
            }
            Message::VehicleTransfer { from, to }
        }
        TAG_VEHICLE_DENIED => {
            let owner = read_player(&mut r, "owner")?;
            let vehicle = VehicleId(r.u16()?);
            let reason = ClaimDenied::from_code(r.u8()?).ok_or(DecodeError::Field("reason"))?;
            Message::VehicleDenied { owner, vehicle, reason }
        }
        TAG_HIT => {
            let shooter = read_player(&mut r, "shooter")?;
            let target = read_player(&mut r, "target")?;
            let weapon = r.u32()?;
            let damage = r.u16()?;
            if !(1..=MAX_DAMAGE).contains(&damage) {
                return Err(DecodeError::Field("damage"));
            }
            let part = BodyPart::from_code(r.u8()?).ok_or(DecodeError::Field("part"))?;
            Message::Hit(Hit { shooter, target, weapon, damage, part })
        }
        TAG_VITALS => {
            let player = read_player(&mut r, "player")?;
            let (health, armour) = (r.u16()?, r.u16()?);
            if health > MAX_HEALTH || armour > MAX_HEALTH {
                return Err(DecodeError::Field("health"));
            }
            Message::Vitals { player, health, armour }
        }
        TAG_DIED => {
            let player = read_player(&mut r, "player")?;
            let killer = match r.u8()? {
                u8::MAX => None,
                k if (k as usize) < MAX_PLAYERS => Some(PlayerId(k)),
                _ => return Err(DecodeError::Field("killer")),
            };
            Message::Died { player, killer, weapon: r.u32()? }
        }
        TAG_PLAYER => {
            let player = PlayerId(r.u8()?);
            let seq = r.u32()?;
            let time_ms = r.u32()?;
            let position = r.f32s::<3>("position")?;
            if !position_ok(&position) {
                return Err(DecodeError::Field("position"));
            }
            let velocity = r.f32s::<3>("velocity")?;
            if speed(&velocity) > MAX_PED_SPEED {
                return Err(DecodeError::Field("velocity"));
            }
            let heading = r.range("heading", -std::f32::consts::PI - 1e-3, std::f32::consts::PI + 1e-3)?;
            let motion = Motion::from_code(r.u8()?).ok_or(DecodeError::Field("motion"))?;
            let move_blend = r.range("move_blend", 0.0, 3.0)?;
            let flags = r.u8()?;
            if flags & !0b11 != 0 {
                return Err(DecodeError::Field("anim flags"));
            }
            let weapon = r.u32()?;
            let vehicle = match r.u8()? {
                0 => None,
                1 => {
                    let vehicle = VehicleId(r.u16()?);
                    let seat = r.u8()? as i8;
                    if !(-1..=15).contains(&seat) {
                        return Err(DecodeError::Field("seat"));
                    }
                    Some((vehicle, seat))
                }
                _ => return Err(DecodeError::Field("vehicle")),
            };
            let anim = Anim { motion, move_blend, aiming: flags & 1 != 0, crouching: flags & 2 != 0, weapon };
            Message::Player(PlayerState { player, seq, time_ms, position, velocity, heading, anim, vehicle })
        }
        TAG_VEHICLE => {
            let owner = PlayerId(r.u8()?);
            let vehicle = VehicleId(r.u16()?);
            let seq = r.u32()?;
            let time_ms = r.u32()?;
            let model = r.u32()?;
            let position = r.f32s::<3>("position")?;
            if !position_ok(&position) {
                return Err(DecodeError::Field("position"));
            }
            let rotation = r.f32s::<4>("rotation")?;
            let norm = rotation.iter().map(|x| x * x).sum::<f32>().sqrt();
            if !(0.9..=1.1).contains(&norm) {
                return Err(DecodeError::Field("rotation"));
            }
            let velocity = r.f32s::<3>("velocity")?;
            if speed(&velocity) > MAX_VEHICLE_SPEED {
                return Err(DecodeError::Field("velocity"));
            }
            let angular_velocity = r.f32s::<3>("angular_velocity")?;
            if speed(&angular_velocity) > 50.0 {
                return Err(DecodeError::Field("angular_velocity"));
            }
            let steer = r.range("steer", -1.0, 1.0)?;
            let throttle = r.range("throttle", 0.0, 1.0)?;
            let brake = r.range("brake", 0.0, 1.0)?;
            let flags = r.u8()?;
            if flags & !0b1111 != 0 {
                return Err(DecodeError::Field("vehicle flags"));
            }
            let colours = [r.u8()?, r.u8()?];
            Message::Vehicle(VehicleState {
                owner,
                vehicle,
                seq,
                time_ms,
                model,
                position,
                rotation,
                velocity,
                angular_velocity,
                steer,
                throttle,
                brake,
                engine_on: flags & 1 != 0,
                lights_on: flags & 2 != 0,
                siren_on: flags & 4 != 0,
                horn: flags & 8 != 0,
                colours,
            })
        }
        TAG_WORLD => {
            let seq = r.u32()?;
            let time_ms = r.u32()?;
            let (hour, minute, second) = (r.u8()?, r.u8()?, r.u8()?);
            if hour > 23 || minute > 59 || second > 59 {
                return Err(DecodeError::Field("clock"));
            }
            let clock_paused = r.bool("clock_paused")?;
            let weather = r.u32()?;
            let next_weather = r.u32()?;
            let transition = r.range("transition", 0.0, 1.0)?;
            Message::World(WorldState { seq, time_ms, hour, minute, second, clock_paused, weather, next_weather, transition })
        }
        TAG_SHOT => {
            let shooter = read_player(&mut r, "shooter")?;
            let (seq, time_ms, weapon) = (r.u32()?, r.u32()?, r.u32()?);
            let from = r.f32s::<3>("from")?;
            if !position_ok(&from) {
                return Err(DecodeError::Field("from"));
            }
            let to = r.f32s::<3>("to")?;
            if !position_ok(&to) || distance(&from, &to) > MAX_WEAPON_RANGE {
                return Err(DecodeError::Field("to"));
            }
            Message::Shot(Shot { shooter, seq, time_ms, weapon, from, to })
        }
        tag => return Err(DecodeError::UnknownTag(tag)),
    };
    if r.at != data.len() {
        return Err(DecodeError::Trailing(data.len() - r.at));
    }
    if message.channel() != channel {
        return Err(DecodeError::WrongChannel);
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn hello() -> Hello {
        Hello {
            protocol: PROTOCOL_VERSION,
            palmline_version: "0.1.0".into(),
            game_blake3: [7; 32],
            nickname: "Möwe".into(),
            character: Character::Lucia,
            mods: vec!["hello".into(), "palmline-trainer".into()],
        }
    }

    pub(crate) fn player() -> PlayerState {
        PlayerState {
            player: PlayerId(2),
            seq: 41,
            time_ms: 123_456,
            position: [100.0, -2000.5, 31.25],
            velocity: [1.0, 2.0, 0.0],
            heading: 1.5,
            anim: Anim { motion: Motion::Run, move_blend: 2.0, aiming: true, crouching: false, weapon: 0xDEAD_BEEF },
            vehicle: Some((VehicleId(3), -1)),
        }
    }

    pub(crate) fn vehicle() -> VehicleState {
        VehicleState {
            owner: PlayerId(1),
            vehicle: VehicleId(9),
            seq: 7,
            time_ms: 99,
            model: 0x1234_5678,
            position: [5.0, 6.0, 7.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            velocity: [30.0, 0.0, 0.0],
            angular_velocity: [0.0, 0.0, 0.5],
            steer: -0.25,
            throttle: 0.75,
            brake: 0.0,
            engine_on: true,
            lights_on: false,
            siren_on: true,
            horn: false,
            colours: [12, 34],
        }
    }

    pub(crate) fn world() -> WorldState {
        WorldState { seq: 1, time_ms: 5, hour: 23, minute: 59, second: 0, clock_paused: false, weather: 1, next_weather: 2, transition: 0.5 }
    }

    fn all() -> Vec<Message> {
        vec![
            Message::Hello(hello()),
            Message::Welcome(Welcome {
                you: PlayerId(1),
                rules: SessionRules { trainer_allowed: true, pvp: true },
                players: vec![
                    PlayerInfo::new(PlayerId(0), "Host", Character::Jason),
                    PlayerInfo { id: PlayerId(1), nickname: "Möwe".into(), character: Character::Lucia, account: 0x7F00_0000_0000_0001, crew_tag: "PLM".into() },
                ],
            }),
            Message::Reject(Reject { reason: RejectReason::GameMismatch, host_protocol: PROTOCOL_VERSION }),
            Message::PlayerJoined(PlayerInfo::new(PlayerId(3), "Gast", Character::Jason)),
            Message::PlayerLeft(PlayerId(3)),
            Message::VehicleGone { owner: PlayerId(1), vehicle: VehicleId(9) },
            Message::VehicleClaim { owner: PlayerId(1), vehicle: VehicleId(9), new_id: VehicleId(3) },
            Message::VehicleTransfer { from: (PlayerId(1), VehicleId(9)), to: (PlayerId(2), VehicleId(3)) },
            Message::VehicleDenied { owner: PlayerId(1), vehicle: VehicleId(9), reason: ClaimDenied::Unknown },
            Message::Player(player()),
            Message::Player(PlayerState { vehicle: None, ..player() }),
            Message::Vehicle(vehicle()),
            Message::World(world()),
            Message::Shot(shot()),
            Message::Hit(Hit { shooter: PlayerId(1), target: PlayerId(2), weapon: 0xABCD, damage: 35, part: BodyPart::Head }),
            Message::Vitals { player: PlayerId(2), health: 165, armour: 50 },
            Message::Died { player: PlayerId(2), killer: Some(PlayerId(1)), weapon: 0xABCD },
            Message::Died { player: PlayerId(2), killer: None, weapon: 0 },
        ]
    }

    pub(crate) fn shot() -> Shot {
        Shot { shooter: PlayerId(1), seq: 3, time_ms: 77, weapon: 0xABCD, from: [1.0, 2.0, 3.0], to: [40.0, 2.0, 3.5] }
    }

    #[test]
    fn every_message_round_trips() {
        for m in all() {
            let bytes = encode(&m);
            assert!(bytes.len() <= m.channel().limit(), "{m:?}: {} bytes", bytes.len());
            assert_eq!(decode(m.channel(), &bytes), Ok(m.clone()), "{m:?}");
        }
    }

    #[test]
    fn state_messages_are_small() {
        assert!(encode(&Message::Player(player())).len() <= 64);
        assert!(encode(&Message::Vehicle(vehicle())).len() <= 96);
        assert!(encode(&Message::Shot(shot())).len() <= 40);
    }

    #[test]
    fn every_truncation_and_extension_is_refused() {
        for m in all() {
            let bytes = encode(&m);
            for cut in 0..bytes.len() {
                assert!(decode(m.channel(), &bytes[..cut]).is_err(), "{m:?} cut at {cut}");
            }
            let mut longer = bytes.clone();
            longer.push(0);
            assert!(decode(m.channel(), &longer).is_err(), "{m:?} + 1 byte");
        }
    }

    #[test]
    fn a_message_on_the_wrong_channel_is_refused() {
        let bytes = encode(&Message::Player(player()));
        assert_eq!(decode(Channel::Control, &bytes), Err(DecodeError::WrongChannel));
        let bytes = encode(&Message::PlayerLeft(PlayerId(1)));
        assert_eq!(decode(Channel::State, &bytes), Err(DecodeError::WrongChannel));
    }

    #[test]
    fn a_hello_of_another_version_says_its_version() {
        let mut bytes = encode(&Message::Hello(hello()));
        let other = PROTOCOL_VERSION + 1;
        bytes[5..7].copy_from_slice(&other.to_le_bytes());
        assert_eq!(decode(Channel::Control, &bytes), Err(DecodeError::Version(other)));
    }

    #[test]
    fn values_out_of_range_are_refused() {
        let cases: Vec<(Message, &str)> = vec![
            (Message::Player(PlayerState { position: [30_000.0, 0.0, 0.0], ..player() }), "position"),
            (Message::Player(PlayerState { position: [0.0, 0.0, f32::NAN], ..player() }), "position"),
            (Message::Player(PlayerState { velocity: [200.0, 0.0, 0.0], ..player() }), "velocity"),
            (Message::Player(PlayerState { heading: 7.0, ..player() }), "heading"),
            (Message::Player(PlayerState { vehicle: Some((VehicleId(1), 40)), ..player() }), "seat"),
            (Message::Vehicle(VehicleState { rotation: [0.0, 0.0, 0.0, 3.0], ..vehicle() }), "rotation"),
            (Message::Vehicle(VehicleState { velocity: [500.0, 0.0, 0.0], ..vehicle() }), "velocity"),
            (Message::Vehicle(VehicleState { throttle: 2.0, ..vehicle() }), "throttle"),
            (Message::World(WorldState { hour: 24, ..world() }), "clock"),
            (Message::World(WorldState { transition: -0.5, ..world() }), "transition"),
            (Message::Hello(Hello { nickname: "".into(), ..hello() }), "nickname"),
            (Message::Hello(Hello { nickname: "a\nb".into(), ..hello() }), "nickname"),
            (Message::Hello(Hello { nickname: "x".repeat(25), ..hello() }), "nickname"),
            (Message::VehicleClaim { owner: PlayerId(16), vehicle: VehicleId(1), new_id: VehicleId(2) }, "owner"),
            (Message::VehicleTransfer { from: (PlayerId(1), VehicleId(2)), to: (PlayerId(16), VehicleId(3)) }, "to"),
            (Message::VehicleTransfer { from: (PlayerId(1), VehicleId(2)), to: (PlayerId(1), VehicleId(3)) }, "to"),
            (Message::Shot(Shot { to: [2500.0, 2.0, 3.0], ..shot() }), "to"),
            (Message::Shot(Shot { from: [0.0, 0.0, f32::INFINITY], ..shot() }), "from"),
            (Message::Hit(Hit { shooter: PlayerId(1), target: PlayerId(2), weapon: 1, damage: 0, part: BodyPart::Body }), "damage"),
            (Message::Hit(Hit { shooter: PlayerId(1), target: PlayerId(2), weapon: 1, damage: 1001, part: BodyPart::Body }), "damage"),
            (Message::Hit(Hit { shooter: PlayerId(1), target: PlayerId(20), weapon: 1, damage: 10, part: BodyPart::Body }), "target"),
            (Message::Vitals { player: PlayerId(1), health: 10_001, armour: 0 }, "health"),
            (Message::Died { player: PlayerId(1), killer: Some(PlayerId(30)), weapon: 0 }, "killer"),
        ];
        for (m, field) in cases {
            assert_eq!(decode(m.channel(), &encode(&m)), Err(DecodeError::Field(field)), "{m:?}");
        }
    }

    #[test]
    fn oversized_input_is_refused_before_it_is_read() {
        assert_eq!(decode(Channel::State, &[TAG_PLAYER; 200]), Err(DecodeError::TooLong(200)));
        assert_eq!(decode(Channel::Control, &vec![TAG_HELLO; MAX_CONTROL_BYTES + 1]), Err(DecodeError::TooLong(MAX_CONTROL_BYTES + 1)));
    }

    /// A fuzz pass without extra crates: random bytes and random mutations
    /// of valid messages never panic, and what decodes encodes back to the
    /// same bytes.
    #[test]
    fn random_and_mutated_input_never_panics() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let valid: Vec<Vec<u8>> = all().iter().map(encode).collect();
        for round in 0..200_000 {
            let mut bytes = if round % 2 == 0 {
                let len = (next() % 160) as usize;
                (0..len).map(|_| next() as u8).collect::<Vec<u8>>()
            } else {
                let mut b = valid[(next() % valid.len() as u64) as usize].clone();
                for _ in 0..1 + next() % 4 {
                    if b.is_empty() {
                        break;
                    }
                    let at = (next() % b.len() as u64) as usize;
                    b[at] = next() as u8;
                }
                b
            };
            if round % 7 == 0 && !bytes.is_empty() {
                bytes.truncate((next() % bytes.len() as u64) as usize);
            }
            for channel in [Channel::Control, Channel::State] {
                if let Ok(m) = decode(channel, &bytes) {
                    assert_eq!(encode(&m), bytes, "{m:?}");
                }
            }
        }
    }
}
