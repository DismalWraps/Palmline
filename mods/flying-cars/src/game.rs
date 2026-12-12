// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's script commands this mod calls, and how their slots are read and written.
//!
//! Every slot is 8 bytes: an integer, float or bool in its low bytes; a handle in two slots;
//! a vector in two (`x, y` in the first, `z` in the second). The hashes are build 1.0.2.1's,
//! in Palmline's verified table (`palmline_game::commands`); on another build the host has no
//! game API and every call says so.

use palmline_sdk::{Command, Game};

/// A game entity's 16-byte handle, as the commands take and give it.
pub type Handle = [u64; 2];

pub const PLAYER_PED_ID: Command = Command(0x6471_F11F_F69D_8A77);
pub const GET_VEHICLE_PED_IS_USING: Command = Command(0xE5D1_5782_9F6B_52FE);
pub const DOES_ENTITY_EXIST: Command = Command(0xD1F0_E988_2BD4_2914);
pub const GET_ENTITY_SPEED: Command = Command(0x5ACC_207E_0494_5AEF);
pub const GET_ENTITY_SPEED_VECTOR: Command = Command(0x95BE_623A_0D24_F67E);
pub const GET_ENTITY_FORWARD_VECTOR: Command = Command(0xA44F_6468_DBED_263F);
pub const GET_ENTITY_ROTATION: Command = Command(0x3CD3_4B70_1F63_5079);
pub const SET_ENTITY_ROTATION: Command = Command(0x0121_BBE1_6337_CEB2);
pub const SET_ENTITY_ANGULAR_VELOCITY: Command = Command(0x6C02_4422_F1CA_C1EA);
pub const SET_ENTITY_VELOCITY: Command = Command(0x9169_2E90_E366_4484);
pub const GET_ENTITY_HEIGHT_ABOVE_GROUND: Command = Command(0x5F70_9C16_F2C4_A451);
pub const IS_ENTITY_IN_AIR: Command = Command(0xB68D_FF49_7791_C813);
pub const IS_VEHICLE_ON_ALL_WHEELS: Command = Command(0xD69A_B11F_F2A2_EE6A);
pub const IS_VEHICLE_HANDBRAKE_ON: Command = Command(0x2BDA_CD95_9D42_23F0);
pub const GET_VEHICLE_ESTIMATED_MAX_SPEED: Command = Command(0x6EAD_60F4_01AD_0CBB);
pub const GET_CONTROL_NORMAL: Command = Command(0xACD8_4A9C_13C3_6472);

/// The game's name hash (Jenkins one-at-a-time over the lowercase name), as its input names take it.
pub fn joaat(name: &str) -> u32 {
    let mut h: u32 = 0;
    for b in name.bytes() {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

pub fn vec_slots(x: f32, y: f32, z: f32) -> [u64; 2] {
    [u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32), u64::from(z.to_bits())]
}

pub fn as_vec(r: [u64; 2]) -> [f32; 3] {
    [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)]
}

/// The local player's ped, or `None` while there is none (or no game API).
pub fn me(game: &Game<'_>) -> Option<Handle> {
    let r = game.call::<2>(PLAYER_PED_ID, &[]).ok()?;
    (r != [0, 0]).then_some(r)
}

/// The vehicle the ped is in or getting into, or `None`.
pub fn vehicle_of(game: &Game<'_>, ped: Handle) -> Option<Handle> {
    let r = game.call::<2>(GET_VEHICLE_PED_IS_USING, &[ped[0], ped[1], 0]).ok()?;
    (r != [0, 0]).then_some(r)
}

/// A command of one handle that answers a bool.
pub fn ask(game: &Game<'_>, command: Command, h: Handle) -> Option<bool> {
    game.call::<1>(command, &[h[0], h[1]]).ok().map(|r| r[0] & 0xFF != 0)
}

/// A command of one handle that answers a float.
pub fn float_of(game: &Game<'_>, command: Command, h: Handle) -> Option<f32> {
    game.call::<1>(command, &[h[0], h[1]]).ok().map(|r| f32::from_bits(r[0] as u32)).filter(|v| v.is_finite())
}

/// A command that answers a vector.
pub fn vec_of(game: &Game<'_>, command: Command, args: &[u64]) -> Option<[f32; 3]> {
    game.call::<2>(command, args).ok().map(as_vec).filter(|v| v.iter().all(|c| c.is_finite()))
}

/// An input's value (-1..1 for an axis, 0..1 for a trigger) for the player's controls.
pub fn control(game: &Game<'_>, input: u64) -> f32 {
    let v = game.call::<1>(GET_CONTROL_NORMAL, &[0, input]).ok().map_or(0.0, |r| f32::from_bits(r[0] as u32));
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}
