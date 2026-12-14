//! The settings menu over the game: opened and closed with F1 (or View +
//! Menu on a pad; [`MENU_KEYS`]), driven by a pad's d-pad or left stick, A and B
//! and the shoulders, or by the keyboard's arrows, Enter, Escape, Tab and the
//! page keys (`crate::modules::gameinput` gives the buttons held at each of
//! its polls). While it is open, and until everything is let go after it
//! closes, the title is given no pad or keyboard input.
//!
//! This file holds what both looks share: the actions, the menu's state and
//! its own file (`menu_style.ini`), the input loop with its swallowing of
//! held keys, and an option's change ([`change`], [`take_effect`]). The
//! look the menu is drawn in is `super::look` (Palmline's, the default) or
//! the classic panel ([`classic`]); the controls rows are [`controls`].

mod classic;
mod controls;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use palmline_game::settings::{Target, When};
use palmline_gpu::overlay;

use crate::modules::gameinput::mouse;

use super::{Pick, QUEUED, State, save, share, state};

pub(super) use controls::{
    ControlRow, apply_control_edit, control_choice_count, control_current_edit_idx, control_edit_choice_text,
    bind_label, control_row_info,
};
pub(super) use classic::wrap;

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
pub const TOGGLE: u32 = 0x100;
/// Not the menu's: F7 switches the `first_person` option, menu open or not.
pub const FIRST_PERSON: u32 = 0x200;
/// The row picked back to its default (X on a pad, Space).
pub const RESET: u32 = 0x400;
/// Every option of the tab back to its default, asked first (Y on a pad, F).
pub const RESET_ALL: u32 = 0x800;

/// An open asked from outside the input poll (the title's pause menu, `super::pause`): the poll
/// opens the menu, so the press that asked is taken there and not given to the title.
static OPEN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Schedules an open on the input poll so the activating press is consumed.
pub(super) fn request_open() {
    OPEN_REQUESTED.store(true, Ordering::Release);
}
/// Save and restart the game, on a second press (R; the left stick pressed on a pad).
pub const RESTART: u32 = 0x1000;
/// Save and end the game, on a second press (X; the right stick pressed on a pad).
pub const QUIT: u32 = 0x2000;

/// The keyboard's key that opens and closes the menu: F1, and no other (F10
/// is free). F1 is kept for it: a binding of F1 in `controls.ini` does not
/// work and is said in the log (`mouse::RESERVED_KEYS`, which also keeps F2
/// and Alt+Num1..9 for the coming mod menu).
pub const MENU_KEYS: [u8; 1] = [0x70];

/// Whether the virtual key `vk` opens and closes the menu.
pub fn opens_menu(vk: u8) -> bool {
    MENU_KEYS.contains(&vk)
}

/// Whether the last press came from a pad (the new look shows its buttons).
pub fn from_pad(pad: bool) {
    if let Some(s) = state().as_mut() {
        s.menu.look.pad = pad;
    }
}

/// What the mouse did over the open menu (`crate::modules::gameinput::mouse` gives it from the
/// window's messages; the title gets none of them while the menu is open).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuMouse {
    /// Moved: what is under it is marked, and a dragged scroll bar follows.
    Move,
    LeftDown,
    LeftUp,
    /// Back, as Esc.
    RightDown,
    /// The wheel turned: its delta (120 a notch, up positive).
    Wheel(i32),
}

/// The mouse over the open menu: `what` at `at`, a point of the presenting window's client area
/// (its size `client`). Palmline's look takes it (the classic panel takes only the right
/// button, as Back); nothing while a key is being bound or the import's dialog is open.
pub fn menu_mouse(at: (i32, i32), client: (u32, u32), what: MenuMouse) {
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return };
    if !s.menu.open
        || s.menu.rebind.is_some()
        || s.menu.dialog_release.is_some()
        || share::picking()
        || super::look::pages::capturing()
    {
        return;
    }
    let changed = if classic(s) {
        if what == MenuMouse::RightDown {
            classic::act_on(s, BACK);
            true
        } else {
            false
        }
    } else {
        match overlay::painted_point((at.0 as f32, at.1 as f32), client) {
            Some((point, size)) => super::look::on_mouse(s, point, size, what),
            None => false,
        }
    };
    if changed && s.menu.open {
        show(s);
    }
}

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
/// A direction held repeats after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);
/// Upper bound on post-close / post-rebind input swallowing: long enough for
/// a slow controller close chord (e.g. holding View+Menu for ~1 s so View does
/// not leak into the title and open the map), yet short enough that a genuinely
/// stuck key or button cannot permanently lock out input devices (#1254).
pub(crate) const SWALLOW_MAX: Duration = Duration::from_secs(2);

/// Tracks every digital input held when closing the settings menu (or finishing a
/// key rebind) so held keys/buttons are swallowed until released or
/// [`SWALLOW_MAX`] elapses. Analog stick/trigger drift or unrelated inputs
/// pressed after close cannot hold input blocked (#1254).
#[derive(Clone, Debug)]
pub(crate) struct Swallow {
    actions: u32,
    pad_buttons: u32,
    vks: Vec<u8>,
    deadline: Instant,
}

impl Swallow {
    pub(crate) fn start(actions: u32, pad_buttons: u32, raw_vks: &[u8], now: Instant) -> Self {
        Self {
            actions,
            pad_buttons,
            vks: raw_vks.to_vec(),
            deadline: now + SWALLOW_MAX,
        }
    }

    fn any_held(&self, held: u32, pad_buttons: u32, raw_vks: &[u8]) -> bool {
        // Directions also come from the analog stick. Physical D-pad buttons
        // and arrow keys are already tracked by their own bits and key codes.
        (held & self.actions & !DIRECTIONS) != 0
            || (pad_buttons & self.pad_buttons) != 0
            || self.vks.iter().any(|vk| raw_vks.contains(vk))
    }

    pub(crate) fn active(&self, held: u32, pad_buttons: u32, raw_vks: &[u8], now: Instant) -> bool {
        if now >= self.deadline {
            return false;
        }
        self.any_held(held, pad_buttons, raw_vks)
    }
}

#[derive(Clone, Copy, Debug)]
struct Rebind {
    control_idx: usize,
    /// Wait for the Enter/A press that started rebinding to be released first.
    wait_release: bool,
}

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    playtime: Option<crate::playtime::Minutes>,
    page: usize,
    /// Per page of the classic panel: the option the cursor is on and the first one shown.
    cursor: [usize; classic::PAGE_COUNT],
    top: [usize; classic::PAGE_COUNT],
    /// While a value is being chosen: its index in the option's picks
    /// (0 the default on settings pages).
    edit: Option<usize>,
    /// While waiting for the user to press a key to rebind.
    rebind: Option<Rebind>,
    /// Ignore navigation keys until the bound key is released after a rebind finishes.
    rebind_swallow: Option<Swallow>,
    /// A tab of another part's pages (`super::look::pages`) waited for a key to bind at the
    /// last poll.
    pages_capture: bool,
    /// After the import's file dialog closed: `(started, until)` — the menu and
    /// title get no input until every key has been up for `DIALOG_RELEASE`,
    /// bounded by `started + SWALLOW_MAX` so a stuck key cannot wedge input.
    dialog_release: Option<(Instant, Instant)>,
    /// What was held at the last poll.
    held: u32,
    /// Digital gamepad button bitmask from the current poll (for targeted close swallow).
    last_pad_buttons: u32,
    /// Raw keyboard virtual keys from the current poll (for targeted close swallow).
    last_vks: Vec<u8>,
    /// The direction repeating and when it repeats next.
    repeat: Option<(u32, Instant)>,
    /// Closed, and the title ignores everything held at close until released (bounded by `SWALLOW_MAX`).
    swallow: Option<Swallow>,
    /// A line for the next panel (a confirmation or refused change).
    pub(super) note: Option<String>,
    /// The menu's own file (style, console, see-through and the start
    /// options), as key and value; `None` until read.
    values: Option<std::collections::BTreeMap<String, String>>,
    /// Where the cursor is in Palmline's look.
    pub(super) look: super::look::Place,
    /// The recommended settings for this PC, asked about (`super::recommend`):
    /// while it is there the menu shows it and it takes every press.
    pub(super) review: Option<super::recommend::Review>,
    /// The first start's question waits for the title's first poll of its input.
    pub(super) prompt_due: bool,
}

/// A rebinding of control `control_idx` (an index into `mouse::CONTROLS`)
/// begins: the next key or side mouse button pressed is its new binding.
pub(super) fn start_rebind(s: &mut State, control_idx: usize) {
    mouse::set_capturing_rebind(true);
    s.menu.rebind = Some(Rebind { control_idx, wait_release: true });
    s.menu.note = Some(palmline_core::i18n::text("controls.rebind.listening").to_owned());
}

/// The control being rebound, while the menu waits for its key.
pub(super) fn rebinding(s: &State) -> Option<usize> {
    s.menu.rebind.map(|r| r.control_idx)
}

/// The menu's own file as it stands: read once, then as changed.
fn values(s: &State) -> std::collections::BTreeMap<String, String> {
    s.menu.values.clone().unwrap_or_else(|| super::menu_values(&s.path))
}

/// A value of the menu's own file.
pub(super) fn value(s: &State, key: &str) -> Option<String> {
    match &s.menu.values {
        Some(v) => v.get(key).cloned(),
        None => super::menu_values(&s.path).remove(key),
    }
}

/// A value of the menu's own file set (`None`: taken out) and the file written.
pub(super) fn set_value(s: &mut State, key: &str, to: Option<&str>) {
    let mut v = values(s);
    match to {
        Some(to) => v.insert(key.to_owned(), to.to_owned()),
        None => v.remove(key),
    };
    let text: String = v.iter().map(|(k, x)| format!("{k} = {x}\n")).collect();
    s.menu.values = Some(v);
    if let Err(e) = save(&super::menu_path(&s.path), &text) {
        println!("settings       menu: menu file not written ({e})");
    }
}

/// Whether the classic panel is shown: only when the menu's file asks for it
/// (`style = classic`); Palmline's look is the default.
pub(super) fn classic(s: &State) -> bool {
    value(s, "style").as_deref() == Some("classic")
}

/// Whether the command line fixed the console.
pub(super) fn console_fixed() -> bool {
    super::CONSOLE_FROM_COMMAND_LINE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The console chosen for the next start, if one is: the start switch
/// `PALMLINE_CONSOLE` (`palmline-start.ini`), else the console row of the
/// menu's own file (earlier builds). True for Series S.
pub(super) fn chosen_console(s: &State) -> Option<bool> {
    super::switches::index_of("PALMLINE_CONSOLE")
        .and_then(|i| super::switches::chosen(s, i))
        .and_then(|v| super::console_word(&v))
        .or_else(|| value(s, "console").and_then(|v| super::console_word(&v)))
}

/// Whether the next start runs as a Series S: the console chosen for it
/// ([`chosen_console`]), else the one running now.
pub(super) fn series_s(s: &State) -> bool {
    chosen_console(s).unwrap_or_else(|| palmline_gpu::console::current() == palmline_gpu::console::Console::SeriesS)
}

/// The other console at the next start ([`set_console`]).
pub(super) fn switch_console(s: &mut State) {
    let to = !series_s(s);
    let note = set_console(s, to);
    println!("settings       menu: console at the next start -> {} {note}", if to { "Series S" } else { "Series X" });
}

/// The console for the next start chosen, through its start switch. Returns
/// the menu's note.
pub(super) fn set_console(s: &mut State, series_s: bool) -> String {
    match super::switches::index_of("PALMLINE_CONSOLE") {
        Some(i) => super::switches::set(s, i, Some(if series_s { "series-s" } else { "series-x" })),
        None => String::new(),
    }
}

/// The see-through choices of the look's panel, in percent.
pub(super) const SEES: [u8; 9] = [0, 10, 20, 30, 40, 50, 60, 70, 80];
/// A tenth of the game shows through the panel (the game around it is dimmed).
pub(super) const SEE_DEFAULT: u8 = 10;

/// How much of the game shows through the look's panel, in percent.
pub(super) fn see(s: &State) -> u8 {
    value(s, "see").and_then(|v| v.parse().ok()).filter(|v| SEES.contains(v)).unwrap_or(SEE_DEFAULT)
}

/// The see-through set to `to` and kept in the menu's file.
pub(super) fn set_see(s: &mut State, to: u8) {
    set_value(s, "see", Some(&to.to_string()));
}

/// The other style, kept in its file (Palmline's look is kept as no line).
pub(super) fn switch_style(s: &mut State) {
    let to = !classic(s);
    set_value(s, "style", to.then_some("classic"));
}

/// Where `pick` stands in an option's picks: the default first.
pub(super) fn index(pick: Pick) -> usize {
    pick.map_or(0, |i| i + 1)
}

pub(super) fn pick(index: usize) -> Pick {
    index.checked_sub(1)
}

/// Whether the menu is shown (the map's mouse stays out of the way while it is).
pub fn is_open() -> bool {
    super::menu_open()
}

/// How long every key must be up after the import's file dialog closed.
const DIALOG_RELEASE: Duration = Duration::from_millis(300);

/// One poll while the menu waits for the keys to come up after the file
/// dialog: the deadline to keep waiting for, or `None` when it is over. A key
/// down (the dialog's Enter, Esc, a click) puts the deadline off again.
fn release_step(until: Instant, now: Instant, anything: bool) -> Option<Instant> {
    if anything {
        Some(now + DIALOG_RELEASE)
    } else if now >= until {
        None
    } else {
        Some(until)
    }
}

/// Bounded variant of [`release_step`]: caps the post-dialog wait at
/// `started + SWALLOW_MAX` so a stuck key cannot wedge input indefinitely.
fn release_step_bounded(started: Instant, until: Instant, now: Instant, anything: bool) -> Option<Instant> {
    let cap = started + SWALLOW_MAX;
    if now >= cap {
        return None;
    }
    release_step(until.min(cap), now, anything).map(|next| next.min(cap))
}

/// Advances the post-close swallow state when the menu is closed.
/// Returns `(block_title, expired_while_held)` and clears `swallow` once
/// released or past [`SWALLOW_MAX`].
fn post_close_step(
    swallow: &mut Option<Swallow>,
    held: u32,
    pad_buttons: u32,
    raw_vks: &[u8],
    now: Instant,
) -> (bool, bool) {
    let Some(sw) = swallow.as_ref() else {
        return (false, false);
    };
    if sw.active(held, pad_buttons, raw_vks, now) {
        return (true, false);
    }
    let expired_while_held = sw.any_held(held, pad_buttons, raw_vks);
    *swallow = None;
    (false, expired_while_held)
}

/// The menu's share of a poll of the input: `held` menu actions, `pad_buttons`
/// (OR of digital button bitmasks across connected pads, excluding analog
/// stick/trigger drift), and `raw_vks` (currently held keyboard virtual keys).
/// Returns true if the title is to get no input from this poll.
pub fn input_with_state(held: u32, pad_buttons: u32, raw_vks: &[u8]) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    let now = Instant::now();
    s.menu.last_pad_buttons = pad_buttons;
    s.menu.last_vks.clear();
    s.menu.last_vks.extend_from_slice(raw_vks);
    // The settings import's file dialog ran on a thread of its own: take its
    // result, and give the title and the menu nothing while it is open.
    if let Some(result) = share::take_picked() {
        let note = share::finish_pick(s, result);
        s.menu.note = Some(note);
        s.menu.held = held;
        s.menu.dialog_release = Some((now, now + DIALOG_RELEASE));
        if s.menu.open {
            show(s);
        }
        return true;
    }
    if share::picking() {
        s.menu.held = held;
        return true;
    }
    if let Some((started, until)) = s.menu.dialog_release {
        let dialog_held = held != 0 || pad_buttons != 0 || !raw_vks.is_empty();
        s.menu.dialog_release = release_step_bounded(started, until, now, dialog_held).map(|next| (started, next));
        // The wait can end by the cap with a key still down: remember it as
        // held, so the next poll does not take it for a fresh press.
        s.menu.held = held;
        return true;
    }
    // While listening for a keybind press, capture the next keyboard key.
    if s.menu.open
        && let Some(mut rb) = s.menu.rebind
    {
        if rb.wait_release {
            let _ = mouse::take_rebind_mouse_vk();
            if (held & CONFIRM) == 0 && raw_vks.is_empty() {
                rb.wait_release = false;
                s.menu.rebind = Some(rb);
            }
            s.menu.held = held;
            return true;
        }
        // Prefer a side/middle mouse button click or non-modifier keyboard key
        // if multiple keys are held at once, while still allowing standalone
        // Shift / Ctrl / Alt bindings.
        let is_modifier = |vk: u8| matches!(vk, 0x10..=0x12 | 0xA0..=0xA5);
        let key_vk = mouse::take_rebind_mouse_vk()
            .or_else(|| {
                raw_vks
                    .iter()
                    .copied()
                    .find(|&vk| !MENU_KEYS.contains(&vk) && !is_modifier(vk))
            })
            .or_else(|| raw_vks.iter().copied().find(|&vk| !MENU_KEYS.contains(&vk)));
        // F2 and Alt+Num1..9 are kept for the mod menu: refused, and the
        // menu goes on listening once every key is let go.
        let alt = raw_vks.iter().any(|&vk| matches!(vk, 0x12 | 0xA4 | 0xA5));
        if let Some(vk) = key_vk.filter(|&vk| mouse::reserved_for(vk, alt).is_some()) {
            let key = if alt { format!("Alt+{}", mouse::vk_name(vk)) } else { mouse::vk_name(vk) };
            s.menu.note = Some(palmline_core::i18n::format("controls.rebind.reserved", &[&key]));
            s.menu.rebind = Some(Rebind { wait_release: true, ..rb });
            s.menu.held = held;
            show(s);
            return true;
        }
        if let Some(vk) = key_vk {
            s.menu.rebind = None;
            mouse::set_capturing_rebind(false);
            s.menu.rebind_swallow = Some(Swallow::start(held, pad_buttons, raw_vks, now));
            s.menu.held = held;
            let meta = mouse::CONTROLS[rb.control_idx];
            if vk == 0x1B {
                s.menu.note = Some(palmline_core::i18n::text("controls.note.rebind_cancelled").to_owned());
            } else if vk == 0x2E {
                let label = bind_label(meta.key, meta.label);
                match mouse::clear_control(meta.key) {
                    Ok(path) => {
                        let file = path.file_name().unwrap_or_default().to_string_lossy();
                        s.menu.note =
                            Some(palmline_core::i18n::format("controls.note.cleared", &[&label, &file]));
                    }
                    Err(e) => {
                        s.menu.note = Some(palmline_core::i18n::format(
                            "controls.note.cleared_failed",
                            &[&label, &e],
                        ));
                    }
                }
            } else {
                match mouse::rebind_control(meta.key, vk) {
                    Ok((name, path)) => {
                        println!(
                            "controls       rebound {} -> {} (written to {})",
                            meta.key,
                            name,
                            path.display()
                        );
                        let label = bind_label(meta.key, meta.label);
                        let file = path.file_name().unwrap_or_default().to_string_lossy();
                        s.menu.note = Some(palmline_core::i18n::format(
                            "controls.note.bound",
                            &[&label, &mouse::shown_key(&name), &file],
                        ));
                    }
                    Err(e) => {
                        let label = bind_label(meta.key, meta.label);
                        s.menu.note = Some(palmline_core::i18n::format(
                            "controls.note.bound_failed",
                            &[&label, &e],
                        ));
                    }
                }
            }
            show(s);
        }
        return true;
    }

    if s.menu.open
        && let Some(ref sw) = s.menu.rebind_swallow
    {
        if !sw.active(held, pad_buttons, raw_vks, now) {
            s.menu.rebind_swallow = None;
            s.menu.held = held;
        } else {
            s.menu.held = held;
            return true;
        }
    }

    // A tab of another part's pages waits for a key to bind: the key is that part's (the mod
    // keys take it, `crate::modules::gameinput::modkeys`), the menu takes none. Once it is
    // taken, the menu waits until every key is let go, as after the import's dialog, so the key
    // bound (Esc, Enter) does not act here too.
    if s.menu.open && super::look::pages::capturing() {
        s.menu.pages_capture = true;
        s.menu.held = held;
        return true;
    }
    if std::mem::take(&mut s.menu.pages_capture) {
        s.menu.held = held;
        s.menu.dialog_release = Some((now, now + DIALOG_RELEASE));
        return true;
    }

    if let Some(live_fp) = crate::firstperson::take_native_sync()
        && let Some(o) = s.opts.iter().position(|o| o.def.target == Target::FirstPerson)
    {
        // Keep the live menu row and F7 toggle aligned with the title's native 1P/3P prompt
        // without rewriting the startup preference in `settings.ini`.
        let pick = Some(usize::from(live_fp));
        s.opts[o].wanted = pick;
        s.opts[o].running = pick;
        if s.menu.open {
            show(s);
        }
    }

    // The first start's question (`super::recommend::offer`): shown once the
    // title polls its input, what is held now not taken as a press.
    if s.menu.prompt_due && !s.menu.open {
        s.menu.prompt_due = false;
        if super::recommend::open(s, true) {
            s.menu.open = true;
            super::set_menu_open(true);
            s.menu.swallow = None;
            s.menu.held = held;
            show(s);
            return true;
        }
    }

    let pressed = held & !s.menu.held;
    s.menu.held = held;
    if pressed & FIRST_PERSON != 0
        && let Some(o) = s.opts.iter().position(|o| o.def.target == Target::FirstPerson)
    {
        // Its choices are off, on.
        change(s, o, Some(usize::from(!crate::firstperson::on())));
        if s.menu.open {
            show(s);
        }
    }
    let open_requested = OPEN_REQUESTED.swap(false, Ordering::AcqRel);
    if open_requested || pressed & TOGGLE != 0 {
        if !s.menu.open {
            s.menu.open = true;
            super::set_menu_open(true);
            #[cfg(windows)]
            mouse::on_settings_opened();
            s.menu.swallow = None;
            super::look::pages::opened();
            show(s);
        }
        return true;
    }
    if !s.menu.open {
        let snapshot = s.menu.swallow.as_ref().map(|sw| (sw.actions, sw.pad_buttons));
        let (block, expired_while_held) = post_close_step(&mut s.menu.swallow, held, pad_buttons, raw_vks, now);
        if expired_while_held && let Some((actions, sw_pad)) = snapshot {
            tracing::warn!(
                actions = held & actions,
                pad_buttons = pad_buttons & sw_pad,
                "settings menu: post-close input swallow expired after {} ms with closing input still held",
                SWALLOW_MAX.as_millis()
            );
        }
        return block;
    }
    let mut act = pressed;
    match s.menu.repeat {
        _ if pressed & DIRECTIONS != 0 => {
            let d = pressed & DIRECTIONS;
            s.menu.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => s.menu.repeat = None,
        Some((d, at)) if now >= at => {
            act |= d;
            s.menu.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 {
        act_on(s, act);
        if !s.menu.open && !open_requested {
            close(s);
        }
    }
    // The play time it shows goes on while it is open.
    if s.menu.open && (act != 0 || s.menu.playtime != crate::playtime::minutes(now)) {
        show(s);
    }
    true
}

pub(super) fn close(s: &mut State) {
    if s.menu.open {
        super::look::pages::closed();
    }
    s.menu.open = false;
    s.menu.review = None;
    s.menu.pages_capture = false;
    s.menu.look.choosing = None;
    super::set_menu_open(false);
    s.menu.edit = None;
    s.menu.rebind = None;
    s.menu.rebind_swallow = None;
    s.menu.dialog_release = None;
    mouse::set_capturing_rebind(false);
    s.menu.repeat = None;
    s.menu.note = None;
    s.menu.swallow = Some(Swallow::start(
        s.menu.held,
        s.menu.last_pad_buttons,
        &s.menu.last_vks,
        Instant::now(),
    ));
    overlay::hide();
}

/// The file's value of option `o` becomes `to`: written to the file at
/// once, and given to the title at once or at the next start.
pub(super) fn change(s: &mut State, o: usize, to: Pick) {
    let opt = &mut s.opts[o];
    if opt.wanted == to {
        return;
    }
    let (was, def) = (opt.text(opt.wanted), opt.def);
    opt.wanted = to;
    let text = to.map_or("default", |i| def.choices[i].text);
    s.file.set(def.key, text, def.page);
    let saved = match save(&s.path, &s.file.text()) {
        Ok(()) => format!("written to {}", s.path.display()),
        Err(e) => format!("not written to {} ({e})", s.path.display()),
    };
    let when = take_effect(s, o, to);
    println!(
        "settings       menu: {} {} -> {}, {when}; {saved}",
        def.key,
        was,
        s.opts[o].text(to)
    );
}

/// Option `o`'s value `to` given to the title: at once by the layer, queued
/// for the title's manager, or left for the next start. Says which.
pub(super) fn take_effect(s: &mut State, o: usize, to: Pick) -> String {
    let def = s.opts[o].def;
    let opt = &mut s.opts[o];
    match opt.when(s.live) {
        w @ (When::Now | When::Reset) if !def.target.in_block() => {
            opt.running = to;
            super::ours(def.target, to.map(|i| def.choices[i].value));
            if w == When::Now {
                "at once, by the layer"
            } else {
                "at the title's frame reset, which the layer asks for"
            }
            .to_owned()
        }
        w @ (When::Now | When::Reset) => {
            opt.queued = Some(to);
            QUEUED.store(true, std::sync::atomic::Ordering::Release);
            if w == When::Now {
                "at once"
            } else {
                "at once, by the title's frame reset"
            }
            .to_owned()
        }
        When::Start(why) => format!("at the next start ({why})"),
    }
}

pub(super) fn setting_label(def: &palmline_game::settings::Setting) -> &str {
    let key = format!("setting.{}.label", def.key);
    palmline_core::i18n::lookup(&key).unwrap_or(def.label)
}

pub(super) fn setting_about(def: &palmline_game::settings::Setting) -> &str {
    let key = format!("setting.{}.about", def.key);
    palmline_core::i18n::lookup(&key).unwrap_or(def.about)
}

/// Another part's pages (`super::look::pages`) changed on their own (a key bound): the menu
/// shows them as they are now, if it is open. Not to be called from within a call of the pages.
pub fn pages_changed() {
    if let Some(s) = state().as_mut().filter(|s| s.menu.open) {
        show(s);
    }
}

/// The menu as it stands, shown from the next present: the new look, or
/// the classic panel if it is chosen or the new look cannot be painted.
fn show(s: &mut State) {
    s.menu.playtime = crate::playtime::minutes(Instant::now());
    if s.menu.review.is_some() {
        super::recommend::show(s);
        return;
    }
    if !classic(s) && super::look::show(s) {
        return;
    }
    classic::show(s);
}

/// The actions pressed at this poll, done in the look shown.
fn act_on(s: &mut State, act: u32) {
    if s.menu.review.is_some() {
        super::recommend::act_on(s, act);
        return;
    }
    if classic(s) {
        classic::act_on(s, act);
    } else {
        super::look::act_on(s, act);
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;
    use super::classic::{control_default_hint, fit_control_text};

    #[test]
    fn controls_text_fits_columns_with_wide_characters() {
        assert_eq!(fit_control_text("控制", 4), "控制");
        assert_eq!(fit_control_text("飞机：降落", 8), "飞机...");
        assert_eq!(fit_control_text("Aircraft: throttle down / descend", 12), "Aircraft:...");
        assert_eq!(fit_control_text("超出", 2), "..");
    }

    #[test]
    fn every_control_has_a_localized_label_and_description() {
        for control in mouse::CONTROLS {
            for field in ["label", "about"] {
                let key = format!("controls.bind.{}.{field}", control.key);
                assert!(palmline_core::i18n::lookup(&key).is_some_and(|s| !s.is_empty()), "{key}");
            }
        }
    }

    #[test]
    fn localized_default_hint_uses_the_profile_before_translating_unbound() {
        use mouse::Profile::{Classic, Custom, Modern};

        let hint = |profile, key: &str| {
            let control = mouse::CONTROLS.iter().find(|m| m.key == key).expect("known control");
            control_default_hint(profile, *control)
        };
        let unbound = palmline_core::i18n::text("controls.unbound");
        assert!(hint(Classic, "sprint").contains("Space"));
        assert!(hint(Modern, "sprint").contains("Shift"));
        assert!(hint(Classic, "enter_vehicle").contains("F, E"));
        assert!(hint(Classic, "interact").contains(unbound));
        assert!(hint(Custom, "walk").contains(unbound));
    }

    #[test]
    fn keys_still_down_after_the_dialog_keep_the_menu_waiting() {
        let t0 = Instant::now();
        let until = t0 + DIALOG_RELEASE;
        // Enter still down: the wait starts over from now.
        let later = t0 + DIALOG_RELEASE * 2;
        assert_eq!(release_step(until, later, true), Some(later + DIALOG_RELEASE));
        // Nothing down but the time is not up (focus may not be back yet).
        assert_eq!(release_step(until, t0 + Duration::from_millis(10), false), Some(until));
        // Up for the whole time: over.
        assert_eq!(release_step(until, until, false), None);
        // Bounded variant stops extending once SWALLOW_MAX elapses even if a key stays stuck.
        assert_eq!(
            release_step_bounded(t0, until, t0 + SWALLOW_MAX - Duration::from_millis(50), true),
            Some(t0 + SWALLOW_MAX)
        );
        assert_eq!(release_step_bounded(t0, until, t0 + SWALLOW_MAX, true), None);
    }
}

#[cfg(test)]
mod swallow_tests {
    use super::*;

    #[test]
    fn post_close_step_clears_swallow_on_release_and_reports_expiry_when_stuck() {
        let t0 = Instant::now();
        let mut sw = Some(Swallow::start(TOGGLE, 0x3, &[0x79], t0));
        // Held immediately after close: blocks title and keeps swallow armed.
        assert_eq!(post_close_step(&mut sw, TOGGLE, 0x3, &[0x79], t0 + Duration::from_millis(50)), (true, false));
        assert!(sw.is_some());
        // Released cleanly: unblocks title, clears swallow, no expiry warning.
        assert_eq!(post_close_step(&mut sw, 0, 0, &[], t0 + Duration::from_millis(80)), (false, false));
        assert!(sw.is_none());
        // Subsequent polls with no swallow stay unblocked.
        assert_eq!(post_close_step(&mut sw, 0, 0, &[b'W'], t0 + Duration::from_millis(100)), (false, false));

        // Stuck key hitting SWALLOW_MAX: unblocks title, clears swallow, signals expiry.
        let mut stuck = Some(Swallow::start(TOGGLE, 0, &[0x79], t0));
        assert_eq!(post_close_step(&mut stuck, TOGGLE, 0, &[0x79], t0 + SWALLOW_MAX), (false, true));
        assert!(stuck.is_none());
    }

    #[test]
    fn closing_swallow_ignores_unrelated_keys_and_analog_drift() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(20);
        // Closed via Esc (0x1B) or gamepad B (bit 0x8):
        let sw = Swallow::start(BACK, 0x8, &[0x1B], t0);
        assert!(sw.active(BACK, 0x8, &[0x1B], t1));
        assert!(sw.active(0, 0x8, &[], t1));
        assert!(sw.active(0, 0, &[0x1B], t1));
        // Once closing inputs are released, unrelated movement keys, other
        // buttons, or analog stick drift (which does not set pad_buttons)
        // must not keep input blocked (#1254).
        assert!(!sw.active(0, 0, &[b'W'], t1));
        assert!(!sw.active(0, 0x4, &[], t1));
        assert!(!sw.active(0, 0, &[], t1));
    }

    #[test]
    fn closing_swallow_holds_controller_chord_until_both_buttons_release() {
        const VIEW: u32 = 0x2;
        const MENU: u32 = 0x1;
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(20);
        let sw = Swallow::start(TOGGLE, VIEW | MENU, &[], t0);
        // Releasing View while Menu is still held keeps swallowing Menu so Pause does not leak.
        assert!(sw.active(0, MENU, &[], t1));
        // Once both buttons release, input resumes immediately.
        assert!(!sw.active(0, 0, &[], t1));
    }

    #[test]
    fn closing_swallow_keeps_slow_one_second_chord_swallowed_until_release_or_cap() {
        const VIEW: u32 = 0x2;
        const MENU: u32 = 0x1;
        let t0 = Instant::now();
        let sw = Swallow::start(TOGGLE, VIEW | MENU, &[], t0);
        let at_1s = t0 + Duration::from_secs(1);
        // Holding View+Menu for ~1 s (or releasing Menu first while View is
        // still held) must remain swallowed so View does not leak and open the
        // world map right after closing the menu.
        assert!(sw.active(TOGGLE, VIEW | MENU, &[], at_1s));
        assert!(sw.active(0, VIEW, &[], at_1s));
        // Releasing the chord resumes title input immediately.
        assert!(!sw.active(0, 0, &[], at_1s + Duration::from_millis(50)));
        // If the chord stays held through the 2 s safety cap, input resumes at the cap.
        assert!(!sw.active(TOGGLE, VIEW | MENU, &[], t0 + SWALLOW_MAX));
    }

    #[test]
    fn closing_swallow_expires_at_deadline_even_if_key_stays_stuck() {
        let t0 = Instant::now();
        let sw = Swallow::start(TOGGLE, 0, &[0x79], t0);
        assert!(sw.active(TOGGLE, 0, &[0x79], t0 + Duration::from_secs(1)));
        assert!(!sw.active(TOGGLE, 0, &[0x79], t0 + SWALLOW_MAX));
    }
}

#[cfg(test)]
mod style_default_tests {
    use super::*;

    fn with_style(style: Option<&str>) -> State {
        let mut values = std::collections::BTreeMap::new();
        if let Some(v) = style {
            values.insert("style".to_owned(), v.to_owned());
        }
        let menu = Menu {
            values: Some(values),
            ..Menu::default()
        };
        super::super::State {
            path: std::path::PathBuf::new(),
            file: super::super::file::File::parse(""),
            opts: vec![],
            menu,
            manager: None,
            live: false,
            applied: false,
            start: Default::default(),
        }
    }

    /// No `style` in the menu file, or one palmline does not know: the new look.
    #[test]
    fn the_new_look_is_the_default() {
        assert!(!classic(&with_style(None)));
        assert!(!classic(&with_style(Some("sideways"))));
        assert!(!classic(&with_style(Some("new"))));
    }

    /// A player who chose the classic panel keeps it.
    #[test]
    fn a_chosen_classic_panel_stays() {
        assert!(classic(&with_style(Some("classic"))));
    }
}

#[cfg(test)]
mod dialog_cap_tests {
    use super::*;

    fn install(menu: Menu) {
        *super::super::state() = Some(super::super::State {
            path: std::path::PathBuf::new(),
            file: super::super::file::File::parse(""),
            opts: vec![],
            menu,
            manager: None,
            live: false,
            applied: false,
            start: Default::default(),
        });
    }

    fn take_state() -> super::super::State {
        let s = super::super::state().take().expect("the installed state");
        super::super::set_menu_open(false);
        s
    }

    /// The wait after the dialog ends at its cap while a key is still down:
    /// that key was never released, so the polls after it must not read it as
    /// a new press.
    #[test]
    fn a_key_still_held_when_the_dialog_wait_hits_its_cap_does_not_fire() {
        let _held = super::super::test_globals();
        for (action, vks) in [(TOGGLE, &[0x79u8][..]), (CONFIRM, &[0x0Du8][..])] {
            let mut menu = Menu::default();
            let now = Instant::now();
            let started = now - SWALLOW_MAX - Duration::from_millis(1);
            menu.dialog_release = Some((started, now));
            menu.held = action;
            install(menu);
            // Past the cap on the first poll, the key down through both.
            input_with_state(action, 0, vks);
            input_with_state(action, 0, vks);
            let s = take_state();
            assert_eq!(s.menu.held, action, "a held key was forgotten");
            assert!(!s.menu.open, "a held key opened the menu: {action:#x}");
            assert!(s.menu.dialog_release.is_none());
        }
    }
}

#[cfg(test)]
mod reflection_tests {
    use super::*;
    use palmline_game::settings::SETTINGS;

    /// A change of the reflections' quality while the title runs, up to ultra and back down,
    /// is written to the file and left for the next start: nothing is queued for the title's
    /// frame reset, and this run keeps what it started with.
    #[test]
    fn a_reflections_change_in_play_waits_for_the_next_start_in_both_directions() {
        let dir = std::env::temp_dir().join(format!("palmline-reflections-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let path = dir.join("settings.ini");
        let mut s = State {
            path: path.clone(),
            file: super::super::file::File::parse(&super::super::file::default_text()),
            opts: SETTINGS
                .iter()
                .map(|def| super::super::Opt { def, wanted: None, running: None, queued: None, title: None, env: None })
                .collect(),
            menu: Default::default(),
            manager: None,
            live: true,
            applied: true,
            start: Default::default(),
        };
        let o = SETTINGS.iter().position(|d| d.key == "reflection_quality").unwrap();
        let pick = |text: &str| SETTINGS[o].choices.iter().position(|c| c.text == text);
        assert!(matches!(s.opts[o].when(s.live), When::Start(_)));
        for (to, saved) in [(pick("ultra"), "ultra"), (pick("low"), "low"), (None, "default")] {
            change(&mut s, o, to);
            assert_eq!(s.opts[o].wanted, to);
            assert_eq!(s.opts[o].running, None, "this run keeps its start's value");
            assert_eq!(s.opts[o].queued, None, "nothing waits for the frame reset");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(text.contains(&format!("reflection_quality = {saved}")), "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        // The mirrors' quality beside it still goes by the frame reset.
        let mirror = s.opts.iter().position(|o| o.def.key == "mirror_quality").unwrap();
        assert_eq!(s.opts[mirror].when(s.live), When::Reset);
    }
}
