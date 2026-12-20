//! The mod menus and the nine hotkey slots in the running game: on, even
//! with no mods folder (an empty Mods page; the folder is made only when a
//! slot is bound); `PALMLINE_MOD_MENU=0` keeps them off. While the built-in
//! mod menu by Raxu runs (`crate::raxu_menu`), F2 and RB + D-pad Left are its
//! keys and the F2 menu stays shut; F1 > Mods and the slots stay.
//!
//! The pieces are elsewhere, this file joins them: the keys are read by
//! `palmline_hle::modules::gameinput::modkeys` (F2, the slots' chords, the
//! F2 menu's actions while it is open, the mouse over it, a key to bind),
//! the menus' model is `palmline_modhost::menu` (pages, rows, what a key
//! does), their picture is drawn in the settings menu's look, and what a
//! change writes is done here ([`carry_out`]): a mod moved into or out of
//! `mods\.disabled\`, a quarantine lifted, `mods\hotkeys.toml` written, a
//! mod's setting changed (through the host while the mod runs).
//!
//! Two menus:
//! - **F2**: the trainer's play pages (vehicles, the player, clothing, the
//!   character; `crate::trainer`), each the small panel at the top left
//!   with the game around it (`show_sheet_sized` with
//!   `SheetSize::Compact`), never the whole screen. Its keys are in the
//!   player's language (`compact_hints`, with the page's own word for
//!   Enter). With no play page it is one small page that says where the
//!   mods are managed (F1 > Mods). The mouse finds what it is over by the
//!   numbers the picture is painted by (`sheet_hit`). It never pauses the
//!   game.
//! - **F1 > Mods**: the management pages (Mods, Mod hotkeys, Mod settings)
//!   are tabs of the settings menu, after its own categories
//!   ([`ManagePages`], set with `palmline_hle::settings::set_pages`). The
//!   settings menu draws them full size in its look, turns its tabs, closes
//!   and pauses the game as on its other tabs; the rest of their keys and
//!   the mouse's picks come here. A key to bind is taken by the mod keys'
//!   capture and comes back here as `Hit::Captured`. The Mods page lists
//!   Palmline's own features that work like mods before the mods found
//!   ([`builtins`]: the car radio, the achievements, Palmline Social, the GPS
//!   route on the road, the trainer, the mod menu by Raxu), each with its
//!   switch; the Mod settings page has the car radio's settings
//!   ([`radio_settings`]), the achievements'
//!   (`crate::achievements::settings_items`) and Palmline Social's
//!   (`crate::social::settings_items`) after the GPS line's, then a section
//!   for each mod of the BBC mod ABI loaded (`crate::bbc_mods::settings_items`:
//!   kept in the mod's own files).
//!   What they are switched to is kept in the settings menu's own file
//!   (`palmline_hle::settings::kept`), the GPS line in the settings file.
//!
//! The F2 handler runs on the input's poll thread (the keys) and on the
//! window's thread (the mouse); the F1 pages are called under the settings
//! menu's lock, from the same threads. A slot's action and the F2 menu's
//! opening and closing are queued for the mod host, a trainer row's action
//! (or a slot's `palmline:<action>`) for the trainer; both run them at the
//! next in-game tick on the game's thread.
//!
//! Locks, in this order only: the F2 menu's (`APP`), the settings menu's,
//! the F1 pages' (`MANAGE`), the slots' actions (`HOTKEYS`). Nothing calls
//! into the settings menu while it holds `MANAGE`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use palmline_hle::modules::gameinput::modkeys::{self, Chord as KeyChord, Hit};
use palmline_hle::settings::{self as look, MenuMouse, SheetHit, SheetSize};
use palmline_modhost::hotkeys::{self, Chord, Hotkeys, Taken};
use palmline_modhost::menu::{Builtin, Choice, Effect, Input, Menu, SettingItem, View};

/// The F2 menu.
struct App {
    /// The menu while it is open.
    open: Option<Menu>,
    /// What is shown of it: what the mouse is over.
    shown: Option<look::Sheet>,
}

static APP: Mutex<Option<App>> = Mutex::new(None);

/// Where the mods are, as the start found it.
struct Places {
    /// The mods folders, as the loader looks in them.
    folders: Vec<palmline_modhost::Folder>,
    /// Where `hotkeys.toml` is: the first mods folder (the package's). It
    /// need not exist: it is made when a slot is bound. None only when
    /// neither palmline.exe's path nor `%LOCALAPPDATA%` is known.
    home: Option<PathBuf>,
}

static PLACES: OnceLock<Places> = OnceLock::new();

/// The slots' keys and actions as bound: what a slot's chord runs.
static HOTKEYS: Mutex<Option<Hotkeys>> = Mutex::new(None);

/// The management pages (F1 > Mods) while the settings menu is open.
static MANAGE: Mutex<Option<Menu>> = Mutex::new(None);

/// The F2 menu's pages are shown at this size, every one of them.
const F2_SIZE: SheetSize = SheetSize::Compact;

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the menus are on: unless `PALMLINE_MOD_MENU` turns them off (`0`/
/// `off`/`false`/`no`). With no mods (no mods folder) they still open, with
/// an empty Mods page, so a player can see where mods go.
fn asked(value: Option<&str>) -> bool {
    !matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("0" | "off" | "false" | "no"))
}

/// `hotkeys.toml` from the first mods folder; none bound when it or the
/// folder is missing. Reading never makes the folder.
fn read_hotkeys(home: Option<&std::path::Path>) -> (Hotkeys, Vec<String>) {
    home.map_or_else(|| (Hotkeys::default(), Vec::new()), Hotkeys::read)
}

fn key_chord(c: Chord) -> KeyChord {
    KeyChord { vk: c.vk, alt: c.alt, ctrl: c.ctrl, shift: c.shift }
}

fn chord(c: KeyChord) -> Chord {
    Chord { vk: c.vk, alt: c.alt, ctrl: c.ctrl, shift: c.shift }
}

fn slot_keys(h: &Hotkeys) -> [KeyChord; hotkeys::SLOTS] {
    std::array::from_fn(|i| key_chord(h.keys[i]))
}

/// Unless `PALMLINE_MOD_MENU=0`: reads `hotkeys.toml`, gives the input the
/// slots' keys, takes F2 and puts the management pages into F1. Call once,
/// before the title runs, after the mod host started (`crate::modrun::start`).
pub fn start() {
    if !asked(std::env::var("PALMLINE_MOD_MENU").ok().as_deref()) {
        tracing::info!("mod menu: off (PALMLINE_MOD_MENU=0)");
        return;
    }
    let folders = crate::mods::mod_folders();
    let home = folders.first().map(|f| f.path.clone());
    let (hotkeys, problems) = read_hotkeys(home.as_deref());
    for p in &problems {
        tracing::warn!("mod menu: {p}");
    }
    modkeys::set_slots(slot_keys(&hotkeys));
    TRAINER_ON.store(palmline_hle::settings::kept(TRAINER_KEY).as_deref() != Some("0"), Ordering::Relaxed);
    let bound: Vec<String> =
        hotkeys.actions.iter().enumerate().filter_map(|(i, a)| a.as_ref().map(|a| format!("{} {a}", hotkeys.keys[i]))).collect();
    *lock(&HOTKEYS) = Some(hotkeys);
    let _ = PLACES.set(Places { folders, home });
    *lock(&APP) = Some(App { open: None, shown: None });
    modkeys::set_handler(on_hit);
    look::set_pages(Arc::new(ManagePages));
    tracing::info!(
        "mod menu: {}, F1 > Mods manages the mods; slots: {}",
        if crate::raxu_menu::loaded() {
            "F2 and RB + D-pad Left are the mod menu by Raxu's (the trainer's pages are shut; PALMLINE_RAXU_MENU=0 gives them back)"
        } else if TRAINER_ON.load(Ordering::Relaxed) {
            "F2 opens the trainer's pages"
        } else {
            "the trainer is off (F1 > Mods), F2 opens nothing"
        },
        if bound.is_empty() { "none bound".to_owned() } else { bound.join(", ") }
    );
}

/// The actions the slots can offer: the trainer's that run in this session
/// (`palmline:<action>`), then those the manifests of the mods that load
/// declare.
fn choices(scan: &palmline_modhost::Scan) -> Vec<Choice> {
    let mods = scan
        .mods
        .iter()
        .filter(|m| m.state.loads())
        .filter_map(|m| m.manifest.as_ref().map(|x| (m, x)))
        .flat_map(|(m, x)| {
            x.actions.iter().map(move |a| Choice { key: format!("{}:{}", m.id, a.id), label: format!("{}: {}", x.name, a.label) })
        });
    crate::trainer::hotkey_choices().into_iter().chain(mods).collect()
}

/// The keys others have: Palmline's own (the achievements list's and Palmline Social's keys as
/// picked) and the game's controls.
fn taken() -> Vec<Taken> {
    let mut out = hotkeys::palmline_keys();
    for (vk, by) in [(crate::achievements::key(), "modmenu.builtin.achievements"), (crate::social::key(), "modmenu.builtin.social")] {
        if let Some(vk) = vk {
            out.push(Taken { chord: Chord::key(vk), by: t(by), game: false });
        }
    }
    for (control, vks) in palmline_hle::modules::gameinput::mouse::bound_keys() {
        for vk in vks.into_iter().filter(|&vk| vk > 0x06) {
            out.push(Taken { chord: Chord::key(vk), by: palmline_core::i18n::format("modmenu.taken.game", &[&format!("{control:?}")]), game: true });
        }
    }
    out
}

/// The look's sheet of `v`. A compact page's keys are the compact panel's,
/// in the player's language, Enter named by the page's own word, unless the
/// page names its keys itself (the page that points to F1: only Esc).
fn sheet(v: View) -> look::Sheet {
    let hints = if v.compact && v.hints.is_empty() { look::compact_hints(v.action_word.as_deref()) } else { v.hints };
    look::Sheet {
        title: v.title,
        closes: v.closes,
        pages: v.pages,
        page: v.page,
        headings: v.headings,
        rows: v
            .rows
            .into_iter()
            .map(|r| look::SheetRow { label: r.label, value: r.value, dim: r.dim, pending: r.pending, warn: r.warn, place: r.place, meter: None })
            .collect(),
        picked: v.picked,
        detail_title: v.detail_title,
        detail: v.detail,
        hints,
        note: v.note,
        legend: v.legend,
    }
}

/// The F2 menu over the trainer's play pages: those pages, or the one that
/// points to F1 when there are none.
fn f2_menu(play: (String, String, Vec<(palmline_modhost::menu::Page, palmline_modhost::menu::PlayPage)>)) -> Menu {
    let (title, closes, pages) = play;
    Menu::play(title, closes, pages)
}

/// Shows the open F2 menu's page, small, and keeps what is shown for the mouse.
fn draw(a: &mut App) {
    let Some(menu) = a.open.as_ref() else { return };
    let sheet = sheet(menu.view());
    if !look::show_sheet_sized(&sheet, F2_SIZE) {
        tracing::warn!("mod menu: its picture cannot be painted");
    }
    a.shown = Some(sheet);
}

fn open(a: &mut App) {
    crate::trainer::menu_opens();
    a.open = Some(f2_menu(crate::trainer::play_pages()));
    draw(a);
    modkeys::set_menu_open(true);
    crate::modrun::menu_event(true);
}

/// From the game's thread, with no trainer lock held: the trainer's pages
/// have new content (the vehicle list was read); the open F2 menu shows
/// it, its page and picks kept. Nothing while it is closed.
pub(crate) fn play_changed() {
    let mut guard = lock(&APP);
    let Some(a) = guard.as_mut() else { return };
    let Some(menu) = a.open.as_mut() else { return };
    menu.refresh_play(crate::trainer::play_pages().2);
    draw(a);
}

fn close(a: &mut App) {
    a.open = None;
    a.shown = None;
    look::hide_sheet();
    modkeys::set_menu_open(false);
    crate::modrun::menu_event(false);
}

/// The menu's actions in a poll's bits, in the order they act.
fn inputs(bits: u32) -> Vec<Input> {
    [
        (look::UP, Input::Up),
        (look::DOWN, Input::Down),
        (look::LEFT, Input::Left),
        (look::RIGHT, Input::Right),
        (look::PREV_PAGE, Input::PrevPage),
        (look::NEXT_PAGE, Input::NextPage),
        (look::RESET, Input::Reset),
        (look::CONFIRM, Input::Confirm),
        (look::BACK, Input::Back),
    ]
    .into_iter()
    .filter(|(bit, _)| bits & bit != 0)
    .map(|(_, input)| input)
    .collect()
}

/// What the mouse does to the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pointer {
    Nothing,
    /// Pick the row.
    Pick(usize),
    /// Show the page.
    Page(usize),
    /// Press: on the row first picked, if one.
    Press(Option<usize>, Input),
}

/// What `what` over `hit` does, with row `picked` picked and the foot's
/// keys `hints` (the sheet's line of hints): a click on a row picks it, a
/// second click on it is Enter; a value's arrows are Left and Right on its
/// row; a tab shows its page; a key at the foot does what the key does; a
/// click beside the sheet (the game around the compact panel) or the right
/// button is Esc; the wheel moves the pick.
fn pointer(hit: SheetHit, what: MenuMouse, picked: usize, hints: &str) -> Pointer {
    match what {
        MenuMouse::Move | MenuMouse::LeftUp => Pointer::Nothing,
        MenuMouse::RightDown => Pointer::Press(None, Input::Back),
        MenuMouse::Wheel(d) if d > 0 => Pointer::Press(None, Input::Up),
        MenuMouse::Wheel(d) if d < 0 => Pointer::Press(None, Input::Down),
        MenuMouse::Wheel(_) => Pointer::Nothing,
        MenuMouse::LeftDown => match hit {
            SheetHit::Row(i) if i == picked => Pointer::Press(None, Input::Confirm),
            SheetHit::Row(i) => Pointer::Pick(i),
            SheetHit::Prev(i) => Pointer::Press(Some(i), Input::Left),
            SheetHit::Next(i) => Pointer::Press(Some(i), Input::Right),
            SheetHit::Page(p) => Pointer::Page(p),
            SheetHit::Hint(k) => hint_input(hints, k).map_or(Pointer::Nothing, |input| Pointer::Press(None, input)),
            SheetHit::Outside => Pointer::Press(None, Input::Back),
            SheetHit::Panel => Pointer::Nothing,
        },
    }
}

/// What the `k`th key of a line of hints does ("Enter: take   Q/E: page   Esc:
/// back", parts three spaces apart, as the look lays them): its first key's
/// action.
fn hint_input(hints: &str, k: usize) -> Option<Input> {
    let part = hints.split("   ").map(str::trim).filter(|p| !p.is_empty()).filter(|p| p.contains(' ')).nth(k)?;
    let key = part.split_once(": ").or_else(|| part.split_once(' '))?.0;
    let first = key.split(" or ").next()?.trim().to_ascii_lowercase();
    Some(match first.as_str() {
        "enter" => Input::Confirm,
        "esc" | "escape" => Input::Back,
        "space" => Input::Reset,
        "q/e" | "e" | "page up/page down" => Input::NextPage,
        "q" => Input::PrevPage,
        "left/right" | "right" => Input::Right,
        "left" => Input::Left,
        "up/down" | "down" => Input::Down,
        "up" => Input::Up,
        _ => return None,
    })
}

/// Carries out what `menu` asked, F2's or F1's alike. False: it asked to be
/// closed (the caller closes it).
fn carry_out(menu: &mut Menu, effects: Vec<Effect>) -> bool {
    for effect in effects {
        let note = match effect {
            Effect::Close => return false,
            Effect::SetDisabled { path, folder, disabled } => match palmline_modhost::set_disabled(&path, &folder, disabled) {
                Ok(to) => {
                    tracing::info!("mod menu: {} moved to {}", path.display(), to.display());
                    None
                }
                Err(e) => Some(palmline_core::i18n::format("modmenu.note.not_moved", &[&e])),
            },
            Effect::LetLoad { id, folder } => match palmline_modhost::quarantine::remove(&folder, &id) {
                Ok(_) => {
                    tracing::info!("mod menu: {id} let out of quarantine");
                    None
                }
                Err(e) => Some(palmline_core::i18n::format("modmenu.note.quarantine", &[&e])),
            },
            Effect::CaptureKey => {
                modkeys::capture_next();
                None
            }
            Effect::SetBuiltin { id, on } => set_builtin(&id, on),
            // The car radio's: at once, kept in the settings menu's file when this call returns.
            Effect::SetSetting { mod_id, key, value, .. } if mod_id == RADIO => {
                // A note (the DJ line heard) is no warning: shown, not logged as one.
                if let Some(note) = set_radio(&key, value.as_str().unwrap_or_default()) {
                    menu.set_note(note);
                }
                None
            }
            // The achievements' likewise.
            Effect::SetSetting { mod_id, key, value, .. } if mod_id == crate::achievements::ID => {
                crate::achievements::set_setting(&key, value.as_str().unwrap_or_default());
                None
            }
            // And Palmline Social's.
            Effect::SetSetting { mod_id, key, value, .. } if mod_id == crate::social::ID => {
                crate::social::set_setting(&key, value.as_str().unwrap_or_default());
                None
            }
            // One of Palmline's own: the settings menu makes the change when this call returns.
            Effect::SetSetting { mod_id, key, value, .. } if mod_id == OWN => {
                let to = palmline_hle::settings::offered(&key)
                    .and_then(|o| o.choices.iter().position(|c| Some(c.as_str()) == value.as_str()));
                if let Some(to) = to {
                    palmline_hle::settings::ask_choice(&key, to);
                }
                None
            }
            // A mod's of the BBC mod ABI: written to its own file at once (it takes it at once
            // or at the next start, as its row says).
            Effect::SetSetting { mod_id, key, value, .. } if palmline_modhost::bbc::owns(&mod_id) => {
                crate::bbc_mods::set_setting(&key, &value).err().map(|e| palmline_core::i18n::format("modmenu.note.not_changed", &[&e]))
            }
            Effect::SetSetting { mod_id, dir, key, value } => match crate::modrun::set_setting(&mod_id, &dir, &key, value) {
                Ok(()) => {
                    tracing::info!("mod menu: {mod_id}'s setting {key} changed");
                    None
                }
                Err(e) => Some(palmline_core::i18n::format("modmenu.note.not_changed", &[&e])),
            },
            Effect::Play { action } => match crate::trainer::queue_action(&action) {
                Ok(()) => {
                    tracing::info!("mod menu: trainer {action} runs at the next in-game tick");
                    // A toggle shows its new value at once.
                    menu.refresh_play(crate::trainer::play_pages().2);
                    None
                }
                Err(e) => Some(palmline_core::i18n::format("trainer.note.not_run", &[&action, &e])),
            },
            Effect::SaveHotkeys => save_hotkeys(&menu.hotkeys),
        };
        if let Some(note) = note {
            tracing::warn!("mod menu: {note}");
            menu.set_note(note);
        }
    }
    true
}

/// The slots bound as `bound`: given to the input and the slots, and
/// written to `hotkeys.toml`. A note when it is not written.
fn save_hotkeys(bound: &Hotkeys) -> Option<String> {
    modkeys::set_slots(slot_keys(bound));
    *lock(&HOTKEYS) = Some(bound.clone());
    match PLACES.get().and_then(|p| p.home.as_deref()).map(|home| bound.write(home)) {
        Some(Ok(())) => None,
        Some(Err(e)) => Some(palmline_core::i18n::format("modmenu.note.not_written", &[&hotkeys::FILE, &e])),
        None => {
            let why = palmline_core::i18n::text("modmenu.note.no_folder");
            Some(palmline_core::i18n::format("modmenu.note.not_written", &[&hotkeys::FILE, &why]))
        }
    }
}

/// The mouse over the open F2 menu, on the window's thread: found on the
/// sheet shown ([`look::sheet_hit`]) through the window's stretch and the
/// output's size, then done as [`pointer`] says.
fn on_mouse(a: &mut App, at: (i32, i32), client: (u32, u32), what: MenuMouse) {
    let Some(sheet) = a.shown.as_ref() else { return };
    let Some((point, output)) = palmline_gpu::overlay::painted_point((at.0 as f32, at.1 as f32), client) else { return };
    let step = pointer(look::sheet_hit(sheet, F2_SIZE, point, output), what, sheet.picked, &sheet.hints);
    let Some(menu) = a.open.as_mut() else { return };
    let effects = match step {
        Pointer::Nothing => return,
        Pointer::Pick(row) => {
            menu.pick(row);
            Vec::new()
        }
        Pointer::Page(page) => {
            menu.show_page(page);
            Vec::new()
        }
        Pointer::Press(row, input) => {
            if let Some(row) = row {
                menu.pick(row);
            }
            menu.input(input)
        }
    };
    if carry_out(menu, effects) {
        draw(a);
    } else {
        close(a);
    }
}

/// What the input found, on its poll thread (the mouse, the characters typed: the window's).
/// The achievements list (`crate::achievements`) is asked first, then Palmline Social's overlay
/// (`crate::social`): each one's key, and everything while it is open, are its.
pub(crate) fn on_hit(hit: Hit) {
    // A key to bind: asked by a Mod hotkeys tab of F1 (F2 binds none).
    if let Hit::Captured(c) = hit {
        captured(chord(c));
        return;
    }
    let f2_open = lock(&APP).as_ref().is_some_and(|a| a.open.is_some());
    if crate::achievements::on_hit(hit, f2_open) || crate::social::on_hit(hit, f2_open) {
        return;
    }
    let mut guard = lock(&APP);
    let Some(a) = guard.as_mut() else { return };
    match hit {
        Hit::Menu if a.open.is_some() => close(a),
        // The mod menu by Raxu answers F2 and the pad's chord itself.
        Hit::Menu if crate::raxu_menu::loaded() => {}
        // The trainer is off (F1 > Mods): F2 opens nothing.
        Hit::Menu if !TRAINER_ON.load(Ordering::Relaxed) => {}
        Hit::Menu => open(a),
        Hit::Actions(bits) => {
            for input in inputs(bits) {
                let Some(menu) = a.open.as_mut() else { return };
                let effects = menu.input(input);
                if !carry_out(menu, effects) {
                    close(a);
                    return;
                }
            }
            draw(a);
        }
        Hit::Mouse { at, client, what } => on_mouse(a, at, client, what),
        Hit::Slot(n) => {
            let i = usize::from(n.saturating_sub(1)).min(hotkeys::SLOTS - 1);
            let Some(bound) = lock(&HOTKEYS).clone() else { return };
            match &bound.actions[i] {
                Some(action) if !TRAINER_ON.load(Ordering::Relaxed) && action.strip_prefix(palmline_game::trainer::SLOT_PREFIX).is_some_and(|a| a.starts_with(':')) => {
                    tracing::info!("mod menu: slot {n} ({}): {action} does not run: the trainer is off (F1 > Mods)", bound.keys[i]);
                }
                Some(action) => match crate::modrun::queue_slot(action) {
                    Ok(()) => tracing::info!("mod menu: slot {n} ({}): {action} runs at the next in-game tick", bound.keys[i]),
                    Err(e) => tracing::warn!("mod menu: slot {n} ({}): {action} does not run: {e}", bound.keys[i]),
                },
                None => tracing::info!("mod menu: slot {n} ({}) is bound to no action", bound.keys[i]),
            }
        }
        // The achievements list's and Social's, which took them above.
        Hit::Captured(_) | Hit::List | Hit::Social | Hit::Char(_) => {}
    }
}

/// The key pressed to bind, for the Mod hotkeys tab of F1; then F1 shows it.
fn captured(c: Chord) {
    {
        let mut manage = lock(&MANAGE);
        let Some(menu) = manage.as_mut() else { return };
        let effects = menu.captured(c);
        carry_out(menu, effects);
    }
    look::pages_changed();
}

/// The management pages as F1 has them open: read afresh when F1 opens
/// (the mods folders scanned, `hotkeys.toml` read, what the host runs).
fn manage_menu() -> Menu {
    let (folders, home) = PLACES.get().map_or((&[][..], None), |p| (&p.folders[..], p.home.as_deref()));
    let scan = palmline_modhost::scan(folders);
    let (bound, problems) = read_hotkeys(home);
    *lock(&HOTKEYS) = Some(bound.clone());
    let mut menu = Menu::new(&scan, bound, problems, choices(&scan), taken());
    if let Some(status) = crate::modrun::status() {
        menu.set_running(status);
    }
    let mut settings = own_settings();
    settings.extend(radio_settings());
    settings.extend(crate::achievements::settings_items());
    settings.extend(crate::social::settings_items());
    settings.extend(crate::bbc_mods::settings_items());
    settings.extend(palmline_modhost::menu::setting_items(&scan, palmline_modhost::runtime::read_settings));
    menu.set_settings(settings);
    menu.set_builtins(builtins());
    menu
}

// ------------------------------------------------- Palmline's own features as mods

/// Whether the trainer answers F2 and its slots (`palmline:<action>`): on unless F1 > Mods
/// turned it off (`trainer = 0` in the settings menu's own file).
static TRAINER_ON: AtomicBool = AtomicBool::new(true);

/// The trainer's key in the settings menu's own file.
const TRAINER_KEY: &str = "trainer";

/// The mod menu by Raxu's key in the settings menu's own file (read by `palmline run`, which
/// sets `PALMLINE_RAXU_MENU` from it).
const RAXU_KEY: &str = "raxu_menu";

/// The GPS line's mode when it was last on (1 always, 2 at turns): what turning it on brings back.
static GPS_MODE: AtomicUsize = AtomicUsize::new(1);

/// The "mod" the car radio's settings are of on the Mod settings page.
const RADIO: &str = "radio";

fn t(key: &str) -> String {
    palmline_core::i18n::text(key).to_owned()
}

/// Why a feature's switch is fixed: `var` set outside the menu.
fn fixed_by(var: &str) -> Option<String> {
    palmline_hle::settings::fixed_by_env(var).then(|| palmline_core::i18n::format("look.start.fixed_by", &[&var]))
}

/// Palmline's own features that work like mods, as the Mods page lists them before the mods
/// found: each one's switch, and whether it takes effect at once.
fn builtins() -> Vec<Builtin> {
    let mut out = Vec::new();
    if let Some(r) = crate::radio::status() {
        let mut about = vec![t("modmenu.builtin.radio.about")];
        about.extend(radio_found(&r));
        let fixed = fixed_by(crate::radio::ON.0).or_else(|| r.root.is_none().then(|| r.why_not.clone().unwrap_or_default()));
        out.push(Builtin { id: RADIO.into(), name: t("modmenu.builtin.radio"), on: r.wanted.on, live: true, fixed, about });
    }
    out.extend(crate::achievements::builtin());
    out.extend(crate::social::builtin());
    if let Some(gps) = palmline_hle::settings::offered("gps_line") {
        if gps.chosen != 0 {
            GPS_MODE.store(gps.chosen, Ordering::Relaxed);
        }
        out.push(Builtin {
            id: "gps".into(),
            name: gps.label,
            on: gps.chosen != 0,
            live: true,
            fixed: fixed_by("PALMLINE_GPS_LINE"),
            about: vec![gps.about, t("modmenu.builtin.settings_there")],
        });
    }
    out.push(Builtin {
        id: TRAINER_KEY.into(),
        name: t("modmenu.builtin.trainer"),
        on: TRAINER_ON.load(Ordering::Relaxed),
        live: true,
        fixed: None,
        about: vec![t("modmenu.builtin.trainer.about")],
    });
    let raxu_fixed = fixed_by(crate::raxu_menu::VARIABLE);
    let raxu_on = match raxu_fixed {
        Some(_) => std::env::var(crate::raxu_menu::VARIABLE).is_ok_and(|v| v.trim() != "0"),
        None => palmline_hle::settings::kept(RAXU_KEY).as_deref() != Some("0"),
    };
    out.push(Builtin {
        id: RAXU_KEY.into(),
        name: t("look.start.raxu_menu.label"),
        on: raxu_on,
        live: false,
        fixed: raxu_fixed,
        about: vec![t("look.start.raxu_menu.about")],
    });
    out
}

/// What a feature's switch does, from the Mods page: at once, and kept for the next start. A
/// note when it cannot.
fn set_builtin(id: &str, on: bool) -> Option<String> {
    match id {
        RADIO => crate::radio::set_on(on),
        crate::achievements::ID => crate::achievements::set_on(on),
        crate::social::ID => crate::social::set_on(on),
        "gps" => {
            palmline_hle::settings::ask_choice("gps_line", if on { GPS_MODE.load(Ordering::Relaxed) } else { 0 });
            None
        }
        TRAINER_KEY => {
            TRAINER_ON.store(on, Ordering::Relaxed);
            palmline_hle::settings::ask_kept(TRAINER_KEY, (!on).then_some("0"));
            tracing::info!("mod menu: the trainer {} (F1 > Mods)", if on { "answers F2 again" } else { "is off: F2 and its slots do nothing" });
            None
        }
        RAXU_KEY => {
            palmline_hle::settings::ask_kept(RAXU_KEY, (!on).then_some("0"));
            tracing::info!("mod menu: the mod menu by Raxu {} at the next start (F1 > Mods)", if on { "on" } else { "off" });
            None
        }
        _ => None,
    }
}

/// The detail's line of where the radio's stations are and how many were found.
fn radio_found(r: &crate::radio::Status) -> Option<String> {
    let root = r.root.as_ref()?;
    Some(palmline_core::i18n::format("modmenu.radio.found", &[&r.stations, &root.display()]))
}

/// The volumes offered, 0 to 100 by 5.
fn volumes() -> Vec<u32> {
    (0..=20).map(|i| i * 5).collect()
}

/// How often the DJ may speak, as offered: never, then after 1 to 10 songs.
const DJ_MOST: u32 = 10;

fn dj_text(every: u32) -> String {
    match every {
        0 => t("modmenu.radio.never"),
        1 => t("modmenu.radio.every_song"),
        n => palmline_core::i18n::format("modmenu.radio.songs", &[&n]),
    }
}

/// Keys offered for the next station: ones the game's keyboard controls leave free (and the
/// one in use), by the names `controls.ini` gives them.
fn radio_keys(now: u8) -> Vec<u8> {
    const OFFERED: [u8; 16] = [0xBE, 0xBC, 0xBD, 0xBB, 0xBF, 0xDE, b'N', b'B', 0x2D, 0x24, 0x23, 0x21, 0x22, 0x6E, 0x6B, 0x6D];
    let game: Vec<u8> = palmline_hle::modules::gameinput::mouse::bound_keys().into_iter().flat_map(|(_, vks)| vks).collect();
    let mut keys: Vec<u8> = OFFERED.into_iter().filter(|vk| *vk == now || !game.contains(vk)).collect();
    if !keys.contains(&now) {
        keys.insert(0, now);
    }
    keys
}

/// The car radio's settings on the Mod settings page, under its own heading: where the
/// stations are and how many, the volume, how often the DJ speaks, the key for the next
/// station, and whether it plays over the game's radio. Each at once; a switch set by its
/// variable is shown, not changed.
fn radio_settings() -> Vec<SettingItem> {
    use palmline_modhost::menu::{own_choice, own_info};
    let Some(r) = crate::radio::status() else { return Vec::new() };
    let heading = t("modmenu.builtin.radio");
    let w = r.wanted;
    let folder = radio_found(&r).or_else(|| r.why_not.clone()).unwrap_or_default();
    let mut out = vec![own_info(RADIO, &heading, "radio_folder", t("modmenu.radio.folder"), t("modmenu.radio.folder.about"), folder)];
    let mut row = |which: (&str, &str), label: &str, choices: Vec<String>, chosen: usize, default: usize| {
        let (label, about) = (t(&format!("modmenu.radio.{label}")), t(&format!("modmenu.radio.{label}.about")));
        out.push(match fixed_by(which.0) {
            Some(why) => own_info(RADIO, &heading, which.1, label, why, choices.get(chosen).cloned().unwrap_or_default()),
            None => own_choice(RADIO, &heading, which.1, label, about, choices, chosen, default),
        });
    };
    let volumes = volumes();
    let at = |v: u32| volumes.iter().enumerate().min_by_key(|(_, x)| x.abs_diff(v)).map_or(0, |(i, _)| i);
    row(crate::radio::VOLUME, "volume", volumes.iter().map(|v| format!("{v}%")).collect(), at(w.volume), at(palmline_radio::VOLUME));
    let dj: Vec<String> = (0..=DJ_MOST).map(dj_text).collect();
    row(crate::radio::DJ_EVERY, "dj_every", dj, w.dj_every.min(DJ_MOST) as usize, palmline_radio::DJ_EVERY as usize);
    let keys = radio_keys(w.key);
    let default_key = keys.iter().position(|&k| k == crate::radio::DEFAULT_KEY).unwrap_or(0);
    let chosen_key = keys.iter().position(|&k| k == w.key).unwrap_or(0);
    let names = keys.iter().map(|&k| palmline_hle::modules::gameinput::key_name(k)).collect();
    row(crate::radio::KEY, "key", names, chosen_key, default_key);
    let plays = vec![t("modmenu.radio.game_radio.off"), t("modmenu.radio.game_radio.any")];
    row(crate::radio::GAME_RADIO, "game_radio", plays, usize::from(w.any), 0);
    out.extend(dj_settings(&heading, &w));
    out
}

/// The spoken DJ's choices of a station: off, on in the game's language, English, German.
fn dj_choice_texts() -> Vec<String> {
    vec![t("modmenu.radio.dj_voice.off"), t("modmenu.radio.dj_voice.auto"), "English".to_owned(), "Deutsch".to_owned()]
}

/// The kinds of line the preview row plays.
const PREVIEW_KINDS: [(palmline_radio::lines::Kind, &str); 3] = [
    (palmline_radio::lines::Kind::Intro, "modmenu.radio.preview.intro"),
    (palmline_radio::lines::Kind::Back, "modmenu.radio.preview.back"),
    (palmline_radio::lines::Kind::Ident, "modmenu.radio.preview.ident"),
];

/// The preview row's key (not kept: a change plays a line).
const PREVIEW_KEY: &str = "radio_dj_preview";

/// The spoken DJ's rows under the car radio's: how far its lines are (or why
/// it cannot speak), whether each station's DJ speaks, the voice of each
/// language, how far the songs go down under it, and a row that plays a line.
fn dj_settings(heading: &str, w: &crate::radio::Wanted) -> Vec<SettingItem> {
    use palmline_modhost::menu::{own_choice, own_info};
    use palmline_radio::speech::Choice;
    let Some(d) = crate::radio::dj_status() else { return Vec::new() };
    let duck_db = w.duck_db;
    let mut out = Vec::new();
    let any_on = d.stations.iter().any(|(_, c)| *c != Choice::Off);
    let state = if !d.piper_found {
        palmline_core::i18n::format("modmenu.radio.speech.no_piper", &[&d.piper.display()])
    } else if !any_on {
        t("modmenu.radio.speech.off_all")
    } else {
        let p = d.progress.clone().unwrap_or_default();
        let ready = palmline_core::i18n::format("modmenu.radio.speech.ready", &[&p.ready, &p.wanted.max(p.ready)]);
        match p.problem {
            Some(why) => format!("{ready}; {why}"),
            None => ready,
        }
    };
    let about = palmline_core::i18n::format("modmenu.radio.speech.about", &[&d.piper.display(), &d.voices_dir.display()]);
    out.push(own_info(RADIO, heading, "radio_speech", t("modmenu.radio.speech"), about, state));
    let choices = dj_choice_texts();
    for (name, choice) in &d.stations {
        let label = palmline_core::i18n::format("modmenu.radio.dj_voice", &[&clip_name(name)]);
        let at = Choice::ALL.iter().position(|c| c == choice).unwrap_or(0);
        let key = crate::radio::dj_key(name);
        out.push(match fixed_by(crate::radio::DJ_VOICE.0).filter(|_| d.fixed_all) {
            Some(why) => own_info(RADIO, heading, &key, label, why, choices[at].clone()),
            None => own_choice(RADIO, heading, &key, label, t("modmenu.radio.dj_voice.about"), choices.clone(), at, 0),
        });
    }
    for (i, (which, label)) in [(crate::radio::VOICE_EN, "modmenu.radio.voice_en"), (crate::radio::VOICE_DE, "modmenu.radio.voice_de")]
        .into_iter()
        .enumerate()
    {
        let (names, chosen) = &d.voices[i];
        let row = if names.is_empty() {
            let none = palmline_core::i18n::format("modmenu.radio.voice.none", &[&d.voices_dir.display()]);
            own_info(RADIO, heading, which.1, t(label), t("modmenu.radio.voice.about"), none)
        } else if let Some(why) = fixed_by(which.0) {
            own_info(RADIO, heading, which.1, t(label), why, chosen.clone().unwrap_or_default())
        } else {
            let at = chosen.as_ref().and_then(|c| names.iter().position(|n| n == c)).unwrap_or(0);
            own_choice(RADIO, heading, which.1, t(label), t("modmenu.radio.voice.about"), names.clone(), at, 0)
        };
        out.push(row);
    }
    let ducks: Vec<u32> = (palmline_radio::DUCK_LEAST..=palmline_radio::DUCK_MOST).collect();
    let duck_texts: Vec<String> = ducks.iter().map(|d| duck_text(*d)).collect();
    let at = |v: u32| ducks.iter().position(|&x| x == v).unwrap_or(0);
    let (label, about) = (t("modmenu.radio.duck"), t("modmenu.radio.duck.about"));
    out.push(match fixed_by(crate::radio::DUCK.0) {
        Some(why) => own_info(RADIO, heading, crate::radio::DUCK.1, label, why, duck_text(duck_db)),
        None => own_choice(RADIO, heading, crate::radio::DUCK.1, label, about, duck_texts, at(duck_db), at(palmline_radio::DUCK_DB)),
    });
    let fx_texts = dj_fx_texts();
    let (label, about) = (t("modmenu.radio.dj_fx"), t("modmenu.radio.dj_fx.about"));
    let chosen = usize::from(w.dj_fx);
    out.push(match fixed_by(crate::radio::DJ_FX.0) {
        Some(why) => own_info(RADIO, heading, crate::radio::DJ_FX.1, label, why, fx_texts[chosen].clone()),
        None => own_choice(RADIO, heading, crate::radio::DJ_FX.1, label, about, fx_texts, chosen, 1),
    });
    if any_on {
        let kinds: Vec<String> = PREVIEW_KINDS.iter().map(|(_, k)| t(k)).collect();
        let (label, about) = (t("modmenu.radio.preview"), t("modmenu.radio.preview.about"));
        out.push(own_choice(RADIO, heading, PREVIEW_KEY, label, about, kinds, 0, 0));
    }
    out
}

/// The broadcast sound's choices: off, on.
fn dj_fx_texts() -> Vec<String> {
    vec![t("modmenu.radio.dj_fx.off"), t("modmenu.radio.dj_fx.on")]
}

fn duck_text(db: u32) -> String {
    palmline_core::i18n::format("modmenu.radio.duck.value", &[&db])
}

/// A station's name cut for a row's label.
fn clip_name(name: &str) -> String {
    const MOST: usize = 28;
    if name.chars().count() <= MOST {
        return name.to_owned();
    }
    let mut s: String = name.chars().take(MOST - 3).collect();
    s.push_str("...");
    s
}

/// A car radio setting changed on the Mod settings page to the choice `text`; the note to show, if any.
fn set_radio(key: &str, text: &str) -> Option<String> {
    use palmline_radio::lines::Lang;
    use palmline_radio::speech::Choice;
    if key == PREVIEW_KEY {
        let kind = PREVIEW_KINDS.iter().find(|(_, k)| t(k) == text).map(|(kind, _)| *kind)?;
        return Some(crate::radio::preview(kind));
    }
    if key.starts_with(crate::radio::DJ_STATION) {
        let d = crate::radio::dj_status()?;
        let (name, _) = d.stations.iter().find(|(n, _)| crate::radio::dj_key(n) == key)?;
        let at = dj_choice_texts().iter().position(|c| c == text)?;
        crate::radio::set_dj_voice(name, Choice::ALL[at]);
        return None;
    }
    match key {
        k if k == crate::radio::VOICE_EN.1 => crate::radio::set_voice(Lang::En, text),
        k if k == crate::radio::VOICE_DE.1 => crate::radio::set_voice(Lang::De, text),
        k if k == crate::radio::DUCK.1 => {
            if let Some(db) = (palmline_radio::DUCK_LEAST..=palmline_radio::DUCK_MOST).find(|&d| duck_text(d) == text) {
                crate::radio::set_duck(db);
            }
        }
        k if k == crate::radio::DJ_FX.1 => {
            if let Some(at) = dj_fx_texts().iter().position(|c| c == text) {
                crate::radio::set_dj_fx(at == 1);
            }
        }
        _ => set_radio_basic(key, text),
    }
    None
}

/// A car radio setting of the first rows changed to the choice `text`.
fn set_radio_basic(key: &str, text: &str) {
    match key {
        k if k == crate::radio::VOLUME.1 => {
            if let Ok(v) = text.trim_end_matches('%').parse() {
                crate::radio::set_volume(v);
            }
        }
        k if k == crate::radio::DJ_EVERY.1 => {
            if let Some(every) = (0..=DJ_MOST).find(|&n| dj_text(n) == text) {
                crate::radio::set_dj_every(every);
            }
        }
        k if k == crate::radio::KEY.1 => {
            if let Some(vk) = palmline_hle::modules::gameinput::key_by_name(text) {
                crate::radio::set_key(vk);
            }
        }
        k if k == crate::radio::GAME_RADIO.1 => crate::radio::set_any(text == t("modmenu.radio.game_radio.any")),
        _ => {}
    }
}

/// The "mod" Palmline's own settings on the Mod settings page are of.
const OWN: &str = "palmline";

/// Palmline's own settings on the Mod settings page: the GPS line's
/// (`palmline_hle::settings::ON_MOD_PAGE`), first, under the heading "Palmline".
fn own_settings() -> Vec<palmline_modhost::menu::SettingItem> {
    palmline_hle::settings::ON_MOD_PAGE
        .iter()
        .filter_map(|key| palmline_hle::settings::offered(key))
        .map(|o| palmline_modhost::menu::own_choice(OWN, "Palmline", o.key, o.label, o.about, o.choices, o.chosen, o.default))
        .collect()
}

/// The management pages on page `page` (opened when F1 did not say so first), for `f`.
fn on_page<R>(page: usize, f: impl FnOnce(&mut Menu) -> R) -> R {
    let mut manage = lock(&MANAGE);
    let menu = manage.get_or_insert_with(manage_menu);
    if menu.page_index() != page {
        menu.show_page(page);
    }
    f(menu)
}

/// The management pages (Mods, Mod hotkeys, Mod settings) as tabs of the
/// settings menu (F1).
struct ManagePages;

impl look::Pages for ManagePages {
    fn names(&self) -> Vec<String> {
        palmline_modhost::menu::management_names()
    }

    fn opened(&self) {
        *lock(&MANAGE) = Some(manage_menu());
    }

    fn closed(&self) {
        if lock(&MANAGE).take().is_some_and(|m| m.capturing()) {
            modkeys::stop_capture();
        }
    }

    fn sheet(&self, page: usize) -> look::Sheet {
        on_page(page, |menu| sheet(menu.view()))
    }

    fn pick(&self, page: usize, row: usize) {
        on_page(page, |menu| menu.pick(row));
    }

    fn press(&self, page: usize, action: u32) {
        on_page(page, |menu| {
            for input in inputs(action) {
                // Esc and the tabs are F1's: a Close asked here is not carried out.
                let effects = menu.input(input);
                carry_out(menu, effects);
            }
        });
    }

    fn capturing(&self) -> bool {
        lock(&MANAGE).as_ref().is_some_and(Menu::capturing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use palmline_hle::settings::Pages as _;
    use palmline_modhost::menu::Page;

    #[test]
    fn the_switch_and_the_bits() {
        assert!(asked(None), "on, with or without mods");
        assert!(!asked(Some("0")) && !asked(Some(" Off ")), "unless turned off");
        assert!(asked(Some("1")));
        assert!(asked(Some("junk")));
        assert_eq!(inputs(look::DOWN | look::CONFIRM), [Input::Down, Input::Confirm]);
        assert_eq!(inputs(look::BACK | look::UP), [Input::Up, Input::Back]);
        assert!(inputs(0).is_empty());
    }

    /// The radio's choices map back to the values they show: every volume, every DJ count, every
    /// key offered by its name; the key in use is offered even when the game's controls have it.
    #[test]
    fn the_radio_choices_map_back_to_their_values() {
        for v in volumes() {
            assert_eq!(format!("{v}%").trim_end_matches('%').parse::<u32>().ok(), Some(v));
        }
        assert_eq!(volumes().first(), Some(&0));
        assert_eq!(volumes().last(), Some(&100));
        assert!(volumes().contains(&palmline_radio::VOLUME));
        let texts: Vec<String> = (0..=DJ_MOST).map(dj_text).collect();
        for (n, text) in texts.iter().enumerate() {
            assert_eq!(texts.iter().position(|x| x == text), Some(n), "{text} twice");
        }
        for vk in radio_keys(crate::radio::DEFAULT_KEY).into_iter().chain([b'W', 0x70]) {
            let name = palmline_hle::modules::gameinput::key_name(vk);
            assert_eq!(palmline_hle::modules::gameinput::key_by_name(&name), Some(vk), "{name}");
        }
        assert!(radio_keys(b'W').contains(&b'W'), "the key in use");
        assert!(radio_keys(crate::radio::DEFAULT_KEY).contains(&crate::radio::DEFAULT_KEY));
    }

    #[test]
    fn chords_cross_between_the_two_crates_unchanged() {
        let c = Chord { vk: b'K', alt: false, ctrl: true, shift: true };
        assert_eq!(chord(key_chord(c)), c);
        let slots = slot_keys(&Hotkeys::default());
        assert_eq!(slots, modkeys::DEFAULT_SLOTS);
    }

    #[test]
    fn without_a_mods_folder_the_menu_opens_empty_and_makes_no_folder() {
        let home = std::env::temp_dir().join(format!("palmline-no-mods-{}", std::process::id())).join("mods");
        let folders = vec![palmline_modhost::Folder { path: home.clone(), role: palmline_modhost::Role::Package }];
        let scan = palmline_modhost::scan(&folders);
        let (hotkeys, problems) = read_hotkeys(Some(&home));
        assert_eq!((hotkeys, problems.len()), (Hotkeys::default(), 0));
        assert_eq!(read_hotkeys(None).0, Hotkeys::default());
        let view = Menu::new(&scan, Hotkeys::default(), Vec::new(), choices(&scan), Vec::new()).view();
        assert_eq!(view.detail_title, "No mods");
        assert!(!home.exists() && !home.parent().unwrap().exists(), "reading and scanning make nothing");
    }

    /// The F2 menu is always the small panel: on every page with the trainer's play pages, and
    /// on its one page without them. Its keys are the compact panel's, in the player's language.
    #[test]
    fn f2_is_never_full_size() {
        assert_eq!(F2_SIZE, SheetSize::Compact);
        let mut menu = f2_menu(crate::trainer::play_pages());
        assert_eq!(menu.page(), Page::Vehicles, "it opens on the first play page");
        let count = menu.view().pages.len();
        assert_eq!(count, 4, "the play pages and nothing else");
        for page in 0..count {
            menu.show_page(page);
            let v = menu.view();
            assert!(v.compact, "{:?} is shown small", menu.page());
            assert_eq!(sheet(v.clone()).hints, look::compact_hints(v.action_word.as_deref()), "the player's language");
        }
        assert!(f2_menu(("Trainer".into(), "F2".into(), Vec::new())).view().compact, "without play pages too");
        let compact = View { compact: true, hints: String::new(), ..View::default() };
        assert_eq!(sheet(compact).hints, look::compact_hints(None));
        let spawn = View { compact: true, action_word: Some("Spawnen".into()), ..View::default() };
        assert_eq!(sheet(spawn).hints, look::compact_hints(Some("Spawnen")), "the page's own word for Enter");
    }

    /// Without play pages F2 is the small panel with one line that says the mods are managed in
    /// F1 > Mods, its only key Esc; nothing but Esc does anything, Esc closes it.
    #[test]
    fn f2_without_play_pages_points_to_f1() {
        let mut menu = f2_menu(("Trainer".into(), "F2 or Esc closes".into(), Vec::new()));
        let v = menu.view();
        assert!(v.compact);
        assert!(v.rows.is_empty());
        let shown = sheet(v);
        assert_eq!(shown.detail.len(), 1, "one line");
        assert!(shown.detail[0].contains("F1 > Mods"), "{:?}", shown.detail);
        assert_eq!(shown.hints, "Esc: Close");
        assert_eq!(hint_input(&shown.hints, 0), Some(Input::Back));
        for input in [Input::Down, Input::Confirm, Input::Right, Input::NextPage] {
            assert!(menu.input(input).is_empty(), "{input:?}");
        }
        let effects = menu.input(Input::Back);
        assert!(!carry_out(&mut menu, effects), "Esc closes it");
    }

    /// F1 lists the management pages as its Mods tabs, and the keys and picks it hands them
    /// reach the pages: a row picked, a page's own content, Esc not taken as closing there.
    #[test]
    fn f1_lists_the_mods_pages_and_routes_input_to_them() {
        let pages = ManagePages;
        assert_eq!(pages.names(), ["Mods", "Mod hotkeys", "Mod settings"]);
        // Without `start` no mods folder is known: the Mods page is empty and says where mods go.
        pages.opened();
        let mods = pages.sheet(0);
        assert_eq!(mods.page, 0);
        assert!(mods.detail.iter().any(|d| d.contains("Palmline\\mods")), "where mods go: {:?}", mods.detail);
        let slots = pages.sheet(1);
        assert_eq!(slots.page, 1);
        assert_eq!(slots.rows.len(), hotkeys::SLOTS, "the nine slots");
        assert_eq!(slots.picked, 0);
        pages.press(1, look::DOWN);
        pages.press(1, look::DOWN);
        assert_eq!(pages.sheet(1).picked, 2, "the arrows move the pick on the page");
        pages.pick(1, 6);
        assert_eq!(pages.sheet(1).picked, 6, "the mouse picks a row");
        pages.press(1, look::BACK);
        assert_eq!(pages.sheet(1).picked, 6, "Esc is F1's: the pages stay as they were");
        // Palmline's own features first: the radio only once it started, the GPS line's only
        // with the settings loaded; the trainer and the mod menu by Raxu always.
        let labels: Vec<&str> = mods.rows.iter().map(|r| r.label.as_str()).collect();
        assert!(labels.ends_with(&["Trainer (F2)", "Mod menu by Raxu (F2)"]), "{labels:?}");
        let settings = pages.sheet(2);
        assert_eq!(settings.page, 2);
        // No mod declares a setting: Palmline's own (the GPS line's) are there alone.
        assert_eq!(settings.rows.len(), palmline_hle::settings::ON_MOD_PAGE.len(), "{:?}", settings.rows);
        assert!(settings.headings.iter().any(|h| h.1 == "Palmline"), "{:?}", settings.headings);
        // A change of one is handed to the settings menu (made when its call returns).
        pages.press(2, look::RIGHT);
        assert_eq!(pages.sheet(2).rows.len(), palmline_hle::settings::ON_MOD_PAGE.len());
        assert!(!pages.capturing());
        pages.closed();
        assert!(lock(&MANAGE).is_none(), "closed with F1");
    }

    /// The mouse over the sheet: a row picked, then Enter on a second
    /// click; the arrows; a tab; a key at the foot; beside the sheet and the
    /// right button as Esc; the wheel.
    #[test]
    fn the_mouse_does_what_it_is_over() {
        let hints = "Up/Down: pick   Enter or Left/Right: on/off   Q/E: page   Esc: close";
        let down = |hit| pointer(hit, MenuMouse::LeftDown, 1, hints);
        assert_eq!(down(SheetHit::Row(3)), Pointer::Pick(3));
        assert_eq!(down(SheetHit::Row(1)), Pointer::Press(None, Input::Confirm));
        assert_eq!(down(SheetHit::Prev(2)), Pointer::Press(Some(2), Input::Left));
        assert_eq!(down(SheetHit::Next(0)), Pointer::Press(Some(0), Input::Right));
        assert_eq!(down(SheetHit::Page(2)), Pointer::Page(2));
        assert_eq!(down(SheetHit::Hint(0)), Pointer::Press(None, Input::Down));
        assert_eq!(down(SheetHit::Hint(1)), Pointer::Press(None, Input::Confirm));
        assert_eq!(down(SheetHit::Hint(2)), Pointer::Press(None, Input::NextPage));
        assert_eq!(down(SheetHit::Hint(3)), Pointer::Press(None, Input::Back));
        assert_eq!(down(SheetHit::Hint(4)), Pointer::Nothing, "no such key");
        assert_eq!(down(SheetHit::Outside), Pointer::Press(None, Input::Back), "the game around the panel");
        assert_eq!(down(SheetHit::Panel), Pointer::Nothing);
        assert_eq!(pointer(SheetHit::Row(3), MenuMouse::Move, 1, hints), Pointer::Nothing);
        assert_eq!(pointer(SheetHit::Row(3), MenuMouse::LeftUp, 1, hints), Pointer::Nothing);
        assert_eq!(pointer(SheetHit::Panel, MenuMouse::RightDown, 1, hints), Pointer::Press(None, Input::Back));
        assert_eq!(pointer(SheetHit::Panel, MenuMouse::Wheel(120), 1, hints), Pointer::Press(None, Input::Up));
        assert_eq!(pointer(SheetHit::Panel, MenuMouse::Wheel(-120), 1, hints), Pointer::Press(None, Input::Down));
        // The compact panel's keys, whatever the language says.
        let compact = look::compact_hints(Some("Spawnen"));
        assert_eq!(hint_input(&compact, 0), Some(Input::Confirm));
        assert_eq!(hint_input(&compact, 1), Some(Input::NextPage));
        assert_eq!(hint_input(&compact, 2), Some(Input::Back));
    }
}
