// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::log;
use crate::mem::{ptr_ok, read};
use crate::scriptthread::{PLAYER_PED_ID, native};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const DOES_ENTITY_EXIST: u64 = 0xD1F0_E988_2BD4_2914;
const IS_PED_DEAD_OR_DYING: u64 = 0x7736_AFC7_CCE8_2124;
const IS_PED_A_PLAYER: u64 = 0x7393_4974_EDAC_B3CB;
const IS_ENTITY_A_MISSION_ENTITY: u64 = 0xB24B_442E_EC7E_6F09;
const SET_ENTITY_HEALTH: u64 = 0x7420_54EA_53D8_9812;
const ADD_EXPLOSION: u64 = 0x6256_DACF_8290_A709;
const GET_DRIVER_OF_VEHICLE: u64 = 0x9C81_75D8_D69C_4A3E;
const SET_DRIVER_AGGRESSIVENESS: u64 = 0x35EF_B1C3_58CE_09F7;
const SET_DRIVER_ABILITY: u64 = 0xFBD0_3A3C_4E6A_0057;
const SET_DRIVE_TASK_CRUISE_SPEED: u64 = 0x82CE_26F7_A364_7B42;

fn f(x: f32) -> u64 {
    u64::from(x.to_bits())
}

const KILL_RADIUS: f32 = 50.0;
const KILL_MAX: usize = 40;

pub fn kill_near(g: &Game) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let peds = crate::people::peds_near(g, me, p, KILL_RADIUS);
    let (base, guards) = (g.base, crate::people::guards());
    let n = crate::scriptthread::call(move || {
        let mut n = 0;
        for e in peds {
            if n >= KILL_MAX {
                break;
            }
            let h = crate::scriptthread::handle_of(base, e);
            let yes = |id: u64, rest: &[u64]| native(id, &[&h[..], rest].concat()).is_some_and(|r| r[0] & 0xff != 0);
            if h[0] == 0 || guards.contains(&h) || !yes(DOES_ENTITY_EXIST, &[]) || yes(IS_PED_DEAD_OR_DYING, &[1]) || yes(IS_PED_A_PLAYER, &[]) {
                continue;
            }
            if yes(IS_ENTITY_A_MISSION_ENTITY, &[]) {
                continue;
            }
            native(SET_ENTITY_HEALTH, &[h[0], h[1], 0, 0, 0, 1, 1]);
            n += 1;
        }
        n
    })
    .unwrap_or(0);
    log!("world: killed {n} within {KILL_RADIUS} m");
    format!("{n} people down within {KILL_RADIUS:.0} m")
}

const NUKE_MIN: f32 = 150.0;
const NUKE_TYPE: u64 = 55;
const NUKE_SCALE: f32 = 10.0;

pub fn nuke(g: &Game) -> String {
    let Some([x, y]) = crate::spawn::waypoint(g) else { return "no waypoint set on the map".into() };
    let Some(p) = crate::game::player_ped(g).ok().and_then(crate::game::world_position) else { return "no player".into() };
    let d = (x - p[0]).hypot(y - p[1]);
    if d < NUKE_MIN {
        return format!("the waypoint is only {d:.0} m away (at least {NUKE_MIN:.0} m)");
    }
    let z = crate::spawn::ground_z(g, x, y, 1000.0).unwrap_or(p[2]);
    let spots: Vec<[f32; 3]> = std::iter::once([x, y, z]).chain((0..8).map(|k| (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos()).map(|(s, c)| [x + 15.0 * c, y + 15.0 * s, z])).collect();
    crate::scriptthread::call(move || {
        for at in spots {
            let v = crate::scriptthread::v3(at);
            native(ADD_EXPLOSION, &[v[0], v[1], NUKE_TYPE, f(NUKE_SCALE), 1, 0, f(1.0)]);
        }
    });
    log!("world: nuked {x:.0}, {y:.0} ({d:.0} m away)");
    format!("boom at the waypoint, {d:.0} m away")
}

const SCRIPT_OWNER: (u64, [u8; 8]) = (0x00B8_2E60, [0x48, 0x83, 0xec, 0x28, 0xe8, 0x37, 0x91, 0x2b]);
const NONRANDOM_OCCUPANT: (u64, [u8; 8]) = (0x002F_AE00, [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83]);
const PED_CAN_BE_DELETED: (u64, [u8; 8]) = (0x004C_8910, [0x48, 0x83, 0xec, 0x28, 0xc5, 0xf9, 0x6e, 0xc2]);
const VEHICLE_DELETE: (u64, [u8; 8]) = (0x009E_A7E0, [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce]);
const PED_DELETE: (u64, [u8; 8]) = (0x0124_D700, [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce]);
const CLEAR_RADIUS: f32 = 60.0;
const CLEAR_CARS: usize = 30;
const CLEAR_PEDS: usize = 10;

fn pool(g: &Game, k: u64) -> Vec<u64> {
    let ptr = |x: u64| read::<u64>(x).filter(|&v| ptr_ok(v)).unwrap_or(0);
    let pool = ptr(g.base + g.build.offsets.entity_pools + k * 8);
    let (storage, elem, n, flags, occ) = (ptr(pool), u64::from(read::<u32>(pool + 8).unwrap_or(0)), read::<u32>(pool + 0xc).unwrap_or(0), ptr(pool + 0x28), read::<u32>(pool + 0x30).unwrap_or(0));
    if storage == 0 || occ == 0 {
        return Vec::new();
    }
    (0..u64::from(n.min(4096))).filter(|&i| read::<u32>(flags + i * 4).unwrap_or(0) & occ == occ).map(|i| storage + i * elem).collect()
}

pub fn clear_area(g: &Game) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let b = g.base;
    if [SCRIPT_OWNER, NONRANDOM_OCCUPANT, PED_CAN_BE_DELETED, VEHICLE_DELETE, PED_DELETE].iter().any(|(rva, code)| read::<[u8; 8]>(b + rva) != Some(*code)) {
        log!("world: clear area off, unexpected code");
        return "clear area is off (game code not as expected)".into();
    }
    let mut keep: Vec<u64> = crate::spawn::SPAWNED_VEHICLES.lock().unwrap().clone();
    keep.extend(crate::people::held_cars());
    keep.push(crate::spawn::LAST_VEHICLE.load(Ordering::Relaxed));
    keep.extend(crate::spawn::vehicles_near(g, [p[0], p[1]], 6.0));
    let near = move |e: u64| crate::game::world_position(e).is_some_and(|q| (q[0] - p[0]).hypot(q[1] - p[1]) < CLEAR_RADIUS);
    let g2 = *g;
    let r = crate::gamethread::call(move || unsafe {
        let owner: unsafe extern "system" fn(u64) -> u64 = std::mem::transmute(b + SCRIPT_OWNER.0);
        let occupied: unsafe extern "system" fn(u32) -> bool = std::mem::transmute(b + NONRANDOM_OCCUPANT.0);
        let deletable: unsafe extern "system" fn(u64, u8, u8, u8, u8, u8, u8) -> bool = std::mem::transmute(b + PED_CAN_BE_DELETED.0);
        let del_car: unsafe extern "system" fn(u64, u32) = std::mem::transmute(b + VEHICLE_DELETE.0);
        let del_ped: unsafe extern "system" fn(u64, u8) = std::mem::transmute(b + PED_DELETE.0);
        let ambient = |e: u64| read::<u32>(e + 0xE8).is_some_and(|v| (1..=5).contains(&(v >> 18 & 0xF))) && owner(e) == 0;
        let id = |e: u64| read::<u32>(e + 0x9c).unwrap_or(0);
        let cars: Vec<u64> = pool(&g2, 2).into_iter().filter(|&v| !keep.contains(&v) && near(v) && ambient(v) && !occupied(id(v))).take(CLEAR_CARS).collect();
        for &v in &cars {
            del_car(v, 0);
        }
        let peds: Vec<u64> = pool(&g2, 3).into_iter().filter(|&e| e != me && near(e) && ambient(e) && deletable(e, 0, 0, 0, 0, 0, 0)).take(CLEAR_PEDS).collect();
        for &e in &peds {
            del_ped(e, 0);
        }
        (cars.len(), peds.len())
    });
    match r {
        Some((c, n)) => {
            log!("world: cleared {c} cars, {n} people");
            format!("cleared {c} cars and {n} people (press again for more)")
        }
        None => "the game did not answer".into(),
    }
}

const IS_PED_HUMAN: u64 = 0x566D_8862_467F_F9E2;
const GIVE_WEAPON_COLLECTION: u64 = 0x338D_A2FB_7665_FB50;
const TASK_COMBAT_PED: u64 = 0xF845_3B7B_0E99_1B7B;
const SET_PED_KEEP_TASK: u64 = 0xF043_FD10_68E2_C789;
const CLEAR_PED_TASKS: u64 = 0xE950_0D32_1E10_C3ED;
const GET_PERSCHAR_INDEX_FROM_PED_INDEX: u64 = 0xC2AF_EF69_CD5E_1C47;
const GET_PERSCHAR_INFO_HASH: u64 = 0xE14D_40F7_F7B2_B95D;
const SET_PERSCHAR_CAN_BE_KILLED: u64 = 0x74F8_B4CE_E63F_4C87;

const RIOT_RADIUS: f32 = 40.0;
const RIOT_NEW: usize = 12;
static RIOTERS: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());
static KILLABLE: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static NEXT_CHAOS: AtomicU64 = AtomicU64::new(0);

pub fn chaos_tick(g: &Game) {
    use crate::toggles::{ANYONE_DIES, DEV_DIE, DEV_RIOT, RIOT, dev_off, is_on};
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    if now < NEXT_CHAOS.load(Ordering::Relaxed) {
        return;
    }
    NEXT_CHAOS.store(now + 2000, Ordering::Relaxed);
    let riot = is_on(RIOT) && !dev_off(DEV_RIOT);
    let die = is_on(ANYONE_DIES) && !dev_off(DEV_DIE);
    if !riot {
        let calm = std::mem::take(&mut *RIOTERS.lock().unwrap());
        if !calm.is_empty() {
            crate::scriptthread::call(move || {
                for p in calm.iter().filter(|p| native(DOES_ENTITY_EXIST, &p[..]).is_some_and(|r| r[0] & 0xff != 0)) {
                    native(CLEAR_PED_TASKS, &[p[0], p[1], 1, 0]);
                    native(SET_PED_KEEP_TASK, &[p[0], p[1], 0]);
                }
            });
            log!("world: riot over");
        }
    }
    if !die {
        let back = std::mem::take(&mut *KILLABLE.lock().unwrap());
        if !back.is_empty() {
            crate::scriptthread::call(move || back.iter().for_each(|&h| {
                native(SET_PERSCHAR_CAN_BE_KILLED, &[h, 0]);
            }));
            log!("world: story characters protected again");
        }
    }
    if !riot && !die {
        return;
    }
    let Ok(me) = crate::game::player_ped(g) else { return };
    let Some(p) = crate::game::world_position(me) else { return };
    let peds = crate::people::peds_near(g, me, p, 60.0);
    let near: Vec<bool> = peds.iter().map(|&e| crate::game::world_position(e).is_some_and(|q| (q[0] - p[0]).hypot(q[1] - p[1]) < RIOT_RADIUS)).collect();
    let (base, guards) = (g.base, crate::people::guards());
    let (old, made) = (RIOTERS.lock().unwrap().clone(), KILLABLE.lock().unwrap().clone());
    let r = crate::scriptthread::call(move || {
        let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
        let (mut rioters, mut killable) = (Vec::new(), Vec::new());
        let mut crowd = Vec::new();
        for (e, close) in peds.into_iter().zip(near) {
            let h = crate::scriptthread::handle_of(base, e);
            let yes = |id: u64, rest: &[u64]| native(id, &[&h[..], rest].concat()).is_some_and(|r| r[0] & 0xff != 0);
            if h[0] == 0 || h == me || guards.contains(&h) || !yes(DOES_ENTITY_EXIST, &[]) || yes(IS_PED_DEAD_OR_DYING, &[1]) || !yes(IS_PED_HUMAN, &[]) || yes(IS_PED_A_PLAYER, &[]) {
                continue;
            }
            if die {
                let story = native(GET_PERSCHAR_INDEX_FROM_PED_INDEX, &h).filter(|i| i[0] != 0).and_then(|i| native(GET_PERSCHAR_INFO_HASH, &[i[0], i[1]])).map_or(0, |r| r[0] & 0xffff_ffff);
                if story != 0 && !made.contains(&story) && !killable.contains(&story) {
                    native(SET_PERSCHAR_CAN_BE_KILLED, &[story, 1]);
                    killable.push(story);
                }
            }
            if riot && close && !yes(IS_ENTITY_A_MISSION_ENTITY, &[]) {
                crowd.push(h);
            }
        }
        if crowd.len() >= 2 {
            let turn = crate::spawn::random() as usize;
            for (i, &h) in crowd.iter().enumerate().filter(|(_, h)| !old.contains(h)).take(RIOT_NEW) {
                let t = crowd[(i + 1 + turn % (crowd.len() - 1)) % crowd.len()];
                native(GIVE_WEAPON_COLLECTION, &[h[0], h[1], u64::from(crate::garage::joaat("lo_criminal")), u64::from(crate::garage::joaat("loadout"))]);
                native(TASK_COMBAT_PED, &[h[0], h[1], t[0], t[1], 0, 0, 0xffff_ffff, 0]);
                native(SET_PED_KEEP_TASK, &[h[0], h[1], 1]);
                rioters.push(h);
            }
        }
        (rioters, killable)
    });
    let Some((rioters, killable)) = r else { return };
    if !rioters.is_empty() || !killable.is_empty() {
        log!("world: {} more rioters, {} story characters killable", rioters.len(), killable.len());
    }
    let mut all = RIOTERS.lock().unwrap();
    all.extend(rioters);
    let extra = all.len().saturating_sub(200);
    all.drain(..extra);
    KILLABLE.lock().unwrap().extend(killable);
}

static TOUCHED: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);
const TRAFFIC_RADIUS: f32 = 150.0;

pub fn traffic_tick(g: &Game) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    if now < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(now + 2000, Ordering::Relaxed);
    let on = crate::toggles::is_on(crate::toggles::AGGRO) && !crate::toggles::dev_off(crate::toggles::DEV_TRAFFIC);
    if !on {
        let calm = std::mem::take(&mut *TOUCHED.lock().unwrap());
        if !calm.is_empty() {
            crate::scriptthread::call(move || {
                for d in calm {
                    if native(DOES_ENTITY_EXIST, &d).is_some_and(|r| r[0] & 0xff != 0) {
                        native(SET_DRIVER_AGGRESSIVENESS, &[d[0], d[1], f(0.0)]);
                        native(SET_DRIVER_ABILITY, &[d[0], d[1], f(0.5)]);
                        native(SET_DRIVE_TASK_CRUISE_SPEED, &[d[0], d[1], f(20.0)]);
                    }
                }
            });
        }
        return;
    }
    let Some(p) = crate::game::player_ped(g).ok().and_then(crate::game::world_position) else { return };
    let cars = crate::spawn::vehicles_near(g, [p[0], p[1]], TRAFFIC_RADIUS);
    let (base, guards) = (g.base, crate::people::guards());
    let new = crate::scriptthread::call(move || {
        let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
        let mut v = Vec::new();
        for car in cars {
            let h = crate::scriptthread::handle_of(base, car);
            let Some(d) = native(GET_DRIVER_OF_VEHICLE, &h).map(|r| [r[0], r[1]]).filter(|d| d[0] != 0 && *d != me && !guards.contains(d)) else { continue };
            native(SET_DRIVER_AGGRESSIVENESS, &[d[0], d[1], f(1.0)]);
            native(SET_DRIVER_ABILITY, &[d[0], d[1], f(1.0)]);
            native(SET_DRIVE_TASK_CRUISE_SPEED, &[d[0], d[1], f(40.0)]);
            v.push(d);
        }
        v
    })
    .unwrap_or_default();
    let mut t = TOUCHED.lock().unwrap();
    for d in new {
        if !t.contains(&d) {
            t.push(d);
        }
    }
    let extra = t.len().saturating_sub(300);
    t.drain(..extra);
}
