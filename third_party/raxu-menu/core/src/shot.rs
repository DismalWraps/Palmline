// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::log;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible};
use windows_sys::core::BOOL;

const SCALE: usize = 4;

unsafe extern "system" fn pick(h: HWND, out: LPARAM) -> BOOL {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(h, &mut pid);
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        if pid == GetCurrentProcessId() && IsWindowVisible(h) != 0 && r.right - r.left > 320 && !crate::menu::is_overlay(h) && !crate::esp::is_overlay(h) {
            *(out as *mut HWND) = h;
            return 0;
        }
    }
    1
}

pub(crate) fn game_window() -> Option<HWND> {
    let mut h: HWND = std::ptr::null_mut();
    unsafe { EnumWindows(Some(pick), &mut h as *mut HWND as LPARAM) };
    (!h.is_null()).then_some(h)
}

fn capture() -> Option<(usize, usize, Vec<u8>)> {
    let hwnd = game_window()?;
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut r);
        let (w, h) = ((r.right - r.left) as usize, (r.bottom - r.top) as usize);
        let wdc = GetDC(hwnd);
        let mem = CreateCompatibleDC(wdc);
        let bmp = CreateCompatibleBitmap(wdc, w as i32, h as i32);
        let old = SelectObject(mem, bmp as _);
        let mut px = vec![0u8; w * h * 4];
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w as i32;
        bi.bmiHeader.biHeight = -(h as i32);
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut grab = |px: &mut Vec<u8>| {
            GetDIBits(mem, bmp, 0, h as u32, px.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS);
        };
        PrintWindow(hwnd, mem, 2);
        grab(&mut px);
        if px.chunks_exact(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0) {
            BitBlt(mem, 0, 0, w as i32, h as i32, wdc, 0, 0, SRCCOPY);
            grab(&mut px);
        }
        SelectObject(mem, old);
        DeleteObject(bmp as _);
        DeleteDC(mem);
        ReleaseDC(hwnd, wdc);
        Some((w, h, px))
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn png(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(h * (w * 3 + 1));
    for y in 0..h {
        raw.push(0);
        raw.extend_from_slice(&rgb[y * w * 3..(y + 1) * w * 3]);
    }
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend(crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend((w as u32).to_be_bytes());
    ihdr.extend((h as u32).to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

pub fn shot(name: &str) {
    shot_region(name, SCALE, (0.0, 0.0, 1.0, 1.0));
}

pub fn grab(area: (f32, f32, f32, f32), scale: usize) -> Option<(usize, usize, Vec<u8>)> {
    let (w, h, px) = capture()?;
    let (x0, y0) = ((area.0 * w as f32) as usize, (area.1 * h as f32) as usize);
    let (cw, ch) = (((area.2 * w as f32) as usize).min(w - x0), ((area.3 * h as f32) as usize).min(h - y0));
    let (sw, sh) = (cw / scale, ch / scale);
    let mut rgb = Vec::with_capacity(sw * sh * 3);
    for y in 0..sh {
        for x in 0..sw {
            let i = ((y0 + y * scale) * w + x0 + x * scale) * 4;
            rgb.extend([px[i + 2], px[i + 1], px[i]]);
        }
    }
    Some((sw, sh, rgb))
}

pub fn in_front() -> bool {
    game_window().is_some_and(|h| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == h)
}

pub fn save(path: &std::path::Path, w: usize, h: usize, rgb: &[u8]) -> bool {
    std::fs::write(path, png(w, h, rgb)).is_ok()
}

pub fn shot_region(name: &str, scale: usize, area: (f32, f32, f32, f32)) {
    if !in_front() {
        log!("shot {name}: game window not in front; picture may be stale");
    }
    let Some((sw, sh, rgb)) = grab(area, scale) else { return log!("shot {name}: no game window") };
    if let Some(out) = crate::log::beside(&format!("{name}.png")) {
        let _ = save(&out, sw, sh, &rgb);
        log!("shot {name}: -> {}", out.display());
    }
}
