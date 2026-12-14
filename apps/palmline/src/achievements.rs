//! The built-in Achievements mod (`docs/achievements.md`): what the title
//! reports of its achievements (`palmline_hle::modules::achievements`, kept
//! in `achievements.txt` beside the saves) shown in the game.
//!
//! - **Notices.** An unlock shows a short card in the menus' own look
//!   (`palmline_hle::settings::toast_painter`) at the place the player picked
//!   (`palmline_gpu::overlay::toast`), with a chime through the radio's
//!   sound output (`palmline_radio::clip`) at its own volume. Several within
//!   a moment make one card with their count; the last of all makes one
//!   more, in silver, with its own chime. A card stays [`SHOWN_FOR`] and goes;
//!   nothing of this stays on screen.
//! - **The list** on its key (F10 unless the player picked another) or the
//!   pad's buttons (RB + D-pad Up unless picked otherwise): the whole picture,
//!   drawn as the F1 menu is (`palmline_hle::settings::Sheet`), with the tabs
//!   All, Unlocked and Locked, a search row (Enter, then type), each
//!   achievement with its state, a bar of its progress, its unlock date and
//!   number, and the count. While it is open the game gets no input
//!   (`modkeys::set_menu_open`, as the F2 menu) and stands still as for F1
//!   (`palmline_hle::settings::set_page_open`). The input comes through the
//!   mod menu's handler (`crate::modmenu::on_hit`), which hands it here first.
//! - **F1 › Mods** lists it with its switch (on at once; off: no notice, no
//!   chime, no list, its key back to the game; progress is still kept), and
//!   Mod settings has its settings ([`settings_items`]): the notice (card,
//!   minimal, off), its place, the chime and its volume, the list's key and
//!   pad buttons, and how many achievements the game has. They are kept in
//!   the menu's own file (`palmline_hle::settings::kept`). No variable is
//!   read: every `PALMLINE_` variable not known as one that changes nothing
//!   of the picture starts a new warm manifest of the pipelines.
//! - **Names** are not shipped: a number shows ("Achievement 12") unless the
//!   player put `achievements-names.txt` beside the progress
//!   (`palmline_hle::modules::achievements::names`).
//! - A developer's test: a file `achievements-test.txt` beside the progress
//!   (`1`, a number of seconds, `list`) shows a test notice that long (20 s)
//!   after the first in-game tick, nothing written; with `list` the list
//!   opens 8 s later and closes 12 s after that.
//!
//! The notices, the list and the chimes follow Local Achievements by Kindeeer
//! (github.com/Kindeeer, GPL-3.0-or-later), drawn here in Palmline's menu
//! look; the two chimes are Kindeeer's, made for that mod.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use palmline_gpu::overlay::{self, ToastAt};
use palmline_hle::modules::achievements::{self as data, Got, Raised};
use palmline_hle::modules::gameinput::{self, modkeys::{self, Hit, LIST_PADS}};
use palmline_hle::settings::{self as look, MenuMouse, SheetHit, SheetSize, Toast};
use palmline_modhost::menu::{Builtin, SettingItem};

/// What F1 › Mods and Mod settings name it by.
pub(crate) const ID: &str = "achievements";

/// The switch's key in the menu's own file.
const ON: &str = "achievements";
/// The developer's test file beside the progress.
const TEST_FILE: &str = "achievements-test.txt";
/// The settings' keys in the menu's own file.
const NOTICE: &str = "achievements_notice";
const PLACE: &str = "achievements_place";
const SOUND: &str = "achievements_sound";
const VOLUME: &str = "achievements_volume";
const KEY: &str = "achievements_key";
const PAD: &str = "achievements_pad";
const TOTAL: &str = "achievements_total";

/// The list's key unless the player picked another: F10, which nothing of Palmline's and none of
/// the game's keyboard controls take.
const DEFAULT_KEY: u8 = 0x79;
/// The chime's volume unless picked.
const DEFAULT_VOLUME: u32 = 70;
/// How long a card stays.
const SHOWN_FOR: Duration = Duration::from_secs(5);
/// Unlocks this close together make one card.
const TOGETHER: Duration = Duration::from_millis(400);
/// The most achievements offered as the game's count.
const MOST_TOTAL: u32 = 150;
/// The longest search.
const LONGEST_SEARCH: usize = 40;
/// The places' names in the menu's file, in [`ToastAt::ALL`]'s order.
const PLACES: [&str; 6] = ["top-right", "top-left", "bottom-right", "bottom-left", "top", "bottom"];

/// The notice's look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// The game's own notice, as a message on the phone (`crate::phone`); the card when the game's
    /// notice cannot take it.
    Phone,
    Card,
    Minimal,
    Off,
}

const STYLES: [(Style, &str); 4] = [(Style::Phone, "phone"), (Style::Card, "card"), (Style::Minimal, "minimal"), (Style::Off, "off")];

/// What it runs with now (the menu changes it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wanted {
    on: bool,
    style: Style,
    place: ToastAt,
    sound: bool,
    volume: u32,
    key: u8,
    /// Its index in [`LIST_PADS`]; their count: none.
    pad: usize,
    /// How many the game has; 0: not known.
    total: u32,
}

/// What the notices' thread is given.
enum Event {
    Unlocked(Vec<u32>),
    Test,
}

static WANTED: Mutex<Option<Wanted>> = Mutex::new(None);
/// Held while a notice card shows, by this mod's notices and Palmline Social's
/// (`crate::social`): one card at a time, never one over the other.
pub(crate) static NOTICE_TURN: Mutex<()> = Mutex::new(());
static EVENTS: OnceLock<Mutex<Sender<Event>>> = OnceLock::new();
/// The game ticked in the world at least once (for the test notice).
static TICKED: AtomicBool = AtomicBool::new(false);
static LIST: Mutex<Option<List>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn t(key: &str) -> String {
    palmline_core::i18n::text(key).to_owned()
}

fn tf(key: &str, args: &[&dyn std::fmt::Display]) -> String {
    palmline_core::i18n::format(key, args)
}

fn wanted() -> Option<Wanted> {
    *lock(&WANTED)
}

fn change(f: impl FnOnce(&mut Wanted)) -> Option<Wanted> {
    let mut w = lock(&WANTED);
    let w = w.as_mut()?;
    f(w);
    Some(*w)
}

fn kept(key: &str) -> Option<String> {
    palmline_hle::settings::kept(key)
}

/// Whether a value turns something off: `0`, `off`, `false` or `no`, any case.
fn off(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
}

/// The settings as the menu's file has them.
fn read_wanted() -> Wanted {
    let on = kept(ON).as_deref() != Some("0");
    let style = kept(NOTICE).and_then(|v| STYLES.iter().find(|(_, n)| *n == v).map(|(s, _)| *s)).unwrap_or(Style::Phone);
    let place = kept(PLACE)
        .and_then(|v| PLACES.iter().position(|p| *p == v))
        .and_then(|i| ToastAt::ALL.get(i).copied())
        .unwrap_or_default();
    let key = kept(KEY).and_then(|n| gameinput::key_by_name(&n)).filter(|&vk| vk != modkeys::MENU_KEY).unwrap_or(DEFAULT_KEY);
    let pad = kept(PAD).map_or(0, |n| LIST_PADS.iter().position(|(name, _)| *name == n).unwrap_or(LIST_PADS.len()));
    Wanted {
        on,
        style,
        place,
        sound: kept(SOUND).as_deref() != Some("0"),
        volume: kept(VOLUME).and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_VOLUME).min(100),
        key,
        pad,
        total: kept(TOTAL).and_then(|v| v.parse().ok()).unwrap_or_else(data::default_total).min(MOST_TOTAL),
    }
}

/// The list's key and pad buttons to the input, or none while it is off.
fn apply_keys(w: &Wanted) {
    if w.on {
        modkeys::set_list_keys(w.key, LIST_PADS.get(w.pad).map_or(0, |p| p.1));
    } else {
        modkeys::set_list_keys(0, 0);
    }
}

fn pad_name(pad: usize) -> String {
    LIST_PADS.get(pad).map_or_else(|| t("modmenu.achievements.pad.none"), |p| p.0.to_owned())
}

/// The list's key now, for others' lists of keys taken; none while it is off.
pub(crate) fn key() -> Option<u8> {
    wanted().filter(|w| w.on).map(|w| w.key)
}

/// Reads the settings, takes the title's reports and the list's keys, and starts the notices'
/// thread. Call once before the title runs, after the mod menu (`crate::modmenu::start`), whose
/// handler takes the list's input.
pub fn start() {
    let w = read_wanted();
    *lock(&WANTED) = Some(w);
    data::set_listener(raised);
    // The mod menu's handler hands the list its input; set here too for a run with the mod
    // menu off (`PALMLINE_MOD_MENU=0`). The first one set stays: the same function.
    modkeys::set_handler(crate::modmenu::on_hit);
    apply_keys(&w);
    let (tx, rx) = channel();
    let _ = EVENTS.set(Mutex::new(tx));
    if let Err(e) = std::thread::Builder::new().name("achievements: notices".into()).spawn(move || notices(rx)) {
        tracing::warn!("achievements: no thread for the notices ({e})");
    }
    let progress = data::progress();
    let done = progress.values().filter(|g| g.unlocked()).count();
    tracing::info!(
        "achievements: {}, {} unlocked{}; the list on {} and {}, notices {:?} at {}, chime {}",
        if w.on { "on" } else { "off (F1 > Mods): progress is still kept" },
        done,
        if w.total > 0 { format!(" of {}", w.total) } else { String::new() },
        gameinput::key_name(w.key),
        pad_name(w.pad),
        w.style,
        PLACES[w.place as usize],
        if w.sound { format!("{}%", w.volume) } else { "off".to_owned() },
    );
    if let Some(test) = data::folder().and_then(|d| std::fs::read_to_string(d.join(TEST_FILE)).ok())
        && !off(&test)
    {
        let _ = std::thread::Builder::new().name("achievements: test".into()).spawn(move || test_run(&test));
    }
}

/// After each in-game tick, on the game's update thread.
pub(crate) fn tick() {
    TICKED.store(true, Ordering::Relaxed);
}

/// Whether the game ticked in the world at least once (Palmline Social's test file waits for it).
pub(crate) fn ticked() -> bool {
    TICKED.load(Ordering::Relaxed)
}

/// What a report of the title raised, on the thread that reported it.
fn raised(r: &[Raised]) {
    let ids: Vec<u32> = r.iter().filter_map(|r| if let Raised::Unlocked(id) = r { Some(*id) } else { None }).collect();
    if ids.is_empty() {
        return;
    }
    if let Some(tx) = EVENTS.get() {
        let _ = lock_sender(tx).send(Event::Unlocked(ids));
    }
}

fn lock_sender(tx: &Mutex<Sender<Event>>) -> MutexGuard<'_, Sender<Event>> {
    tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The test file's words: a test notice some seconds after the first in-game tick, and with
/// `list` the list opened and closed after it.
fn test_run(value: &str) {
    let mut secs = 20;
    let mut list = false;
    for part in value.split([',', ' ', '\n', '\r']).map(str::trim) {
        match part.parse::<u64>() {
            Ok(n) if n > 1 && n < 3600 => secs = n,
            _ => list |= part.eq_ignore_ascii_case("list"),
        }
    }
    tracing::info!("achievements: a test notice {secs} s after the first in-game tick{}", if list { ", then the list" } else { "" });
    while !TICKED.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_secs(secs));
    if let Some(tx) = EVENTS.get() {
        let _ = lock_sender(tx).send(Event::Test);
    }
    if list {
        std::thread::sleep(Duration::from_secs(8));
        on_hit(Hit::List, false);
        std::thread::sleep(Duration::from_secs(12));
        if is_open() {
            on_hit(Hit::List, false);
        }
    }
}

// ------------------------------------------------------------------ notices

/// The notices' thread: unlocks close together as one card, then the card for all of them when
/// the last came.
fn notices(rx: Receiver<Event>) {
    // Ready before the first unlock.
    let _ = chime(false);
    while let Ok(first) = rx.recv() {
        let (mut ids, mut test) = (Vec::new(), false);
        let mut take = |e: Event| match e {
            Event::Unlocked(more) => ids.extend(more),
            Event::Test => test = true,
        };
        take(first);
        while let Ok(e) = rx.recv_timeout(TOGETHER) {
            take(e);
        }
        let Some(w) = wanted().filter(|w| w.on) else { continue };
        if test {
            show(&w, test_toast(&w), false);
        }
        if !ids.is_empty() {
            show(&w, unlocked_toast(&w, &ids), false);
            let done = data::progress().values().filter(|g| g.unlocked()).count();
            if w.total > 0 && done >= w.total as usize {
                show(&w, all_toast(&w), true);
            }
        }
    }
}

/// Shows `toast` for [`SHOWN_FOR`] with its chime, as the settings ask.
fn show(w: &Wanted, toast: Toast, all: bool) {
    tracing::info!("achievements: notice \"{}\": {}", toast.kicker, toast.name);
    if w.sound
        && let Some(sound) = chime(all)
    {
        palmline_radio::clip::play(sound, w.volume);
    }
    if w.style == Style::Off {
        std::thread::sleep(Duration::from_millis(1500));
        return;
    }
    if w.style == Style::Phone && on_phone(&toast) {
        std::thread::sleep(SHOWN_FOR + TOGETHER);
        return;
    }
    let toast = Toast { minimal: w.style == Style::Minimal, ..toast };
    let _turn = NOTICE_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    overlay::toast(Some(look::toast_painter(toast)), w.place);
    std::thread::sleep(SHOWN_FOR);
    overlay::toast(None, w.place);
    std::thread::sleep(TOGETHER);
}

/// `toast` as the game's own notice on the phone: its kicker over its name and count; false when
/// the game's notice cannot take it (this build, or its queue full), and the card shows instead.
fn on_phone(toast: &Toast) -> bool {
    let text = if toast.line.is_empty() { toast.name.clone() } else { format!("{} \u{b7} {}", toast.name, toast.line) };
    crate::phone::phone_message(&toast.kicker, &text, None).is_ok()
}

/// The count's line and the part done, for the progress now.
fn count(w: &Wanted, progress: &data::Progress) -> (String, Option<f32>) {
    let done = progress.values().filter(|g| g.unlocked()).count();
    if w.total == 0 {
        return (tf("achievements.count_only", &[&done]), None);
    }
    let total = w.total as usize;
    // Never 100 % before all are done.
    let percent = if done >= total { 100 } else { (done * 100 / total).min(99) };
    (tf("achievements.count", &[&done, &total, &percent]), Some(done.min(total) as f32 / total as f32))
}

fn name_of(names: &std::collections::BTreeMap<u32, data::Named>, id: u32) -> String {
    names.get(&id).map(|n| n.name.trim()).filter(|n| !n.is_empty()).map_or_else(|| tf("achievements.unnamed", &[&id]), str::to_owned)
}

fn unlocked_toast(w: &Wanted, ids: &[u32]) -> Toast {
    let names = data::names(palmline_core::i18n::language());
    let progress = data::progress();
    let (line, part) = count(w, &progress);
    let kicker = if ids.len() == 1 { t("achievements.notice.one") } else { tf("achievements.notice.many", &[&ids.len()]) };
    let name = ids.iter().map(|&id| name_of(&names, id)).collect::<Vec<_>>().join(", ");
    Toast { kicker, name, line, part, ..Toast::default() }
}

fn all_toast(w: &Wanted) -> Toast {
    Toast { kicker: t("achievements.notice.all"), name: tf("achievements.notice.all_name", &[&w.total]), part: Some(1.0), all: true, ..Toast::default() }
}

fn test_toast(w: &Wanted) -> Toast {
    let progress = data::progress();
    let names = data::names(palmline_core::i18n::language());
    let id = (1..=w.total.max(1)).find(|id| !progress.get(id).is_some_and(|g| g.unlocked())).unwrap_or(1);
    let (line, part) = count(w, &progress);
    Toast { kicker: t("achievements.notice.one"), name: tf("achievements.notice.test", &[&name_of(&names, id)]), line, part, ..Toast::default() }
}

/// The chime (`all`: the one for the last of all): the player's own beside the progress
/// (`achievement.wav` / `achievement-platinum.wav`, or `.ogg`) if one reads, else the built-in
/// one. Decoded once.
fn chime(all: bool) -> Option<Arc<[[f32; 2]]>> {
    static SOUNDS: [OnceLock<Option<Arc<[[f32; 2]]>>>; 2] = [OnceLock::new(), OnceLock::new()];
    SOUNDS[usize::from(all)]
        .get_or_init(|| {
            let stem = if all { "achievement-platinum" } else { "achievement" };
            for ext in ["wav", "ogg"] {
                let Some(path) = data::folder().map(|d| d.join(format!("{stem}.{ext}"))) else { break };
                let Ok(bytes) = std::fs::read(&path) else { continue };
                match palmline_radio::clip::decode(bytes, ext) {
                    Ok(sound) => {
                        tracing::info!("achievements: the chime is {}", path.display());
                        return Some(sound);
                    }
                    Err(e) => tracing::warn!("achievements: {} not read ({e}); the built-in chime plays", path.display()),
                }
            }
            let built_in: &[u8] = if all {
                include_bytes!("../assets/achievements/platinum.ogg")
            } else {
                include_bytes!("../assets/achievements/chime.ogg")
            };
            palmline_radio::clip::decode(built_in.to_vec(), "ogg")
                .map_err(|e| tracing::warn!("achievements: the built-in chime not read ({e})"))
                .ok()
        })
        .clone()
}

// ------------------------------------------------------------------ the list

/// An achievement as the list shows it.
#[derive(Clone, Debug)]
struct Item {
    id: u32,
    name: String,
    detail: String,
    got: Got,
}

impl Item {
    /// Its group: unlocked, in progress, locked.
    fn group(&self) -> usize {
        if self.got.unlocked() {
            0
        } else if self.got.percent > 0 {
            1
        } else {
            2
        }
    }
}

/// The list while it is open.
struct List {
    /// All, Unlocked, Locked.
    tab: usize,
    /// The row picked: 0 the search, then the items shown.
    picked: usize,
    query: String,
    /// Characters go to the search.
    searching: bool,
    items: Vec<Item>,
    /// The items shown, by their index in `items`.
    shown_items: Vec<usize>,
    /// What is shown, for the mouse.
    shown: Option<look::Sheet>,
    /// The game's count when it opened.
    total: u32,
}

const TABS: usize = 3;

/// Every achievement known: the game's count from 1, those reported, those named; unlocked first
/// (the newest first), then in progress (the furthest first), then locked, by number.
fn items(total: u32) -> Vec<Item> {
    let progress = data::progress();
    let names = data::names(palmline_core::i18n::language());
    let mut ids: BTreeSet<u32> = (1..=total).collect();
    ids.extend(progress.keys());
    ids.extend(names.keys());
    let mut items: Vec<Item> = ids
        .into_iter()
        .map(|id| Item {
            id,
            name: name_of(&names, id),
            detail: names.get(&id).map(|n| n.detail.clone()).unwrap_or_default(),
            got: progress.get(&id).copied().unwrap_or_default(),
        })
        .collect();
    items.sort_by(|a, b| {
        a.group().cmp(&b.group()).then_with(|| match a.group() {
            0 => b.got.when.cmp(&a.got.when).then(a.id.cmp(&b.id)),
            1 => b.got.percent.cmp(&a.got.percent).then(a.id.cmp(&b.id)),
            _ => a.id.cmp(&b.id),
        })
    });
    items
}

/// Whether `item` is on tab `tab` and matches `query` (its name or its description, any case; a
/// query of digits only is its whole number, so 3 does not find 13 by its shown name).
fn matches(item: &Item, tab: usize, query: &str) -> bool {
    let on_tab = match tab {
        1 => item.got.unlocked(),
        2 => !item.got.unlocked(),
        _ => true,
    };
    let q = query.trim().to_lowercase();
    if let Ok(number) = q.parse::<u32>() {
        return on_tab && item.id == number;
    }
    on_tab && (q.is_empty() || item.name.to_lowercase().contains(&q) || item.detail.to_lowercase().contains(&q))
}

impl List {
    fn new(total: u32) -> List {
        let mut l = List {
            tab: 0,
            picked: 1,
            query: String::new(),
            searching: false,
            items: items(total),
            shown_items: Vec::new(),
            shown: None,
            total,
        };
        l.refilter();
        l
    }

    fn refilter(&mut self) {
        self.shown_items = (0..self.items.len()).filter(|&i| matches(&self.items[i], self.tab, &self.query)).collect();
        self.picked = self.picked.min(self.shown_items.len());
    }

    fn rows(&self) -> usize {
        1 + self.shown_items.len()
    }

    fn item(&self, row: usize) -> Option<&Item> {
        row.checked_sub(1).and_then(|i| self.shown_items.get(i)).map(|&i| &self.items[i])
    }

    fn turn(&mut self, forward: bool) {
        self.tab = (self.tab + if forward { 1 } else { TABS - 1 }) % TABS;
        self.picked = 1;
        self.refilter();
    }

    fn set_searching(&mut self, on: bool) {
        self.searching = on;
        modkeys::set_typing(on);
    }

    /// The menu's actions (bits of `look::UP`, ...); false: it is to close.
    fn act(&mut self, bits: u32) -> bool {
        if self.searching {
            if bits & (look::CONFIRM | look::BACK | look::UP | look::DOWN) != 0 {
                self.set_searching(false);
            }
            if bits & look::DOWN != 0 {
                self.picked = (self.picked + 1).min(self.rows() - 1);
            }
            return true;
        }
        if bits & look::BACK != 0 {
            if self.query.is_empty() {
                return false;
            }
            self.query.clear();
            self.refilter();
        }
        if bits & look::UP != 0 {
            self.picked = self.picked.saturating_sub(1);
        }
        if bits & look::DOWN != 0 {
            self.picked = (self.picked + 1).min(self.rows() - 1);
        }
        if bits & (look::LEFT | look::PREV_PAGE) != 0 {
            self.turn(false);
        }
        if bits & (look::RIGHT | look::NEXT_PAGE) != 0 {
            self.turn(true);
        }
        if bits & look::CONFIRM != 0 && self.picked == 0 {
            self.set_searching(true);
        }
        if bits & look::RESET != 0 && self.picked == 0 && !self.query.is_empty() {
            self.query.clear();
            self.refilter();
        }
        true
    }

    /// A character typed into the search.
    fn typed(&mut self, c: char) {
        if !self.searching {
            return;
        }
        if c == '\u{8}' {
            self.query.pop();
        } else if !c.is_control() && self.query.chars().count() < LONGEST_SEARCH {
            self.query.push(c);
        } else {
            return;
        }
        self.picked = 0;
        self.refilter();
    }

    /// The mouse: a click picks a row (a second click on the search starts it), a tab turns to
    /// it, the wheel moves the pick, the right button goes back. False: it is to close.
    fn mouse(&mut self, hit: SheetHit, what: MenuMouse) -> bool {
        match what {
            MenuMouse::RightDown => return self.act(look::BACK),
            MenuMouse::Wheel(d) if d > 0 => return self.act(look::UP),
            MenuMouse::Wheel(d) if d < 0 => return self.act(look::DOWN),
            MenuMouse::LeftDown => match hit {
                SheetHit::Row(0) if self.picked == 0 => self.set_searching(true),
                SheetHit::Row(i) => {
                    self.set_searching(false);
                    self.picked = i.min(self.rows() - 1);
                }
                SheetHit::Page(p) if p < TABS => {
                    self.tab = p;
                    self.picked = 1;
                    self.refilter();
                }
                _ => {}
            },
            _ => {}
        }
        true
    }

    /// The page as the look draws it.
    fn sheet(&self, key: u8) -> look::Sheet {
        let groups = |g: usize| self.shown_items.iter().filter(|&&i| self.items[i].group() == g).count();
        let mut rows = vec![look::SheetRow {
            label: t("achievements.search"),
            value: if self.searching {
                format!("{}_", self.query)
            } else if self.query.is_empty() {
                t("achievements.search.hint")
            } else {
                self.query.clone()
            },
            dim: !self.searching && self.query.is_empty(),
            ..look::SheetRow::default()
        }];
        let mut headings = Vec::new();
        let mut last_group = None;
        for &i in &self.shown_items {
            let item = &self.items[i];
            let g = item.group();
            if last_group != Some(g) {
                let heading = ["achievements.heading.unlocked", "achievements.heading.progress", "achievements.heading.locked"][g];
                headings.push((rows.len(), tf(heading, &[&groups(g)])));
                last_group = Some(g);
            }
            let value = match g {
                0 if item.got.when > 0 => when_text(item.got.when),
                0 => t("achievements.value.unlocked"),
                1 => format!("{} %", item.got.percent),
                _ => t("achievements.value.locked"),
            };
            rows.push(look::SheetRow {
                label: item.name.clone(),
                value,
                dim: g == 2,
                meter: (g == 1).then_some(item.got.percent),
                ..look::SheetRow::default()
            });
        }
        let (detail_title, detail) = match self.item(self.picked) {
            Some(item) => {
                let mut lines = vec![if item.detail.is_empty() { t("achievements.detail.no_name") } else { item.detail.clone() }];
                lines.push(match item.group() {
                    0 if item.got.when > 0 => tf("achievements.detail.unlocked_at", &[&when_text(item.got.when)]),
                    0 => t("achievements.detail.unlocked"),
                    1 => tf("achievements.detail.progress", &[&item.got.percent]),
                    _ => t("achievements.detail.locked"),
                });
                lines.push(tf("achievements.detail.number", &[&item.id]));
                (item.name.clone(), lines)
            }
            None => {
                let mut lines = vec![t("achievements.search.about")];
                if self.shown_items.is_empty() {
                    lines.push(t("achievements.none"));
                }
                if let Some(dir) = data::folder() {
                    lines.push(tf("achievements.files", &[&dir.display()]));
                }
                (t("achievements.search"), lines)
            }
        };
        let w = Wanted { total: self.total, ..wanted().unwrap_or_else(read_wanted) };
        look::Sheet {
            title: t("achievements.title"),
            closes: tf("achievements.closes", &[&gameinput::key_name(key)]),
            pages: vec![t("achievements.tab.all"), t("achievements.tab.unlocked"), t("achievements.tab.locked")],
            page: self.tab,
            headings,
            rows,
            picked: self.picked,
            detail_title,
            detail,
            hints: t(if self.searching { "achievements.hints.typing" } else { "achievements.hints" }),
            note: None,
            legend: count(&w, &data::progress()).0,
        }
    }

    /// Shows it as it is now.
    fn draw(&mut self, key: u8) {
        let sheet = self.sheet(key);
        if !look::show_sheet_sized(&sheet, SheetSize::Full) {
            tracing::warn!("achievements: the list cannot be painted");
        }
        self.shown = Some(sheet);
    }
}

/// Whether the list is open.
pub(crate) fn is_open() -> bool {
    lock(&LIST).is_some()
}

fn close(list: &mut Option<List>) {
    if list.take().is_some() {
        look::hide_sheet();
        modkeys::set_menu_open(false);
        palmline_hle::settings::set_page_open(false);
    }
}

/// The input, from the mod menu's handler (`crate::modmenu::on_hit`) before it looks at it:
/// true when it was the list's. The list's key and buttons open it (not over the F2 menu,
/// `f2_open`, nor while the mod is off); while it is open everything but a key being bound is
/// its: the menu's actions, the mouse, the characters typed, and F2 or its key, which close it.
pub(crate) fn on_hit(hit: Hit, f2_open: bool) -> bool {
    // Not over Palmline Social's overlay, which takes everything while it is open.
    if hit == Hit::List && crate::social::is_open() {
        return true;
    }
    let mut list = lock(&LIST);
    if list.is_none() {
        if hit != Hit::List {
            return false;
        }
        let Some(w) = wanted().filter(|w| w.on) else { return true };
        if f2_open || look::is_open() {
            return true;
        }
        let mut l = List::new(w.total);
        l.draw(w.key);
        *list = Some(l);
        modkeys::set_menu_open(true);
        palmline_hle::settings::set_page_open(true);
        tracing::info!("achievements: the list opened");
        return true;
    }
    let key = wanted().map_or(DEFAULT_KEY, |w| w.key);
    let Some(l) = list.as_mut() else { return false };
    let keep = match hit {
        Hit::Captured(_) => return false,
        Hit::List | Hit::Menu => false,
        Hit::Slot(_) | Hit::Social => true,
        Hit::Actions(bits) => l.act(bits),
        Hit::Char(c) => {
            l.typed(c);
            true
        }
        Hit::Mouse { at, client, what } => {
            let Some(sheet) = l.shown.as_ref() else { return true };
            let Some((point, output)) = overlay::painted_point((at.0 as f32, at.1 as f32), client) else { return true };
            if what == MenuMouse::Move {
                return true;
            }
            let found = look::sheet_hit(sheet, SheetSize::Full, point, output);
            l.mouse(found, what)
        }
    };
    if keep {
        l.draw(key);
    } else {
        close(&mut list);
        tracing::info!("achievements: the list closed");
    }
    true
}

// ------------------------------------------------------------------ time

/// An unlock time as the player's clock shows it, in the player's language (Palmline Social's
/// times too).
pub(crate) fn when_text(secs: u64) -> String {
    let local = secs as i64 + local_offset();
    let (y, m, d) = data::civil_from_days(local.div_euclid(86_400));
    let s = local.rem_euclid(86_400);
    tf("achievements.date", &[&y, &format!("{m:02}"), &format!("{d:02}"), &format!("{:02}", s / 3600), &format!("{:02}", s / 60 % 60)])
}

/// How far the local clock is from UTC now, in seconds (to the quarter hour).
#[cfg(windows)]
fn local_offset() -> i64 {
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    // SAFETY: plain out structures.
    let (local, utc) = unsafe {
        let (mut l, mut u) = (std::mem::zeroed(), std::mem::zeroed());
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        (l, u)
    };
    let secs = |t: &windows_sys::Win32::Foundation::SYSTEMTIME| {
        data::days_from_civil(i64::from(t.wYear), i64::from(t.wMonth), i64::from(t.wDay)) * 86_400
            + i64::from(t.wHour) * 3600
            + i64::from(t.wMinute) * 60
    };
    ((secs(&local) - secs(&utc)) as f64 / 900.0).round() as i64 * 900
}

#[cfg(not(windows))]
fn local_offset() -> i64 {
    0
}

// ------------------------------------------------------------------ F1 › Mods

/// Its row on the Mods page; none before [`start`].
pub(crate) fn builtin() -> Option<Builtin> {
    let w = wanted()?;
    Some(Builtin {
        id: ID.into(),
        name: t("modmenu.builtin.achievements"),
        on: w.on,
        live: true,
        fixed: None,
        about: vec![tf("modmenu.builtin.achievements.about", &[&gameinput::key_name(w.key), &pad_name(w.pad)])],
    })
}

/// The switch from the Mods page: at once, kept for the next start.
pub(crate) fn set_on(on: bool) -> Option<String> {
    let w = change(|w| w.on = on)?;
    palmline_hle::settings::ask_kept(ON, (!on).then_some("0"));
    apply_keys(&w);
    if !on {
        close(&mut lock(&LIST));
        overlay::toast(None, w.place);
    }
    tracing::info!(
        "achievements: {} (F1 > Mods)",
        if on { "on" } else { "off: no notices, no list, its key is the game's again; progress is still kept" }
    );
    None
}

/// The volumes offered, 0 to 100 by 5.
fn volumes() -> Vec<u32> {
    (0..=20).map(|i| i * 5).collect()
}

/// Keys offered for the list: ones the game's keyboard controls and the car radio leave free
/// (and the one in use), by the names `controls.ini` gives them.
fn list_keys(now: u8) -> Vec<u8> {
    const OFFERED: [u8; 12] = [0x79, 0x7A, 0x7B, 0x2D, 0x24, 0x23, b'J', b'K', b'L', b'U', b'I', b'O'];
    let mut taken: Vec<u8> = gameinput::mouse::bound_keys().into_iter().flat_map(|(_, vks)| vks).collect();
    if let Some(r) = crate::radio::status() {
        taken.push(r.wanted.key);
    }
    let mut keys: Vec<u8> = OFFERED.into_iter().filter(|vk| *vk == now || !taken.contains(vk)).collect();
    if !keys.contains(&now) {
        keys.insert(0, now);
    }
    keys
}

/// The choices of each setting in the player's language, the one chosen and the default.
fn choices(key: &str, w: &Wanted) -> (Vec<String>, usize, usize) {
    let onoff = || vec![t("modmenu.word.off"), t("modmenu.word.on")];
    match key {
        NOTICE => (
            STYLES.iter().map(|(_, n)| t(&format!("modmenu.achievements.notice.{n}"))).collect(),
            STYLES.iter().position(|(s, _)| *s == w.style).unwrap_or(0),
            0,
        ),
        PLACE => (
            PLACES.iter().map(|p| t(&format!("modmenu.achievements.place.{}", p.replace('-', "_")))).collect(),
            w.place as usize,
            0,
        ),
        SOUND => (onoff(), usize::from(w.sound), 1),
        VOLUME => {
            let v = volumes();
            let at = |x: u32| v.iter().enumerate().min_by_key(|(_, y)| y.abs_diff(x)).map_or(0, |(i, _)| i);
            (v.iter().map(|x| format!("{x}%")).collect(), at(w.volume), at(DEFAULT_VOLUME))
        }
        KEY => {
            let keys = list_keys(w.key);
            let names = keys.iter().map(|&k| gameinput::key_name(k)).collect();
            (names, keys.iter().position(|&k| k == w.key).unwrap_or(0), keys.iter().position(|&k| k == DEFAULT_KEY).unwrap_or(0))
        }
        PAD => {
            let mut names: Vec<String> = LIST_PADS.iter().map(|p| p.0.to_owned()).collect();
            names.push(t("modmenu.achievements.pad.none"));
            (names, w.pad.min(LIST_PADS.len()), 0)
        }
        TOTAL => (
            (0..=MOST_TOTAL).map(|n| if n == 0 { t("modmenu.achievements.total.unknown") } else { n.to_string() }).collect(),
            w.total as usize,
            data::default_total() as usize,
        ),
        _ => (Vec::new(), 0, 0),
    }
}

/// Its settings on the Mod settings page, under its own heading: the progress and where it is
/// kept, then each setting (at once).
pub(crate) fn settings_items() -> Vec<SettingItem> {
    use palmline_modhost::menu::{own_choice, own_info};
    let Some(w) = wanted() else { return Vec::new() };
    let heading = t("modmenu.builtin.achievements");
    let (line, _) = count(&w, &data::progress());
    let folder = data::folder().map(|d| d.display().to_string()).unwrap_or_default();
    let mut out = vec![own_info(
        ID,
        &heading,
        "achievements_progress",
        t("modmenu.achievements.progress"),
        tf("modmenu.achievements.progress.about", &[&folder]),
        line,
    )];
    for key in [NOTICE, PLACE, SOUND, VOLUME, KEY, PAD, TOTAL] {
        let (list, chosen, default) = choices(key, &w);
        let name = key.trim_start_matches("achievements_");
        let (label, about) = (t(&format!("modmenu.achievements.{name}")), t(&format!("modmenu.achievements.{name}.about")));
        out.push(own_choice(ID, &heading, key, label, about, list, chosen, default));
    }
    out
}

/// A setting changed on the Mod settings page to the choice `text`: at once, kept in the
/// menu's file when the page's call returns.
pub(crate) fn set_setting(key: &str, text: &str) {
    let Some(w) = wanted() else { return };
    let (list, _, _) = choices(key, &w);
    let Some(at) = list.iter().position(|c| c == text) else { return };
    let kept_as = match key {
        NOTICE => {
            let (style, name) = STYLES[at.min(STYLES.len() - 1)];
            change(|w| w.style = style);
            name.to_owned()
        }
        PLACE => {
            let at = at.min(PLACES.len() - 1);
            change(|w| w.place = ToastAt::ALL[at]);
            PLACES[at].to_owned()
        }
        SOUND => {
            change(|w| w.sound = at == 1);
            if at == 1 { "1" } else { "0" }.to_owned()
        }
        VOLUME => {
            let v = volumes()[at.min(20)];
            change(|w| w.volume = v);
            v.to_string()
        }
        KEY => {
            let vk = list_keys(w.key)[at];
            if let Some(w) = change(|w| w.key = vk) {
                apply_keys(&w);
            }
            gameinput::key_name(vk)
        }
        PAD => {
            if let Some(w) = change(|w| w.pad = at) {
                apply_keys(&w);
            }
            LIST_PADS.get(at).map_or("none", |p| p.0).to_owned()
        }
        TOTAL => {
            change(|w| w.total = at as u32);
            at.to_string()
        }
        _ => return,
    };
    tracing::info!("achievements: {key} = {kept_as} (F1 > Mod settings)");
    palmline_hle::settings::ask_kept(key, Some(&kept_as));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32, percent: u8, when: u64) -> Item {
        Item { id, name: format!("Achievement {id}"), detail: if id == 3 { "Drive far".into() } else { String::new() }, got: Got { percent, when } }
    }

    #[test]
    fn the_search_finds_names_descriptions_and_numbers_on_the_tab() {
        let a = item(3, 100, 5);
        assert!(matches(&a, 0, ""));
        assert!(matches(&a, 1, "drive"));
        assert!(matches(&a, 0, "3"));
        assert!(!matches(&a, 2, ""), "unlocked: not on Locked");
        assert!(!matches(&a, 0, "fly"));
        let b = item(13, 40, 0);
        assert!(matches(&b, 2, "achievement 13"));
        assert!(!matches(&b, 0, "3"), "a number is the whole number");
    }

    #[test]
    fn the_list_walks_tabs_rows_and_the_search() {
        let mut l = List {
            tab: 0,
            picked: 1,
            query: String::new(),
            searching: false,
            items: vec![item(1, 100, 9), item(2, 50, 0), item(3, 0, 0)],
            shown_items: Vec::new(),
            shown: None,
            total: 3,
        };
        l.refilter();
        assert_eq!(l.rows(), 4);
        assert!(l.act(look::DOWN | look::DOWN));
        assert_eq!(l.picked, 2);
        assert!(l.act(look::NEXT_PAGE));
        assert_eq!((l.tab, l.picked, l.rows()), (1, 1, 2), "Unlocked: one");
        assert!(l.act(look::PREV_PAGE) && l.act(look::PREV_PAGE));
        assert_eq!((l.tab, l.rows()), (2, 3), "Locked: two");
        // The search: Enter on its row, then characters; Q is a character then, not a tab.
        l.picked = 0;
        assert!(l.act(look::CONFIRM));
        assert!(l.searching);
        l.typed('3');
        assert_eq!(l.shown_items.len(), 1);
        assert!(l.act(look::PREV_PAGE));
        assert_eq!(l.tab, 2, "no tab while typing");
        l.typed('\u{8}');
        assert_eq!(l.shown_items.len(), 2);
        assert!(l.act(look::CONFIRM));
        assert!(!l.searching);
        l.typed('x');
        assert!(l.query.is_empty(), "not searching: not typed");
        // Esc clears a search first, then closes.
        l.query = "2".into();
        l.refilter();
        assert!(l.act(look::BACK));
        assert!(l.query.is_empty());
        assert!(!l.act(look::BACK));
    }

    #[test]
    fn unlocked_come_first_newest_first_then_the_furthest() {
        let mut v = [item(5, 0, 0), item(4, 100, 10), item(2, 30, 0), item(1, 100, 20), item(3, 60, 0)];
        v.sort_by(|a, b| {
            a.group().cmp(&b.group()).then_with(|| match a.group() {
                0 => b.got.when.cmp(&a.got.when).then(a.id.cmp(&b.id)),
                1 => b.got.percent.cmp(&a.got.percent).then(a.id.cmp(&b.id)),
                _ => a.id.cmp(&b.id),
            })
        });
        assert_eq!(v.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 4, 3, 2, 5]);
    }

    #[test]
    fn the_settings_names_and_values_stay_apart() {
        assert_eq!(PLACES.len(), ToastAt::ALL.len());
        assert_eq!(STYLES.len(), 4);
        assert_eq!(STYLES[0].0, Style::Phone, "the default is the first choice");
        for vk in list_keys(DEFAULT_KEY) {
            let name = gameinput::key_name(vk);
            assert_eq!(gameinput::key_by_name(&name), Some(vk), "{name}");
        }
        assert!(list_keys(b'W').contains(&b'W'), "the key in use");
        assert!(volumes().contains(&DEFAULT_VOLUME));
        assert!(off("Off") && off("0") && !off("1"));
    }
}
