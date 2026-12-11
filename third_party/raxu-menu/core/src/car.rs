// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
use crate::lang::tr;

use crate::scriptthread::{PLAYER_PED_ID, native};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
const SET_VEHICLE_ENGINE_ON: u64 = 0x3465_D187_49B3_05EB;
const IS_VEHICLE_ENGINE_ON: u64 = 0xD336_13CF_E552_CF8A;
const SET_VEHICLE_LIGHTS: u64 = 0x6AD3_5182_9D60_F5F1;
const SET_VEHICLE_INDICATOR_LIGHTS: u64 = 0x1561_A233_A564_614A;
const SET_VEHICLE_DOOR_OPEN: u64 = 0x5B98_DBED_AAF3_1C6D;
const SET_VEHICLE_DOORS_SHUT: u64 = 0xA4EE_0DA5_5B00_329B;
const GET_VEHICLE_DOOR_ANGLE_RATIO: u64 = 0x098A_5D55_219F_EBD4;

pub const LIGHTS: [(&str, u64); 3] = [("game", 0), ("on", 2), ("off", 1)];
pub static LIGHT: AtomicUsize = AtomicUsize::new(0);
pub static HAZARDS: AtomicBool = AtomicBool::new(false);

fn with_car<R: Send + 'static>(f: impl FnOnce([u64; 2]) -> R + Send + 'static) -> Option<R> {
    crate::scriptthread::call(move || {
        let p = native(PLAYER_PED_ID, &[])?;
        let v = native(GET_VEHICLE_PED_IS_USING, &[p[0], p[1], 0]).filter(|r| r[0] != 0)?;
        Some(f([v[0], v[1]]))
    })
    .flatten()
}

const NO_CAR: &str = "get in a car first";

pub fn engine() -> String {
    with_car(|v| {
        let on = native(IS_VEHICLE_ENGINE_ON, &v).is_some_and(|r| r[0] & 0xff != 0);
        native(SET_VEHICLE_ENGINE_ON, &[v[0], v[1], u64::from(!on), 1, u64::from(on)]);
        if on { "engine off" } else { "engine on" }
    })
    .unwrap_or(NO_CAR)
    .into()
}

pub fn lights_label() -> String {
    format!("{}: {}", tr("Lights"), match LIGHTS[LIGHT.load(Ordering::Relaxed) % LIGHTS.len()].0 { "game" => tr("game"), v => v })
}

pub fn lights() -> String {
    let k = (LIGHT.load(Ordering::Relaxed) + 1) % LIGHTS.len();
    match with_car(move |v| native(SET_VEHICLE_LIGHTS, &[v[0], v[1], LIGHTS[k].1])) {
        Some(_) => {
            LIGHT.store(k, Ordering::Relaxed);
            lights_label()
        }
        None => NO_CAR.into(),
    }
}

pub fn doors() -> String {
    with_car(|v| {
        let open = (0..6).any(|d| native(GET_VEHICLE_DOOR_ANGLE_RATIO, &[v[0], v[1], d]).is_some_and(|r| f32::from_bits(r[0] as u32) > 0.1));
        if open {
            native(SET_VEHICLE_DOORS_SHUT, &[v[0], v[1], 0]);
            "doors shut"
        } else {
            for d in 0..6 {
                native(SET_VEHICLE_DOOR_OPEN, &[v[0], v[1], d, 0, 0]);
            }
            "doors open"
        }
    })
    .unwrap_or(NO_CAR)
    .into()
}

pub fn hazards() -> String {
    let on = !HAZARDS.load(Ordering::Relaxed);
    match with_car(move |v| {
        for side in [0, 1] {
            native(SET_VEHICLE_INDICATOR_LIGHTS, &[v[0], v[1], side, u64::from(on)]);
        }
    }) {
        Some(()) => {
            HAZARDS.store(on, Ordering::Relaxed);
            format!("hazard lights {}", if on { "on" } else { "off" })
        }
        None => NO_CAR.into(),
    }
}

const SET_VEHICLE_ON_GROUND_PROPERLY: u64 = 0xFE1F_80AD_8D9C_CCDA;

pub fn bring_mine(g: &crate::locate::Game) -> String {
    let Ok(ped) = crate::game::player_ped(g) else { return "no player".into() };
    let (Some(p), Some(rot)) = (crate::game::world_position(ped), crate::mem::read::<[f32; 2]>(ped + 0x50)) else { return "no player".into() };
    let v = match crate::garage::my_car(g, ped) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if crate::game::world_position(v).is_some_and(|q| (q[0] - p[0]).hypot(q[1] - p[1]) < 8.0) {
        return "your car is right here".into();
    }
    if !crate::spawn::teleport(g, v, [p[0] + rot[0] * 5.0, p[1] + rot[1] * 5.0, p[2] + 0.5]) {
        return "could not move your car".into();
    }
    crate::scriptthread::entity_cmd(g.base, v, SET_VEHICLE_ON_GROUND_PROPERLY, &[0, 0, 0]);
    "your car is here".into()
}

const TASK_VEHICLE_DRIVE_TO_DESTINATION: u64 = 0xEBCA_BA7C_80DB_E5F2;
const CLEAR_PED_TASKS: u64 = 0xE950_0D32_1E10_C3ED;
const AUTOPILOT_SPEED: f32 = 30.0;
const AUTOPILOT_STYLE: u64 = 0x0010_4017;
pub static AUTOPILOT: AtomicBool = AtomicBool::new(false);

pub fn autopilot(g: &crate::locate::Game) -> String {
    if AUTOPILOT.swap(false, Ordering::Relaxed) {
        crate::scriptthread::call(|| native(PLAYER_PED_ID, &[]).map(|p| native(CLEAR_PED_TASKS, &[p[0], p[1], 1, 0])));
        return "autopilot off".into();
    }
    let Some([x, y]) = crate::spawn::waypoint(g) else { return "no waypoint set on the map".into() };
    let z = crate::spawn::ground_z(g, x, y, 1000.0).unwrap_or(0.0);
    let at = crate::scriptthread::v3([x, y, z]);
    let f = |x: f32| u64::from(x.to_bits());
    let ok = crate::scriptthread::call(move || {
        let p = native(PLAYER_PED_ID, &[])?;
        let v = native(GET_VEHICLE_PED_IS_USING, &[p[0], p[1], 0]).filter(|r| r[0] != 0)?;
        native(TASK_VEHICLE_DRIVE_TO_DESTINATION, &[p[0], p[1], v[0], v[1], at[0], at[1], f(AUTOPILOT_SPEED), AUTOPILOT_STYLE, 1, f(4.0), f(5.0), 0, 0])
    })
    .flatten();
    match ok {
        Some(_) => {
            AUTOPILOT.store(true, Ordering::Relaxed);
            format!("driving you to the waypoint {x:.0}, {y:.0}")
        }
        None => NO_CAR.into(),
    }
}
