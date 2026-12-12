// SPDX-License-Identifier: GPL-3.0-or-later
//! `flying-cars`: the old flying-cars cheat. At speed, pull the nose up and the car takes off; in
//! the air it flies where its nose points, and it lands when all four wheels are down again.
//!
//! Controls in the air: steer as on the road (A/D or the stick), nose up with the stick back or
//! the Down arrow / Num 5, nose down with Up / Num 8, throttle and brake as on the road (W/S or the
//! triggers); the handbrake brakes hard. Off by default: F1 > Mod settings > "Flying cars", or the
//! action `toggle` on a hotkey slot.
//!
//! Ported from FlyingCars by iMex6K (MIT, <https://github.com/iMex6K>), a Luau
//! script for VISE: its flight model, numbers and take-off/landing rules. Its phone contact, music
//! and screen effect are left out. See NOTICE.md.

mod game;

use std::cell::RefCell;
use std::f32::consts::PI;
use std::rc::Rc;

use game::*;
use palmline_sdk::{Game, Host};

// The numbers of the original's settings.
const TAKEOFF_SPEED: f32 = 16.0; // m/s: from here on, nose up lifts the car off
const HOVER_SPEED: f32 = 22.0; // m/s: at this speed lift just carries the car
const MAX_LIFT_G: f32 = 1.6;
const AOA_LIFT: f32 = 2.0;
const ACCEL: f32 = 11.0; // m/s^2 at full throttle
const BRAKE: f32 = 16.0;
const AIR_TOP_SPEED: f32 = 1.15; // top speed in the air = the road top speed times this
const FALLBACK_DRAG: f32 = 0.008;
const GRIP: f32 = 1.1;
const WEATHERVANE: f32 = 1.2;
const PITCH_RATE: f32 = 1.1;
const PITCH_SMOOTH: f32 = 3.0;
const MAX_PITCH: f32 = 1.1;
const YAW_RATE: f32 = 1.4;
const BANK_ANGLE: f32 = 0.5;
const LAND_DELAY: f32 = 0.6;
const GRAVITY: f32 = 9.81;
/// Rotation order of the rotation commands (radians in this game).
const ROT_ORDER: u64 = 2;

const VK_A: u32 = 0x41;
const VK_D: u32 = 0x44;
const VK_S: u32 = 0x53;
const VK_W: u32 = 0x57;
const VK_UP: u32 = 0x26;
const VK_DOWN: u32 = 0x28;
const VK_NUM5: u32 = 0x65;
const VK_NUM8: u32 = 0x68;

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    v.max(lo).min(hi)
}

fn wrap_pi(a: f32) -> f32 {
    let mut a = a;
    while a > PI {
        a -= 2.0 * PI;
    }
    while a < -PI {
        a += 2.0 * PI;
    }
    a
}

/// Whichever of two inputs is pushed further.
fn stronger(a: f32, b: f32) -> f32 {
    if a.abs() >= b.abs() { a } else { b }
}

fn setting_on(host: &Host, key: &str) -> bool {
    matches!(host.setting(key), Ok(Some(v)) if v.trim().eq_ignore_ascii_case("true"))
}

#[derive(Default)]
struct State {
    enabled: bool,
    invert_pitch: bool,
    since_settings: f32,
    read_once: bool,
    flying: bool,
    pitch_vel: f32,
    land_timer: f32,
    air_drag: f32,
    inputs: Option<Inputs>,
}

/// The player's input in the air.
#[derive(Clone, Copy)]
struct Stick {
    steer: f32,
    nose_up: f32,
    throttle: f32,
    brake: f32,
}

#[derive(Clone, Copy)]
struct Inputs {
    accelerate: u64,
    brake: u64,
    steer: u64,
    pitch: u64,
}

impl State {
    fn read_settings(&mut self, host: &Host) {
        self.enabled = setting_on(host, "enabled");
        self.invert_pitch = setting_on(host, "invert_pitch");
    }

    fn inputs(&mut self) -> Inputs {
        *self.inputs.get_or_insert_with(|| Inputs {
            accelerate: u64::from(joaat("INPUT_VEH_ACCELERATE")),
            brake: u64::from(joaat("INPUT_VEH_BRAKE")),
            steer: u64::from(joaat("INPUT_VEH_MOVE_LR")),
            pitch: u64::from(joaat("INPUT_VEH_MOVE_UD")),
        })
    }

    /// Steer, nose up, throttle, brake, each in -1..1 or 0..1.
    fn read_input(&mut self, game: &Game<'_>, veh: Handle) -> Stick {
        let i = self.inputs();
        let key = |vk| if game.key_down(vk).unwrap_or(false) { 1.0 } else { 0.0 };
        let steer = clamp(stronger(key(VK_D) - key(VK_A), control(game, i.steer)), -1.0, 1.0);
        let keys_up = key(VK_NUM5).max(key(VK_DOWN)) - key(VK_NUM8).max(key(VK_UP));
        let mut stick_up = control(game, i.pitch);
        if self.invert_pitch {
            stick_up = -stick_up;
        }
        let nose_up = stronger(keys_up, stick_up);
        let mut throttle = key(VK_W).max(control(game, i.accelerate));
        let mut brake = key(VK_S).max(control(game, i.brake));
        if ask(game, IS_VEHICLE_HANDBRAKE_ON, veh) == Some(true) {
            throttle = 0.0;
            brake = 1.0;
        }
        Stick { steer, nose_up, throttle, brake }
    }

    fn prepare_flight(&mut self, game: &Game<'_>, veh: Handle) {
        self.air_drag = match float_of(game, GET_VEHICLE_ESTIMATED_MAX_SPEED, veh) {
            Some(vmax) if vmax > 10.0 && vmax < 200.0 => {
                let top = vmax * AIR_TOP_SPEED;
                ACCEL / (top * top)
            }
            _ => FALLBACK_DRAG,
        };
    }

    fn fly(&mut self, game: &Game<'_>, veh: Handle, dt: f32, input: Stick) {
        let Stick { steer, nose_up, throttle, brake } = input;
        let Some(f) = vec_of(game, GET_ENTITY_FORWARD_VECTOR, &[veh[0], veh[1]]) else { return };
        let mut pitch = clamp(f[2], -1.0, 1.0).asin();
        let mut yaw = (-f[0]).atan2(f[1]);
        let mut roll = vec_of(game, GET_ENTITY_ROTATION, &[veh[0], veh[1], ROT_ORDER]).map_or(0.0, |r| r[1]);
        let Some([mut vx, mut vy, mut vz]) = vec_of(game, GET_ENTITY_SPEED_VECTOR, &[veh[0], veh[1], 0]) else { return };

        let speed = (vx * vx + vy * vy + vz * vz).sqrt();
        let path_pitch = if speed > 1.0 { clamp(vz / speed, -1.0, 1.0).asin() } else { pitch };

        // Pitch with inertia; the nose drifts towards the flight path, so a slow car noses down.
        self.pitch_vel += (nose_up * PITCH_RATE - self.pitch_vel) * (PITCH_SMOOTH * dt).min(1.0);
        pitch += self.pitch_vel * dt;
        let weathervane = WEATHERVANE * (1.0 - 0.75 * nose_up.abs());
        pitch += (path_pitch - pitch) * (weathervane * dt).min(1.0);
        pitch = clamp(pitch, -MAX_PITCH, MAX_PITCH);

        // Turning and banking; slow cars turn a little less.
        let (mut fx, mut fy, mut fz) = (-yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin());
        let forward_speed = vx * fx + vy * fy + vz * fz;
        let authority = clamp(forward_speed / HOVER_SPEED, 0.6, 1.0);
        yaw = wrap_pi(yaw - steer * YAW_RATE * authority * dt);
        roll += (steer * BANK_ANGLE - roll) * (3.0 * dt).min(1.0);

        let rot = vec_slots(pitch, roll, yaw);
        let _ = game.call::<0>(SET_ENTITY_ROTATION, &[veh[0], veh[1], rot[0], rot[1], ROT_ORDER, 0]);
        let still = vec_slots(0.0, 0.0, 0.0);
        let _ = game.call::<0>(SET_ENTITY_ANGULAR_VELOCITY, &[veh[0], veh[1], still[0], still[1]]);

        (fx, fy, fz) = (-yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin());
        // The flight direction turns towards the nose gradually: momentum and sliding stay.
        let g = (GRIP * dt).min(1.0);
        vx += (fx * speed - vx) * g;
        vy += (fy * speed - vy) * g;
        vz += (fz * speed - vz) * g;
        // Thrust and brake along the nose.
        let thrust = throttle * ACCEL - brake * BRAKE * if forward_speed > 0.0 { 1.0 } else { 0.0 };
        vx += fx * thrust * dt;
        vy += fy * thrust * dt;
        vz += fz * thrust * dt;
        // Lift grows with speed squared and with the angle between nose and flight path.
        let k = GRAVITY / (HOVER_SPEED * HOVER_SPEED);
        let angle_of_attack = clamp(pitch - path_pitch, -0.5, 0.5);
        let lift = forward_speed.max(0.0).powi(2) * k * clamp(1.0 + AOA_LIFT * angle_of_attack, 0.0, 2.0);
        vz += lift.min(MAX_LIFT_G * GRAVITY) * roll.cos() * dt;
        // Air drag.
        let d = 1.0 - (self.air_drag * speed * dt).min(0.5);
        let v = vec_slots(vx * d, vy * d, vz * d);
        let _ = game.call::<0>(SET_ENTITY_VELOCITY, &[veh[0], veh[1], v[0], v[1]]);
    }

    fn tick(&mut self, game: &Game<'_>, dt: f32) {
        let dt = clamp(if dt.is_finite() && dt > 0.0 { dt } else { 1.0 / 60.0 }, 0.001, 0.1);
        self.since_settings += dt;
        if self.since_settings >= 1.0 || !self.read_once {
            self.read_once = true;
            self.since_settings = 0.0;
            self.read_settings(&game.host());
        }
        let veh = if self.enabled { me(game).and_then(|p| vehicle_of(game, p)) } else { None };
        let Some(veh) = veh.filter(|&v| ask(game, DOES_ENTITY_EXIST, v) == Some(true)) else {
            self.flying = false;
            return;
        };
        let speed = float_of(game, GET_ENTITY_SPEED, veh).unwrap_or(0.0);
        let input = self.read_input(game, veh);
        let nose_up = input.nose_up;
        if !self.flying {
            let takeoff = speed >= TAKEOFF_SPEED && nose_up > 0.3;
            let airborne = ask(game, IS_ENTITY_IN_AIR, veh) == Some(true)
                || float_of(game, GET_ENTITY_HEIGHT_ABOVE_GROUND, veh).is_some_and(|h| h > 2.5);
            if !takeoff && !airborne {
                return; // normal driving: the game is in charge
            }
            self.flying = true;
            self.prepare_flight(game, veh);
            self.pitch_vel = 0.0;
            self.land_timer = 0.0;
        }
        // Landing: all four wheels down and no nose-up input for a moment.
        if ask(game, IS_VEHICLE_ON_ALL_WHEELS, veh) == Some(true) && nose_up <= 0.1 {
            self.land_timer += dt;
            if self.land_timer >= LAND_DELAY {
                self.flying = false;
                return;
            }
        } else {
            self.land_timer = 0.0;
        }
        self.fly(game, veh, dt, input);
    }

    fn toggle(&mut self, game: &Game<'_>) {
        self.read_settings(&game.host());
        let on = !self.enabled;
        let host = game.host();
        if let Err(e) = host.set_setting("enabled", if on { "true" } else { "false" }) {
            game.warn(&format!("flying-cars: the setting was not saved: {e}"));
        }
        self.enabled = on;
        self.flying = false;
        game.info(if on { "flying-cars: on" } else { "flying-cars: off" });
    }
}

palmline_sdk::register!(id = "flying-cars", |m| {
    let state = Rc::new(RefCell::new(State::default()));
    let s = state.clone();
    m.action("toggle", "Flying cars on/off", move |game| s.borrow_mut().toggle(game))?;
    let s = state.clone();
    m.on_tick(move |game, info| s.borrow_mut().tick(game, info.dt))?;
    m.host().info(&format!("flying-cars {}", env!("CARGO_PKG_VERSION")));
    Ok(())
});

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use palmline_sdk::mock::MockHost;

    use crate::game::{self, joaat, vec_slots};

    #[test]
    fn joaat_matches_the_games_input_names() {
        // lightbar's constant for the same input, read in the game.
        assert_eq!(joaat("INPUT_VEH_MOVE_UD"), 0x8A81_C00C);
        assert_eq!(joaat("input_veh_move_ud"), joaat("INPUT_VEH_MOVE_UD"));
    }

    #[test]
    fn a_vector_is_x_and_y_in_one_slot_and_z_in_the_next() {
        let s = vec_slots(1.0, -2.0, 3.5);
        assert_eq!(s[0] as u32, 1.0f32.to_bits());
        assert_eq!((s[0] >> 32) as u32, (-2.0f32).to_bits());
        assert_eq!(s[1], u64::from(3.5f32.to_bits()));
        assert_eq!(game::as_vec([s[0], s[1]]), [1.0, -2.0, 3.5]);
    }

    #[test]
    fn the_actions_are_the_manifests() {
        let mut host = MockHost::new();
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        let manifest = include_str!("../mod.toml");
        for (id, label) in host.actions() {
            assert!(manifest.contains(&format!("{id} = \"{label}\"")), "{id} = {label} is not in mod.toml");
        }
    }

    #[test]
    fn off_it_never_touches_a_car_and_the_hotkey_switches_it_on() {
        let mut host = MockHost::new();
        let calls = Rc::new(Cell::new(0));
        let c = calls.clone();
        host.on_command(game::PLAYER_PED_ID.0, move |_| {
            c.set(c.get() + 1);
            vec![7, 1]
        });
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        host.ticks(90, 1.0 / 30.0);
        assert_eq!(calls.get(), 0);
        host.run_action("toggle").unwrap();
        assert_eq!(host.setting("enabled").as_deref(), Some("true"));
        host.ticks(3, 1.0 / 30.0);
        assert!(calls.get() > 0);
        assert!(host.faults().is_empty());
    }
}
