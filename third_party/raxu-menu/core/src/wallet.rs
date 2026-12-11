// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::mem::{ptr_ok, read, read_bytes};
use std::sync::atomic::{AtomicU64, Ordering};

const CASH: u32 = 0x7C40_7083;
const SLOT: u32 = 0xF824_8DC6;
const STOCK: i64 = 20_000;
const RAISED: i64 = 0x7FFF_FFFF;
const FILL_FREE: u32 = 1_000_000;

static RAISED_AT: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);

fn find_entry(table: &[u8], slot: u32) -> Option<usize> {
    table.chunks_exact(16).position(|e| u32::from_le_bytes(e[8..12].try_into().unwrap()) == slot)
}

pub fn fill_amount() -> u32 {
    if RAISED_AT.load(Ordering::Relaxed) != 0 { FILL_FREE } else { STOCK as u32 }
}

fn entry_at(g: &Game) -> Option<u64> {
    let (db_p, def_f) = (g.base + g.build.offsets.item_db, g.base + g.build.offsets.item_def);
    let def = crate::gamethread::call(move || unsafe {
        let db = read::<u64>(db_p).filter(|&d| ptr_ok(d))?;
        let f: unsafe extern "system" fn(u64, u32) -> u64 = std::mem::transmute(def_f);
        Some(f(db, CASH))
    })??;
    let table = read::<u64>(def + 0x40).filter(|&t| ptr_ok(t))?;
    let n = read::<u16>(def + 0x48)? as usize;
    let i = find_entry(&read_bytes(table, n * 16)?, SLOT)?;
    Some(table + i as u64 * 16)
}

fn put(at: u64, from: &[i64], to: i64) -> bool {
    let ok = read::<i64>(at).is_some_and(|v| from.contains(&v)) && read::<u32>(at + 8) == Some(SLOT);
    if ok {
        unsafe { (at as *mut i64).write_unaligned(to) };
    }
    ok
}

pub fn tick(g: &Game) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    if now < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(now + 1000, Ordering::Relaxed);
    let want = crate::toggles::is_on(crate::toggles::WALLET);
    let had = RAISED_AT.load(Ordering::Relaxed);
    if !want && had == 0 {
        return;
    }
    if !want {
        restore();
        return;
    }
    let Some(at) = entry_at(g) else {
        if had == 0 {
            crate::log!("wallet: cash entry not found, cap left alone");
        }
        return;
    };
    if put(at, &[STOCK, RAISED], RAISED) {
        if had != at {
            crate::log!("wallet: cap lifted at {at:#x}");
        }
        RAISED_AT.store(at, Ordering::Relaxed);
    } else if had == 0 {
        crate::log!("wallet: unexpected entry at {at:#x}, cap left alone");
    }
}

pub fn restore() {
    let at = RAISED_AT.swap(0, Ordering::Relaxed);
    if at != 0 {
        let ok = put(at, &[RAISED, STOCK], STOCK);
        crate::log!("wallet: cap restored ({})", if ok { "ok" } else { "entry gone" });
    }
}

const CHARACTER_SLOTS: [u32; 2] = [0xDEA7_1BFA, 0xD07C_7F8D];
const BANKS: u32 = 0x33D9_3B8C;
const ACCOUNT: u32 = 0x00FC_0216;
const BANK_SLOT: u32 = 0x9E5F_7B71;

pub static BALANCES: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn character_of(all: &[crate::garage::Item], mut p: u64) -> Option<usize> {
    for _ in 0..8 {
        let it = all.iter().find(|i| i.ptr == p)?;
        if let Some(k) = CHARACTER_SLOTS.iter().position(|&s| s == it.slot) {
            return Some(k);
        }
        p = it.parent;
    }
    None
}

fn bank_stacks(all: &[crate::garage::Item]) -> Vec<(u64, i64)> {
    let hash_of = |p: u64| all.iter().find(|i| i.ptr == p).map_or(0, |i| i.hash);
    let accts: Vec<u64> = all.iter().filter(|i| i.hash == ACCOUNT && hash_of(i.parent) == BANKS).map(|i| i.ptr).collect();
    all.iter().filter(|i| i.hash == CASH && i.slot == BANK_SLOT && accts.contains(&i.parent)).map(|i| (i.ptr, read::<i64>(i.ptr + 0x18).unwrap_or(0))).collect()
}

pub fn refresh(g: &Game) {
    let Ok(ped) = crate::game::player_ped(g) else { return };
    let all = crate::garage::items(g, ped);
    if all.is_empty() {
        return;
    }
    let mut cash = [0i64; 2];
    for i in all.iter().filter(|i| i.hash == CASH && i.slot == SLOT) {
        if let Some(k) = character_of(&all, i.parent) {
            cash[k] += read::<i64>(i.ptr + 0x18).unwrap_or(0);
        }
    }
    let bank: i64 = bank_stacks(&all).iter().map(|x| x.1).sum();
    *BALANCES.lock().unwrap() = format!("cash ${} / ${}, bank ${bank}", cash[0], cash[1]);
}

pub fn empty_bank(g: &Game) -> String {
    let Ok(ped) = crate::game::player_ped(g) else { return "no player".into() };
    let stacks = bank_stacks(&crate::garage::items(g, ped));
    if stacks.is_empty() {
        return "the bank is already empty".into();
    }
    let total: i64 = stacks.iter().map(|x| x.1).sum();
    let failed = stacks.iter().filter(|s| crate::garage::remove_item(g, ped, s.0).is_err()).count();
    std::thread::sleep(std::time::Duration::from_millis(500));
    refresh(g);
    crate::log!("wallet: bank emptied (${total}, {failed} stacks refused)");
    if failed == 0 { format!("bank emptied (${total} gone)") } else { format!("{failed} of {} bank stacks refused", stacks.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(max: i64, slot: u32) -> [u8; 16] {
        let mut e = [0u8; 16];
        e[..8].copy_from_slice(&max.to_le_bytes());
        e[8..12].copy_from_slice(&slot.to_le_bytes());
        e
    }
    #[test]
    fn finds_slot() {
        let t = [entry(400_000, 0x9E5F_7B71), entry(20_000, SLOT), entry(-1, 0xCE54_8CF5)].concat();
        assert_eq!(find_entry(&t, SLOT), Some(1));
        assert_eq!(find_entry(&t, 1), None);
        assert_eq!(find_entry(&t[..40], SLOT), Some(1));
        assert_eq!(find_entry(&[], SLOT), None);
    }
    #[test]
    fn walks_items() {
        use crate::garage::Item;
        let it = |ptr, hash, parent, slot| Item { ptr, hash, parent, slot };
        let all = [it(1, 0x48C5_8E62, 0, 0), it(2, 0x4F31_C2D3, 1, CHARACTER_SLOTS[1]), it(3, 0x7B78_A969, 2, 0), it(4, 0xED7F_9A66, 3, 0), it(5, CASH, 4, SLOT), it(6, BANKS, 1, 0), it(7, ACCOUNT, 6, 0), it(8, CASH, 7, BANK_SLOT), it(9, CASH, 6, BANK_SLOT)];
        assert_eq!(character_of(&all, 4), Some(1));
        assert_eq!(character_of(&all, 7), None);
        assert_eq!(bank_stacks(&all).iter().map(|x| x.0).collect::<Vec<_>>(), [8]);
    }
}
