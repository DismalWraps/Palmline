// Palmline, based on worldsmith by worldsmithh (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

//! Aim action: a shot at someone or something does the picked action to it. Runs on the script thread.
//! Story characters and other mission entities are left alone.

use crate::lang::tr;
use crate::scriptthread::{PLAYER_PED_ID, native, v3};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub const ACTIONS: [&str; 5] = ["Off", "Delete", "Launch", "Freeze", "Blow up"];
pub const DELETE: usize = 1;
pub const LAUNCH: usize = 2;
pub const FREEZE: usize = 3;
pub const BLOW_UP: usize = 4;
pub static ACTION: AtomicUsize = AtomicUsize::new(0);
/// Launch: straight up, m/s.
const LAUNCH_UP: f32 = 30.0;
const EXPLOSION_TYPE: u64 = 55;
const EXPLOSION_SCALE: f32 = 1.0;

const GET_PLAYER_INDEX: u64 = 0x26A8_372B_B81C_7A4F;
const GET_ENTITY_PLAYER_IS_FREE_AIMING_AT: u64 = 0xF47C_F152_597E_83EE;
const GET_PLAYER_TARGET_ENTITY: u64 = 0x6637_598F_5199_C222;
const IS_PED_SHOOTING: u64 = 0x32F8_0E5E_CB9E_97D7;
const IS_ENTITY_A_PED: u64 = 0xD225_B15A_307E_896E;
const IS_ENTITY_A_MISSION_ENTITY: u64 = 0xB24B_442E_EC7E_6F09;
const DOES_ENTITY_EXIST: u64 = 0xD1F0_E988_2BD4_2914;
const SET_ENTITY_AS_MISSION_ENTITY: u64 = 0xF7D1_A791_23E6_3D77;
const DELETE_PED: u64 = 0x066C_9A3A_33F1_0EBF;
const DELETE_VEHICLE: u64 = 0x73B5_8F07_1DF5_6F62;
const SET_ENTITY_VELOCITY: u64 = 0x9169_2E90_E366_4484;
const SET_PED_CAN_RAGDOLL: u64 = 0xA95A_B1D5_4ED7_C88F;
const FREEZE_ENTITY_POSITION: u64 = 0x294E_68AB_8261_0485;
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
const ADD_EXPLOSION: u64 = 0x6256_DACF_8290_A709;
// IS_ENTITY_A_VEHICLE: from the NativeDB of ScriptHook VI (CC BY 4.0), see README.
const IS_ENTITY_A_VEHICLE: u64 = 0xA033_13B3_3C26_950B;

const GET_GAMEPLAY_CAM_COORD: u64 = 0xF467_A691_A6AC_DFDF;
const GET_GAMEPLAY_CAM_ROT: u64 = 0xA7D6_A859_FDAD_2D4A;
/// Gravity gun: how far ahead of the camera a lifted thing floats, how hard it is pulled there, how fast a throw goes.
pub const HOLD_AT: f32 = 8.0;
pub const PULL: f32 = 6.0;
pub const THROW: f32 = 60.0;
const MAX_PULL: f32 = 40.0;
/// What the gravity gun holds.
static HELD: Mutex<Option<[u64; 2]>> = Mutex::new(None);

/// Which way the camera looks, from its rotation in degrees (pitch, roll, yaw); the same way Fly reads it.
pub fn cam_forward(rot: [f32; 3]) -> [f32; 3] {
    let [pitch, _, yaw] = rot.map(f32::to_radians);
    [yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()]
}

/// The velocity that pulls something at `at` to `to`, capped so it does not tear off.
pub fn pull(at: [f32; 3], to: [f32; 3]) -> [f32; 3] {
    let v: [f32; 3] = std::array::from_fn(|i| (to[i] - at[i]) * PULL);
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n > MAX_PULL { v.map(|x| x * MAX_PULL / n) } else { v }
}

/// What Freeze holds still, so a second shot lets it go.
static FROZEN: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());
/// A ped Delete could not remove from here: the worker removes it the slower way.
pub static PENDING: Mutex<Option<[u64; 2]>> = Mutex::new(None);

pub fn label() -> String {
    format!("{}: {}", tr("Aim action"), tr(ACTIONS[ACTION.load(Ordering::Relaxed) % ACTIONS.len()]))
}

pub fn step(fwd: bool) -> String {
    let n = ACTIONS.len();
    let k = (ACTION.load(Ordering::Relaxed) + if fwd { 1 } else { n - 1 }) % n;
    ACTION.store(k, Ordering::Relaxed);
    label()
}

/// True on the first tick of each shot.
pub fn fresh_shot(was: &AtomicBool, now: bool) -> bool {
    !was.swap(now, Ordering::Relaxed) && now
}

/// Adds `e` to the frozen list or takes it off; true when it is frozen now.
pub fn flip_frozen(list: &mut Vec<[u64; 2]>, e: [u64; 2]) -> bool {
    if let Some(k) = list.iter().position(|&x| x == e) {
        list.remove(k);
        return false;
    }
    list.push(e);
    true
}

fn yes(id: u64, args: &[u64]) -> bool {
    native(id, args).is_some_and(|r| r[0] & 0xff != 0)
}

fn target(me: [u64; 2]) -> Option<[u64; 2]> {
    let pid = native(GET_PLAYER_INDEX, &[]).map_or(0, |r| r[0] & 0xffff_ffff);
    let aimed = |id: u64| {
        let mut buf = [0u64; 2];
        yes(id, &[pid, buf.as_mut_ptr() as u64]).then_some(buf).filter(|b| b[0] != 0)
    };
    aimed(GET_ENTITY_PLAYER_IS_FREE_AIMING_AT)
        .or_else(|| aimed(GET_PLAYER_TARGET_ENTITY))
        .filter(|&t| t != me && yes(DOES_ENTITY_EXIST, &t) && !yes(IS_ENTITY_A_MISSION_ENTITY, &t))
}

fn set_velocity(t: [u64; 2], v: [f32; 3]) {
    let v = v3(v);
    native(SET_ENTITY_VELOCITY, &[t[0], t[1], v[0], v[1]]);
}

pub fn tick() {
    static SHOOTING: AtomicBool = AtomicBool::new(false);
    let Some(p) = native(PLAYER_PED_ID, &[]) else { return };
    let me = [p[0], p[1]];
    let shot = fresh_shot(&SHOOTING, yes(IS_PED_SHOOTING, &me));
    gravity_gun(me, shot);
    let action = ACTION.load(Ordering::Relaxed) % ACTIONS.len();
    if action == 0 || !shot || HELD.lock().unwrap().is_some() {
        return;
    }
    let Some(t) = target(me) else { return };
    let ped = yes(IS_ENTITY_A_PED, &t);
    match action {
        DELETE => {
            native(SET_ENTITY_AS_MISSION_ENTITY, &[t[0], t[1], 1, 1]);
            let mut cell = t;
            native(if ped { DELETE_PED } else { DELETE_VEHICLE }, &[cell.as_mut_ptr() as u64]);
            if ped && yes(DOES_ENTITY_EXIST, &t) {
                *PENDING.lock().unwrap() = Some(t);
            }
        }
        LAUNCH => {
            if ped {
                native(SET_PED_CAN_RAGDOLL, &[t[0], t[1], 1]);
            }
            let v = v3([0.0, 0.0, LAUNCH_UP]);
            native(SET_ENTITY_VELOCITY, &[t[0], t[1], v[0], v[1]]);
        }
        FREEZE => {
            let on = flip_frozen(&mut FROZEN.lock().unwrap(), t);
            native(FREEZE_ENTITY_POSITION, &[t[0], t[1], u64::from(on)]);
        }
        BLOW_UP if ped || yes(IS_ENTITY_A_VEHICLE, &t) => {
            if let Some(at) = native(GET_ENTITY_COORDS, &[t[0], t[1], 0]) {
                native(ADD_EXPLOSION, &[at[0], at[1], EXPLOSION_TYPE, u64::from(EXPLOSION_SCALE.to_bits()), 1, 0, u64::from(1f32.to_bits())]);
            }
        }
        _ => {}
    }
}

fn gravity_gun(me: [u64; 2], shot: bool) {
    let mut held = HELD.lock().unwrap();
    let holding = crate::toggles::is_on(crate::toggles::GRAVITY_GUN) && crate::pressed(0x02) && !crate::menu::is_open();
    if !holding {
        *held = None;
        return;
    }
    let Some(t) = held.or_else(|| target(me)) else { return };
    if !yes(DOES_ENTITY_EXIST, &t) {
        *held = None;
        return;
    }
    let (Some(cam), Some(rot), Some(at)) = (native(GET_GAMEPLAY_CAM_COORD, &[]), native(GET_GAMEPLAY_CAM_ROT, &[2]), native(GET_ENTITY_COORDS, &[t[0], t[1], 0])) else { return };
    let (cam, at) = (crate::scriptthread::to_v3(&cam), crate::scriptthread::to_v3(&at));
    let fwd = cam_forward(crate::scriptthread::to_v3(&rot));
    if held.is_none() && yes(IS_ENTITY_A_PED, &t) {
        native(SET_PED_CAN_RAGDOLL, &[t[0], t[1], 1]);
    }
    if shot && held.is_some() {
        set_velocity(t, fwd.map(|x| x * THROW));
        *held = None;
        return;
    }
    let to: [f32; 3] = std::array::from_fn(|i| cam[i] + fwd[i] * HOLD_AT);
    set_velocity(t, pull(at, to));
    *held = Some(t);
}

/// Worker side: removes a ped Delete left behind.
pub fn worker_tick() {
    if let Some(t) = PENDING.lock().unwrap().take() {
        crate::log!("aim: delete {t:x?}: {}", crate::people::delete(t));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gravity_gun_pulls_toward_the_hold_point_and_caps() {
        assert_eq!(pull([0.0; 3], [1.0, 0.0, 0.0]), [PULL, 0.0, 0.0]);
        let far = pull([0.0; 3], [100.0, 0.0, 0.0]);
        assert!((far[0] - 40.0).abs() < 1e-3, "{far:?}");
        let f = cam_forward([0.0, 0.0, 0.0]);
        assert!(f[0].abs() < 1e-6 && (f[1] - 1.0).abs() < 1e-6 && f[2].abs() < 1e-6);
        assert!((cam_forward([90.0, 0.0, 0.0])[2] - 1.0).abs() < 1e-6, "pitch 90 looks straight up");
    }

    use super::*;

    #[test]
    fn one_action_per_shot() {
        let was = AtomicBool::new(false);
        let shots: Vec<bool> = [false, true, true, false, true].iter().map(|&s| fresh_shot(&was, s)).collect();
        assert_eq!(shots, [false, true, false, false, true]);
    }

    #[test]
    fn freeze_twice_lets_go() {
        let mut l = vec![];
        assert!(flip_frozen(&mut l, [1, 2]));
        assert!(flip_frozen(&mut l, [3, 4]));
        assert!(!flip_frozen(&mut l, [1, 2]));
        assert_eq!(l, [[3, 4]]);
    }

    #[test]
    fn action_steps_round() {
        assert_eq!(label(), "Aim action: Off");
        assert_eq!(step(false), "Aim action: Blow up");
        assert_eq!(step(true), "Aim action: Off");
    }
}
