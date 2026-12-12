// SPDX-License-Identifier: GPL-3.0-or-later
//! `lightbar`: emergency lights and siren in stages, on the game's own siren button.
//!
//! Driving an emergency vehicle, each press of the game's siren button moves on:
//! lights only (siren silent), then lights and siren, then both off. The game's own button
//! does the switching (keyboard or pad alike); this mod only mutes and unmutes the siren around
//! it, from the in-game tick:
//!
//! - while the lights are off the car is muted ahead of time, so the game's next "on" is lights
//!   only, with no blip of siren first;
//! - at the second press the game switches the lights off; the mod unmutes and puts them straight
//!   back on (the same switch the press uses), now with the siren;
//! - the third press's "off" is left alone, and the car is muted again.
//!
//! The action `cycle` (a hotkey slot in F1) steps through the same stages without the game's
//! button. Off by default: F1 > Mod settings > "Lights and siren in stages".
//!
//! Ported from lightbar by keiranross (GPL-3.0, <https://github.com/keiranross/lightbar>), a
//! Luau script for VISE; the stick-blip part (which needs pad commands not in the verified table
//! yet) is left out. See NOTICE.md.

mod game;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use game::{
    Handle, IS_LAW_ENFORCEMENT_VEHICLE, IS_VEHICLE_SIREN_AUDIO_ON, IS_VEHICLE_SIREN_ON, SET_VEHICLE_HAS_MUTED_SIRENS, SET_VEHICLE_SIREN,
    SET_VEHICLE_SPECIAL_LIGHTS, ask, in_seat, int_of, me, tell, vehicle_of,
};
use palmline_sdk::{Game, Host};

/// `GET_VEHICLE_CLASS` of police cars, ambulances and fire trucks.
const EMERGENCY_CLASS: i32 = 18;
const DRIVER_SEAT: i32 = -1;
/// Ticks to wait for the lights to come back on after the second press.
const RESTORE_TICKS: u32 = 3;
/// How often lights only checks that the siren is still silent.
const AUDIO_CHECK_TICKS: u64 = 30;
/// How often the settings are read again (a change in F1 is taken within a second).
const SETTINGS_TICKS: u64 = 60;

const NAMES: [&str; 3] = ["off", "lights only", "lights and siren"];

#[derive(Default)]
struct State {
    enabled: bool,
    police_only: bool,
    /// The emergency vehicle being driven.
    car: Option<Handle>,
    stage: usize,
    restoring: u32,
    ticks: u64,
    emergency: HashMap<Handle, bool>,
}

fn setting_on(host: &Host, key: &str) -> bool {
    matches!(host.setting(key), Ok(Some(v)) if v.trim().eq_ignore_ascii_case("true"))
}

impl State {
    fn read_settings(&mut self, host: &Host) {
        self.enabled = setting_on(host, "enabled");
        let police_only = setting_on(host, "police_only");
        if police_only != self.police_only {
            self.emergency.clear();
        }
        self.police_only = police_only;
    }

    fn is_emergency(&mut self, game: &Game<'_>, h: Handle) -> bool {
        if let Some(&yes) = self.emergency.get(&h) {
            return yes;
        }
        let mut yes = ask(game, IS_LAW_ENFORCEMENT_VEHICLE, h) == Some(true);
        if !yes && !self.police_only {
            yes = int_of(game, game::GET_VEHICLE_CLASS, h) == Some(EMERGENCY_CLASS);
        }
        self.emergency.insert(h, yes);
        yes
    }

    /// The emergency vehicle the player drives, or `None`.
    fn driven(&mut self, game: &Game<'_>) -> Option<Handle> {
        let ped = me(game)?;
        let v = vehicle_of(game, ped)?;
        if in_seat(game, v, DRIVER_SEAT)? != ped {
            return None;
        }
        self.is_emergency(game, v).then_some(v)
    }

    fn set_stage(&mut self, game: &Game<'_>, stage: usize, why: &str) {
        self.stage = stage;
        game.info(&format!("lightbar: {} ({why})", NAMES[stage]));
    }

    fn get_in(&mut self, game: &Game<'_>, h: Handle) {
        self.car = Some(h);
        self.restoring = 0;
        if ask(game, IS_VEHICLE_SIREN_ON, h) == Some(true) {
            self.stage = if ask(game, IS_VEHICLE_SIREN_AUDIO_ON, h) == Some(true) { 2 } else { 1 };
        } else {
            self.stage = 0;
            tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true); // the next press is lights only
        }
        game.info(&format!("lightbar: driving an emergency vehicle, {}", NAMES[self.stage]));
    }

    /// Out of the car (or the mod switched off): lights off gives the car its siren back for
    /// whoever drives it next; lights only stays muted, as it was left.
    fn get_out(&mut self, game: &Game<'_>, h: Handle) {
        if self.stage == 0 {
            tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, false);
        }
        self.car = None;
        self.restoring = 0;
        self.emergency.clear();
    }

    fn tick(&mut self, game: &Game<'_>) {
        self.ticks += 1;
        if self.ticks % SETTINGS_TICKS == 1 {
            self.read_settings(&game.host());
        }
        if !self.enabled {
            if let Some(h) = self.car {
                self.stage = 0;
                self.get_out(game, h);
            }
            return;
        }
        let now = self.driven(game);
        if let Some(h) = self.car
            && now != Some(h)
        {
            self.get_out(game, h);
        }
        let Some(h) = self.car else {
            if let Some(v) = now {
                self.get_in(game, v);
            }
            return;
        };
        let Some(on) = ask(game, IS_VEHICLE_SIREN_ON, h) else { return };
        if self.restoring > 0 {
            if on {
                self.restoring = 0;
            } else {
                self.restoring -= 1;
                if self.restoring == 0 {
                    tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true);
                    self.set_stage(game, 0, "the lights did not come back on");
                }
            }
            return;
        }
        match self.stage {
            0 if on => {
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true);
                self.set_stage(game, 1, "first press");
            }
            1 if !on => {
                // The game switched the lights off: sound first, then the lights back on with it.
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, false);
                tell(game, SET_VEHICLE_SPECIAL_LIGHTS, h, true);
                self.restoring = RESTORE_TICKS;
                self.set_stage(game, 2, "second press");
            }
            1 if self.ticks.is_multiple_of(AUDIO_CHECK_TICKS) && ask(game, IS_VEHICLE_SIREN_AUDIO_ON, h) == Some(true) => {
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true);
            }
            2 if !on => {
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true);
                self.set_stage(game, 0, "third press");
            }
            _ => {}
        }
    }

    /// The hotkey: the next stage without the game's button.
    fn cycle(&mut self, game: &Game<'_>) {
        if !self.enabled {
            game.info("lightbar: off in F1 > Mod settings; the hotkey does nothing");
            return;
        }
        let Some(h) = self.car.or_else(|| self.driven(game)) else {
            game.info("lightbar: not driving an emergency vehicle");
            return;
        };
        self.car = Some(h);
        self.restoring = 0;
        match self.stage {
            0 => {
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true);
                tell(game, SET_VEHICLE_SIREN, h, true);
                self.set_stage(game, 1, "hotkey");
            }
            1 => {
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, false);
                self.set_stage(game, 2, "hotkey");
            }
            _ => {
                tell(game, SET_VEHICLE_SIREN, h, false);
                tell(game, SET_VEHICLE_HAS_MUTED_SIRENS, h, true);
                self.set_stage(game, 0, "hotkey");
            }
        }
    }
}

palmline_sdk::register!(id = "lightbar", |m| {
    let state = Rc::new(RefCell::new(State::default()));
    state.borrow_mut().read_settings(&m.host());
    let s = state.clone();
    m.action("cycle", "Lights and siren: next stage", move |game| s.borrow_mut().cycle(game))?;
    let s = state.clone();
    m.on_tick(move |game, _| s.borrow_mut().tick(game))?;
    m.host().info(&format!("lightbar {}: {}", env!("CARGO_PKG_VERSION"), if state.borrow().enabled { "on" } else { "off (F1 > Mod settings)" }));
    Ok(())
});

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use palmline_sdk::mock::MockHost;

    use crate::game;

    const ME: [u64; 2] = [7, 1];
    const CAR: [u64; 2] = [9, 3];

    /// A host where the player drives a police car whose lights the test switches.
    fn driving(lights: Rc<Cell<bool>>, muted: Rc<Cell<bool>>) -> MockHost {
        let mut host = MockHost::new();
        host.set_setting("enabled", "true");
        host.on_command(game::PLAYER_PED_ID.0, |_| ME.to_vec());
        host.on_command(game::GET_VEHICLE_PED_IS_USING.0, |_| CAR.to_vec());
        host.on_command(game::GET_PED_IN_VEHICLE_SEAT.0, |_| ME.to_vec());
        host.on_command(game::IS_LAW_ENFORCEMENT_VEHICLE.0, |_| vec![1]);
        let l = lights.clone();
        host.on_command(game::IS_VEHICLE_SIREN_ON.0, move |_| vec![l.get() as u64]);
        let m = muted.clone();
        host.on_command(game::IS_VEHICLE_SIREN_AUDIO_ON.0, move |_| vec![(lights.get() && !m.get()) as u64]);
        host.on_command(game::SET_VEHICLE_HAS_MUTED_SIRENS.0, move |a| {
            muted.set(a[2] != 0);
            vec![]
        });
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        host
    }

    #[test]
    fn the_actions_are_the_manifests() {
        let host = driving(Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let manifest = include_str!("../mod.toml");
        for (id, label) in host.actions() {
            assert!(manifest.contains(&format!("{id} = \"{label}\"")), "{id} = {label} is not in mod.toml");
        }
    }

    #[test]
    fn presses_go_lights_only_then_siren_then_off() {
        let lights = Rc::new(Cell::new(false));
        let muted = Rc::new(Cell::new(false));
        let mut host = driving(lights.clone(), muted.clone());
        host.tick(1.0 / 30.0);
        assert!(muted.get(), "muted ahead of the first press");
        lights.set(true); // first press
        host.tick(1.0 / 30.0);
        assert!(muted.get() && host.log_text().contains("lights only (first press)"), "{}", host.log_text());
        lights.set(false); // second press: the game switches them off
        host.tick(1.0 / 30.0);
        assert!(!muted.get() && host.log_text().contains("lights and siren (second press)"), "{}", host.log_text());
        lights.set(true); // the lights came back on
        host.tick(1.0 / 30.0);
        lights.set(false); // third press
        host.tick(1.0 / 30.0);
        assert!(muted.get() && host.log_text().contains("off (third press)"), "{}", host.log_text());
    }

    #[test]
    fn off_by_default_it_touches_nothing() {
        let mut host = MockHost::new();
        let calls = Rc::new(Cell::new(0));
        let c = calls.clone();
        host.on_command(game::PLAYER_PED_ID.0, move |_| {
            c.set(c.get() + 1);
            ME.to_vec()
        });
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        host.ticks(120, 1.0 / 30.0);
        assert_eq!(calls.get(), 0);
        assert!(host.faults().is_empty());
    }
}
