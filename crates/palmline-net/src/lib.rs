// SPDX-License-Identifier: GPL-3.0-or-later
//! `palmline-net`: the network layer of Palmline's multiplayer
//! (docs/multiplayer.md). Roadmap stage: phase 1 groundwork, transport only;
//! no game hooks.
//!
//! - [`session`]: a [`Host`] that players [`Client::join`] by address, a
//!   versioned handshake, relaying with owner authority, vehicles changing
//!   hands through the host, limits.
//! - [`discovery`]: finding hosts on the LAN (opt-in for the host).
//! - [`wire`]: the messages (player transform and animation, vehicle state,
//!   clock and weather, shots, hits, vitals, deaths) and their checked
//!   encoding.
//! - [`interp`]: send rates and interpolation buffers.
//! - [`portmap`]: asking the host's own router for its UDP port (UPnP,
//!   opt-in for the host).
//! - [`hub`]: sessions run by a server, the hub: its frames, the launcher's
//!   bundle, the identity from the ticket, the game's end of the link. No
//!   player learns another player's address there.
//! - [`social`]: the game's end of Palmline Social's local channel to the
//!   launcher (a named pipe, a loopback port or a unix socket), for the
//!   in-game overlay; the game holds no account token.
//!
//! Transport: renet's reliable and unreliable channels over netcode's UDP
//! connections (both "MIT OR Apache-2.0", taken under MIT). No code, file
//! or command ever comes from the network: every message is plain values,
//! range-checked before use. The title's own network stays loopback-only;
//! this crate uses Palmline's sockets and contacts nobody but the session
//! (and, when the host asks for UPnP, the host's own router).

pub mod discovery;
pub mod hub;
pub mod interp;
pub mod portmap;
pub mod session;
pub mod social;
mod transport;
pub mod wire;

pub use discovery::{Announce, DISCOVERY_PORT, Found, LanResponder, discover};
pub use interp::{SendClock, Snapshot, SnapshotBuffer};
pub use hub::{Bundle, HubIdentity, HubRole, LinkStats, LobbyType};
pub use session::{
    Client, DEFAULT_PORT, Host, HostConfig, HubHostConfig, HubJoinConfig, Identity, Inspector, JoinConfig, NetError, SessionEvent, Verdict,
};
pub use wire::{
    Anim, BodyPart, Character, ClaimDenied, Hit, Motion, PROTOCOL_VERSION, PlayerId, PlayerInfo, PlayerState, Reject, RejectReason,
    SessionRules, Shot, VehicleId, VehicleState, WorldState,
};
