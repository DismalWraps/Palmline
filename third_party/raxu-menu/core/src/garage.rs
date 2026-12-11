// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::mem::{ptr_ok, read};

pub fn joaat(s: &str) -> u32 {
    let mut h: u32 = 0;
    for &c in s.as_bytes() {
        h = h.wrapping_add(u32::from(c));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

const REASON_ADD: u32 = 0xBC94_03C8;

pub fn create_item(g: &Game, ped: u64, parent: u64, slot: u32, hash: u32) -> Result<(), String> {
    create_stack(g, ped, parent, slot, hash, 1)
}

pub fn create_stack(g: &Game, ped: u64, parent: u64, slot: u32, hash: u32, count: i64) -> Result<(), String> {
    let Some(guid) = read::<[u64; 2]>(parent + 0x20) else { return Err("parent unreadable".into()) };
    let id = read::<u32>(ped + 0x9c).unwrap_or(0);
    let g = *g;
    crate::gamethread::call(move || unsafe {
        let base = g.base;
        let inv_of: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x050a_b0d0);
        let inv = inv_of(id);
        if !ptr_ok(inv) {
            return Err("no inventory".to_string());
        }
        let begin: unsafe extern "system" fn(u64, u32, u8, u64) -> u64 = std::mem::transmute(base + 0x02ec_2410);
        let mut txn = begin(inv, REASON_ADD, 0, 0);
        if txn == 0 {
            return Err("begin refused".to_string());
        }
        #[repr(C, align(16))]
        struct Op([u8; 0x240]);
        let mut op = Op([0; 0x240]);
        let zero = [0u64; 2];
        let init: unsafe extern "system" fn(*mut Op, u32, i64, *const [u64; 2], u32, u8, u32, *const [u64; 2], u64, u8) =
            std::mem::transmute(base + 0x02eb_a520);
        init(&mut op, hash, count, &guid, slot, 0, REASON_ADD, &zero, 0, 1);
        let add: unsafe extern "system" fn(u64, *mut Op, u8) -> u8 = std::mem::transmute(base + 0x015a_4f20);
        let ok = add(txn, &mut op, 0);
        let drop_op: unsafe extern "system" fn(*mut Op) = std::mem::transmute(base + 0x00bf_e920);
        drop_op(&mut op);
        let submit: unsafe extern "system" fn(u64, *mut u32, *mut u64) = std::mem::transmute(base + 0x00da_aba0);
        let mut out = 0u32;
        submit(inv, &mut out, &mut txn);
        if ok == 0 { Err(format!("op refused (txn id {out:#x})")) } else { Ok(()) }
    })
    .unwrap_or_else(|| Err("game thread timeout".into()))
}

const REASON_REMOVE: u32 = 0x3B8F_078A;

pub fn remove_item(g: &Game, ped: u64, item: u64) -> Result<(), String> {
    let (Some(key), Some(count), Some(def)) = (read::<[u64; 2]>(item + 0x20), read::<i64>(item + 0x18), read::<u64>(item + 0x38)) else {
        return Err("item unreadable".into());
    };
    let hash = read::<u32>(def + 0x08).unwrap_or(0);
    let id = read::<u32>(ped + 0x9c).unwrap_or(0);
    let g = *g;
    crate::gamethread::call(move || unsafe {
        let base = g.base;
        let inv_of: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x050a_b0d0);
        let inv = inv_of(id);
        if !ptr_ok(inv) {
            return Err("no inventory".to_string());
        }
        let begin: unsafe extern "system" fn(u64, u32, u8, u64) -> u64 = std::mem::transmute(base + 0x02ec_2410);
        let mut txn = begin(inv, REASON_REMOVE, 0, 0);
        if txn == 0 {
            return Err("begin refused".to_string());
        }
        #[repr(C, align(16))]
        struct Op([u8; 0x40]);
        let mut op = Op([0; 0x40]);
        op.0[0x10..0x14].copy_from_slice(&REASON_REMOVE.to_le_bytes());
        op.0[0x18..0x20].copy_from_slice(&key[0].to_le_bytes());
        op.0[0x20..0x28].copy_from_slice(&key[1].to_le_bytes());
        op.0[0x28..0x30].copy_from_slice(&count.to_le_bytes());
        op.0[0x30..0x34].copy_from_slice(&hash.to_le_bytes());
        let add: unsafe extern "system" fn(u64, *mut Op, u8) -> u8 = std::mem::transmute(base + 0x01d8_2990);
        let ok = add(txn, &mut op, 0);
        let submit: unsafe extern "system" fn(u64, *mut u32, *mut u64) = std::mem::transmute(base + 0x00da_aba0);
        let mut out = 0u32;
        submit(inv, &mut out, &mut txn);
        if ok == 0 { Err("op refused".to_string()) } else { Ok(()) }
    })
    .unwrap_or_else(|| Err("game thread timeout".into()))
}

#[derive(Clone, Copy)]
pub struct Item {
    pub ptr: u64,
    pub hash: u32,
    pub parent: u64,
    pub slot: u32,
}

fn inventory(g: &Game, ped: u64) -> u64 {
    let (base, id) = (g.base, read::<u32>(ped + 0x9c).unwrap_or(0));
    crate::gamethread::call(move || unsafe {
        let inv_of: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x050a_b0d0);
        inv_of(id)
    })
    .unwrap_or(0)
}

pub fn items(g: &Game, ped: u64) -> Vec<Item> {
    let inv = inventory(g, ped);
    let Some(c) = read::<u64>(inv + 0x10).filter(|&c| ptr_ok(c)) else { return Vec::new() };
    let (Some(n), Some(groups)) = (read::<u32>(c + 0x60), read::<u64>(c + 0x68).filter(|&p| ptr_ok(p))) else { return Vec::new() };
    let mut out = Vec::new();
    for gi in 0..u64::from(n.min(4096)) {
        let grp = groups + gi * 400;
        let Some(ctl) = read::<[u8; 16]>(grp) else { continue };
        for (k, &cb) in ctl.iter().enumerate() {
            if cb >= 0x80 {
                continue;
            }
            let Some(ptr) = read::<u64>(grp + 16 + k as u64 * 24 + 16).filter(|&p| ptr_ok(p)) else { continue };
            let hash = read::<u64>(ptr + 0x38).and_then(|d| read::<u32>(d + 0x08)).unwrap_or(0);
            out.push(Item { ptr, hash, parent: read(ptr + 0x30).unwrap_or(0), slot: read(ptr + 0x40).unwrap_or(0) });
        }
    }
    out
}

fn spot_of(slot: u32) -> Option<u32> {
    (0..40).find(|&k| joaat(&format!("slotid_vehicle_{k}")) == slot)
}

pub struct Garage {
    pub item: u64,
    pub spots: u32,
    pub property: u32,
}

pub fn garages(all: &[Item]) -> Vec<Garage> {
    let size = |h: u32| (1..=9).find(|&n| joaat(&format!("garage_0{n}")) == h);
    let by = |p: u64| all.iter().find(|i| i.ptr == p);
    all.iter()
        .filter_map(|i| {
            let spots = size(i.hash)?;
            let property = by(by(i.parent)?.parent)?.hash;
            Some(Garage { item: i.ptr, spots, property })
        })
        .collect()
}

pub fn cars(all: &[Item]) -> Vec<Item> {
    all.iter().filter(|i| spot_of(i.slot).is_some() && i.hash != 0).copied().collect()
}

fn shown_spots(n: u32) -> std::ops::Range<u32> {
    if n == 1 { 0..1 } else { 1..n }
}

pub fn free_spot(all: &[Item]) -> Option<(Garage, u32)> {
    let mut gs = garages(all);
    gs.sort_by_key(|g| g.spots);
    gs.into_iter().find_map(|g| {
        let spot = shown_spots(g.spots).find(|&k| !all.iter().any(|i| i.parent == g.item && spot_of(i.slot) == Some(k)))?;
        Some((g, spot))
    })
}

fn wait_new(g: &Game, ped: u64, parent: u64, slot: u32, before: &[Item]) -> Option<u64> {
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Some(i) = items(g, ped).into_iter().find(|i| i.parent == parent && i.slot == slot && !before.iter().any(|b| b.ptr == i.ptr)) {
            return Some(i.ptr);
        }
    }
    None
}

pub fn copy_car(g: &Game, ped: u64, src: u64) -> Result<String, String> {
    let all = items(g, ped);
    let Some(car) = all.iter().find(|i| i.ptr == src).copied() else { return Err("car not found".into()) };
    let Some((garage, spot)) = free_spot(&all) else { return Err("no free garage spot".into()) };
    let slot = joaat(&format!("slotid_vehicle_{spot}"));
    create_item(g, ped, garage.item, slot, car.hash)?;
    let root = wait_new(g, ped, garage.item, slot, &all).ok_or("the car item did not appear")?;
    std::thread::sleep(std::time::Duration::from_millis(500));
    let now = items(g, ped);
    let mut made = 0;
    for part in all.iter().filter(|i| i.parent == src) {
        if now.iter().any(|i| i.parent == root && i.slot == part.slot) {
            continue;
        }
        create_item(g, ped, root, part.slot, part.hash)?;
        made += 1;
    }
    let Some(mut block) = crate::mem::read_bytes(src + 0x50, 0x38) else { return Err("source vehicle data unreadable".into()) };
    let serial = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos()) | 1).to_le_bytes();
    block[0x0c..0x10].copy_from_slice(&serial);
    block[0x1c] = 0x30;
    block[0x20..0x24].copy_from_slice(&garage.property.to_le_bytes());
    crate::gamethread::call(move || unsafe { std::ptr::copy_nonoverlapping(block.as_ptr(), (root + 0x50) as *mut u8, block.len()) });
    Ok(format!("copied with {made} parts to spot {spot} of garage {:08x}", garage.property))
}

struct Snapshot {
    hash: u32,
    parts: Vec<(u32, u32)>,
    block: Vec<u8>,
    mark: u8,
}

fn snapshot(all: &[Item], car: &Item) -> Option<Snapshot> {
    Some(Snapshot {
        hash: car.hash,
        parts: all.iter().filter(|i| i.parent == car.ptr).map(|i| (i.slot, i.hash)).collect(),
        block: crate::mem::read_bytes(car.ptr + 0x50, 0x38)?,
        mark: read::<u8>(car.ptr + 0x44)?,
    })
}

fn rebuild(g: &Game, ped: u64, s: &Snapshot, parent: u64, slot: u32, place: (u8, u32, u8)) -> Result<u64, String> {
    let before = items(g, ped);
    create_item(g, ped, parent, slot, s.hash)?;
    let root = wait_new(g, ped, parent, slot, &before).ok_or("the car item did not appear")?;
    std::thread::sleep(std::time::Duration::from_millis(500));
    let now = items(g, ped);
    for &(pslot, phash) in &s.parts {
        if !now.iter().any(|i| i.parent == root && i.slot == pslot) {
            create_item(g, ped, root, pslot, phash)?;
        }
    }
    let mut block = s.block.clone();
    block[0x1c] = place.0;
    block[0x20..0x24].copy_from_slice(&place.1.to_le_bytes());
    let mark = place.2;
    crate::gamethread::call(move || unsafe {
        std::ptr::copy_nonoverlapping(block.as_ptr(), (root + 0x50) as *mut u8, block.len());
        *((root + 0x44) as *mut u8) = mark;
    });
    Ok(root)
}

pub fn swap_cars(g: &Game, ped: u64, a: u64, b: u64) -> Result<String, String> {
    let all = items(g, ped);
    let (Some(ca), Some(cb)) = (all.iter().find(|i| i.ptr == a).copied(), all.iter().find(|i| i.ptr == b).copied()) else { return Err("car not found".into()) };
    let (Some(sa), Some(sb)) = (snapshot(&all, &ca), snapshot(&all, &cb)) else { return Err("car unreadable".into()) };
    let place = |s: &Snapshot| (s.block[0x1c], u32::from_le_bytes(s.block[0x20..0x24].try_into().unwrap()), s.mark);
    remove_car(g, ped, a)?;
    remove_car(g, ped, b)?;
    rebuild(g, ped, &sa, cb.parent, cb.slot, place(&sb))?;
    rebuild(g, ped, &sb, ca.parent, ca.slot, place(&sa))?;
    Ok("swapped".into())
}

pub fn model_name(veh: u64) -> Option<String> {
    let h = read::<u32>(read::<u64>(veh + 0x20)? + 0x68)?;
    let text = crate::props::data_text("vehicle-names.txt")?;
    text.lines().map(str::trim).find(|n| joaat(n) == h).map(str::to_string)
}

const STOCK_PRESET: u32 = 0xa9a6_5866;

fn add_record(g: &Game, veh: u64) -> Option<u32> {
    let base = g.base;
    let r = crate::scriptthread::call(move || {
        let h = crate::scriptthread::handle_of(base, veh);
        crate::scriptthread::native(0xB06B_500D_CD93_7238, &[h[0], h[1], 1])
    })??;
    Some(r[0] as u32).filter(|&k| k != 0)
}

pub fn make_mine(g: &Game, ped: u64, veh: u64) -> Result<String, String> {
    let name = model_name(veh).ok_or("unknown model (not in vehicles.txt)")?;
    let hash = joaat(&format!("vehiclespec_{name}_base_spec_item"));
    let all = items(g, ped);
    let owner = cars(&all)
        .iter()
        .filter(|c| read::<u8>(c.ptr + 0x6d).is_some_and(|f| f & 0x08 != 0))
        .find_map(|c| read::<u32>(c.ptr + 0x58))
        .ok_or("no active car out: take your active car out once, so the mod knows who you are")?;
    let (garage, spot) = free_spot(&all).ok_or("no free garage spot")?;
    crate::spawn::clear_slot(g, veh, crate::spawn::TRACKER_SLOT);
    let key = add_record(g, veh).ok_or("the game made no record (50 in use?)")?;
    let mut block = vec![0u8; 0x38];
    block[0x18..0x1c].copy_from_slice(&key.to_le_bytes());
    block[0x08..0x0c].copy_from_slice(&owner.to_le_bytes());
    block[0x0c..0x10].copy_from_slice(&car_serial(g, veh).to_le_bytes());
    block[0x2c..0x30].copy_from_slice(&STOCK_PRESET.to_le_bytes());
    block[0x30] = 1;
    let s = Snapshot { hash, parts: Vec::new(), block, mark: 0 };
    rebuild(g, ped, &s, garage.item, joaat(&format!("slotid_vehicle_{spot}")), (0x30, garage.property, 0))?;
    Ok(format!("{name} is yours, as it looks: spot {spot} of garage {:08x} (record {key:08x})", garage.property))
}

pub fn tick(g: &Game) {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if now < LAST.load(std::sync::atomic::Ordering::Relaxed) + 2 {
        return;
    }
    LAST.store(now, std::sync::atomic::Ordering::Relaxed);
    let Ok(ped) = crate::game::player_ped(g) else { return };
    let all = items(g, ped);
    let marked: Vec<Item> = cars(&all).into_iter().filter(|c| read::<u8>(c.ptr + 0x44) == Some(1)).collect();
    let out = |c: &Item| read::<u8>(c.ptr + 0x6d).is_some_and(|f| f & 0x08 != 0);
    for c in &marked {
        let owner = read::<u32>(c.ptr + 0x58);
        let twin = marked.iter().any(|o| o.ptr != c.ptr && read::<u32>(o.ptr + 0x58) == owner && out(o));
        if out(c) || !twin {
            continue;
        }
        let Some((garage, spot)) = free_spot(&all) else { return crate::log!("garage: two active cars, no free spot to park one") };
        let Some(s) = snapshot(&all, c) else { return };
        let r = remove_car(g, ped, c.ptr).and_then(|_| rebuild(g, ped, &s, garage.item, joaat(&format!("slotid_vehicle_{spot}")), (0x30, garage.property, 0)));
        crate::log!("garage: parked the previous active car at spot {spot} of garage {:08x}: {r:?}", garage.property);
        return;
    }
}

pub fn copy_look(g: &Game, from: u64, to: u64) -> usize {
    let hashes = look_of(g, from);
    crate::log!("copy_look: {} items from {from:#x}", hashes.len());
    crate::spawn::install_items(g, to, &hashes)
}

fn look_of(g: &Game, veh: u64) -> Vec<u32> {
    let (base, id) = (g.base, read::<u32>(veh + 0x9c).unwrap_or(0));
    crate::gamethread::call(move || unsafe {
        let comp_of: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x04e6_8150);
        let comp = comp_of(id);
        let (n, list) = (read::<u32>(comp + 0x304).unwrap_or(0), read::<u64>(comp + 0x308).unwrap_or(0));
        (0..u64::from(n.min(512))).filter_map(|i| read::<u64>(list + 8 * i).filter(|&d| ptr_ok(d)).and_then(|d| read::<u32>(d + 0x20))).collect()
    })
    .unwrap_or_default()
}

const OWNED_DECOR: u32 = 0x05c8_8851;

const SERIAL_DECOR: u32 = 0x45ee_bd7d;

fn marker_of(owner: u32) -> Option<u32> {
    match owner {
        0x072b_3ff4 => Some(0x0d37_d8c8),
        0xd058_819f => Some(0xd283_e361),
        _ => None,
    }
}

pub fn attach_marker(g: &Game, owner: u32, veh: u64) -> bool {
    let Some(m) = marker_of(owner) else { return false };
    let base = g.base;
    crate::scriptthread::call(move || {
        let h = crate::scriptthread::handle_of(base, veh);
        let r = crate::scriptthread::native(0x65F4_5909_812A_5248, &[u64::from(m), h[0], h[1]]);
        for f in [9u64, 7, 8] {
            crate::scriptthread::native(0xC663_AE0D_5D96_8A80, &[u64::from(m), f]);
        }
        crate::scriptthread::native(0x4800_14E5_4CD3_3903, &[u64::from(m), 1]);
        r
    })
    .flatten()
    .is_some()
}

fn cars_with_serial(g: &Game, serial: u32, keep: u64) -> Vec<u64> {
    let Some(p) = crate::game::player_ped(g).ok().and_then(crate::game::world_position) else { return Vec::new() };
    let cars: Vec<u64> = crate::spawn::vehicles_near(g, [p[0], p[1]], 100_000.0).into_iter().filter(|&v| v != keep).collect();
    let base = g.base;
    crate::scriptthread::call(move || {
        cars.into_iter()
            .filter(|&v| {
                let h = crate::scriptthread::handle_of(base, v);
                crate::scriptthread::native(0xCB9B_2320_262E_3240, &[h[0], h[1], u64::from(SERIAL_DECOR)]).is_some_and(|r| r[0] & 0xff != 0)
                    && crate::scriptthread::native(0x889D_0264_BB24_9D8D, &[h[0], h[1], u64::from(SERIAL_DECOR)]).is_some_and(|r| r[0] as u32 == serial)
            })
            .collect()
    })
    .unwrap_or_default()
}

pub fn my_car(g: &Game, ped: u64) -> Result<u64, String> {
    let all = items(g, ped);
    let owner = character(g).ok_or("no player character")?;
    let storage = all.iter().find(|i| i.hash == PERSONAL_STORAGE).copied().ok_or("no personal storage")?;
    let car = cars(&all).into_iter().find(|c| c.parent == storage.ptr && read::<u32>(c.ptr + 0x58) == Some(owner)).ok_or("you have no active car")?;
    let serial = read::<u32>(car.ptr + 0x5c).ok_or("car unreadable")?;
    cars_with_serial(g, serial, 0).into_iter().next().ok_or_else(|| "your car is too far away (not loaded): call it from a garage".into())
}

fn send_away(g: &Game, serial: u32, keep: u64) -> usize {
    let hit = cars_with_serial(g, serial, keep);
    let base = g.base;
    let in_old = crate::scriptthread::call({
        let hit = hit.clone();
        move || {
            let ped = crate::scriptthread::native(0x6471_F11F_F69D_8A77, &[]).unwrap_or_default();
            hit.iter().any(|&v| {
                let h = crate::scriptthread::handle_of(base, v);
                crate::scriptthread::native(0xD864_4624_5C11_B5F8, &[ped[0], ped[1], h[0], h[1], 0]).is_some_and(|r| r[0] & 0xff != 0)
            })
        }
    })
    .unwrap_or(false);
    if in_old && let Ok(ped) = crate::game::player_ped(g) {
        crate::spawn::seat_driver(g, ped, keep);
        crate::nap(std::time::Duration::from_millis(300));
    }
    for &v in &hit {
        crate::spawn::delete_one(g, v);
    }
    hit.len()
}

pub fn legitimize(g: &Game, veh: u64, item: u64) -> bool {
    let (Some(guid), Some(serial), Some(d60), Some(d64), Some(d78), Some(flags)) = (
        read::<[u8; 16]>(item + 0x20),
        read::<u32>(item + 0x5c),
        read::<u32>(item + 0x60),
        read::<u32>(item + 0x64),
        read::<u32>(item + 0x78),
        read::<u32>(item + 0x6c),
    ) else {
        return false;
    };
    let base = g.base;
    let ok = crate::scriptthread::call(move || {
        let h = crate::scriptthread::handle_of(base, veh);
        let n = |id: u64, args: &[u64]| crate::scriptthread::native(id, args);
        let (set_int, set_bool) = (0xAD59_F6F0_1770_B280u64, 0x64E3_C88D_01D9_1B9Fu64);
        n(set_int, &[h[0], h[1], u64::from(SERIAL_DECOR), u64::from(serial)]);
        for (d, v) in [(0x7DCD_F36Du32, d60), (0x46AC_052A, d64), (0x8966_D371, d78)] {
            if v != 0 {
                n(set_int, &[h[0], h[1], u64::from(d), u64::from(v)]);
            }
        }
        for (bit, d) in [(32u32, OWNED_DECOR), (0x2_0000, 0x0C56_C4CE), (0x4_0000, 0x50B8_B193), (0x8_0000, 0xF150_65F5)] {
            if flags & bit != 0 {
                n(set_bool, &[h[0], h[1], u64::from(d), 1]);
            }
        }
        n(set_bool, &[h[0], h[1], 0x2819_DF1C, 1]);
        n(set_bool, &[h[0], h[1], 0xEFBE_AB71, 0]);
        n(0x61DE_A2C9_752A_9062, &[h[0], h[1], 0]);
        n(0x12C6_863A_44A5_C057, &[h[0], h[1], 1]);
        let ped = n(0x6471_F11F_F69D_8A77, &[]).unwrap_or_default();
        let inv = n(0x5C09_919C_EC2D_CB5D, &[ped[0], ped[1]]).map_or(u64::MAX, |r| r[0]);
        let (lo, hi) = (u64::from_le_bytes(guid[..8].try_into().unwrap()), u64::from_le_bytes(guid[8..].try_into().unwrap()));
        let words: [u32; 4] = [(lo >> 32) as u32, lo as u32, (hi >> 32) as u32, hi as u32];
        n(0x9B10_D2F1_0DC7_C11E, &[inv, h[0], h[1], words.as_ptr() as u64]).is_some()
    })
    .unwrap_or(false);
    let linked = linked_item(g, veh);
    crate::log!("legitimize {veh:#x} item {item:#x}: ran {ok}, engine link {linked:x?} (want {guid:02x?})");
    ok && linked == Some(guid)
}

pub fn linked_item(g: &Game, veh: u64) -> Option<[u8; 16]> {
    let (base, id) = (g.base, read::<u32>(veh + 0x9c)?);
    let comp = crate::gamethread::call(move || unsafe {
        let f: unsafe extern "system" fn(u32) -> u64 = std::mem::transmute(base + 0x050d_a490);
        f(id)
    })?;
    if comp == 0 {
        return None;
    }
    read::<[u8; 16]>(comp + 0x1038).filter(|g| g.iter().any(|&b| b != 0))
}

fn vehicle_of_handle(g: &Game, near: [f32; 3], h: [u64; 2]) -> Option<u64> {
    crate::spawn::vehicles_near(g, [near[0], near[1]], 30.0).into_iter().find(|&v| crate::scriptthread::handle_of(g.base, v) == h)
}

fn car_serial(g: &Game, veh: u64) -> u32 {
    let base = g.base;
    let fresh = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos()) | 1) as u64;
    crate::scriptthread::call(move || {
        let h = crate::scriptthread::handle_of(base, veh);
        let has = crate::scriptthread::native(0xCB9B_2320_262E_3240, &[h[0], h[1], u64::from(SERIAL_DECOR)]).is_some_and(|r| r[0] & 0xff != 0);
        if has {
            return crate::scriptthread::native(0x889D_0264_BB24_9D8D, &[h[0], h[1], u64::from(SERIAL_DECOR)]).map(|r| r[0] as u32);
        }
        crate::scriptthread::native(0xAD59_F6F0_1770_B280, &[h[0], h[1], u64::from(SERIAL_DECOR), fresh]);
        Some(fresh as u32)
    })
    .flatten()
    .unwrap_or(fresh as u32)
}

pub fn make_active(g: &Game, ped: u64, veh: u64) -> Result<String, String> {
    let name = model_name(veh).ok_or("unknown model")?;
    let hash = joaat(&format!("vehiclespec_{name}_base_spec_item"));
    let all = items(g, ped);
    let owner = character(g).ok_or("no player character")?;
    let storage = all.iter().find(|i| i.hash == PERSONAL_STORAGE).copied().ok_or("no personal storage")?;
    let old = cars(&all).into_iter().find(|c| c.parent == storage.ptr && read::<u32>(c.ptr + 0x58) == Some(owner));
    let serial = car_serial(g, veh);
    let mut parked = String::new();
    let (parent, slot, old_serial) = match old {
        Some(old) => {
            let mut s_old = snapshot(&all, &old).ok_or("active car unreadable")?;
            s_old.block[0x1d] &= !0x08;
            let old_serial = u32::from_le_bytes(s_old.block[0x0c..0x10].try_into().unwrap_or_default());
            if serial == old_serial {
                return Ok(format!("{name} is already your active car"));
            }
            let (garage, spot) = free_spot(&all).ok_or("no free garage spot for the old active car")?;
            remove_car(g, ped, old.ptr)?;
            rebuild(g, ped, &s_old, garage.item, joaat(&format!("slotid_vehicle_{spot}")), (0x30, garage.property, 0))?;
            parked = format!("; the old one is parked at spot {spot} of garage {:08x}", garage.property);
            (old.parent, old.slot, Some(old_serial))
        }
        None => {
            let used = |k: u32| all.iter().any(|i| i.parent == storage.ptr && i.slot == joaat(&format!("slotid_vehicle_{k}")));
            let pref = if owner == 0xd058_819f { 2 } else { 1 };
            let k = std::iter::once(pref).chain(0..40).find(|&k| !used(k)).ok_or("personal storage is full")?;
            (storage.ptr, joaat(&format!("slotid_vehicle_{k}")), None)
        }
    };
    crate::spawn::clear_slot(g, veh, crate::spawn::TRACKER_SLOT);
    let key = add_record(g, veh).ok_or("the game made no record (50 in use?)")?;
    let mut block = vec![0u8; 0x38];
    block[0x08..0x0c].copy_from_slice(&owner.to_le_bytes());
    block[0x0c..0x10].copy_from_slice(&serial.to_le_bytes());
    block[0x18..0x1c].copy_from_slice(&key.to_le_bytes());
    block[0x1d] = 0x08;
    block[0x2c..0x30].copy_from_slice(&STOCK_PRESET.to_le_bytes());
    block[0x30] = 1;
    let item = rebuild(g, ped, &Snapshot { hash, parts: Vec::new(), block, mark: 1 }, parent, slot, (0x30, 0, 1))?;
    legitimize(g, veh, item);
    attach_marker(g, owner, veh);
    let gone = old_serial.map_or(0, |s| send_away(g, s, veh));
    Ok(format!("{name} is your active car (record {key:08x}, {gone} old car(s) sent away){parked}"))
}

const PERSONAL_STORAGE: u32 = 0x9d96_6c16;

fn character(g: &Game) -> Option<u32> {
    let _ = g;
    crate::scriptthread::call(|| {
        let p = crate::scriptthread::native(0x26A8_372B_B81C_7A4F, &[])?;
        crate::scriptthread::native(0x6BB6_83FC_651C_CE47, &[p[0]]).map(|r| r[0] as u32)
    })
    .flatten()
    .filter(|&c| c == 0x072b_3ff4 || c == 0xd058_819f)
}

fn car_command(g: &Game, id: u64, veh: u64, key: u32) -> Option<u64> {
    let base = g.base;
    let r = crate::scriptthread::call(move || {
        let h = crate::scriptthread::handle_of(base, veh);
        crate::scriptthread::native(id, &[h[0], h[1], u64::from(key)])
    })??;
    Some(r[0])
}

pub fn link_record(g: &Game, veh: u64, key: u32) -> bool {
    car_command(g, 0x2EC7_87B5_B683_9B3A, veh, key).is_some_and(|r| r & 0xff != 0)
}

pub fn apply_record(g: &Game, veh: u64, key: u32) -> bool {
    car_command(g, 0xDE70_2723_84A8_16A7, veh, key).is_some_and(|r| r & 0xff != 0)
}

fn model_hash64(name: &str) -> Option<u64> {
    crate::props::data_text("vehicles.txt")?.lines().find_map(|l| {
        let mut f = l.split_whitespace();
        let h = f.next()?;
        (f.next()? == name).then(|| u64::from_str_radix(h, 16).ok())?
    })
}

pub fn bring_car(g: &Game, ped: u64, root: u64) -> Result<String, String> {
    let all = items(g, ped);
    let car = all.iter().find(|i| i.ptr == root).copied().ok_or("car not found")?;
    let key = read::<u32>(root + 0x68).filter(|&k| k != 0).ok_or("the car has no record yet")?;
    let (name, veh) = spawn_owned(g, ped, car.hash)?;
    let linked = link_record(g, veh, key);
    let looks = apply_record(g, veh, key);
    crate::log!("garage: brought {name} {veh:#x}, record {key:08x}: linked {linked}, look {looks}");
    Ok(format!("{name} brought (record {key:08x}: linked {linked}, look {looks})"))
}

fn spawn_owned(g: &Game, ped: u64, item_hash: u32) -> Result<(String, u64), String> {
    let names = crate::props::data_text("vehicle-names.txt").unwrap_or_default();
    let name = names.lines().map(str::trim).find(|n| joaat(&format!("vehiclespec_{n}_base_spec_item")) == item_hash).ok_or("unknown model")?.to_string();
    let model = model_hash64(&name).and_then(|h| crate::spawn::model_by_hash(g, h)).ok_or("model not spawnable here")?;
    let p = crate::game::world_position(ped).ok_or("no player position")?;
    let f = {
        let h = read::<[f32; 2]>(ped + 0x50).unwrap_or([0.0, 1.0]);
        let l = (h[0] * h[0] + h[1] * h[1]).sqrt().max(1e-3);
        [h[0] / l, h[1] / l]
    };
    let bottom = crate::spawn::model_info(g, model).and_then(|mi| read::<f32>(mi + 0x38)).unwrap_or(-0.5);
    let at = [p[0] + f[0] * 5.0, p[1] + f[1] * 5.0, p[2] - 1.0 - bottom + 0.05];
    let dir = [-f[1], f[0]];
    let veh = crate::spawn::spawn_vehicle_real(g, model, at, dir).ok_or("the car could not be made")?;
    crate::nap(std::time::Duration::from_millis(1500));
    crate::spawn::vehicle_to_world(g, veh, at, dir);
    Ok((name, veh))
}

pub fn call_car(g: &Game, ped: u64, root: u64) -> Result<String, String> {
    let all = items(g, ped);
    let car = all.iter().find(|i| i.ptr == root).copied().ok_or("car not found")?;
    let owner = character(g).ok_or("no player character")?;
    let storage = all.iter().find(|i| i.hash == PERSONAL_STORAGE).copied().ok_or("no personal storage")?;
    if car.parent == storage.ptr {
        return Err("that is an active car already".into());
    }
    let key = read::<u32>(root + 0x68).filter(|&k| k != 0).ok_or("the car has no record yet")?;
    let serial = read::<u32>(root + 0x5c).ok_or("car unreadable")?;
    let mut s_new = snapshot(&all, &car).ok_or("car unreadable")?;
    let old = cars(&all).into_iter().find(|c| c.parent == storage.ptr && read::<u32>(c.ptr + 0x58) == Some(owner));
    let names = crate::props::data_text("vehicle-names.txt").unwrap_or_default();
    let name = names.lines().map(str::trim).find(|n| joaat(&format!("vehiclespec_{n}_base_spec_item")) == car.hash).unwrap_or("car").to_string();
    let p = crate::game::world_position(ped).ok_or("no player position")?;
    let f = read::<[f32; 2]>(ped + 0x50).unwrap_or([0.0, 1.0]);
    let at = [p[0] + f[0] * 5.0, p[1] + f[1] * 5.0, p[2]];
    let heading = (-f[0]).atan2(f[1]).to_degrees();
    let h = crate::scriptspawn::vehicle_from_record(g, key, at, heading).ok_or("the game made no car from the record")?;
    let veh = vehicle_of_handle(g, at, h).ok_or("the new car was not found")?;
    s_new.block[0x08..0x0c].copy_from_slice(&owner.to_le_bytes());
    s_new.block[0x1d] |= 0x08;
    let garage_place = (0x30, u32::from_le_bytes(s_new.block[0x20..0x24].try_into().unwrap_or_default()), 0);
    remove_car(g, ped, root)?;
    let mut gone = 0;
    match old {
        Some(o) => {
            let mut s_old = snapshot(&all, &o).ok_or("active car unreadable")?;
            s_old.block[0x1d] &= !0x08;
            let old_serial = u32::from_le_bytes(s_old.block[0x0c..0x10].try_into().unwrap_or_default());
            remove_car(g, ped, o.ptr)?;
            rebuild(g, ped, &s_old, car.parent, car.slot, garage_place)?;
            let item = rebuild(g, ped, &s_new, o.parent, o.slot, (0x30, 0, 1))?;
            legitimize(g, veh, item);
            gone = send_away(g, old_serial, veh);
        }
        None => {
            let used = |k: u32| all.iter().any(|i| i.parent == storage.ptr && i.slot == joaat(&format!("slotid_vehicle_{k}")));
            let pref = if owner == 0xd058_819f { 2 } else { 1 };
            let k = std::iter::once(pref).chain(0..40).find(|&k| !used(k)).ok_or("personal storage is full")?;
            let item = rebuild(g, ped, &s_new, storage.ptr, joaat(&format!("slotid_vehicle_{k}")), (0x30, 0, 1))?;
            legitimize(g, veh, item);
        }
    }
    attach_marker(g, owner, veh);
    crate::log!("garage: called {name} {veh:#x} (serial {serial:08x}, record {key:08x}), {gone} old car(s) sent away");
    Ok(format!("{name} is here and is your active car{}", if gone > 0 { "; the old one went back to the garage" } else { "" }))
}

pub fn remove_car(g: &Game, ped: u64, root: u64) -> Result<usize, String> {
    let all = items(g, ped);
    let mut order = Vec::new();
    fn walk(all: &[Item], n: u64, out: &mut Vec<u64>) {
        for c in all.iter().filter(|i| i.parent == n) {
            walk(all, c.ptr, out);
        }
        out.push(n);
    }
    walk(&all, root, &mut order);
    for &i in &order {
        remove_item(g, ped, i)?;
    }
    Ok(order.len())
}

#[cfg(test)]
mod tests {
    #[test]
    fn joaat_matches_the_game() {
        assert_eq!(super::joaat("slotid_vehicle_0"), 0x2255_fa35);
        assert_eq!(super::joaat("vehiclespec_vivanite_base_spec_item"), 0x42a3_9b7a);
        assert_eq!(super::spot_of(0x1142_580e), Some(1));
    }

    #[test]
    fn free_spot_skips_taken_and_prefers_small_garages() {
        use super::{Item, free_spot, joaat};
        let it = |ptr, hash, parent, slot| Item { ptr, hash, parent, slot };
        let s0 = joaat("slotid_vehicle_0");
        let all = [
            it(1, 0x3ce7_6600, 0, 0), it(2, 0xeaaf_1456, 1, 0), it(3, joaat("garage_01"), 2, 0), it(4, 0x3a96_d083, 3, s0),
            it(5, 0x6b73_f22b, 0, 0), it(6, 0x1111, 5, 0), it(7, joaat("garage_02"), 6, 0),
            it(8, 0x2222, 0, 0), it(9, 0x3333, 8, 0), it(10, joaat("garage_01"), 9, 0),
        ];
        let (g, spot) = free_spot(&all).unwrap();
        assert_eq!((g.item, g.spots, g.property, spot), (10, 1, 0x2222, 0));
        let mut more = all.to_vec();
        more.push(it(11, 0x3a96_d083, 10, s0));
        let (g, spot) = free_spot(&more).unwrap();
        assert_eq!((g.item, spot), (7, 1));
    }
}
