//! Palmline's look of the settings menu, the game's menu look, in one of two skins (`view::Skin`, the start
//! switch `PALMLINE_MENU_LOOK`): the game's ([`game`], the default: laid out
//! as the game's own settings menu, on an opaque plum ground with palms, the
//! categories as tabs along the top) or the launcher's (a panel in the
//! launcher's colours in the middle of the dimmed game, the categories in a
//! column on the left). Either shows the title, the categories, the rows of
//! the category (name, value, its place among the values and both arrows),
//! what the row picked does on the right, what the buttons do (close, save
//! for the next start, save and restart, save and end the game: buttons in
//! the launcher's, keys at the foot in the game's), the keys, and what the
//! mark `*` means.
//!
//! This file says which category and section a row is in and what pressing
//! a key does to it; the rows' values and what changing them does are the
//! menu's (`super::menu`, `super::switches`, `super::extra`). [`view`] reads
//! what the picture shows, [`paint`] paints it on a [`canvas`] the size of
//! the output, only when something changes; the overlay blends it over the
//! game by each pixel's alpha (`palmline_gpu::overlay::show_painted`). If it
//! cannot be painted the menu closes again (`super::menu`).
//!
//! The mouse ([`on_mouse`]) finds what is under it by [`layout`], the same
//! numbers the painting draws by: it marks what it is over (and the detail
//! shows the row it is over), clicks a category, a row, a row's arrows or a
//! button, scrolls the list with the wheel or the bar, and goes back with the
//! right button or a click outside the panel.
//!
//! [`toast`] paints a short notice in the game skin's look (an achievement unlocked).
//!
//! [`sheet`] draws another menu in this look: the F2 mod menu. [`pages`] are tabs after the
//! categories whose pages another part of Palmline owns: the mod menu's management pages (Mods,
//! Mod hotkeys, Mod settings), drawn as the full sheet is. The recommended settings' review
//! (`super::recommend`) is a page of this look too, drawn over the menu while it is open.
//!
//! The canvas, the colours and the faces are `palmline_gpu::overlay::look`'s, which the cards
//! over the game (the benchmark, the pipelines' progress, the car radio) paint with as well.

mod game;
mod layout;
mod paint;
pub(super) mod pages;
mod review;
pub(super) mod sheet;
pub(super) mod toast;
mod view;

use std::sync::Arc;

/// The canvas the look paints on, shared with the cards over the game (`palmline_gpu::overlay::look`).
use palmline_gpu::overlay::look::canvas;

use palmline_game::settings::Page;

use super::menu::{
    self, BACK, CONFIRM, ControlRow, DOWN, LEFT, MenuMouse, NEXT_PAGE, PREV_PAGE, QUIT, RESET, RESET_ALL, RESTART, RIGHT, UP,
};
use super::scaler::{self, SizeRow};
use super::{State, extra, switches};
use crate::modules::gameinput::mouse;

/// The look's own action, beside the menu's (`super::menu`): the button "save for the next
/// start", which no key but F1 (closing the menu) stands for; a click on its hint does it.
const SAVE_NEXT: u32 = 1 << 24;

/// Where the cursor is.
#[derive(Default)]
pub(super) struct Place {
    tab: usize,
    /// Per category: the row picked (an index into the category's rows).
    row: Vec<usize>,
    /// The cursor is on the buttons under the list: which one.
    button: Option<usize>,
    /// Asking whether to reset the category's options to their defaults.
    ask_reset: bool,
    /// Choosing a value of the row from its list (Enter opened it): the
    /// value the cursor is on.
    pub(super) choosing: Option<usize>,
    /// The last input came from a pad: its buttons are named in the hints.
    pub(super) pad: bool,
    /// A button that asks to be pressed a second time (restart, quit),
    /// pressed once just before.
    armed: Option<Button>,
    /// Where the wheel or the scroll bar scrolled the list (reference
    /// pixels); none: the row picked is kept in sight. A key or a pad's
    /// press, or another category, gives it up.
    scroll: Option<f32>,
    /// What the mouse is over, marked in the picture.
    hover: Option<layout::Hit>,
    /// The scroll bar's thumb is being dragged: how far down the thumb it
    /// was taken (reference pixels).
    drag: Option<f32>,
}

/// A row of a category.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    /// An option of the settings file, by its index in the state's.
    Opt(usize),
    /// A start switch (`palmline-start.ini`), by its index in `switches::SWITCHES`.
    Switch(usize),
    /// One of `super::extra::STARTS`.
    Start(usize),
    /// A row of the controls (`controls.ini`).
    Control(ControlRow),
    /// How much of the game shows through the panel.
    See,
    /// The size of the menu's text.
    Text,
    /// NVIDIA's shader heap.
    Heap,
    /// Writes every F1 setting to a shareable `.ini` (`super::share`).
    Export,
    /// Reads such a file, chosen in a dialog, and applies it.
    Import,
    /// The recommended settings for this PC, reviewed before anything changes
    /// (`super::recommend`).
    Recommend,
    /// Closes the game, on a second press: the end [`Button::Quit`] gives,
    /// as a row of the Menu section.
    CloseGame,
}

/// The buttons under the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Button {
    /// Closes the menu.
    Close,
    /// Closes the menu: every change is in its file already and taken at
    /// the next start (what can be is taken at once).
    SaveNext,
    /// Saves and starts the game again (`super::extra::restart`), on a
    /// second press.
    Restart,
    /// Saves and ends the game as its window's close button does
    /// (`super::extra::save_and_quit`), on a second press.
    Quit,
}

const BUTTONS: [Button; 4] = [Button::Close, Button::SaveNext, Button::Restart, Button::Quit];

/// The buttons shown: the restart only when it is safe (`super::extra::restart_refused`).
fn buttons(s: &State) -> Vec<Button> {
    let restart = super::extra::restart_refused(s).is_none();
    BUTTONS.into_iter().filter(|&b| b != Button::Restart || restart).collect()
}

/// A section of a category: its heading and its rows.
struct Section {
    title: &'static str,
    items: Vec<Item>,
}

/// A category: its name and its sections.
struct Category {
    name: &'static str,
    sections: Vec<Section>,
}

/// The categories, their sections and the rows in them. A row is named by
///
/// * `PALMLINE_...`: a start switch (`super::switches::SWITCHES`);
/// * `+key`: a start option (`super::extra::STARTS`);
/// * `*name`: one of the menu's own rows ([`special`]); [`RENDER_SIZE`], the
///   render-size row of the upscaler chosen (`super::scaler::size_row`);
/// * anything else: an option of the settings file, passed over when there
///   is none by that key or when a start switch reads its variable (the
///   switch's row stands for it).
///
/// The upscaler is one row, `PALMLINE_UPSCALER`'s, and its render size one;
/// the switches and the option they stand for (`PALMLINE_TITLE_UPSCALER`,
/// `PALMLINE_RENDER_SCALE`, `scaling_mode`) have no row of their own.
///
/// Every tested option the layout does not name is put under "Other" in the
/// first category; the untested ones go to the last, "Advanced".
const LAYOUT: &[(&str, &[(&str, &[&str])])] = &[
    (
        "look.cat.picture",
        &[
            (
                "look.section.output",
                &["PALMLINE_RESOLUTION", "PALMLINE_FRAME_RATE", "sync_interval", "+display_mode", "+stretch"],
            ),
            (
                "look.section.render",
                &["PALMLINE_UPSCALER", "*render_size", "taa", "texture_detail", "+graphics_preset"],
            ),
            ("look.section.image", &["gamma", "exposure"]),
            ("look.section.hdr", &["hdr", "hdr_paper_white", "hdr_peak_nits"]),
            ("look.section.effects", &["vignette", "film_grain", "lens_flares"]),
            ("look.section.fov", &["fov_third_on_foot", "fov_third_vehicle", "fov_first_on_foot", "fov_first_vehicle"]),
            ("look.section.blur", &["motion_blur", "motion_blur_limit", "motion_blur_scale"]),
            ("look.section.weather", &["weather_fix"]),
        ],
    ),
    (
        "look.cat.upscaling",
        &[
            (
                "look.section.upscaler",
                &["upscaler_sharpening", "ray_reconstruction", "ray_reconstruction_raw", "PALMLINE_DLSS_PRESET", "PALMLINE_DLSS_PATH", "PALMLINE_XESS_PATH"],
            ),
            (
                "look.section.generation",
                &["PALMLINE_FRAME_GENERATION", "PALMLINE_FRAME_GENERATOR", "+fg_backend", "+mfg_unlocker"],
            ),
            ("look.section.latency", &["PALMLINE_REFLEX", "antilag2"]),
        ],
    ),
    (
        "look.cat.start",
        &[
            ("look.section.console", &["PALMLINE_CONSOLE", "PALMLINE_D3D12_ADAPTER", "PALMLINE_SKIP_INTRO", "PALMLINE_SKIP_PROLOGUE", "PALMLINE_SAFE"]),
            ("look.section.lighting", &["PALMLINE_BVH_BUILDER", "PALMLINE_AMBIENT", "PALMLINE_AMBIENT_AIR"]),
        ],
    ),
    (
        "look.cat.display",
        &[
            ("look.section.window", &["PALMLINE_WINDOW_MAX", "hud_placement", "hud_scale"]),
            (
                "look.section.panels",
                &["PALMLINE_PERF_OVERLAY", "+panel_corner", "+panel_scale", "+panel_opacity", "+panel_color", "+panel_small_detail", "+advisor"],
            ),
            ("look.section.language", &["language"]),
            ("look.section.menu", &["PALMLINE_MENU_LOOK", "PALMLINE_MENU_PAUSE", "*see", "*text", "*export", "*import", "*recommend", "*close_game"]),
            ("look.section.content", &["PALMLINE_NO_NUDITY"]),
        ],
    ),
    (
        "look.cat.controls",
        &[
            ("look.section.mouse", &["*profile", "*enabled", "*sensitivity", "*invert_y", "*wheel_invert"]),
            ("look.section.camera", &["first_person", "*auto_center", "*keyboard_driving"]),
            ("look.section.keys", &["*keys", "*reset_controls"]),
            (
                "look.section.pad",
                &["+controls", "+prompts", "+ds_triggers", "+ds_trigger_strength", "+ds_lightbar", "+ds_haptics", "+haptics_gain", "+ds_speaker", "+ds_speaker_gain", "+ds_police_radio", "+ds_ps5_feel"],
            ),
        ],
    ),
    ("look.cat.memory", &[("look.section.memory", &["+stream_budget", "+card_budget", "*heap", "nvapi_cvv"])]),
];

/// The layout's name of the render-size row.
const RENDER_SIZE: &str = "*render_size";

/// The untested options' sections in the last category, by their keys.
const UNTESTED_SECTIONS: [&str; 4] = ["look.section.quality", "look.section.shadows", "look.section.textures", "look.section.water"];

fn untested_section(key: &str) -> usize {
    if key.contains("shadow") || key.starts_with("rt_") {
        1
    } else if key.starts_with("water") || key.starts_with("volumetrics") {
        3
    } else if key.starts_with("tex_")
        || key.contains("lod")
        || key.contains("texture")
        || key.contains("mip")
        || key.contains("cull")
        || key.contains("decoration")
        || key == "object_detail_distance"
    {
        2
    } else {
        0
    }
}

/// The menu's own rows of the layout (`*name`).
fn special(name: &str) -> Vec<Item> {
    let one = |i: Item| vec![i];
    match name {
        "see" => one(Item::See),
        "text" => one(Item::Text),
        "heap" => one(Item::Heap),
        "export" => one(Item::Export),
        "import" => one(Item::Import),
        "recommend" => one(Item::Recommend),
        "close_game" => one(Item::CloseGame),
        "profile" => one(Item::Control(ControlRow::Profile)),
        "enabled" => one(Item::Control(ControlRow::Enabled)),
        "sensitivity" => one(Item::Control(ControlRow::Sensitivity)),
        "invert_y" => one(Item::Control(ControlRow::InvertY)),
        "wheel_invert" => one(Item::Control(ControlRow::WheelInvert)),
        "auto_center" => one(Item::Control(ControlRow::VehicleAutoCenter)),
        "keyboard_driving" => one(Item::Control(ControlRow::KeyboardDriving)),
        "keys" => (0..mouse::CONTROLS.len()).map(|i| Item::Control(ControlRow::Bind(i))).collect(),
        "reset_controls" => one(Item::Control(ControlRow::ResetDefaults)),
        _ => Vec::new(),
    }
}

/// Whether option `o` is shown by a start switch's row instead of its own.
fn by_switch(s: &State, o: usize) -> bool {
    s.opts[o]
        .def
        .env
        .and_then(switches::index_of)
        .is_some_and(|i| switches::SWITCHES[i].takes == switches::Takes::Option)
}

/// The categories with the rows there are, every option in one of them.
fn categories(s: &State) -> Vec<Category> {
    let find = |key: &str| s.opts.iter().position(|o| o.def.key == key);
    let mut placed: Vec<bool> = (0..s.opts.len()).map(|o| by_switch(s, o)).collect();
    let mut cats: Vec<Category> = LAYOUT
        .iter()
        .map(|(name, sections)| Category {
            name,
            sections: sections
                .iter()
                .map(|(title, keys)| Section {
                    title,
                    items: keys
                        .iter()
                        .flat_map(|&k| {
                            if k == RENDER_SIZE {
                                return match scaler::size_row(s) {
                                    Some(SizeRow::Switch(i)) => vec![Item::Switch(i)],
                                    Some(SizeRow::Opt(o)) => vec![Item::Opt(o)],
                                    None => Vec::new(),
                                };
                            }
                            if k.starts_with("PALMLINE_") {
                                return switches::index_of(k).map(Item::Switch).into_iter().collect();
                            }
                            if let Some(key) = k.strip_prefix('+') {
                                return extra::start(key).map(Item::Start).into_iter().collect();
                            }
                            if let Some(name) = k.strip_prefix('*') {
                                return special(name);
                            }
                            match find(k).filter(|&o| s.opts[o].def.page == Page::Picture && !by_switch(s, o)) {
                                Some(o) => {
                                    placed[o] = true;
                                    vec![Item::Opt(o)]
                                }
                                None => Vec::new(),
                            }
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    // The options on the mod menu's Mod settings page are not the menu's own; the game's render
    // scale is the render-size row's, also while it is not shown.
    for (o, opt) in s.opts.iter().enumerate() {
        if super::ON_MOD_PAGE.contains(&opt.def.key) || opt.def.key == scaler::OWN_SCALE {
            placed[o] = true;
        }
    }
    // Tested options the layout does not name: under "Other" in the first category.
    let other: Vec<Item> = (0..s.opts.len())
        .filter(|&o| !placed[o] && s.opts[o].def.page == Page::Picture)
        .map(Item::Opt)
        .collect();
    cats[0].sections.push(Section { title: "look.section.other", items: other });
    let mut untested: Vec<Vec<Item>> = vec![Vec::new(); UNTESTED_SECTIONS.len()];
    for (o, opt) in s.opts.iter().enumerate() {
        if opt.def.page == Page::Untested && !by_switch(s, o) {
            untested[untested_section(opt.def.key)].push(Item::Opt(o));
        }
    }
    cats.push(Category {
        name: "look.cat.advanced",
        sections: UNTESTED_SECTIONS.iter().zip(untested).map(|(title, items)| Section { title, items }).collect(),
    });
    for c in &mut cats {
        c.sections.retain(|s| !s.items.is_empty());
    }
    cats.retain(|c| !c.sections.is_empty());
    cats
}

fn rows(cat: &Category) -> Vec<Item> {
    cat.sections.iter().flat_map(|s| s.items.iter().copied()).collect()
}

fn t(key: &str) -> &str {
    palmline_core::i18n::text(key)
}

/// The sizes of the menu's text: kept value, message key, scale.
const TEXTS: [(&str, &str, f32); 4] =
    [("small", "look.text.small", 1.0), ("medium", "look.text.medium", 1.12), ("large", "look.text.large", 1.25), ("xlarge", "look.text.xlarge", 1.4)];

fn text_size(s: &State) -> (&'static str, &'static str, f32) {
    let kept = menu::value(s, "text");
    TEXTS.iter().copied().find(|t| Some(t.0) == kept.as_deref()).unwrap_or(TEXTS[0])
}

/// The text size kept in the menu's file, by its name (`small` when none).
pub(super) fn text_name(s: &State) -> &'static str {
    text_size(s).0
}

/// The names of the text sizes, the default first.
pub(super) fn text_names() -> Vec<&'static str> {
    TEXTS.iter().map(|t| t.0).collect()
}

/// How many values a row has and the index of the one it has, in the order
/// the detail lists them; none for a row whose value is not chosen here
/// (fixed by the environment or the command line, of no use in this run,
/// an action).
fn values_of(s: &State, item: &Item) -> Option<(usize, usize)> {
    match *item {
        Item::Opt(o) if s.opts[o].env.is_none() && scaler::size_refused(s, o).is_none() => {
            Some((s.opts[o].def.choices.len() + 1, menu::index(s.opts[o].wanted)))
        }
        Item::Switch(i) if switches::unavailable(s, i).is_none() => {
            let (values, at) = switches::values(s, i);
            Some((values.len(), at))
        }
        Item::Start(i) if !extra::fixed(i) && extra::STARTS[i].key != "graphics_preset" => {
            Some((extra::STARTS[i].values.len(), extra::current(s, i)))
        }
        Item::Control(row) if !matches!(row, ControlRow::Bind(_) | ControlRow::ResetDefaults) && !control_fixed(row) => {
            Some((menu::control_choice_count(row), menu::control_current_edit_idx(row)))
        }
        Item::Text => Some((TEXTS.len(), TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0))),
        Item::Heap => {
            let now = extra::asked().unwrap_or_else(extra::heap_now);
            let sizes = extra::heaps();
            Some((sizes.len(), sizes.iter().position(|&mb| mb == now).unwrap_or(0)))
        }
        Item::See => Some((menu::SEES.len(), menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0))),
        _ => None,
    }
}

/// Whether a controls row is fixed by the environment (`PALMLINE_CONTROLS=pad`).
fn control_fixed(row: ControlRow) -> bool {
    row == ControlRow::Enabled && mouse::controls_mode() == mouse::ControlsMode::Pad
}

/// The index of a row's default among its values, for the reset of the row.
fn default_index(item: &Item) -> Option<usize> {
    match item {
        Item::Opt(_) | Item::Switch(_) | Item::Start(_) | Item::Text => Some(0),
        Item::See => menu::SEES.iter().position(|&v| v == menu::SEE_DEFAULT),
        _ => None,
    }
}

/// The row given its value `to`, an index as [`values_of`] counts.
fn set_to(s: &mut State, item: Item, to: usize) {
    match item {
        Item::Opt(o) => {
            if menu::index(s.opts[o].wanted) != to {
                menu::change(s, o, menu::pick(to));
            }
        }
        Item::Switch(i) => {
            let (values, at) = switches::values(s, i);
            if at != to
                && let Some(v) = values.get(to)
            {
                let text = v.text.clone();
                s.menu.note = Some(switches::set(s, i, text.as_deref()));
            }
        }
        Item::Start(i) => {
            if !extra::selection(s, i).selected(to) {
                extra::set(s, i, to);
            }
        }
        Item::Control(row) => {
            if menu::control_current_edit_idx(row) != to {
                menu::apply_control_edit(s, row, to);
            }
        }
        Item::Text => menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0)),
        Item::Heap => {
            // Only the way back to the driver's default is taken; the size a
            // profile set is shown, never asked for again.
            let now = extra::asked().unwrap_or_else(extra::heap_now);
            if extra::heaps().get(to) == Some(&extra::DRIVER_HEAP_MB)
                && now != extra::DRIVER_HEAP_MB
                && !extra::reset_heap()
            {
                s.menu.note = Some(t("look.heap.refused").to_owned());
            }
        }
        Item::See => menu::set_see(s, menu::SEES[to]),
        Item::Export | Item::Import | Item::Recommend | Item::CloseGame => {}
    }
}

/// Why a row's value cannot be changed here, for the note; none when it can.
fn refused(s: &State, item: &Item) -> Option<String> {
    match *item {
        Item::Opt(o) => s.opts[o]
            .def
            .env
            .filter(|_| s.opts[o].env.is_some())
            .map(|var| palmline_core::i18n::format("menu.note.fixed_by_env", &[&var]))
            .or_else(|| scaler::size_refused(s, o)),
        Item::Switch(i) => switches::unavailable(s, i),
        Item::Start(i) if extra::fixed(i) => Some(t("look.start.fixed").to_owned()),
        Item::Control(row) if control_fixed(row) => Some(t("look.controls.fixed_pad").to_owned()),
        _ => None,
    }
}

/// Palmline's look's share of a press: `act`, the actions pressed or repeating
/// on the keyboard or a pad. The mouse's mark and scroll give way to it.
pub(super) fn act_on(s: &mut State, act: u32) {
    s.menu.look.hover = None;
    s.menu.look.scroll = None;
    s.menu.look.drag = None;
    act_now(s, act);
}

/// What the lines of the category shown are, for the mouse: the same lines the
/// picture shows (`view::view`), in the skin it is painted in, for a picture
/// `size` large.
fn shape(s: &State, size: (u32, u32)) -> layout::Shape {
    if let Some(v) = page_view(s) {
        return sheet::shape_of(&v, layout::Geo::new(size.0, size.1, v.style.text));
    }
    let cats = categories(s);
    let category = s.menu.look.tab.min(cats.len() - 1);
    let list = rows(&cats[category]);
    let at = s.menu.look.row.get(category).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let style = view::style(Some(s));
    let names = tab_names(&cats);
    let game = style.skin == view::Skin::Game;
    let hints = if game {
        let geo = layout::Geo::new(size.0, size.1, style.text);
        game::foot_boxes(&view::foot(s), geo, palmline_core::i18n::language().starts_with("zh"), s.menu.look.pad)
    } else {
        Vec::new()
    };
    let mut shape = layout::Shape {
        skin: style.skin,
        scroll: s.menu.look.scroll,
        categories: categories_where_drawn(&names, category, size, style),
        buttons: if game { 0 } else { buttons(s).len() },
        hints,
        ask: s.menu.look.ask_reset,
        ..layout::Shape::default()
    };
    let mut n = 0;
    for section in &cats[category].sections {
        shape.headings.push(true);
        shape.arrows.push(false);
        for item in &section.items {
            if n == at && s.menu.look.button.is_none() {
                shape.picked = Some(shape.headings.len());
            }
            n += 1;
            shape.headings.push(false);
            shape.arrows.push(values_of(s, item).is_some_and(|(count, _)| count > 1));
        }
    }
    shape
}

/// Each category's box as the picture of `style` draws it: the launcher's
/// column, or the game's tabs (as wide as their names, `game::strip`).
fn categories_where_drawn(names: &[String], shown: usize, size: (u32, u32), style: view::Style) -> Vec<layout::Rect> {
    match style.skin {
        view::Skin::Launcher => (0..names.len()).map(layout::category_box).collect(),
        view::Skin::Game => {
            let geo = layout::Geo::new(size.0, size.1, style.text);
            let chinese = palmline_core::i18n::language().starts_with("zh");
            layout::tab_boxes(&game::strip(names, shown, geo, chinese))
        }
    }
}

/// The tabs' names: the categories', then the [`pages`]'.
fn tab_names(cats: &[Category]) -> Vec<String> {
    cats.iter().map(|c| t(c.name).to_owned()).chain(pages::names()).collect()
}

/// The page of [`pages`] whose tab is shown, by its index among the pages; none on one of the
/// `own` categories.
fn page_tab(s: &State, own: usize) -> Option<usize> {
    s.menu.look.tab.checked_sub(own).filter(|&p| p < pages::names().len())
}

/// The picture while a tab of [`pages`] is shown; none on a category.
fn page_view(s: &State) -> Option<view::View> {
    let cats = categories(s);
    let page = page_tab(s, cats.len())?;
    pages::view(s, cats.iter().map(|c| t(c.name).to_owned()).collect(), page)
}

/// The row (an index into the category's rows) on line `line` of `shape`.
fn row_on_line(shape: &layout::Shape, line: usize) -> usize {
    shape.headings[..line.min(shape.headings.len())].iter().filter(|h| !**h).count()
}

/// What the mouse marks when it is over `hit`.
fn marked(hit: layout::Hit) -> Option<layout::Hit> {
    use layout::Hit;
    match hit {
        Hit::Outside | Hit::Panel => None,
        h => Some(h),
    }
}

/// The mouse over the picture: `what` at `point`, a pixel of the picture
/// painted `size` large. Whether the picture changes.
pub(super) fn on_mouse(s: &mut State, point: (f32, f32), size: (u32, u32), what: MenuMouse) -> bool {
    use layout::Hit;
    if s.menu.review.is_some() {
        return review::on_mouse(s, point, size, what);
    }
    let at = layout::Geo::new(size.0, size.1, text_size(s).2).to_reference(point);
    let was = (s.menu.look.hover, s.menu.look.scroll, s.menu.look.pad);
    s.menu.look.pad = false;
    let shape = shape(s, size);
    let frame = shape.frame();
    let hit = layout::hit(&shape, at);
    match what {
        MenuMouse::Move => {
            if let Some(grab) = s.menu.look.drag {
                s.menu.look.scroll = layout::dragged(&shape, at.1, grab).or(s.menu.look.scroll);
            }
            s.menu.look.hover = marked(hit);
            return (s.menu.look.hover, s.menu.look.scroll, s.menu.look.pad) != was;
        }
        MenuMouse::LeftUp => {
            s.menu.look.drag = None;
            return s.menu.look.pad != was.2;
        }
        MenuMouse::Wheel(delta) => {
            if s.menu.look.choosing.is_some() {
                act_now(s, if delta > 0 { UP } else { DOWN });
                return true;
            }
            if s.menu.look.ask_reset {
                return s.menu.look.pad != was.2;
            }
            // Three rows a notch; the mark follows what is under the pointer now.
            let (_, end, now) = shape.list();
            let to = (now - delta as f32 / 120.0 * 3.0 * frame.row_high).clamp(0.0, layout::max_scroll(frame, end));
            s.menu.look.scroll = Some(to);
            s.menu.look.hover = marked(layout::hit(&self::shape(s, size), at));
            return (s.menu.look.hover, s.menu.look.scroll, s.menu.look.pad) != was;
        }
        MenuMouse::RightDown => {
            s.menu.look.drag = None;
            act_now(s, BACK);
            return true;
        }
        MenuMouse::LeftDown => {}
    }
    s.menu.look.drag = None;
    // A key at the game skin's foot: what the key does.
    if let Hit::Hint(i) = hit {
        if let Some(h) = view::foot(s).get(i) {
            act_now(s, h.act);
        }
        s.menu.look.hover = marked(layout::hit(&self::shape(s, size), at));
        return true;
    }
    // The reset question: yes or no, or back by a click outside.
    if s.menu.look.ask_reset {
        match hit {
            Hit::Yes => act_now(s, CONFIRM),
            Hit::No | Hit::Outside => act_now(s, BACK),
            _ => return s.menu.look.pad != was.2,
        }
        return true;
    }
    // Choosing a value from the list: a click on its row takes it, any other
    // leaves the list (and does what it does), one outside goes back.
    if s.menu.look.choosing.is_some() {
        match hit {
            Hit::Line(l) | Hit::Prev(l) | Hit::Next(l) if shape.picked == Some(l) => {
                act_now(s, CONFIRM);
                return true;
            }
            Hit::Outside => {
                act_now(s, BACK);
                return true;
            }
            _ => s.menu.look.choosing = None,
        }
    }
    let tab = s.menu.look.tab;
    match hit {
        Hit::Outside => act_now(s, BACK),
        Hit::Panel => return (s.menu.look.hover, s.menu.look.scroll, s.menu.look.pad) != was,
        Hit::Category(i) => {
            s.menu.look.tab = i;
            s.menu.look.button = None;
            s.menu.look.scroll = None;
            s.menu.note = None;
        }
        Hit::Line(l) | Hit::Prev(l) | Hit::Next(l) if let Some(page) = page_tab(s, categories(s).len()) => {
            // A page's row: picked, then its arrows, or Enter on a second click.
            let focused = shape.picked == Some(l);
            pages::pick(page, row_on_line(&shape, l));
            match hit {
                Hit::Prev(_) => act_now(s, LEFT),
                Hit::Next(_) => act_now(s, RIGHT),
                _ if focused => act_now(s, CONFIRM),
                _ => {}
            }
        }
        Hit::Line(l) | Hit::Prev(l) | Hit::Next(l) => {
            let row = row_on_line(&shape, l);
            let focused = shape.picked == Some(l);
            s.menu.look.row.resize(s.menu.look.row.len().max(tab + 1), 0);
            s.menu.look.row[tab] = row;
            s.menu.look.button = None;
            s.menu.note = None;
            let cats = categories(s);
            let item = rows(&cats[tab.min(cats.len() - 1)]).get(row).copied();
            match hit {
                Hit::Prev(_) => act_now(s, LEFT),
                Hit::Next(_) => act_now(s, RIGHT),
                // A binding starts listening at once, as Enter does; any
                // other row does what Enter does when it is clicked again.
                _ if matches!(item, Some(Item::Control(ControlRow::Bind(_)))) || focused => act_now(s, CONFIRM),
                _ => {}
            }
        }
        Hit::Button(b) => {
            s.menu.look.button = Some(b);
            act_now(s, CONFIRM);
        }
        Hit::Thumb | Hit::Bar => {
            let (_, end, scroll) = shape.list();
            if let Some((_, (t0, t1))) = layout::bar(frame, end, scroll) {
                // Taken where it was clicked, or by its middle where the track was.
                let grab = if hit == Hit::Thumb { at.1 - t0 } else { (t1 - t0) / 2.0 };
                s.menu.look.scroll = layout::dragged(&shape, at.1, grab);
                s.menu.look.drag = Some(grab);
            }
        }
        Hit::Yes | Hit::No | Hit::Hint(_) => {}
    }
    s.menu.look.hover = marked(layout::hit(&self::shape(s, size), at));
    true
}

/// The actions `act` done in Palmline's look, as a press does them.
fn act_now(s: &mut State, act: u32) {
    let cats = categories(s);
    let n = cats.len() + pages::names().len();
    s.menu.look.row.resize(n, 0);
    s.menu.look.tab = s.menu.look.tab.min(n - 1);
    let tab = s.menu.look.tab;
    // A page's tab: Q and E turn the tabs, Esc closes, the rest is the page's.
    if let Some(page) = page_tab(s, cats.len()) {
        s.menu.note = None;
        s.menu.look.armed = None;
        s.menu.look.button = None;
        s.menu.look.choosing = None;
        s.menu.look.ask_reset = false;
        if act & (PREV_PAGE | NEXT_PAGE) != 0 {
            s.menu.look.tab = if act & PREV_PAGE != 0 { (tab + n - 1) % n } else { (tab + 1) % n };
            s.menu.look.scroll = None;
        } else if act & BACK != 0 {
            menu::close(s);
        } else {
            pages::press(page, act);
            // What the page asked of the menu's own options (the GPS line's on Mod settings).
            super::take_asked(s);
        }
        return;
    }
    let list = rows(&cats[tab]);
    let at = s.menu.look.row[tab].min(list.len().saturating_sub(1));
    let armed = s.menu.look.armed.take();
    s.menu.note = None;
    // Reset the category? Yes or no, nothing else.
    if s.menu.look.ask_reset {
        if act & CONFIRM != 0 {
            for item in &list {
                match *item {
                    Item::Opt(o) if s.opts[o].env.is_none() => menu::change(s, o, None),
                    Item::Switch(i) if switches::is_set(s, i) => {
                        switches::set(s, i, None);
                    }
                    _ => {}
                }
            }
            s.menu.look.ask_reset = false;
        } else if act & BACK != 0 {
            s.menu.look.ask_reset = false;
        }
        return;
    }
    // Choosing from the row's list: up and down move, Enter takes, back leaves.
    if let Some(k) = s.menu.look.choosing {
        let Some((n, _)) = list.get(at).and_then(|i| values_of(s, i)) else {
            s.menu.look.choosing = None;
            return;
        };
        if act & (UP | LEFT) != 0 {
            s.menu.look.choosing = Some((k + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.look.choosing = Some((k + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.look.choosing = None;
            set_to(s, list[at], k);
        } else if act & BACK != 0 {
            s.menu.look.choosing = None;
        }
        return;
    }
    // What the buttons do, by their keys (and the game skin's hints at the foot).
    if act & (SAVE_NEXT | RESTART | QUIT) != 0 {
        let button = if act & RESTART != 0 {
            Button::Restart
        } else if act & QUIT != 0 {
            Button::Quit
        } else {
            Button::SaveNext
        };
        match extra::restart_refused(s) {
            Some(why) if button == Button::Restart => s.menu.note = Some(t(why).to_owned()),
            _ => press(s, button, armed),
        }
        return;
    }
    if act & (PREV_PAGE | NEXT_PAGE) != 0 {
        s.menu.look.tab = if act & PREV_PAGE != 0 { (tab + n - 1) % n } else { (tab + 1) % n };
        s.menu.look.button = None;
        s.menu.look.scroll = None;
        return;
    }
    // The game skin has no buttons under the list (their keys are at the foot): up and down go
    // round the list.
    let game = view::style(Some(s)).skin == view::Skin::Game;
    if game {
        s.menu.look.button = None;
    }
    // On the buttons: left and right move along them, up goes back to the list.
    if let Some(b) = s.menu.look.button {
        let shown = buttons(s);
        let count = shown.len();
        let b = b.min(count - 1);
        if act & LEFT != 0 {
            s.menu.look.button = Some((b + count - 1) % count);
        } else if act & RIGHT != 0 {
            s.menu.look.button = Some((b + 1) % count);
        } else if act & UP != 0 {
            s.menu.look.button = None;
            s.menu.look.row[tab] = list.len().saturating_sub(1);
        } else if act & DOWN != 0 {
            s.menu.look.button = None;
            s.menu.look.row[tab] = 0;
        } else if act & CONFIRM != 0 {
            press(s, shown[b], armed);
        } else if act & BACK != 0 {
            menu::close(s);
        }
        return;
    }
    if act & UP != 0 {
        if at == 0 && game {
            s.menu.look.row[tab] = list.len().saturating_sub(1);
        } else if at == 0 {
            s.menu.look.button = Some(0);
        } else {
            s.menu.look.row[tab] = at - 1;
        }
        return;
    }
    if act & DOWN != 0 {
        if at + 1 >= list.len() && game {
            s.menu.look.row[tab] = 0;
        } else if at + 1 >= list.len() {
            s.menu.look.button = Some(0);
        } else {
            s.menu.look.row[tab] = at + 1;
        }
        return;
    }
    if act & RESET_ALL != 0 {
        s.menu.look.ask_reset = true;
        return;
    }
    if act & BACK != 0 {
        menu::close(s);
        return;
    }
    let Some(&item) = list.get(at) else { return };
    if act & (LEFT | RIGHT | CONFIRM | RESET) == 0 {
        return;
    }
    // The rows that do something rather than hold a value.
    match item {
        Item::Export | Item::Import => {
            if act & CONFIRM != 0 {
                s.menu.note =
                    Some(if item == Item::Export { super::share::export(s) } else { super::share::start_import(s) });
            }
            return;
        }
        Item::Recommend => {
            if act & CONFIRM != 0 {
                super::recommend::open(s);
                s.menu.look.hover = None;
            }
            return;
        }
        Item::CloseGame => {
            if act & CONFIRM != 0 {
                if armed == Some(Button::Quit) {
                    s.menu.note = Some(t("look.button.quit.going").to_owned());
                    extra::close_game();
                } else {
                    s.menu.look.armed = Some(Button::Quit);
                    s.menu.note = Some(t("look.quit.again").to_owned());
                }
            }
            return;
        }
        Item::Control(ControlRow::Bind(i)) => {
            if act & CONFIRM != 0 {
                menu::start_rebind(s, i);
            }
            return;
        }
        Item::Control(ControlRow::ResetDefaults) => {
            if act & CONFIRM != 0 {
                if armed == Some(Button::Close) {
                    // (The reset's own second press: `Close` stands for it.)
                    menu::apply_control_edit(s, ControlRow::ResetDefaults, 1);
                } else {
                    s.menu.look.armed = Some(Button::Close);
                    s.menu.note = Some(t("look.controls.reset_again").to_owned());
                }
            }
            return;
        }
        Item::Start(i) if extra::STARTS[i].key == "graphics_preset" => {
            if act & CONFIRM != 0 {
                extra::toggle_performance_preset(s);
            } else if act & RIGHT != 0 {
                extra::apply_performance_preset(s);
            } else {
                extra::restore_performance_preset(s);
            }
            return;
        }
        _ => {}
    }
    if let Some(why) = refused(s, &item) {
        // Back to its default is still allowed for a switch of no use in this run.
        if act & RESET != 0
            && let Item::Switch(i) = item
            && switches::is_set(s, i)
        {
            s.menu.note = Some(switches::set(s, i, None));
        } else {
            s.menu.note = Some(why);
        }
        return;
    }
    let Some((count, now)) = values_of(s, &item) else { return };
    if act & CONFIRM != 0 && count > 2 {
        s.menu.look.choosing = Some(now);
        return;
    }
    let to = if act & RESET != 0 {
        match default_index(&item) {
            Some(d) => d,
            None => return,
        }
    } else if act & LEFT != 0 {
        (now + count - 1) % count
    } else {
        (now + 1) % count
    };
    set_to(s, item, to);
}

/// A button pressed; `armed`, the button pressed once just before.
fn press(s: &mut State, button: Button, armed: Option<Button>) {
    match button {
        Button::Close => menu::close(s),
        Button::SaveNext => {
            println!("settings       menu: closed; every change is in its file and taken at the next start");
            menu::close(s);
        }
        Button::Restart | Button::Quit if armed != Some(button) => {
            s.menu.look.armed = Some(button);
            s.menu.note = Some(t(if button == Button::Restart { "look.button.restart.again" } else { "look.button.quit.again" }).to_owned());
        }
        Button::Restart => {
            s.menu.note = Some(t("look.button.restart.going").to_owned());
            extra::restart(s);
        }
        Button::Quit => {
            s.menu.note = Some(t("look.button.quit.going").to_owned());
            extra::save_and_quit();
        }
    }
}

/// Shows the menu as it stands in Palmline's look, from the next present on.
/// False if it cannot be (the menu closes again, `super::menu`).
pub(super) fn show(s: &mut State) -> bool {
    if s.opts.is_empty() {
        return false;
    }
    present(view::view(s))
}

/// Shows `v` from the next present on: the settings menu and the mod menu
/// (`sheet`) both come here, so they are painted alike. False if it cannot
/// be painted.
fn present(v: view::View) -> bool {
    // A first painting here, small, tells whether GDI paints at all.
    if paint::paint(&v, 320, 180).is_none() {
        return false;
    }
    palmline_gpu::overlay::show_painted(Arc::new(move |w, h| paint::paint(&v, w, h)));
    true
}

#[cfg(test)]
pub(in crate::settings) mod tests {
    use super::*;

    /// The input store initializes once per process: runs the calling test
    /// again in a child with its own controls file (`ini`) and known
    /// environment defaults, and `check` there.
    pub(in crate::settings) fn with_controls(ini: &[u8], check: impl FnOnce(&mut State, &std::path::Path)) {
        const CHILD: &str = "PALMLINE_TEST_MENU_CONTROLS_CHILD";
        let thread = std::thread::current();
        let test = thread.name().expect("named test");
        let name = test.rsplit("::").next().unwrap();
        let scratch = |pid| std::env::temp_dir().join(format!("palmline-{name}-{pid}"));
        if std::env::var_os(CHILD).is_none() {
            let dir = scratch(std::process::id());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("controls.ini");
            std::fs::write(&path, ini).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, std::process::id().to_string())
                .env("PALMLINE_CONTROLS_INI", &path)
                .env("PALMLINE_MOUSE_SENS", "0.75")
                .env("PALMLINE_MOUSE_INVERT_Y", "1")
                .env("PALMLINE_WHEEL_SCROLL_INVERT", "1")
                .env("PALMLINE_VEHICLE_AUTO_CENTER", "0")
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(dir);
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let parent: u32 = std::env::var(CHILD).unwrap().parse().unwrap();
        let path = scratch(parent).join("controls.ini");
        assert_eq!(mouse::controls_path(), path);
        let mut s = State {
            path: path.with_extension("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(),
            menu: super::super::menu::Menu::default(),
            manager: None,
            live: false,
            applied: false,
            start: Default::default(),
        };
        check(&mut s, &path);
    }

    /// The rows of the Display category's menu section, as their names in the code.
    pub(in crate::settings) fn menu_section_rows(s: &State) -> Vec<String> {
        categories(s)
            .iter()
            .flat_map(|c| c.sections.iter())
            .filter(|x| x.title == "look.section.menu")
            .flat_map(|x| x.items.iter().map(|i| format!("{i:?}")))
            .collect()
    }

    /// The menu section has the rows that were the classic panel's alone: the window mode is in
    /// the picture's output section, the export, import, recommendation and close game here.
    #[test]
    fn what_the_classic_panel_had_is_in_the_look() {
        let keys: Vec<&str> = LAYOUT.iter().flat_map(|(_, sections)| sections.iter().flat_map(|(_, k)| k.iter().copied())).collect();
        for k in ["+display_mode", "*export", "*import", "*recommend", "*close_game"] {
            assert!(keys.contains(&k), "{k}");
        }
        assert!(!keys.iter().any(|k| k.contains("style")), "no choice of another look");
    }

    #[test]
    fn untested_sections() {
        assert_eq!(untested_section("shadow_soft_shadows"), 1);
        assert_eq!(untested_section("rt_local_shadows"), 1);
        assert_eq!(untested_section("water_quality"), 3);
        assert_eq!(untested_section("texture_distance_hd_models"), 2);
        assert_eq!(untested_section("object_detail_distance"), 2);
        assert_eq!(untested_section("lighting_quality"), 0);
    }

    /// Every start switch has its row in one of the categories, once (the
    /// upscaler mode's as the render-size row; the two the upscaler row
    /// stands for none), and each `*name` of the layout is one of the menu's
    /// own rows.
    #[test]
    fn every_switch_has_one_row_and_every_special_row_exists() {
        let mut seen = vec![0; switches::SWITCHES.len()];
        for (_, sections) in LAYOUT {
            for (_, keys) in *sections {
                for k in *keys {
                    if k.starts_with("PALMLINE_") {
                        seen[switches::index_of(k).unwrap_or_else(|| panic!("{k} is no start switch"))] += 1;
                    } else if *k == RENDER_SIZE {
                        seen[switches::index_of(scaler::UPSCALER_SCALE).expect("the upscaler mode")] += 1;
                    } else if let Some(name) = k.strip_prefix('*') {
                        assert!(!special(name).is_empty(), "{k}");
                    } else if let Some(key) = k.strip_prefix('+') {
                        assert!(extra::start(key).is_some(), "{k}");
                    }
                }
            }
        }
        for (sw, n) in switches::SWITCHES.iter().zip(seen) {
            assert_eq!(n, usize::from(!scaler::FOLDED.contains(&sw.var)), "{}", sw.var);
        }
    }

    /// The upscaler section has Ray Reconstruction's row behind the
    /// sharpening, an option of the file, with its texts in every language.
    #[test]
    fn the_upscaler_section_has_the_ray_reconstruction_row_after_the_sharpening() {
        let upscaling = LAYOUT.iter().find(|(c, _)| *c == "look.cat.upscaling").expect("upscaling");
        let rows = upscaling.1.iter().find(|(title, _)| *title == "look.section.upscaler").map(|(_, keys)| *keys);
        let rows = rows.expect("upscaler section");
        assert!(rows.starts_with(&["upscaler_sharpening", "ray_reconstruction", "ray_reconstruction_raw"]), "{rows:?}");
        for option in ["ray_reconstruction", "ray_reconstruction_raw"] {
            assert!(palmline_game::settings::SETTINGS.iter().any(|s| s.key == option), "{option} is no option");
        }
        for key in [
            "setting.ray_reconstruction.label",
            "setting.ray_reconstruction.about",
            "status.rr_off",
            "status.rr_no_rtx",
            "status.rr_no_dlss",
            "status.rr_no_runtime",
            "status.rr_stopped",
            "status.rr_on",
            "status.rr_waiting",
            "setting.ray_reconstruction_raw.label",
            "setting.ray_reconstruction_raw.about",
            "status.rr_raw_waiting",
            "status.rr_raw_no_filter",
            "status.rr_raw_on",
            "status.rr_raw_given_up",
        ] {
            for tag in ["en", "de", "fr", "pl", "tr", "zh-CN", "zh-TW", "es", "pt-BR", "ru", "it"] {
                assert!(palmline_core::i18n::lookup_exact(tag, key).is_some(), "{key} has no {tag} text");
            }
        }
    }

    /// The picture category has the weather fix's row, an option of the file, with its texts.
    #[test]
    fn the_picture_has_the_weather_fix_row_and_it_is_an_option() {
        let picture = LAYOUT.iter().find(|(c, _)| *c == "look.cat.picture").expect("picture");
        let section = picture.1.iter().find(|(title, _)| *title == "look.section.weather").map(|(_, keys)| *keys);
        assert_eq!(section, Some(&["weather_fix"][..]));
        assert!(palmline_game::settings::SETTINGS.iter().any(|s| s.key == "weather_fix"), "weather_fix is no option");
        for key in [
            "look.section.weather",
            "setting.weather_fix.label",
            "setting.weather_fix.about",
            "setting.start_reason.weather_hook",
        ] {
            for tag in ["en", "de", "fr", "pl", "tr", "zh-CN", "zh-TW", "es", "pt-BR", "ru", "it"] {
                assert!(palmline_core::i18n::lookup_exact(tag, key).is_some(), "{key} has no {tag} text");
            }
        }
        let def = palmline_game::settings::SETTINGS.iter().find(|s| s.key == "weather_fix").expect("weather_fix");
        // The row says why it waits for the next start, in the player's language.
        let reason = palmline_core::i18n::text("setting.start_reason.weather_hook");
        assert!(super::super::file::when_localized(def.when).contains(reason));
    }

    /// The picture's render size section starts with the one upscaler row and the one
    /// render-size row: the game's render scale with the game's own upscaler, the upscaler mode
    /// with one of Palmline's. Neither of the two switches the upscaler row stands for has a row,
    /// and there is one render-size row in all the categories.
    #[test]
    fn one_upscaler_row_and_the_render_size_row_that_applies() {
        use palmline_game::settings::SETTINGS;
        let up = switches::index_of(scaler::UPSCALER).expect("upscaler");
        let mode = switches::index_of(scaler::UPSCALER_SCALE).expect("upscaler mode");
        for (name, start, ours) in [("own", "", false), ("ours", "[switches]\nPALMLINE_UPSCALER = fsr\n", true)] {
            let dir = std::env::temp_dir().join(format!("palmline-look-scaler-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("folder");
            std::fs::write(dir.join(super::super::start_file::FILE_NAME), start).expect("start file");
            let path = dir.join("settings.ini");
            let s = State {
                path: path.clone(),
                file: super::super::file::File::parse(""),
                opts: SETTINGS
                    .iter()
                    .map(|def| crate::settings::Opt { def, wanted: None, running: None, queued: None, title: None, env: None })
                    .collect(),
                menu: super::super::menu::Menu::default(),
                manager: None,
                live: false,
                applied: false,
                start: switches::Board::load(&path),
            };
            let own = s.opts.iter().position(|o| o.def.key == scaler::OWN_SCALE).expect("scaling_mode");
            let cats = categories(&s);
            let render = cats[0].sections.iter().find(|x| x.title == "look.section.render").expect("render size");
            let size = if ours { Item::Switch(mode) } else { Item::Opt(own) };
            assert_eq!(&render.items[..2], &[Item::Switch(up), size], "{name}");
            let all: Vec<Item> = cats.iter().flat_map(rows).collect();
            assert_eq!(all.iter().filter(|&&i| i == Item::Switch(mode) || i == Item::Opt(own)).count(), 1, "{name}");
            assert_eq!(all.iter().filter(|&&i| i == Item::Switch(up)).count(), 1, "{name}");
            for var in scaler::FOLDED {
                let i = switches::index_of(var).expect("switch");
                assert!(!all.contains(&Item::Switch(i)), "{name}: {var}");
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The controls category keeps keyboard driving and every key binding.
    #[test]
    fn the_controls_have_keyboard_driving_and_the_keys() {
        let controls = LAYOUT.iter().find(|(c, _)| *c == "look.cat.controls").expect("controls");
        let keys: Vec<&str> = controls.1.iter().flat_map(|(_, k)| k.iter().copied()).collect();
        assert!(keys.contains(&"*keyboard_driving") && keys.contains(&"*keys"));
    }
}
