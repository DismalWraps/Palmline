//! Another menu's page in this look, drawn as the settings menu is, so the
//! menus look alike and this look stays the one place they are painted.
//! The other menu says what a page shows as a [`Sheet`] (plain data, its
//! words already chosen). Its style (`view::Style`: see-through, text size,
//! skin) is the settings menu's, taken the same way, so the two never
//! differ.
//!
//! A sheet comes in two sizes ([`Size`]):
//! - the small panel at the top left with the game around it, as the
//!   game's own quick menus are: the F2 mod menu (`apps/palmline`
//!   `modmenu`), every page of it ([`show_sized`] with [`Size::Compact`]).
//!   Nothing of the settings menu's own state changes. [`hit`] says what of
//!   it is under the mouse. While it shows, the performance panel gives way
//!   to it (`palmline_gpu::overlay::menu_open`).
//! - the whole picture, with the pages in the tabs, the rows in the middle
//!   and the row picked on the right: a tab of the settings menu that
//!   another part of Palmline owns (`super::pages`: the mod menu's
//!   management pages, Mods, Mod hotkeys and Mod settings), under the
//!   settings menu's own title and tabs.

use super::layout::{self, Geo};
use super::present;
use super::view::{Detail, Line, RowView, Skin, Style, View, style};
use crate::settings::state;

/// How large a sheet is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    /// The whole picture, as the settings menu.
    #[default]
    Full,
    /// A small panel at the top left, the game seen around it.
    Compact,
}

/// What of a sheet is under the mouse ([`hit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetHit {
    /// Outside the sheet (the compact panel's, or the bars beside the full one).
    Outside,
    /// On the sheet, on nothing that acts.
    Panel,
    /// A page's tab.
    Page(usize),
    /// A row, by its index in [`Sheet::rows`].
    Row(usize),
    /// A row's arrow `‹` or `›`.
    Prev(usize),
    Next(usize),
    /// A key at the foot, by its place in the hint line.
    Hint(usize),
}

/// A row of a [`Sheet`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetRow {
    pub label: String,
    pub value: String,
    /// Greyed.
    pub dim: bool,
    /// Taken at the next start: marked `*` as in the settings menu.
    pub pending: bool,
    /// Something is wrong with it: marked `!` before its name.
    pub warn: bool,
    /// The value's place among its values and how many there are.
    pub place: Option<(usize, usize)>,
    /// A thin bar under the label of how much is done, 0 to 100 (an achievement's progress).
    pub meter: Option<u8>,
}

/// What another menu shows in this look.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sheet {
    pub title: String,
    /// How it closes, on the right of the title.
    pub closes: String,
    /// Its pages, in the column on the left.
    pub pages: Vec<String>,
    pub page: usize,
    /// Section headings, each before the row of that index.
    pub headings: Vec<(usize, String)>,
    pub rows: Vec<SheetRow>,
    /// The row picked.
    pub picked: usize,
    pub detail_title: String,
    /// The detail's lines: the first as the about text, the rest as notes.
    pub detail: Vec<String>,
    /// The keys, under the list (when there is no note).
    pub hints: String,
    pub note: Option<String>,
    /// The line at the foot.
    pub legend: String,
}

/// The compact panel's line of keys ([`Sheet::hints`]) in the player's language: Enter does
/// `action` (the page's own word, in the player's language; `None`: "select"), Q/E turns the
/// pages, Esc goes back. The words come from the locale catalogs (`look.foot.select`,
/// `look.compact.page`, `look.foot.back`).
pub fn compact_hints(action: Option<&str>) -> String {
    compact_hints_in(palmline_core::i18n::text, action)
}

/// [`compact_hints`] with the words of `t` (a catalog's lookup).
fn compact_hints_in<'a>(t: impl Fn(&'static str) -> &'a str, action: Option<&str>) -> String {
    format!("Enter: {}   Q/E: {}   Esc: {}", action.unwrap_or(t("look.foot.select")), t("look.compact.page"), t("look.foot.back"))
}

/// The line of keys `hints` (the keyboard's keys, as the mod menu writes them) with a pad's
/// buttons in their place, as the settings menu shows them when the pad was used last: Enter is A,
/// Esc B, Space X, Q/E the bumpers LB/RB; the arrows stay (the D-pad, which the menu also takes).
fn pad_hints(hints: &str) -> String {
    let button = |key: &str| match key.trim() {
        "Enter" => "A".to_owned(),
        "Esc" => "B".to_owned(),
        // The German catalog writes the Space key as its own word.
        "Space" | "Leertaste" => "X".to_owned(),
        "Q/E" => "LB/RB".to_owned(),
        "Q" => "LB".to_owned(),
        "E" => "RB".to_owned(),
        other => other.to_owned(),
    };
    hints
        .split("   ")
        .map(|part| match part.split_once(": ") {
            Some((keys, word)) => format!("{}: {word}", keys.split(" or ").map(button).collect::<Vec<_>>().join(" or ")),
            None => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("   ")
}

/// Whether the last press came from a pad, and the look's style, as the settings menu has them.
fn pad_and_style() -> (bool, Style) {
    let s = state();
    (s.as_ref().is_some_and(|s| s.menu.look.pad), style(s.as_ref()))
}

/// Whether the last press in the menus came from a pad, so a page can word its own texts for
/// the pad's buttons as its foot line does.
pub fn pad_used_last() -> bool {
    pad_and_style().0
}

/// The look's picture content of `sheet`, in the settings menu's style, at its full size.
#[cfg(test)]
fn view(sheet: &Sheet, style: Style) -> View {
    view_sized(sheet, style, Size::Full, false)
}

/// The same, at `size`; with the pad's buttons for its keys when `pad`.
pub(super) fn view_sized(sheet: &Sheet, style: Style, size: Size, pad: bool) -> View {
    let mut lines = Vec::new();
    let mut picked = None;
    for (i, row) in sheet.rows.iter().enumerate() {
        for (_, h) in sheet.headings.iter().filter(|(at, _)| *at == i) {
            lines.push(Line::Heading(h.clone()));
        }
        if i == sheet.picked {
            picked = Some(lines.len());
        }
        lines.push(Line::Row(RowView {
            label: if row.warn { format!("! {}", row.label) } else { row.label.clone() },
            value: row.value.clone(),
            place: row.place,
            dim: row.dim,
            pending: row.pending,
            meter: row.meter,
        }));
    }
    let mut detail = sheet.detail.iter();
    View {
        chinese: palmline_core::i18n::language().starts_with("zh"),
        title: sheet.title.clone(),
        heading: sheet.title.clone(),
        closes: sheet.closes.clone(),
        categories: sheet.pages.clone(),
        category: sheet.page.min(sheet.pages.len().saturating_sub(1)),
        lines,
        picked,
        position: (sheet.picked.min(sheet.rows.len().saturating_sub(1)) + 1, sheet.rows.len()),
        detail: Detail {
            title: sheet.detail_title.clone(),
            about: detail.next().cloned().unwrap_or_default(),
            notes: detail.cloned().collect(),
            ..Detail::default()
        },
        choosing: None,
        buttons: Vec::new(),
        hints: if pad { pad_hints(&sheet.hints) } else { sheet.hints.clone() },
        foot: Vec::new(),
        note: sheet.note.clone(),
        legend: sheet.legend.clone(),
        version: format!("Palmline {}", palmline_core::build::name()),
        ask_reset: None,
        style,
        scroll: None,
        hover: None,
        pad,
        compact: size == Size::Compact,
    }
}

/// Shows `sheet` at `size` from the next present on, in place of anything
/// there. False if it cannot be painted.
pub fn show_sized(sheet: &Sheet, size: Size) -> bool {
    let (pad, style) = pad_and_style();
    palmline_gpu::overlay::menu_open(palmline_gpu::overlay::Menu::Mods, true);
    present(view_sized(sheet, style, size, pad))
}

/// Takes the sheet away.
pub fn hide() {
    palmline_gpu::overlay::menu_open(palmline_gpu::overlay::Menu::Mods, false);
    palmline_gpu::overlay::hide();
}

/// What of `sheet`, shown at `size` in a picture `output` large, is at the picture's pixel
/// `point` (as `palmline_gpu::overlay::painted_point` gives it): found by the numbers it is
/// painted by, as the settings menu's mouse finds its parts.
pub fn hit(sheet: &Sheet, size: Size, point: (f32, f32), output: (u32, u32)) -> SheetHit {
    let (pad, style) = pad_and_style();
    hit_in(&view_sized(sheet, style, size, pad), point, output)
}

/// [`hit`] on the view of a sheet.
fn hit_in(v: &View, point: (f32, f32), output: (u32, u32)) -> SheetHit {
    let geo = Geo::new(output.0, output.1, v.style.text);
    let shape = shape_of(v, geo);
    // A line's row: the rows before it.
    let row = |line: usize| v.lines[..line.min(v.lines.len())].iter().filter(|l| matches!(l, Line::Row(_))).count();
    match layout::hit(&shape, geo.to_reference(point)) {
        layout::Hit::Outside => SheetHit::Outside,
        layout::Hit::Category(i) => SheetHit::Page(i),
        layout::Hit::Line(l) => SheetHit::Row(row(l)),
        layout::Hit::Prev(l) => SheetHit::Prev(row(l)),
        layout::Hit::Next(l) => SheetHit::Next(row(l)),
        layout::Hit::Hint(i) => SheetHit::Hint(i),
        _ => SheetHit::Panel,
    }
}

/// What the mouse needs of the picture of `v` in a picture of `geo`, as it is painted.
pub(super) fn shape_of(v: &View, geo: Geo) -> layout::Shape {
    let headings: Vec<bool> = v.lines.iter().map(|l| matches!(l, Line::Heading(_))).collect();
    let arrows = v.lines.iter().map(|l| matches!(l, Line::Row(r) if r.place.is_some_and(|(_, m)| m > 1))).collect();
    let mut shape = layout::Shape { skin: v.style.skin, headings, arrows, picked: v.picked, scroll: v.scroll, ..layout::Shape::default() };
    match v.style.skin {
        Skin::Launcher => {
            shape.categories = (0..v.categories.len()).map(layout::category_box).collect();
            shape.buttons = v.buttons.len();
        }
        Skin::Game if v.compact => {
            let (panel, hints, tabs) = super::game::compact_boxes(v, geo);
            shape.compact = true;
            shape.panel = Some(panel);
            shape.hints = hints;
            shape.categories = tabs;
        }
        Skin::Game => {
            shape.categories = layout::tab_boxes(&super::game::strip(&v.categories, v.category, geo, v.chinese));
            shape.hints = super::game::foot_boxes(&super::game::foot_of(v), geo, v.chinese, v.pad);
        }
    }
    shape
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::view::Skin;
    use super::*;

    /// The mod menu's Mods page as it looks with a few mods, in `style`: for the pictures
    /// (`super::super::paint`'s tests).
    pub(in super::super) fn sample_view(style: Style) -> View {
        let row = |label: &str, value: &str, pending, warn| SheetRow {
            label: label.into(),
            value: value.into(),
            pending,
            warn,
            ..SheetRow::default()
        };
        let sheet = Sheet {
            title: "Mods".into(),
            closes: "F2 or Esc closes".into(),
            pages: vec!["Mods".into(), "Hotkeys".into()],
            page: 0,
            headings: vec![(0, "Mods found, in load order".into())],
            rows: vec![
                row("Speedometer 1.2.0", "on", false, false),
                row("Free camera 0.4.1", "off", true, false),
                row("Traffic density 2.0.0", "quarantined", false, true),
                row("Weather menu 0.9.3", "on", false, false),
            ],
            picked: 1,
            detail_title: "Free camera".into(),
            detail: vec![
                "free_camera (SDK mod), off".into(),
                "Detaches the camera from the player: fly with the mouse and WASD, Alt+Num1 toggles it.".into(),
            ],
            hints: "Up/Down: pick   Enter or Left/Right: on/off   Q/E: page   Esc: close".into(),
            note: None,
            legend: "* taken at the next start".into(),
        };
        view(&sheet, style)
    }

    /// The mod menu's Hotkeys page as it looks with a few slots taken, in `style`.
    pub(in super::super) fn sample_hotkeys(style: Style) -> View {
        // As the mod host's Hotkeys page writes it (`palmline-modhost` `menu.rs`).
        let slot = |n: usize, value: &str, place: usize| SheetRow {
            label: format!("{n}  Alt+Num{n}"),
            value: value.into(),
            place: Some((place, 4)),
            ..SheetRow::default()
        };
        let sheet = Sheet {
            title: "Mods".into(),
            closes: "F2 or Esc closes".into(),
            pages: vec!["Mods".into(), "Hotkeys".into()],
            page: 1,
            headings: vec![(0, "Slots".into())],
            rows: vec![
                slot(1, "Free camera: toggle", 2),
                slot(2, "Weather menu: next weather", 3),
                slot(3, "Speedometer: units", 4),
                slot(4, "none", 1),
                slot(5, "none", 1),
            ],
            picked: 0,
            detail_title: "Slot 1".into(),
            detail: vec!["Key: Alt+Num1".into(), "Runs free_camera.toggle".into()],
            hints: "Left/Right: action   Enter: bind a key   Space: Alt+Num key   Q/E: page   Esc: close".into(),
            note: None,
            legend: "! a key bound twice: both fire".into(),
        };
        view(&sheet, style)
    }

    /// A stand-in for a page that acts in the game (none is written yet): vehicles to spawn, in
    /// the compact panel.
    fn vehicles() -> Sheet {
        let row = |label: &str, value: &str, place| SheetRow { label: label.into(), value: value.into(), place, ..SheetRow::default() };
        Sheet {
            title: "Fahrzeuge".into(),
            closes: "F2 or Esc closes".into(),
            pages: vec!["Sport".into(), "Gelände".into(), "Wasser".into()],
            page: 0,
            headings: Vec::new(),
            rows: vec![
                row("Farbe", "Perlweiß", Some((3, 12))),
                row("Sportwagen", "", None),
                row("Coupé", "", None),
                row("Cabrio", "", None),
                row("Limousine", "", None),
                row("Motorrad", "", None),
                row("Quad", "", None),
                row("Schnellboot", "", None),
            ],
            picked: 2,
            detail_title: "Coupé".into(),
            detail: vec!["Erscheint vor dir, in der gewählten Farbe.".into()],
            // In German, as the rest of the stand-in.
            hints: compact_hints_in(|k| palmline_core::i18n::lookup_exact("de", k).unwrap_or(k), None),
            note: None,
            legend: String::new(),
        }
    }

    /// The compact stand-in page, in `style`: for the pictures.
    pub(in super::super) fn sample_vehicles(style: Style) -> View {
        view_sized(&vehicles(), style, Size::Compact, false)
    }

    /// With the pad used last the keys at the foot are its buttons, as in the settings menu,
    /// in the same places (a click on one still does what its key does); the words stay.
    #[test]
    fn with_a_pad_the_keys_are_its_buttons() {
        let line = "Up/Down: Auswählen   Enter or Left/Right: An/aus   Space: Standard   Q/E: Seite   Esc: Schließen";
        assert_eq!(pad_hints(line), "Up/Down: Auswählen   A or Left/Right: An/aus   X: Standard   LB/RB: Seite   B: Schließen");
        assert_eq!(pad_hints(""), "");
        assert_eq!(pad_hints("Enter: Beitreten   Leertaste: Ablehnen"), "A: Beitreten   X: Ablehnen");
        let style = Style { see: 10, text: 1.0, skin: Skin::Game };
        let keys = |pad| {
            let v = view_sized(&vehicles(), style, Size::Compact, pad);
            assert_eq!(v.pad, pad);
            super::super::game::foot_of(&v).into_iter().map(|h| (h.keys, h.word)).collect::<Vec<_>>()
        };
        let (board, pad) = (keys(false), keys(true));
        assert_eq!(board.iter().map(|(k, _)| k.join(" ")).collect::<Vec<_>>(), ["Enter", "Q E", "Esc"]);
        assert_eq!(pad.iter().map(|(k, _)| k.join(" ")).collect::<Vec<_>>(), ["A", "LB RB", "B"]);
        assert_eq!(board.iter().map(|(_, w)| w).collect::<Vec<_>>(), pad.iter().map(|(_, w)| w).collect::<Vec<_>>());
    }

    /// The compact panel is hit where it is painted: its rows by their index, a value's arrows,
    /// its keys; the game around it is outside. The full sheet's tabs are its pages.
    #[test]
    fn a_sheet_is_hit_where_it_is_painted() {
        let style = Style { see: 10, text: 1.0, skin: Skin::Game };
        let v = sample_vehicles(style);
        assert!(v.compact);
        let output = (1920, 1080);
        let geo = Geo::new(output.0, output.1, 1.0);
        let headings: Vec<bool> = v.lines.iter().map(|l| matches!(l, Line::Heading(_))).collect();
        let (ys, _) = layout::spans(&layout::COMPACT, &headings);
        let at = |x: f32, line: usize| (geo.x(x), geo.y((ys[line].0 + ys[line].1) / 2.0));
        assert_eq!(hit_in(&v, at(150.0, 4), output), SheetHit::Row(4));
        assert_eq!(hit_in(&v, at(layout::COMPACT_PREV, 0), output), SheetHit::Prev(0));
        assert_eq!(hit_in(&v, at(layout::COMPACT_NEXT, 0), output), SheetHit::Next(0));
        assert_eq!(hit_in(&v, at(layout::COMPACT_NEXT, 1), output), SheetHit::Row(1), "no arrows");
        assert_eq!(hit_in(&v, at(1200.0, 4), output), SheetHit::Outside, "the game around it");
        let (panel, hints, tabs) = super::super::game::compact_boxes(&v, geo);
        assert!(panel.3 > ys[7].1 && panel.3 < 900.0, "{panel:?}");
        // Its tabs are its pages, as on the full sheet (before 2026-12-10 they took no click).
        assert_eq!(tabs.len(), 3);
        for (i, t) in tabs.iter().enumerate() {
            assert!(t.2 > t.0, "tab {i} is in the room: {t:?}");
            assert_eq!(hit_in(&v, (geo.x((t.0 + t.2) / 2.0), geo.y((t.1 + t.3) / 2.0)), output), SheetHit::Page(i));
        }
        assert!(tabs[0].2 <= tabs[1].0 && tabs[1].2 <= tabs[2].0, "{tabs:?}");
        assert_eq!(hints.len(), 3);
        let b = hints[2].expect("the last key fits");
        assert_eq!(hit_in(&v, (geo.x((b.0 + b.2) / 2.0), geo.y((b.1 + b.3) / 2.0)), output), SheetHit::Hint(2));
        assert_eq!(hit_in(&v, (geo.x(300.0), geo.y(panel.3 + 20.0)), output), SheetHit::Outside);
        // At 4K the same places.
        let big = (3840, 2160);
        let g = Geo::new(big.0, big.1, 1.0);
        assert_eq!(hit_in(&v, (g.x(150.0), g.y((ys[4].0 + ys[4].1) / 2.0)), big), SheetHit::Row(4));
        // The full sheet: its tabs are its pages, no outside.
        let full = sample_view(style);
        let tabs = layout::tab_boxes(&super::super::game::strip(&full.categories, full.category, geo, false));
        let t = tabs[1];
        assert_eq!(hit_in(&full, (geo.x((t.0 + t.2) / 2.0), geo.y((t.1 + t.3) / 2.0)), output), SheetHit::Page(1));
        assert_eq!(hit_in(&full, (geo.x(1200.0), geo.y(500.0)), output), SheetHit::Panel);
    }

    /// The compact panel's keys say what they do in the player's language, from the catalogs:
    /// no English words in a German menu.
    #[test]
    fn the_compact_keys_are_in_the_players_language() {
        let t = palmline_core::i18n::text;
        assert_eq!(
            compact_hints(None),
            format!("Enter: {}   Q/E: {}   Esc: {}", t("look.foot.select"), t("look.compact.page"), t("look.foot.back"))
        );
        assert!(compact_hints(Some("Spawnen")).starts_with("Enter: Spawnen   Q/E: "));
        for (key, de) in [("look.foot.select", "Auswählen"), ("look.compact.page", "Seite"), ("look.foot.back", "Zurück")] {
            assert_eq!(palmline_core::i18n::lookup_exact("de", key), Some(de), "{key}");
        }
        let foot = super::super::game::foot_of(&sample_vehicles(style(None)));
        let words: Vec<&str> = foot.iter().map(|h| h.word.as_str()).collect();
        assert_eq!(words, ["Auswählen", "Seite", "Zurück"], "the German stand-in in German");
    }

    fn sheet() -> Sheet {
        Sheet {
            title: "Mods".into(),
            pages: vec!["Mods".into(), "Hotkeys".into()],
            page: 1,
            headings: vec![(0, "Slots".into()), (2, "More".into())],
            rows: (0..3).map(|i| SheetRow { label: format!("row {i}"), warn: i == 1, ..SheetRow::default() }).collect(),
            picked: 2,
            detail_title: "Slot 3".into(),
            detail: vec!["Key: Alt+Num3".into(), "a note".into()],
            ..Sheet::default()
        }
    }

    #[test]
    fn rows_and_headings_become_the_looks_lines() {
        let v = view(&sheet(), Style { see: 10, text: 1.0, skin: Skin::Game });
        let kinds: Vec<String> = v
            .lines
            .iter()
            .map(|l| match l {
                Line::Heading(h) => format!("# {h}"),
                Line::Row(r) => r.label.clone(),
            })
            .collect();
        assert_eq!(kinds, ["# Slots", "row 0", "! row 1", "# More", "row 2"]);
        assert_eq!(v.picked, Some(4), "the picked row's line, headings counted");
        assert_eq!(v.position, (3, 3));
        assert_eq!(v.category, 1);
        assert_eq!(v.detail.about, "Key: Alt+Num3");
        assert_eq!(v.detail.notes, ["a note"]);
        assert!(v.buttons.is_empty());
    }

    #[test]
    fn an_empty_sheet_still_makes_a_view() {
        let v = view(&Sheet::default(), style(None));
        assert!(v.lines.is_empty());
        assert_eq!(v.picked, None);
        assert_eq!(v.category, 0);
        if std::env::var_os(crate::settings::switches::MENU_LOOK).is_none() {
            assert_eq!(v.style, Style { see: 10, text: 1.0, skin: Skin::Game }, "the look's defaults before the settings are read");
        }
    }
}
