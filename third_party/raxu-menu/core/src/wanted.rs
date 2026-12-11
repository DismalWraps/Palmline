// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::mem::{ptr_ok, read};
use crate::scriptthread::{cmd, entity_cmd};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_LEVEL: i32 = 6;
const MAX_LEVEL_GLOBAL: u64 = 0x0a02_06cc;
const CLEAR_PLAYER_WANTED_LEVEL: u64 = 0x6D73_8559_B1B4_6693;
const GET_PLAYER_WANTED_LEVEL: u64 = 0xF674_0262_543A_CD06;
const SET_WANTED_LEVEL_FOR_PED: u64 = 0x88C9_7E5E_37D8_2C5F;
const SET_MAX_WANTED_LEVEL: u64 = 0x11DC_91E6_D75B_42D3;

pub static NEVER: AtomicBool = AtomicBool::new(false);

pub fn clear(g: &Game, ped: u64) -> bool {
    if entity_cmd(g.base, ped, CLEAR_PLAYER_WANTED_LEVEL, &[]).is_some() {
        return true;
    }
    let base = g.base;
    crate::gamethread::call(move || unsafe {
        let f: unsafe extern "system" fn(u64) = std::mem::transmute(base + 0x03eb_8530);
        f(ped);
    })
    .is_some()
}

pub fn level(g: &Game, ped: u64) -> Option<i32> {
    if let Some(r) = entity_cmd(g.base, ped, GET_PLAYER_WANTED_LEVEL, &[]) {
        return Some(r[0] as i32);
    }
    let (base, id) = (g.base, read::<u32>(ped + 0x9c)?);
    let comp = crate::gamethread::call(move || unsafe {
        let f: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x00d0_1e10);
        f(id)
    })?;
    ptr_ok(comp).then(|| read::<i32>(comp + 0x5f2c)).flatten()
}

pub fn set_level(g: &Game, ped: u64, n: i32) -> bool {
    let base = g.base;
    let n = n.clamp(0, MAX_LEVEL);
    if entity_cmd(base, ped, SET_WANTED_LEVEL_FOR_PED, &[n as u64]).is_some() {
        return true;
    }
    crate::gamethread::call(move || unsafe {
        let f: unsafe extern "system" fn(u64, i32, u8, u8, u8) = std::mem::transmute(base + 0x0236_7480);
        f(ped, n, 1, 1, 1);
    })
    .is_some()
}

pub fn max_out(g: &Game, ped: u64) -> String {
    if NEVER.load(Ordering::Relaxed) {
        return "never wanted is on".into();
    }
    let max = read::<i32>(g.base + MAX_LEVEL_GLOBAL).filter(|m| (1..=MAX_LEVEL).contains(m)).unwrap_or(MAX_LEVEL);
    if !set_level(g, ped, max) {
        return "could not set the wanted level".into();
    }
    crate::nap(std::time::Duration::from_millis(500));
    match level(g, ped).unwrap_or(0) {
        0 => "wanted level stays 0 (police ignore me is on)".into(),
        n => format!("wanted level {n} of {max}"),
    }
}

fn set_max(g: &Game, max: i32) {
    if cmd(SET_MAX_WANTED_LEVEL, &[max as u64]).is_some() {
        return;
    }
    let base = g.base;
    crate::gamethread::call(move || unsafe {
        let f: unsafe extern "system" fn(i32) = std::mem::transmute(base + 0x0582_f080);
        f(max);
    });
}

pub fn set_never(g: &Game, ped: u64, on: bool) {
    NEVER.store(on, Ordering::Relaxed);
    set_max(g, if on { 0 } else { MAX_LEVEL });
    if on {
        clear(g, ped);
    }
}

pub fn tick(g: &Game) {
    if NEVER.load(Ordering::Relaxed) && read::<i32>(g.base + MAX_LEVEL_GLOBAL).is_some_and(|m| m != 0) {
        set_max(g, 0);
    }
}

const LAW: u64 = 0x11CA_4541;
fn records(p: [u64; 2]) -> (u64, u64) {
    use crate::scriptthread::native;
    let cat = |c: u64| native(0x15FA_506F_F1BA_23FF, &[p[0], p[1], c, 0, 0, 1]).map_or(0, |r| r[0] & 0xff);
    let standing = native(0x1DF6_3224_85C7_15F2, &[p[0], p[1], LAW, p[0], p[1], 1]).map_or(0, |r| r[0] & 0xffff_ffff);
    (cat(0) | cat(4), standing)
}

pub(crate) fn heat_left(p: [u64; 2]) -> bool {
    records(p) != (0, 0)
}

pub fn clear_all() -> String {
    use crate::scriptthread::{PLAYER_PED_ID, native};
    crate::scriptthread::call(|| {
        let Some(r) = native(PLAYER_PED_ID, &[]) else { return "no player".to_string() };
        let p = [r[0], r[1]];
        let before = records(p);
        if let Some(id) = native(0xC608_3B9E_AAA4_6238, &[p[0], p[1], 0, 0]).map(|r| r[0] as i32)
            && id != -1
            && native(0x2BED_DB95_C60D_4E45, &[id as u64, 0]).is_some_and(|r| r[0] & 0xff != 0)
        {
            native(0x9551_F511_A302_F0F2, &[id as u64]);
        }
        native(0x6D73_8559_B1B4_6693, &p);
        native(0xA69A_47FF_7FAC_E4E7, &[p[0], p[1], LAW, 0, 1]);
        native(0x26C0_FED0_9E46_7C98, &p);
        native(0xD2E3_70F7_8B14_A944, &[p[0], p[1], LAW, 0, 0]);
        if let Some(f) = native(0x9AB9_EA8A_6F08_65EC, &[0, 0]).map(|r| r[0] & 0xffff_ffff).filter(|&f| f != 0 && f != LAW) {
            native(0xD2E3_70F7_8B14_A944, &[p[0], p[1], f, 0, 0]);
        }
        let veh = native(0xE5D1_5782_9F6B_52FE, &[p[0], p[1], 0]).map(|r| [r[0], r[1]]).filter(|v| v[0] != 0);
        for e in std::iter::once(p).chain(veh) {
            for c in 0..5 {
                native(0x86C2_F731_EA52_8E4D, &[e[0], e[1], c, 0, 0]);
            }
        }
        if let Some(v) = veh {
            native(0xD2E3_70F7_8B14_A944, &[v[0], v[1], LAW, 0, 0]);
        }
        native(0xDE5E_897C_7604_1647, &[p[0], p[1], 1]);
        native(0xDE5E_897C_7604_1647, &[p[0], p[1], 0]);
        native(0x0E31_A388_B191_3533, &[p[0], p[1], LAW]);
        native(0x765E_EACC_6CBC_DD50, &[p[0], p[1], LAW, p[0], p[1]]);
        native(0x18C6_0475_1D80_CE34, &[p[0], p[1], 0, 0]);
        native(0x7174_F351_F9D2_EB0E, &p);
        native(0xF503_5A70_634E_D585, &[]);
        native(0x898F_4E90_4B06_F050, &[]);
        let after = records(p);
        format!("wanted and heat cleared (records {:x} -> {:x}, law standing {:x} -> {:x})", before.0, after.0, before.1, after.1)
    })
    .unwrap_or_else(|| "script thread not ready".into())
}

const CRIME_TIERS: [u32; 7] = [0, 0xDCE6_E966, 0xB846_A9F9, 0x7989_9614, 0x622E_EB4E, 0x5D81_EFFB, 0x9326_A70C];
pub static CRIME_LOCK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn crime_tier(p: [u64; 2]) -> usize {
    let h = crate::scriptthread::native(0x1DF6_3224_85C7_15F2, &[p[0], p[1], LAW, p[0], p[1], 1]).map_or(0, |r| r[0] as u32);
    CRIME_TIERS.iter().position(|&t| t == h).unwrap_or(0)
}

pub(crate) fn set_crime_tier(p: [u64; 2], n: usize) {
    use crate::scriptthread::native;
    native(0xD2E3_70F7_8B14_A944, &[p[0], p[1], LAW, 0, 0]);
    if n > 0 {
        native(0xBB22_0F65_18A9_D70E, &[p[0], p[1], LAW, p[0], p[1], u64::from(CRIME_TIERS[n % 7]), 1, 1, u64::from((-1.0f32).to_bits()), 0]);
    }
}

pub fn next_crime_tier() -> String {
    step_crime_tier(1)
}

pub fn prev_crime_tier() -> String {
    step_crime_tier(CRIME_TIERS.len() - 1)
}

fn step_crime_tier(d: usize) -> String {
    use crate::scriptthread::{PLAYER_PED_ID, native};
    crate::scriptthread::call(move || {
        let Some(r) = native(PLAYER_PED_ID, &[]) else { return "no player".to_string() };
        let p = [r[0], r[1]];
        let n = (crime_tier(p) + d) % CRIME_TIERS.len();
        set_crime_tier(p, n);
        CRIME_LOCK.store(n, Ordering::Relaxed);
        format!("suspect stars {} (read back {})", n, crime_tier(p))
    })
    .unwrap_or_else(|| "script thread not ready".into())
}
