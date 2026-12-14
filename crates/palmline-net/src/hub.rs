// SPDX-License-Identifier: GPL-3.0-or-later
//! Hub sessions: a server ("the hub") runs the session, and every player's
//! game talks only to it. No player hosts, and no player ever learns
//! another player's address: the hub knows each player by a peer number
//! and gives the session logic ([`crate::Host`] in its hub seat) only
//! virtual addresses ([`peer_addr`]).
//!
//! This module holds what the game and the hub share:
//! - the **frames** of the hub's UDP port ([`Frame`]): one kind byte, then
//!   its fields. `DATA` carries a netcode packet unchanged; `BIND` brings a
//!   ticket and is padded to [`BIND_BYTES`], so no answer to an unknown
//!   sender is ever larger than what it sent;
//! - the **bundle** ([`Bundle`]): what the launcher hands the game in
//!   `PALMLINE_MP_TICKET` (base64url): the hub's address, the ticket the
//!   hub checks (opaque here) and the netcode connect token;
//! - the **identity** in the connect token's user data ([`HubIdentity`]):
//!   written by whoever issues tickets, readable by the hub only (netcode
//!   encrypts it with the session's key);
//! - the **lobby type** ([`LobbyType`]): only public lobbies count for
//!   anything global (levels, money, stats); private, friends and crew
//!   lobbies keep their state to themselves;
//! - the client end, [`HubLink`], used by [`crate::Client::join_hub`].
//!
//! Direct sessions (`Host::start`, `Client::join`) stay as they were; there
//! the joining players see the host's address, and the game says so.

use std::io;
use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use renet::RenetClient;
use renetcode::{ClientAuthentication, ConnectToken, NETCODE_MAX_PACKET_BYTES, NETCODE_USER_DATA_BYTES, NetcodeClient};

/// The version of the hub's frames.
pub const HUB_PROTOCOL: u8 = 1;
/// The hub's default UDP port.
pub const DEFAULT_HUB_PORT: u16 = 27660;
/// A `BIND` datagram's exact size: larger than any answer to it.
pub const BIND_BYTES: usize = 300;
/// The most bytes of a ticket.
pub const MAX_TICKET_BYTES: usize = 256;
/// The most bytes of a netcode connect token in a bundle.
pub const MAX_TOKEN_BYTES: usize = 2048;
/// The most players of a hub session.
pub const MAX_HUB_PLAYERS: usize = crate::wire::MAX_PLAYERS;
/// The largest datagram of the hub's port: a kind byte and a netcode packet.
pub const MAX_DATAGRAM_BYTES: usize = 1 + NETCODE_MAX_PACKET_BYTES;
/// The most bytes of one `ATTEST` part (reserved).
pub const MAX_ATTEST_PART_BYTES: usize = 1200;
/// The most ranges of one `CHALLENGE` (reserved).
pub const MAX_CHALLENGE_RANGES: usize = 8;
/// How long the game keeps asking to be bound while the session is not
/// there yet (its lead may still be loading).
pub const BIND_WAIT: Duration = Duration::from_secs(60);
/// How long without a word from the hub before the game asks to be moved
/// to its new address (`REBIND`).
pub const REBIND_AFTER: Duration = Duration::from_secs(1);
/// The least time between two flushes of the game's netcode packets to the
/// hub. renet sends an acknowledgement at every flush; flushing at every
/// frame of a fast PC would be hundreds of datagrams a second for nothing.
pub const FLUSH_EVERY: Duration = Duration::from_millis(10);

/// The frame kinds.
pub mod kind {
    pub const DATA: u8 = 0x01;
    pub const BIND: u8 = 0x10;
    pub const BIND_OK: u8 = 0x11;
    pub const BIND_ERR: u8 = 0x12;
    pub const REBIND: u8 = 0x13;
    pub const PING: u8 = 0x20;
    pub const PONG: u8 = 0x21;
    pub const CLOSED: u8 = 0x31;
    /// Reserved for the build check of public lobbies (design §9A.6).
    pub const CHALLENGE: u8 = 0x40;
    /// Reserved for the build check of public lobbies (design §9A.6).
    pub const ATTEST: u8 = 0x41;
}

/// The kind of lobby a session is. Only [`LobbyType::Public`] counts for
/// anything global: account level, XP, money, goods, the stock exchange,
/// stats. The others keep their own local state, which never reaches the
/// global database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LobbyType {
    Public,
    Crew,
    Friends,
    Private,
}

impl LobbyType {
    pub const ALL: [LobbyType; 4] = [LobbyType::Public, LobbyType::Crew, LobbyType::Friends, LobbyType::Private];

    pub fn code(self) -> u8 {
        match self {
            LobbyType::Public => 1,
            LobbyType::Crew => 2,
            LobbyType::Friends => 3,
            LobbyType::Private => 4,
        }
    }

    pub fn from_code(code: u8) -> Option<LobbyType> {
        LobbyType::ALL.into_iter().find(|l| l.code() == code)
    }

    /// Whether what happens in it may reach the global data (progress,
    /// rewards, stats): public lobbies only.
    pub fn counts_globally(self) -> bool {
        self == LobbyType::Public
    }

    /// Whether the hub enforces its plausibility checks (public lobbies:
    /// mods are off there; elsewhere the host may allow them).
    pub fn enforces_checks(self) -> bool {
        self == LobbyType::Public
    }

    pub fn name(self) -> &'static str {
        match self {
            LobbyType::Public => "public",
            LobbyType::Crew => "crew",
            LobbyType::Friends => "friends",
            LobbyType::Private => "private",
        }
    }

    pub fn parse(text: &str) -> Option<LobbyType> {
        LobbyType::ALL.into_iter().find(|l| l.name().eq_ignore_ascii_case(text.trim()))
    }
}

/// A ticket's role: the lead opens the session and sends its clock and
/// weather; members join it. The hub runs the session either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HubRole {
    Lead,
    Member,
}

impl HubRole {
    pub fn code(self) -> u8 {
        match self {
            HubRole::Lead => 1,
            HubRole::Member => 2,
        }
    }

    pub fn from_code(code: u8) -> Option<HubRole> {
        match code {
            1 => Some(HubRole::Lead),
            2 => Some(HubRole::Member),
            _ => None,
        }
    }
}

/// Why the hub refused a `BIND`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindError {
    Malformed,
    Version,
    BadSignature,
    Expired,
    /// The ticket was used already (by another address).
    Used,
    /// No such session (yet): the game tries again for [`BIND_WAIT`].
    NoSession,
    Full,
    Banned,
    /// The ticket's lobby type is not the session's.
    LobbyMismatch,
    /// The hub is busy or the sender over its limits.
    Busy,
    /// Reserved: the build check failed.
    Attestation,
}

impl BindError {
    const ALL: [BindError; 11] = [
        BindError::Malformed,
        BindError::Version,
        BindError::BadSignature,
        BindError::Expired,
        BindError::Used,
        BindError::NoSession,
        BindError::Full,
        BindError::Banned,
        BindError::LobbyMismatch,
        BindError::Busy,
        BindError::Attestation,
    ];

    pub fn code(self) -> u8 {
        BindError::ALL.iter().position(|e| *e == self).unwrap_or(0) as u8 + 1
    }

    pub fn from_code(code: u8) -> Option<BindError> {
        BindError::ALL.get(usize::from(code).checked_sub(1)?).copied()
    }
}

impl std::fmt::Display for BindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            BindError::Malformed => "the session server did not understand the ticket",
            BindError::Version => "the session server runs another version",
            BindError::BadSignature => "the session ticket is not valid",
            BindError::Expired => "the session ticket has expired",
            BindError::Used => "the session ticket was used already",
            BindError::NoSession => "the session is not open",
            BindError::Full => "the session is full",
            BindError::Banned => "this account may not join",
            BindError::LobbyMismatch => "the ticket is for another kind of lobby",
            BindError::Busy => "the session server is busy",
            BindError::Attestation => "the build check failed",
        })
    }
}

/// Why the hub ended a player's part in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    SessionClosed,
    Kicked,
    Timeout,
    HubShutdown,
    Banned,
    /// The address was bound to another session.
    Replaced,
}

impl CloseReason {
    const ALL: [CloseReason; 6] =
        [CloseReason::SessionClosed, CloseReason::Kicked, CloseReason::Timeout, CloseReason::HubShutdown, CloseReason::Banned, CloseReason::Replaced];

    pub fn code(self) -> u8 {
        CloseReason::ALL.iter().position(|e| *e == self).unwrap_or(0) as u8 + 1
    }

    pub fn from_code(code: u8) -> Option<CloseReason> {
        CloseReason::ALL.get(usize::from(code).checked_sub(1)?).copied()
    }
}

impl std::fmt::Display for CloseReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CloseReason::SessionClosed => "the session was closed",
            CloseReason::Kicked => "you were removed from the session",
            CloseReason::Timeout => "the session server heard nothing from this game for too long",
            CloseReason::HubShutdown => "the session server is shutting down",
            CloseReason::Banned => "this account may not play here",
            CloseReason::Replaced => "this game joined another session",
        })
    }
}

/// One range a `CHALLENGE` asks to hash (reserved): module 0 is Palmline's
/// executable, 1 the game's image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChallengeRange {
    pub module: u8,
    pub offset: u64,
    pub len: u32,
}

/// A frame of the hub's port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame<'a> {
    /// A netcode packet, both ways.
    Data(&'a [u8]),
    /// Game to hub: a ticket (the datagram padded to [`BIND_BYTES`]).
    Bind { version: u8, ticket: &'a [u8] },
    /// Hub to game: bound as `peer`; the key signs `REBIND`s.
    BindOk { peer: u16, rebind_key: [u8; 32], keepalive_ms: u16 },
    BindErr(BindError),
    /// Game to hub from a new address: move my binding here.
    Rebind { session: u64, peer: u16, counter: u64, mac: [u8; 16] },
    Ping(u32),
    Pong(u32),
    Closed(CloseReason),
    /// Reserved (design §9A.6): hub to game, hash these ranges with the nonce.
    Challenge { nonce: [u8; 32], ranges: Vec<ChallengeRange> },
    /// Reserved (design §9A.6): game to hub, one part of the answer.
    Attest { part: u8, parts: u8, payload: &'a [u8] },
}

/// Why bytes are not a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    Empty,
    UnknownKind(u8),
    Truncated,
    Trailing,
    /// A field out of range: which one.
    Field(&'static str),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Empty => f.write_str("empty datagram"),
            FrameError::UnknownKind(k) => write!(f, "unknown frame kind {k:#04x}"),
            FrameError::Truncated => f.write_str("frame ends early"),
            FrameError::Trailing => f.write_str("bytes after the frame"),
            FrameError::Field(name) => write!(f, "field {name} out of range"),
        }
    }
}

impl std::error::Error for FrameError {}

/// A reader over a frame's bytes.
struct Bytes<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FrameError> {
        let end = self.at.checked_add(n).ok_or(FrameError::Truncated)?;
        let b = self.data.get(self.at..end).ok_or(FrameError::Truncated)?;
        self.at = end;
        Ok(b)
    }
    fn u8(&mut self) -> Result<u8, FrameError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, FrameError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }
    fn u32(&mut self) -> Result<u32, FrameError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn u64(&mut self) -> Result<u64, FrameError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], FrameError> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }
    fn rest(&mut self) -> &'a [u8] {
        let r = &self.data[self.at.min(self.data.len())..];
        self.at = self.data.len();
        r
    }
    fn end(&self) -> Result<(), FrameError> {
        if self.at == self.data.len() { Ok(()) } else { Err(FrameError::Trailing) }
    }
}

impl<'a> Frame<'a> {
    /// Reads a datagram of the hub's port.
    pub fn decode(data: &'a [u8]) -> Result<Frame<'a>, FrameError> {
        if data.len() > MAX_DATAGRAM_BYTES {
            return Err(FrameError::Field("length"));
        }
        let mut b = Bytes { data, at: 0 };
        let k = b.u8().map_err(|_| FrameError::Empty)?;
        let frame = match k {
            kind::DATA => {
                let rest = b.rest();
                if rest.is_empty() {
                    return Err(FrameError::Truncated);
                }
                Frame::Data(rest)
            }
            kind::BIND => {
                if data.len() != BIND_BYTES {
                    return Err(FrameError::Field("bind length"));
                }
                let version = b.u8()?;
                let len = usize::from(b.u16()?);
                if len == 0 || len > MAX_TICKET_BYTES {
                    return Err(FrameError::Field("ticket"));
                }
                let ticket = b.take(len)?;
                b.rest();
                Frame::Bind { version, ticket }
            }
            kind::BIND_OK => Frame::BindOk { peer: b.u16()?, rebind_key: b.array()?, keepalive_ms: b.u16()? },
            kind::BIND_ERR => Frame::BindErr(BindError::from_code(b.u8()?).ok_or(FrameError::Field("reason"))?),
            kind::REBIND => Frame::Rebind { session: b.u64()?, peer: b.u16()?, counter: b.u64()?, mac: b.array()? },
            kind::PING => Frame::Ping(b.u32()?),
            kind::PONG => Frame::Pong(b.u32()?),
            kind::CLOSED => Frame::Closed(CloseReason::from_code(b.u8()?).ok_or(FrameError::Field("reason"))?),
            kind::CHALLENGE => {
                let nonce = b.array()?;
                let count = usize::from(b.u8()?);
                if count == 0 || count > MAX_CHALLENGE_RANGES {
                    return Err(FrameError::Field("ranges"));
                }
                let mut ranges = Vec::with_capacity(count);
                for _ in 0..count {
                    let range = ChallengeRange { module: b.u8()?, offset: b.u64()?, len: b.u32()? };
                    if range.module > 1 || range.len == 0 || range.len > 64 * 1024 {
                        return Err(FrameError::Field("range"));
                    }
                    ranges.push(range);
                }
                Frame::Challenge { nonce, ranges }
            }
            kind::ATTEST => {
                let (part, parts) = (b.u8()?, b.u8()?);
                if parts == 0 || part >= parts {
                    return Err(FrameError::Field("part"));
                }
                let payload = b.rest();
                if payload.len() > MAX_ATTEST_PART_BYTES {
                    return Err(FrameError::Field("payload"));
                }
                Frame::Attest { part, parts, payload }
            }
            other => return Err(FrameError::UnknownKind(other)),
        };
        b.end()?;
        Ok(frame)
    }

    /// Writes the frame into `out` (cleared first).
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        match self {
            Frame::Data(bytes) => {
                out.push(kind::DATA);
                out.extend_from_slice(bytes);
            }
            Frame::Bind { version, ticket } => {
                out.push(kind::BIND);
                out.push(*version);
                let len = ticket.len().min(MAX_TICKET_BYTES);
                out.extend_from_slice(&(len as u16).to_le_bytes());
                out.extend_from_slice(&ticket[..len]);
                out.resize(BIND_BYTES, 0);
            }
            Frame::BindOk { peer, rebind_key, keepalive_ms } => {
                out.push(kind::BIND_OK);
                out.extend_from_slice(&peer.to_le_bytes());
                out.extend_from_slice(rebind_key);
                out.extend_from_slice(&keepalive_ms.to_le_bytes());
            }
            Frame::BindErr(e) => out.extend_from_slice(&[kind::BIND_ERR, e.code()]),
            Frame::Rebind { session, peer, counter, mac } => {
                out.push(kind::REBIND);
                out.extend_from_slice(&session.to_le_bytes());
                out.extend_from_slice(&peer.to_le_bytes());
                out.extend_from_slice(&counter.to_le_bytes());
                out.extend_from_slice(mac);
            }
            Frame::Ping(n) => {
                out.push(kind::PING);
                out.extend_from_slice(&n.to_le_bytes());
            }
            Frame::Pong(n) => {
                out.push(kind::PONG);
                out.extend_from_slice(&n.to_le_bytes());
            }
            Frame::Closed(r) => out.extend_from_slice(&[kind::CLOSED, r.code()]),
            Frame::Challenge { nonce, ranges } => {
                out.push(kind::CHALLENGE);
                out.extend_from_slice(nonce);
                let ranges = &ranges[..ranges.len().min(MAX_CHALLENGE_RANGES)];
                out.push(ranges.len() as u8);
                for r in ranges {
                    out.push(r.module);
                    out.extend_from_slice(&r.offset.to_le_bytes());
                    out.extend_from_slice(&r.len.to_le_bytes());
                }
            }
            Frame::Attest { part, parts, payload } => {
                out.push(kind::ATTEST);
                out.push(*part);
                out.push(*parts);
                out.extend_from_slice(&payload[..payload.len().min(MAX_ATTEST_PART_BYTES)]);
            }
        }
    }

    /// The frame's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }
}

/// The MAC of a `REBIND`: keyed BLAKE3 over its fields, 16 bytes.
pub fn rebind_mac(key: &[u8; 32], session: u64, peer: u16, counter: u64) -> [u8; 16] {
    let mut m = [0u8; 19];
    m[0] = kind::REBIND;
    m[1..9].copy_from_slice(&session.to_le_bytes());
    m[9..11].copy_from_slice(&peer.to_le_bytes());
    m[11..19].copy_from_slice(&counter.to_le_bytes());
    let h = blake3::keyed_hash(key, &m);
    h.as_bytes()[..16].try_into().expect("16 bytes")
}

/// Compares two MACs in constant time.
pub fn mac_eq(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------- addresses

/// The address the session logic knows peer `peer` by: `[fd50:6c6d::peer]:1`.
pub fn peer_addr(peer: u16) -> SocketAddr {
    SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::new(0xfd50, 0x6c6d, 0, 0, 0, 0, 0, peer), 1, 0, 0))
}

/// The hub's own marker address: the one server address in every hub
/// connect token and the session logic's "public" address. Never sent to.
pub const HUB_MARKER: SocketAddr =
    SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::new(0xfd50, 0x6c6d, 0, 0, 0, 0, 0xffff, 0xffff), 1, 0, 0));

/// Whether an address is one of the hub's virtual ones (`fd50:6c6d::/96`).
pub fn is_virtual(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V6(a) => a.ip().segments()[..6] == [0xfd50, 0x6c6d, 0, 0, 0, 0],
        SocketAddr::V4(_) => false,
    }
}

/// The peer number of a virtual address.
pub fn peer_of(addr: SocketAddr) -> Option<u16> {
    match addr {
        SocketAddr::V6(a) if is_virtual(addr) && a.port() == 1 && a.ip().segments()[6] == 0 => Some(a.ip().segments()[7]),
        _ => None,
    }
}

// ---------------------------------------------------------------- base64url

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url without padding.
pub fn base64url(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Reads base64url (padding and whitespace allowed).
pub fn from_base64url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if bits >= 6 {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------- identity

/// Who a player is in a hub session: written by the ticket issuer into the
/// connect token's user data, read by the hub after netcode's handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubIdentity {
    /// The public account number.
    pub account: u64,
    pub session: u64,
    pub lobby: LobbyType,
    pub role: HubRole,
    pub avatar: u16,
    /// The display name (the `Hello`'s nickname must be the same).
    pub name: String,
    /// The active crew's tag, "" without one.
    pub crew_tag: String,
}

const IDENTITY_MAGIC: [u8; 4] = *b"PLMI";

impl HubIdentity {
    /// The 256 bytes of user data.
    pub fn to_user_data(&self) -> [u8; NETCODE_USER_DATA_BYTES] {
        let mut d = [0u8; NETCODE_USER_DATA_BYTES];
        let mut v = Vec::with_capacity(NETCODE_USER_DATA_BYTES);
        v.extend_from_slice(&IDENTITY_MAGIC);
        v.push(1);
        v.extend_from_slice(&self.account.to_le_bytes());
        v.extend_from_slice(&self.session.to_le_bytes());
        v.push(self.lobby.code());
        v.push(self.role.code());
        v.extend_from_slice(&self.avatar.to_le_bytes());
        for s in [&self.name, &self.crew_tag] {
            let len = s.len().min(64);
            v.push(len as u8);
            v.extend_from_slice(&s.as_bytes()[..len]);
        }
        d[..v.len()].copy_from_slice(&v);
        d
    }

    /// Reads user data; `None` when it is not a valid identity.
    pub fn from_user_data(d: &[u8; NETCODE_USER_DATA_BYTES]) -> Option<HubIdentity> {
        let mut b = Bytes { data: d, at: 0 };
        if b.array::<4>().ok()? != IDENTITY_MAGIC || b.u8().ok()? != 1 {
            return None;
        }
        let account = b.u64().ok()?;
        let session = b.u64().ok()?;
        let lobby = LobbyType::from_code(b.u8().ok()?)?;
        let role = HubRole::from_code(b.u8().ok()?)?;
        let avatar = b.u16().ok()?;
        let mut text = || -> Option<String> {
            let len = usize::from(b.u8().ok()?);
            if len > 64 {
                return None;
            }
            std::str::from_utf8(b.take(len).ok()?).ok().map(str::to_owned)
        };
        let name = text()?;
        let crew_tag = text()?;
        if !crate::wire::valid_nickname(&name) || !crate::wire::valid_crew_tag(&crew_tag) {
            return None;
        }
        if d[b.at..].iter().any(|x| *x != 0) {
            return None;
        }
        Some(HubIdentity { account, session, lobby, role, avatar, name, crew_tag })
    }
}

/// The netcode key of hub session `session`, derived from the issuer's and
/// the hub's shared master secret (so the hub needs no list of keys).
pub fn session_netcode_key(master: &[u8; 32], session: u64) -> [u8; 32] {
    let mut m = [0u8; 40];
    m[..32].copy_from_slice(master);
    m[32..].copy_from_slice(&session.to_le_bytes());
    blake3::derive_key("palmline hub 2026-12 session netcode key v1", &m)
}

/// Makes a connect token for `peer` of a hub session (issuer side): its
/// one server address is [`HUB_MARKER`], its user data the identity.
pub fn connect_token(key: &[u8; 32], peer: u16, identity: &HubIdentity, now: Duration, expire_secs: u64) -> Result<Vec<u8>, String> {
    let token = ConnectToken::generate(
        now,
        crate::session::NETCODE_PROTOCOL_ID,
        expire_secs,
        u64::from(peer),
        15,
        vec![HUB_MARKER],
        Some(&identity.to_user_data()),
        key,
    )
    .map_err(|e| format!("connect token: {e}"))?;
    let mut out = Vec::with_capacity(MAX_TOKEN_BYTES);
    token.write(&mut out).map_err(|e| format!("connect token: {e}"))?;
    Ok(out)
}

// ---------------------------------------------------------------- bundle

/// What the launcher hands the game for a hub session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub role: HubRole,
    pub lobby: LobbyType,
    pub mods_allowed: bool,
    /// The hub, `host:port`.
    pub hub: String,
    pub session: u64,
    pub peer: u16,
    /// Unix seconds.
    pub expires: u64,
    /// The display name the ticket carries (the game's nickname).
    pub name: String,
    pub crew_tag: String,
    /// The ticket the hub checks; opaque to the game.
    pub ticket: Vec<u8>,
    /// netcode's connect token.
    pub connect_token: Vec<u8>,
}

const BUNDLE_MAGIC: [u8; 4] = *b"PLMT";

impl Bundle {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(64 + self.ticket.len() + self.connect_token.len());
        v.extend_from_slice(&BUNDLE_MAGIC);
        v.push(1);
        v.push(self.role.code());
        v.push(self.lobby.code());
        v.push(u8::from(self.mods_allowed));
        for s in [&self.hub, &self.name, &self.crew_tag] {
            let len = s.len().min(255);
            v.push(len as u8);
            v.extend_from_slice(&s.as_bytes()[..len]);
        }
        v.extend_from_slice(&self.session.to_le_bytes());
        v.extend_from_slice(&self.peer.to_le_bytes());
        v.extend_from_slice(&self.expires.to_le_bytes());
        for b in [&self.ticket, &self.connect_token] {
            let len = b.len().min(MAX_TOKEN_BYTES);
            v.extend_from_slice(&(len as u16).to_le_bytes());
            v.extend_from_slice(&b[..len]);
        }
        v
    }

    pub fn decode(data: &[u8]) -> Result<Bundle, String> {
        let bad = |what: &str| format!("the session ticket is damaged ({what})");
        let mut b = Bytes { data, at: 0 };
        if b.array::<4>().map_err(|_| bad("magic"))? != BUNDLE_MAGIC {
            return Err("this is no Palmline session ticket".to_owned());
        }
        let version = b.u8().map_err(|_| bad("version"))?;
        if version != 1 {
            return Err(format!("the session ticket is of version {version}; this build reads version 1"));
        }
        let role = HubRole::from_code(b.u8().map_err(|_| bad("role"))?).ok_or_else(|| bad("role"))?;
        let lobby = LobbyType::from_code(b.u8().map_err(|_| bad("lobby"))?).ok_or_else(|| bad("lobby"))?;
        let mods_allowed = match b.u8().map_err(|_| bad("flags"))? {
            0 => false,
            1 => true,
            _ => return Err(bad("flags")),
        };
        let mut text = |what: &str| -> Result<String, String> {
            let len = usize::from(b.u8().map_err(|_| bad(what))?);
            std::str::from_utf8(b.take(len).map_err(|_| bad(what))?).map(str::to_owned).map_err(|_| bad(what))
        };
        let hub = text("hub")?;
        let name = text("name")?;
        let crew_tag = text("crew tag")?;
        if !crate::wire::valid_nickname(&name) {
            return Err(bad("name"));
        }
        if !crate::wire::valid_crew_tag(&crew_tag) {
            return Err(bad("crew tag"));
        }
        let session = b.u64().map_err(|_| bad("session"))?;
        let peer = b.u16().map_err(|_| bad("peer"))?;
        let expires = b.u64().map_err(|_| bad("expiry"))?;
        let mut blob = |what: &str, max: usize| -> Result<Vec<u8>, String> {
            let len = usize::from(b.u16().map_err(|_| bad(what))?);
            if len == 0 || len > max {
                return Err(bad(what));
            }
            Ok(b.take(len).map_err(|_| bad(what))?.to_vec())
        };
        let ticket = blob("ticket", MAX_TICKET_BYTES)?;
        let connect_token = blob("connect token", MAX_TOKEN_BYTES)?;
        b.end().map_err(|_| bad("length"))?;
        Ok(Bundle { role, lobby, mods_allowed, hub, session, peer, expires, name, crew_tag, ticket, connect_token })
    }

    /// The text form for `PALMLINE_MP_TICKET`.
    pub fn to_text(&self) -> String {
        base64url(&self.encode())
    }

    /// Reads the text form and checks what the game can check: the
    /// format, the expiry against `now_unix`, the connect token.
    pub fn from_text(text: &str, now_unix: u64) -> Result<Bundle, String> {
        let bytes = from_base64url(text.trim()).ok_or("the session ticket is not base64url")?;
        let bundle = Bundle::decode(&bytes)?;
        if bundle.expires <= now_unix {
            return Err("the session ticket has expired; get a new one from the launcher".to_owned());
        }
        bundle.token()?;
        Ok(bundle)
    }

    /// The connect token, read.
    pub fn token(&self) -> Result<ConnectToken, String> {
        let token = ConnectToken::read(&mut &self.connect_token[..]).map_err(|e| format!("the session ticket's connect token: {e}"))?;
        if token.client_id != u64::from(self.peer) {
            return Err("the session ticket's connect token is for another seat".to_owned());
        }
        Ok(token)
    }

    /// The hub's address (resolved).
    pub fn hub_addr(&self) -> Result<SocketAddr, String> {
        self.hub
            .to_socket_addrs()
            .map_err(|e| format!("the session server {:?}: {e}", self.hub))?
            .next()
            .ok_or_else(|| format!("the session server {:?} has no address", self.hub))
    }
}

/// Seconds since 1970.
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

// ---------------------------------------------------------------- client end

/// Bytes and datagrams through a [`HubLink`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub sent_datagrams: u64,
    pub sent_bytes: u64,
    pub received_datagrams: u64,
    pub received_bytes: u64,
}

#[derive(Debug, Clone)]
enum LinkState {
    Binding,
    Bound { peer: u16, key: [u8; 32], counter: u64 },
    Closed(String),
}

/// The game's end of a hub session: one UDP socket that only sends to the
/// hub, the bind by ticket, netcode's client inside `DATA` frames, and the
/// move to a new address (`REBIND`) when the hub falls silent.
pub(crate) struct HubLink {
    socket: UdpSocket,
    hub: SocketAddr,
    netcode: NetcodeClient,
    session: u64,
    ticket: Vec<u8>,
    state: LinkState,
    started: Instant,
    last_heard: Instant,
    next_send: Instant,
    next_flush: Instant,
    buffer: Box<[u8; 2048]>,
    out: Vec<u8>,
    stats: LinkStats,
}

impl HubLink {
    pub(crate) fn new(bundle: &Bundle, now_unix: Duration) -> Result<HubLink, String> {
        let hub = bundle.hub_addr()?;
        let token = bundle.token()?;
        let bind: SocketAddr = if hub.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().expect("an address");
        let socket = UdpSocket::bind(bind).map_err(|e| format!("network: {e}"))?;
        socket.set_nonblocking(true).map_err(|e| format!("network: {e}"))?;
        let netcode =
            NetcodeClient::new(now_unix, ClientAuthentication::Secure { connect_token: token }).map_err(|e| format!("netcode: {e}"))?;
        let now = Instant::now();
        Ok(HubLink {
            socket,
            hub,
            netcode,
            session: bundle.session,
            ticket: bundle.ticket.clone(),
            state: LinkState::Binding,
            started: now,
            last_heard: now,
            next_send: now,
            next_flush: now,
            buffer: Box::new([0; 2048]),
            out: Vec::with_capacity(MAX_DATAGRAM_BYTES),
            stats: LinkStats::default(),
        })
    }

    pub(crate) fn stats(&self) -> LinkStats {
        self.stats
    }

    /// The local address of the socket (tests move it to provoke a rebind).
    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Replaces the socket by a new one on another port: what a NAT that
    /// changed the mapping looks like to the hub (tests).
    pub(crate) fn move_socket(&mut self) -> io::Result<()> {
        let bind: SocketAddr = if self.hub.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().expect("an address");
        let socket = UdpSocket::bind(bind)?;
        socket.set_nonblocking(true)?;
        self.socket = socket;
        Ok(())
    }

    fn send_frame(&mut self, frame: &Frame<'_>) {
        frame.encode_into(&mut self.out);
        match self.socket.send_to(&self.out, self.hub) {
            Ok(n) => {
                self.stats.sent_datagrams += 1;
                self.stats.sent_bytes += n as u64;
            }
            Err(e) => tracing::debug!("hub link: a packet was not sent: {e}"),
        }
    }

    fn send_data(&mut self, packet: &[u8]) {
        self.out.clear();
        self.out.push(kind::DATA);
        self.out.extend_from_slice(packet);
        match self.socket.send_to(&self.out, self.hub) {
            Ok(n) => {
                self.stats.sent_datagrams += 1;
                self.stats.sent_bytes += n as u64;
            }
            Err(e) => tracing::debug!("hub link: a packet was not sent: {e}"),
        }
    }

    fn close(&mut self, why: String) -> String {
        self.state = LinkState::Closed(why.clone());
        why
    }

    pub(crate) fn is_bound(&self) -> bool {
        matches!(self.state, LinkState::Bound { .. })
    }

    /// One step: receives, binds, keeps netcode going, rebinds.
    pub(crate) fn update(&mut self, dt: Duration, client: &mut RenetClient) -> Result<(), String> {
        if let LinkState::Closed(why) = &self.state {
            return Err(why.clone());
        }
        let now = Instant::now();
        if let Some(reason) = client.disconnect_reason() {
            self.disconnect();
            return Err(self.close(format!("{reason}")));
        }
        loop {
            let (len, from) = match self.socket.recv_from(&mut self.buffer[..]) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted => break,
                // Windows reports an earlier send's ICMP "port unreachable" here.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                Err(e) => return Err(self.close(format!("network: {e}"))),
            };
            if from != self.hub {
                continue;
            }
            self.stats.received_datagrams += 1;
            self.stats.received_bytes += len as u64;
            self.last_heard = now;
            enum Got {
                Data,
                BindOk(u16, [u8; 32]),
                NoSession,
                End(String),
                Other,
            }
            let got = match Frame::decode(&self.buffer[..len]) {
                Ok(Frame::Data(_)) => Got::Data,
                Ok(Frame::BindOk { peer, rebind_key, .. }) => Got::BindOk(peer, rebind_key),
                Ok(Frame::BindErr(BindError::NoSession)) => Got::NoSession,
                Ok(Frame::BindErr(e)) => Got::End(e.to_string()),
                Ok(Frame::Closed(r)) => Got::End(r.to_string()),
                _ => Got::Other,
            };
            match (got, &self.state) {
                (Got::Data, LinkState::Bound { .. }) => {
                    if let Some(payload) = self.netcode.process_packet(&mut self.buffer[1..len]) {
                        client.process_packet(payload);
                    }
                }
                (Got::BindOk(peer, key), LinkState::Binding) => {
                    self.state = LinkState::Bound { peer, key, counter: 0 };
                }
                (Got::NoSession, LinkState::Binding) => {}
                (Got::NoSession, _) => return Err(self.close(BindError::NoSession.to_string())),
                (Got::End(why), _) => return Err(self.close(why)),
                _ => {}
            }
        }
        match self.state.clone() {
            LinkState::Binding => {
                if now.duration_since(self.started) > BIND_WAIT {
                    return Err(self.close("no answer from the session server, or the session did not open".to_owned()));
                }
                if now >= self.next_send {
                    self.next_send = now + Duration::from_secs(1);
                    let ticket = std::mem::take(&mut self.ticket);
                    self.send_frame(&Frame::Bind { version: HUB_PROTOCOL, ticket: &ticket });
                    self.ticket = ticket;
                }
            }
            LinkState::Bound { peer, key, counter } => {
                if let Some(reason) = self.netcode.disconnect_reason() {
                    client.disconnect_due_to_transport();
                    return Err(self.close(format!("{reason}")));
                }
                if self.netcode.is_connected() {
                    client.set_connected();
                } else if self.netcode.is_connecting() {
                    client.set_connecting();
                }
                if let Some((packet, _)) = self.netcode.update(dt) {
                    let packet = packet.to_vec();
                    self.send_data(&packet);
                }
                if now.duration_since(self.last_heard) > REBIND_AFTER && now >= self.next_send {
                    self.next_send = now + REBIND_AFTER;
                    let counter = counter + 1;
                    self.state = LinkState::Bound { peer, key, counter };
                    let mac = rebind_mac(&key, self.session, peer, counter);
                    self.send_frame(&Frame::Rebind { session: self.session, peer, counter, mac });
                }
            }
            LinkState::Closed(why) => return Err(why),
        }
        Ok(())
    }

    /// Sends what renet has (only once bound).
    pub(crate) fn send_packets(&mut self, client: &mut RenetClient) -> Result<(), String> {
        if let LinkState::Closed(why) = &self.state {
            return Err(why.clone());
        }
        if !self.is_bound() {
            // Nothing leaves before the seat is bound; renet's packets wait.
            return Ok(());
        }
        let now = Instant::now();
        if now < self.next_flush {
            return Ok(());
        }
        self.next_flush = now + FLUSH_EVERY;
        let packets = client.get_packets_to_send();
        for packet in packets {
            match self.netcode.generate_payload_packet(&packet) {
                Ok((_, payload)) => {
                    let payload = payload.to_vec();
                    self.send_data(&payload);
                }
                Err(e) => return Err(self.close(format!("netcode: {e}"))),
            }
        }
        Ok(())
    }

    /// Leaves: netcode's disconnect packet to the hub.
    pub(crate) fn disconnect(&mut self) {
        if self.is_bound()
            && !self.netcode.is_disconnected()
            && let Ok((_, packet)) = self.netcode.disconnect()
        {
            let packet = packet.to_vec();
            self.send_data(&packet);
        }
        if !matches!(self.state, LinkState::Closed(_)) {
            self.state = LinkState::Closed("left the session".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> HubIdentity {
        HubIdentity {
            account: 0x1234_5678_9ABC,
            session: 77,
            lobby: LobbyType::Private,
            role: HubRole::Member,
            avatar: 3,
            name: "Möwe".into(),
            crew_tag: "PLM".into(),
        }
    }

    #[test]
    fn frames_round_trip() {
        let ticket = [9u8; 112];
        let frames = vec![
            Frame::Data(&[1, 2, 3]),
            Frame::Bind { version: HUB_PROTOCOL, ticket: &ticket },
            Frame::BindOk { peer: 5, rebind_key: [7; 32], keepalive_ms: 250 },
            Frame::BindErr(BindError::Expired),
            Frame::Rebind { session: 1, peer: 2, counter: 3, mac: [4; 16] },
            Frame::Ping(42),
            Frame::Pong(42),
            Frame::Closed(CloseReason::Kicked),
            Frame::Challenge { nonce: [1; 32], ranges: vec![ChallengeRange { module: 0, offset: 0x1000, len: 4096 }] },
            Frame::Attest { part: 0, parts: 2, payload: &[5; 100] },
        ];
        for f in frames {
            let bytes = f.encode();
            assert_eq!(Frame::decode(&bytes), Ok(f.clone()), "{f:?}");
        }
    }

    #[test]
    fn no_answer_is_larger_than_a_bind() {
        let largest_answer = [
            Frame::BindOk { peer: u16::MAX, rebind_key: [0; 32], keepalive_ms: 0 }.encode().len(),
            Frame::BindErr(BindError::Busy).encode().len(),
            Frame::Closed(CloseReason::Timeout).encode().len(),
        ]
        .into_iter()
        .max()
        .unwrap();
        assert!(largest_answer * 4 < BIND_BYTES, "{largest_answer}");
        assert_eq!(Frame::Bind { version: 1, ticket: &[1] }.encode().len(), BIND_BYTES);
        // A short BIND is no BIND.
        let mut short = Frame::Bind { version: 1, ticket: &[1] }.encode();
        short.truncate(200);
        assert!(Frame::decode(&short).is_err());
        assert_eq!(Frame::Ping(1).encode().len(), Frame::Pong(1).encode().len());
    }

    #[test]
    fn every_truncation_of_a_frame_is_refused_or_data() {
        let frames = [
            Frame::BindOk { peer: 5, rebind_key: [7; 32], keepalive_ms: 250 }.encode(),
            Frame::Rebind { session: 1, peer: 2, counter: 3, mac: [4; 16] }.encode(),
            Frame::Challenge { nonce: [1; 32], ranges: vec![ChallengeRange { module: 1, offset: 9, len: 9 }] }.encode(),
        ];
        for bytes in frames {
            for n in 0..bytes.len() {
                assert!(Frame::decode(&bytes[..n]).is_err(), "{n} of {bytes:?}");
            }
            let mut longer = bytes.clone();
            longer.push(0);
            assert!(Frame::decode(&longer).is_err());
        }
    }

    #[test]
    fn virtual_addresses_name_peers_only() {
        for p in [0u16, 1, 15, 4000] {
            assert_eq!(peer_of(peer_addr(p)), Some(p));
            assert!(is_virtual(peer_addr(p)));
        }
        assert_eq!(peer_of(HUB_MARKER), None);
        assert!(is_virtual(HUB_MARKER));
        assert_eq!(peer_of("127.0.0.1:1".parse().unwrap()), None);
        assert_eq!(peer_of("[fd50:6c6d::1]:2".parse().unwrap()), None);
        assert!(!is_virtual("[fd50:6c6e::1]:1".parse().unwrap()));
    }

    #[test]
    fn base64url_round_trips() {
        for n in 0..70usize {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + n) as u8).collect();
            let text = base64url(&data);
            assert!(text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'));
            assert_eq!(from_base64url(&text), Some(data));
        }
        assert_eq!(from_base64url("a"), None);
        assert_eq!(from_base64url("ab!c"), None);
    }

    #[test]
    fn the_identity_round_trips_and_refuses_garbage() {
        let id = identity();
        assert_eq!(HubIdentity::from_user_data(&id.to_user_data()), Some(id.clone()));
        let mut d = id.to_user_data();
        d[255] = 1;
        assert_eq!(HubIdentity::from_user_data(&d), None, "bytes after the identity");
        let mut d = id.to_user_data();
        d[0] = b'X';
        assert_eq!(HubIdentity::from_user_data(&d), None);
        let bad = HubIdentity { crew_tag: "TOOLONG".into(), ..identity() };
        assert_eq!(HubIdentity::from_user_data(&bad.to_user_data()), None);
        assert_eq!(HubIdentity::from_user_data(&[0; 256]), None);
    }

    fn bundle() -> Bundle {
        let key = session_netcode_key(&[5; 32], 77);
        let token = connect_token(&key, 3, &identity(), Duration::from_secs(unix_now()), 1800).unwrap();
        Bundle {
            role: HubRole::Member,
            lobby: LobbyType::Private,
            mods_allowed: true,
            hub: "127.0.0.1:27660".into(),
            session: 77,
            peer: 3,
            expires: unix_now() + 1800,
            name: "Möwe".into(),
            crew_tag: "PLM".into(),
            ticket: vec![1; 112],
            connect_token: token,
        }
    }

    #[test]
    fn the_bundle_round_trips_through_text() {
        let b = bundle();
        let text = b.to_text();
        assert!(text.len() < 4000, "{}", text.len());
        assert_eq!(Bundle::from_text(&text, unix_now()), Ok(b.clone()));
        assert!(Bundle::from_text(&text, b.expires).unwrap_err().contains("expired"));
        assert!(Bundle::from_text("bm90IGEgdGlja2V0", unix_now()).is_err());
        let other_seat = Bundle { peer: 4, ..b };
        assert!(Bundle::from_text(&other_seat.to_text(), unix_now()).unwrap_err().contains("another seat"));
    }

    #[test]
    fn every_truncation_of_a_bundle_is_refused() {
        let bytes = bundle().encode();
        for n in (0..bytes.len()).step_by(7) {
            assert!(Bundle::decode(&bytes[..n]).is_err(), "{n}");
        }
    }

    #[test]
    fn session_keys_differ_per_session_and_master() {
        let a = session_netcode_key(&[1; 32], 1);
        assert_ne!(a, session_netcode_key(&[1; 32], 2));
        assert_ne!(a, session_netcode_key(&[2; 32], 1));
        assert_eq!(a, session_netcode_key(&[1; 32], 1));
    }

    #[test]
    fn only_public_lobbies_count_globally() {
        for l in LobbyType::ALL {
            assert_eq!(l.counts_globally(), l == LobbyType::Public, "{l:?}");
            assert_eq!(LobbyType::from_code(l.code()), Some(l));
            assert_eq!(LobbyType::parse(l.name()), Some(l));
        }
        assert_eq!(LobbyType::from_code(0), None);
    }

    #[test]
    fn the_rebind_mac_binds_every_field() {
        let k = [3; 32];
        let m = rebind_mac(&k, 1, 2, 3);
        assert!(mac_eq(&m, &rebind_mac(&k, 1, 2, 3)));
        assert!(!mac_eq(&m, &rebind_mac(&k, 1, 2, 4)));
        assert!(!mac_eq(&m, &rebind_mac(&k, 1, 3, 3)));
        assert!(!mac_eq(&m, &rebind_mac(&[4; 32], 1, 2, 3)));
    }
}
