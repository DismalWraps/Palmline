// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use crate::lang::tr;
use crate::locate::Game;
use crate::log;
use crate::mem::{ptr_ok, read, read_bytes};
use crate::scriptthread::{PLAYER_PED_ID, handle_of, native};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub static MODE: AtomicUsize = AtomicUsize::new(0);
pub(crate) const MODES: [(&str, u8); 6] = [("Off", 0), ("People", 1), ("Vehicles", 2), ("People & vehicles", 3), ("Loot", 4), ("Everything", 7)];
const PEOPLE: u8 = 1;
const VEHICLES: u8 = 2;
const LOOT: u8 = 4;

fn mask() -> u8 {
    MODES[MODE.load(Ordering::Relaxed) % MODES.len()].1
}
pub static RANGE: AtomicUsize = AtomicUsize::new(1);
const RANGES: [f32; 4] = [50.0, 100.0, 200.0, 400.0];

const IS_PED_DEAD_OR_DYING: u64 = 0x7736_AFC7_CCE8_2124;
const IS_PED_A_COP: u64 = 0xCC53_2654_BF7A_E433;
const IS_PED_IN_COMBAT: u64 = 0x9959_D871_B7A6_0E03;
const GET_RELATIONSHIP_BETWEEN_PEDS: u64 = 0xF150_8EDE_145A_52C5;
const IS_LAW_ENFORCEMENT_VEHICLE: u64 = 0x1A22_2320_871F_DED3;
const IS_PED_IN_VEHICLE: u64 = 0xD864_4624_5C11_B5F8;
const GET_SCREEN_COORD_FROM_WORLD_COORD: u64 = 0x3374_F139_34AF_2850;

const POLICE: u8 = 1;
const HOSTILE: u8 = 2;
const DEAD: u8 = 4;
const MINE: u8 = 8;

static TAGS: Mutex<Option<HashMap<(u64, u32), u8>>> = Mutex::new(None);
static HWND_: AtomicUsize = AtomicUsize::new(0);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub fn label() -> String {
    format!("{}: {}", tr("ESP"), tr(MODES[MODE.load(Ordering::Relaxed) % MODES.len()].0))
}

pub fn range_label() -> String {
    format!("{}: {} m", tr("ESP range"), RANGES[RANGE.load(Ordering::Relaxed) % 4])
}

pub fn cycle() -> String {
    MODE.store((MODE.load(Ordering::Relaxed) + 1) % MODES.len(), Ordering::Relaxed);
    label()
}

pub fn prev() -> String {
    MODE.store((MODE.load(Ordering::Relaxed) + MODES.len() - 1) % MODES.len(), Ordering::Relaxed);
    label()
}

pub fn prev_range() -> String {
    RANGE.store((RANGE.load(Ordering::Relaxed) + 3) % 4, Ordering::Relaxed);
    range_label()
}

pub fn cycle_range() -> String {
    RANGE.store((RANGE.load(Ordering::Relaxed) + 1) % 4, Ordering::Relaxed);
    range_label()
}

pub(crate) fn is_overlay(h: HWND) -> bool {
    h as usize == HWND_.load(Ordering::Relaxed)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn f3(b: &[u8], at: usize) -> [f32; 3] {
    let f = |i: usize| f32::from_le_bytes(b[at + 4 * i..at + 4 * i + 4].try_into().unwrap());
    [f(0), f(1), f(2)]
}

fn unpack(b: &[u8], at: usize) -> [f32; 3] {
    let [x, y, z] = f3(b, at);
    let c = |i: usize| f32::from(i16::from_le_bytes([b[at + 12 + 2 * i], b[at + 13 + 2 * i]])) * 32.0;
    [x + c(0), y + c(1), z]
}

struct Cam {
    right: [f32; 3],
    fwd: [f32; 3],
    up: [f32; 3],
    pos: [f32; 3],
    t: f32,
    aspect: f32,
}

fn camera(g: &Game) -> Option<Cam> {
    let b = read_bytes(g.base + g.build.offsets.camera, 0x54)?;
    let fov = f32::from_le_bytes(b[0x50..0x54].try_into().unwrap());
    let [w, h]: [i32; 2] = read(g.base + g.build.offsets.render_size)?;
    let aspect = if w > 0 && h > 0 { w as f32 / h as f32 } else { 16.0 / 9.0 };
    (1.0..170.0).contains(&fov).then(|| Cam { right: f3(&b, 0), fwd: f3(&b, 0x10), up: f3(&b, 0x20), pos: unpack(&b, 0x30), t: (fov.to_radians() / 2.0).tan(), aspect })
}

fn project(c: &Cam, p: [f32; 3]) -> Option<(f32, f32)> {
    let d = sub(p, c.pos);
    let depth = dot(d, c.fwd);
    (depth > 0.1).then(|| (0.5 + 0.5 * dot(d, c.right) / (depth * c.t * c.aspect), 0.5 - 0.5 * dot(d, c.up) / (depth * c.t)))
}

struct Ent {
    ptr: u64,
    generation: u32,
    vehicle: bool,
    arch: u64,
    rows: [[f32; 3]; 3],
    pos: [f32; 3],
}

fn walk(g: &Game, n: u64, skip: u64, from: [f32; 3], range: f32, out: &mut Vec<Ent>) {
    let ptr = |a: u64| read::<u64>(a).filter(|&v| ptr_ok(v)).unwrap_or(0);
    let pool = ptr(g.base + g.build.offsets.entity_pools + n * 8);
    if pool == 0 {
        return;
    }
    let (storage, elem, cap, flags, occ) = (ptr(pool), u64::from(read::<u32>(pool + 8).unwrap_or(0)), read::<u32>(pool + 0xc).unwrap_or(0).min(4096), ptr(pool + 0x28), read::<u32>(pool + 0x30).unwrap_or(0));
    if storage == 0 || flags == 0 || occ == 0 || !(0x80..=0x4_0000).contains(&elem) {
        return;
    }
    let Some(fl) = read_bytes(flags, cap as usize * 4) else { return };
    for (i, f) in fl.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).enumerate() {
        let ptr = storage + i as u64 * elem;
        if f & occ != occ || ptr == skip {
            continue;
        }
        let Some(b) = read_bytes(ptr, 0x80) else { continue };
        let pos = unpack(&b, 0x70);
        if b[0x30] != n as u8 || dot(sub(pos, from), sub(pos, from)) > range * range {
            continue;
        }
        let arch = u64::from_le_bytes(b[0x20..0x28].try_into().unwrap());
        out.push(Ent { ptr, generation: f & 0x07fe_0000, vehicle: n == 2, arch, rows: [f3(&b, 0x40), f3(&b, 0x50), f3(&b, 0x60)], pos });
    }
}

fn entities(g: &Game) -> Option<(u64, Vec<Ent>)> {
    let mode = mask();
    let me = crate::game::player_ped(g).ok()?;
    let at = crate::game::world_position(me)?;
    let range = RANGES[RANGE.load(Ordering::Relaxed) % 4];
    let mut v = Vec::new();
    if mode & PEOPLE != 0 {
        walk(g, 3, me, at, range, &mut v);
    }
    if mode & VEHICLES != 0 {
        walk(g, 2, me, at, range, &mut v);
    }
    Some((me, v))
}

pub fn tick(g: &Game) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if mask() & LOOT == 0 {
        LOOT_SEEN.lock().unwrap().clear();
    }
    if mask() == 0 {
        *TAGS.lock().unwrap() = None;
        return;
    }
    {
        let mut l = LAST.lock().unwrap();
        if l.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *l = Some(Instant::now());
    }
    if mask() & LOOT != 0 {
        loot_scan(g);
    }
    if mask() & (PEOPLE | VEHICLES) == 0 {
        return;
    }
    let g = *g;
    let r = crate::scriptthread::call(move || {
        let t = Instant::now();
        let (_, ents) = entities(&g)?;
        let me = native(PLAYER_PED_ID, &[])?;
        let yes = |id: u64, a: &[u64]| native(id, a).is_some_and(|r| r[0] & 0xff != 0);
        let tags: HashMap<(u64, u32), u8> = ents
            .iter()
            .map(|e| {
                let h = handle_of(g.base, e.ptr);
                let tag = if e.vehicle {
                    (if yes(IS_LAW_ENFORCEMENT_VEHICLE, &h) { POLICE } else { 0 }) | if yes(IS_PED_IN_VEHICLE, &[me[0], me[1], h[0], h[1], 0, 0, 0]) { MINE } else { 0 }
                } else if yes(IS_PED_DEAD_OR_DYING, &[h[0], h[1], 1]) {
                    DEAD
                } else {
                    let hostile = yes(IS_PED_IN_COMBAT, &[h[0], h[1], me[0], me[1]]) || native(GET_RELATIONSHIP_BETWEEN_PEDS, &[h[0], h[1], me[0], me[1]]).is_some_and(|r| r[0] as u32 == 5);
                    (if yes(IS_PED_A_COP, &h) { POLICE } else { 0 }) | if hostile { HOSTILE } else { 0 }
                };
                ((e.ptr, e.generation), tag)
            })
            .collect();
        Some((tags, t.elapsed()))
    })
    .flatten();
    if let Some((tags, took)) = r {
        static N: AtomicUsize = AtomicUsize::new(0);
        if N.fetch_add(1, Ordering::Relaxed) % 240 == 0 {
            log!("esp: classified {} entities in {} us (script thread)", tags.len(), took.as_micros());
        }
        *TAGS.lock().unwrap() = Some(tags);
    }
}

fn vehicle_name(hash: u64) -> Option<&'static str> {
    static NAMES: OnceLock<HashMap<u64, String>> = OnceLock::new();
    crate::props::cached(&NAMES, &["vehicles.txt"], || {
            crate::props::data_text("vehicles.txt")
                .unwrap_or_default()
                .lines()
                .filter_map(|l| {
                    let mut w = l.split(' ');
                    Some((u64::from_str_radix(w.next()?, 16).ok()?, w.next()?.to_string()))
                })
                .collect()
        })?
        .get(&hash)
        .map(String::as_str)
}

fn screen_box(c: &Cam, e: &Ent, w: f32, h: f32) -> Option<RECT> {
    let bx = read_bytes(e.arch + 0x30, 0x1c).filter(|_| ptr_ok(e.arch));
    let (mut lo, mut hi) = bx.map_or(([-0.4, -0.4, -1.0], [0.4, 0.4, 1.0]), |b| (f3(&b, 0), f3(&b, 0x10)));
    if !(0..3).all(|i| lo[i].is_finite() && hi[i].is_finite() && lo[i] < hi[i] && hi[i] - lo[i] < 60.0) {
        (lo, hi) = ([-0.4, -0.4, -1.0], [0.4, 0.4, 1.0]);
    }
    if !e.vehicle {
        (lo[0], hi[0], lo[1], hi[1]) = (-0.3, 0.3, -0.25, 0.25);
    }
    let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for k in 0..8 {
        let o = [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }];
        let p: [f32; 3] = std::array::from_fn(|i| e.pos[i] + e.rows[0][i] * o[0] + e.rows[1][i] * o[1] + e.rows[2][i] * o[2]);
        let (x, y) = project(c, p)?;
        (l, t, r, b) = (l.min(x * w), t.min(y * h), r.max(x * w), b.max(y * h));
    }
    (r > 0.0 && b > 0.0 && l < w && t < h && r - l < w).then(|| RECT { left: l as i32, top: t as i32, right: r as i32 + 1, bottom: b as i32 + 1 })
}

pub fn check(g: &Game) -> String {
    let g = *g;
    let aspect = crate::shot::game_window()
        .map(|gw| {
            let mut r: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetClientRect(gw, &mut r) };
            r.right as f32 / r.bottom.max(1) as f32
        })
        .unwrap_or(16.0 / 9.0);
    crate::scriptthread::call(move || {
        let cam = camera(&g).ok_or("no camera")?;
        let mut ents = Vec::new();
        let me = crate::game::player_ped(&g).map_err(|_| "no player")?;
        let at = crate::game::world_position(me).ok_or("no player")?;
        walk(&g, 3, 0, at, 60.0, &mut ents);
        walk(&g, 2, 0, at, 60.0, &mut ents);
        let mut out = vec![format!("window aspect {aspect:.3}, render aspect {:.3}", cam.aspect)];
        for e in ents.iter().take(10) {
            let (mut x, mut y) = (-2.0f32, -2.0f32);
            let v = crate::scriptthread::v3(e.pos);
            let ok = native(GET_SCREEN_COORD_FROM_WORLD_COORD, &[v[0], v[1], &mut x as *mut f32 as u64, &mut y as *mut f32 as u64]).map(|r| r[0] & 0xff);
            let ours = project(&cam, e.pos);
            out.push(format!("{:#x} {} game {ok:?} ({x:.4}, {y:.4}) ours {:.4?}", e.ptr, if e.vehicle { "veh" } else { "ped" }, ours));
        }
        Ok::<_, &str>(out.join("\n"))
    })
    .map_or_else(|| "no script thread".into(), |r| r.unwrap_or_else(str::to_string))
}

struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    font: HFONT,
    px: *mut u32,
    w: i32,
    h: i32,
    drawn: Vec<RECT>,
}

impl Surface {
    unsafe fn new(w: i32, h: i32) -> Option<Surface> {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(std::ptr::null_mut(), screen);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            let face: Vec<u16> = "Segoe UI".encode_utf16().chain([0]).collect();
            let font = CreateFontW(-(h * 17 / 1080).max(12), 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, ANTIALIASED_QUALITY as u32, 0, face.as_ptr());
            SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            Some(Surface { dc, bmp, old, font, px: bits.cast(), w, h, drawn: Vec::new() })
        }
    }

    fn fill(&mut self, r: &RECT, c: u32) {
        let (l, t, rr, b) = (r.left.clamp(0, self.w), r.top.clamp(0, self.h), r.right.clamp(0, self.w), r.bottom.clamp(0, self.h));
        if rr <= l {
            return;
        }
        for y in t..b {
            let row = unsafe { std::slice::from_raw_parts_mut(self.px.add((y * self.w) as usize), self.w as usize) };
            row[l as usize..rr as usize].fill(c);
        }
    }

    fn frame(&mut self, r: &RECT, k: i32, c: u32) {
        let c = c | 0xff00_0000;
        for e in [
            RECT { left: r.left, top: r.top, right: r.right, bottom: r.top + k },
            RECT { left: r.left, top: r.bottom - k, right: r.right, bottom: r.bottom },
            RECT { left: r.left, top: r.top, right: r.left + k, bottom: r.bottom },
            RECT { left: r.right - k, top: r.top, right: r.right, bottom: r.bottom },
        ] {
            self.fill(&e, c);
        }
        self.drawn.push(*r);
    }

    fn text(&mut self, x: i32, y: i32, s: &str, c: u32) -> RECT {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe { GetTextExtentPoint32W(self.dc, w.as_ptr(), w.len() as i32, &mut sz) };
        let pad = sz.cy / 6;
        let r = RECT { left: x - sz.cx / 2 - pad, top: y, right: x + sz.cx / 2 + pad + 1, bottom: y + sz.cy };
        self.fill(&r, 0xa000_0000);
        unsafe {
            SetTextColor(self.dc, (c >> 16) | (c & 0xff00) | ((c & 0xff) << 16));
            TextOutW(self.dc, r.left + pad, r.top, w.as_ptr(), w.len() as i32);
            GdiFlush();
        }
        let (l, t, rr, b) = (r.left.max(0), r.top.max(0), r.right.min(self.w), r.bottom.min(self.h));
        for y in t..b {
            for x in l..rr {
                let p = unsafe { &mut *self.px.add((y * self.w + x) as usize) };
                if *p & 0x00ff_ffff != 0 {
                    *p |= 0xff00_0000;
                }
            }
        }
        self.drawn.push(r);
        r
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteObject(self.font);
            DeleteDC(self.dc);
        }
    }
}

fn union(rs: &[RECT]) -> Option<RECT> {
    rs.iter().copied().reduce(|a, b| RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) })
}

unsafe fn render(g: &Game, h: HWND, s: &mut Surface, origin: POINT, full: bool) {
    let old = std::mem::take(&mut s.drawn);
    for r in &old {
        s.fill(r, 0);
    }
    let (w, hh) = (s.w as f32, s.h as f32);
    let k = (s.h / 540).max(1);
    if let (Some(cam), Some((me, ents))) = (camera(g), entities(g)) {
        let at = crate::game::world_position(me).unwrap_or(cam.pos);
        for l in LOOT_SEEN.lock().unwrap().iter() {
            let Some((x, y)) = project(&cam, l.pos) else { continue };
            let (x, y) = ((x * w) as i32, (y * hh) as i32);
            let r = RECT { left: x - 3 * k, top: y - 3 * k, right: x + 3 * k, bottom: y + 3 * k };
            if r.right < 0 || r.bottom < 0 || r.left > s.w || r.top > s.h {
                continue;
            }
            s.frame(&r, k, l.colour);
            let d = dot(sub(l.pos, at), sub(l.pos, at)).sqrt();
            s.text(x, r.bottom + k, &format!("{}  {d:.0} m", l.label), l.colour);
        }
        let tags = TAGS.lock().unwrap();
        for e in &ents {
            let tag = tags.as_ref().and_then(|t| t.get(&(e.ptr, e.generation))).copied().unwrap_or(0);
            if tag & MINE != 0 {
                continue;
            }
            let Some(r) = screen_box(&cam, e, w, hh) else { continue };
            let colour = match (e.vehicle, tag) {
                (_, t) if t & DEAD != 0 => 0x8a8a8a,
                (_, t) if t & POLICE != 0 => 0x3c8cff,
                (_, t) if t & HOSTILE != 0 => 0xff3030,
                (true, _) => 0xffb020,
                _ => 0xffffff,
            };
            s.frame(&r, k, colour);
            let d = dot(sub(e.pos, at), sub(e.pos, at)).sqrt();
            let mut l = format!("{d:.0} m");
            for (bit, name) in [(POLICE, " police"), (HOSTILE, " hostile"), (DEAD, " dead")] {
                if tag & bit != 0 {
                    l += name;
                }
            }
            let cx = (r.left + r.right) / 2;
            let below = s.text(cx, r.bottom + k, &l, colour);
            if e.vehicle
                && let Some(n) = read::<u64>(e.arch + 0x60).and_then(vehicle_name)
            {
                s.text(cx, below.bottom, n, colour);
            }
        }
    }
    let dirty = if full { Some(RECT { left: 0, top: 0, right: s.w, bottom: s.h }) } else { union(&[old, s.drawn.clone()].concat()) };
    let Some(mut dirty) = dirty else { return };
    dirty = RECT { left: dirty.left.max(0), top: dirty.top.max(0), right: dirty.right.min(s.w), bottom: dirty.bottom.min(s.h) };
    if dirty.right <= dirty.left || dirty.bottom <= dirty.top {
        return;
    }
    unsafe {
        let size = SIZE { cx: s.w, cy: s.h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: std::ptr::null_mut(),
            pptDst: &origin,
            psize: &size,
            hdcSrc: s.dc,
            pptSrc: &src,
            crKey: 0,
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: &dirty,
        };
        UpdateLayeredWindowIndirect(h, &info);
    }
}

fn run(g: Game) {
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class: Vec<u16> = "palmline_esp".encode_utf16().chain([0]).collect();
        let wc = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let h = CreateWindowExW(ex, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 64, 64, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if h.is_null() {
            UnregisterClassW(class.as_ptr(), inst);
            return log!("esp: overlay window not created");
        }
        HWND_.store(h as usize, Ordering::Relaxed);
        let mut surface: Option<Surface> = None;
        let (mut shown, mut gw, mut looked) = (false, None, Instant::now() - Duration::from_secs(5));
        let (mut frames, mut spent, mut since) = (0u32, Duration::ZERO, Instant::now());
        loop {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            let on = mask() != 0 && crate::game_focused();
            if !on {
                if shown {
                    ShowWindow(h, SW_HIDE);
                    shown = false;
                }
                surface = None;
                if !crate::nap(Duration::from_millis(200)) {
                    break;
                }
                continue;
            }
            if looked.elapsed() > Duration::from_secs(1) {
                gw = crate::shot::game_window();
                looked = Instant::now();
                SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
            let Some(gw) = gw else {
                if !crate::nap(Duration::from_millis(200)) {
                    break;
                }
                continue;
            };
            let t = Instant::now();
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(gw, &mut r);
            let mut o = POINT { x: 0, y: 0 };
            ClientToScreen(gw, &mut o);
            let fresh = surface.as_ref().is_none_or(|s| s.w != r.right || s.h != r.bottom);
            if fresh && r.right > 0 && r.bottom > 0 {
                surface = Surface::new(r.right, r.bottom);
            }
            if let Some(s) = surface.as_mut() {
                render(&g, h, s, o, fresh);
                if !shown {
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                    shown = true;
                }
            }
            (frames, spent) = (frames + 1, spent + t.elapsed());
            if since.elapsed() > Duration::from_secs(30) {
                log!("esp: {frames} frames in {:.0} s, {:.2} ms each (overlay thread)", since.elapsed().as_secs_f32(), spent.as_secs_f64() * 1000.0 / f64::from(frames.max(1)));
                (frames, spent, since) = (0, Duration::ZERO, Instant::now());
            }
            if !crate::nap(Duration::from_millis(15)) {
                break;
            }
        }
        drop(surface);
        HWND_.store(0, Ordering::Relaxed);
        DestroyWindow(h);
        UnregisterClassW(class.as_ptr(), inst);
    }
}

pub fn install(g: &Game) {
    let g = *g;
    *THREAD.lock().unwrap() = Some(std::thread::spawn(move || run(g)));
}

pub fn remove() {
    if let Some(t) = THREAD.lock().unwrap().take() {
        let _ = t.join();
    }
}

pub fn command(g: &Game, a: &[&str]) -> String {
    match a.first().copied() {
        Some("check") => check(g),
        Some(n) => {
            MODE.store(n.parse::<usize>().unwrap_or(0) % MODES.len(), Ordering::Relaxed);
            label()
        }
        None => {
            let t = TAGS.lock().unwrap();
            let n = |bit: u8| t.as_ref().map_or(0, |t| t.values().filter(|&&v| v & bit != 0).count());
            let loot: Vec<String> = LOOT_SEEN.lock().unwrap().iter().map(|l| l.label.clone()).collect();
            format!("{} / {}: {} classified, police {}, hostile {}, dead {}, mine {}; loot {}: {}", label(), range_label(), t.as_ref().map_or(0, HashMap::len), n(POLICE), n(HOSTILE), n(DEAD), n(MINE), loot.len(), loot.join(", "))
        }
    }
}

const OBJECT_POOL: u64 = 4;
const LOOT_CAP: usize = 40;
const IS_ENTITY_ATTACHED: u64 = 0x40A6_3F48_1195_29C5;
const IS_ENTITY_VISIBLE: u64 = 0x805B_FB35_0036_9134;

struct Loot {
    pos: [f32; 3],
    label: String,
    colour: u32,
}

static LOOT_SEEN: Mutex<Vec<Loot>> = Mutex::new(Vec::new());

fn loot_kind(weapon: bool, hash: u64) -> Option<(String, u32)> {
    static WEAPONS: OnceLock<HashMap<u64, String>> = OnceLock::new();
    static PROPS: OnceLock<HashMap<u64, (&'static str, u32)>> = OnceLock::new();
    let names = |file: &str| -> Vec<(u64, String, f32)> {
        crate::props::data_text(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut w = l.split(' ');
                let h = u64::from_str_radix(w.next()?, 16).ok()?;
                let n = w.next()?.to_string();
                let size = w.next().map_or(0.0, |s| s.split('x').filter_map(|x| x.parse::<f32>().ok()).fold(0.0, f32::max));
                Some((h, n, size))
            })
            .collect()
    };
    if weapon {
        let name = crate::props::cached(&WEAPONS, &["weapon-models.txt"], || names("weapon-models.txt").into_iter().map(|(h, n, _)| (h, n)).collect()).and_then(|w| w.get(&hash));
        return weapon_label(name.map(String::as_str)).map(|l| (l, 0xff7406));
    }
    crate::props::cached(&PROPS, &["names.txt"], || {
            names("names.txt")
                .into_iter()
                .filter(|(_, _, size)| *size < 1.0)
                .filter_map(|(h, n, _)| prop_label(&n).map(|l| (h, l)))
                .collect()
        })?
        .get(&hash)
        .map(|&(l, c)| (l.to_string(), c))
}

fn weapon_label(name: Option<&str>) -> Option<String> {
    let Some(n) = name else { return Some("weapon".into()) };
    let t: Vec<&str> = n.trim_start_matches("w_").split('_').collect();
    let class = match t.first().copied()? {
        "ar" => "rifle",
        "pi" => "pistol",
        "rv" => "revolver",
        "sg" => "shotgun",
        "smg" => "SMG",
        "sr" => "sniper",
        "mg" => "MG",
        "lr" => "launcher",
        "tr" => "rifle",
        "ex" => return Some(t.get(1).copied().unwrap_or("throwable").to_string()),
        "me" => return Some(t.get(1).copied().unwrap_or("melee").to_string()),
        "ammo" => return Some("ammo".into()),
        _ => return None,
    };
    (t.len() == 3).then(|| format!("{class} ({})", t[1]))
}

fn prop_label(n: &str) -> Option<(&'static str, u32)> {
    let has = |ws: &[&str]| ws.iter().any(|w| n.contains(w));
    if has(&["cash", "money", "dollar", "banknote"]) {
        Some(("cash", 0x40ff60))
    } else if has(&["coke", "weed", "meth", "drug", "molly", "heroin", "crack", "pills"]) {
        Some(("drugs", 0xff20d9))
    } else if n.contains("pickup") {
        Some(("pickup", 0x40eeff))
    } else {
        None
    }
}

fn loot_scan(g: &Game) {
    let ptr = |a: u64| read::<u64>(a).filter(|&v| ptr_ok(v)).unwrap_or(0);
    let Some(at) = crate::game::player_ped(g).ok().and_then(crate::game::world_position) else { return };
    let range = RANGES[RANGE.load(Ordering::Relaxed) % 4];
    let pool = ptr(g.base + g.build.offsets.entity_pools + OBJECT_POOL * 8);
    let (storage, elem, cap, flags, occ) = (ptr(pool), u64::from(read::<u32>(pool + 8).unwrap_or(0)), read::<u32>(pool + 0xc).unwrap_or(0).min(40_000), ptr(pool + 0x28), read::<u32>(pool + 0x30).unwrap_or(0));
    if pool == 0 || storage == 0 || flags == 0 || occ == 0 || !(0x80..=0x1000).contains(&elem) {
        return;
    }
    let Some(fl) = read_bytes(flags, cap as usize * 4) else { return };
    let fl: Vec<u32> = fl.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let weapon_vt = g.base + g.build.offsets.weapon_model_vt;
    let mut found: Vec<(f32, usize, u32, u64, [f32; 3], String, u32)> = Vec::new();
    const BLOCK: usize = 64;
    for b0 in (0..fl.len()).step_by(BLOCK) {
        let n = BLOCK.min(fl.len() - b0);
        if !fl[b0..b0 + n].iter().any(|&f| f & occ == occ) {
            continue;
        }
        let Some(buf) = read_bytes(storage + b0 as u64 * elem, n * elem as usize) else { continue };
        for i in 0..n {
            if fl[b0 + i] & occ != occ {
                continue;
            }
            let e = &buf[i * elem as usize..][..0x80];
            let pos = unpack(e, 0x70);
            let d2 = dot(sub(pos, at), sub(pos, at));
            if !(d2 <= range * range) {
                continue;
            }
            let arch = u64::from_le_bytes(e[0x20..0x28].try_into().unwrap());
            if !ptr_ok(arch) {
                continue;
            }
            let (Some(vt), Some(hash)) = (read::<u64>(arch), read::<u64>(arch + 0x60)) else { continue };
            if let Some((label, colour)) = loot_kind(vt == weapon_vt, hash) {
                found.push((d2, b0 + i, fl[b0 + i], storage + (b0 + i) as u64 * elem, pos, label, colour));
            }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.truncate(LOOT_CAP);
    let keep: Vec<bool> = if crate::toggles::dev_off(crate::toggles::DEV_LOOT) || found.is_empty() {
        vec![true; found.len()]
    } else {
        let g = *g;
        let check: Vec<(u64, u32, u64)> = found.iter().map(|f| (flags + f.1 as u64 * 4, f.2, f.3)).collect();
        crate::scriptthread::call(move || {
            let yes = |id: u64, h: [u64; 2]| native(id, &h).is_some_and(|r| r[0] & 0xff != 0);
            check
                .iter()
                .map(|&(fa, f, e)| {
                    if read::<u32>(fa) != Some(f) {
                        return false;
                    }
                    let h = handle_of(g.base, e);
                    h[0] != 0 && !yes(IS_ENTITY_ATTACHED, h) && yes(IS_ENTITY_VISIBLE, h)
                })
                .collect()
        })
        .unwrap_or_default()
    };
    let loot = found.into_iter().zip(keep).filter(|(_, k)| *k).map(|((_, _, _, _, pos, label, colour), _)| Loot { pos, label, colour }).collect();
    *LOOT_SEEN.lock().unwrap() = loot;
}

#[cfg(test)]
mod tests {
    #[test]
    fn loot_labels() {
        use super::{prop_label, weapon_label};
        assert_eq!(weapon_label(Some("w_pi_duke_01")).as_deref(), Some("pistol (duke)"));
        assert_eq!(weapon_label(Some("w_ar_kozlov_01_mag_01")), None);
        assert_eq!(weapon_label(Some("w_ammo_9mm_01")).as_deref(), Some("ammo"));
        assert_eq!(weapon_label(Some("w_me_knife_01")).as_deref(), Some("knife"));
        assert_eq!(weapon_label(Some("w_kit_binoculars_01")), None);
        assert_eq!(weapon_label(None).as_deref(), Some("weapon"));
        assert_eq!(prop_label("prop_am_com_cash_pile_pocket_01d").map(|x| x.0), Some("cash"));
        assert_eq!(prop_label("prop_am_com_drugs_coke_bagged_07a").map(|x| x.0), Some("drugs"));
        assert_eq!(prop_label("prop_chair_01"), None);
    }
}
