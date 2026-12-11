// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

#![allow(dead_code)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};

pub static KEY_FP: AtomicU16 = AtomicU16::new(0);
pub static PAD_FP: AtomicU32 = AtomicU32::new(PAD_RB | PAD_DPAD_DOWN);

pub const PAD_CHOICES: [(u32, &str, &str); 6] = [
    (0, "Off", ""),
    (PAD_LB | PAD_DPAD_DOWN, "LB", "D-pad down"),
    (PAD_RB | PAD_DPAD_DOWN, "RB", "D-pad down"),
    (PAD_L3 | PAD_DPAD_DOWN, "L3", "D-pad down"),
    (PAD_R3 | PAD_DPAD_DOWN, "R3", "D-pad down"),
    (PAD_LB | PAD_RB, "LB", "RB"),
];

pub fn pad_choice() -> usize {
    let m = PAD_FP.load(Ordering::Relaxed);
    PAD_CHOICES.iter().position(|c| c.0 == m).unwrap_or(0)
}

pub fn step_pad(fwd: bool) -> String {
    let n = PAD_CHOICES.len();
    let k = (pad_choice() + if fwd { 1 } else { n - 1 }) % n;
    PAD_FP.store(PAD_CHOICES[k].0, Ordering::Relaxed);
    pad_label(k)
}

pub fn pad_label(k: usize) -> String {
    let (_, a, b) = PAD_CHOICES[k];
    if b.is_empty() { crate::lang::tr(a).to_string() } else { format!("{a} + {}", crate::lang::tr(b)) }
}

/// The buttons that open and close the menu on a controller: RB held, then the D-pad direction.
/// RB + D-pad left by default (worldsmith's, also the palmline runtime's mod menu chord, which it
/// leaves to this menu while it runs).
pub static PAD_OPEN: AtomicU32 = AtomicU32::new(PAD_RB | PAD_DPAD_LEFT);

pub const PAD_OPEN_CHOICES: [(u32, &str, &str, &str); 4] = [
    (PAD_RB | PAD_DPAD_LEFT, "RB", "D-pad left", "\u{2190}"),
    (PAD_RB | PAD_DPAD_RIGHT, "RB", "D-pad right", "\u{2192}"),
    (PAD_RB | PAD_DPAD_UP, "RB", "D-pad up", "\u{2191}"),
    (0, "Off", "", ""),
];

pub fn pad_open_choice() -> usize {
    let m = PAD_OPEN.load(Ordering::Relaxed);
    PAD_OPEN_CHOICES.iter().position(|c| c.0 == m).unwrap_or(0)
}

pub fn step_pad_open(fwd: bool) -> String {
    let n = PAD_OPEN_CHOICES.len();
    let k = (pad_open_choice() + if fwd { 1 } else { n - 1 }) % n;
    PAD_OPEN.store(PAD_OPEN_CHOICES[k].0, Ordering::Relaxed);
    pad_open_label(k)
}

pub fn pad_open_label(k: usize) -> String {
    let (_, a, b, _) = PAD_OPEN_CHOICES[k];
    if b.is_empty() { crate::lang::tr(a).to_string() } else { format!("{a} + {}", crate::lang::tr(b)) }
}

/// "RB + →": the open buttons as the menu's foot shows them.
pub fn pad_open_short() -> String {
    let (_, a, _, arrow) = PAD_OPEN_CHOICES[pad_open_choice()];
    if arrow.is_empty() { crate::lang::tr(a).to_string() } else { format!("{a} + {arrow}") }
}

/// Whether `held` (and `down`, newly pressed) is the press that opens or closes the menu.
pub fn is_pad_open(held: u32, down: u32) -> bool {
    let combo = PAD_OPEN.load(Ordering::Relaxed);
    let (hold, press) = (combo & (PAD_LB | PAD_RB), combo & !(PAD_LB | PAD_RB));
    combo != 0 && held & hold == hold && down & press != 0
}

pub const PAD_DPAD_UP: u32 = 0x0001;
pub const PAD_DPAD_DOWN: u32 = 0x0002;
pub const PAD_DPAD_LEFT: u32 = 0x0004;
pub const PAD_DPAD_RIGHT: u32 = 0x0008;
pub const PAD_START: u32 = 0x0010;
pub const PAD_BACK: u32 = 0x0020;
pub const PAD_L3: u32 = 0x0040;
pub const PAD_R3: u32 = 0x0080;
pub const PAD_LB: u32 = 0x0100;
pub const PAD_RB: u32 = 0x0200;
pub const PAD_A: u32 = 0x1000;
pub const PAD_B: u32 = 0x2000;
pub const PAD_X: u32 = 0x4000;
pub const PAD_Y: u32 = 0x8000;
pub const PAD_LT: u32 = 0x1_0000;
pub const PAD_RT: u32 = 0x2_0000;

const TRIGGER_ON: u8 = 60;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Gamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct State {
    packet: u32,
    gamepad: Gamepad,
}

type GetState = unsafe extern "system" fn(u32, *mut State) -> u32;

fn xinput() -> Option<GetState> {
    static FOUND: OnceLock<Option<GetState>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"] {
            let name: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
            let lib = unsafe { LoadLibraryW(name.as_ptr()) };
            if lib.is_null() {
                continue;
            }
            let proc = unsafe { GetProcAddress(lib, c"XInputGetState".as_ptr() as *const u8) };
            if let Some(p) = proc {
                return Some(unsafe { std::mem::transmute::<_, GetState>(p) });
            }
        }
        None
    })
}

fn pad_held(mask: u32) -> bool {
    mask != 0 && pad_buttons() & mask == mask
}

pub fn pad_buttons() -> u32 {
    let Some(get) = xinput() else { return 0 };
    let mut all = 0;
    for slot in 0..4 {
        let mut st = State::default();
        if unsafe { get(slot, &mut st) } != 0 {
            continue;
        }
        let mut down = u32::from(st.gamepad.buttons);
        if st.gamepad.left_trigger > TRIGGER_ON {
            down |= PAD_LT;
        }
        if st.gamepad.right_trigger > TRIGGER_ON {
            down |= PAD_RT;
        }
        all |= down;
    }
    all
}

pub fn down() -> bool {
    let key = KEY_FP.load(Ordering::Relaxed);
    if key != 0 && !crate::menu::is_open() && crate::pressed(key) {
        return true;
    }
    !crate::padmenu::active() && pad_held(PAD_FP.load(Ordering::Relaxed))
}
