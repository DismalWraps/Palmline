// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod menus' model: their pages, the cursor, what a key does, and the
//! picture's content as plain data ([`View`]). Drawing it (in the settings
//! menu's look) and reading the keys are the runtime's; what a change
//! writes is said as an [`Effect`] for the caller to carry out, so the
//! model itself touches no file and is tested alone.
//!
//! The model serves two menus. [`Menu::new`] is the management pages
//! (Mods, Hotkeys, Settings): the runtime shows them as tabs of the
//! settings menu (F1), full size. [`Menu::play`] is the F2 menu: only the
//! play pages, each the small panel; with no play page it is one small page
//! that says where the management pages are ([`Page::ManagedInF1`]).
//!
//! - **Mods**: Palmline's own features that work like mods first
//!   ([`Builtin`]: the car radio, the GPS route, the trainer, the mod menu by
//!   Raxu; the caller says what each is and carries out its switch,
//!   [`Effect::SetBuiltin`], at once or for the next start), then every mod
//!   found (`crate::scan`), with what becomes of it at the next start. Enter
//!   or the arrows turn a mod on or off (moving it out of or into
//!   `mods\.disabled\`, at the next start); on a quarantined mod Enter lets
//!   it load again.
//! - **Hotkeys**: the nine slots. The arrows pick the action a slot runs
//!   (none, or any action of the mods that load), Enter binds a new key
//!   (the next key pressed), Space or X puts the slot's key back to
//!   Alt+Num<n>. A key bound twice is marked and said.
//! - **Settings**: the settings the mods that load declare (`[settings]` in
//!   their manifests), by mod. Left/Right changes a value (a switch, the
//!   next choice, a number by a step within its range), Space puts the
//!   default back; text is shown, not edited here. A change is written at
//!   once (`settings.toml`; a running mod reads it from then on). The caller
//!   adds settings of Palmline's own features ([`own_choice`], [`own_info`]:
//!   a line that only shows, such as the radio's folder) and those of the
//!   mods of the BBC mod ABI ([`crate::bbc`]: kept in the mods' own files);
//!   a setting says when a change takes effect where that is not at once
//!   from the file ([`Applies`]), and one taken at the next start is marked
//!   once changed.
//! - **Play pages** (Palmline's trainer: vehicles, the player, clothing,
//!   the character), the F2 menu's ([`Menu::play`]): the small panel at the
//!   top left. Their rows and words are the caller's, in the player's
//!   language ([`PlayPage`]); Enter on a row that runs asks the caller to
//!   run its action ([`Effect::Play`]), on a greyed row it says why it is
//!   greyed.

use std::path::{Path, PathBuf};

use palmline_core::i18n::{format as tf, text as t};
use toml::Value;

use crate::hotkeys::{self, Chord, Hotkeys, SLOTS, Taken};
use crate::manifest::SettingDef;
use crate::runtime::{ModStatus, setting_text};
use crate::{Kind, Scan, State};

/// What the player pressed in the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Input {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    PrevPage,
    NextPage,
    /// Back to the default (Space, X on a pad).
    Reset,
}

/// What the caller is to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Close the menu.
    Close,
    /// Move the mod (its folder or file) into `.disabled\` (`true`) or out of it.
    SetDisabled { path: std::path::PathBuf, folder: std::path::PathBuf, disabled: bool },
    /// Remove the mod's entry from its folder's `quarantine.toml`.
    LetLoad { id: String, folder: std::path::PathBuf },
    /// Report the next key pressed with [`Menu::captured`].
    CaptureKey,
    /// Write `hotkeys.toml` (and give the input its new keys).
    SaveHotkeys,
    /// Set a mod's setting: through the running host when the mod runs,
    /// else in `settings.toml` in its folder `dir`.
    SetSetting { mod_id: String, dir: PathBuf, key: String, value: Value },
    /// Run a play page's action (its [`PlayRow::action`]) at the game's next tick.
    Play { action: String },
    /// Turn Palmline's own feature `id` ([`Builtin::id`]) on or off.
    SetBuiltin { id: String, on: bool },
}

/// A page of the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Mods = 0,
    Hotkeys = 1,
    Settings = 2,
    Vehicles = 3,
    Player = 4,
    Clothing = 5,
    Character = 6,
    /// The F2 menu without play pages: one line that says the management pages are in the
    /// settings menu (F1 > Mods).
    ManagedInF1 = 7,
}

/// How many pages there are, for the cursor kept per page.
const PAGE_COUNT: usize = 8;

impl Page {
    /// Whether the page is shown as the small panel at the top left with the game seen around
    /// it ([`View::compact`]), as the F2 menu's pages are (vehicles, the player, clothes, the
    /// character, and the line that points to F1); the management pages (Mods, Hotkeys,
    /// Settings) are tabs of the settings menu and fill the screen as it does.
    pub fn compact(self) -> bool {
        match self {
            Page::Mods | Page::Hotkeys | Page::Settings => false,
            Page::Vehicles | Page::Player | Page::Clothing | Page::Character | Page::ManagedInF1 => true,
        }
    }

    /// Whether the page is one of the trainer's play pages.
    fn plays(self) -> bool {
        matches!(self, Page::Vehicles | Page::Player | Page::Clothing | Page::Character)
    }
}

/// The management pages, in their order.
const MANAGEMENT: [Page; 3] = [Page::Mods, Page::Hotkeys, Page::Settings];

/// A management page's name, in the player's language.
fn management_name(page: Page) -> Option<&'static str> {
    Some(t(match page {
        Page::Mods => "modmenu.page.mods",
        Page::Hotkeys => "modmenu.page.hotkeys",
        Page::Settings => "modmenu.page.settings",
        _ => return None,
    }))
}

/// The management pages' names, in their order and the player's language: the settings menu's
/// tabs for them.
pub fn management_names() -> Vec<String> {
    MANAGEMENT.iter().filter_map(|&p| management_name(p)).map(str::to_owned).collect()
}

/// A row of a play page, its words in the player's language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayRow {
    pub label: String,
    pub value: String,
    /// What Enter runs ([`Effect::Play`]); `None`: the row is greyed.
    pub action: Option<String>,
    /// Said under the list on Enter: that the action runs, or why the row is greyed.
    pub note: String,
    /// The detail's lines while the row is picked.
    pub detail: Vec<String>,
}

/// A play page, its words in the player's language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayPage {
    /// Its tab.
    pub name: String,
    /// What Enter does on it, in the compact panel's keys.
    pub action_word: String,
    /// Section headings, each before the row of that index.
    pub headings: Vec<(usize, String)>,
    pub rows: Vec<PlayRow>,
    /// The line at the foot.
    pub legend: String,
}

/// A setting of a mod that loads, as the Settings page shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingItem {
    pub mod_id: String,
    pub mod_name: String,
    /// The mod's folder, where its `settings.toml` is.
    pub dir: PathBuf,
    pub def: SettingDef,
    /// The value in its `settings.toml`; `None`: the default.
    pub value: Option<Value>,
    /// When a change takes effect, if the page is to say so.
    pub applies: Applies,
    /// The value as read when the page was made: a row of [`Applies::NextStart`] whose value
    /// differs from it is marked.
    pub read: Option<Value>,
}

/// When a change of a setting takes effect, as the page says it (in the detail; a row that takes
/// it at the next start is marked once changed, as on the Mods page).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Applies {
    /// Nothing said: the SDK mods' settings (a running mod reads a change from then on, as the
    /// page's legend says) and Palmline's own.
    #[default]
    Unsaid,
    /// At once.
    AtOnce,
    /// At the next start.
    NextStart,
}

impl SettingItem {
    /// The value in force: the file's, else the default.
    fn current(&self) -> Option<&Value> {
        self.value.as_ref().or(self.def.default.as_ref())
    }

    /// Changed here, and taken at the next start: marked.
    fn pending(&self) -> bool {
        self.applies == Applies::NextStart && self.current() != self.read.as_ref().or(self.def.default.as_ref())
    }
}

/// The settings of the SDK mods that load, in load order, each with the
/// value `read` (a mod folder's `settings.toml`) gives.
/// A setting of Palmline's own on the page, shown as a mod's `choice`
/// setting: under the heading `heading`, as the "mod" `id` with no folder,
/// its value `choices[chosen]`; a change comes back as an
/// [`Effect::SetSetting`] with `id`, its value one of `choices`.
#[allow(clippy::too_many_arguments)]
pub fn own_choice(
    id: &str,
    heading: &str,
    key: &str,
    label: String,
    about: String,
    choices: Vec<String>,
    chosen: usize,
    default: usize,
) -> SettingItem {
    let at = |i: usize| choices.get(i).or(choices.first()).cloned().map(Value::String);
    SettingItem {
        mod_id: id.into(),
        mod_name: heading.into(),
        dir: PathBuf::new(),
        value: at(chosen),
        read: at(chosen),
        applies: Applies::Unsaid,
        def: SettingDef { key: key.into(), kind: "choice".into(), default: at(default), label, choices, about, min: None, max: None },
    }
}

/// A line of Palmline's own on the Settings page that only shows `text` (greyed; the arrows
/// change nothing), under the heading `heading` as the "mod" `id`, with `about` in the detail.
pub fn own_info(id: &str, heading: &str, key: &str, label: String, about: String, text: String) -> SettingItem {
    SettingItem {
        mod_id: id.into(),
        mod_name: heading.into(),
        dir: PathBuf::new(),
        read: Some(Value::String(text.clone())),
        value: Some(Value::String(text)),
        applies: Applies::Unsaid,
        def: SettingDef { key: key.into(), kind: INFO.into(), default: None, label, choices: Vec::new(), about, min: None, max: None },
    }
}

/// The kind of [`own_info`]'s lines.
const INFO: &str = "info";

pub fn setting_items(scan: &Scan, read: impl Fn(&Path) -> toml::Table) -> Vec<SettingItem> {
    scan.mods
        .iter()
        .filter(|m| m.kind == Kind::Native && m.state.loads())
        .filter_map(|m| m.manifest.as_ref().filter(|x| !x.settings.is_empty()).map(|x| (m, x)))
        .flat_map(|(m, x)| {
            let file = read(&m.path);
            x.settings.iter().map(move |def| SettingItem {
                mod_id: m.id.clone(),
                mod_name: if x.name.is_empty() { m.id.clone() } else { x.name.clone() },
                dir: m.path.clone(),
                def: def.clone(),
                value: file.get(&def.key).cloned(),
                applies: Applies::Unsaid,
                read: file.get(&def.key).cloned(),
            })
        })
        .collect()
}

/// The value a setting takes on Left (`up` false) or Right, from `now`;
/// `None` for text, or a choice without choices.
fn stepped(def: &SettingDef, now: Option<&Value>, up: bool) -> Option<Value> {
    let clamp = |v: f64| {
        let v = def.min.map_or(v, |min| v.max(min));
        def.max.map_or(v, |max| v.min(max))
    };
    match def.kind.as_str() {
        "bool" => Some(Value::Boolean(!now.and_then(Value::as_bool).unwrap_or(false))),
        "choice" => {
            let n = def.choices.len();
            if n == 0 {
                return None;
            }
            let at = now.and_then(Value::as_str).and_then(|c| def.choices.iter().position(|x| x == c));
            let next = match (at, up) {
                (Some(i), true) => (i + 1) % n,
                (Some(i), false) => (i + n - 1) % n,
                (None, _) => 0,
            };
            Some(Value::String(def.choices[next].clone()))
        }
        "int" => {
            let i = now.and_then(|v| v.as_integer().or_else(|| v.as_float().map(|f| f as i64))).unwrap_or(0);
            let next = if up { i.saturating_add(1) } else { i.saturating_sub(1) };
            Some(Value::Integer(clamp(next as f64) as i64))
        }
        "float" => {
            let f = now.and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64))).unwrap_or(0.0);
            let step = match (def.min, def.max) {
                (Some(min), Some(max)) if max > min => (max - min) / 20.0,
                _ => 0.1,
            };
            let next = clamp(if up { f + step } else { f - step });
            Some(Value::Float((next * 1e6).round() / 1e6))
        }
        _ => None,
    }
}

/// The words the pages' keys share with the settings menu's (F1), so both say them alike.
const PICK: &str = "look.foot.select";
const PAGE: &str = "look.compact.page";
const CLOSE: &str = "look.button.close";
const DEFAULT: &str = "look.foot.reset_default";

/// A line of hints: each key (its name as the keyboard has it; the look shows the pad's button
/// in its place when the pad was used last) and what it does in the player's language, "key:
/// word", three spaces apart.
fn hints(keys: &[(&str, &str)]) -> String {
    keys.iter().map(|(key, word)| format!("{key}: {}", t(word))).collect::<Vec<_>>().join("   ")
}

/// A setting's value as the page shows it.
fn shown(v: Option<&Value>) -> String {
    v.and_then(setting_text).unwrap_or_else(|| t("modmenu.setting.none").to_owned())
}

/// An action a slot can run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// `<mod id>:<action id>`.
    pub key: String,
    pub label: String,
}

/// A row as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowView {
    pub label: String,
    pub value: String,
    /// Greyed: nothing to change here.
    pub dim: bool,
    /// Changed, taken at the next start: marked.
    pub pending: bool,
    /// Something is wrong with it (a key bound twice, a mod that does not load).
    pub warn: bool,
    /// Its value's place among the values and how many there are.
    pub place: Option<(usize, usize)>,
}

/// The whole picture's content.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub title: String,
    pub closes: String,
    pub pages: Vec<String>,
    pub page: usize,
    /// Headings (`None` label rows would be odd): each line a heading or a row.
    pub headings: Vec<(usize, String)>,
    pub rows: Vec<RowView>,
    pub picked: usize,
    pub detail_title: String,
    pub detail: Vec<String>,
    pub hints: String,
    pub note: Option<String>,
    pub legend: String,
    /// Shown as the small panel at the top left ([`Page::compact`]), else the whole picture.
    pub compact: bool,
    /// On a play page: what Enter does there, for the compact panel's keys.
    pub action_word: Option<String>,
}

/// A mod as the Mods page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ModRow {
    id: String,
    name: String,
    version: String,
    kind: Kind,
    state: State,
    /// It was turned on or off in this menu: taken at the next start.
    pending: bool,
    path: std::path::PathBuf,
    folder: std::path::PathBuf,
    about: Vec<String>,
}

/// One of Palmline's own features that works like a mod (the car radio, the GPS route, the
/// trainer, the mod menu by Raxu), as the Mods page lists it before the mods found. Its words are
/// the caller's, in the player's language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Builtin {
    /// What [`Effect::SetBuiltin`] names it by.
    pub id: String,
    pub name: String,
    pub on: bool,
    /// A change takes effect at once; else at the next start (and the row is marked).
    pub live: bool,
    /// Why it cannot be switched here (a variable set outside the menu, a build without it);
    /// none when it can.
    pub fixed: Option<String>,
    /// The detail's lines.
    pub about: Vec<String>,
}

/// The menu's state.
#[derive(Clone, Debug)]
pub struct Menu {
    /// The pages shown, in their order: the management pages ([`Menu::new`]), or the play pages
    /// ([`Menu::play`]).
    pages: Vec<Page>,
    /// The page shown, by its index in `pages`.
    page: usize,
    /// The row picked, per page (by `Page as usize`).
    cursor: [usize; PAGE_COUNT],
    /// The play pages and the panel's title and closing words.
    play: Vec<(Page, PlayPage)>,
    play_title: String,
    play_closes: String,
    /// Palmline's own features on the Mods page, before `mods`, and whether each was switched
    /// here for the next start.
    builtins: Vec<(Builtin, bool)>,
    mods: Vec<ModRow>,
    pub hotkeys: Hotkeys,
    choices: Vec<Choice>,
    taken: Vec<Taken>,
    /// Waiting for a key for this slot.
    capturing: Option<usize>,
    note: Option<String>,
    /// Problems reading `hotkeys.toml`, said on the Hotkeys page.
    hotkey_problems: Vec<String>,
    /// The SDK mods the running host started, and whether each runs.
    running: Vec<ModStatus>,
    /// The Settings page's rows.
    settings: Vec<SettingItem>,
}

/// What the Mods page says of a mod: its word, whether it is marked, and
/// a line for the detail (what the running host says of it).
fn mod_word(m: &ModRow, run: Option<&ModStatus>) -> (&'static str, bool, Option<String>) {
    match run {
        Some(r) => match &r.off {
            None => (t("modmenu.word.running"), false, Some(t("modmenu.detail.running").into())),
            Some(why) if m.state == State::Quarantined => {
                (t("modmenu.word.quarantined"), true, Some(tf("modmenu.detail.stopped", &[why])))
            }
            Some(why) => (t("modmenu.word.failed"), true, Some(tf("modmenu.detail.stopped", &[why]))),
        },
        None => (state_word(m), !m.state.loads() && m.state != State::Disabled, None),
    }
}

fn state_word(m: &ModRow) -> &'static str {
    t(match m.state {
        State::Ready | State::LeftToHost => "modmenu.word.on",
        State::Disabled => "modmenu.word.off",
        State::Quarantined => "modmenu.word.quarantined",
        State::NeedsConfirmation => "modmenu.word.needs_confirming",
        State::HeldBack => "modmenu.word.held_back",
        State::Refused => "modmenu.word.refused",
        State::Conflict => "modmenu.word.conflict",
        State::Cycle => "modmenu.word.load_cycle",
        State::Missing => "modmenu.word.missing_mod",
        State::Duplicate => "modmenu.word.duplicate",
    })
}

impl Menu {
    /// The menu over a scan of the mods folders, the hotkeys as read, the
    /// actions the slots can run, and the keys others have
    /// ([`hotkeys::palmline_keys`] and the game's controls).
    pub fn new(scan: &Scan, hotkeys: Hotkeys, hotkey_problems: Vec<String>, choices: Vec<Choice>, taken: Vec<Taken>) -> Menu {
        let mods = scan
            .mods
            .iter()
            .filter(|m| m.state != State::Duplicate)
            .map(|m| {
                let manifest = m.manifest.as_ref();
                let mut about = Vec::new();
                if let Some(d) = manifest.and_then(|x| x.description.clone()) {
                    about.push(d);
                }
                if let Some(x) = manifest {
                    if !x.authors.is_empty() {
                        about.push(tf("modmenu.detail.by", &[&x.authors.join(", ")]));
                    }
                    about.push(tf("modmenu.detail.licence", &[&x.license]));
                }
                about.extend(m.problems.iter().map(|p| p.message.clone()));
                ModRow {
                    id: m.id.clone(),
                    name: manifest.map(|x| x.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| m.id.clone()),
                    version: manifest.map(|x| x.version.clone()).unwrap_or_default(),
                    kind: m.kind,
                    state: m.state,
                    pending: false,
                    path: m.path.clone(),
                    folder: m.folder.clone(),
                    about,
                }
            })
            .collect();
        Menu {
            pages: MANAGEMENT.to_vec(),
            page: 0,
            cursor: [0; PAGE_COUNT],
            play: Vec::new(),
            play_title: String::new(),
            play_closes: String::new(),
            builtins: Vec::new(),
            mods,
            hotkeys,
            choices,
            taken,
            capturing: None,
            note: None,
            hotkey_problems,
            running: Vec::new(),
            settings: Vec::new(),
        }
    }

    /// What the running mod host says of the SDK mods it started
    /// (`runtime::Remote::mods`): the Mods page shows them as running,
    /// failed (with the reason) or quarantined.
    pub fn set_running(&mut self, running: Vec<ModStatus>) {
        self.running = running;
    }

    /// The Settings page's rows ([`setting_items`]).
    pub fn set_settings(&mut self, settings: Vec<SettingItem>) {
        self.settings = settings;
    }

    /// Palmline's own features on the Mods page, before the mods found.
    pub fn set_builtins(&mut self, builtins: Vec<Builtin>) {
        self.builtins = builtins.into_iter().map(|b| (b, false)).collect();
    }

    /// The F2 menu: the play pages (each a compact page: [`Page::Vehicles`], [`Page::Player`],
    /// [`Page::Clothing`], [`Page::Character`]) and nothing else; it shows the first of them.
    /// `title` and `closes` are the panel's, in the player's language. A page that is not a
    /// play page is left out. With none, the one page is [`Page::ManagedInF1`], so the menu is
    /// never empty and never fills the screen.
    pub fn play(title: impl Into<String>, closes: impl Into<String>, pages: Vec<(Page, PlayPage)>) -> Menu {
        let mut menu = Menu::new(&Scan::default(), Hotkeys::default(), Vec::new(), Vec::new(), Vec::new());
        menu.play = pages.into_iter().filter(|(p, _)| p.plays()).collect();
        menu.play_title = title.into();
        menu.play_closes = closes.into();
        menu.pages = menu.play.iter().map(|(p, _)| *p).collect();
        if menu.pages.is_empty() {
            menu.pages.push(Page::ManagedInF1);
        }
        menu
    }

    /// New content for the play pages given before (a toggle's value turned, a row came or
    /// went), the page shown, each page's pick and the note kept; a pick past a page's end goes
    /// to its last row. A page not given before is left out.
    pub fn refresh_play(&mut self, pages: Vec<(Page, PlayPage)>) {
        for (page, content) in pages {
            if let Some(slot) = self.play.iter_mut().find(|(p, _)| *p == page) {
                let last = content.rows.len().saturating_sub(1);
                slot.1 = content;
                let picked = &mut self.cursor[page as usize];
                *picked = (*picked).min(last);
            }
        }
    }

    /// The play page `page`'s content, if it was given.
    fn play_page(&self, page: Page) -> Option<&PlayPage> {
        self.play.iter().find(|(p, _)| *p == page).map(|(_, x)| x)
    }

    /// The host's word on a mod, unless it was turned on or off here.
    fn run_of(&self, m: &ModRow) -> Option<&ModStatus> {
        (m.kind == Kind::Native && !m.pending).then(|| self.running.iter().find(|r| r.id == m.id)).flatten()
    }

    pub fn page(&self) -> Page {
        self.pages[self.page]
    }

    /// The page shown, by its index in [`View::pages`].
    pub fn page_index(&self) -> usize {
        self.page
    }

    fn rows(&self) -> usize {
        match self.page() {
            Page::Mods => self.builtins.len() + self.mods.len(),
            Page::Hotkeys => SLOTS,
            Page::Settings => self.settings.len(),
            p => self.play_page(p).map_or(0, |x| x.rows.len()),
        }
    }

    /// Whether the menu waits for a key to bind.
    pub fn capturing(&self) -> bool {
        self.capturing.is_some()
    }

    /// The row picked on the page shown, as the mouse picks it: `row` (kept within the page's
    /// rows). Nothing while a key is being bound.
    pub fn pick(&mut self, row: usize) {
        let n = self.rows();
        if self.capturing.is_none() && n > 0 {
            self.cursor[self.page() as usize] = row.min(n - 1);
        }
    }

    /// The page `page` shown (by its index in [`View::pages`]), as a click on its tab shows it.
    /// Nothing while a key is being bound.
    pub fn show_page(&mut self, page: usize) {
        if self.capturing.is_none() && page < self.pages.len() {
            self.note = None;
            self.page = page;
        }
    }

    /// A key was pressed to the menu.
    pub fn input(&mut self, input: Input) -> Vec<Effect> {
        if self.capturing.is_some() {
            return Vec::new();
        }
        self.note = None;
        let n = self.rows();
        let pages = self.pages.len();
        let row = &mut self.cursor[self.page() as usize];
        match input {
            Input::Up if n > 0 => *row = (*row + n - 1) % n,
            Input::Down if n > 0 => *row = (*row + 1) % n,
            Input::PrevPage => self.page = (self.page + pages - 1) % pages,
            Input::NextPage => self.page = (self.page + 1) % pages,
            Input::Back => return vec![Effect::Close],
            Input::Left | Input::Right | Input::Confirm | Input::Reset if n > 0 => {
                let at = (*row).min(n - 1);
                return match self.page() {
                    Page::Mods => self.mods_input(at, input),
                    Page::Hotkeys => self.hotkeys_input(at, input),
                    Page::Settings => self.settings_input(at, input),
                    p => self.play_input(p, at, input),
                };
            }
            _ => {}
        }
        Vec::new()
    }

    /// Enter on a play page's row: its action, or why it is greyed.
    fn play_input(&mut self, page: Page, at: usize, input: Input) -> Vec<Effect> {
        if input != Input::Confirm {
            return Vec::new();
        }
        let Some(row) = self.play_page(page).and_then(|x| x.rows.get(at)) else { return Vec::new() };
        let (note, action) = (row.note.clone(), row.action.clone());
        self.note = (!note.is_empty()).then_some(note);
        action.map(|action| vec![Effect::Play { action }]).unwrap_or_default()
    }

    /// Enter or the arrows on one of Palmline's own features: on or off, unless it is fixed.
    fn builtin_input(&mut self, at: usize, input: Input) -> Vec<Effect> {
        if input == Input::Reset {
            return Vec::new();
        }
        let (b, pending) = &mut self.builtins[at];
        if let Some(why) = &b.fixed {
            self.note = Some(why.clone());
            return Vec::new();
        }
        b.on = !b.on;
        if !b.live {
            *pending = !*pending;
        }
        let said = match (b.on, b.live) {
            (true, true) => "modmenu.note.on_now",
            (false, true) => "modmenu.note.off_now",
            (true, false) => "modmenu.note.on_next",
            (false, false) => "modmenu.note.off_next",
        };
        self.note = Some(tf(said, &[&b.name]));
        vec![Effect::SetBuiltin { id: b.id.clone(), on: b.on }]
    }

    fn mods_input(&mut self, at: usize, input: Input) -> Vec<Effect> {
        if at < self.builtins.len() {
            return self.builtin_input(at, input);
        }
        let m = &mut self.mods[at - self.builtins.len()];
        if m.state == State::Quarantined && input == Input::Confirm {
            m.state = State::Ready;
            m.pending = true;
            self.note = Some(tf("modmenu.note.loads_again", &[&m.name]));
            return vec![Effect::LetLoad { id: m.id.clone(), folder: m.folder.clone() }];
        }
        if input == Input::Reset {
            return Vec::new();
        }
        let disable = match m.state {
            State::Disabled => false,
            State::Duplicate => return Vec::new(),
            _ => true,
        };
        m.state = if disable { State::Disabled } else { State::Ready };
        m.pending = !m.pending;
        self.note = Some(tf(if disable { "modmenu.note.off_next" } else { "modmenu.note.on_next" }, &[&m.name]));
        let effect = Effect::SetDisabled { path: m.path.clone(), folder: m.folder.clone(), disabled: disable };
        m.path = crate::disabled_path(&m.path, &m.folder, disable);
        vec![effect]
    }

    fn settings_input(&mut self, at: usize, input: Input) -> Vec<Effect> {
        let item = &mut self.settings[at];
        let value = match input {
            Input::Left | Input::Right => stepped(&item.def, item.current(), input == Input::Right),
            Input::Reset => item.def.default.clone(),
            _ => None,
        };
        let Some(value) = value else {
            if item.def.kind == "string" && matches!(input, Input::Left | Input::Right | Input::Confirm) {
                self.note = Some(t("modmenu.note.text_setting").into());
            }
            return Vec::new();
        };
        if item.current() == Some(&value) {
            return Vec::new();
        }
        item.value = Some(value.clone());
        let label = if item.def.label.is_empty() { item.def.key.clone() } else { item.def.label.clone() };
        let said = if item.applies == Applies::NextStart { "modmenu.note.setting_next" } else { "modmenu.note.setting" };
        self.note = Some(tf(said, &[&item.mod_name, &label, &shown(Some(&value))]));
        vec![Effect::SetSetting { mod_id: item.mod_id.clone(), dir: item.dir.clone(), key: item.def.key.clone(), value }]
    }

    fn hotkeys_input(&mut self, slot: usize, input: Input) -> Vec<Effect> {
        match input {
            Input::Confirm => {
                self.capturing = Some(slot);
                vec![Effect::CaptureKey]
            }
            Input::Reset => {
                self.hotkeys.keys[slot] = Chord::alt_num(slot as u8 + 1);
                vec![Effect::SaveHotkeys]
            }
            Input::Left | Input::Right => {
                // None, then every action, round.
                let count = self.choices.len() + 1;
                let now = self.hotkeys.actions[slot]
                    .as_ref()
                    .and_then(|a| self.choices.iter().position(|c| &c.key == a))
                    .map_or(0, |i| i + 1);
                let next = if input == Input::Right { (now + 1) % count } else { (now + count - 1) % count };
                self.hotkeys.actions[slot] = (next > 0).then(|| self.choices[next - 1].key.clone());
                vec![Effect::SaveHotkeys]
            }
            _ => Vec::new(),
        }
    }

    /// The key pressed after [`Effect::CaptureKey`]: Esc alone keeps the
    /// slot's key, Backspace alone unbinds it.
    pub fn captured(&mut self, chord: Chord) -> Vec<Effect> {
        let Some(slot) = self.capturing.take() else { return Vec::new() };
        let plain = !chord.has_modifier();
        if plain && chord.vk == 0x1B {
            self.note = Some(tf("modmenu.note.slot_keeps", &[&(slot + 1)]));
            return Vec::new();
        }
        self.hotkeys.keys[slot] = if plain && chord.vk == 0x08 { Chord::NONE } else { chord };
        let warn = &hotkeys::collisions(&self.hotkeys.keys, &self.taken)[slot];
        self.note = Some(match warn.first() {
            Some(w) => tf("modmenu.note.slot_both", &[&(slot + 1), w]),
            None => tf("modmenu.note.slot_is", &[&(slot + 1), &self.hotkeys.keys[slot]]),
        });
        vec![Effect::SaveHotkeys]
    }

    /// A note under the list (what the last change did, or why it failed).
    pub fn set_note(&mut self, note: impl Into<String>) {
        self.note = Some(note.into());
    }

    /// The picture's content.
    pub fn view(&self) -> View {
        let page = self.page();
        let name = |p: Page| match (management_name(p), p) {
            (Some(name), _) => name.to_owned(),
            (None, Page::ManagedInF1) => t("modmenu.page.mods").to_owned(),
            (None, p) => self.play_page(p).map(|x| x.name.clone()).unwrap_or_default(),
        };
        let mut v = View {
            title: t("modmenu.title").into(),
            closes: t("modmenu.closes").into(),
            pages: self.pages.iter().map(|&p| name(p)).collect(),
            page: self.page,
            picked: self.cursor[page as usize],
            note: self.note.clone(),
            compact: page.compact(),
            ..View::default()
        };
        match page {
            Page::Mods => self.mods_view(&mut v),
            Page::Hotkeys => self.hotkeys_view(&mut v),
            Page::Settings => self.settings_view(&mut v),
            Page::ManagedInF1 => {
                v.hints = hints(&[("Esc", CLOSE)]);
                v.detail = vec![t("modmenu.moved").into()];
            }
            p => self.play_view(p, &mut v),
        }
        v
    }

    fn play_view(&self, page: Page, v: &mut View) {
        let Some(p) = self.play_page(page) else { return };
        v.title = self.play_title.clone();
        v.closes = self.play_closes.clone();
        v.action_word = (!p.action_word.is_empty()).then(|| p.action_word.clone());
        v.legend = p.legend.clone();
        v.headings = p.headings.clone();
        v.rows = p
            .rows
            .iter()
            .map(|r| RowView { label: r.label.clone(), value: r.value.clone(), dim: r.action.is_none(), ..RowView::default() })
            .collect();
        if let Some(row) = p.rows.get(v.picked.min(p.rows.len().saturating_sub(1))) {
            v.detail_title = row.label.clone();
            v.detail = row.detail.clone();
        }
    }

    fn mods_view(&self, v: &mut View) {
        v.hints = hints(&[("Up/Down", PICK), ("Enter or Left/Right", "modmenu.hint.toggle"), ("Q/E", PAGE), ("Esc", CLOSE)]);
        v.legend = t("modmenu.legend.mods").into();
        if self.mods.is_empty() && self.builtins.is_empty() {
            v.detail_title = t("modmenu.mods.none").into();
            v.detail = vec![t("modmenu.mods.none_text").into()];
            return;
        }
        let own = self.builtins.len();
        if own > 0 {
            v.headings.push((0, t("modmenu.heading.builtin").into()));
        }
        for (b, pending) in &self.builtins {
            v.rows.push(RowView {
                label: b.name.clone(),
                value: t(if b.on { "modmenu.word.on" } else { "modmenu.word.off" }).into(),
                dim: b.fixed.is_some(),
                pending: *pending,
                warn: false,
                place: None,
            });
        }
        if !self.mods.is_empty() {
            v.headings.push((own, t("modmenu.heading.mods").into()));
        }
        for m in &self.mods {
            let toggles = !matches!(m.state, State::Duplicate);
            let (word, warn, _) = mod_word(m, self.run_of(m));
            v.rows.push(RowView {
                label: if m.version.is_empty() { m.name.clone() } else { format!("{} {}", m.name, m.version) },
                value: word.into(),
                dim: !toggles,
                pending: m.pending,
                warn,
                place: None,
            });
        }
        let at = self.cursor[0].min(own + self.mods.len() - 1);
        if let Some((b, _)) = self.builtins.get(at) {
            v.detail_title = b.name.clone();
            let word = t(if b.on { "modmenu.word.on" } else { "modmenu.word.off" });
            v.detail.push(format!("{}, {word}", t("modmenu.kind.builtin")));
            v.detail.push(t(if b.live { "modmenu.detail.at_once" } else { "modmenu.detail.next_start" }).into());
            v.detail.extend(b.fixed.iter().cloned());
            v.detail.extend(b.about.iter().cloned());
            if self.mods.is_empty() {
                v.detail.push(t("modmenu.mods.none_text").into());
            }
            return;
        }
        let m = &self.mods[at - own];
        v.detail_title = m.name.clone();
        let kind = t(match m.kind {
            Kind::Native => "modmenu.kind.native",
            Kind::Lua => "modmenu.kind.lua",
            Kind::Unknown => "modmenu.kind.unknown",
            Kind::LegacyDll => "modmenu.kind.legacy_dll",
            Kind::LegacyAsi => "modmenu.kind.legacy_asi",
        });
        let (word, _, run) = mod_word(m, self.run_of(m));
        v.detail.push(format!("{} ({kind}), {word}", m.id));
        v.detail.extend(run);
        if m.state == State::Quarantined {
            v.detail.push(t("modmenu.detail.let_load").into());
        }
        v.detail.extend(m.about.iter().cloned());
    }

    fn settings_view(&self, v: &mut View) {
        v.hints = hints(&[("Up/Down", PICK), ("Left/Right", "modmenu.hint.change"), ("Space", DEFAULT), ("Q/E", PAGE), ("Esc", CLOSE)]);
        v.legend = t("modmenu.legend.settings").into();
        if self.settings.iter().any(|i| i.applies == Applies::NextStart) {
            v.legend = format!("{}   {}", v.legend, t("modmenu.legend.mods"));
        }
        if self.settings.is_empty() {
            v.detail_title = t("modmenu.settings.none").into();
            v.detail = vec![t("modmenu.settings.none_text").into()];
            return;
        }
        for (i, item) in self.settings.iter().enumerate() {
            if i == 0 || self.settings[i - 1].mod_id != item.mod_id {
                v.headings.push((i, item.mod_name.clone()));
            }
            let now = item.current();
            let place = (item.def.kind == "choice" && !item.def.choices.is_empty()).then(|| {
                let at = now.and_then(Value::as_str).and_then(|c| item.def.choices.iter().position(|x| x == c));
                (at.map_or(0, |i| i + 1), item.def.choices.len())
            });
            v.rows.push(RowView {
                label: if item.def.label.is_empty() { item.def.key.clone() } else { item.def.label.clone() },
                value: shown(now),
                dim: stepped(&item.def, now, true).is_none(),
                pending: item.pending(),
                warn: false,
                place,
            });
        }
        let item = &self.settings[self.cursor[2].min(self.settings.len() - 1)];
        v.detail_title = item.mod_name.clone();
        if item.def.about.is_empty() {
            v.detail.push(format!("{} ({})", item.def.key, item.def.kind));
        } else {
            v.detail.push(item.def.about.clone());
        }
        if item.def.kind == INFO {
            return;
        }
        match (item.def.min, item.def.max) {
            (Some(min), Some(max)) => v.detail.push(tf("modmenu.setting.range", &[&min, &max])),
            (Some(min), None) => v.detail.push(tf("modmenu.setting.at_least", &[&min])),
            (None, Some(max)) => v.detail.push(tf("modmenu.setting.at_most", &[&max])),
            (None, None) => {}
        }
        if !item.def.choices.is_empty() {
            v.detail.push(tf("modmenu.setting.choices", &[&item.def.choices.join(", ")]));
        }
        v.detail.push(tf("modmenu.setting.default", &[&shown(item.def.default.as_ref())]));
        match item.applies {
            Applies::Unsaid => {}
            Applies::AtOnce => v.detail.push(t("modmenu.setting.at_once").into()),
            Applies::NextStart => v.detail.push(t("modmenu.setting.next_start").into()),
        }
        if item.def.kind == "string" {
            v.detail.push(t("modmenu.note.text_setting").into());
        }
    }

    fn hotkeys_view(&self, v: &mut View) {
        v.hints = hints(&[
            ("Left/Right", "modmenu.hint.action"),
            ("Enter", "modmenu.hint.bind"),
            ("Space", "modmenu.hint.alt_num"),
            ("Q/E", PAGE),
            ("Esc", CLOSE),
        ]);
        v.legend = t("modmenu.legend.hotkeys").into();
        let warn = hotkeys::collisions(&self.hotkeys.keys, &self.taken);
        v.headings.push((0, t("modmenu.heading.slots").into()));
        let count = self.choices.len() + 1;
        for slot in 0..SLOTS {
            let action = self.hotkeys.actions[slot].as_deref();
            let found = action.and_then(|a| self.choices.iter().position(|c| c.key == a));
            let value = match (action, found) {
                (None, _) => t("modmenu.slot.none").to_owned(),
                (Some(_), Some(i)) => self.choices[i].label.clone(),
                (Some(a), None) => tf("modmenu.slot.missing", &[&a]),
            };
            let key = if self.capturing == Some(slot) { t("modmenu.slot.press").to_owned() } else { self.hotkeys.keys[slot].to_string() };
            v.rows.push(RowView {
                label: format!("{}  {key}", slot + 1),
                value,
                dim: false,
                pending: false,
                warn: !warn[slot].is_empty() || (action.is_some() && found.is_none()),
                place: Some((found.map_or(0, |i| i + 1) + 1, count)),
            });
        }
        let slot = self.cursor[1].min(SLOTS - 1);
        v.detail_title = tf("modmenu.slot.title", &[&(slot + 1)]);
        v.detail.push(tf("modmenu.slot.key", &[&self.hotkeys.keys[slot]]));
        if let Some(a) = &self.hotkeys.actions[slot] {
            v.detail.push(tf("modmenu.slot.runs", &[a]));
        }
        v.detail.extend(warn[slot].iter().cloned());
        if self.choices.is_empty() {
            v.detail.push(t("modmenu.slot.no_actions").into());
        }
        v.detail.extend(self.hotkey_problems.iter().cloned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Folder, ModEntry, Role};

    fn entry(id: &str, state: State) -> ModEntry {
        let folder = Folder { path: "mods".into(), role: Role::Package };
        let mut e = ModEntry::new(id.into(), Kind::Native, &folder, format!("mods\\{id}").into());
        e.state = state;
        e
    }

    fn menu(states: &[(&str, State)]) -> Menu {
        let scan = Scan { mods: states.iter().map(|(id, s)| entry(id, *s)).collect(), ..Scan::default() };
        let choices = vec![
            Choice { key: "hello:greet".into(), label: "Say hello".into() },
            Choice { key: "hello:lift".into(), label: "Lift the player by 5 m".into() },
        ];
        Menu::new(&scan, Hotkeys::default(), Vec::new(), choices, hotkeys::palmline_keys())
    }

    #[test]
    fn the_cursor_wraps_and_pages_switch_both_ways() {
        let mut m = menu(&[("a", State::Ready), ("b", State::Ready)]);
        assert_eq!(m.view().picked, 0);
        m.input(Input::Up);
        assert_eq!(m.view().picked, 1);
        m.input(Input::Down);
        assert_eq!(m.view().picked, 0);
        m.input(Input::NextPage);
        assert_eq!(m.page(), Page::Hotkeys);
        assert_eq!(m.view().rows.len(), SLOTS);
        m.input(Input::NextPage);
        assert_eq!(m.page(), Page::Settings);
        m.input(Input::NextPage);
        assert_eq!(m.page(), Page::Mods);
        m.input(Input::PrevPage);
        assert_eq!(m.page(), Page::Settings);
        assert_eq!(m.input(Input::Back), [Effect::Close]);
    }

    /// The mouse picks a row and a page; the management pages are full size (the settings
    /// menu's tabs).
    #[test]
    fn the_mouse_picks_rows_and_pages_and_the_management_pages_are_full_size() {
        let mut m = menu(&[("a", State::Ready), ("b", State::Ready), ("c", State::Ready)]);
        m.pick(2);
        assert_eq!(m.view().picked, 2);
        m.pick(99);
        assert_eq!(m.view().picked, 2, "kept within the rows");
        m.show_page(1);
        assert_eq!(m.page(), Page::Hotkeys);
        m.pick(4);
        assert_eq!(m.view().picked, 4);
        m.show_page(7);
        assert_eq!(m.page(), Page::Hotkeys, "no such page");
        m.show_page(0);
        assert_eq!(m.view().picked, 2, "each page keeps its row");
        for page in MANAGEMENT {
            assert!(!page.compact(), "{page:?} fills the screen");
        }
        assert!(!m.view().compact);
    }

    fn row(label: &str, action: Option<&str>, note: &str) -> PlayRow {
        PlayRow {
            label: label.into(),
            value: String::new(),
            action: action.map(Into::into),
            note: note.into(),
            detail: vec![format!("about {label}")],
        }
    }

    fn with_play() -> Menu {
        let vehicles = PlayPage {
            name: "Fahrzeuge".into(),
            action_word: "Spawnen".into(),
            headings: vec![(0, "Cheats".into())],
            rows: vec![row("comet", Some("spawn_comet"), "comet: next tick"), row("Sit in it", None, "Not available in this build yet")],
            legend: String::new(),
        };
        let wanted = row("Clear wanted level", Some("clear_wanted"), "");
        let player = PlayPage { name: "Spieler".into(), rows: vec![wanted], ..PlayPage::default() };
        // A management page given as a play page is left out.
        let junk = PlayPage { name: "junk".into(), ..PlayPage::default() };
        Menu::play("Trainer", "F2 closes", vec![(Page::Vehicles, vehicles), (Page::Player, player), (Page::Mods, junk)])
    }

    /// The F2 menu is the play pages and nothing else, each compact, with their own words; Q and
    /// E go round them.
    #[test]
    fn the_f2_menu_is_only_the_play_pages_and_each_is_compact() {
        let mut m = with_play();
        assert_eq!(m.page(), Page::Vehicles, "F2 opens on the first play page");
        let v = m.view();
        assert!(v.compact);
        assert_eq!(v.pages, ["Fahrzeuge", "Spieler"], "no management page");
        assert_eq!((v.title.as_str(), v.closes.as_str(), v.action_word.as_deref()), ("Trainer", "F2 closes", Some("Spawnen")));
        assert_eq!(v.headings, [(0, "Cheats".to_owned())]);
        assert_eq!(v.rows.iter().map(|r| r.dim).collect::<Vec<_>>(), [false, true], "a row without an action is greyed");
        assert_eq!(v.detail, ["about comet"]);
        m.input(Input::NextPage);
        assert_eq!(m.page(), Page::Player);
        assert_eq!(m.view().action_word, None);
        m.input(Input::NextPage);
        assert_eq!(m.page(), Page::Vehicles, "round");
        m.input(Input::PrevPage);
        assert_eq!(m.page(), Page::Player, "round the other way");
        for page in 0..2 {
            m.show_page(page);
            assert!(m.view().compact, "{:?}", m.page());
        }
        for p in [Page::Vehicles, Page::Player, Page::Clothing, Page::Character, Page::ManagedInF1] {
            assert!(p.compact());
        }
    }

    /// Without a play page (none given, or only management pages given as play pages) the F2
    /// menu is one compact page whose one line says the management pages are in F1 > Mods; keys
    /// do nothing there but close it.
    #[test]
    fn without_play_pages_the_f2_menu_points_to_f1() {
        let junk = PlayPage { name: "junk".into(), ..PlayPage::default() };
        for given in [Vec::new(), vec![(Page::Mods, junk.clone()), (Page::Settings, junk)]] {
            let mut m = Menu::play("Trainer", "F2 closes", given);
            assert_eq!(m.page(), Page::ManagedInF1);
            let v = m.view();
            assert!(v.compact, "never the whole screen");
            assert_eq!(v.pages, ["Mods"]);
            assert!(v.rows.is_empty());
            assert_eq!(v.detail.len(), 1);
            assert!(v.detail[0].contains("F1 > Mods"), "{:?}", v.detail);
            assert_eq!(v.hints, "Esc: Close");
            for input in [Input::Down, Input::Up, Input::Left, Input::Right, Input::Confirm, Input::Reset, Input::NextPage, Input::PrevPage] {
                assert!(m.input(input).is_empty(), "{input:?}");
                assert_eq!(m.page(), Page::ManagedInF1);
            }
            assert_eq!(m.input(Input::Back), [Effect::Close]);
        }
    }

    /// The management pages' names are the settings menu's tabs for them, as the pages name
    /// themselves.
    #[test]
    fn the_management_names_are_the_pages_names() {
        let m = menu(&[]);
        assert_eq!(management_names(), m.view().pages);
        assert_eq!(management_names(), ["Mods", "Mod hotkeys", "Mod settings"]);
    }

    /// Enter runs a row's action and says so; a greyed row says why and runs nothing.
    #[test]
    fn enter_on_a_play_row_runs_its_action_or_says_why_not() {
        let mut m = with_play();
        assert_eq!(m.input(Input::Confirm), [Effect::Play { action: "spawn_comet".into() }]);
        assert_eq!(m.view().note.as_deref(), Some("comet: next tick"));
        assert!(m.input(Input::Right).is_empty() && m.input(Input::Reset).is_empty(), "only Enter acts");
        m.input(Input::Down);
        assert_eq!(m.view().detail_title, "Sit in it");
        assert!(m.input(Input::Confirm).is_empty());
        assert_eq!(m.view().note.as_deref(), Some("Not available in this build yet"));
        m.pick(9);
        assert_eq!(m.view().picked, 1, "within the page's rows");
        m.show_page(1);
        assert_eq!(m.input(Input::Confirm), [Effect::Play { action: "clear_wanted".into() }]);
        assert_eq!(m.view().note, None, "no note given: none");
        m.show_page(0);
        assert_eq!(m.view().picked, 1, "each page keeps its row");
    }

    /// New play content after an action keeps the page, the pick (within the rows) and the note.
    #[test]
    fn the_play_pages_are_refreshed_in_place() {
        let mut m = with_play();
        m.input(Input::Down);
        m.input(Input::Confirm);
        let mut on = row("God mode", Some("god_mode"), "");
        on.value = "on".into();
        let player = PlayPage { name: "Spieler".into(), rows: vec![on], ..PlayPage::default() };
        let vehicles = PlayPage { name: "Fahrzeuge".into(), rows: vec![row("comet", Some("spawn_comet"), "")], ..PlayPage::default() };
        let clothing = PlayPage { name: "Kleidung".into(), ..PlayPage::default() };
        m.refresh_play(vec![(Page::Vehicles, vehicles), (Page::Player, player), (Page::Clothing, clothing)]);
        assert_eq!(m.page(), Page::Vehicles);
        assert_eq!(m.view().picked, 0, "the pick within the fewer rows");
        assert_eq!(m.view().note.as_deref(), Some("Not available in this build yet"));
        assert_eq!(m.view().pages, ["Fahrzeuge", "Spieler"], "no page added");
        m.show_page(1);
        assert_eq!(m.view().rows[0].value, "on");
    }

    #[test]
    fn a_mod_is_turned_off_and_on_again_by_moving_it() {
        let mut m = menu(&[("hello", State::Ready)]);
        let e = m.input(Input::Confirm);
        assert_eq!(e, [Effect::SetDisabled { path: "mods\\hello".into(), folder: "mods".into(), disabled: true }]);
        let v = m.view();
        assert_eq!((v.rows[0].value.as_str(), v.rows[0].pending), ("off", true));
        assert!(v.note.unwrap().contains("off at the next start"));
        let back = m.input(Input::Right);
        let moved = std::path::Path::new("mods").join(crate::DISABLED_DIR).join("hello");
        assert_eq!(back, [Effect::SetDisabled { path: moved, folder: "mods".into(), disabled: false }]);
        assert!(!m.view().rows[0].pending, "back as it was: nothing pending");
    }

    #[test]
    fn a_quarantined_mod_is_let_load_with_enter() {
        let mut m = menu(&[("crashy", State::Quarantined)]);
        assert!(m.view().rows[0].warn);
        assert_eq!(m.input(Input::Confirm), [Effect::LetLoad { id: "crashy".into(), folder: "mods".into() }]);
        assert_eq!(m.view().rows[0].value, "on");
    }

    #[test]
    fn slots_cycle_through_none_and_every_action() {
        let mut m = menu(&[]);
        m.input(Input::NextPage);
        assert_eq!(m.input(Input::Right), [Effect::SaveHotkeys]);
        assert_eq!(m.hotkeys.actions[0].as_deref(), Some("hello:greet"));
        assert_eq!(m.view().rows[0].value, "Say hello");
        assert_eq!(m.view().rows[0].place, Some((2, 3)));
        m.input(Input::Right);
        m.input(Input::Right);
        assert_eq!(m.hotkeys.actions[0], None, "past the last: none");
        m.input(Input::Left);
        assert_eq!(m.hotkeys.actions[0].as_deref(), Some("hello:lift"));
    }

    #[test]
    fn a_missing_action_is_shown_as_missing() {
        let mut m = menu(&[]);
        m.hotkeys.actions[2] = Some("gone:thing".into());
        m.input(Input::NextPage);
        let row = &m.view().rows[2];
        assert_eq!(row.value, "gone:thing (missing)");
        assert!(row.warn);
    }

    #[test]
    fn binding_a_key_captures_the_next_one_and_warns_of_a_collision() {
        let mut m = menu(&[]);
        m.input(Input::NextPage);
        m.input(Input::Down);
        assert_eq!(m.input(Input::Confirm), [Effect::CaptureKey]);
        assert!(m.capturing());
        assert!(m.view().rows[1].label.contains("press a key"));
        assert!(m.input(Input::Down).is_empty(), "no menu keys while waiting");
        // F3 is the performance panel's.
        assert_eq!(m.captured(Chord::key(0x72)), [Effect::SaveHotkeys]);
        assert_eq!(m.hotkeys.keys[1], Chord::key(0x72));
        assert!(m.view().note.unwrap().contains("performance panel"));
        assert!(m.view().rows[1].warn);
        // Esc keeps the key, Backspace unbinds, Space resets.
        m.input(Input::Confirm);
        assert!(m.captured(Chord::key(0x1B)).is_empty());
        assert_eq!(m.hotkeys.keys[1], Chord::key(0x72));
        m.input(Input::Confirm);
        m.captured(Chord::key(0x08));
        assert_eq!(m.hotkeys.keys[1], Chord::NONE);
        m.input(Input::Reset);
        assert_eq!(m.hotkeys.keys[1], Chord::alt_num(2));
        assert!(!m.view().rows[1].warn);
    }

    #[test]
    fn the_mods_page_says_what_the_running_host_says() {
        let mut m = menu(&[("good", State::Ready), ("bad", State::Ready), ("crashy", State::Quarantined), ("later", State::Ready)]);
        let status = |id: &str, off: Option<&str>| ModStatus { id: id.into(), version: "1.0.0".into(), off: off.map(Into::into) };
        m.set_running(vec![
            status("good", None),
            status("bad", Some("it declined to start")),
            status("crashy", Some("it faulted: panic in tick: boom")),
        ]);
        let v = m.view();
        let words: Vec<(&str, bool)> = v.rows.iter().map(|r| (r.value.as_str(), r.warn)).collect();
        assert_eq!(words, [("running", false), ("failed", true), ("quarantined", true), ("on", false)]);
        m.input(Input::Down);
        assert!(m.view().detail.iter().any(|d| d == "Stopped this session: it declined to start"), "{:?}", m.view().detail);
        // Turned off here: what happens at the next start is shown instead.
        m.input(Input::Up);
        m.input(Input::Confirm);
        assert_eq!(m.view().rows[0].value, "off");
    }

    fn def(key: &str, kind: &str, default: Value) -> SettingDef {
        SettingDef {
            key: key.into(),
            kind: kind.into(),
            default: Some(default),
            label: key.into(),
            choices: Vec::new(),
            about: String::new(),
            min: None,
            max: None,
        }
    }

    fn item(def: SettingDef, value: Option<Value>) -> SettingItem {
        SettingItem { mod_id: "hello".into(), mod_name: "Hello".into(), dir: "mods\\hello".into(), def, read: value.clone(), value, applies: Applies::Unsaid }
    }

    /// A setting taken at the next start is marked once changed (and unmarked when changed back),
    /// one taken at once is not; the detail says which, the note says the next start, the legend
    /// what the mark means.
    #[test]
    fn a_setting_taken_at_the_next_start_is_marked_once_changed_and_says_when() {
        let mut m = menu(&[]);
        let later = SettingItem { applies: Applies::NextStart, ..item(def("main", "bool", Value::Boolean(true)), None) };
        let now = SettingItem { applies: Applies::AtOnce, ..item(def("preset", "bool", Value::Boolean(false)), None) };
        m.set_settings(vec![later, now]);
        m.input(Input::PrevPage);
        let v = m.view();
        assert!(v.rows.iter().all(|r| !r.pending));
        assert!(v.detail.contains(&t("modmenu.setting.next_start").to_owned()), "{:?}", v.detail);
        assert!(v.legend.contains(t("modmenu.legend.mods")));
        m.input(Input::Right);
        let v = m.view();
        assert!(v.rows[0].pending, "changed, for the next start");
        assert!(v.note.unwrap().contains("next start"));
        m.input(Input::Right);
        assert!(!m.view().rows[0].pending, "back as it was read");
        m.input(Input::Down);
        assert!(m.view().detail.contains(&t("modmenu.setting.at_once").to_owned()));
        m.input(Input::Right);
        assert!(!m.view().rows[1].pending, "taken at once: no mark");
        // The SDK mods' settings say nothing of it, and their legend is as it was.
        let mut sdk = menu(&[]);
        sdk.set_settings(vec![item(def("noclip", "bool", Value::Boolean(false)), None)]);
        sdk.input(Input::PrevPage);
        let v = sdk.view();
        assert_eq!(v.legend, t("modmenu.legend.settings"));
        assert!(!v.detail.iter().any(|d| d == t("modmenu.setting.at_once") || d == t("modmenu.setting.next_start")));
    }

    #[test]
    fn settings_step_within_their_type_and_range() {
        let speed = SettingDef { min: Some(0.0), max: Some(2.0), ..def("speed", "int", Value::Integer(1)) };
        assert_eq!(stepped(&speed, Some(&Value::Integer(1)), true), Some(Value::Integer(2)));
        assert_eq!(stepped(&speed, Some(&Value::Integer(2)), true), Some(Value::Integer(2)), "held at the top");
        assert_eq!(stepped(&speed, Some(&Value::Integer(0)), false), Some(Value::Integer(0)));
        let scale = SettingDef { min: Some(0.0), max: Some(1.0), ..def("scale", "float", Value::Float(0.5)) };
        assert_eq!(stepped(&scale, Some(&Value::Float(0.5)), true), Some(Value::Float(0.55)));
        assert_eq!(stepped(&scale, Some(&Value::Float(0.98)), true), Some(Value::Float(1.0)));
        let flag = def("noclip", "bool", Value::Boolean(false));
        assert_eq!(stepped(&flag, Some(&Value::Boolean(false)), false), Some(Value::Boolean(true)));
        let mode = SettingDef { choices: vec!["a".into(), "b".into(), "c".into()], ..def("mode", "choice", Value::String("a".into())) };
        assert_eq!(stepped(&mode, Some(&Value::String("a".into())), false), Some(Value::String("c".into())), "round");
        assert_eq!(stepped(&mode, Some(&Value::String("gone".into())), true), Some(Value::String("a".into())));
        assert_eq!(stepped(&def("greeting", "string", Value::String("Hi".into())), None, true), None, "text is not stepped");
    }

    #[test]
    fn the_settings_page_changes_and_resets_a_value_and_says_so() {
        let mut m = menu(&[]);
        let flag = def("noclip", "bool", Value::Boolean(false));
        let text = def("greeting", "string", Value::String("Hello".into()));
        m.set_settings(vec![item(flag, None), item(text, Some(Value::String("Moin".into())))]);
        m.input(Input::PrevPage);
        assert_eq!(m.page(), Page::Settings);
        let v = m.view();
        assert_eq!(v.headings, [(0, "Hello".to_owned())]);
        let rows: Vec<(&str, &str, bool)> = v.rows.iter().map(|r| (r.label.as_str(), r.value.as_str(), r.dim)).collect();
        assert_eq!(rows, [("noclip", "false", false), ("greeting", "Moin", true)]);
        let set = |value: Value| Effect::SetSetting { mod_id: "hello".into(), dir: "mods\\hello".into(), key: "noclip".into(), value };
        assert_eq!(m.input(Input::Right), [set(Value::Boolean(true))]);
        assert_eq!(m.view().rows[0].value, "true");
        assert!(m.view().note.unwrap().contains("noclip is true"));
        assert_eq!(m.input(Input::Reset), [set(Value::Boolean(false))]);
        assert!(m.input(Input::Reset).is_empty(), "already the default");
        m.input(Input::Down);
        assert!(m.input(Input::Right).is_empty(), "text is not edited here");
        assert!(m.view().note.unwrap().contains("settings.toml"));
    }

    #[test]
    fn setting_items_come_from_the_mods_that_load_with_the_files_values() {
        let folder = crate::Folder { path: "mods".into(), role: crate::Role::Package };
        let with = |id: &str, state: State| {
            let mut e = ModEntry::new(id.into(), Kind::Native, &folder, format!("mods\\{id}").into());
            e.state = state;
            e.manifest = Some(crate::Manifest {
                id: id.into(),
                name: id.to_uppercase(),
                settings: vec![def("speed", "int", Value::Integer(1))],
                ..crate::Manifest::default()
            });
            e
        };
        let scan = Scan { mods: vec![with("on", State::Ready), with("off", State::Disabled)], ..Scan::default() };
        let items = setting_items(&scan, |dir| {
            let mut t = toml::Table::new();
            if dir == Path::new("mods\\on") {
                t.insert("speed".into(), Value::Integer(3));
            }
            t
        });
        assert_eq!(items.len(), 1, "only mods that load");
        assert_eq!((items[0].mod_name.as_str(), items[0].value.clone()), ("ON", Some(Value::Integer(3))));
    }

    fn builtin(id: &str, on: bool, live: bool, fixed: Option<&str>) -> Builtin {
        Builtin { id: id.into(), name: id.to_uppercase(), on, live, fixed: fixed.map(Into::into), about: vec![format!("about {id}")] }
    }

    /// Palmline's own features come first on the Mods page, under their own heading; each is
    /// switched with Enter or the arrows, at once or for the next start (marked), unless it is
    /// fixed; the mods found follow, switched as before.
    #[test]
    fn the_own_features_are_listed_first_and_switched() {
        let mut m = menu(&[("hello", State::Ready)]);
        m.set_builtins(vec![builtin("radio", true, true, None), builtin("raxu", true, false, None), builtin("gps", false, true, Some("fixed by X"))]);
        let v = m.view();
        assert_eq!(v.headings, [(0, "Built into Palmline".to_owned()), (3, "Mods found, in load order".to_owned())]);
        let rows: Vec<(&str, &str, bool)> = v.rows.iter().map(|r| (r.label.as_str(), r.value.as_str(), r.dim)).collect();
        assert_eq!(rows, [("RADIO", "on", false), ("RAXU", "on", false), ("GPS", "off", true), ("hello", "on", false)]);
        assert_eq!(v.detail_title, "RADIO");
        assert!(v.detail.iter().any(|d| d == "about radio"), "{:?}", v.detail);
        // At once: not marked.
        assert_eq!(m.input(Input::Confirm), [Effect::SetBuiltin { id: "radio".into(), on: false }]);
        let v = m.view();
        assert_eq!((v.rows[0].value.as_str(), v.rows[0].pending), ("off", false));
        assert_eq!(v.note.as_deref(), Some("RADIO is off."));
        assert!(m.input(Input::Reset).is_empty(), "Space does nothing here");
        // At the next start: marked, and unmarked when switched back.
        m.input(Input::Down);
        assert_eq!(m.input(Input::Left), [Effect::SetBuiltin { id: "raxu".into(), on: false }]);
        assert!(m.view().rows[1].pending);
        assert!(m.view().note.unwrap().contains("next start"));
        m.input(Input::Right);
        assert!(!m.view().rows[1].pending);
        // Fixed: says why, changes nothing.
        m.input(Input::Down);
        assert!(m.input(Input::Confirm).is_empty());
        assert_eq!(m.view().note.as_deref(), Some("fixed by X"));
        assert_eq!(m.view().rows[2].value, "off");
        // The mod found after them.
        m.input(Input::Down);
        assert_eq!(m.view().detail_title, "hello");
        assert!(matches!(m.input(Input::Confirm)[..], [Effect::SetDisabled { disabled: true, .. }]));
        assert_eq!(m.view().rows[3].value, "off");
    }

    /// With no mod found, Palmline's own features are still listed, and the detail says where
    /// mods go; a line that only shows is greyed and changes nothing.
    #[test]
    fn the_own_features_without_mods_and_a_line_that_only_shows() {
        let mut m = menu(&[]);
        m.set_builtins(vec![builtin("radio", true, true, None)]);
        let v = m.view();
        assert_eq!(v.headings.len(), 1);
        assert_eq!(v.rows.len(), 1);
        assert!(v.detail.last().unwrap().contains("mods"), "{:?}", v.detail);
        let folder = own_info("radio", "Car radio", "radio_folder", "Stations".into(), "Where they are.".into(), "3 in D:\\radio".into());
        m.set_settings(vec![folder]);
        m.show_page(2);
        let v = m.view();
        assert_eq!((v.rows[0].value.as_str(), v.rows[0].dim), ("3 in D:\\radio", true));
        assert_eq!(v.detail, ["Where they are."], "no default or choices for a line that only shows");
        for input in [Input::Left, Input::Right, Input::Confirm, Input::Reset] {
            assert!(m.input(input).is_empty(), "{input:?}");
        }
        assert_eq!(m.view().note, None);
    }

    #[test]
    fn an_empty_mods_page_says_where_mods_go() {
        let m = menu(&[]);
        let v = m.view();
        assert!(v.rows.is_empty());
        assert!(v.detail[0].contains("mods"));
    }

    /// Every word of the management pages comes from the catalogs: none is a key the catalogs
    /// lack, and German has its own words for them (no English in a German menu).
    #[test]
    fn the_management_pages_words_are_the_catalogs() {
        let mut m = menu(&[("hello", State::Ready), ("crashy", State::Quarantined), ("held", State::HeldBack)]);
        let speed = SettingDef { min: Some(0.0), max: Some(2.0), ..def("speed", "int", Value::Integer(1)) };
        m.set_settings(vec![item(speed, None)]);
        m.hotkeys.actions[1] = Some("gone:thing".into());
        let mut seen = Vec::new();
        for (page, rows) in [(Page::Mods, 3), (Page::Hotkeys, 2), (Page::Settings, 1)] {
            while m.page() != page {
                m.input(Input::NextPage);
            }
            for _ in 0..rows {
                let v = m.view();
                seen.extend([v.title, v.closes, v.hints, v.legend, v.detail_title]);
                seen.extend(v.pages);
                seen.extend(v.headings.into_iter().map(|(_, h)| h));
                seen.extend(v.rows.into_iter().flat_map(|r| [r.label, r.value]));
                seen.extend(v.detail);
                m.input(Input::Down);
            }
        }
        m.input(Input::Right);
        seen.extend(m.view().note);
        seen.extend(hotkeys::palmline_keys().into_iter().map(|k| k.by));
        for line in &seen {
            assert!(!line.contains("modmenu.") && !line.contains("look."), "a key without its words: {line}");
        }
        let joined = seen.join("
");
        for english in ["Up/Down: Select", "Mods found, in load order", "Enter lets it load again at the next start.", "* taken at the next start"] {
            assert!(joined.contains(english), "{english} in {joined}");
        }
        for key in ["modmenu.heading.mods", "modmenu.detail.running", "modmenu.legend.mods", "modmenu.page.settings", "modmenu.word.on", "modmenu.moved"] {
            let (en, de) = (palmline_core::i18n::lookup_exact("en", key), palmline_core::i18n::lookup_exact("de", key));
            assert!(en.is_some() && de.is_some() && en != de, "{key}: {en:?} / {de:?}");
        }
    }
}
