//! The mod menu's keys (`apps/palmline` `modmenu`): F2 opens and closes
//! it, and nine slots fire mods' actions, Alt+Num1 to Alt+Num9 unless the
//! player bound them otherwise. The title is given none of these keys;
//! while the menu is open it is given no input at all, as with the
//! settings menu (F1), and the menu gets its actions instead.
//!
//! The numpad's digits are found in both NumLock states. With NumLock on
//! they are VK_NUMPAD1 to VK_NUMPAD9. With it off, Windows gives them the
//! virtual keys of the navigation block (End, Down, Page Down, ...), which
//! the key source (`GetAsyncKeyState`, scan codes made from the virtual
//! key) cannot tell from the navigation keys themselves. The window's
//! messages can: their scan code and extended flag ([`window_message`])
//! say which keys of the numpad are down, and only those count. Without
//! Alt the numpad keys are the title's as before (the flight keys of the
//! Classic PC profile).
//!
//! Alt with numpad digits also makes Windows compose a character (an Alt
//! code) when Alt is let go. [`window_message`] keeps the chord's key
//! messages and the character they compose from the title's window
//! procedure and from Windows' default handling (no beep); a bare Alt's
//! menu loop (`SC_KEYMENU`) is already refused in `lifecycle::window_proc`.
//!
//! On a pad, **RB + D-pad Left** opens the menu ([`PadChord`]): RB held,
//! then D-pad Left pressed. The pad is read unmapped (a `[pad]` remap
//! cannot take the chord away), and the title is not given that D-pad Left
//! until it is let go; RB itself reaches the title before the chord is
//! complete. While the menu is open, B closes it. Anything held when the
//! menu opens (the chord's RB and Left, a key) acts in the menu only once
//! it is let go and pressed again.
//!
//! What a press does is the app's: [`set_handler`] names the function the
//! poll thread calls with each [`Hit`]. Without one nothing here takes a key.
//!
//! A slot's key is bound in the settings menu (F1 > Mod hotkeys): it asks
//! for the next chord with [`capture_next`], which comes to the handler as
//! [`Hit::Captured`] whichever menu is open, and is not given to anything
//! else.
//!
//! The achievements list (`apps/palmline` `achievements`) has a key and pad
//! buttons of its own ([`set_list_keys`]: F10 and RB + D-pad Up unless the
//! player picked others), reported as [`Hit::List`]; while it is open the app
//! says so with [`set_menu_open`], as for the F2 menu, so the title gets no
//! input and the list gets the menu's actions, the mouse and, while
//! [`set_typing`] asks, the characters typed ([`Hit::Char`]).
//!
//! Palmline Social's overlay (`apps/palmline` `social`) likewise has a key
//! and pad buttons of its own ([`set_social_keys`]: F11 and RB + D-pad Down
//! unless the player picked others), reported as [`Hit::Social`]. Where the
//! player gave both the same buttons in part (RB + D-pad Up for the list,
//! LB + RB + D-pad Up for Social), the chord with more buttons wins.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{DOWN as DPAD_DOWN, KeyState, LEFT as DPAD_LEFT, LEFT_SHOULDER, PADS, PadState, RIGHT as DPAD_RIGHT, RIGHT_SHOULDER, UP as DPAD_UP};

/// The mod menu's key: F2.
pub const MENU_KEY: u8 = 0x71;

const LSHIFT: u8 = 0xA0;
const RSHIFT: u8 = 0xA1;
const LCONTROL: u8 = 0xA2;
const RCONTROL: u8 = 0xA3;
const LALT: u8 = 0xA4;
const RALT: u8 = 0xA5;

/// A key with the modifiers held with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Chord {
    /// The virtual key; a numpad digit (0x61..=0x69) means that numpad key
    /// in either NumLock state. 0: no key.
    pub vk: u8,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

impl Chord {
    /// No key: a slot bound to nothing.
    pub const NONE: Chord = Chord { vk: 0, alt: false, ctrl: false, shift: false };

    /// Alt with the numpad's digit `n` (1 to 9).
    pub const fn alt_num(n: u8) -> Chord {
        Chord { vk: 0x60 + n, alt: true, ctrl: false, shift: false }
    }
}

/// The slots' keys when the player bound none: Alt+Num1 to Alt+Num9.
pub const DEFAULT_SLOTS: [Chord; 9] = {
    let mut out = [Chord::NONE; 9];
    let mut i = 0;
    while i < 9 {
        out[i] = Chord::alt_num(i as u8 + 1);
        i += 1;
    }
    out
};

/// The numpad's digits: the digit, its virtual key with NumLock on, the
/// navigation key it gives with NumLock off, and its scan code (not
/// extended; the navigation block's own keys carry the E0 prefix).
const NUMPAD: [(u8, u8, u8, u32); 9] = [
    (1, 0x61, 0x23, 0x4F), // End
    (2, 0x62, 0x28, 0x50), // Down
    (3, 0x63, 0x22, 0x51), // Page Down
    (4, 0x64, 0x25, 0x4B), // Left
    (5, 0x65, 0x0C, 0x4C), // Clear (the numpad's own)
    (6, 0x66, 0x27, 0x4D), // Right
    (7, 0x67, 0x24, 0x47), // Home
    (8, 0x68, 0x26, 0x48), // Up
    (9, 0x69, 0x21, 0x49), // Page Up
];

/// The numpad digit of a key message's scan code: `None` for any other key,
/// and for the navigation block's keys (extended).
pub fn digit_of_scan(scan: u32, extended: bool) -> Option<u8> {
    if extended {
        return None;
    }
    NUMPAD.iter().find(|n| n.3 == scan).map(|n| n.0)
}

/// The numpad digit a held virtual key is: a NumLock-on digit always, a
/// NumLock-off one only while the window's messages say that numpad key is
/// down (`pad_down`, bit `n` for digit `n`).
fn digit_of_vk(vk: u8, pad_down: u16) -> Option<u8> {
    NUMPAD.iter().find(|n| n.1 == vk || (n.2 == vk && pad_down & (1 << n.0) != 0)).map(|n| n.0)
}

fn is_modifier(vk: u8) -> bool {
    matches!(vk, 0x10..=0x12 | LSHIFT..=RALT | 0x5B | 0x5C)
}

/// What the poll found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// F2: the mod menu opens or closes.
    Menu,
    /// Slot 1 to 9 was pressed.
    Slot(u8),
    /// While a key is being bound ([`capture_next`]): the chord pressed.
    Captured(Chord),
    /// While the menu is open: the menu's actions pressed (bits of
    /// `crate::settings` `UP`, `DOWN`, ...), with key repeat.
    Actions(u32),
    /// While the menu is open: the mouse did `what` at `at`, a point of
    /// the presenting window's client area (its size `client`)
    /// ([`menu_mouse`]).
    Mouse { at: (i32, i32), client: (u32, u32), what: crate::settings::MenuMouse },
    /// The achievements list's key or pad buttons ([`set_list_keys`]): it opens or closes.
    List,
    /// Palmline Social's overlay's key or pad buttons ([`set_social_keys`]): it opens or closes.
    Social,
    /// While the menu is open and typing is asked ([`set_typing`]): a character typed
    /// (Backspace as `'\u{8}'`).
    Char(char),
}

/// The pad buttons the achievements list can open with ([`set_list_keys`]), by their names:
/// the shoulder buttons held, then the D-pad direction pressed.
pub const LIST_PADS: [(&str, u32); 3] = [
    ("RB + D-pad Up", RIGHT_SHOULDER | DPAD_UP),
    ("RB + D-pad Right", RIGHT_SHOULDER | DPAD_RIGHT),
    ("LB + RB + D-pad Down", LEFT_SHOULDER | RIGHT_SHOULDER | DPAD_DOWN),
];

/// The pad buttons Palmline Social's overlay can open with ([`set_social_keys`]), by their
/// names: the shoulder buttons held, then the D-pad direction pressed.
pub const SOCIAL_PADS: [(&str, u32); 2] =
    [("RB + D-pad Down", RIGHT_SHOULDER | DPAD_DOWN), ("LB + RB + D-pad Up", LEFT_SHOULDER | RIGHT_SHOULDER | DPAD_UP)];

/// The keys' state between polls.
#[derive(Debug)]
pub(crate) struct Keys {
    slots: [Chord; 9],
    /// Slots whose key is down since they fired: kept from the title until
    /// it is let go, Alt or not.
    held: u16,
    menu_held: bool,
    /// The achievements list's key was down at the last poll.
    list_held: bool,
    /// Palmline Social's key was down at the last poll.
    social_held: bool,
    /// The next chord pressed is to be bound, not used.
    capture: bool,
    /// The keys down at the last poll (a bit per virtual key).
    before: [u64; 4],
}

fn bit(set: &[u64; 4], vk: u8) -> bool {
    set[usize::from(vk >> 6)] & (1 << (vk & 63)) != 0
}

impl Keys {
    pub(crate) fn new(slots: [Chord; 9]) -> Keys {
        Keys { slots, held: 0, menu_held: false, list_held: false, social_held: false, capture: false, before: [0; 4] }
    }

    /// One poll: takes the mod keys out of `keys` and says what was pressed.
    /// `pad_down`: the numpad digits down by the window's messages;
    /// `allowed`: F2 and the slots work (not while the settings menu is open).
    pub(super) fn filter(&mut self, keys: &mut Vec<KeyState>, pad_down: u16, allowed: bool) -> Vec<Hit> {
        let down = |keys: &[KeyState], vk: u8| keys.iter().any(|k| k.virtual_key == vk);
        let alt = down(keys, LALT) || down(keys, RALT);
        let ctrl = down(keys, LCONTROL) || down(keys, RCONTROL);
        let shift = down(keys, LSHIFT) || down(keys, RSHIFT);
        let mut now = [0u64; 4];
        for k in keys.iter() {
            now[usize::from(k.virtual_key >> 6)] |= 1 << (k.virtual_key & 63);
        }
        let before = std::mem::replace(&mut self.before, now);
        let mut hits = Vec::new();

        if self.capture {
            // The first key newly pressed, with the modifiers held; a NumLock-off
            // numpad key is named as its digit.
            let pressed = keys.iter().map(|k| k.virtual_key).find(|&vk| !is_modifier(vk) && !bit(&before, vk));
            if let Some(vk) = pressed {
                let vk = digit_of_vk(vk, pad_down).map_or(vk, |d| 0x60 + d);
                hits.push(Hit::Captured(Chord { vk, alt, ctrl, shift }));
                self.capture = false;
            }
            keys.clear();
            return hits;
        }

        let f2 = down(keys, MENU_KEY);
        if f2 && !self.menu_held && allowed {
            hits.push(Hit::Menu);
        }
        self.menu_held = f2;
        keys.retain(|k| k.virtual_key != MENU_KEY);

        // The achievements list's key, then Social's (the list's where both are the same).
        let list_key = LIST_KEY.load(Ordering::Relaxed);
        let social_key = SOCIAL_KEY.load(Ordering::Relaxed);
        for (vk, held, hit) in [(list_key, &mut self.list_held, Hit::List), (social_key, &mut self.social_held, Hit::Social)] {
            if vk != 0 && vk != MENU_KEY && (hit == Hit::List || vk != list_key) {
                let is_down = down(keys, vk);
                if is_down && !*held && allowed {
                    hits.push(hit);
                }
                *held = is_down;
                keys.retain(|k| k.virtual_key != vk);
            } else {
                *held = false;
            }
        }

        for (i, c) in self.slots.iter().enumerate() {
            let flag = 1u16 << i;
            if c.vk == 0 {
                self.held &= !flag;
                continue;
            }
            let digit = (0x61..=0x69).contains(&c.vk).then(|| c.vk - 0x60);
            let is_key = |vk: u8| match digit {
                Some(d) => digit_of_vk(vk, pad_down) == Some(d),
                None => vk == c.vk,
            };
            let key_down = keys.iter().any(|k| is_key(k.virtual_key));
            let mods = c.alt == alt && c.ctrl == ctrl && c.shift == shift;
            if key_down && (mods || self.held & flag != 0) {
                if self.held & flag == 0 && allowed {
                    hits.push(Hit::Slot(i as u8 + 1));
                }
                self.held |= flag;
                keys.retain(|k| !is_key(k.virtual_key));
            } else {
                self.held &= !flag;
            }
        }
        hits
    }

    /// Whether a slot's key is down: Alt's other use (the right stick on the
    /// mouse) waits meanwhile.
    pub(crate) fn chord_active(&self) -> bool {
        self.held != 0
    }
}

/// The pad's way to open the menu: RB held, then D-pad Left pressed.
#[derive(Debug, Default)]
pub(crate) struct PadChord {
    /// D-pad Left was down at the last poll.
    left_before: bool,
    /// The chord fired and its D-pad Left is still down: kept from the title.
    holding: bool,
}

impl PadChord {
    /// One poll of the pads' buttons as held (unmapped, all pads together).
    /// `allowed`: the chord may open the menu now (it is closed, the
    /// settings menu too, no key is being bound). Whether the menu is to
    /// open, and the buttons the title is not to be given.
    pub(crate) fn poll(&mut self, buttons: u32, allowed: bool) -> (bool, u32) {
        let left = buttons & DPAD_LEFT != 0;
        let pressed = left && !self.left_before;
        self.left_before = left;
        let fire = pressed && buttons & RIGHT_SHOULDER != 0 && allowed;
        self.holding = (self.holding || fire) && left;
        (fire, if self.holding { DPAD_LEFT } else { 0 })
    }
}

/// The achievements list's pad buttons ([`LIST_PADS`]): the shoulder buttons held, then the
/// D-pad direction pressed.
#[derive(Debug, Default)]
pub(crate) struct ListChord {
    before: u32,
    /// The direction of a chord that fired, still held: kept from the title.
    holding: u32,
}

impl ListChord {
    /// One poll of the pads' buttons as held (unmapped, all pads together) for the chord `chord`
    /// (0: none). `allowed`: it may fire now. Whether it fired, and the buttons the title is not
    /// to be given.
    pub(crate) fn poll(&mut self, buttons: u32, chord: u32, allowed: bool) -> (bool, u32) {
        let newly = buttons & !self.before;
        self.before = buttons;
        let direction = chord & !(LEFT_SHOULDER | RIGHT_SHOULDER);
        let fire = chord != 0 && allowed && buttons & chord == chord && newly & direction != 0;
        self.holding = if fire { direction } else { self.holding & buttons };
        (fire, self.holding)
    }
}

/// The menu's actions that repeat while held, and how.
const REPEATS: u32 = crate::settings::UP | crate::settings::DOWN | crate::settings::LEFT | crate::settings::RIGHT;
const REPEAT_AFTER: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(80);

/// Presses of the menu's actions from what is held at each poll: a new
/// press once, the arrows again while held.
#[derive(Debug, Default)]
pub(crate) struct Repeat {
    held: u32,
    since: Option<Instant>,
    last: Option<Instant>,
}

impl Repeat {
    /// As the menu opens: what is held then is not a press (the chord or key
    /// that opened it), until it is let go.
    pub(crate) fn seeded(held: u32) -> Repeat {
        Repeat { held, since: None, last: None }
    }

    pub(crate) fn pressed(&mut self, held: u32, now: Instant) -> u32 {
        let new = held & !self.held;
        if new != 0 || held & REPEATS == 0 {
            self.since = Some(now);
            self.last = Some(now);
        }
        self.held = held;
        let mut out = new;
        let repeating = held & REPEATS & !new;
        if repeating != 0
            && let (Some(since), Some(last)) = (self.since, self.last)
            && now.duration_since(since) >= REPEAT_AFTER
            && now.duration_since(last) >= REPEAT_EVERY
        {
            out |= repeating;
            self.last = Some(now);
        }
        out
    }
}

/// The window's key messages, for the numpad's digits and the Alt codes.
#[derive(Debug, Default)]
pub(crate) struct Messages {
    /// Bit `n`: the numpad's digit `n` is down.
    pub(crate) pad_down: u16,
    /// A chord's keys went down with Alt: the character Windows composes
    /// for them when Alt is let go is not passed on.
    alt_code: bool,
}

const WM_KILLFOCUS: u32 = 0x0008;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_SYSCHAR: u32 = 0x0106;

impl Messages {
    /// One message of the window. True: it is kept from the title's window
    /// procedure and from Windows' default handling. `active`: the mod
    /// menu's keys are taken (an app handler is set).
    pub(crate) fn message(&mut self, message: u32, wparam: usize, lparam: isize, active: bool) -> bool {
        let scan = ((lparam >> 16) & 0xFF) as u32;
        let extended = (lparam >> 24) & 1 != 0;
        let digit = digit_of_scan(scan, extended);
        match message {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if let Some(d) = digit {
                    self.pad_down |= 1 << d;
                }
                if !active {
                    return false;
                }
                // With Alt held, keys come as WM_SYSKEYDOWN.
                if message == WM_SYSKEYDOWN && digit.is_some() {
                    self.alt_code = true;
                    return true;
                }
                if message == WM_KEYDOWN && wparam != 0x12 {
                    // A plain key: no Alt code is on its way.
                    self.alt_code = false;
                }
                wparam == usize::from(MENU_KEY)
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if let Some(d) = digit {
                    self.pad_down &= !(1 << d);
                }
                active && (wparam == usize::from(MENU_KEY) || (digit.is_some() && self.alt_code))
            }
            WM_SYSCHAR => active && self.alt_code,
            WM_CHAR if active && self.alt_code => {
                self.alt_code = false;
                true
            }
            WM_KILLFOCUS => {
                *self = Messages::default();
                false
            }
            _ => false,
        }
    }
}

// ------------------------------------------------------------- the statics

static HANDLER: OnceLock<fn(Hit)> = OnceLock::new();
static KEYS: Mutex<Option<Keys>> = Mutex::new(None);
static MESSAGES: Mutex<Messages> = Mutex::new(Messages { pad_down: 0, alt_code: false });
static REPEAT: Mutex<Option<Repeat>> = Mutex::new(None);
static PAD_CHORD: Mutex<PadChord> = Mutex::new(PadChord { left_before: false, holding: false });
static LIST_CHORD: Mutex<ListChord> = Mutex::new(ListChord { before: 0, holding: 0 });
static SOCIAL_CHORD: Mutex<ListChord> = Mutex::new(ListChord { before: 0, holding: 0 });
/// The achievements list's key (0: none) and pad buttons (0: none) ([`set_list_keys`]).
static LIST_KEY: AtomicU8 = AtomicU8::new(0);
static LIST_PAD: AtomicU32 = AtomicU32::new(0);
/// Palmline Social's key (0: none) and pad buttons (0: none) ([`set_social_keys`]).
static SOCIAL_KEY: AtomicU8 = AtomicU8::new(0);
static SOCIAL_PAD: AtomicU32 = AtomicU32::new(0);
/// The open menu takes the characters typed ([`set_typing`]).
static TYPING: AtomicBool = AtomicBool::new(false);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// The menu closed with keys or buttons held: the title is given none until
/// all are let go, so the key that closed it does not reach the game.
static HOLD_AFTER_CLOSE: AtomicBool = AtomicBool::new(false);
static CHORD: AtomicBool = AtomicBool::new(false);
/// A mod's own menu (the built-in mod menu by Raxu) is open: the title is given no input.
static OTHER_MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// That menu closed with keys or buttons held: none until all are let go, as [`HOLD_AFTER_CLOSE`].
static OTHER_HOLD: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Names the function the poll thread calls with each press. Once; the
/// first stays.
pub fn set_handler(f: fn(Hit)) {
    let _ = HANDLER.set(f);
}

/// The slots' keys, as the player bound them (`hotkeys.toml`).
pub fn set_slots(slots: [Chord; 9]) {
    let mut keys = lock(&KEYS);
    match keys.as_mut() {
        Some(k) => k.slots = slots,
        None => *keys = Some(Keys::new(slots)),
    }
}

/// The achievements list's key (`vk`, 0 none: the game has it) and pad buttons (`pad`, one of
/// [`LIST_PADS`]' bits, 0 none), reported as [`Hit::List`].
pub fn set_list_keys(vk: u8, pad: u32) {
    LIST_KEY.store(vk, Ordering::Relaxed);
    LIST_PAD.store(pad, Ordering::Relaxed);
}

/// Palmline Social's overlay's key (`vk`, 0 none: the game has it) and pad buttons (`pad`, one
/// of [`SOCIAL_PADS`]' bits, 0 none), reported as [`Hit::Social`].
pub fn set_social_keys(vk: u8, pad: u32) {
    SOCIAL_KEY.store(vk, Ordering::Relaxed);
    SOCIAL_PAD.store(pad, Ordering::Relaxed);
}

/// Of the list's chord and Social's, those that fired this poll: where both did (the player gave
/// them buttons in common), the one with more buttons alone.
fn chords_fired(list: (bool, u32), social: (bool, u32)) -> (bool, bool) {
    match (list.0, social.0) {
        (true, true) if social.1.count_ones() > list.1.count_ones() => (false, true),
        (true, true) => (true, false),
        both => both,
    }
}

/// While the menu is open: the characters typed come to the handler ([`Hit::Char`]) and not to
/// the title (the achievements list's search, Social's chat). Off again when the menu closes.
pub fn set_typing(on: bool) {
    TYPING.store(on, Ordering::Release);
}

/// The app opened or closed the mod menu.
pub fn set_menu_open(open: bool) {
    if MENU_OPEN.swap(open, Ordering::AcqRel) == open {
        return;
    }
    if !open {
        HOLD_AFTER_CLOSE.store(true, Ordering::Release);
        TYPING.store(false, Ordering::Release);
        if let Some(k) = lock(&KEYS).as_mut() {
            k.capture = false;
        }
    }
    *lock(&REPEAT) = None;
}

/// Whether the mod menu is open.
pub fn menu_open() -> bool {
    MENU_OPEN.load(Ordering::Acquire)
}

/// A mod's own menu opened or closed (the built-in mod menu by Raxu says so through the program's
/// bridge): while it is open the title is given no keys and no pad, as while the mod menu is
/// open, and no slot runs; after it closed, none until everything held is let go. The mod's menu
/// reads the keys and the pad itself.
pub fn set_other_menu_open(open: bool) {
    if OTHER_MENU_OPEN.swap(open, Ordering::AcqRel) != open && !open {
        OTHER_HOLD.store(true, Ordering::Release);
    }
}

/// Whether a mod's own menu is open ([`set_other_menu_open`]).
pub fn other_menu_open() -> bool {
    OTHER_MENU_OPEN.load(Ordering::Acquire)
}

/// Whether a mod's own menu keeps the input from the title now: it is open, or it closed and
/// something is still held.
fn other_menu_holds(keys: &[KeyState], pads: &[Option<PadState>; PADS]) -> bool {
    if OTHER_MENU_OPEN.load(Ordering::Acquire) {
        return true;
    }
    if !OTHER_HOLD.load(Ordering::Acquire) {
        return false;
    }
    let anything = !keys.is_empty() || pads.iter().flatten().any(PadState::pressed);
    if !anything {
        OTHER_HOLD.store(false, Ordering::Release);
    }
    anything
}

/// The mouse over the open mod menu (`super::mouse` gives it from the window's messages, as it
/// gives the settings menu's): reported as [`Hit::Mouse`] to the handler, on the window's
/// thread. Nothing while the menu is closed or a key is being bound.
pub fn menu_mouse(at: (i32, i32), client: (u32, u32), what: crate::settings::MenuMouse) {
    let Some(&handler) = HANDLER.get() else { return };
    if !MENU_OPEN.load(Ordering::Acquire) || lock(&KEYS).as_ref().is_some_and(|k| k.capture) {
        return;
    }
    handler(Hit::Mouse { at, client, what });
}

/// The next chord pressed is reported as [`Hit::Captured`] and not used.
pub fn capture_next() {
    lock(&KEYS).get_or_insert_with(|| Keys::new(DEFAULT_SLOTS)).capture = true;
}

/// No chord is waited for any more ([`capture_next`]): the menu that asked closed.
pub fn stop_capture() {
    if let Some(k) = lock(&KEYS).as_mut() {
        k.capture = false;
    }
}

/// Whether a slot's chord is held: the right stick's mouse hold (Alt by
/// default) waits meanwhile.
pub fn chord_active() -> bool {
    CHORD.load(Ordering::Relaxed)
}

/// From the window procedure: true keeps the message from the title and
/// from Windows' default handling.
pub fn window_message(message: u32, wparam: usize, lparam: isize) -> bool {
    // A character typed into the open menu's search: the menu's, never the title's.
    if message == WM_CHAR && TYPING.load(Ordering::Acquire) && MENU_OPEN.load(Ordering::Acquire) {
        if let (Some(&handler), Some(c)) = (HANDLER.get(), u32::try_from(wparam).ok().and_then(char::from_u32)) {
            handler(Hit::Char(c));
        }
        return true;
    }
    lock(&MESSAGES).message(message, wparam, lparam, HANDLER.get().is_some())
}

/// The poll's step for the mod menu: the keys the title is given, whether
/// it is given no input at all (the menu is open, or just closed with
/// something still held), and the pad buttons (as held, unmapped) it is not
/// given (the pad chord's D-pad Left).
pub(super) fn poll(mut keys: Vec<KeyState>, pads: &[Option<PadState>; PADS]) -> (Vec<KeyState>, bool, u32) {
    let other = other_menu_holds(&keys, pads);
    let Some(&handler) = HANDLER.get() else { return (keys, other, 0) };
    let pad_down = lock(&MESSAGES).pad_down;
    let allowed = !crate::settings::is_open();
    let open = MENU_OPEN.load(Ordering::Acquire);
    let actions = open.then(|| super::menu_poll_state(pads, &keys).0);
    let buttons = pads.iter().flatten().fold(0, |all, p| all | p.buttons);
    let capturing;
    let mut hits = {
        let mut state = lock(&KEYS);
        let k = state.get_or_insert_with(|| Keys::new(DEFAULT_SLOTS));
        capturing = k.capture;
        let hits = k.filter(&mut keys, pad_down, allowed);
        CHORD.store(k.chord_active(), Ordering::Relaxed);
        hits
    };
    let (chord, pad_hold) = lock(&PAD_CHORD).poll(buttons, allowed && !open && !capturing);
    if chord {
        hits.push(Hit::Menu);
    }
    let (list_pad, social_pad) = (LIST_PAD.load(Ordering::Relaxed), SOCIAL_PAD.load(Ordering::Relaxed));
    let (list, list_hold) = lock(&LIST_CHORD).poll(buttons, list_pad, allowed && !capturing);
    let (social, social_hold) = lock(&SOCIAL_CHORD).poll(buttons, social_pad, allowed && !capturing);
    let (list, social) = chords_fired((list, list_pad), (social, social_pad));
    if list {
        hits.push(Hit::List);
    }
    if social {
        hits.push(Hit::Social);
    }
    let pad_hold = pad_hold | list_hold | social_hold;
    let mut blocked = open || other;
    if open || other {
        // The menu has the keyboard: no slot runs and the settings menu
        // (F1) is not opened over it.
        hits.retain(|h| !matches!(h, Hit::Slot(_)));
        keys.clear();
    }
    if let Some(held) = actions {
        let held = held & !(crate::settings::TOGGLE | crate::settings::FIRST_PERSON);
        let pressed = lock(&REPEAT).get_or_insert_with(|| Repeat::seeded(held)).pressed(held, Instant::now());
        // While a key is bound, the key pressed is the key (Escape too) and
        // not the menu's action; the repeat still sees it held, so it does
        // not act once the binding is done either.
        if pressed != 0 && !capturing {
            hits.push(Hit::Actions(pressed));
        }
    } else if HOLD_AFTER_CLOSE.load(Ordering::Acquire) {
        let anything = !keys.is_empty() || pads.iter().flatten().any(PadState::pressed);
        if anything {
            blocked = true;
        } else {
            HOLD_AFTER_CLOSE.store(false, Ordering::Release);
        }
    }
    for hit in hits {
        handler(hit);
    }
    (keys, blocked, pad_hold)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(vks: &[u8]) -> Vec<KeyState> {
        vks.iter().map(|&vk| KeyState { virtual_key: vk, ..Default::default() }).collect()
    }

    fn vks(keys: &[KeyState]) -> Vec<u8> {
        keys.iter().map(|k| k.virtual_key).collect()
    }

    /// The window's lParam for a key with this scan code.
    fn lparam(scan: u32, extended: bool) -> isize {
        ((scan << 16) | (u32::from(extended) << 24)) as isize
    }

    #[test]
    fn the_list_key_opens_once_per_press_and_never_reaches_the_title() {
        set_list_keys(0x79, 0);
        let mut k = Keys::new(DEFAULT_SLOTS);
        let mut held = keys(&[0x79, b'W']);
        assert_eq!(k.filter(&mut held, 0, true), [Hit::List]);
        assert_eq!(vks(&held), [b'W']);
        assert!(k.filter(&mut keys(&[0x79]), 0, true).is_empty(), "held: once");
        k.filter(&mut keys(&[]), 0, true);
        assert!(k.filter(&mut keys(&[0x79]), 0, false).is_empty(), "not while F1 is open");
        set_list_keys(0, 0);
        let mut free = keys(&[0x79]);
        assert!(Keys::new(DEFAULT_SLOTS).filter(&mut free, 0, true).is_empty());
        assert_eq!(vks(&free), [0x79], "no key: the game's");
    }

    #[test]
    fn the_social_key_opens_once_and_gives_way_to_the_list_on_the_same_key() {
        // F11 and F12: keys no other test here sets.
        set_social_keys(0x7A, 0);
        let mut k = Keys::new(DEFAULT_SLOTS);
        let mut held = keys(&[0x7A, b'W']);
        assert_eq!(k.filter(&mut held, 0, true), [Hit::Social]);
        assert_eq!(vks(&held), [b'W'], "never the title's");
        assert!(k.filter(&mut keys(&[0x7A]), 0, true).is_empty(), "held: once");
        k.filter(&mut keys(&[]), 0, true);
        assert!(k.filter(&mut keys(&[0x7A]), 0, false).is_empty(), "not while F1 is open");
        set_social_keys(MENU_KEY, 0);
        assert_eq!(Keys::new(DEFAULT_SLOTS).filter(&mut keys(&[MENU_KEY]), 0, true), [Hit::Menu], "F2 stays F2");
        set_social_keys(0, 0);
        let mut free = keys(&[0x7B]);
        assert!(Keys::new(DEFAULT_SLOTS).filter(&mut free, 0, true).is_empty());
        assert_eq!(vks(&free), [0x7B], "no key: the game's");
    }

    #[test]
    fn of_two_chords_in_one_press_the_one_with_more_buttons_fires() {
        let (_, list) = LIST_PADS[0];
        let (name, social) = SOCIAL_PADS[1];
        assert_eq!(name, "LB + RB + D-pad Up");
        // LB + RB + D-pad Up is RB + D-pad Up too: both chords fire, Social's alone counts.
        let (mut a, mut b) = (ListChord::default(), ListChord::default());
        let press = LEFT_SHOULDER | RIGHT_SHOULDER | DPAD_UP;
        let (fired_list, fired_social) = (a.poll(press, list, true).0, b.poll(press, social, true).0);
        assert!(fired_list && fired_social);
        assert_eq!(chords_fired((fired_list, list), (fired_social, social)), (false, true));
        assert_eq!(chords_fired((true, LIST_PADS[2].1), (true, SOCIAL_PADS[0].1)), (true, false), "the list's has more");
        assert_eq!(chords_fired((true, list), (false, social)), (true, false));
        assert_eq!(chords_fired((false, list), (true, social)), (false, true));
        assert_eq!(SOCIAL_PADS[0], ("RB + D-pad Down", RIGHT_SHOULDER | DPAD_DOWN));
        assert!(SOCIAL_PADS.iter().all(|s| LIST_PADS.iter().all(|l| l.1 != s.1)), "never the very same buttons");
    }

    #[test]
    fn the_list_chord_fires_on_its_direction_after_the_shoulders_and_holds_it() {
        let (name, chord) = LIST_PADS[0];
        assert_eq!(name, "RB + D-pad Up");
        let mut c = ListChord::default();
        assert_eq!(c.poll(DPAD_UP, chord, true), (false, 0), "Up alone: the game's");
        assert_eq!(c.poll(0, chord, true), (false, 0));
        assert_eq!(c.poll(RIGHT_SHOULDER, chord, true), (false, 0));
        assert_eq!(c.poll(RIGHT_SHOULDER | DPAD_UP, chord, true), (true, DPAD_UP));
        assert_eq!(c.poll(RIGHT_SHOULDER | DPAD_UP, chord, true), (false, DPAD_UP), "held: once, kept");
        assert_eq!(c.poll(RIGHT_SHOULDER, chord, true), (false, 0), "let go");
        assert_eq!(c.poll(RIGHT_SHOULDER | DPAD_UP, chord, false), (false, 0), "not allowed");
        let mut off = ListChord::default();
        assert_eq!(off.poll(RIGHT_SHOULDER | DPAD_UP, 0, true), (false, 0), "no chord");
    }

    #[test]
    fn the_numpad_tables_name_each_digit_once_in_both_numlock_states() {
        for d in 1..=9u8 {
            let n = NUMPAD[usize::from(d - 1)];
            assert_eq!(n.0, d);
            assert_eq!(n.1, 0x60 + d, "NumLock on: VK_NUMPAD{d}");
            assert_eq!(digit_of_scan(n.3, false), Some(d));
            // The navigation block's key with the same scan code is extended.
            assert_eq!(digit_of_scan(n.3, true), None);
            assert_eq!(digit_of_vk(n.1, 0), Some(d));
            assert_eq!(digit_of_vk(n.2, 0), None, "NumLock off without the window's word: a navigation key");
            assert_eq!(digit_of_vk(n.2, 1 << d), Some(d));
        }
        assert_eq!(DEFAULT_SLOTS[0], Chord::alt_num(1));
        assert_eq!(DEFAULT_SLOTS[8].vk, 0x69);
    }

    #[test]
    fn alt_num_fires_once_per_press_and_the_title_gets_neither_key() {
        let mut k = Keys::new(DEFAULT_SLOTS);
        for alt in [LALT, RALT] {
            let mut held = keys(&[alt, 0x63, b'W']);
            assert_eq!(k.filter(&mut held, 0, true), [Hit::Slot(3)]);
            assert_eq!(vks(&held), [alt, b'W']);
            assert!(k.chord_active());
            let mut again = keys(&[alt, 0x63]);
            assert!(k.filter(&mut again, 0, true).is_empty(), "held: no second press");
            assert_eq!(vks(&again), [alt]);
            assert!(k.filter(&mut keys(&[alt]), 0, true).is_empty());
            assert!(!k.chord_active());
        }
    }

    #[test]
    fn with_numlock_off_only_the_numpads_keys_are_slots() {
        let mut k = Keys::new(DEFAULT_SLOTS);
        // Alt + End: the window says the numpad's 1 is down.
        let mut held = keys(&[LALT, 0x23]);
        assert_eq!(k.filter(&mut held, 1 << 1, true), [Hit::Slot(1)]);
        assert_eq!(vks(&held), [LALT]);
        k.filter(&mut keys(&[]), 0, true);
        // Alt + the navigation block's End: no slot, the title's key.
        let mut nav = keys(&[LALT, 0x23]);
        assert!(k.filter(&mut nav, 0, true).is_empty());
        assert_eq!(vks(&nav), [LALT, 0x23]);
    }

    #[test]
    fn numpad_keys_without_alt_stay_the_titles_flight_keys() {
        let mut k = Keys::new(DEFAULT_SLOTS);
        let mut held = keys(&[0x64, 0x68, 0x26]);
        assert!(k.filter(&mut held, 1 << 8, true).is_empty());
        assert_eq!(vks(&held), [0x64, 0x68, 0x26]);
        // Ctrl or Shift with Alt is another chord.
        let mut other = keys(&[LALT, LSHIFT, 0x61]);
        assert!(k.filter(&mut other, 0, true).is_empty());
        assert_eq!(other.len(), 3);
    }

    #[test]
    fn a_slot_key_stays_taken_until_let_go_even_after_alt() {
        let mut k = Keys::new(DEFAULT_SLOTS);
        assert_eq!(k.filter(&mut keys(&[LALT, 0x65]), 0, true), [Hit::Slot(5)]);
        let mut alt_up = keys(&[0x65]);
        assert!(k.filter(&mut alt_up, 0, true).is_empty());
        assert!(alt_up.is_empty(), "the 5 does not reach the title once Alt is up");
        let mut later = keys(&[0x65]);
        k.filter(&mut keys(&[]), 0, true);
        k.filter(&mut later, 0, true);
        assert_eq!(vks(&later), [0x65], "a new press without Alt is the title's again");
    }

    #[test]
    fn f2_toggles_on_its_press_and_is_never_the_titles() {
        let mut k = Keys::new(DEFAULT_SLOTS);
        let mut held = keys(&[MENU_KEY, b'A']);
        assert_eq!(k.filter(&mut held, 0, true), [Hit::Menu]);
        assert_eq!(vks(&held), [b'A']);
        assert!(k.filter(&mut keys(&[MENU_KEY]), 0, true).is_empty());
        k.filter(&mut keys(&[]), 0, true);
        // While the settings menu is open: no toggle, no slot, F2 still taken.
        let mut f1_open = keys(&[MENU_KEY, LALT, 0x61]);
        assert!(k.filter(&mut f1_open, 0, false).is_empty());
        assert_eq!(vks(&f1_open), [LALT]);
    }

    #[test]
    fn slots_follow_the_players_bindings() {
        let mut slots = [Chord::NONE; 9];
        slots[0] = Chord { vk: b'K', ctrl: true, ..Chord::NONE };
        slots[1] = Chord { vk: 0x62, ..Chord::NONE };
        let mut k = Keys::new(slots);
        assert!(k.filter(&mut keys(&[LALT, 0x61]), 0, true).is_empty(), "Alt+Num1 is free now");
        assert_eq!(k.filter(&mut keys(&[RCONTROL, b'K']), 0, true), [Hit::Slot(1)]);
        k.filter(&mut keys(&[]), 0, true);
        let mut num2 = keys(&[0x28]);
        assert_eq!(k.filter(&mut num2, 1 << 2, true), [Hit::Slot(2)], "Num2 alone, NumLock off");
        assert!(num2.is_empty());
    }

    #[test]
    fn a_capture_names_the_next_chord_and_gives_the_title_nothing() {
        let mut k = Keys::new(DEFAULT_SLOTS);
        k.filter(&mut keys(&[LALT]), 0, true);
        k.capture = true;
        let mut held = keys(&[LALT, b'W']);
        // W was not down before: it is the chord's key, with Alt.
        assert_eq!(k.filter(&mut held, 0, true), [Hit::Captured(Chord { vk: b'W', alt: true, ..Chord::NONE })]);
        assert!(held.is_empty());
        assert!(!k.capture);
        // A NumLock-off numpad key is bound as its digit.
        k.capture = true;
        k.filter(&mut keys(&[]), 0, true);
        assert_eq!(k.filter(&mut keys(&[0x21]), 1 << 9, true), [Hit::Captured(Chord { vk: 0x69, ..Chord::NONE })]);
    }

    #[test]
    fn the_menus_arrows_repeat_while_held_and_the_rest_do_not() {
        use crate::settings::{CONFIRM, DOWN};
        let t0 = Instant::now();
        let mut r = Repeat::default();
        assert_eq!(r.pressed(DOWN | CONFIRM, t0), DOWN | CONFIRM);
        assert_eq!(r.pressed(DOWN | CONFIRM, t0 + Duration::from_millis(100)), 0);
        assert_eq!(r.pressed(DOWN | CONFIRM, t0 + Duration::from_millis(420)), DOWN);
        assert_eq!(r.pressed(DOWN | CONFIRM, t0 + Duration::from_millis(450)), 0);
        assert_eq!(r.pressed(DOWN | CONFIRM, t0 + Duration::from_millis(510)), DOWN);
        assert_eq!(r.pressed(0, t0 + Duration::from_millis(600)), 0);
        assert_eq!(r.pressed(DOWN, t0 + Duration::from_millis(610)), DOWN);
    }

    #[test]
    fn alt_code_messages_are_kept_from_the_title_and_the_beep() {
        let mut m = Messages::default();
        // Alt down (a plain WM_SYSKEYDOWN of VK_MENU), then Num1 with Alt.
        assert!(!m.message(WM_SYSKEYDOWN, 0x12, lparam(0x38, false), true));
        assert!(m.message(WM_SYSKEYDOWN, 0x61, lparam(0x4F, false), true));
        assert_eq!(m.pad_down, 1 << 1);
        assert!(m.message(WM_SYSKEYUP, 0x61, lparam(0x4F, false), true));
        assert_eq!(m.pad_down, 0);
        assert!(m.message(WM_SYSCHAR, 0x31, 0, true));
        // Alt up, then the composed character.
        assert!(!m.message(WM_KEYUP, 0x12, lparam(0x38, false), true));
        assert!(m.message(WM_CHAR, 0x01, 0, true));
        // The next character is the player's.
        assert!(!m.message(WM_CHAR, u32::from(b'a') as usize, 0, true));
    }

    #[test]
    fn the_navigation_blocks_keys_and_plain_typing_pass() {
        let mut m = Messages::default();
        // The navigation block's End carries the extended flag.
        assert!(!m.message(WM_SYSKEYDOWN, 0x23, lparam(0x4F, true), true));
        assert_eq!(m.pad_down, 0);
        assert!(!m.message(WM_SYSCHAR, 0x61, 0, true));
        // Numpad keys without Alt: down, passed on.
        assert!(!m.message(WM_KEYDOWN, 0x23, lparam(0x4F, false), true));
        assert_eq!(m.pad_down, 1 << 1);
        assert!(!m.message(WM_CHAR, 0x31, 0, true));
        // F2's messages are kept; without the app's handler nothing is.
        assert!(m.message(WM_KEYDOWN, 0x71, lparam(0x3C, false), true));
        assert!(!m.message(WM_KEYDOWN, 0x71, lparam(0x3C, false), false));
        assert!(!m.message(WM_SYSKEYDOWN, 0x61, lparam(0x4F, false), false));
        // Focus lost: nothing is down any more.
        m.message(WM_KILLFOCUS, 0, 0, true);
        assert_eq!(m.pad_down, 0);
    }

    #[test]
    fn rb_then_d_pad_left_opens_the_menu_once_and_keeps_that_left_from_the_title() {
        const RB: u32 = RIGHT_SHOULDER;
        const L: u32 = DPAD_LEFT;
        let mut c = PadChord::default();
        assert_eq!(c.poll(RB, true), (false, 0), "RB alone");
        assert_eq!(c.poll(RB | L, true), (true, L));
        assert_eq!(c.poll(RB | L, true), (false, L), "held: once, and still kept");
        assert_eq!(c.poll(L, true), (false, L), "RB let go first: the left is still the chord's");
        assert_eq!(c.poll(0, true), (false, 0));
        // D-pad Left alone, or held before RB, is the title's.
        assert_eq!(c.poll(L, true), (false, 0));
        assert_eq!(c.poll(L | RB, true), (false, 0), "Left first, then RB: no chord");
        assert_eq!(c.poll(RB, true), (false, 0));
        // Not while the menu cannot open (open already, the settings menu).
        assert_eq!(c.poll(RB | L, false), (false, 0));
        assert_eq!(c.poll(RB, true), (false, 0));
        assert_eq!(c.poll(RB | L, true), (true, L));
    }

    #[test]
    fn a_mods_own_menu_keeps_the_input_from_the_title_until_let_go() {
        let none: [Option<PadState>; PADS] = Default::default();
        assert!(!other_menu_holds(&keys(&[0x0D]), &none));
        set_other_menu_open(true);
        assert!(other_menu_open());
        assert!(other_menu_holds(&[], &none), "open: nothing for the title");
        set_other_menu_open(false);
        assert!(other_menu_holds(&keys(&[0x0D]), &none), "closed with Enter held");
        assert!(!other_menu_holds(&[], &none), "all let go");
        assert!(!other_menu_holds(&keys(&[0x0D]), &none), "a new press is the title's");
    }

    #[test]
    fn what_is_held_as_the_menu_opens_acts_only_once_pressed_again() {
        use crate::settings::{LEFT, NEXT_PAGE};
        let now = Instant::now();
        let mut r = Repeat::seeded(LEFT | NEXT_PAGE);
        assert_eq!(r.pressed(LEFT | NEXT_PAGE, now), 0);
        assert_eq!(r.pressed(LEFT | NEXT_PAGE, now + Duration::from_secs(2)), 0, "and does not repeat");
        assert_eq!(r.pressed(0, now + Duration::from_secs(2)), 0);
        assert_eq!(r.pressed(LEFT, now + Duration::from_secs(3)), LEFT);
    }
}
