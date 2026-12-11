// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
use crate::locate::Game;
use crate::log;
use crate::mem::{ptr_ok, read, read_bytes};

const ENTITY_TYPE_PED: u8 = 3;
const HANDLE_IDX: u32 = 0x0001_ffff;
const PED_DUMP: usize = 0x100;
const ENTITY_POS: u64 = 0x70;

const ENTITY_CELL: u64 = 0x7c;
const CELL_UNIT: f32 = 32.0;

pub fn position(entity: u64) -> Option<[f32; 3]> {
    read(entity + ENTITY_POS)
}

pub fn world_position(entity: u64) -> Option<[f32; 3]> {
    let [x, y, z] = position(entity)?;
    let [cx, cy]: [i16; 2] = read(entity + ENTITY_CELL)?;
    Some([x + f32::from(cx) * CELL_UNIT, y + f32::from(cy) * CELL_UNIT, z])
}

pub fn player_ped(g: &Game) -> Result<u64, String> {
    let o = &g.build.offsets;
    let player: u64 = read(g.base + o.local_player).ok_or("local player global unreadable")?;
    if !ptr_ok(player) {
        return Err(format!("local player pointer {player:#x} not a pointer"));
    }
    let handle: u32 = read(player + 0x9c).ok_or("handle at player+0x9c unreadable")?;
    let idx = handle & HANDLE_IDX;
    if idx == HANDLE_IDX {
        return Err(format!("player {player:#x}: no ped handle ({handle:#x})"));
    }
    let mut why = Vec::new();
    for (name, rva) in [("entity_pools[3]", o.entity_pools + 3 * 8), ("ped_pool", o.ped_pool)] {
        let Some(pool) = read::<u64>(g.base + rva).filter(|&p| ptr_ok(p)) else {
            why.push(format!("{name}: no pool"));
            continue;
        };
        let storage: u64 = read(pool).unwrap_or(0);
        let elem = u64::from(read::<u32>(pool + 0x08).unwrap_or(0));
        let flags: u64 = read(pool + 0x28).unwrap_or(0);
        let occ: u32 = read(pool + 0x30).unwrap_or(0);
        if !ptr_ok(storage) || !ptr_ok(flags) || occ == 0 || !(1..=0x4_0000).contains(&elem) {
            why.push(format!("{name} {pool:#x}: bad header (storage {storage:#x} elem {elem:#x} occ {occ:#x})"));
            continue;
        }
        let flag: u32 = read(flags + u64::from(idx) * 4).unwrap_or(0);
        let ped = storage + u64::from(idx) * elem;
        let ty = read::<u8>(ped + 0x30).unwrap_or(0xff);
        if flag & occ == occ && ty == ENTITY_TYPE_PED {
            static NOTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if flag & 0x07fe_0000 != handle & 0xfffe_0000 && NOTED.swap(handle, std::sync::atomic::Ordering::Relaxed) != handle {
                log!("F5: note: generation mismatch, flag {flag:#x} handle {handle:#x} (used anyway)");
            }
            return Ok(ped);
        }
        why.push(format!("{name}: slot {idx} flag {flag:#x} type {ty} handle {handle:#x}"));
    }
    Err(why.join("; "))
}

pub fn dump_pools(g: &Game) {
    for n in 0..16u64 {
        let Some(pool) = read::<u64>(g.base + g.build.offsets.entity_pools + n * 8).filter(|&p| ptr_ok(p)) else {
            continue;
        };
        let storage: u64 = read(pool).unwrap_or(0);
        let elem = read::<u32>(pool + 0x08).unwrap_or(0);
        let a = read::<u32>(pool + 0x0c).unwrap_or(0);
        let b = read::<u32>(pool + 0x10).unwrap_or(0);
        let flags: u64 = read(pool + 0x28).unwrap_or(0);
        let occ = read::<u32>(pool + 0x30).unwrap_or(0);
        log!("F6: pool[{n}] {pool:#x} storage {storage:#x} elem {elem:#x} +0xc {a} +0x10 {b} occ {occ:#x}");
        if !ptr_ok(storage) || !ptr_ok(flags) || occ == 0 || !(1..=0x4_0000).contains(&elem) {
            continue;
        }
        let mut shown = 0;
        for i in 0..u64::from(a.max(b).min(4096)) {
            let flag = read::<u32>(flags + i * 4).unwrap_or(0);
            if flag & occ != occ {
                continue;
            }
            let ent = storage + i * u64::from(elem);
            let ty = read::<u8>(ent + 0x30).unwrap_or(0xff);
            let vt = read::<u64>(ent).unwrap_or(0).wrapping_sub(g.base);
            let p = world_position(ent).unwrap_or([f32::NAN; 3]);
            log!("    slot {i}: {ent:#x} type {ty} vtable +{vt:#x} at ({:.2}, {:.2}, {:.2})", p[0], p[1], p[2]);
            shown += 1;
            if shown == 3 {
                break;
            }
        }
    }
}

pub fn snapshot(g: &Game, prev: Option<&[u8]>) -> Option<Vec<u8>> {
    let ped = match player_ped(g) {
        Ok(ped) => ped,
        Err(why) => {
            log!("F5: no player ped: {why}");
            return None;
        }
    };
    let Some(now) = read_bytes(ped, PED_DUMP) else {
        log!("F5: ped {ped:#x} not readable");
        return None;
    };
    let p = world_position(ped).unwrap_or([f32::NAN; 3]);
    log!("F5: player ped {ped:#x} at ({:.2}, {:.2}, {:.2})", p[0], p[1], p[2]);
    if let Some(prev) = prev {
        for off in (0..PED_DUMP).step_by(4) {
            let a = f32::from_le_bytes(prev[off..off + 4].try_into().unwrap());
            let b = f32::from_le_bytes(now[off..off + 4].try_into().unwrap());
            let (ra, rb) = (a.to_bits(), b.to_bits());
            if ra == rb {
                continue;
            }
            log!("  +{off:#05x}: {ra:#010x} -> {rb:#010x} ({a:.3} -> {b:.3})");
        }
    }
    Some(now)
}

const DESC_POOL: u64 = 0x0999_e510;

pub fn dump_descs(g: &Game) {
    let Some(pool) = read::<u64>(g.base + DESC_POOL).filter(|&p| ptr_ok(p)) else {
        log!("F6: desc pool global unreadable");
        return;
    };
    let storage: u64 = read(pool).unwrap_or(0);
    let elem = read::<u32>(pool + 0x08).unwrap_or(0);
    let cap = read::<u32>(pool + 0x0c).unwrap_or(0);
    let live = read::<u32>(pool + 0x10).unwrap_or(0);
    let flags: u64 = read(pool + 0x28).unwrap_or(0);
    let occ = read::<u32>(pool + 0x30).unwrap_or(0);
    log!("F6: desc pool {pool:#x} storage {storage:#x} elem {elem:#x} cap {cap} live {live} occ {occ:#x}");
    if !ptr_ok(storage) || !ptr_ok(flags) || occ == 0 || !(1..=0x1000).contains(&elem) {
        return;
    }
    let mut shown = 0;
    for i in 0..u64::from(cap.min(65536)) {
        if read::<u32>(flags + i * 4).unwrap_or(0) & occ != occ {
            continue;
        }
        let at = storage + i * u64::from(elem);
        let Some(b) = read_bytes(at, elem as usize) else { continue };
        log!("  desc slot {i} at {at:#x}:");
        for row in b.chunks(16).enumerate() {
            let (r, c) = row;
            let words: Vec<String> = c.chunks(4).map(|w| {
                let v = u32::from_le_bytes(w.try_into().unwrap_or([0; 4]));
                let f = f32::from_bits(v);
                if f.is_finite() && f != 0.0 && f.abs() > 1e-4 && f.abs() < 1e5 { format!("{v:08x}({f:.3})") } else { format!("{v:08x}") }
            }).collect();
            log!("    +{:03x}: {}", r * 16, words.join(" "));
        }
        shown += 1;
        if shown == 3 {
            break;
        }
    }
}
