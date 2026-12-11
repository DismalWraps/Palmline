// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use crate::lang::tr;
use crate::locate::Game;
use crate::log;
use crate::mem::read;
use crate::scriptthread::{PLAYER_PED_ID, native};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const CREATE_PED: u64 = 0xC3A8_018F_37C8_3A00;
const PED_TASK: u64 = 0x50C4_00F3_3D4A_0D55;
const INT_TASK: u64 = 0x8DD8_5191_8FCD_CCA4;
const GIVE_WEAPON: u64 = 0xF6B9_0B9A_3B4F_8493;
const IS_MODEL_VALID: u64 = 0xF848_F103_C6D3_7271;
const GIVE_LOADOUT: u64 = 0xCAC8_B3FE_410D_B19E;
const IS_PED_ARMED: u64 = 0xF5C1_568E_3496_F097;
const IS_PED_A_COP: u64 = 0xCC53_2654_BF7A_E433;
const IS_MODEL_A_PED: u64 = 0x292E_8225_3C0F_6216;
const FREEZE_WAITING_ON_COLLISION: u64 = 0x09FD_360B_8BF3_4B0C;
const SET_PED_AS_NO_LONGER_NEEDED: u64 = 0xC9AB_631C_DA6A_22BD;
const GET_PED_GROUP_INDEX: u64 = 0x4B18_598A_0E9D_1ECC;
const GET_GROUP_SIZE: u64 = 0xA35F_65BA_7219_601C;
const GET_PED_AS_GROUP_MEMBER: u64 = 0x30DC_1268_AEBA_AB7C;
const DELETE_PED: u64 = 0x066C_9A3A_33F1_0EBF;
const SET_ENTITY_AS_MISSION_ENTITY: u64 = 0xF7D1_A791_23E6_3D77;
const SET_RELATIONSHIP_BETWEEN_GROUPS: u64 = 0xC8A5_C852_40DA_1476;
const DOES_ENTITY_EXIST: u64 = 0xD1F0_E988_2BD4_2914;
const GIVE_WEAPON_COLLECTION: u64 = 0x338D_A2FB_7665_FB50;
const HAS_PED_GOT_WEAPON: u64 = 0x770B_D743_7213_4FD0;
const GET_PED_AMMO_TYPE_FROM_WEAPON: u64 = 0xCD94_608B_8015_2C74;
const GET_MAX_AMMO: u64 = 0x85DF_36CC_23E9_EDD3;
const GET_BEST_PED_WEAPON: u64 = 0x7477_751D_7B7C_1671;
const SET_CURRENT_PED_WEAPON: u64 = 0xAB68_83F3_5209_6D4D;
const SET_PED_AMMO_BY_TYPE: u64 = 0xEE18_9281_A02E_1E0F;

const SOLDIER: (u64, &str) = (0x3fdc_a8bf_d9f8_00ae, "soldier");
static MODEL: Mutex<(u64, String)> = Mutex::new((0, String::new()));
pub static LAST: Mutex<Option<[u64; 2]>> = Mutex::new(None);
pub const COUNTS: [usize; 3] = [1, 10, 20];
pub static COUNT: AtomicUsize = AtomicUsize::new(0);
const SQUAD: usize = 5;
pub const GUARD_SIZES: [usize; 4] = [1, 2, 3, SQUAD];
pub static GUARD_COUNT: AtomicUsize = AtomicUsize::new(3);

static GUARDS: Mutex<(Vec<[u64; 2]>, u64)> = Mutex::new((Vec::new(), 0));

const WEAPONS: [u32; 8] = [
    0x6390_0E61,
    0x3B20_9582,
    0xB371_B958,
    0x1FEF_3CBD,
    0xC24E_18BF,
    0x517A_B3F0,
    0x6B99_2EEE,
    0xA856_495A,
];
const LONG: [u32; 14] = [
    0x42A2_194A, 0x5EA6_E528, 0x5DD5_E66D, 0x1CDD_313E, 0xB371_B958, 0xACBF_3E81, 0xF238_661C,
    0xA4C5_1AAE, 0x6231_5124, 0xF6F0_83A9, 0x3DB0_3763, 0xF2FB_85F4, 0x1FEF_3CBD, 0x7115_D13A,
];

fn has_ped_task() -> bool {
    crate::scriptspawn::owns(PED_TASK)
}

fn has_int_task() -> bool {
    crate::scriptspawn::owns(INT_TASK)
}

fn h(s: &str) -> u64 {
    u64::from(crate::garage::joaat(s))
}

fn f(x: f32) -> u64 {
    u64::from(x.to_bits())
}

pub(crate) fn models() -> &'static [(u64, String)] {
    static M: std::sync::OnceLock<Vec<(u64, String)>> = std::sync::OnceLock::new();
    crate::props::cached(&M, &["ped-models.tsv"], || {
        crate::props::data_text("ped-models.tsv")
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let mut w = l.split('\t');
                let k = u64::from_str_radix(w.next()?, 16).ok()?;
                Some((k, w.nth(1)?.to_string()))
            })
            .collect()
    })
    .map_or(&[], Vec::as_slice)
}

const STORY_MAX: usize = 5;

fn is_story(g: &Game, key: u64) -> bool {
    name_of(g, key).starts_with("cs_")
}

pub(crate) fn name_of(_g: &Game, key: u64) -> String {
    models().iter().find(|m| m.0 == key && m.1 != "?").map_or(format!("{key:016x}"), |m| m.1.clone())
}

pub(crate) fn adult(_g: &Game, key: u64) -> bool {
    models().iter().find(|m| m.0 == key).is_some_and(|m| m.1 != "?" && !["baby", "toddler", "kid", "child", "teen", "minor"].iter().any(|w| m.1.contains(w)))
}

fn chosen() -> (u64, String) {
    match &*MODEL.lock().unwrap() {
        (0, _) => (SOLDIER.0, SOLDIER.1.into()),
        (k, n) => (*k, n.clone()),
    }
}

pub fn model_name() -> String {
    chosen().1
}

pub fn choose(key: u64, name: &str) -> String {
    *MODEL.lock().unwrap() = (key, name.to_string());
    format!("person: {name}")
}

pub fn count_label() -> String {
    format!("{}: {}", tr("Count"), COUNTS[COUNT.load(Ordering::Relaxed) % COUNTS.len()])
}

pub fn cycle_count() -> String {
    COUNT.store((COUNT.load(Ordering::Relaxed) + 1) % COUNTS.len(), Ordering::Relaxed);
    count_label()
}

pub fn prev_count() -> String {
    COUNT.store((COUNT.load(Ordering::Relaxed) + COUNTS.len() - 1) % COUNTS.len(), Ordering::Relaxed);
    count_label()
}

pub fn guards() -> Vec<[u64; 2]> {
    GUARDS.lock().unwrap().0.clone()
}

pub fn has_guards() -> bool {
    !GUARDS.lock().unwrap().0.is_empty()
}

fn spot(p: [f32; 3], i: usize) -> ([f32; 2], f32) {
    let (a, r) = (i as f32 * 2.399_963, 3.0 + (i as f32).sqrt());
    ([p[0] + r * a.cos(), p[1] + r * a.sin()], a.to_degrees() + 90.0)
}

pub(crate) fn peds_near(g: &Game, me: u64, p: [f32; 3], r: f32) -> Vec<u64> {
    let ptr = |a: u64| read::<u64>(a).filter(|&v| crate::mem::ptr_ok(v)).unwrap_or(0);
    let pool = ptr(g.base + g.build.offsets.entity_pools + 3 * 8);
    let (storage, elem, n, flags, occ) = (ptr(pool), u64::from(read::<u32>(pool + 8).unwrap_or(0)), read::<u32>(pool + 0xc).unwrap_or(0), ptr(pool + 0x28), read::<u32>(pool + 0x30).unwrap_or(0));
    (0..u64::from(n.min(4096)))
        .filter(|i| read::<u32>(flags + i * 4).unwrap_or(0) & occ == occ && occ != 0)
        .map(|i| storage + i * elem)
        .filter(|&e| e != me && crate::game::world_position(e).is_some_and(|q| (q[0] - p[0]).hypot(q[1] - p[1]) < r))
        .collect()
}

fn nearby_model(g: &Game, me: u64, p: [f32; 3]) -> Option<u64> {
    let ptr = |a: u64| read::<u64>(a).filter(|&v| crate::mem::ptr_ok(v)).unwrap_or(0);
    let mine = read::<u64>(ptr(me + 0x20) + 0x60);
    let (base, near) = (g.base, peds_near(g, me, p, 100.0));
    let civil = crate::scriptthread::call(move || {
        near.into_iter().filter(|&e| native(IS_PED_A_COP, &crate::scriptthread::handle_of(base, e)).is_some_and(|r| r[0] & 0xff == 0)).collect::<Vec<_>>()
    })?;
    let mut keys: Vec<u64> = civil.into_iter().filter_map(|e| read::<u64>(ptr(e + 0x20) + 0x60)).filter(|&k| k != 0 && Some(k) != mine).collect();
    keys.sort_unstable();
    keys.dedup();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as usize);
    keys.get(t % keys.len().max(1)).copied()
}

fn ped_model() -> Result<(u64, String), String> {
    let (key, name) = chosen();
    if valid_ped(key) { Ok((key, name)) } else { Err(format!("{name} is not a valid person here")) }
}

fn valid_ped(key: u64) -> bool {
    crate::scriptthread::call(move || [IS_MODEL_VALID, IS_MODEL_A_PED].iter().all(|&id| native(id, &[key]).is_some_and(|r| r[0] & 0xff != 0))) == Some(true)
}

pub fn spawn_story(g: &Game, key: u64) -> Result<[u64; 2], String> {
    let Ok(me) = crate::game::player_ped(g) else { return Err("no player".into()) };
    let Some(p) = crate::game::world_position(me) else { return Err("no player".into()) };
    let ptr = |a: u64| read::<u64>(a).filter(|&v| crate::mem::ptr_ok(v)).unwrap_or(0);
    let story = peds_near(g, me, p, 300.0).into_iter().filter(|&e| read::<u64>(ptr(e + 0x20) + 0x60).is_some_and(|k| is_story(g, k))).count();
    if story >= STORY_MAX {
        return Err(format!("{story} story characters around already ({STORY_MAX} at a time, they are heavy)"));
    }
    if !valid_ped(key) {
        return Err("not a valid person here".into());
    }
    let (xy, heading) = spot(p, 0);
    let z = crate::spawn::ground_z(g, xy[0], xy[1], p[2] + 3.0).map_or(p[2], |z| z + 1.0);
    let (ped, _) = create(g, key, [xy[0], xy[1], z], heading, |_, _| {}).ok_or("could not make her here")?;
    crate::outfit::dress_default(g, ped, key);
    Ok(ped)
}

fn create(g: &Game, model: u64, at: [f32; 3], heading: f32, setup: fn([u64; 2], [u64; 2])) -> Option<([u64; 2], u64)> {
    let v = crate::scriptthread::v3(at);
    let (ped, thread) = crate::scriptspawn::run_task(g, has_ped_task, PED_TASK, CREATE_PED, move |token| {
        vec![model, v[0], v[1], f(heading), 0, 1, 0, 0, 0, 1, 0, 0, u64::from(token)]
    })?;
    if ped[0] == 0 {
        log!("people: no ped from model {model:016x}");
        return None;
    }
    crate::scriptthread::call_in(thread, has_ped_task, std::time::Duration::from_secs(5), move || {
        let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
        native(FREEZE_WAITING_ON_COLLISION, &[ped[0], ped[1], 1]);
        setup(ped, me);
    });
    Some((ped, thread))
}

/// From the NativeDB of ScriptHook VI (CC BY 4.0), see README.
const SET_PED_INTO_VEHICLE: u64 = 0x61E3_F9C2_08A4_F29D;
const TASK_VEHICLE_DRIVE_TO_DESTINATION: u64 = 0xEBCA_BA7C_80DB_E5F2;
const TAXI_SPEED: f32 = 25.0;
const TAXI_STYLE: u64 = 0x0000_0187;

/// The seats a taxi ride uses: the driver's and the one beside it.
pub const DRIVER_SEAT: u64 = 0xffff_ffff;
pub const PASSENGER_SEAT: u64 = 0;

/// Taxi: the chosen person gets behind the wheel of the car you are in, you move over, and they drive you to the waypoint.
pub fn taxi(g: &Game) -> String {
    let Some([x, y]) = crate::spawn::waypoint(g) else { return "no waypoint set on the map".into() };
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let (model, name) = match ped_model() {
        Ok(m) => m,
        Err(e) => return e,
    };
    let z = crate::spawn::ground_z(g, x, y, 1000.0).unwrap_or(0.0);
    let to = crate::scriptthread::v3([x, y, z]);
    let (xy, heading) = spot(p, 0);
    let Some((ped, thread)) = create(g, model, [xy[0], xy[1], p[2] + 1.0], heading, |_, _| {}) else { return format!("could not make {name} here") };
    let done = crate::scriptthread::call_in(thread, has_ped_task, std::time::Duration::from_secs(5), move || {
        let me = native(PLAYER_PED_ID, &[])?;
        let car = native(GET_VEHICLE_PED_IS_USING, &[me[0], me[1], 0]).filter(|r| r[0] != 0)?;
        native(SET_PED_INTO_VEHICLE, &[me[0], me[1], car[0], car[1], PASSENGER_SEAT]);
        native(SET_PED_INTO_VEHICLE, &[ped[0], ped[1], car[0], car[1], DRIVER_SEAT]);
        native(TASK_VEHICLE_DRIVE_TO_DESTINATION, &[ped[0], ped[1], car[0], car[1], to[0], to[1], f(TAXI_SPEED), TAXI_STYLE, 1, f(4.0), f(5.0), 0, 0]);
        native(SET_PED_KEEP_TASK, &[ped[0], ped[1], 1]);
        let_go(ped);
        Some(())
    })
    .and_then(|(r, _)| r);
    log!("people: taxi {name} {ped:x?} to {x:.0}, {y:.0}: {done:?}");
    match done {
        Some(()) => format!("{name} drives you to the waypoint"),
        None => "get in a car first".into(),
    }
}

pub fn spawn(g: &Game) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let (model, name) = match ped_model() {
        Ok(m) => m,
        Err(e) => return e,
    };
    let mut n = COUNTS[COUNT.load(Ordering::Relaxed) % COUNTS.len()];
    let capped = is_story(g, model) && n > STORY_MAX;
    if capped {
        n = STORY_MAX;
    }
    let made = (0..n)
        .filter(|&i| {
            let (xy, heading) = spot(p, i);
            let z = crate::spawn::ground_z(g, xy[0], xy[1], p[2] + 3.0).map_or(p[2], |z| z + 1.0);
            let setup = |ped: [u64; 2], _| {
                native(TASK_STAND_STILL, &[ped[0], ped[1], 0xffff_ffff]);
                native(SET_PED_KEEP_TASK, &[ped[0], ped[1], 1]);
                if native(IS_PED_A_COP, &ped).is_some_and(|r| r[0] & 0xff != 0) {
                    armed(ped, "lo_mission_default_assault");
                } else {
                    let_go(ped);
                }
            };
            create(g, model, [xy[0], xy[1], z], heading, setup).inspect(|(ped, _)| {
                log!("people: {name} {ped:x?}");
                *LAST.lock().unwrap() = Some(*ped);
            })
            .is_some()
        })
        .count();
    if capped {
        format!("spawned {made}/{n} {name} (story characters: {STORY_MAX} at a time, they are heavy)")
    } else {
        format!("spawned {made}/{n} {name}")
    }
}

fn armed(ped: [u64; 2], loadout: &str) {
    native(GIVE_WEAPON_COLLECTION, &[ped[0], ped[1], h(loadout), h("loadout")]);
    draw(ped);
    let_go(ped);
}

fn draw(ped: [u64; 2]) {
    if let Some(w) = native(GET_BEST_PED_WEAPON, &[ped[0], ped[1], 0, 1]).map(|r| r[0] & 0xffff_ffff).filter(|&w| w != 0) {
        native(SET_CURRENT_PED_WEAPON, &[ped[0], ped[1], w, 1, 0, 0, 0, 4]);
    }
}

fn let_go(ped: [u64; 2]) {
    let mut e = ped;
    native(SET_PED_AS_NO_LONGER_NEEDED, &[e.as_mut_ptr() as u64]);
}

fn guard(ped: [u64; 2], me: [u64; 2]) {
    let e = |id: u64, rest: &[u64]| {
        let mut c = vec![ped[0], ped[1]];
        c.extend_from_slice(rest);
        native(id, &c);
    };
    e(0xF7D1_A791_23E6_3D77, &[1, 1]);
    e(0x3AF3_ADE1_3DC2_D490, &[0]);
    e(0xF06F_2889_9500_4337, &[0]);
    e(0x9BA0_14F6_206A_6627, &[4]);
    e(0x9B68_CBAF_97FB_C591, &[h("militaryaccuracy")]);
    e(0x6590_6998_C42C_E8FF, &[h("aggressive")]);
    e(0xC94D_0257_389D_D3F2, &[2]);
    e(0x6DD4_FCE4_5896_28AC, &[0, 0]);
    e(0xEE48_4EF5_2885_1B79, &[f(2.0)]);
    e(0x7D62_226D_37F5_8B53, &[h("rel_player_ally")]);
    if bisect(1) {
        e(SET_PED_COMBAT_ATTRIBUTES, &[7, 1]);
        e(SET_PED_COMBAT_ATTRIBUTES, &[8, 0]);
    }
    e(0x9268_240B_6075_56B2, &[0]);
    e(0x7407_071E_2640_1238, &[0]);
    for seg in 0..4 {
        e(0xEA8C_9C6A_E5A5_C392, &[seg, 1]);
    }
    native(0xC753_288C_9B02_4633, &[me[0], me[1], ped[0], ped[1], 1, 0]);
    e(0x5002_B783_FE5F_3AED, &[0xE0D2_835F]);
    let group = native(0x4B18_598A_0E9D_1ECC, &me).map_or([0, 0], |r| [r[0], r[1]]);
    native(0x4E6F_915D_5756_A313, &[group[0], group[1], 1]);
    e(0x4C0D_B9B8_D1D0_BDBF, &[group[0], group[1], 1]);
    e(0xBF11_3FA5_B6CE_F325, &[1]);
    for enemy in ["rel_player_enemy", "hates_player"] {
        native(SET_RELATIONSHIP_BETWEEN_GROUPS, &[5, h("rel_player_ally"), h(enemy)]);
        native(SET_RELATIONSHIP_BETWEEN_GROUPS, &[5, h(enemy), h("rel_player_ally")]);
    }
}

const SET_PED_COMBAT_ATTRIBUTES: u64 = 0xF86A_1FE6_6088_6B8C;
const SET_PED_CONFIG_FLAG: u64 = 0x40BE_3B9C_E6EC_01B3;
const GET_PLAYER_INDEX: u64 = 0x26A8_372B_B81C_7A4F;
const GET_PLAYER_WANTED_LEVEL: u64 = 0xF674_0262_543A_CD06;
const GET_PLAYER_TARGET_ENTITY: u64 = 0x6637_598F_5199_C222;
const GET_ENTITY_PLAYER_IS_FREE_AIMING_AT: u64 = 0xF47C_F152_597E_83EE;
const GET_MELEE_TARGET_FOR_PED: u64 = 0xED68_02C6_E75C_1611;
const IS_PED_SHOOTING: u64 = 0x32F8_0E5E_CB9E_97D7;
const HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY: u64 = 0xEEBC_5379_8491_8413;
const IS_ENTITY_A_PED: u64 = 0xD225_B15A_307E_896E;
const TASK_COMBAT_HATED_TARGETS: u64 = 0x5D64_2A68_7E7D_4A9E;

static TARGET: Mutex<Option<[u64; 2]>> = Mutex::new(None);
static COP_HATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn cop_hate(on: bool) {
    let r = if on { 5 } else { 3 };
    native(SET_RELATIONSHIP_BETWEEN_GROUPS, &[r, h("rel_player_ally"), h("cop")]);
    native(SET_RELATIONSHIP_BETWEEN_GROUPS, &[r, h("cop"), h("rel_player_ally")]);
    COP_HATE.store(on, Ordering::Relaxed);
}

pub static BISECT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(3 | 16);
fn bisect(bit: u8) -> bool {
    BISECT.load(Ordering::Relaxed) & bit != 0
}

pub static COMBAT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn combat_tick(guards: &[[u64; 2]]) {
    if !COMBAT_ON.load(Ordering::Relaxed) {
        return;
    }
    let yes = |id: u64, args: &[u64]| native(id, args).is_some_and(|r| r[0] & 0xff != 0);
    let alive = |p: [u64; 2]| p[0] != 0 && yes(DOES_ENTITY_EXIST, &p) && !yes(IS_PED_DEAD_OR_DYING, &[p[0], p[1], 1]);
    let on_foot = |p: [u64; 2]| native(GET_VEHICLE_PED_IS_USING, &[p[0], p[1], 0]).is_some_and(|r| r[0] == 0);
    let fighting = |p: [u64; 2]| matches!(native(GET_SCRIPT_TASK_STATUS, &[p[0], p[1], 0x15, 0]).map(|r| r[0] as u32), Some(0 | 1));
    let Some(me) = native(PLAYER_PED_ID, &[]).map(|r| [r[0], r[1]]) else { return };
    let ready: Vec<[u64; 2]> = guards.iter().copied().filter(|&g| alive(g) && on_foot(g)).collect();

    let wanted = native(GET_PLAYER_WANTED_LEVEL, &me).is_some_and(|r| r[0] as u32 as i32 > 0);
    if wanted != COP_HATE.load(Ordering::Relaxed) {
        cop_hate(wanted);
        for g in &ready {
            if wanted {
                native(TASK_COMBAT_HATED_TARGETS, &[g[0], g[1], 0, 0, f(100.0), 0xffff_ffff, 0, 0, 0, f(-1.0)]);
            } else if fighting(*g) {
                native(CLEAR_PED_TASKS, &[g[0], g[1], 1, 0]);
            }
        }
        log!("people: guards {} the police", if wanted { "fight" } else { "stop fighting" });
    }

    let pid = native(GET_PLAYER_INDEX, &[]).map_or(0, |r| r[0] & 0xffff_ffff);
    let aimed = |id: u64| {
        let mut buf = [0u64; 2];
        yes(id, &[pid, buf.as_mut_ptr() as u64]).then_some(buf).filter(|b| b[0] != 0)
    };
    let target = (if bisect(16) { aimed(GET_ENTITY_PLAYER_IS_FREE_AIMING_AT).or_else(|| aimed(GET_PLAYER_TARGET_ENTITY)) } else { None })
        .or_else(|| native(GET_MELEE_TARGET_FOR_PED, &me).map(|r| [r[0], r[1]]))
        .filter(|&t| t[0] != 0 && t != me && !guards.contains(&t) && yes(IS_ENTITY_A_PED, &t) && alive(t))
        .filter(|&t| crate::toggles::is_on(crate::toggles::GUARD_AIM) || yes(IS_PED_SHOOTING, &me) || yes(HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY, &[t[0], t[1], me[0], me[1], 1, 1]));
    let mut last = TARGET.lock().unwrap();
    if last.is_some_and(|t| !alive(t)) {
        *last = None;
    }
    if let Some(t) = target
        && *last != Some(t)
    {
        let sent: Vec<i32> = ready.iter().map(|&g| attack(g, t, 0)).collect();
        log!("people: guards at the player's target {t:x?}: {sent:?}");
        *last = Some(t);
    }
}

pub fn combat_end() {
    if COP_HATE.load(Ordering::Relaxed) {
        cop_hate(false);
    }
    *TARGET.lock().unwrap() = None;
}

const GUARD_LOADOUTS: [&str; 5] = [
    "lo_mission_default_assault",
    "lo_mission_default_smg_tactical",
    "lo_mission_default_shotgun_pump",
    "lo_coa_ship_sniper",
    "lo_air_final_kordell_heavy",
];

pub static SQUAD_MIX: AtomicUsize = AtomicUsize::new(0);
const MANDY_VICKI: [(u64, &str); 2] = [(0x9546_0bfd_b390_7738, "cs_mandy"), (0x6307_3d1e_e4a0_783a, "cs_vicki")];

pub fn squad_label() -> String {
    match SQUAD_MIX.load(Ordering::Relaxed) % 2 {
        0 => format!("{}: {}", tr("Bodyguards"), model_name()),
        _ => format!("{}: Mandy & Vicki", tr("Bodyguards")),
    }
}

pub fn guard_size() -> usize {
    GUARD_SIZES[GUARD_COUNT.load(Ordering::Relaxed) % GUARD_SIZES.len()]
}

pub fn guard_count_label() -> String {
    format!("{}: {}", tr("Guards"), guard_size())
}

pub fn cycle_guard_count() -> String {
    GUARD_COUNT.store((GUARD_COUNT.load(Ordering::Relaxed) + 1) % GUARD_SIZES.len(), Ordering::Relaxed);
    guard_count_label()
}

pub fn prev_guard_count() -> String {
    GUARD_COUNT.store((GUARD_COUNT.load(Ordering::Relaxed) + GUARD_SIZES.len() - 1) % GUARD_SIZES.len(), Ordering::Relaxed);
    guard_count_label()
}

pub fn reset_picks() {
    *MODEL.lock().unwrap() = (0, String::new());
    COUNT.store(0, Ordering::Relaxed);
    GUARD_COUNT.store(3, Ordering::Relaxed);
    SQUAD_MIX.store(0, Ordering::Relaxed);
    NEAR_ACT.store(0, Ordering::Relaxed);
}

pub fn cycle_squad() -> String {
    SQUAD_MIX.fetch_add(1, Ordering::Relaxed);
    squad_label()
}

pub fn bodyguards(g: &Game) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    if has_guards() {
        dismiss(g);
    }
    let mix = SQUAD_MIX.load(Ordering::Relaxed) % 2 == 1;
    let chosen = match ped_model() {
        Ok(m) => m,
        Err(e) if !mix => return e,
        Err(_) => (0, String::new()),
    };
    let mut made = 0;
    for i in 0..guard_size() {
        let ((model, name), nth) = if mix { ((MANDY_VICKI[i % 2].0, MANDY_VICKI[i % 2].1.to_string()), i / 2) } else { (chosen.clone(), i) };
        let (xy, heading) = spot(p, i);
        let z = crate::spawn::ground_z(g, xy[0], xy[1], p[2] + 3.0).map_or(p[2], |z| z + 1.0);
        if let Some((ped, thread)) = create(g, model, [xy[0], xy[1], z], heading, guard) {
            log!("people: bodyguard {name} {ped:x?} (thread {thread})");
            passenger_index(ped, thread, i);
            crate::outfit::wear_outfit(g, ped, model, nth);
            let l = GUARD_LOADOUTS[i % GUARD_LOADOUTS.len()];
            loadout(g, ped, l);
            crate::scriptthread::call(move || draw(ped));
            log!("people: guard {i} {l}");
            crate::outfit::new_guard(g, ped);
            let mut gs = GUARDS.lock().unwrap();
            gs.0.push(ped);
            gs.1 = thread;
            made += 1;
        }
    }
    RIDE.lock().unwrap().game = Some(*g);
    format!("{made} {}", squad_label().to_lowercase())
}

fn loadout(g: &Game, ped: [u64; 2], name: &str) {
    let l = h(name);
    let r = crate::scriptspawn::run_task(g, has_int_task, INT_TASK, GIVE_LOADOUT, move |token| vec![ped[0], ped[1], l, h("LoadOut"), 0, u64::from(token)]);
    log!("people: loadout {name} -> {:x?}", r.map(|x| x.0));
}

fn draw_armed(ped: [u64; 2]) -> bool {
    (0..20).any(|_| {
        crate::nap(std::time::Duration::from_millis(100));
        crate::scriptthread::call(move || {
            draw(ped);
            native(IS_PED_ARMED, &[ped[0], ped[1], 7]).is_some_and(|r| r[0] & 0xff != 0)
        }) == Some(true)
    })
}

fn attack(ped: [u64; 2], target: [u64; 2], fl: u64) -> i32 {
    native(REGISTER_TARGET, &[ped[0], ped[1], target[0], target[1], 1]);
    native(TASK_COMBAT_PED, &[ped[0], ped[1], target[0], target[1], fl, 0, 0xffff_ffff, 0]);
    native(GET_SCRIPT_TASK_STATUS, &[ped[0], ped[1], 0x15, 0]).map_or(-1, |r| r[0] as u32 as i32)
}

pub fn enemy(g: &Game, ahead: f32) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let Some(model) = nearby_model(g, me, p) else { return "nobody around to copy".into() };
    let fw = read::<[f32; 2]>(me + 0x50).unwrap_or([0.0, 1.0]);
    let (x, y) = (p[0] + fw[0] * ahead, p[1] + fw[1] * ahead);
    let z = crate::spawn::ground_z(g, x, y, p[2] + 3.0).map_or(p[2], |z| z + 1.0);
    let Some((ped, thread)) = create(g, model, [x, y, z], 0.0, hostile) else { return "no enemy".into() };
    loadout(g, ped, "lo_mission_default_assault");
    let st = crate::scriptthread::call_in(thread, has_ped_task, std::time::Duration::from_secs(5), move || {
        let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
        attack(ped, me, 0)
    });
    let armed = draw_armed(ped);
    format!("enemy {:x} {:x} armed {armed} status {:?}", ped[0], ped[1], st.map(|x| x.0))
}

fn hostile(ped: [u64; 2], _: [u64; 2]) {
    native(SET_ENTITY_AS_MISSION_ENTITY, &[ped[0], ped[1], 1, 1]);
    native(SET_PED_RELATIONSHIP_GROUP_HASH, &[ped[0], ped[1], h("rel_player_enemy")]);
    native(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[ped[0], ped[1], 1]);
    native(0x8371_2836_8F5D_2EEC, &[ped[0], ped[1], 0, 0]);
    native(0xC94D_0257_389D_D3F2, &[ped[0], ped[1], 2]);
    native(SET_PED_COMBAT_INFO, &[ped[0], ped[1], h("aggressive")]);
}

const ENEMY_RANGE: f32 = 50.0;

pub fn spawn_enemies(g: &Game) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let (mut model, mut name) = match ped_model() {
        Ok(m) => m,
        Err(e) => return e,
    };
    let n = COUNTS[COUNT.load(Ordering::Relaxed) % COUNTS.len()];
    let n = if is_story(g, model) { n.min(STORY_MAX) } else { n };
    let turn = (crate::spawn::random() % 360) as f32;
    let mut peds = Vec::new();
    for i in 0..n {
        let a = (turn + i as f32 * 360.0 / n as f32).to_radians();
        let r = ENEMY_RANGE + (crate::spawn::random() % 9) as f32 - 4.0;
        let (x, y) = (p[0] + r * a.cos(), p[1] + r * a.sin());
        let z = crate::spawn::ground_z(g, x, y, p[2] + 10.0).map_or(p[2], |z| z + 1.0);
        let heading = (p[1] - y).atan2(p[0] - x).to_degrees() - 90.0;
        let Some((ped, thread)) = create(g, model, [x, y, z], heading, hostile) else { continue };
        if peds.is_empty() && crate::scriptthread::call(move || native(IS_PED_A_COP, &ped).is_some_and(|r| r[0] & 0xff != 0)) == Some(true) {
            delete(ped);
            let Some(k) = nearby_model(g, me, p) else { return format!("{name} is law (won't attack) and nobody around to copy") };
            (model, name) = (k, "a local (law won't attack)".into());
            let Some(made) = create(g, model, [x, y, z], heading, hostile) else { continue };
            peds.push((made.0, made.1, i));
            continue;
        }
        peds.push((ped, thread, i));
    }
    for &(ped, _, i) in &peds {
        loadout(g, ped, GUARD_LOADOUTS[i % GUARD_LOADOUTS.len()]);
    }
    for &(ped, thread, _) in &peds {
        crate::scriptthread::call_in(thread, has_ped_task, std::time::Duration::from_secs(5), move || {
            let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
            attack(ped, me, 0);
            native(SET_PED_KEEP_TASK, &[ped[0], ped[1], 1]);
        });
    }
    for _ in 0..20 {
        crate::nap(std::time::Duration::from_millis(100));
        let list: Vec<[u64; 2]> = peds.iter().map(|x| x.0).collect();
        crate::scriptthread::call(move || list.iter().for_each(|&ped| draw(ped)));
    }
    for &(ped, thread, _) in &peds {
        crate::scriptthread::call_in(thread, has_ped_task, std::time::Duration::from_secs(5), move || let_go(ped));
        log!("people: enemy {name} {ped:x?}");
    }
    format!("{} of {n} enemies ({name}) ~{ENEMY_RANGE:.0} m away", peds.len())
}

pub fn fight(peds: Vec<[u64; 2]>, target: Option<[u64; 2]>) -> usize {
    crate::scriptthread::call_in(0, has_ped_task, std::time::Duration::from_secs(5), move || {
        peds.iter()
            .filter(|p| native(DOES_ENTITY_EXIST, &p[..]).is_some_and(|r| r[0] & 0xff != 0))
            .inspect(|p| match target {
                Some(t) => {
                    native(0xF845_3B7B_0E99_1B7B, &[p[0], p[1], t[0], t[1], 0, 0, 0xffff_ffff, 0]);
                }
                None => {
                    native(0x5D64_2A68_7E7D_4A9E, &[p[0], p[1], 0, 0, f(100.0), 0xffff_ffff, 0, 0, 0, f(-1.0)]);
                }
            })
            .count()
    })
    .map_or(0, |r| r.0)
}

pub fn delete(ped: [u64; 2]) -> String {
    let r = crate::scriptthread::call_in(0, has_ped_task, std::time::Duration::from_secs(5), move || {
        let mut e = ped;
        native(SET_ENTITY_AS_MISSION_ENTITY, &[e[0], e[1], 1, 1]);
        native(DELETE_PED, &[e.as_mut_ptr() as u64]);
        native(DOES_ENTITY_EXIST, &ped).is_some_and(|r| r[0] & 0xff != 0)
    });
    format!("{:?}", r.map(|(still, t)| if still { format!("still there (thread {t})") } else { "deleted".into() }))
}

pub fn dismiss(_g: &Game) -> String {
    let (list, _) = std::mem::take(&mut *GUARDS.lock().unwrap());
    RIDE.lock().unwrap().cars.clear();
    crate::scriptthread::call(combat_end);
    let r = crate::scriptthread::call_in(0, has_ped_task, std::time::Duration::from_secs(5), move || {
        let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
        let mut list = list;
        for p in group_members(me) {
            if !list.contains(&p) {
                list.push(p);
            }
        }
        let n = list.len();
        for ped in list {
            if native(DOES_ENTITY_EXIST, &ped).is_none_or(|r| r[0] & 0xff == 0) {
                continue;
            }
            native(0xF304_3095_112D_FF9F, &[me[0], me[1], ped[0], ped[1], 1, 1]);
            native(0x8D79_96B6_1B2A_921B, &[ped[0], ped[1], 0xE0D2_835F]);
            native(0xBF11_3FA5_B6CE_F325, &[ped[0], ped[1], 0]);
            native(SET_ENTITY_AS_MISSION_ENTITY, &[ped[0], ped[1], 1, 1]);
            let mut e = ped;
            native(DELETE_PED, &[e.as_mut_ptr() as u64]);
        }
        n
    });
    match r {
        Some((n, _)) => format!("{n} bodyguards dismissed"),
        None => "could not reach the bodyguards' script".into(),
    }
}

fn group_members(me: [u64; 2]) -> Vec<[u64; 2]> {
    let Some(group) = native(GET_PED_GROUP_INDEX, &me).map(|r| [r[0], r[1]]) else { return Vec::new() };
    let (mut leader, mut size) = ([0u64; 2], [0u64; 2]);
    native(GET_GROUP_SIZE, &[group[0], group[1], leader.as_mut_ptr() as u64, size.as_mut_ptr() as u64]);
    (0..(size[0] as u32).min(16))
        .filter_map(|i| native(GET_PED_AS_GROUP_MEMBER, &[group[0], group[1], u64::from(i)]).map(|r| [r[0], r[1]]))
        .filter(|p| p[0] != 0 && *p != me)
        .collect()
}

fn bury_dead() {
    let dead: Vec<[u64; 2]> = GUARDS.lock().unwrap().0.iter().copied().filter(|p| {
        native(DOES_ENTITY_EXIST, p).is_none_or(|r| r[0] & 0xff == 0) || native(IS_PED_DEAD_OR_DYING, &[p[0], p[1], 1]).is_some_and(|r| r[0] & 0xff != 0)
    }).collect();
    if dead.is_empty() {
        return;
    }
    GUARDS.lock().unwrap().0.retain(|p| !dead.contains(p));
    for mut p in dead {
        native(SET_PED_AS_NO_LONGER_NEEDED, &[p.as_mut_ptr() as u64]);
    }
}

pub fn give_one(g: &Game, w: u32, preset: u32, last: u64) -> Option<u64> {
    let r = crate::scriptspawn::run_task(g, has_int_task, INT_TASK, GIVE_WEAPON, move |token| {
        let me = native(PLAYER_PED_ID, &[]).map_or([0, 0], |r| [r[0], r[1]]);
        vec![me[0], me[1], 0, 0, u64::from(w) | u64::from(preset) << 32, 0xffff_ffff_0000_0002, h("default") << 32, last, 0, u64::from(token)]
    });
    log!("people: give {w:08x} preset {preset:08x} -> {:x?}", r.map(|x| x.0));
    r.map(|x| x.0[0])
}

pub fn equip(w: u32) -> Option<()> {
    crate::scriptthread::call(move || {
        let me = native(PLAYER_PED_ID, &[])?;
        native(SET_CURRENT_PED_WEAPON, &[me[0], me[1], u64::from(w), 1, 0, 0, 0, 4]).map(|_| ())
    })
    .flatten()
}

pub fn give_weapons(g: &Game) -> String {
    let owns = |w: u32| {
        crate::scriptthread::call(move || {
            let me = native(PLAYER_PED_ID, &[])?;
            Some(native(HAS_PED_GOT_WEAPON, &[me[0], me[1], u64::from(w), 0xffff_ffff, 0])?[0] & 0xff != 0)
        })
        .flatten()
        .unwrap_or(true)
    };
    let mut given = 0;
    for w in WEAPONS.into_iter().filter(|&w| !owns(w)) {
        if LONG.contains(&w)
            && let Some(&k) = LONG.iter().find(|&&k| !WEAPONS.contains(&k) && owns(k))
        {
            equip(k);
            crate::nap(std::time::Duration::from_millis(800));
        }
        given += usize::from(give_one(g, w, 0, 2 << 32).is_some_and(|r| r != 0));
    }
    let owned = crate::scriptthread::call(|| {
        let Some(me) = native(PLAYER_PED_ID, &[]) else { return 0 };
        let mut n = 0;
        for w in WEAPONS.map(u64::from) {
            if native(HAS_PED_GOT_WEAPON, &[me[0], me[1], w, 0xffff_ffff, 0]).is_none_or(|r| r[0] & 0xff == 0) {
                continue;
            }
            n += 1;
            let ty = native(GET_PED_AMMO_TYPE_FROM_WEAPON, &[me[0], me[1], w]).map_or(0, |r| r[0] & 0xffff_ffff);
            let mut max = 0u64;
            native(GET_MAX_AMMO, &[me[0], me[1], &raw mut max as u64, w]);
            if ty != 0 && max as u32 as i32 > 0 {
                native(SET_PED_AMMO_BY_TYPE, &[me[0], me[1], ty, max & 0xffff_ffff, 0x4EB1_D11A]);
            }
        }
        n
    })
    .unwrap_or(0);
    log!("people: weapons given {given}, owned {owned}/{}", WEAPONS.len());
    format!("{owned}/{} weapons, ammo full", WEAPONS.len())
}

pub const NEAR_ACTIONS: [&str; 8] = ["Freeze", "Invincible", "Flee", "Calm", "Angry", "Release", "Take clothes off", "Put clothes back"];
pub static NEAR_ACT: AtomicUsize = AtomicUsize::new(0);
const NEAR_RADIUS: f32 = 30.0;
const FREEZE_ENTITY_POSITION: u64 = 0x294E_68AB_8261_0485;
const SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
const CLEAR_PED_TASKS: u64 = 0xE950_0D32_1E10_C3ED;
const TASK_STAND_STILL: u64 = 0x126C_E6A6_6E64_1EC1;
const TASK_FLEE_PED: u64 = 0x9202_8316_02BA_E8A5;
const SET_PED_KEEP_TASK: u64 = 0xF043_FD10_68E2_C789;
const SET_BLOCKING_OF_NON_TEMPORARY_EVENTS: u64 = 0x9268_240B_6075_56B2;
const SET_PED_RELATIONSHIP_GROUP_HASH: u64 = 0x7D62_226D_37F5_8B53;
const TASK_WANDER_STANDARD: u64 = 0xD8B0_95E4_4463_1F88;
const SET_PED_COMBAT_INFO: u64 = 0x6590_6998_C42C_E8FF;
const TASK_COMBAT_PED: u64 = 0xF845_3B7B_0E99_1B7B;
const IS_PED_DEAD_OR_DYING: u64 = 0x7736_AFC7_CCE8_2124;
const IS_PED_HUMAN: u64 = 0x566D_8862_467F_F9E2;

pub fn near_label() -> String {
    format!("{}: {}", tr("Nearby people"), tr(NEAR_ACTIONS[NEAR_ACT.load(Ordering::Relaxed) % NEAR_ACTIONS.len()]))
}

pub fn cycle_near() -> String {
    NEAR_ACT.store((NEAR_ACT.load(Ordering::Relaxed) + 1) % NEAR_ACTIONS.len(), Ordering::Relaxed);
    near_label()
}

pub fn act_on_nearby(g: &Game) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let peds = peds_near(g, me, p, NEAR_RADIUS);
    let (base, act) = (g.base, NEAR_ACT.load(Ordering::Relaxed) % NEAR_ACTIONS.len());
    if act == 6 && crate::outfit::no_nudity() {
        return crate::outfit::NO_NUDITY.into();
    }
    if act >= 6 {
        return clothes_nearby(g, peds, act == 6);
    }
    let n = crate::scriptthread::call(move || {
        let Some(r) = native(PLAYER_PED_ID, &[]) else { return 0 };
        let me = [r[0], r[1]];
        let mut n = 0;
        for e in peds {
            let ped = crate::scriptthread::handle_of(base, e);
            let yes = |id: u64, rest: &[u64]| native(id, &[&ped[..], rest].concat()).is_some_and(|r| r[0] & 0xff != 0);
            if ped[0] == 0 || !yes(DOES_ENTITY_EXIST, &[]) || yes(IS_PED_DEAD_OR_DYING, &[1]) || !yes(IS_PED_HUMAN, &[]) {
                continue;
            }
            let c = |id: u64, rest: &[u64]| {
                native(id, &[&ped[..], rest].concat());
            };
            match act {
                0 => c(FREEZE_ENTITY_POSITION, &[1]),
                1 => c(SET_ENTITY_INVINCIBLE, &[1]),
                2 => {
                    c(CLEAR_PED_TASKS, &[1, 0]);
                    c(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[0]);
                    c(TASK_FLEE_PED, &[me[0], me[1], 5, 0]);
                    c(SET_PED_KEEP_TASK, &[1]);
                }
                3 => {
                    c(SET_PED_RELATIONSHIP_GROUP_HASH, &[h("rel_player_like")]);
                    c(CLEAR_PED_TASKS, &[1, 0]);
                    c(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[1]);
                    c(TASK_WANDER_STANDARD, &[f(40000.0), 0]);
                    c(SET_PED_KEEP_TASK, &[1]);
                }
                4 => {
                    c(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[0]);
                    c(SET_PED_RELATIONSHIP_GROUP_HASH, &[h("rel_player_enemy")]);
                    c(SET_PED_COMBAT_INFO, &[h("aggressive")]);
                    c(TASK_COMBAT_PED, &[me[0], me[1], 0, 0, 0xffff_ffff, 0]);
                    c(SET_PED_KEEP_TASK, &[1]);
                }
                _ => {
                    c(FREEZE_ENTITY_POSITION, &[0]);
                    c(SET_ENTITY_INVINCIBLE, &[0]);
                    c(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[0]);
                    c(SET_PED_KEEP_TASK, &[0]);
                }
            }
            n += 1;
        }
        n
    })
    .unwrap_or(0);
    log!("people: {} on {n} nearby", NEAR_ACTIONS[act]);
    format!("{}: {n} people within {NEAR_RADIUS:.0} m", NEAR_ACTIONS[act])
}

fn clothes_nearby(g: &Game, peds: Vec<u64>, off: bool) -> String {
    let base = g.base;
    let live = crate::scriptthread::call(move || {
        peds.into_iter()
            .map(|e| (e, crate::scriptthread::handle_of(base, e)))
            .filter(|(_, h)| {
                let yes = |id: u64, rest: &[u64]| native(id, &[&h[..], rest].concat()).is_some_and(|r| r[0] & 0xff != 0);
                h[0] != 0 && yes(DOES_ENTITY_EXIST, &[]) && !yes(IS_PED_DEAD_OR_DYING, &[1]) && yes(IS_PED_HUMAN, &[])
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    let (mut who, mut n) = (0, 0);
    for (e, h) in live {
        let k = if off { crate::outfit::undress(g, e, h) } else { crate::outfit::dress_back(g, h) };
        who += usize::from(k > 0);
        n += k;
    }
    log!("people: clothes {} {n} pieces, {who} people", if off { "off" } else { "on" });
    format!("{n} pieces {} on {who} people within {NEAR_RADIUS:.0} m", if off { "off" } else { "back" })
}

pub fn nearby_state(g: &Game, r: f32) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let peds = peds_near(g, me, p, r);
    let base = g.base;
    crate::scriptthread::call(move || {
        let Some(m) = native(PLAYER_PED_ID, &[]) else { return String::new() };
        peds.iter()
            .map(|&e| {
                let h = crate::scriptthread::handle_of(base, e);
                let int = |id: u64, rest: &[u64]| native(id, &[&h[..], rest].concat()).map_or(-1, |r| r[0] as u32 as i32);
                let q = crate::game::world_position(e).unwrap_or([0.0; 3]);
                format!(
                    "{e:#x} {:.1} m at {:.1},{:.1} hp {} flee {} combat {}",
                    (q[0] - p[0]).hypot(q[1] - p[1]), q[0], q[1],
                    int(0x158C_3F08_7DC9_7878, &[]),
                    int(0xC7E0_7B7D_4433_1FF4, &[]) & 0xff,
                    int(0x9959_D871_B7A6_0E03, &[m[0], m[1]]) & 0xff
                )
            })
            .collect::<Vec<_>>()
            .join("
")
    })
    .unwrap_or_default()
}

const GET_SCRIPT_TASK_STATUS: u64 = 0x79CD_772A_880E_4147;
const REGISTER_TARGET: u64 = 0x05CB_045D_D0DA_2651;
const IS_PED_ACTIVE: u64 = 0x2E73_1502_7B8A_AD03;
const IS_PED_IN_COMBAT: u64 = 0x9959_D871_B7A6_0E03;
const GET_ENTITY_HEALTH: u64 = 0x158C_3F08_7DC9_7878;

pub fn order_probe(ped: [u64; 2], target: [u64; 2], fl: u64) -> String {
    let first = crate::scriptthread::call_in(0, has_ped_task, std::time::Duration::from_secs(5), move || {
        let st = || native(GET_SCRIPT_TASK_STATUS, &[ped[0], ped[1], 0x15, 0]).map_or(-1, |r| r[0] as u32 as i32);
        let active = native(IS_PED_ACTIVE, &[ped[0], ped[1], 1026]).map_or(-1, |r| r[0] as u32 as i32 & 0xff);
        let before = st();
        native(REGISTER_TARGET, &[ped[0], ped[1], target[0], target[1], 1]);
        native(TASK_COMBAT_PED, &[ped[0], ped[1], target[0], target[1], fl, 0, 0xffff_ffff, 0]);
        format!("active {active} status before {before} after {}", st())
    });
    let mut out = format!("{:?}", first.map(|x| x.0));
    for _ in 0..8 {
        crate::nap(std::time::Duration::from_millis(250));
        let s = crate::scriptthread::call(move || {
            let i = |id: u64, rest: &[u64]| native(id, &[&ped[..], rest].concat()).map_or(-1, |r| r[0] as u32 as i32);
            format!("{}/{}/{}", i(GET_SCRIPT_TASK_STATUS, &[0x15, 0]), i(IS_PED_IN_COMBAT, &target) & 0xff, i(GET_ENTITY_HEALTH, &[]))
        });
        out += &format!(" {}", s.unwrap_or_default());
    }
    out
}

pub fn guard_loadout(g: &Game, i: usize, name: &str) -> String {
    let Some(ped) = guards().get(i).copied() else { return "no such guard".into() };
    loadout(g, ped, name);
    let armed = draw_armed(ped);
    let best = crate::scriptthread::call(move || native(GET_BEST_PED_WEAPON, &[ped[0], ped[1], 0, 1]).map_or(0, |r| r[0] as u32));
    format!("guard {i} {name}: armed {armed} best {best:08x?}")
}

pub fn guard_weapons() -> String {
    let gs = guards();
    crate::scriptthread::call(move || {
        gs.iter()
            .map(|p| {
                draw(*p);
                let best = native(GET_BEST_PED_WEAPON, &[p[0], p[1], 0, 1]).map_or(0, |r| r[0] as u32);
                let armed = native(IS_PED_ARMED, &[p[0], p[1], 7]).is_some_and(|r| r[0] & 0xff != 0);
                format!("{best:08x}/{}", u8::from(armed))
            })
            .collect::<Vec<_>>()
            .join(" ")
    })
    .unwrap_or_default()
}

const SET_PED_GROUP_MEMBER_PASSENGER_INDEX: u64 = 0x1394_30C3_F422_4726;
const TASK_ENTER_VEHICLE: u64 = 0xB92F_6357_3DF1_AF55;
const SET_PED_DRIVES_FOR_GROUP: u64 = 0x9985_AF28_452D_5CEE;
const TASK_VEHICLE_ESCORT: u64 = 0xA0CF_DBFF_F059_1B48;
const GET_VEHICLE_DOOR_LOCK_STATUS: u64 = 0xB0DB_962C_3798_02EB;
const SET_VEHICLE_ENGINE_ON: u64 = 0x3465_D187_49B3_05EB;
static WAITING: Mutex<Vec<([u64; 2], std::time::Instant)>> = Mutex::new(Vec::new());
const BOARD_WAIT: std::time::Duration = std::time::Duration::from_secs(6);
const GET_PED_IN_VEHICLE_SEAT: u64 = 0x8F49_AC99_44BF_22DD;
const SET_VEHICLE_HAS_BEEN_OWNED_BY_PLAYER: u64 = 0x12C6_863A_44A5_C057;
const SET_VEHICLE_IS_STOLEN: u64 = 0x200D_A365_93CD_037E;
const IS_VEHICLE_SEAT_FREE: u64 = 0x355B_131B_1FAD_3E4E;
const GET_SEAT_PED_IS_USING: u64 = 0xDDD5_FF1A_B189_34A8;
const GET_VEHICLE_MAX_NUMBER_OF_PASSENGERS: u64 = 0xEA19_D1F9_563A_A0E3;
const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
const IS_PED_IN_VEHICLE: u64 = 0xD864_4624_5C11_B5F8;
const ENTER_TASK: u64 = 0x30;
const ESCORT_TASK: u64 = 0xE6;
const CAR_RANGE: f32 = 40.0;
const DRIVER: u64 = 0xffff_ffff;

struct Claim {
    ped: [u64; 2],
    car: u64,
    driver: bool,
}

struct Ride {
    game: Option<Game>,
    next: Option<std::time::Instant>,
    cars: Vec<Claim>,
}

static RIDE: Mutex<Ride> = Mutex::new(Ride { game: None, next: None, cars: Vec::new() });

pub fn held_cars() -> Vec<u64> {
    RIDE.lock().map(|r| r.cars.iter().map(|c| c.car).collect()).unwrap_or_default()
}

fn passenger_index(ped: [u64; 2], thread: u64, i: usize) {
    if i < 5 {
        crate::scriptthread::call_in(thread, has_ped_task, std::time::Duration::from_secs(5), move || {
            native(SET_PED_GROUP_MEMBER_PASSENGER_INDEX, &[ped[0], ped[1], i as u64]);
            if bisect(2) {
                native(SET_PED_CONFIG_FLAG, &[ped[0], ped[1], 58, 1]);
            }
        });
    }
}

pub fn tick() {
    let Ok(mut ride) = RIDE.try_lock() else { return };
    let Some(g) = ride.game else { return };
    if ride.next.is_some_and(|t| std::time::Instant::now() < t) {
        return;
    }
    let Ok(gs) = GUARDS.try_lock() else { return };
    let guards = gs.0.clone();
    drop(gs);
    if guards.is_empty() {
        combat_end();
        *ride = Ride { game: None, next: None, cars: Vec::new() };
        return;
    }
    if !has_ped_task() {
        return;
    }
    ride.next = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
    bury_dead();
    escort(&g, &guards, &mut ride.cars);
    combat_tick(&guards);
}

fn release(ped: [u64; 2]) {
    native(CLEAR_PED_TASKS, &[ped[0], ped[1], 1, 0]);
    native(SET_PED_DRIVES_FOR_GROUP, &[ped[0], ped[1], 0]);
}

fn escort(g: &Game, guards: &[[u64; 2]], cars: &mut Vec<Claim>) {
    let yes = |id: u64, args: &[u64]| native(id, args).is_some_and(|r| r[0] & 0xff != 0);
    let int = |id: u64, args: &[u64]| native(id, args).map_or(-1, |r| r[0] as u32 as i32);
    let alive = |p: [u64; 2]| yes(DOES_ENTITY_EXIST, &p) && !yes(IS_PED_DEAD_OR_DYING, &[p[0], p[1], 1]);
    let inside = |p: [u64; 2], v: [u64; 2]| yes(IS_PED_IN_VEHICLE, &[p[0], p[1], v[0], v[1], 0, 0, 1]);
    let busy = |p: [u64; 2], task: u64| matches!(int(GET_SCRIPT_TASK_STATUS, &[p[0], p[1], task, 0]), 0 | 1);
    let enter = |p: [u64; 2], v: [u64; 2], seat: u64, flags: u64| {
        native(TASK_ENTER_VEHICLE, &[p[0], p[1], v[0], v[1], 20000, seat, f(2.0), flags]);
    };
    let Some(me) = native(PLAYER_PED_ID, &[]).map(|r| [r[0], r[1]]) else { return };
    let Some(pv) = native(GET_VEHICLE_PED_IS_USING, &[me[0], me[1], 0]).map(|r| [r[0], r[1]]).filter(|v| v[0] != 0) else {
        cars.drain(..).filter(|c| alive(c.ped)).for_each(|c| release(c.ped));
        return;
    };
    let Some(p) = native(crate::scriptthread::GET_ENTITY_COORDS, &[me[0], me[1], 0]).map(|r| crate::scriptthread::to_v3(&r)) else { return };
    let base = g.base;
    let near: Vec<(u64, [u64; 2], f32)> = crate::spawn::vehicles_near(g, [p[0], p[1]], 80.0)
        .into_iter()
        .filter_map(|v| Some((v, crate::scriptthread::handle_of(base, v), crate::game::world_position(v).map(|q| (q[0] - p[0]).hypot(q[1] - p[1]))?)))
        .collect();
    let handle = |car: u64| near.iter().find(|n| n.0 == car).map(|n| n.1);
    let drivable = |v: [u64; 2]| yes(crate::scriptthread::IS_VEHICLE_DRIVEABLE, &[v[0], v[1], 0, 0]);
    cars.retain(|c| {
        let ok = alive(c.ped) && handle(c.car).is_some_and(|h| h != pv && drivable(h));
        if !ok && alive(c.ped) {
            release(c.ped);
        }
        ok
    });
    let driven: Vec<u64> = cars.iter().filter(|c| c.driver).map(|c| c.car).collect();
    cars.retain(|c| {
        let ok = c.driver || driven.contains(&c.car);
        if !ok {
            release(c.ped);
        }
        ok
    });
    let seats = int(GET_VEHICLE_MAX_NUMBER_OF_PASSENGERS, &pv).max(0) as u64;
    let free = (0..seats).filter(|&s| yes(IS_VEHICLE_SEAT_FREE, &[pv[0], pv[1], s])).count();
    let occupants: Vec<[u64; 2]> = (0..seats.max(1)).filter_map(|st| native(GET_PED_IN_VEHICLE_SEAT, &[pv[0], pv[1], st]).map(|r| [r[0], r[1]])).filter(|p| p[0] != 0).collect();
    let seated = |p: [u64; 2], _v: [u64; 2]| occupants.iter().any(|o| o[1] == p[1]);
    let waiting: Vec<[u64; 2]> = guards.iter().copied().filter(|&gd| !cars.iter().any(|c| c.ped == gd) && alive(gd) && !seated(gd, pv)).collect();
    let now = std::time::Instant::now();
    let mut since = WAITING.lock().unwrap();
    since.retain(|(p, _)| waiting.contains(p));
    for &gd in &waiting {
        if !since.iter().any(|(p, _)| *p == gd) {
            since.push((gd, now));
        }
    }
    let gave_up = |gd: &[u64; 2]| since.iter().any(|(p, t)| p == gd && now.duration_since(*t) > BOARD_WAIT);
    let seatless: Vec<[u64; 2]> = waiting.iter().enumerate().filter(|(i, gd)| *i >= free || gave_up(gd)).map(|(_, gd)| *gd).collect();
    drop(since);
    for gd in seatless {
        let shared = cars.iter().filter(|c| c.driver).map(|c| c.car).find(|&car| !cars.iter().any(|c| !c.driver && c.car == car));
        if let Some((car, h)) = shared.and_then(|car| Some((car, handle(car)?))) {
            enter(gd, h, 0, 1);
            cars.push(Claim { ped: gd, car, driver: false });
            log!("people: guard {gd:x?} rides in another guard's car");
            continue;
        }
        let tracker = |v: u64| crate::spawn::has_item_here(g, v, crate::spawn::ADVANCED_TRACKER);
        let lock = |v: [u64; 2]| match native(GET_VEHICLE_DOOR_LOCK_STATUS, &v).map_or(0, |r| r[0] as u32) {
            0 | 1 => 0,
            7 | 8 => 1,
            2 | 5 => 2,
            10 => 9,
            _ => 3,
        };
        let pick = near
            .iter()
            .filter(|n| n.2 < CAR_RANGE && n.1 != pv && !cars.iter().any(|c| c.car == n.0) && drivable(n.1) && yes(IS_VEHICLE_SEAT_FREE, &[n.1[0], n.1[1], DRIVER]))
            .map(|n| ((tracker(n.0), lock(n.1)), n))
            .filter(|(k, _)| k.1 < 9)
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.2.total_cmp(&b.1.2)));
        let Some(((_, lock_rank), &(car, h, d))) = pick else { break };
        let was_locked = lock_rank > 0;
        if was_locked {
            native(crate::scriptthread::SET_VEHICLE_DOORS_LOCKED, &[h[0], h[1], 1]);
        }
        if !bisect(8) {
            native(SET_VEHICLE_HAS_BEEN_OWNED_BY_PLAYER, &[h[0], h[1], 1]);
            native(SET_VEHICLE_IS_STOLEN, &[h[0], h[1], 0]);
        }
        enter(gd, h, DRIVER, 1);
        cars.push(Claim { ped: gd, car, driver: true });
        log!("people: guard {gd:x?} takes a car {d:.0} m away{}", if was_locked { " (unlocked it)" } else { "" });
    }
    for c in cars.iter() {
        let Some(h) = handle(c.car) else { continue };
        let seated = inside(c.ped, h);
        if c.driver && seated && int(GET_SEAT_PED_IS_USING, &c.ped) == -1 {
            if !busy(c.ped, ESCORT_TASK) {
                native(SET_VEHICLE_ENGINE_ON, &[h[0], h[1], 1, 1, 0]);
                native(SET_PED_DRIVES_FOR_GROUP, &[c.ped[0], c.ped[1], 1]);
                native(TASK_VEHICLE_ESCORT, &[c.ped[0], c.ped[1], h[0], h[1], me[0], me[1], 0, f(20.0), 0x0010_0014, f(-1.0)]);
            }
        } else if !seated && !busy(c.ped, ENTER_TASK) {
            if c.driver { enter(c.ped, h, DRIVER, 17) } else { enter(c.ped, h, 0, 1) }
        }
    }
}

fn nearest_person(g: &Game) -> Option<(u64, [u64; 2])> {
    let me = crate::game::player_ped(g).ok()?;
    let at = crate::game::world_position(me)?;
    let mut near: Vec<(f32, u64)> = peds_near(g, me, at, 10.0).into_iter().filter_map(|e| crate::game::world_position(e).map(|q| ((q[0] - at[0]).hypot(q[1] - at[1]), e))).collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (base, guards) = (g.base, guards());
    let ptr = |a: u64| read::<u64>(a).filter(|&v| crate::mem::ptr_ok(v)).unwrap_or(0);
    let (e, h) = crate::scriptthread::call(move || {
        near.into_iter().map(|(_, e)| (e, crate::scriptthread::handle_of(base, e))).find(|&(_, h)| {
            let yes = |id: u64, rest: &[u64]| native(id, &[&h[..], rest].concat()).is_some_and(|r| r[0] & 0xff != 0);
            h[0] != 0 && !guards.contains(&h) && yes(DOES_ENTITY_EXIST, &[]) && !yes(IS_PED_DEAD_OR_DYING, &[1]) && yes(IS_PED_HUMAN, &[])
        })
    })
    .flatten()?;
    Some((read::<u64>(ptr(e + 0x20) + 0x60).filter(|&k| k != 0)?, h))
}

pub fn spawn_copy(g: &Game, model: u64, outfit: u32) -> String {
    let Ok(me) = crate::game::player_ped(g) else { return "no player".into() };
    let Some(p) = crate::game::world_position(me) else { return "no player".into() };
    let name = name_of(g, model);
    let ptr = |a: u64| read::<u64>(a).filter(|&v| crate::mem::ptr_ok(v)).unwrap_or(0);
    if is_story(g, model) && peds_near(g, me, p, 300.0).into_iter().filter(|&e| read::<u64>(ptr(e + 0x20) + 0x60).is_some_and(|k| is_story(g, k))).count() >= STORY_MAX {
        return format!("{STORY_MAX} story characters around already (they are heavy)");
    }
    if !valid_ped(model) {
        return format!("{name} is not a valid person here");
    }
    let fw = read::<[f32; 2]>(me + 0x50).unwrap_or([0.0, 1.0]);
    let (x, y) = (p[0] + fw[0] * 3.0, p[1] + fw[1] * 3.0);
    let z = crate::spawn::ground_z(g, x, y, p[2] + 3.0).map_or(p[2], |z| z + 1.0);
    let heading = (p[1] - y).atan2(p[0] - x).to_degrees() - 90.0;
    let setup = |ped: [u64; 2], _| {
        native(TASK_STAND_STILL, &[ped[0], ped[1], 0xffff_ffff]);
        native(SET_PED_KEEP_TASK, &[ped[0], ped[1], 1]);
        let_go(ped);
    };
    let Some((ped, _)) = create(g, model, [x, y, z], heading, setup) else { return format!("{name}: spawn failed") };
    *LAST.lock().unwrap() = Some(ped);
    let dressed = outfit != 0 && crate::outfit::wear_hash(g, ped, outfit);
    log!("people: copy of {name} {ped:x?}, outfit {outfit:08x} {dressed}");
    if outfit == 0 || dressed { format!("{name} copied") } else { format!("{name} copied (outfit not applied)") }
}

pub fn copy_nearest(g: &Game) -> String {
    let Some((model, h)) = nearest_person(g) else { return "nobody within 10 m".into() };
    spawn_copy(g, model, crate::outfit::equipped(h))
}

pub const SAVED_COUNT: usize = 10;
static SAVED: Mutex<[Option<(u64, u32)>; SAVED_COUNT]> = Mutex::new([None; SAVED_COUNT]);

pub fn saved_to_settings() -> String {
    SAVED.lock().unwrap().iter().enumerate().filter_map(|(k, s)| s.map(|(m, o)| format!("person{}={m:x},{o:x}\n", k + 1))).collect()
}

pub fn saved_from_settings(get: &dyn Fn(&str) -> Option<String>) {
    let mut s = SAVED.lock().unwrap();
    for (k, slot) in s.iter_mut().enumerate() {
        *slot = get(&format!("person{}", k + 1)).and_then(|v| parse_saved(&v));
    }
}

fn parse_saved(v: &str) -> Option<(u64, u32)> {
    let (m, o) = v.split_once(',')?;
    Some((u64::from_str_radix(m.trim(), 16).ok().filter(|&m| m != 0)?, u32::from_str_radix(o.trim(), 16).ok()?))
}

pub fn saved_label(k: usize) -> String {
    match SAVED.lock().unwrap().get(k).copied().flatten() {
        Some((m, _)) => format!("{} {}: {}", tr("Person"), k + 1, models().iter().find(|x| x.0 == m && x.1 != "?").map_or(format!("{m:016x}"), |x| x.1.clone())),
        None => format!("{} {}: {}", tr("Person"), k + 1, tr("empty")),
    }
}

pub fn saved_activate(g: &Game, k: usize, over: bool) -> String {
    let saved = SAVED.lock().unwrap().get(k).copied().flatten();
    match saved {
        Some((m, o)) if !over => spawn_copy(g, m, o),
        _ => {
            let Some((m, h)) = nearest_person(g) else { return "nobody within 10 m to save".into() };
            let o = crate::outfit::equipped(h);
            SAVED.lock().unwrap()[k] = Some((m, o));
            format!("saved {} in slot {}", name_of(g, m), k + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_slots_parse() {
        assert_eq!(super::parse_saved("95460bfdb3907738,1a2b"), Some((0x9546_0bfd_b390_7738, 0x1a2b)));
        assert_eq!(super::parse_saved("0,1"), None);
        assert_eq!(super::parse_saved("zz,1"), None);
        assert_eq!(super::parse_saved("12"), None);
    }
}
