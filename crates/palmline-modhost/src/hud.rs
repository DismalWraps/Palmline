// SPDX-License-Identifier: GPL-3.0-or-later
//! Why the game's HUD is away now (mod ABI 1.3 `hud_hidden`, `PLM_HUD_*`).
//!
//! From the script commands the image proves (the host calls only those it
//! has a handler for), read once per in-game frame and kept for the frame:
//!
//! - `IS_CINEMATIC_CAM_RENDERING` ([`CINEMATIC`]): `PLM_HUD_CINEMATIC`.
//! - `IS_GAMEPLAY_CAM_RENDERING` ([`GAMEPLAY_CAMERA`]) false: a cut scene or
//!   a scripted camera, `PLM_HUD_CAMERA`.
//! - `IS_SCREEN_FADED_OUT` and `IS_SCREEN_FADING_OUT`: `PLM_HUD_FADED`.
//! - `IS_PLAYER_SWITCH_IN_PROGRESS`: `PLM_HUD_SWITCH`.
//! - `GET_IS_LOADING_SCREEN_ACTIVE`: `PLM_HUD_LOADING`.
//! - `GET_GAME_TIMER` ([`GAME_TIMER`]): the game's clock. The game's pause
//!   menu and its map stop it while the game goes on ticking; standing for
//!   [`STILL_TICKS`] ticks in a row is `PLM_HUD_PAUSED` ([`Paused`]). (Where
//!   the game does not tick at all, the overlay takes the mods' shapes away
//!   by itself.)
//!
//! Each handler is the catalog's, proven by the image's own registration of
//! the hash; the reading of what it answers is the native database's.
//! Palmline's own menus (`PLM_HUD_MENU`) come from the caller
//! (`Config::menu_open`).

use palmline_mod_abi as abi;

/// `bool IS_CINEMATIC_CAM_RENDERING()`.
pub const CINEMATIC: u64 = 0xCE55_2407_4083_87F8;
/// `bool IS_GAMEPLAY_CAM_RENDERING()`.
pub const GAMEPLAY_CAMERA: u64 = 0xB7CB_1BED_799F_158E;
/// `bool IS_SCREEN_FADED_OUT()`.
pub const FADED_OUT: u64 = 0x20D0_07B8_0AB8_D37F;
/// `bool IS_SCREEN_FADING_OUT()`.
pub const FADING_OUT: u64 = 0x1847_72FF_FD0C_6410;
/// `bool IS_PLAYER_SWITCH_IN_PROGRESS()`.
pub const SWITCH: u64 = 0xAD68_86E2_12DF_34E0;
/// `bool GET_IS_LOADING_SCREEN_ACTIVE()`.
pub const LOADING: u64 = 0x6F9A_64F3_8E2B_40A7;
/// `int GET_GAME_TIMER()`: the game's clock in milliseconds.
pub const GAME_TIMER: u64 = 0x582C_0998_B098_1713;

/// Ticks in a row with the game's clock standing that make it a pause.
pub const STILL_TICKS: u32 = 2;

/// The `PLM_HUD_*` bits the commands give. `ask(hash)` is the command's
/// first result, `None` when the host has no handler for it (or the call
/// failed): such a command says nothing.
pub fn bits(ask: &mut dyn FnMut(u64) -> Option<u64>) -> u32 {
    let mut out = 0;
    let mut yes = |hash: u64| ask(hash).map(|v| v & 0xFF != 0);
    if yes(CINEMATIC) == Some(true) {
        out |= abi::PLM_HUD_CINEMATIC;
    }
    if yes(GAMEPLAY_CAMERA) == Some(false) {
        out |= abi::PLM_HUD_CAMERA;
    }
    if yes(FADED_OUT) == Some(true) || yes(FADING_OUT) == Some(true) {
        out |= abi::PLM_HUD_FADED;
    }
    if yes(SWITCH) == Some(true) {
        out |= abi::PLM_HUD_SWITCH;
    }
    if yes(LOADING) == Some(true) {
        out |= abi::PLM_HUD_LOADING;
    }
    out
}

/// Whether the game's clock stands while the game ticks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Paused {
    last: Option<(u64, u32)>,
    still: u32,
}

impl Paused {
    /// The clock `timer` read at the host's frame `frame`: whether the game
    /// is paused. Only frames one after the other count.
    pub fn saw(&mut self, frame: u64, timer: Option<u32>) -> bool {
        let Some(timer) = timer else {
            *self = Paused::default();
            return false;
        };
        match self.last {
            Some((f, t)) if f + 1 == frame && t == timer => self.still = self.still.saturating_add(1),
            Some((f, _)) if f == frame => {}
            _ => self.still = 0,
        }
        self.last = Some((frame, timer));
        self.still >= STILL_TICKS
    }
}

/// What a frame gave, kept for the rest of it.
#[derive(Debug, Default)]
pub struct Cache {
    frame: u64,
    bits: u32,
    paused: Paused,
}

impl Cache {
    /// The commands' bits for `frame`, asked once per frame.
    pub fn at(&mut self, frame: u64, ask: &mut dyn FnMut(u64) -> Option<u64>) -> u32 {
        if self.frame != frame || frame == 0 {
            let mut bits = bits(ask);
            if self.paused.saw(frame, ask(GAME_TIMER).map(|v| v as u32)) {
                bits |= abi::PLM_HUD_PAUSED;
            }
            self.frame = frame;
            self.bits = bits;
        }
        self.bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_command_gives_its_bit_and_a_missing_one_none() {
        assert_eq!(bits(&mut |_| None), 0, "no handlers: nothing hidden");
        assert_eq!(bits(&mut |h| Some(u64::from(h == GAMEPLAY_CAMERA))), 0, "the gameplay camera renders");
        assert_eq!(bits(&mut |_| Some(0)), abi::PLM_HUD_CAMERA, "the gameplay camera does not render");
        let all = bits(&mut |_| Some(1)) | abi::PLM_HUD_CAMERA;
        assert_eq!(all & abi::PLM_HUD_CINEMATIC, abi::PLM_HUD_CINEMATIC);
        assert_eq!(bits(&mut |h| Some(u64::from(h == GAMEPLAY_CAMERA || h == FADING_OUT))), abi::PLM_HUD_FADED);
        assert_eq!(bits(&mut |h| Some(u64::from(h == GAMEPLAY_CAMERA || h == SWITCH))), abi::PLM_HUD_SWITCH);
        assert_eq!(bits(&mut |h| Some(u64::from(h == GAMEPLAY_CAMERA || h == LOADING))), abi::PLM_HUD_LOADING);
        // Only the low byte is the answer, as the title writes a bool into the slot.
        assert_eq!(bits(&mut |h| Some(if h == GAMEPLAY_CAMERA { 1 } else { 0x100 })), 0);
    }

    #[test]
    fn a_clock_that_stands_while_the_game_ticks_is_a_pause() {
        let mut p = Paused::default();
        assert!(!p.saw(1, Some(1000)));
        assert!(!p.saw(2, Some(1016)), "the clock runs");
        assert!(!p.saw(3, Some(1016)), "one tick standing is a hitch");
        assert!(p.saw(4, Some(1016)), "two in a row: paused");
        assert!(p.saw(5, Some(1016)));
        assert!(!p.saw(6, Some(1033)), "running again");
        // A gap in the frames (the clock not asked in between) starts over.
        assert!(!p.saw(9, Some(1033)));
        assert!(!p.saw(10, Some(1033)));
        assert!(!p.saw(11, None), "no clock: no pause");
        assert!(!p.saw(12, Some(1033)));
    }

    #[test]
    fn a_frame_asks_the_commands_once() {
        let mut cache = Cache::default();
        let asked = std::cell::Cell::new(0);
        let mut ask = |h: u64| {
            asked.set(asked.get() + 1);
            Some(if h == GAME_TIMER { 500 } else { u64::from(h == GAMEPLAY_CAMERA) })
        };
        assert_eq!(cache.at(1, &mut ask), 0);
        assert_eq!(cache.at(1, &mut ask), 0);
        assert_eq!(asked.get(), 7, "six commands and the clock");
        cache.at(2, &mut ask);
        assert_eq!(cache.at(3, &mut ask), abi::PLM_HUD_PAUSED, "the clock stood for two ticks");
    }
}
