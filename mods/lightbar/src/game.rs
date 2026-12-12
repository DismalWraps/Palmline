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
pub const GET_PED_IN_VEHICLE_SEAT: Command = Command(0x8F49_AC99_44BF_22DD);
pub const GET_VEHICLE_CLASS: Command = Command(0xB9A1_D69F_41F0_839E);
pub const IS_LAW_ENFORCEMENT_VEHICLE: Command = Command(0x1A22_2320_871F_DED3);
pub const IS_VEHICLE_SIREN_ON: Command = Command(0x2BD8_340A_7E06_12F6);
pub const IS_VEHICLE_SIREN_AUDIO_ON: Command = Command(0xC320_47AE_EAF9_E21B);
pub const SET_VEHICLE_HAS_MUTED_SIRENS: Command = Command(0xA8F2_1F3C_1960_BF50);
pub const SET_VEHICLE_SPECIAL_LIGHTS: Command = Command(0x1B91_07B9_A2DD_FF65);
pub const SET_VEHICLE_SIREN: Command = Command(0xBF8D_B170_0AE9_3DC1);

pub fn as_bool(slot: u64) -> bool {
    slot & 0xFF != 0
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

/// The ped in a seat (-1 the driver's), or `None`.
pub fn in_seat(game: &Game<'_>, vehicle: Handle, seat: i32) -> Option<Handle> {
    let r = game.call::<2>(GET_PED_IN_VEHICLE_SEAT, &[vehicle[0], vehicle[1], seat as u32 as u64]).ok()?;
    (r != [0, 0]).then_some(r)
}

/// A command of one handle that answers a bool; `None` when the call failed.
pub fn ask(game: &Game<'_>, command: Command, h: Handle) -> Option<bool> {
    game.call::<1>(command, &[h[0], h[1]]).ok().map(|r| as_bool(r[0]))
}

/// A command of one handle and one bool.
pub fn tell(game: &Game<'_>, command: Command, h: Handle, on: bool) -> bool {
    game.call::<0>(command, &[h[0], h[1], on as u64]).is_ok()
}

/// A command of one handle that answers an int.
pub fn int_of(game: &Game<'_>, command: Command, h: Handle) -> Option<i32> {
    game.call::<1>(command, &[h[0], h[1]]).ok().map(|r| r[0] as u32 as i32)
}
