// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use crate::character::{APPLY_INVENTORY_ITEM_TO_PED, OUTFIT_TASK, RELEASE_OUTFIT};
use crate::locate::Game;
use crate::mem::read;
use crate::scriptthread::{PLAYER_PED_ID, native};
use std::sync::Mutex;

const MODEL_OUTFITS: u64 = 0x00fb_4c70;
const APPEARANCE: u64 = 0x050a_16e0;
const KIT_DEF: u64 = 0x0006_5fb0;
const PED_TONE: u64 = 0x0399_8b20;
const TONE: u32 = 0x0e56_e910;
const BODY_PART: u32 = 0xfcef_23e3;
const REQUEST_OUTFIT_FROM_PED: u64 = 0x0D70_5C30_D6E4_6F42;
const REQUEST_OUTFIT_FOR_PED_FROM_KIT: u64 = 0xAAB1_DA03_8E5C_18C0;
const GET_EQUIPPED_OUTFIT_FOR_PED: u64 = 0xC876_0534_6745_7493;
const REQUEST_OUTFIT_FROM_MODEL: u64 = 0xF523_2E67_08E8_7849;
const REMOVE_OUTFIT_KIT_FROM_PED: u64 = 0xD91A_A37E_72B9_1618;
const LAST_NEAR: f32 = 10.0;
const NEAR: f32 = 3.0;

static OFF: Mutex<Vec<([u64; 2], u32, u32)>> = Mutex::new(Vec::new());

fn call(g: &Game, rva: u64, a: u64, b: u64) -> u64 {
    let f = g.base + rva;
    crate::gamethread::call(move || unsafe {
        let f: unsafe extern "system" fn(u64, u64) -> u64 = std::mem::transmute(f);
        f(a, b)
    })
    .unwrap_or(0)
}

fn model_of(e: u64) -> u64 {
    read::<u64>(e + 0x20).filter(|&m| crate::mem::ptr_ok(m)).and_then(|m| read::<u64>(m + 0x60)).unwrap_or(0)
}

fn outfits(g: &Game, model: u64) -> Vec<u32> {
    let l = call(g, MODEL_OUTFITS, model, 0);
    let (Some(n), Some(at)) = (read::<u32>(l + 4), read::<u64>(l + 8)) else { return Vec::new() };
    (0..u64::from(n.min(256))).filter_map(|i| read::<u32>(at + i * 0x20)).collect()
}

fn garments(g: &Game, e: u64) -> Vec<(u32, u32)> {
    worn(g, e, false).into_iter().map(|(k, v, _)| (k, v)).collect()
}

fn worn(g: &Game, e: u64, all: bool) -> Vec<(u32, u32, u32)> {
    let base = g.base;
    crate::gamethread::call(move || {
        let f = |rva: u64, a: u64, b: u64| unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, u64) -> u64>(base + rva)(a, b) };
        let comp = f(APPEARANCE, u64::from(read::<u32>(e + 0x9c)?), 0);
        if !crate::mem::ptr_ok(comp) {
            return None;
        }
        let n = read::<i32>(comp + 0x160)?.clamp(0, 256) as u64;
        Some(
            (0..n)
                .filter_map(|i| {
                    let chunk = read::<u64>(comp + 0x168 + (i / 3) * 8).filter(|&c| crate::mem::ptr_ok(c))?;
                    let it = read::<u64>(chunk + (i % 3) * 40 + 8).filter(|&c| crate::mem::ptr_ok(c))?;
                    let (kit, var) = (read::<u32>(it)?, read::<u32>(it + 4)?);
                    let d = f(KIT_DEF, 0, u64::from(kit));
                    let (item, tag) = (read::<u32>(d + 0x24)?, read::<u32>(d + 0x1c)?);
                    (all || (item != 0 && tag != BODY_PART)).then_some((kit, var, item))
                })
                .collect(),
        )
    })
    .flatten()
    .unwrap_or_default()
}

fn target(g: &Game, me_only: bool) -> Option<(u64, [u64; 2], bool)> {
    let me = crate::game::player_ped(g).ok()?;
    let p = crate::game::world_position(me)?;
    let near = crate::people::peds_near(g, me, p, 50.0);
    let last = *crate::people::LAST.lock().unwrap();
    let base = g.base;
    let dist = move |e: u64| crate::game::world_position(e).map_or(f32::MAX, |q| (q[0] - p[0]).hypot(q[1] - p[1]));
    let closest = near.iter().copied().filter(|&e| dist(e) < NEAR).min_by(|a, b| dist(*a).total_cmp(&dist(*b)));
    crate::scriptthread::call(move || {
        let alive = |h: [u64; 2]| native(0x7736_AFC7_CCE8_2124, &[h[0], h[1], 1]).is_some_and(|r| r[0] & 0xff == 0);
        if !me_only
            && let Some(l) = last
            && let Some(e) = near.iter().copied().find(|&e| crate::scriptthread::handle_of(base, e) == l && dist(e) < LAST_NEAR)
            && alive(l)
        {
            return Some((e, l, false));
        }
        if !me_only && let Some(e) = closest {
            let h = crate::scriptthread::handle_of(base, e);
            if alive(h) {
                return Some((e, h, false));
            }
        }
        let r = native(PLAYER_PED_ID, &[])?;
        Some((me, [r[0], r[1]], true))
    })
    .flatten()
}

fn label(g: &Game, e: u64, player: bool) -> String {
    if player { "you".into() } else { crate::people::name_of(g, model_of(e)) }
}

fn put_on(g: &Game, ped: [u64; 2], id: u64, flags: u64, cells: impl FnOnce(u32) -> Vec<u64> + Send + 'static) -> bool {
    let want = || crate::scriptspawn::owns(OUTFIT_TASK);
    let Some((o, thread)) = crate::scriptspawn::run_task(g, want, OUTFIT_TASK, id, cells).filter(|(o, _)| o[0] as u32 != 0) else { return false };
    crate::scriptthread::call_in(thread, want, std::time::Duration::from_secs(5), move || {
        let r = native(APPLY_INVENTORY_ITEM_TO_PED, &[ped[0], ped[1], o[0], o[1], flags]).is_some_and(|r| r[0] & 0xff != 0);
        native(RELEASE_OUTFIT, &[o[0], o[1]]);
        r
    })
    .is_some_and(|(r, _)| r)
}

pub fn next_outfit(g: &Game) -> String {
    let Some((e, ped, player)) = target(g, false) else { return "nobody".into() };
    if player {
        return "outfits: spawn a person or stand within 3 m of one (yours come from the wardrobe)".into();
    }
    let list = outfits(g, model_of(e));
    if list.len() < 2 {
        return format!("{}: {} outfit(s), nothing to change", label(g, e, false), list.len());
    }
    let now = crate::scriptthread::call(move || native(GET_EQUIPPED_OUTFIT_FOR_PED, &ped).map_or(0, |r| r[0] as u32)).unwrap_or(0);
    let i = list.iter().position(|&o| o == now).map_or(0, |i| (i + 1) % list.len());
    let o = u64::from(list[i]);
    OFF.lock().unwrap().retain(|x| x.0 != ped);
    let ok = put_on(g, ped, REQUEST_OUTFIT_FROM_PED, 0, move |t| vec![ped[0], ped[1], o, 0, u64::from(t)]);
    format!("{}: outfit {}/{}{}", label(g, e, false), i + 1, list.len(), if ok { "" } else { " (not applied)" })
}

pub fn wear_outfit(g: &Game, ped: [u64; 2], model: u64, nth: usize) {
    let list = outfits(g, model);
    if nth == 0 || list.len() < 2 {
        return;
    }
    let o = u64::from(list[nth % list.len()]);
    put_on(g, ped, REQUEST_OUTFIT_FROM_PED, 0, move |t| vec![ped[0], ped[1], o, 0, u64::from(t)]);
}

/// The palmline runtime's "no nudity" switch (`PALMLINE_NO_NUDITY`, also its F1 row, which sets the
/// variable at once): while it is on, nothing here takes clothes off; putting them back still works.
pub fn no_nudity() -> bool {
    matches!(std::env::var("PALMLINE_NO_NUDITY").ok().map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("1" | "on" | "true" | "yes"))
}

pub const NO_NUDITY: &str = "clothes stay on: no nudity is on (PALMLINE_NO_NUDITY, F1 > Display > Content)";

pub fn remove_piece(g: &Game) -> String {
    if no_nudity() {
        return NO_NUDITY.into();
    }
    let Some((e, ped, player)) = target(g, false) else { return "nobody".into() };
    if player {
        return NOBODY.into();
    }
    let who = label(g, e, false);
    if !crate::people::adult(g, model_of(e)) {
        return format!("{who}: not for this model");
    }
    let worn = garments(g, e);
    let Some(&(kit, var)) = worn.last() else { return format!("{who}: no clothes left") };
    take_off(ped, kit);
    OFF.lock().unwrap().push((ped, kit, var));
    format!("{who}: {} pieces left", worn.len() - 1)
}

const NOBODY: &str = "clothes: spawn a person or stand within 3 m of one";

fn take_off(ped: [u64; 2], kit: u32) {
    crate::scriptthread::call(move || native(REMOVE_OUTFIT_KIT_FROM_PED, &[ped[0], ped[1], u64::from(kit)]));
}

fn dress(g: &Game, ped: [u64; 2], kits: &[(u32, u32)]) -> usize {
    kits.iter().rev().filter(|&&(kit, var)| put_on(g, ped, REQUEST_OUTFIT_FOR_PED_FROM_KIT, 1, move |t| vec![ped[0], ped[1], u64::from(kit), u64::from(var), 0, u64::from(t)])).count()
}

pub fn put_back(g: &Game) -> String {
    let Some((e, ped, player)) = target(g, false) else { return "nobody".into() };
    if player {
        return NOBODY.into();
    }
    let mine: Vec<(u32, u32)> = {
        let mut off = OFF.lock().unwrap();
        let (mine, rest): (Vec<_>, Vec<_>) = off.drain(..).partition(|x| x.0 == ped);
        *off = rest;
        mine.into_iter().map(|x| (x.1, x.2)).collect()
    };
    let n = dress(g, ped, &mine);
    format!("{}: {n}/{} pieces back on", label(g, e, false), mine.len())
}

fn my_file() -> Option<std::path::PathBuf> {
    let m = PLAYER_MODEL.load(std::sync::atomic::Ordering::Relaxed);
    crate::log::beside(&format!("clothes-off-{m:016x}.txt"))
}

static PLAYER_MODEL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn note_player(g: &Game) {
    let Ok(me) = crate::game::player_ped(g) else { return };
    let m = model_of(me);
    if m != 0 {
        PLAYER_MODEL.store(m, std::sync::atomic::Ordering::Relaxed);
    }
}

pub fn active() -> bool {
    my_file().is_some_and(|p| p.exists())
}

fn my_off() -> Vec<(u32, u32)> {
    file_pairs("")
}

/// Pieces that stayed on after the last undress: still wearing only these means you are undressed.
fn my_stuck() -> Vec<(u32, u32)> {
    file_pairs("! ")
}

fn file_pairs(prefix: &str) -> Vec<(u32, u32)> {
    let t = my_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    parse_pairs(&t, prefix)
}

fn parse_pairs(t: &str, prefix: &str) -> Vec<(u32, u32)> {
    let pair = |l: &str| l.split_once(' ').and_then(|(a, b)| Some((u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?)));
    t.lines().filter_map(|l| l.strip_prefix(prefix).filter(|_| prefix.is_empty() || l.starts_with(prefix))).filter_map(pair).collect()
}

fn clothes_file(off: &[(u32, u32)], stuck: &[(u32, u32)]) -> String {
    let line = |p: &str, (k, v): &(u32, u32)| format!("{p}{k:08x} {v:08x}\n");
    off.iter().map(|x| line("", x)).chain(stuck.iter().map(|x| line("! ", x))).collect()
}

/// Puts your own clothes back if a previous undress is on record; used by Reset everything.
pub fn dress_me(g: &Game) -> String {
    let Some((_, ped, _)) = target(g, true) else { return "no player".into() };
    let off = my_off();
    let n = dress(g, ped, &off);
    if let Some(p) = my_file() {
        let _ = std::fs::remove_file(p);
    }
    format!("your clothes: {n}/{} pieces back on", off.len())
}

pub fn undress(g: &Game, e: u64, ped: [u64; 2]) -> usize {
    if no_nudity() || !crate::people::adult(g, model_of(e)) {
        return 0;
    }
    let worn = garments(g, e);
    let kits: Vec<u32> = worn.iter().rev().map(|x| x.0).collect();
    crate::scriptthread::call(move || kits.iter().for_each(|&k| {
        native(REMOVE_OUTFIT_KIT_FROM_PED, &[ped[0], ped[1], u64::from(k)]);
    }));
    OFF.lock().unwrap().extend(worn.iter().rev().map(|&(kit, var)| (ped, kit, var)));
    add_detail(g, e, ped);
    worn.len()
}

pub fn dress_back(g: &Game, ped: [u64; 2]) -> usize {
    let mine: Vec<(u32, u32)> = {
        let mut all = OFF.lock().unwrap();
        let (mine, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|x| x.0 == ped);
        *all = rest;
        mine.into_iter().map(|x| (x.1, x.2)).collect()
    };
    JOBS.lock().unwrap().retain(|j| j.0 != ped);
    remove_detail(ped);
    dress(g, ped, &mine)
}

pub fn dress_default(g: &Game, ped: [u64; 2], model: u64) {
    let now = crate::scriptthread::call(move || native(GET_EQUIPPED_OUTFIT_FOR_PED, &ped).map_or(0, |r| r[0] as u32)).unwrap_or(0);
    if let Some(&o) = outfits(g, model).first().filter(|_| now == 0) {
        put_on(g, ped, REQUEST_OUTFIT_FROM_PED, 0, move |t| vec![ped[0], ped[1], u64::from(o), 0, u64::from(t)]);
    }
}

pub fn equipped(ped: [u64; 2]) -> u32 {
    crate::scriptthread::call(move || native(GET_EQUIPPED_OUTFIT_FOR_PED, &ped).map_or(0, |r| r[0] as u32)).unwrap_or(0)
}

pub fn wear_hash(g: &Game, ped: [u64; 2], o: u32) -> bool {
    o != 0 && put_on(g, ped, REQUEST_OUTFIT_FROM_PED, 0, move |t| vec![ped[0], ped[1], u64::from(o), 0, u64::from(t)])
}

fn entity_of(g: &Game, h: [u64; 2]) -> Option<u64> {
    let me = crate::game::player_ped(g).ok()?;
    let near = crate::people::peds_near(g, me, crate::game::world_position(me)?, 100.0);
    let base = g.base;
    crate::scriptthread::call(move || near.into_iter().find(|&e| crate::scriptthread::handle_of(base, e) == h)).flatten()
}

/// Undresses you, or dresses you again if you are undressed. What you wear right now decides:
/// the file only remembers what to put back, and the game may have dressed you since
/// (a swap, a cutscene, a mission, or a file left from an earlier session).
pub fn toggle(g: &Game) -> String {
    let Some((e, ped, _)) = target(g, true) else { return "no player".into() };
    let now = garments(g, e);
    if active() && undressed(&now, &my_stuck()) {
        return dress_me(g);
    }
    if no_nudity() {
        return NO_NUDITY.into();
    }
    let mut off = strip_me(g, e, ped);
    if active() {
        off.extend(my_off().into_iter().filter(|w| !off.contains(w)).collect::<Vec<_>>());
    }
    let stuck = garments(g, e);
    if off.is_empty() {
        return "your clothes: nothing came off".into();
    }
    if let Some(p) = my_file() {
        let _ = std::fs::write(p, clothes_file(&off, &stuck));
    }
    crate::log!("outfit: {} pieces off you {off:08x?}, {} stayed on", off.len(), stuck.len());
    format!("your clothes: {} pieces off", off.len())
}

fn undressed(now: &[(u32, u32)], stuck: &[(u32, u32)]) -> bool {
    now.iter().all(|w| stuck.contains(w))
}

fn strip_me(g: &Game, e: u64, ped: [u64; 2]) -> Vec<(u32, u32)> {
    let mut off: Vec<(u32, u32)> = Vec::new();
    if no_nudity() {
        return off;
    }
    for pass in 0..2 {
        let worn = garments(g, e);
        if worn.is_empty() {
            break;
        }
        if pass == 1 {
            crate::log!("outfit: still on you after the first pass: {worn:08x?}");
        }
        let kits: Vec<u32> = worn.iter().rev().map(|x| x.0).collect();
        crate::scriptthread::call(move || kits.iter().for_each(|&k| {
            native(REMOVE_OUTFIT_KIT_FROM_PED, &[ped[0], ped[1], u64::from(k)]);
        }));
        off.extend(worn.into_iter().filter(|w| !off.contains(w)).collect::<Vec<_>>());
        if !crate::nap(std::time::Duration::from_millis(600)) {
            break;
        }
    }
    let left: Vec<(u32, u32, u32)> = worn(g, e, true).into_iter().filter(|x| x.2 != 0).collect();
    let left_g = garments(g, e);
    if !left_g.is_empty() {
        crate::log!("outfit: garments still on you after two passes: {left_g:08x?}");
    }
    crate::log!("outfit: kits with an item left on you (body parts): {left:08x?}");
    off
}

pub fn undress_again(g: &Game) {
    let Some((e, ped, _)) = target(g, true) else { return };
    let worn = strip_me(g, e, ped);
    crate::log!("outfit: {} pieces off you again after the game dressed you", worn.len());
}

static GUARDS_BARE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn guards_bare() -> bool {
    GUARDS_BARE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn toggle_guards(g: &Game) -> String {
    if !guards_bare() && no_nudity() {
        return NO_NUDITY.into();
    }
    let bare = !GUARDS_BARE.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
    let mut n = 0;
    for h in crate::people::guards() {
        if bare {
            n += entity_of(g, h).map_or(0, |e| undress(g, e, h));
        } else {
            n += dress_back(g, h);
        }
    }
    format!("bodyguards: {n} pieces {}", if bare { "off" } else { "back on" })
}

pub fn new_guard(g: &Game, h: [u64; 2]) {
    if guards_bare() && let Some(e) = entity_of(g, h) {
        undress(g, e, h);
    }
}

pub fn worn_dump(g: &Game, me: bool) -> String {
    let Some((e, _, player)) = target(g, me) else { return "nobody".into() };
    let l = worn(g, e, true);
    format!("{} ({:016x}): {} kits: {}", label(g, e, player), model_of(e), l.len(), l.iter().map(|(k, v, i)| format!("{k:08x}:{v:08x}:{i:08x}")).collect::<Vec<_>>().join(" "))
}

pub fn wear_near(g: &Game, kit: u32, var: u32, flags: u64) -> String {
    let Some((_, ped, player)) = target(g, false) else { return "nobody near".into() };
    if player {
        return "nearest is the player: use wear".into();
    }
    let ok = put_on(g, ped, REQUEST_OUTFIT_FOR_PED_FROM_KIT, flags, move |t| vec![ped[0], ped[1], u64::from(kit), u64::from(var), 0, u64::from(t)]);
    format!("{} on (flags {flags})", u8::from(ok))
}

pub fn near(g: &Game, what: &str, kit: u32) -> String {
    let Some((e, ped, false)) = target(g, false) else { return "nobody near".into() };
    match what {
        "undress" => format!("{} off, detail {:08x?}", undress(g, e, ped), ADDED.lock().unwrap().iter().filter(|x| x.0 == ped).map(|x| x.1).collect::<Vec<_>>()),
        "dress" => format!("{} back on", dress_back(g, ped)),
        _ => {
            take_off(ped, kit);
            "ok".into()
        }
    }
}

pub fn guard_entities(g: &Game) -> String {
    crate::people::guards().iter().map(|&h| entity_of(g, h).map_or("?".into(), |e| format!("{e:x} tone {:08x} {} kits", tone(g, e), worn(g, e, true).len()))).collect::<Vec<_>>().join("; ")
}

pub fn reown(g: &Game, i: usize, flags: u64) -> String {
    let Some(&h) = crate::people::guards().get(i) else { return "no such guard".into() };
    let Some(e) = entity_of(g, h) else { return "guard not near".into() };
    let list = outfits(g, model_of(e));
    crate::log!("outfit: guard {i} equipped {:08x}, model outfits {list:08x?}", equipped(h));
    let o = list.first().copied().unwrap_or(0);
    let ok = o != 0 && put_on(g, h, REQUEST_OUTFIT_FROM_PED, flags, move |t| vec![h[0], h[1], u64::from(o), 0, u64::from(t)]);
    format!("guard {i}: outfit {o:08x} flags {flags}: {ok}")
}

pub fn plain_guard(i: usize) -> String {
    let Some(&h) = crate::people::guards().get(i) else { return "no such guard".into() };
    let mut all = ADDED.lock().unwrap();
    let mine: Vec<u32> = all.iter().filter(|x| x.0 == h).map(|x| x.1).collect();
    all.retain(|x| x.0 != h);
    drop(all);
    mine.iter().for_each(|&k| take_off(h, k));
    format!("guard {i}: {:08x?} off", mine)
}

pub fn detail_guard(g: &Game, i: usize) -> String {
    let Some(&h) = crate::people::guards().get(i) else { return "no such guard".into() };
    let Some(e) = entity_of(g, h) else { return "guard not near".into() };
    add_detail(g, e, h);
    format!("guard {i}: {:08x?}", ADDED.lock().unwrap().iter().filter(|x| x.0 == h).map(|x| x.1).collect::<Vec<_>>())
}

pub fn wear_at(g: &Game, e: u64, kit: u32, var: u32, flags: u64) -> String {
    let base = g.base;
    let Some(ped) = crate::scriptthread::call(move || crate::scriptthread::handle_of(base, e)) else { return "no handle".into() };
    if kit == 0 {
        return "usage".into();
    }
    if flags == 0xff {
        take_off(ped, kit);
        return "off".into();
    }
    let ok = put_on(g, ped, REQUEST_OUTFIT_FOR_PED_FROM_KIT, flags, move |t| vec![ped[0], ped[1], u64::from(kit), u64::from(var), 0, u64::from(t)]);
    format!("{} on", u8::from(ok))
}

pub fn strip_at(g: &Game, e: u64, on: bool) -> String {
    let base = g.base;
    let Some(ped) = crate::scriptthread::call(move || crate::scriptthread::handle_of(base, e)) else { return "no handle".into() };
    if on {
        return format!("{} back on", dress_back(g, ped));
    }
    let n = undress(g, e, ped);
    format!("{n} off, detail {:08x?}", ADDED.lock().unwrap().iter().filter(|x| x.0 == ped).map(|x| x.1).collect::<Vec<_>>())
}

fn tone(g: &Game, e: u64) -> u32 {
    let base = g.base;
    crate::gamethread::call(move || {
        let comp = unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, u64) -> u64>(base + APPEARANCE)(u64::from(read::<u32>(e + 0x9c)?), 0) };
        if !crate::mem::ptr_ok(comp) {
            return None;
        }
        let mut out = 0u32;
        unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, *mut u32)>(base + PED_TONE)(comp, &mut out) };
        Some(out)
    })
    .flatten()
    .unwrap_or(0)
}

fn kit_tag(d: u64, key: u32) -> u32 {
    let (Some(at), Some(n)) = (read::<u64>(d + 0x30), read::<u16>(d + 0x38)) else { return 0 };
    (0..u64::from(n.min(16))).find(|i| read::<u32>(at + i * 0x18) == Some(key)).and_then(|i| read::<u64>(at + i * 0x18 + 0x10)).and_then(read::<u32>).unwrap_or(0)
}

pub fn tone_dump(g: &Game, e: u64, kits: &[u32]) -> String {
    let base = g.base;
    let ks = kits.to_vec();
    let kt = crate::gamethread::call(move || ks.iter().map(|&k| {
        let d = unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, u64) -> u64>(base + KIT_DEF)(0, u64::from(k)) };
        (k, if d == 0 { u32::MAX } else { kit_tag(d, TONE) })
    }).collect::<Vec<_>>()).unwrap_or_default();
    format!("ped {:08x}; kits {:08x?}", tone(g, e), kt)
}

pub fn wear(g: &Game, kit: u32, var: u32) -> String {
    let Some((_, ped, _)) = target(g, true) else { return "no player".into() };
    format!("{} on", dress(g, ped, &[(kit, var)]))
}

static HELD: Mutex<Vec<(u64, [u64; 2])>> = Mutex::new(Vec::new());

pub fn hold_kits(g: &Game, model: u64) -> bool {
    if HELD.lock().unwrap().iter().any(|x| x.0 == model) {
        return true;
    }
    let Some(&o) = outfits(g, model).first() else { return false };
    let want = || crate::scriptspawn::owns(OUTFIT_TASK);
    let Some((h, _)) = crate::scriptspawn::run_task(g, want, OUTFIT_TASK, REQUEST_OUTFIT_FROM_MODEL, move |t| vec![model, u64::from(o), 0, u64::from(t)]).filter(|(h, _)| h[0] as u32 != 0) else { return false };
    HELD.lock().unwrap().push((model, h));
    true
}

pub fn release_kits() {
    if !crate::nap(std::time::Duration::ZERO) && let Some(t) = WORKER.lock().unwrap().take() {
        let _ = t.join();
    }
    let all: Vec<[u64; 2]> = HELD.lock().unwrap().drain(..).map(|x| x.1).collect();
    if !all.is_empty() {
        crate::scriptthread::call_in(0, || crate::scriptspawn::owns(OUTFIT_TASK), std::time::Duration::from_secs(5), move || all.iter().for_each(|o| {
            native(RELEASE_OUTFIT, &[o[0], o[1]]);
        }));
    }
}

const FEMALE_UPPER: u64 = 0x7818_9D04_8620_5147;
const MALE_UPPER: u64 = 0x84f9_e7fa_4e1f_616d;
const BODY_UPPERS: u32 = 0x3817_131d;
const DETAIL: [(u32, u32); 2] = [(0x768f_20fb, 0x560b_fb65), (0xb3ac_d627, 0x0458_b227)];
const BASE: u32 = 0x44e2_1c90;
const DETAIL_MODEL: u64 = 0x0c33_6006_df26_28f4;
type Donors = &'static [(u32, &'static [u64])];
const LOWER: [(u64, u32, Donors); 2] = [
    (FEMALE_UPPER, 0xc8bc_4e01, &[
        (0xbcd9_9747, &[0x7109_55af_aa45_4943, 0x72e5_748e_3c59_fcc6, 0x2c59_73b6_e4bb_3bc7]),
        (0x9311_440f, &[0x7109_55af_aa45_4943, 0x72e5_748e_3c59_fcc6, 0x34f5_b06d_cd02_00dc]),
        (0xa15a_e0a2, &[0x7109_55af_aa45_4943, 0x0c33_6006_df26_28f4, 0xd9db_513d_dd8d_9fab]),
        (0xc68a_aaa9, &[0x0c33_6006_df26_28f4]),
        (0xe9f4_717c, &[0x701b_45ec_e9ee_f895]),
    ]),
    (MALE_UPPER, 0x2a7a_13a4, &[
        (0xbcd9_9747, &[0xeff0_471e_cd97_c00e, 0xa254_0649_56bb_a3ab, 0xb25c_46f6_7532_7090]),
        (0x9311_440f, &[0xeff0_471e_cd97_c00e, 0x1ec7_0c86_25d4_561b, 0x4e94_7d8f_37c7_2613]),
        (0xa15a_e0a2, &[0xeff0_471e_cd97_c00e, 0x1ec7_0c86_25d4_561b, 0x0c33_6006_df26_28f4]),
        (0xe9f4_717c, &[0xeff0_471e_cd97_c00e, 0xa254_0649_56bb_a3ab, 0xaad4_3d8d_f26b_46e4]),
    ]),
];
const BUDGET: std::time::Duration = std::time::Duration::from_secs(3);
static ADDED: Mutex<Vec<([u64; 2], u32)>> = Mutex::new(Vec::new());
static LEARNT: Mutex<Vec<(u64, u32, u32)>> = Mutex::new(Vec::new());

fn parts(g: &Game, e: u64) -> (u64, Vec<(u32, u32, u32, u32)>) {
    let kits: Vec<(u32, u32)> = worn(g, e, true).into_iter().map(|x| (x.0, x.1)).collect();
    let base = g.base;
    crate::gamethread::call(move || {
        let def = |k: u32| unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, u64) -> u64>(base + KIT_DEF)(0, u64::from(k)) };
        let mut mesh = 0;
        let l = kits.iter().filter_map(|&(k, v)| {
            let d = def(k);
            let slot = read::<u32>(d + 0x18)?;
            if slot == BODY_UPPERS {
                mesh = read::<u64>(d + 0x10).filter(|&v| crate::mem::ptr_ok(v)).and_then(|v| read::<u64>(v + 8)).unwrap_or(0);
            }
            Some((k, v, slot, kit_tag(d, TONE)))
        }).collect();
        (mesh, l)
    })
    .unwrap_or_default()
}

fn add_detail(g: &Game, e: u64, ped: [u64; 2]) {
    if !crate::people::adult(g, model_of(e)) {
        return;
    }
    let (mesh, worn) = parts(g, e);
    let has = |s: u32| worn.iter().any(|x| x.2 == s);
    if mesh == FEMALE_UPPER && hold_kits(g, DETAIL_MODEL) {
        for (kit, slot) in DETAIL {
            if !has(slot) && dress(g, ped, &[(kit, BASE)]) == 1 {
                ADDED.lock().unwrap().push((ped, kit));
            }
        }
    }
    if LOWER_ON.load(std::sync::atomic::Ordering::Relaxed)
        && let Some(&(_, slot, donors)) = LOWER.iter().find(|x| x.0 == mesh)
        && !has(slot)
    {
        queue_lower(g, ped, slot, donors);
    }
}

pub static LOWER_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static JOBS: Mutex<Vec<([u64; 2], u32, Donors)>> = Mutex::new(Vec::new());
static WORKER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

fn queue_lower(g: &Game, ped: [u64; 2], slot: u32, donors: Donors) {
    JOBS.lock().unwrap().push((ped, slot, donors));
    let mut w = WORKER.lock().unwrap();
    if w.as_ref().is_some_and(|t| !t.is_finished()) {
        return;
    }
    let g = *g;
    *w = Some(std::thread::spawn(move || {
        loop {
            let job = {
                let mut j = JOBS.lock().unwrap();
                if j.is_empty() { None } else { Some(j.remove(0)) }
            };
            let Some((ped, slot, donors)) = job else { break };
            if !crate::nap(std::time::Duration::ZERO) {
                break;
            }
            lower_detail(&g, ped, slot, donors);
        }
    }));
}

fn tags(g: &Game, e: u64) -> Option<(u32, u64, Vec<u8>)> {
    let base = g.base;
    crate::gamethread::call(move || {
        let comp = unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, u64) -> u64>(base + APPEARANCE)(u64::from(read::<u32>(e + 0x9c)?), 0) };
        if !crate::mem::ptr_ok(comp) {
            return None;
        }
        let (n, at) = (read::<u32>(comp + 0x2d0)?, read::<u64>(comp + 0x2d8)?);
        if n == 0 || n > 64 || !crate::mem::ptr_ok(at) {
            return None;
        }
        Some((n, at, crate::mem::read_bytes(at, n as usize * 0x90)?))
    })
    .flatten()
}

fn tag_pairs(t: &(u32, u64, Vec<u8>)) -> Vec<(u32, u32)> {
    let u = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let mut v: Vec<(u32, u32)> = t.2.chunks(0x90).flat_map(|gr| (0..16).filter(|&i| gr[i] < 0x80).map(move |i| (u(gr, 0x10 + i * 8), u(gr, 0x14 + i * 8)))).collect();
    v.sort_unstable();
    v
}

fn set_tags(g: &Game, e: u64, t: &(u32, u64, Vec<u8>)) -> bool {
    let (n, at, bytes) = t.clone();
    let base = g.base;
    crate::gamethread::call(move || {
        let comp = unsafe { std::mem::transmute::<u64, unsafe extern "system" fn(u64, u64) -> u64>(base + APPEARANCE)(u64::from(read::<u32>(e + 0x9c)?), 0) };
        if !crate::mem::ptr_ok(comp) || read::<u32>(comp + 0x2d0)? != n || read::<u64>(comp + 0x2d8)? != at {
            return Some(false);
        }
        crate::mem::read_bytes(at, bytes.len())?;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
        Some(true)
    })
    .flatten()
    .unwrap_or(false)
}

fn lower_detail(g: &Game, ped: [u64; 2], slot: u32, donors: Donors) {
    let t0 = std::time::Instant::now();
    let Some(e) = entity_of(g, ped) else { return };
    let tone = tone(g, e);
    let Some(&(_, models)) = donors.iter().find(|d| d.0 == tone) else {
        crate::log!("outfit: no lower piece of tone {tone:08x} known");
        return;
    };
    let before = parts(g, e).1;
    let Some(her_tags) = tags(g, e) else { return };
    if before.is_empty() || before.iter().any(|x| x.2 == slot) {
        return;
    }
    let want = || crate::scriptspawn::owns(OUTFIT_TASK);
    let reqs = before.iter().map(|&(kit, var, _, _)| Box::new(move |t: u32| vec![ped[0], ped[1], u64::from(kit), u64::from(var), 0, u64::from(t)]) as Box<dyn FnOnce(u32) -> Vec<u64> + Send>).collect();
    let mut own: Vec<[u64; 2]> = crate::scriptspawn::run_tasks(g, want, OUTFIT_TASK, REQUEST_OUTFIT_FOR_PED_FROM_KIT, reqs).0.into_iter().flatten().filter(|o| o[0] as u32 != 0).collect();
    let her = equipped(ped);
    let Some((whole, _)) = crate::scriptspawn::run_task(g, want, OUTFIT_TASK, REQUEST_OUTFIT_FROM_PED, move |t| vec![ped[0], ped[1], u64::from(her), 0, u64::from(t)]).filter(|(o, _)| o[0] as u32 != 0) else {
        crate::log!("outfit: lower: her outfit {her:08x} not requested, left out");
        release_all(own);
        return;
    };
    own.insert(0, whole);
    if own.len() < before.len() + 1 {
        crate::log!("outfit: lower: only {}/{} own kits held, left out", own.len(), before.len());
    }
    crate::log!("outfit: lower: {} own kits held in {} ms", own.len(), t0.elapsed().as_millis());
    let t0 = std::time::Instant::now();
    let mut keep = None;
    let mut tries = 0;
    let mut cands: Vec<(u64, u32)> = models.iter().flat_map(|&m| outfits(g, m).into_iter().map(move |o| (m, o))).collect();
    {
        let l = LEARNT.lock().unwrap();
        let seen = |c: &(u64, u32), t: u32| l.iter().any(|x| x.0 == c.0 && x.1 == c.1 && x.2 == t);
        cands.retain(|c| seen(c, tone) || !l.iter().any(|x| x.0 == c.0 && x.1 == c.1));
        cands.sort_by_key(|c| !seen(c, tone));
    }
    for (model, o) in cands {
        if own.len() < before.len() + 1 || t0.elapsed() > BUDGET + std::time::Duration::from_secs(2) || tries > 0 && t0.elapsed() > BUDGET || !crate::nap(std::time::Duration::ZERO) {
            break;
        }
        tries += 1;
        let Some((d, thread)) = crate::scriptspawn::run_task(g, want, OUTFIT_TASK, REQUEST_OUTFIT_FROM_MODEL, move |t| vec![model, u64::from(o), 0, u64::from(t)]).filter(|(d, _)| d[0] as u32 != 0) else { continue };
        let mine = own.clone();
        crate::scriptthread::call_in(thread, want, std::time::Duration::from_secs(5), move || {
            for x in std::iter::once(d).chain(mine) {
                native(APPLY_INVENTORY_ITEM_TO_PED, &[ped[0], ped[1], x[0], x[1], 1]);
            }
            native(RELEASE_OUTFIT, &[d[0], d[1]]);
        });
        let mut after = before.clone();
        for _ in 0..12 {
            after = parts(g, e).1;
            if after.iter().any(|x| x.2 == slot) || !crate::nap(std::time::Duration::from_millis(100)) {
                break;
            }
        }
        let piece = after.iter().find(|x| x.2 == slot).copied();
        let got = piece.map_or(0, |x| x.3);
        LEARNT.lock().unwrap().push((model, o, got));
        let r = restore(g, e, ped, &before, &her_tags, &own, piece.filter(|x| x.3 == tone).map(|x| x.0));
        crate::log!("outfit: donor {model:016x}/{o:08x} lower {:08x?} tone {got:08x} (hers {tone:08x}), {}", piece.map(|x| x.0), if r.is_some() { "her look kept" } else { "NOT restored" });
        let Some(k) = r else { break };
        keep = k;
        if keep.is_some() {
            break;
        }
    }
    release_all(own);
    crate::log!("outfit: lower {:08x?} after {tries} tries, {} ms", keep, t0.elapsed().as_millis());
    if let Some(k) = keep {
        ADDED.lock().unwrap().push((ped, k));
    }
}

fn release_all(l: Vec<[u64; 2]>) {
    crate::scriptthread::call_in(0, || crate::scriptspawn::owns(OUTFIT_TASK), std::time::Duration::from_secs(5), move || l.iter().for_each(|o| {
        native(RELEASE_OUTFIT, &[o[0], o[1]]);
    }));
}

fn restore(g: &Game, e: u64, ped: [u64; 2], before: &[(u32, u32, u32, u32)], her_tags: &(u32, u64, Vec<u8>), own: &[[u64; 2]], keep: Option<u32>) -> Option<Option<u32>> {
    let mut keep = keep;
    for round in 0..2 {
        let mine = own.to_vec();
        crate::scriptthread::call_in(0, || crate::scriptspawn::owns(OUTFIT_TASK), std::time::Duration::from_secs(5), move || mine.iter().for_each(|x| {
            native(APPLY_INVENTORY_ITEM_TO_PED, &[ped[0], ped[1], x[0], x[1], 1]);
        }));
        crate::nap(std::time::Duration::from_millis(150));
        let now = parts(g, e).1;
        let new: Vec<u32> = now.iter().map(|x| x.0).filter(|k| Some(*k) != keep && !before.iter().any(|b| b.0 == *k)).collect();
        crate::scriptthread::call(move || new.iter().for_each(|&k| {
            native(REMOVE_OUTFIT_KIT_FROM_PED, &[ped[0], ped[1], u64::from(k)]);
        }));
        let lost: Vec<(u32, u32)> = before.iter().filter(|b| !now.iter().any(|a| a.0 == b.0 && a.1 == b.1)).map(|b| (b.0, b.1)).collect();
        dress(g, ped, &lost);
        let tags_back = set_tags(g, e, her_tags);
        crate::nap(std::time::Duration::from_millis(150));
        let now = parts(g, e).1;
        let kits_ok = before.iter().all(|b| now.iter().any(|a| a.0 == b.0 && a.1 == b.1)) && now.iter().all(|a| Some(a.0) == keep || before.iter().any(|b| b.0 == a.0));
        let mine = tag_pairs(her_tags);
        let t = tags(g, e).map(|t| tag_pairs(&t)).unwrap_or_default();
        let tags_ok = t == mine;
        if kits_ok && tags_ok {
            return Some(keep);
        }
        crate::log!("outfit: tags now {:08x?} / hers {:08x?}", t.iter().filter(|x| !mine.contains(x)).collect::<Vec<_>>(), mine.iter().filter(|x| !t.contains(x)).collect::<Vec<_>>());
        crate::log!("outfit: lower check failed (round {round}): kits {kits_ok}, tags {tags_ok} (written {tags_back}), {} lost, {} new", lost.len(), now.len());
        keep = None;
    }
    None
}

fn remove_detail(ped: [u64; 2]) {
    let mine: Vec<u32> = {
        let mut all = ADDED.lock().unwrap();
        let (mine, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|x| x.0 == ped);
        *all = rest;
        mine.into_iter().map(|x| x.1).collect()
    };
    for k in mine {
        take_off(ped, k);
    }
    if ADDED.lock().unwrap().is_empty() {
        release_kits();
    }
}

#[cfg(test)]
mod clothes_file_tests {
    use super::{clothes_file, parse_pairs, undressed};

    #[test]
    fn off_and_stuck_lines_round_trip() {
        let (off, stuck) = (vec![(0x1234_abcd, 2), (0x0000_00ff, 0)], vec![(0xdead_beef, 1)]);
        let t = clothes_file(&off, &stuck);
        assert_eq!((parse_pairs(&t, ""), parse_pairs(&t, "! ")), (off, stuck.clone()));
        assert_eq!(parse_pairs("1234abcd 00000002\n", "! "), vec![], "old files have no stuck lines");
        assert!(undressed(&[], &[]) && undressed(&stuck, &stuck), "wearing only what would not come off is undressed");
        assert!(!undressed(&[(1, 0)], &stuck), "dressed again by the game: undress again");
    }
}
