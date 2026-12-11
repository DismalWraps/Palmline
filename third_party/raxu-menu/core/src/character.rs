// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::scriptthread::{PLAYER_PED_ID, native};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const GET_RELATIONSHIP_VALUE: u64 = 0x90E7_41FD_01D3_9097;
const GET_RELATIONSHIP_STATE: u64 = 0x079C_C8AC_D422_F8FD;
const CLEAR_RELATIONSHIP_UPPER_BOUND: u64 = 0x1801_667A_89FC_9FD1;
const CLEAR_RELATIONSHIP_LOWER_BOUND: u64 = 0x415C_CE4D_7FD2_2084;
const SET_RELATIONSHIP_UPPER_BOUND: u64 = 0xB73A_05AB_FF4E_D420;
const SET_RELATIONSHIP_LOWER_BOUND: u64 = 0x2A5F_B5EB_F1CD_7145;
const SET_RELATIONSHIP_LEVEL: u64 = 0xE511_D254_B392_363D;
const SET_RELATIONSHIP_STATE: u64 = 0x3F29_BC09_7139_E9E0;
const GET_RELATIONSHIP_STAT_INT: u64 = 0x3BD8_29C2_732F_126A;
const BREAKDOWN: u64 = 0xD91F_18C8_268D_CF73;
const FLOW_FLAG: u64 = 0xD0D3_FDB7_0A5F_EE95;
const STATE_KEYS: [u32; 4] = [0x2948_DE57, 0x8D39_A637, 0x7B63_028A, 0xF1AC_EF1C];
pub const STATES: [&str; 4] = ["Running on Empty", "Not So Hot", "Crazy in Love", "Hot Together"];
pub static BOND: AtomicUsize = AtomicUsize::new(0);

fn f(x: f32) -> u64 {
    u64::from(x.to_bits())
}

fn stat(key: u32) -> u64 {
    native(GET_RELATIONSHIP_STAT_INT, &[u64::from(key)]).map_or(0, |r| r[0] & 0xffff_ffff)
}

fn flag(name: u32) -> bool {
    native(FLOW_FLAG, &[u64::from(name)]).is_some_and(|r| r[0] & 0xff != 0)
}

pub static BOND_ORIG: std::sync::Mutex<Option<f32>> = std::sync::Mutex::new(None);

fn bond_state() -> usize {
    native(GET_RELATIONSHIP_STATE, &[]).map_or(0, |r| r[0] as u32 as usize % 4)
}

pub(crate) fn bond_label() -> &'static str {
    if native(BREAKDOWN, &[]).is_some_and(|r| r[0] & 0xff != 0) {
        return "Breakdown";
    }
    match bond_state() {
        1 if partners() => "Partners in Crime",
        s => STATES[s],
    }
}

pub(crate) fn partners() -> bool {
    flag(crate::garage::joaat("flowchapter1complete"))
}

fn force_bond(s: usize) {
    native(CLEAR_RELATIONSHIP_UPPER_BOUND, &[]);
    native(CLEAR_RELATIONSHIP_LOWER_BOUND, &[]);
    native(SET_RELATIONSHIP_LEVEL, &[stat(STATE_KEYS[s]), 0]);
    native(SET_RELATIONSHIP_STATE, &[s as u64]);
}

fn release_bond() {
    if !flag(0xF5E9_3497) && !flag(0xFE86_C6B5) {
        native(SET_RELATIONSHIP_UPPER_BOUND, &[stat(0x6C5A_40F2)]);
    }
    if !flag(crate::garage::joaat("flowchapter2complete")) {
        native(SET_RELATIONSHIP_LOWER_BOUND, &[stat(0x403B_B5C0)]);
    }
    let v = native(GET_RELATIONSHIP_VALUE, &[]).map_or(0.0, |r| f32::from_bits(r[0] as u32));
    let s = (1..4).filter(|&s| v >= stat(STATE_KEYS[s]) as u32 as i32 as f32).count();
    native(SET_RELATIONSHIP_STATE, &[s as u64]);
}

pub fn pick_bond(k: usize) -> String {
    crate::scriptthread::call(move || {
        let was = BOND.swap(k, Ordering::Relaxed);
        if k != 0 && was == 0 {
            let v = native(GET_RELATIONSHIP_VALUE, &[]).map(|r| f32::from_bits(r[0] as u32));
            *BOND_ORIG.lock().unwrap() = v;
        }
        if k == 0 {
            if was != 0 {
                if let Some(v) = BOND_ORIG.lock().unwrap().take() {
                    native(CLEAR_RELATIONSHIP_UPPER_BOUND, &[]);
                    native(CLEAR_RELATIONSHIP_LOWER_BOUND, &[]);
                    native(SET_RELATIONSHIP_LEVEL, &[v.round() as i32 as u32 as u64, 0]);
                }
                release_bond();
            }
            return format!("relationship: the game decides ({})", bond_label());
        }
        force_bond(k - 1);
        format!("relationship held at {} (reads {})", STATES[k - 1], bond_label())
    })
    .unwrap_or_else(|| "script thread not ready".into())
}

const GET_TEMPER_VALUE: u64 = 0xDBC5_FD94_E329_B1B7;
const SET_TEMPER_VALUE: u64 = 0x4FA3_A918_D3A6_2600;
const GET_TEMPER_LEVEL: u64 = 0x6FD0_83FF_CF8D_1155;
const GET_TEMPER_CONDITION: u64 = 0x8E7E_5529_D775_CC9F;
const SET_TEMPER_CONDITION: u64 = 0xB99B_A0E3_611E_FFBB;
pub const LEADS: [u32; 2] = [0x257E_5BAC, 0x2FE5_AF54];
pub const TEMPERS: [&str; 4] = ["Psycho", "Violent", "Hardened", "Professional"];
const LEVELS: [i32; 4] = [2, 4, 5, 7];
pub static TEMPER: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
pub static ORIG: Mutex<[Option<(f32, i32)>; 2]> = Mutex::new([None; 2]);
static TARGET: Mutex<[f32; 4]> = Mutex::new([-86.0, -56.0, -26.0, 4.0]);

pub(crate) fn lead() -> Option<usize> {
    let p = native(0x26A8_372B_B81C_7A4F, &[])?;
    match native(0x6BB6_83FC_651C_CE47, &[p[0]])?[0] as u32 {
        0x072b_3ff4 => Some(0),
        0xd058_819f => Some(1),
        _ => None,
    }
}

fn level(ch: u64) -> i32 {
    native(GET_TEMPER_LEVEL, &[ch]).map_or(6, |r| r[0] as u32 as i32)
}

fn condition(ch: u64) -> i32 {
    native(GET_TEMPER_CONDITION, &[ch]).map_or(0, |r| r[0] as u32 as i32)
}

fn value(ch: u64) -> f32 {
    native(GET_TEMPER_VALUE, &[ch]).map_or(0.0, |r| f32::from_bits(r[0] as u32))
}

pub(crate) fn temper_label(c: usize) -> &'static str {
    let ch = u64::from(LEADS[c]);
    match condition(ch) {
        3 => "Irredeemable",
        1 | 2 => "Psycho (cracked)",
        _ => LEVELS.iter().position(|&l| l == level(ch)).map_or("none", |k| TEMPERS[k]),
    }
}

fn force_temper(c: usize, k: usize) -> i32 {
    let ch = u64::from(LEADS[c]);
    if condition(ch) != 0 {
        native(SET_TEMPER_CONDITION, &[ch, 0]);
    }
    let mut v = TARGET.lock().unwrap()[k];
    let mut lv = 6;
    for _ in 0..60 {
        native(SET_TEMPER_VALUE, &[ch, f(v)]);
        lv = level(ch);
        match LEVELS.iter().position(|&l| l == lv) {
            Some(r) if r == k => {
                TARGET.lock().unwrap()[k] = v;
                break;
            }
            Some(r) if r > k => v -= 10.0,
            Some(_) => v += 10.0,
            None => break,
        }
    }
    lv
}

pub fn pick_temper(k: usize) -> String {
    match crate::scriptthread::call(lead).flatten() {
        Some(c) => pick_temper_for(c, k),
        None => "not playing Jason or Lucia".into(),
    }
}

pub fn pick_temper_for(c: usize, k: usize) -> String {
    let c = c.min(1);
    crate::scriptthread::call(move || {
        let ch = u64::from(LEADS[c]);
        let who = ["Jason", "Lucia"][c];
        if k == 0 {
            TEMPER[c].store(0, Ordering::Relaxed);
            if let Some((v, cond)) = ORIG.lock().unwrap()[c].take() {
                native(SET_TEMPER_VALUE, &[ch, f(v)]);
                native(SET_TEMPER_CONDITION, &[ch, cond as u64]);
            }
            return format!("{who}: the game decides ({})", temper_label(c));
        }
        ORIG.lock().unwrap()[c].get_or_insert_with(|| (value(ch), condition(ch)));
        TEMPER[c].store(k, Ordering::Relaxed);
        let lv = force_temper(c, k - 1);
        format!("{who}: {} held (level {lv}, value {:.0})", TEMPERS[k - 1], value(ch))
    })
    .unwrap_or_else(|| "script thread not ready".into())
}

pub fn temper_scan() -> String {
    crate::scriptthread::call(|| {
        let Some(c) = lead() else { return "not playing Jason or Lucia".to_string() };
        let ch = u64::from(LEADS[c]);
        let (v0, c0) = (value(ch), condition(ch));
        let mut edges = Vec::new();
        for i in 0..=400 {
            let v = -(i as f32);
            native(SET_TEMPER_VALUE, &[ch, f(v)]);
            let lv = level(ch);
            if edges.last().is_none_or(|&(_, l)| l != lv) {
                edges.push((v, lv));
            }
        }
        native(SET_TEMPER_VALUE, &[ch, f(v0)]);
        native(SET_TEMPER_CONDITION, &[ch, c0 as u64]);
        let mut t = TARGET.lock().unwrap();
        for (j, &(top, lv)) in edges.iter().enumerate() {
            let Some(k) = LEVELS.iter().position(|&l| l == lv) else { continue };
            if k < 3 {
                t[k] = edges.get(j + 1).map_or(top - 50.0, |&(next, _)| (top + next) / 2.0);
            }
        }
        format!("value {v0}: bands (from, level) {edges:?}; targets now {:?}", *t)
    })
    .unwrap_or_else(|| "script thread not ready".into())
}

pub(crate) fn tick() {
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let bond = BOND.load(Ordering::Relaxed);
    let picks = [TEMPER[0].load(Ordering::Relaxed), TEMPER[1].load(Ordering::Relaxed)];
    if bond == 0 && picks == [0, 0] {
        return;
    }
    {
        let mut next = NEXT.lock().unwrap();
        if next.is_some_and(|t| Instant::now() < t) {
            return;
        }
        *next = Some(Instant::now() + Duration::from_millis(500));
    }
    if bond > 0 && bond_state() != bond - 1 {
        force_bond(bond - 1);
    }
    for (c, &k) in picks.iter().enumerate() {
        let ch = u64::from(LEADS[c]);
        if k > 0 && (level(ch) != LEVELS[k - 1] || condition(ch) != 0) {
            force_temper(c, k - 1);
        }
    }
}

const IS_PED_MALE: u64 = 0x8B77_45B9_9260_A055;
const REQUEST_OUTFIT_FOR_PED_FROM_KIT: u64 = 0xAAB1_DA03_8E5C_18C0;
pub(crate) const OUTFIT_TASK: u64 = 0xFB5F_29C7_C0D2_C90F;
pub(crate) const APPLY_INVENTORY_ITEM_TO_PED: u64 = 0x33E8_0177_B03D_A5B6;
pub(crate) const RELEASE_OUTFIT: u64 = 0x73D9_CF64_D856_1193;
const SET_ARMOUR_PROFILE: u64 = 0x3A50_3835_85BB_93AA;
const ARMOUR_ZONE_MAX: u64 = 0x9B2B_5774_6024_69A3;
const SET_ARMOUR_ZONE_HEALTH: u64 = 0xC335_7AF4_A6E5_DEC9;
const GET_PED_TOTAL_ARMOUR: u64 = 0x6FC6_758E_4241_EB7C;
const VEST_MALE: u32 = 0x63EE_BFA8;
const VEST_FEMALE: u32 = 0xAA9D_ECEF;

fn zone_max(p: [u64; 2], z: u64) -> f32 {
    native(ARMOUR_ZONE_MAX, &[p[0], p[1], z]).map_or(-1.0, |r| f32::from_bits(r[0] as u32))
}

fn refill(p: [u64; 2]) {
    native(SET_ARMOUR_PROFILE, &[p[0], p[1], u64::from(crate::garage::joaat("standard_player_armour"))]);
    for z in [1, 0, 2, 3, 4, 5] {
        let m = zone_max(p, z);
        native(SET_ARMOUR_ZONE_HEALTH, &[p[0], p[1], u64::from(m.to_bits()), z]);
    }
}

pub fn armour(g: &Game) -> String {
    let Some((p, male)) = crate::scriptthread::call(|| {
        let r = native(PLAYER_PED_ID, &[])?;
        let p = [r[0], r[1]];
        Some((p, native(IS_PED_MALE, &p).is_some_and(|r| r[0] & 0xff != 0)))
    })
    .flatten() else {
        return "no player".into();
    };
    let vest = if male { VEST_MALE } else { VEST_FEMALE };
    let worn = crate::scriptthread::call(move || zone_max(p, 1) > 0.0).unwrap_or(false);
    if !worn {
        let made = crate::scriptspawn::run_task(g, || crate::scriptspawn::owns(OUTFIT_TASK), OUTFIT_TASK, REQUEST_OUTFIT_FOR_PED_FROM_KIT, move |token| {
            vec![p[0], p[1], u64::from(vest), u64::from(crate::garage::joaat("base")), 0, u64::from(token)]
        });
        if let Some((o, thread)) = made.filter(|(o, _)| o[0] as u32 != 0) {
            crate::scriptthread::call_in(thread, || crate::scriptspawn::owns(OUTFIT_TASK), std::time::Duration::from_secs(5), move || {
                native(APPLY_INVENTORY_ITEM_TO_PED, &[p[0], p[1], o[0], o[1], 1]);
                native(RELEASE_OUTFIT, &[o[0], o[1]]);
            });
        }
        for _ in 0..20 {
            if crate::scriptthread::call(move || zone_max(p, 1) > 0.0).unwrap_or(false) {
                break;
            }
            crate::nap(std::time::Duration::from_millis(250));
        }
    }
    let total = crate::scriptthread::call(move || {
        refill(p);
        native(GET_PED_TOTAL_ARMOUR, &p).map_or(0.0, |r| f32::from_bits(r[0] as u32))
    })
    .unwrap_or(0.0);
    if total > 0.0 { format!("armour {total:.0}") } else { "no armour (the vest did not go on)".into() }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lead_hashes() {
        assert_eq!(crate::garage::joaat("jason"), super::LEADS[0]);
        assert_eq!(crate::garage::joaat("lucia"), super::LEADS[1]);
    }
}
