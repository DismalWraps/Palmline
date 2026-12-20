//! What the look's picture shows, read from the menu's state under its lock
//! ([`view`]), so that the painting (at the present, `super::paint`) needs
//! nothing of it.

use palmline_game::settings::When;

use super::super::menu::{BACK, CONFIRM, QUIT, RESET, RESET_ALL, RESTART};
use super::super::{State, extra, menu, scaler, switches};
use super::layout::Hit;
use super::{Button, ControlRow, Item, SAVE_NEXT, TEXTS, buttons, categories, page_view, rows, t, tab_names, text_size, values_of};
use crate::modules::gameinput::mouse;

/// When a row's change takes effect, as the detail says it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Takes {
    /// At once.
    Now,
    /// At the next start.
    NextStart,
    /// At the launcher's next start (it applies the switch itself).
    Launcher,
    /// Not changed here: fixed by the environment or the command line, or set by the launcher.
    Fixed,
}

/// How the look paints, whichever menu it shows: the settings menu's
/// choices, and only theirs. The mod menu (`super::sheet`) takes the same
/// [`style`], so a style chosen for the settings menu is the mod menu's too;
/// a new choice of the look (a palette, say) goes in here and both follow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Style {
    /// How much of the game shows through the panel, in percent.
    pub(super) see: u8,
    /// The text's own scale.
    pub(super) text: f32,
    /// The game's look or the launcher's.
    pub(super) skin: Skin,
}

/// The look's two faces, chosen by the start switch `PALMLINE_MENU_LOOK`
/// (`super::super::switches::MENU_LOOK`, its row in the Display category).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Skin {
    /// As the game's own settings menu looks: a plum gradient with palms, the
    /// tabs along the top turned by Q and E, the rows on the left and the
    /// detail on the right under a centred heading, in a condensed face in
    /// capitals, the keys at the foot. The default (`super::game`).
    #[default]
    Game,
    /// The launcher's colours in a panel in the middle, in Segoe UI, the
    /// categories in a column (`super::paint`'s own).
    Launcher,
}

impl Skin {
    /// The skin a value of the switch names; anything else (none, or a value
    /// this build does not know) is the default.
    pub(super) fn named(value: Option<&str>) -> Skin {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("launcher") => Skin::Launcher,
            _ => Skin::Game,
        }
    }
}

/// The style the settings menu's state asks for; without one (no settings
/// read yet), the defaults and the skin the environment names.
pub(super) fn style(s: Option<&State>) -> Style {
    match s {
        Some(s) => Style {
            see: menu::see(s),
            text: text_size(s).2,
            skin: Skin::named(switches::index_of(switches::MENU_LOOK).and_then(|i| switches::chosen(s, i)).as_deref()),
        },
        None => Style {
            see: menu::SEE_DEFAULT,
            text: 1.0,
            skin: Skin::named(std::env::var(switches::MENU_LOOK).ok().as_deref()),
        },
    }
}

/// A line of the list.
#[derive(Clone, Debug)]
pub(super) enum Line {
    /// A section's heading.
    Heading(String),
    Row(RowView),
}

/// A row of the list as it is shown.
#[derive(Clone, Debug, Default)]
pub(super) struct RowView {
    pub(super) label: String,
    pub(super) value: String,
    /// The value's place among the row's values and how many there are ("2/5"), where the
    /// value is chosen here.
    pub(super) place: Option<(usize, usize)>,
    /// Greyed: of no use in this run, or not changed here.
    pub(super) dim: bool,
    /// Changed, and taken at the next start: marked `*`.
    pub(super) pending: bool,
    /// A thin bar under the label of how much is done, 0 to 100 (an achievement's progress).
    pub(super) meter: Option<u8>,
}

/// The detail on the right: the row picked.
#[derive(Clone, Debug, Default)]
pub(super) struct Detail {
    pub(super) title: String,
    pub(super) about: String,
    /// When a change takes effect, and its words.
    pub(super) takes: Option<(Takes, String)>,
    /// What this run runs with: "now: ...".
    pub(super) now: Option<String>,
    /// Why the row is greyed, or other things to know.
    pub(super) notes: Vec<String>,
    /// The values to choose from, the one chosen marked (shown while choosing).
    pub(super) options: Vec<(String, bool)>,
}

/// A button under the list.
#[derive(Clone, Debug)]
pub(super) struct ButtonView {
    pub(super) word: String,
    pub(super) focused: bool,
}

/// A hint at the game skin's foot: what it does, then its keys, each in its box.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Hint {
    pub(super) word: String,
    pub(super) keys: Vec<String>,
    /// What a click on it does: the menu's actions, as its keys do them (none: nothing).
    pub(super) act: u32,
}

/// The whole picture.
#[derive(Clone, Debug)]
pub(super) struct View {
    pub(super) chinese: bool,
    pub(super) title: String,
    /// The page's own name, the game skin's title ("Settings", "Mods").
    pub(super) heading: String,
    pub(super) closes: String,
    pub(super) categories: Vec<String>,
    pub(super) category: usize,
    pub(super) lines: Vec<Line>,
    /// The line of the row picked; none while the cursor is on the buttons.
    pub(super) picked: Option<usize>,
    /// The row picked's place in the category and how many rows it has.
    pub(super) position: (usize, usize),
    pub(super) detail: Detail,
    /// The value the cursor is on while choosing from the detail's list.
    pub(super) choosing: Option<usize>,
    pub(super) buttons: Vec<ButtonView>,
    pub(super) hints: String,
    /// The game skin's keys at the foot; none: those of `hints`.
    pub(super) foot: Vec<Hint>,
    pub(super) note: Option<String>,
    pub(super) legend: String,
    pub(super) version: String,
    /// Asking whether to reset the category: its title, text and the yes and no words.
    pub(super) ask_reset: Option<[String; 4]>,
    pub(super) style: Style,
    /// Where the wheel or the scroll bar scrolled the list; none: the row
    /// picked is in sight.
    pub(super) scroll: Option<f32>,
    /// What the mouse is over.
    pub(super) hover: Option<Hit>,
    /// The last input came from a pad: the game skin names its buttons (LB/RB on the tabs).
    pub(super) pad: bool,
    /// A small panel at the top left with the game around it (the mod menu's pages that act in
    /// the game, `super::sheet::Size::Compact`), not the whole picture.
    pub(super) compact: bool,
}

fn button_word(b: Button) -> &'static str {
    t(match b {
        Button::Close => "look.button.close",
        Button::SaveNext => "look.button.save_next",
        Button::Restart => "look.button.restart",
        Button::Quit => "look.button.quit",
    })
}

fn button_about(b: Button) -> &'static str {
    t(match b {
        Button::Close => "look.button.close.about",
        Button::SaveNext => "look.button.save_next.about",
        Button::Restart => "look.button.restart.about",
        Button::Quit => "look.button.quit.about",
    })
}

fn heap_name(mb: Option<u32>) -> String {
    match mb {
        Some(mb) if mb != extra::DRIVER_HEAP_MB => format!("{mb} MiB"),
        _ => format!("{} MiB ({})", extra::DRIVER_HEAP_MB, t("look.heap.driver_default")),
    }
}

/// A row's value names, the one it has and when its change takes effect.
struct Row {
    label: String,
    about: String,
    values: Vec<String>,
    at: usize,
    takes: Takes,
    /// What the detail says of when a change takes effect, where it says more than [`takes`]'s
    /// words (why an option waits for the next start).
    takes_words: Option<String>,
    now: Option<String>,
    dim: bool,
    pending: bool,
    notes: Vec<String>,
}

fn row_of(s: &State, item: &Item) -> Row {
    let mut r = Row {
        label: String::new(),
        about: String::new(),
        values: Vec::new(),
        at: 0,
        takes: Takes::Now,
        takes_words: None,
        now: None,
        dim: false,
        pending: false,
        notes: Vec::new(),
    };
    match *item {
        Item::Opt(o) => {
            let opt = &s.opts[o];
            r.label = menu::setting_label(opt.def).to_owned();
            r.about = menu::setting_about(opt.def).to_owned();
            r.values = std::iter::once(opt.display_text(None)).chain((0..opt.def.choices.len()).map(|i| opt.display_text(Some(i)))).collect();
            r.at = menu::index(opt.wanted);
            match (&opt.env, opt.def.env) {
                (Some((text, _)), Some(var)) => {
                    r.values = vec![text.clone()];
                    r.at = 0;
                    r.takes = Takes::Fixed;
                    r.dim = true;
                    r.notes.push(palmline_core::i18n::format("menu.effect.env", &[&var, text]));
                }
                _ => {
                    let when = opt.when(s.live);
                    r.takes = if matches!(when, When::Now | When::Reset) { Takes::Now } else { Takes::NextStart };
                    // Why it waits for the next start, in the player's language.
                    if matches!(when, When::Start(_)) {
                        r.takes_words = Some(super::super::file::when_localized(when));
                    }
                    r.pending = opt.wanted != opt.running && r.takes == Takes::NextStart;
                    r.now = Some(opt.display_text(opt.running));
                    let status = super::super::ours_status(opt.def.target);
                    if !status.is_empty() {
                        r.notes.push(status);
                    }
                }
            }
            if s.manager.is_none() && opt.def.target.in_block() {
                r.notes.push(t("menu.status.no_hooks").to_owned());
            }
            if opt.def.page == palmline_game::settings::Page::Untested {
                r.notes.push(t("menu.page_about.untested").to_owned());
            }
        }
        Item::Switch(i) => {
            let (label, about) = switches::texts(i);
            let (values, at) = switches::values(s, i);
            r.label = label;
            r.about = about;
            r.values = values.into_iter().map(|v| v.shown).collect();
            r.at = at;
            r.takes = match switches::SWITCHES[i].takes {
                switches::Takes::ReadOnly => Takes::Fixed,
                switches::Takes::Launcher => Takes::Launcher,
                _ if switches::takes_now(s, i) => Takes::Now,
                _ => Takes::NextStart,
            };
            r.pending = switches::pending(s, i);
            r.now = (r.takes != Takes::Launcher).then(|| switches::running(s, i));
            match switches::unavailable(s, i) {
                Some(why) => {
                    r.dim = true;
                    r.notes.push(why);
                }
                None => r.notes.extend(switches::notes(s, i)),
            }
            // Where the switch is kept (`palmline-start.ini`).
            if let Some(path) = s.start.path() {
                r.notes.push(palmline_core::i18n::format("look.detail.file", &[&path.display().to_string()]));
            }
            r.dim |= r.takes == Takes::Fixed;
        }
        Item::Start(i) => {
            let o = &extra::STARTS[i];
            r.label = t(&format!("look.start.{}.label", o.key)).to_owned();
            r.about = t(&format!("look.start.{}.about", o.key)).to_owned();
            r.values = o.values.iter().map(|v| extra::name(v.1).to_owned()).collect();
            let at = extra::selection(s, i);
            r.at = at.index;
            // A value between the presets (the mouse's sensitivity set by its keys) is shown as it is.
            if let Some(custom) = at.custom {
                r.now = Some(custom.to_string());
            }
            r.takes = if extra::live_now(o) { Takes::Now } else { Takes::NextStart };
            if extra::fixed(i) {
                r.takes = Takes::Fixed;
                r.dim = true;
                r.notes.push(palmline_core::i18n::format("look.start.fixed_by", &[&o.first.unwrap_or("")]));
            }
        }
        Item::Control(row) => {
            let (label, value, tag, about) = menu::control_row_info(row);
            r.label = label.to_owned();
            r.about = about.to_owned();
            r.takes = match tag {
                "env" => Takes::Fixed,
                "restart" => Takes::NextStart,
                _ => Takes::Now,
            };
            r.pending = tag == "restart";
            r.dim = tag == "env";
            match row {
                ControlRow::Bind(i) => {
                    r.values = vec![value];
                    if menu::rebinding(s) == Some(i) {
                        r.values = vec![t("controls.rebind.press").to_owned()];
                    }
                    r.notes.push(palmline_core::i18n::format("controls.rebind.default", &[&default_key(mouse::profile(), i)]));
                    r.notes.push(t("controls.rebind.how").to_owned());
                }
                ControlRow::ResetDefaults => {
                    r.values = vec![t("look.controls.reset_value").to_owned()];
                }
                _ => {
                    let n = menu::control_choice_count(row);
                    r.values = (0..n).map(|k| menu::control_edit_choice_text(row, k)).collect();
                    r.at = menu::control_current_edit_idx(row);
                    if r.values.get(r.at) != Some(&value) && !r.values.is_empty() {
                        r.now = Some(value);
                    }
                }
            }
            r.notes.push(palmline_core::i18n::format("controls.file", &[&mouse::controls_path().display().to_string()]));
        }
        Item::See => {
            r.label = t("look.see.label").to_owned();
            r.about = t("look.see.about").to_owned();
            r.values = menu::SEES.iter().map(|v| format!("{v} %")).collect();
            r.at = menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0);
        }
        Item::Text => {
            r.label = t("look.text.label").to_owned();
            r.about = t("look.text.about").to_owned();
            r.values = TEXTS.iter().map(|x| t(x.1).to_owned()).collect();
            r.at = TEXTS.iter().position(|x| x.0 == text_size(s).0).unwrap_or(0);
        }
        Item::Heap => {
            let read = extra::heap();
            let asked = extra::asked();
            r.label = t("look.heap.label").to_owned();
            r.about = t("look.heap.about").to_owned();
            let sizes = extra::heaps();
            r.values = sizes.iter().map(|&mb| heap_name(Some(mb))).collect();
            r.at = sizes.iter().position(|&mb| mb == asked.unwrap_or_else(extra::heap_now)).unwrap_or(0);
            r.takes = Takes::NextStart;
            r.pending = asked.is_some_and(|a| a != extra::heap_now());
            r.now = Some(read.map_or_else(|| t("look.heap.unknown").to_owned(), heap_name));
            r.dim = read.is_none();
            r.notes.push(t("look.heap.admin").to_owned());
        }
        Item::Recommend => {
            r.label = t("recommend.row.label").to_owned();
            r.about = t("recommend.row.about").to_owned();
            r.values = vec![t("recommend.row.value").to_owned()];
        }
        Item::CloseGame => {
            r.label = t("look.quit.label").to_owned();
            r.about = t("look.quit.about").to_owned();
            r.values = vec![t("look.quit.value").to_owned()];
        }
        Item::Export | Item::Import => {
            let export = *item == Item::Export;
            r.label = t(if export { "look.share.export.label" } else { "look.share.import.label" }).to_owned();
            r.about = if export {
                palmline_core::i18n::format("look.share.export.about", &[&super::super::share::FILE_NAME])
            } else {
                t("look.share.import.about").to_owned()
            };
            r.values = vec![t(if export { "look.share.export.value" } else { "look.share.import.value" }).to_owned()];
            r.notes.push(t("look.share.effect").to_owned());
        }
    }
    size_row(s, item, &mut r);
    r
}

/// The key control `i` has by default under `profile`: the profile's own where it sets one, else
/// the built-in one; "none" in the player's language.
fn default_key(profile: mouse::Profile, i: usize) -> String {
    let control = mouse::CONTROLS[i];
    let key = mouse::default_hint_text(profile, control.key).unwrap_or_else(|| control.default_text.to_owned());
    if key == "none" { t("controls.unbound").to_owned() } else { key }
}

/// The render-size row (`scaler::size_row`): one name whichever upscaler it is for, the one it
/// is for said, greyed with the game's FidelityFX, and the launcher's render scale named as its
/// default where it is that.
fn size_row(s: &State, item: &Item, r: &mut Row) {
    let own = match *item {
        Item::Opt(o) if s.opts[o].def.key == scaler::OWN_SCALE => Some(o),
        Item::Switch(i) if switches::SWITCHES[i].var == scaler::UPSCALER_SCALE => None,
        _ => return,
    };
    r.label = scaler::size_label();
    let Some(o) = own else {
        r.notes.insert(0, scaler::size_note(s));
        return;
    };
    if let Some(why) = scaler::size_refused(s, o) {
        r.dim = true;
        r.takes = Takes::Fixed;
        r.notes.insert(0, why);
        return;
    }
    r.notes.insert(0, scaler::size_note(s));
    if let (Some(text), Some(first)) = (scaler::own_scale_default(s), r.values.first_mut()) {
        *first = text;
    }
}

/// The words of a row's `takes`.
fn takes_words(takes: Takes) -> String {
    t(match takes {
        Takes::Now => "look.takes.now",
        Takes::NextStart => "look.takes.next",
        Takes::Launcher => "look.takes.launcher",
        Takes::Fixed => "look.takes.fixed",
    })
    .to_owned()
}

/// The button a hint's action stands for, whose text the detail shows while the mouse is on it.
fn button_of(act: u32) -> Option<Button> {
    match act {
        BACK => Some(Button::Close),
        SAVE_NEXT => Some(Button::SaveNext),
        RESTART => Some(Button::Restart),
        QUIT => Some(Button::Quit),
        _ => None,
    }
}

/// The game skin's keys at the foot of the settings menu as it stands, each with what it does,
/// on the keyboard or the pad as the last press came from: the reset question's yes and no, the
/// list's take and back, or else the row's list (where it has one), its default, the category's
/// defaults, and what the launcher skin's buttons do (save for the next start, restart where it
/// is safe, end the game, close). A click on one does what its key does.
pub(super) fn foot(s: &State) -> Vec<Hint> {
    // A page's tab: the page's keys (`super::pages`).
    if let Some(v) = page_view(s) {
        return v.foot;
    }
    let pad = s.menu.look.pad;
    let hint = |word: &str, key: &str, act: u32| Hint { word: word.to_owned(), keys: vec![key.to_owned()], act };
    let (take, back) = if pad { ("A", "B") } else { ("Enter", "Esc") };
    if s.menu.look.ask_reset {
        return vec![hint(t("look.reset.yes"), take, CONFIRM), hint(t("look.reset.no"), back, BACK)];
    }
    if s.menu.look.choosing.is_some() {
        return vec![hint(t("look.foot.select"), take, CONFIRM), hint(t("look.foot.back"), back, BACK)];
    }
    let mut out = Vec::new();
    let cats = categories(s);
    let list = rows(&cats[s.menu.look.tab.min(cats.len() - 1)]);
    let at = s.menu.look.row.get(s.menu.look.tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    if list.get(at).and_then(|item| values_of(s, item)).is_some_and(|(count, _)| count > 2) {
        out.push(hint(t("look.foot.list"), take, CONFIRM));
    }
    out.push(hint(t("look.foot.reset_default"), if pad { "X" } else { t("look.key.space") }, RESET));
    out.push(hint(t("look.foot.reset_category"), if pad { "Y" } else { "F" }, RESET_ALL));
    if !pad {
        out.push(hint(t("look.button.save_next"), "F1", SAVE_NEXT));
    }
    if extra::restart_refused(s).is_none() {
        out.push(hint(t("look.button.restart.value"), if pad { "LS" } else { "R" }, RESTART));
    }
    out.push(hint(t("look.button.quit.value"), if pad { "RS" } else { "X" }, QUIT));
    out.push(hint(t("look.button.close"), back, BACK));
    out
}

/// The play time of this session and of all sessions, as the menu shows it over its foot.
fn playtime(s: &State) -> Option<String> {
    let minutes = s.menu.playtime?;
    let time = |minutes: u64| format!("{}:{:02}", minutes / 60, minutes % 60);
    let total = minutes.total.map_or_else(|| "?".to_owned(), time);
    Some(palmline_core::i18n::format("menu.playtime", &[&time(minutes.session), &total]))
}

/// The line at the foot's right: the play time and Palmline's version.
pub(super) fn version(s: &State) -> String {
    let version = format!("Palmline {}", palmline_core::build::name());
    match playtime(s) {
        Some(time) => format!("{time}   ·   {version}"),
        None => version,
    }
}

/// The picture of the menu as it stands: the recommendation's review while it is open, a page
/// of another part's while its tab is shown, else the category.
pub(super) fn view(s: &State) -> View {
    if let Some(r) = &s.menu.review {
        return super::review::view(s, r);
    }
    if let Some(mut v) = page_view(s) {
        v.version = version(s);
        return v;
    }
    let chinese = palmline_core::i18n::language().starts_with("zh");
    let cats = categories(s);
    let category = s.menu.look.tab.min(cats.len() - 1);
    let list = rows(&cats[category]);
    let at = s.menu.look.row.get(category).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let button = s.menu.look.button;
    let mut lines = Vec::new();
    // The row on each line, for the detail of the row the mouse is over.
    let mut on_line: Vec<Option<Item>> = Vec::new();
    let mut picked = None;
    let mut n = 0;
    for section in &cats[category].sections {
        lines.push(Line::Heading(t(section.title).to_owned()));
        on_line.push(None);
        for item in &section.items {
            if n == at && button.is_none() {
                picked = Some(lines.len());
            }
            n += 1;
            on_line.push(Some(*item));
            let r = row_of(s, item);
            let chosen_here = values_of(s, item).is_some();
            lines.push(Line::Row(RowView {
                value: r.values.get(r.at).cloned().unwrap_or_default(),
                place: (chosen_here && r.values.len() > 1).then_some((r.at + 1, r.values.len())),
                label: r.label,
                dim: r.dim,
                pending: r.pending,
                meter: None,
            }));
        }
    }
    let shown = buttons(s);
    // The detail follows the mouse over a row (not while a value is chosen
    // from the list, or the reset is asked).
    let hovered = match s.menu.look.hover {
        Some(Hit::Line(l) | Hit::Prev(l) | Hit::Next(l))
            if s.menu.look.choosing.is_none() && !s.menu.look.ask_reset =>
        {
            on_line.get(l).copied().flatten()
        }
        _ => None,
    };
    let foot = foot(s);
    // A hint at the foot that stands for a button shows what the button does.
    let hinted = match s.menu.look.hover {
        Some(Hit::Hint(i)) if s.menu.look.choosing.is_none() && !s.menu.look.ask_reset => {
            foot.get(i).and_then(|h| button_of(h.act))
        }
        _ => None,
    };
    let (detail_button, focus) = match (hovered, hinted) {
        (Some(item), _) => (None, Some(item)),
        (None, Some(b)) => (Some(b), None),
        (None, None) => (button.map(|b| shown[b.min(shown.len() - 1)]), list.get(at).copied()),
    };
    let detail = match (detail_button, focus.as_ref()) {
        (Some(b), _) => {
            let mut about = button_about(b).to_owned();
            // Without the restart button, the quit's text says why there is none.
            if let (Button::Quit, Some(why)) = (b, crate::settings::extra::restart_refused(s)) {
                about = format!("{about} {}", t(why));
            }
            Detail { title: button_word(b).to_owned(), about, ..Detail::default() }
        }
        (None, Some(item)) => {
            let r = row_of(s, item);
            let options = if values_of(s, item).is_some() && r.values.len() > 1 {
                r.values.iter().enumerate().map(|(k, v)| (v.clone(), k == r.at)).collect()
            } else {
                Vec::new()
            };
            Detail {
                title: r.label,
                about: r.about,
                takes: Some((r.takes, r.takes_words.unwrap_or_else(|| takes_words(r.takes)))),
                now: r.now.map(|v| palmline_core::i18n::format("look.detail.now", &[&v])),
                notes: r.notes,
                options,
            }
        }
        (None, None) => Detail::default(),
    };
    let pad = s.menu.look.pad;
    View {
        chinese,
        title: t("look.title").to_owned(),
        heading: t("look.title.short").to_owned(),
        closes: t("look.closes").to_owned(),
        categories: tab_names(&cats),
        category,
        lines,
        picked,
        position: (at + 1, list.len()),
        detail,
        choosing: s.menu.look.choosing,
        buttons: shown
            .iter()
            .enumerate()
            .map(|(k, &b)| ButtonView { word: button_word(b).to_owned(), focused: button == Some(k) })
            .collect(),
        hints: t(if s.menu.look.choosing.is_some() {
            if pad { "look.hints.pad.choosing" } else { "look.hints.keys.choosing" }
        } else if pad {
            "look.hints.pad"
        } else {
            "look.hints.keys"
        })
        .to_owned(),
        foot,
        note: s.menu.note.clone(),
        legend: t("look.legend").to_owned(),
        version: version(s),
        ask_reset: s.menu.look.ask_reset.then(|| {
            [t("look.reset.title"), t("look.reset.text"), t("look.reset.yes"), t("look.reset.no")].map(str::to_owned)
        }),
        style: style(Some(s)),
        scroll: s.menu.look.scroll,
        hover: s.menu.look.hover,
        pad,
        compact: false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{State, file::File, menu::Menu, switches::Board};
    use super::*;

    /// A binding's default is the profile's own (Classic and Modern bind sprint differently),
    /// and a key no profile binds is "none" in the player's language.
    #[test]
    fn a_bindings_default_is_the_profiles() {
        use mouse::Profile::{Classic, Custom, Modern};
        let at = |key: &str| mouse::CONTROLS.iter().position(|m| m.key == key).expect("known control");
        let unbound = t("controls.unbound");
        assert!(default_key(Classic, at("sprint")).contains("Space"));
        assert!(default_key(Modern, at("sprint")).contains("Shift"));
        assert!(default_key(Classic, at("enter_vehicle")).contains("F, E"));
        assert_eq!(default_key(Classic, at("interact")), unbound);
        assert_eq!(default_key(Custom, at("walk")), unbound);
    }

    /// An option that waits for the next start says why, in the player's language.
    #[test]
    fn an_option_that_waits_says_why() {
        let def = palmline_game::settings::SETTINGS.iter().find(|d| d.key == "weather_fix").expect("weather_fix");
        let s = State {
            path: std::path::PathBuf::new(),
            file: File::parse(""),
            opts: vec![crate::settings::Opt { def, wanted: None, running: None, queued: None, title: None, env: None }],
            menu: Menu::default(),
            manager: None,
            live: true,
            applied: false,
            start: Default::default(),
        };
        let r = row_of(&s, &Item::Opt(0));
        assert_eq!(r.takes, Takes::NextStart);
        let words = r.takes_words.expect("the reason");
        assert!(words.contains(t("setting.start_reason.weather_hook")), "{words}");
    }

    #[test]
    fn the_skin_is_the_one_the_switch_names() {
        assert_eq!(Skin::default(), Skin::Game, "the game's look by default");
        assert_eq!(Skin::named(None), Skin::Game);
        assert_eq!(Skin::named(Some("game")), Skin::Game);
        assert_eq!(Skin::named(Some("launcher")), Skin::Launcher);
        assert_eq!(Skin::named(Some(" Launcher ")), Skin::Launcher);
        assert_eq!(Skin::named(Some("something newer")), Skin::Game, "an unknown value is the default");
        assert_eq!(style(None).see, menu::SEE_DEFAULT);
    }

    /// The menu's look is the start switch `PALMLINE_MENU_LOOK`, kept in `palmline-start.ini`:
    /// a change is painted at once, read back at the next start, and "default" is the game's.
    #[test]
    fn the_menu_look_is_kept_in_the_start_file() {
        if std::env::var_os(super::super::super::start_file::VARIABLE).is_some() || std::env::var_os(switches::MENU_LOOK).is_some() {
            return; // set where the tests run: the file or the value is not ours to choose
        }
        let dir = std::env::temp_dir().join(format!("palmline-look-skin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let settings = dir.join("settings.ini");
        let state = || State {
            path: settings.clone(),
            file: File::parse(""),
            opts: Vec::new(),
            menu: Menu::default(),
            manager: None,
            live: false,
            applied: false,
            start: Board::load(&settings),
        };
        let i = switches::index_of(switches::MENU_LOOK).expect("the menu look's switch");
        let mut s = state();
        let first = style(Some(&s)).skin;
        switches::set(&mut s, i, Some("launcher"));
        let chosen = style(Some(&s)).skin;
        let waits = switches::pending(&s, i);
        let next_start = style(Some(&state())).skin;
        let file = std::fs::read_to_string(dir.join("palmline-start.ini")).unwrap_or_default();
        switches::set(&mut s, i, None);
        let back = (style(Some(&s)).skin, style(Some(&state())).skin);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(first, Skin::Game);
        assert_eq!(chosen, Skin::Launcher, "painted in the new look at once");
        assert!(!waits, "nothing waits for the next start");
        assert_eq!(next_start, Skin::Launcher, "read back from the file");
        assert!(file.contains("PALMLINE_MENU_LOOK = launcher") || file.contains("PALMLINE_MENU_LOOK=launcher"), "{file:?}");
        assert_eq!(back, (Skin::Game, Skin::Game), "default again: the game's look");
    }
}
