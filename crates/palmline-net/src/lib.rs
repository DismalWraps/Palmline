// SPDX-License-Identifier: GPL-3.0-or-later
//! `palmline-net`: the network layer of Palmline's multiplayer
//! (docs/multiplayer.md). Roadmap stage: phase 1 groundwork, transport only;
//! no game hooks.
//!
//! - [`session`]: a [`Host`] that players [`Client::join`] by address, a
//!   versioned handshake, relaying with owner authority, limits.
//! - [`discovery`]: finding hosts on the LAN (opt-in for the host).
//! - [`wire`]: the messages (player transform and animation, vehicle state,
//!   clock and weather) and their checked encoding.
//! - [`interp`]: send rates and interpolation buffers.
//!
//! Transport: renet's reliable and unreliable channels over netcode's UDP
//! connections (both "MIT OR Apache-2.0", taken under MIT). No code, file
//! or command ever comes from the network: every message is plain values,
//! range-checked before use. The title's own network stays loopback-only;
//! this crate uses Palmline's sockets and contacts nobody but the session.

pub mod discovery;
pub mod interp;
pub mod session;
pub mod wire;

pub use discovery::{Announce, DISCOVERY_PORT, Found, LanResponder, discover};
pub use interp::{SendClock, Snapshot, SnapshotBuffer};
pub use session::{Client, DEFAULT_PORT, Host, HostConfig, Identity, JoinConfig, NetError, SessionEvent};
pub use wire::{
    Anim, Character, Motion, PROTOCOL_VERSION, PlayerId, PlayerInfo, PlayerState, Reject, RejectReason, SessionRules, VehicleId,
    VehicleState, WorldState,
};
