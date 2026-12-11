// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::mem::read;
use crate::scriptthread::{cmd, entity_cmd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DAMAGE_TYPES: i32 = 19;
const INFINITE_STAMINA_FLAG: u32 = 540;
const SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
const SET_PED_INFINITE_AMMO_CLIP: u64 = 0x4943_58BE_0455_E1F9;
const SET_PED_INFINITE_AMMO_ALL_WEAPONS: u64 = 0xB974_9640_0434_A90C;
const SET_PED_CONFIG_FLAG: u64 = 0x40BE_3B9C_E6EC_01B3;
const SET_ENTITY_HEALTH: u64 = 0x7420_54EA_53D8_9812;
const GET_PED_MAX_HEALTH: u64 = 0x17CD_B10C_B8FF_5BE9;
const SET_VEHICLE_FIXED: u64 = 0x562E_51A9_867E_ED7D;
const SET_VEHICLE_DIRT_LEVEL: u64 = 0x116E_A2F5_8A73_CB9F;
const SET_CLOCK_TIME: u64 = 0x04D2_1127_C5AD_3A60;

pub static GOD: AtomicBool = AtomicBool::new(false);
pub static AMMO: AtomicBool = AtomicBool::new(false);
pub static STAMINA: AtomicBool = AtomicBool::new(false);

fn on_game<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    crate::gamethread::call(f)
}

pub fn set_god(g: &Game, ped: u64, on: bool) {
    if entity_cmd(g.base, ped, SET_ENTITY_INVINCIBLE, &[u64::from(on)]).is_some() {
        return;
    }
    let base = g.base;
    on_game(move || unsafe {
        let f: unsafe extern "system" fn(u64, i32, f32) = std::mem::transmute(base + 0x04be_3640);
        for t in 0..DAMAGE_TYPES {
            f(ped, t, if on { 0.0 } else { 1.0 });
        }
    });
}

pub fn set_ammo(g: &Game, ped: u64, on: bool) {
    if entity_cmd(g.base, ped, SET_PED_INFINITE_AMMO_CLIP, &[u64::from(on)]).is_some() && entity_cmd(g.base, ped, SET_PED_INFINITE_AMMO_ALL_WEAPONS, &[u64::from(on)]).is_some() {
        return;
    }
    let (base, id) = (g.base, read::<u32>(ped + 0x9c).unwrap_or(0));
    on_game(move || unsafe {
        let inv_of: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x050a_b0d0);
        let inv = inv_of(id);
        if inv == 0 {
            return;
        }
        let clip: unsafe extern "system" fn(u64, u8) = std::mem::transmute(base + 0x02ee_5150);
        let ammo: unsafe extern "system" fn(u64, u8) = std::mem::transmute(base + 0x01db_4130);
        clip(inv + 0x190, u8::from(on));
        ammo(inv + 0x190, u8::from(on));
    });
}

pub fn set_stamina(g: &Game, ped: u64, on: bool) {
    if entity_cmd(g.base, ped, SET_PED_CONFIG_FLAG, &[u64::from(INFINITE_STAMINA_FLAG), u64::from(on)]).is_some() {
        return;
    }
    let base = g.base;
    on_game(move || unsafe {
        let f: unsafe extern "system" fn(u64, u32, u8) = std::mem::transmute(base + 0x0126_7370);
        f(ped, INFINITE_STAMINA_FLAG, u8::from(on));
    });
}

pub fn heal(g: &Game, ped: u64) -> bool {
    let base = g.base;
    let by_cmd = crate::scriptthread::call(move || {
        let h = crate::scriptthread::handle_of(base, ped);
        let max = crate::scriptthread::native(GET_PED_MAX_HEALTH, &h)?[0] as u32;
        crate::scriptthread::native(SET_ENTITY_HEALTH, &[h[0], h[1], u64::from(max), 0, 0, 1, 1])
    })
    .flatten();
    if by_cmd.is_some() {
        return true;
    }
    let base = g.base;
    on_game(move || unsafe {
        let max: unsafe extern "system" fn(u64) -> f32 = std::mem::transmute(base + 0x0088_b860);
        let set: unsafe extern "system" fn(u64, f32, u8) = std::mem::transmute(base + 0x0191_d9b0);
        set(ped, max(ped), 0);
    })
    .is_some()
}

pub fn fix_car(g: &Game, veh: u64) -> bool {
    if entity_cmd(g.base, veh, SET_VEHICLE_FIXED, &[]).is_some() {
        entity_cmd(g.base, veh, SET_VEHICLE_DIRT_LEVEL, &[u64::from(0.0f32.to_bits())]);
        return true;
    }
    let base = g.base;
    on_game(move || unsafe {
        let f: unsafe extern "system" fn(u64) = std::mem::transmute(base + 0x01d1_b1c0);
        f(veh);
    })
    .is_some()
}

pub fn set_time(g: &Game, hour: i32) {
    if cmd(SET_CLOCK_TIME, &[hour as u32 as u64, 0, 0, 0]).is_some() {
        return;
    }
    let base = g.base;
    on_game(move || unsafe {
        let f: unsafe extern "system" fn(i32, i32, i32) = std::mem::transmute(base + 0x01ab_9b20);
        f(hour, 0, 0);
    });
}

pub fn tick(g: &Game) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if now < LAST.load(Ordering::Relaxed) + 2 {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    let (god, ammo, stamina) = (GOD.load(Ordering::Relaxed), AMMO.load(Ordering::Relaxed), STAMINA.load(Ordering::Relaxed));
    if !(god || ammo || stamina) {
        return;
    }
    let Ok(ped) = crate::game::player_ped(g) else { return };
    if god {
        set_god(g, ped, true);
    }
    if ammo {
        set_ammo(g, ped, true);
    }
    if stamina {
        set_stamina(g, ped, true);
    }
}
