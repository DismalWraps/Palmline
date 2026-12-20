// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use crate::locate::Game;
use crate::log;
use crate::mem::read;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

pub const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
pub const IS_WAYPOINT_ACTIVE: u64 = 0x3954_A11B_DFD4_E440;
pub const GET_WAYPOINT_COORDS: u64 = 0x3C08_78C4_D64C_F2F8;
pub const GET_CLOSEST_VEHICLE: u64 = 0xC9BA_E7E4_AD0B_A2FC;
pub const GET_VEHICLE_ENGINE_HEALTH: u64 = 0xBC4D_DF7E_6F24_0053;
pub const GET_VEHICLE_PETROL_TANK_HEALTH: u64 = 0x92AF_6741_E1A5_64CA;
pub const SET_VEHICLE_FIXED: u64 = 0x562E_51A9_867E_ED7D;
pub const SET_VEHICLE_ON_GROUND_PROPERLY: u64 = 0xFE1F_80AD_8D9C_CCDA;
pub const ACTIVATE_PHYSICS: u64 = 0x0F1D_F8CF_8EFC_EE52;
pub const IS_VEHICLE_DRIVEABLE: u64 = 0xF09D_8C86_4792_D64E;
pub const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
pub const SET_ENTITY_COORDS: u64 = 0xF9F5_FD94_F97B_C258;
pub const GET_ID_OF_THIS_THREAD: u64 = 0x9410_969F_AAAD_A3CB;

const EXPECT: u64 = u64::from_le_bytes([0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x83]);
const PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30];

static HANDLERS: OnceLock<HashMap<u64, u64>> = OnceLock::new();
static GAME_BASE: AtomicU64 = AtomicU64::new(0);

pub fn game_base() -> u64 {
    GAME_BASE.load(Ordering::SeqCst)
}

type Job = Box<dyn FnOnce() + Send>;
static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());

type Affine = (u64, fn() -> bool, Box<dyn FnOnce(u64) + Send>);
static AFFINE: Mutex<Vec<Affine>> = Mutex::new(Vec::new());
static AT: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static ELECTED: AtomicU64 = AtomicU64::new(u64::MAX);
static ELECTED_SEEN: Mutex<Option<std::time::Instant>> = Mutex::new(None);

#[repr(C)]
struct Ctx {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

fn scan(base: u64) -> HashMap<u64, u64> {
    let mut ids: HashMap<u64, u64> = HashMap::new();
    let mut dup = std::collections::HashSet::new();
    let Some((t0, t1)) = crate::natives::text_range(base) else { return ids };
    let Some(pe) = read::<u32>(base + 0x3c).map(u64::from) else { return ids };
    let (Some(pd), Some(size)) = (read::<u32>(base + pe + 24 + 112 + 24), read::<u32>(base + pe + 24 + 112 + 28)) else { return ids };
    let Some(table) = crate::mem::read_bytes(base + u64::from(pd), size as usize) else { return ids };
    for e in table.chunks_exact(12) {
        let (b, end) = (base + u64::from(u32::from_le_bytes(e[0..4].try_into().unwrap())), base + u64::from(u32::from_le_bytes(e[4..8].try_into().unwrap())));
        if b < t0 || end > t1 || end - b < 0x10 {
            continue;
        }
        let Some(f) = crate::mem::read_bytes(b, (end - b).min(0x50) as usize) else { continue };
        let Some(q) = f.windows(4).position(|w| w == [0x83, 0x79, 0x10, 0x00]) else { continue };
        let mut tgt = None;
        for k in q + 4..(q + 16).min(f.len().saturating_sub(6)) {
            if f[k] == 0x78 {
                tgt = Some((b + k as u64 + 2).wrapping_add(f[k + 1] as i8 as i64 as u64));
                break;
            }
            if f[k] == 0x0f && f[k + 1] == 0x88 {
                tgt = Some((b + k as u64 + 6).wrapping_add(i32::from_le_bytes(f[k + 2..k + 6].try_into().unwrap()) as i64 as u64));
                break;
            }
        }
        let Some(t) = tgt.filter(|&t| t >= t0 && t + 24 <= t1) else { continue };
        let Some(c) = crate::mem::read_bytes(t, 24) else { continue };
        if let Some(k) = (0..14).find(|&k| (c[k] == 0x48 || c[k] == 0x49) && (0xb8..=0xbf).contains(&c[k + 1])) {
            let id = u64::from_le_bytes(c[k + 2..k + 10].try_into().unwrap());
            if ids.insert(id, b).is_some() {
                dup.insert(id);
            }
        }
    }
    for d in dup {
        ids.remove(&d);
    }
    ids
}

extern "system" fn on_tick() {
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    if OPEN.load(Ordering::SeqCst) && BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        crate::guard("script thread tick", || {
            if elected() {
                let jobs = QUEUE.try_lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
                for j in jobs {
                    j();
                }
                crate::toggles::tick();
                crate::aim::tick();
                crate::character::tick();
            }
            run_affine();
            crate::people::tick();
        });
        BUSY.store(false, Ordering::SeqCst);
    }
    IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
}

fn run_affine() {
    let mine: Vec<Affine> = {
        let Ok(mut q) = AFFINE.try_lock() else { return };
        if q.is_empty() {
            return;
        }
        let Some(id) = native(GET_ID_OF_THIS_THREAD, &[]).map(|r| r[0] as u32 as u64) else { return };
        let all = std::mem::take(&mut *q);
        let (mine, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|(t, want, _)| *t == id || (*t == 0 && want()));
        *q = rest;
        mine.into_iter().map(|(_, w, j)| (id, w, j)).collect()
    };
    for (id, _, j) in mine {
        j(id);
    }
}

pub fn call_in<R: Send + 'static>(thread: u64, want: fn() -> bool, wait: Duration, f: impl FnOnce() -> R + Send + 'static) -> Option<(R, u64)> {
    if !OPEN.load(Ordering::SeqCst) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    AFFINE.lock().unwrap().push((thread, want, Box::new(move |id| {
        let _ = tx.send((f(), id));
    })));
    let r = rx.recv_timeout(wait).ok();
    if r.is_none() {
        AFFINE.lock().unwrap().retain(|(t, w, _)| !(*t == thread && std::ptr::fn_addr_eq(*w, want)));
    }
    r
}

fn elected() -> bool {
    let Some(id) = native(GET_ID_OF_THIS_THREAD, &[]).map(|r| r[0] as u32 as u64) else { return false };
    let Ok(mut seen) = ELECTED_SEEN.try_lock() else { return false };
    let now = std::time::Instant::now();
    let cur = ELECTED.load(Ordering::SeqCst);
    if cur == id || cur == u64::MAX || seen.is_none_or(|t| now - t > Duration::from_secs(1)) {
        if cur != id {
            log!("scriptthread: running in game script thread {id}");
        }
        ELECTED.store(id, Ordering::SeqCst);
        *seen = Some(now);
        return true;
    }
    false
}

fn trampoline(back: u64) -> Vec<u8> {
    let mut c = vec![0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53];
    c.extend([0x48, 0x83, 0xec, 0x60]);
    for n in 0..6u8 {
        c.extend([0xf3, 0x0f, 0x7f, 0x44 | (n << 3), 0x24, n * 0x10]);
    }
    c.extend([0x48, 0x83, 0xec, 0x20]);
    c.extend([0x48, 0xb8]);
    c.extend((on_tick as extern "system" fn() as usize as u64).to_le_bytes());
    c.extend([0xff, 0xd0]);
    c.extend([0x48, 0x83, 0xc4, 0x20]);
    for n in 0..6u8 {
        c.extend([0xf3, 0x0f, 0x6f, 0x44 | (n << 3), 0x24, n * 0x10]);
    }
    c.extend([0x48, 0x83, 0xc4, 0x60]);
    c.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]);
    c.extend(PROLOGUE);
    c.extend([0xff, 0x25, 0, 0, 0, 0]);
    c.extend(back.to_le_bytes());
    c
}

pub fn install(g: &Game) {
    GAME_BASE.store(g.base, Ordering::SeqCst);
    let h = HANDLERS.get_or_init(|| scan(g.base));
    let Some(&site) = h.get(&PLAYER_PED_ID) else { return log!("scriptthread: {} commands bound, PLAYER_PED_ID not among them", h.len()) };
    if crate::vmhook::patch(site, EXPECT, trampoline, 2) {
        AT.store(site, Ordering::SeqCst);
        OPEN.store(true, Ordering::SeqCst);
    }
    log!("scriptthread: {} commands bound, hook {}", h.len(), OPEN.load(Ordering::SeqCst));
}

pub fn remove() {
    OPEN.store(false, Ordering::SeqCst);
    let site = AT.swap(0, Ordering::SeqCst);
    if site != 0 {
        unsafe { crate::vmhook::store_code(site, EXPECT) };
    }
    std::thread::sleep(Duration::from_millis(200));
    while IN_FLIGHT.load(Ordering::SeqCst) != 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    QUEUE.lock().unwrap().clear();
    AFFINE.lock().unwrap().clear();
}

pub fn call<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if !OPEN.load(Ordering::SeqCst) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    QUEUE.lock().unwrap().push(Box::new(move || {
        let _ = tx.send(f());
    }));
    rx.recv_timeout(Duration::from_secs(5)).ok()
}

pub fn native(id: u64, args: &[u64]) -> Option<[u64; 4]> {
    let &h = HANDLERS.get()?.get(&id)?;
    let mut a = [0u64; 32];
    a[..args.len()].copy_from_slice(args);
    let mut ret = [0u64; 16];
    let mut ctx = Ctx { args: a.as_mut_ptr(), ret: ret.as_mut_ptr(), argc: args.len() as i32, retc: 4 };
    let f: unsafe extern "system" fn(*mut Ctx) = unsafe { std::mem::transmute(h) };
    unsafe { f(&mut ctx) };
    Some([ret[0], ret[1], ret[2], ret[3]])
}

pub fn cmd(id: u64, args: &[u64]) -> Option<[u64; 4]> {
    let args = args.to_vec();
    call(move || native(id, &args)).flatten()
}

pub fn entity_cmd(base: u64, ent: u64, id: u64, rest: &[u64]) -> Option<[u64; 4]> {
    let rest = rest.to_vec();
    call(move || {
        let h = handle_of(base, ent);
        native(id, &[&h[..], &rest].concat())
    })
    .flatten()
}

pub fn v3(p: [f32; 3]) -> [u64; 2] {
    [u64::from(p[0].to_bits()) | (u64::from(p[1].to_bits()) << 32), u64::from(p[2].to_bits())]
}

pub fn to_v3(r: &[u64]) -> [f32; 3] {
    [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)]
}

/// The title's code section, for `entity_ok` (found once; `None` if the headers could not be read).
static TEXT: OnceLock<Option<(u64, u64)>> = OnceLock::new();

/// Whether `ent` still looks like one of the title's objects: its first two virtual functions lie in
/// the title's code. A pool slot found on the menu's thread can hold something else by the time the
/// script thread uses it (a car gone while the world loads), and the title's natives call the second
/// function of what they are given: a slot holding data there ended the run in GET_VEHICLE_BODY_HEALTH.
/// With the code section unknown, every object passes, as before.
pub fn entity_ok(base: u64, ent: u64) -> bool {
    let Some((lo, hi)) = *TEXT.get_or_init(|| crate::natives::text_range(base)) else { return true };
    let code = |v: u64| (lo..hi).contains(&v);
    crate::mem::ptr_ok(ent)
        && read::<u64>(ent)
            .filter(|&table| crate::mem::ptr_ok(table))
            .and_then(|table| read::<[u64; 2]>(table))
            .is_some_and(|[first, second]| code(first) && code(second))
}

/// The title's handle of the object at `ent`; the null handle (all zero, which the natives answer as
/// "no such entity") when `ent` is no longer one of its objects (`entity_ok`).
pub fn handle_of(base: u64, ent: u64) -> [u64; 2] {
    let mut h = [0u64; 2];
    if !entity_ok(base, ent) {
        return h;
    }
    let f: unsafe extern "system" fn(u64, *mut [u64; 2], i32) = unsafe { std::mem::transmute(base + 0x002a_6520) };
    unsafe { f(ent, &mut h, 2) };
    h
}

pub const SET_VEHICLE_HAS_BEEN_OWNED_BY_PLAYER: u64 = 0x12C6_863A_44A5_C057;
pub const SET_VEHICLE_DOORS_LOCKED: u64 = 0xF8A2_AA26_6908_7595;
pub const SET_VEHICLE_DOORS_LOCKED_FOR_ALL_PLAYERS: u64 = 0x56B7_0723_DC7E_6882;
pub const SET_VEHICLE_TINT_RGB: u64 = 0xF572_D40E_6E37_C972;
pub const IS_PED_IN_VEHICLE: u64 = 0xD864_4624_5C11_B5F8;
pub const IS_PED_SITTING_IN_ANY_VEHICLE: u64 = 0x1246_0107_7D95_5A79;
