// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::log;
use crate::mem::read;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const SITE: u64 = 0x0112_9a48;
const EXPECT: u64 = u64::from_le_bytes([0x48, 0x89, 0xd9, 0xff, 0x50, 0x28, 0x44, 0x89]);

const ENTRY: u64 = 0x0112_7fb0;
const ENTRY_EXPECT: u64 = u64::from_le_bytes([0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54]);

static PATCHED_AT: AtomicU64 = AtomicU64::new(0);
static ENTRY_AT: AtomicU64 = AtomicU64::new(0);
static ENTRIES: Mutex<Option<HashMap<u64, u64>>> = Mutex::new(None);

extern "system" fn on_entry(ret: u64) {
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut m) = ENTRIES.try_lock() {
        *m.get_or_insert_with(HashMap::new).entry(ret).or_insert(0) += 1;
    }
    IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
}

fn entry_trampoline(back: u64) -> Vec<u8> {
    let mut c = vec![0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53];
    c.extend([0x48, 0x8b, 0x4c, 0x24, 0x38]);
    c.extend([0x48, 0x83, 0xec, 0x20]);
    c.extend([0x48, 0xb8]);
    c.extend((on_entry as extern "system" fn(u64) as usize as u64).to_le_bytes());
    c.extend([0xff, 0xd0]);
    c.extend([0x48, 0x83, 0xc4, 0x20]);
    c.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]);
    c.extend(ENTRY_EXPECT.to_le_bytes());
    c.extend([0xff, 0x25, 0, 0, 0, 0]);
    c.extend(back.to_le_bytes());
    c
}

pub(crate) fn patch(site: u64, expect: u64, code: impl FnOnce(u64) -> Vec<u8>, nops: usize) -> bool {
    patch_with(site, expect, |_, back| code(back), nops)
}

pub(crate) fn patch_with(site: u64, expect: u64, code: impl FnOnce(u64, u64) -> Vec<u8>, nops: usize) -> bool {
    if read::<u64>(site) != Some(expect) {
        log!("vmhook: unexpected bytes at {site:#x}; not hooking");
        return false;
    }
    let Some(t) = alloc_near(site) else { log!("vmhook: no memory near {site:#x}"); return false };
    let c = code(t, site + 5 + nops as u64);
    unsafe { std::ptr::copy_nonoverlapping(c.as_ptr(), t as *mut u8, c.len()) };
    let Ok(rel) = i32::try_from(t as i64 - (site as i64 + 5)) else { return false };
    let mut b = expect.to_le_bytes();
    b[0] = 0xe9;
    b[1..5].copy_from_slice(&rel.to_le_bytes());
    for k in 0..nops {
        b[5 + k] = 0x90;
    }
    unsafe { store_code(site, u64::from_le_bytes(b)) }
}
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static SEEN: Mutex<Option<HashMap<u64, (u64, [u64; 4], u64)>>> = Mutex::new(None);

extern "system" fn on_call(obj: u64, vtable: u64) {
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut m) = SEEN.try_lock() {
        let e = m.get_or_insert_with(HashMap::new).entry(obj).or_insert_with(|| {
            (vtable, read::<[u64; 4]>(obj + 8).unwrap_or([0; 4]), 0)
        });
        e.2 += 1;
    }
    IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
}

pub(crate) fn alloc_near(target: u64) -> Option<u64> {
    let start = target & !0xffff;
    for k in 1..16_000u64 {
        let at = start.checked_sub(k * 0x1_0000)?;
        let p = unsafe { VirtualAlloc(at as *const _, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) };
        if !p.is_null() {
            return Some(p as u64);
        }
    }
    None
}

fn trampoline(back: u64) -> Vec<u8> {
    let mut c = vec![0x48, 0x89, 0xd9];
    c.extend([0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
    c.extend([0x48, 0x83, 0xec, 0x28]);
    c.extend([0x48, 0x89, 0xc2]);
    c.extend([0x48, 0xb8]);
    c.extend((on_call as extern "system" fn(u64, u64) as usize as u64).to_le_bytes());
    c.extend([0xff, 0xd0]);
    c.extend([0x48, 0x83, 0xc4, 0x28]);
    c.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]);
    c.extend([0xff, 0x50, 0x28]);
    c.extend([0xff, 0x25, 0, 0, 0, 0]);
    c.extend(back.to_le_bytes());
    c
}

pub(crate) unsafe fn store_code(at: u64, value: u64) -> bool {
    let mut old = 0;
    unsafe {
        if VirtualProtect(at as *const _, 8, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        (*(at as *const AtomicU64)).store(value, Ordering::SeqCst);
        VirtualProtect(at as *const _, 8, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, 8);
    }
    true
}

pub fn install(g: &Game) {
    let site = g.base + SITE;
    if patch(site, EXPECT, trampoline, 1) {
        PATCHED_AT.store(site, Ordering::SeqCst);
    }
    let entry = g.base + ENTRY;
    if patch(entry, ENTRY_EXPECT, entry_trampoline, 3) {
        ENTRY_AT.store(entry, Ordering::SeqCst);
    }
    log!("vmhook: call site {}, entry {}", PATCHED_AT.load(Ordering::SeqCst) != 0, ENTRY_AT.load(Ordering::SeqCst) != 0);
}

pub fn remove() {
    let (site, entry) = (PATCHED_AT.swap(0, Ordering::SeqCst), ENTRY_AT.swap(0, Ordering::SeqCst));
    if site == 0 && entry == 0 {
        return;
    }
    if site != 0 {
        unsafe { store_code(site, EXPECT) };
    }
    if entry != 0 {
        unsafe { store_code(entry, ENTRY_EXPECT) };
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    while IN_FLIGHT.load(Ordering::SeqCst) != 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    log!("vmhook: removed");
}

pub fn report(g: &Game, out: &std::path::Path) -> (usize, usize) {
    let m = SEEN.lock().unwrap();
    let empty = HashMap::new();
    let m = m.as_ref().unwrap_or(&empty);
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| b.1.2.cmp(&a.1.2));
    let rva = |x: u64| {
        let r = x.wrapping_sub(g.base);
        if r < u64::from(g.build.size_of_image) { format!("+{r:#x}") } else { format!("{x:#x}") }
    };
    let mut s = String::new();
    for (obj, (vt, f, n)) in &v {
        s += &format!("{n:>8} {obj:#x} vt {} | {} {} {} {}\n", rva(*vt), rva(f[0]), rva(f[1]), rva(f[2]), rva(f[3]));
    }
    if let Some(e) = ENTRIES.lock().unwrap().as_ref() {
        let mut e: Vec<_> = e.iter().collect();
        e.sort_by(|a, b| b.1.cmp(a.1));
        s += "interpreter entries by caller:
";
        for (ret, n) in e {
            s += &format!("{n:>8} from {}
", rva(*ret));
        }
    }
    let _ = std::fs::write(out, s);
    let vts: std::collections::HashSet<u64> = m.values().map(|e| e.0).collect();
    (m.len(), vts.len())
}
