//! The recommended settings' review (`super::super::recommend`) as a page of the menu's look,
//! drawn in place of the menu while it is open, as the menu's own pages are: its name at the
//! top, the changes under their heading (the option, what it has now and what is recommended;
//! one fixed elsewhere greyed), the advice under its own, the row picked's reason on the right,
//! this PC on the line over the foot, and at the foot the keys: Apply (Enter, A) and Cancel (Esc,
//! B), or Close where nothing would change. In the launcher's skin the two are buttons.
//!
//! The mouse picks a row, clicks a key at the foot (or a button) and scrolls with the wheel; the
//! right button cancels, as Esc does.

use super::super::State;
use super::super::menu::{BACK, CONFIRM, DOWN, MenuMouse, UP};
use super::super::recommend::{self, Review};
use super::layout::{self, Hit};
use super::view::{ButtonView, Detail, Hint, Line, RowView, Skin, View, style};
use super::{marked, row_on_line, sheet, t};

/// The keys at the foot: what each does, its key and the action a click on it does.
fn foot(r: &Review, pad: bool) -> Vec<Hint> {
    let (take, back) = if pad { ("A", "B") } else { ("Enter", "Esc") };
    let hint = |word: &str, key: &str, act: u32| Hint { word: word.to_owned(), keys: vec![key.to_owned()], act };
    if r.can_apply() {
        vec![hint(t("recommend.button.apply"), take, CONFIRM), hint(t("recommend.button.cancel"), back, BACK)]
    } else {
        vec![hint(t("recommend.button.close"), back, BACK)]
    }
}

/// The picture of the review over the menu `s`.
pub(super) fn view(s: &State, r: &Review) -> View {
    let mut lines = vec![Line::Heading(t("recommend.section.changes").to_owned())];
    // The detail of each row, in the order of the rows.
    let mut details = Vec::new();
    if r.changes.is_empty() {
        lines.push(Line::Row(RowView { label: t("recommend.none.short").to_owned(), ..RowView::default() }));
        details.push(Detail { title: t("recommend.title").to_owned(), about: t("recommend.none").to_owned(), ..Detail::default() });
    }
    for c in &r.changes {
        let (from, to) = (recommend::shown(c.line.place, c.line.key, &c.from), recommend::shown(c.line.place, c.line.key, c.line.value));
        let label = recommend::label(c);
        lines.push(Line::Row(RowView { label: label.clone(), value: format!("{from}  →  {to}"), dim: c.fixed.is_some(), ..RowView::default() }));
        let mut notes = vec![palmline_core::i18n::format("recommend.detail.to", &[&to])];
        if let Some(by) = &c.fixed {
            notes.push(palmline_core::i18n::format("recommend.fixed", &[by]));
        }
        details.push(Detail {
            title: label,
            about: t(c.line.why).to_owned(),
            now: Some(palmline_core::i18n::format("look.detail.now", &[&from])),
            notes,
            ..Detail::default()
        });
    }
    if !r.advice.is_empty() {
        lines.push(Line::Heading(t("recommend.section.advice").to_owned()));
        for a in &r.advice {
            lines.push(Line::Row(RowView { label: a.clone(), ..RowView::default() }));
            details.push(Detail {
                title: t("recommend.section.advice").to_owned(),
                about: a.clone(),
                notes: vec![t("recommend.advice").to_owned()],
                ..Detail::default()
            });
        }
    }
    let rows = r.rows();
    let row = r.row.min(rows - 1);
    // The line of row `n`: the rows before it and the headings up to it.
    let line_of = |n: usize| lines.iter().enumerate().filter(|(_, l)| matches!(l, Line::Row(_))).nth(n).map(|(i, _)| i);
    // The detail follows the mouse over a row.
    let shown = match s.menu.look.hover {
        Some(Hit::Line(l)) => lines[..l.min(lines.len())].iter().filter(|l| matches!(l, Line::Row(_))).count().min(rows - 1),
        _ => row,
    };
    let pad = s.menu.look.pad;
    let foot = foot(r, pad);
    let style = style(Some(s));
    View {
        chinese: palmline_core::i18n::language().starts_with("zh"),
        title: t("recommend.title").to_owned(),
        heading: t("recommend.title").to_owned(),
        closes: t("look.closes").to_owned(),
        categories: Vec::new(),
        category: 0,
        picked: line_of(row),
        lines,
        position: (row + 1, rows),
        detail: details.get(shown).cloned().unwrap_or_default(),
        choosing: None,
        buttons: foot.iter().map(|h| ButtonView { word: h.word.clone(), focused: false }).collect(),
        hints: foot.iter().map(|h| format!("{}: {}", h.keys.join("/"), h.word)).collect::<Vec<_>>().join("   "),
        foot,
        note: s.menu.note.clone(),
        legend: r.hardware.clone(),
        version: super::view::version(s),
        ask_reset: None,
        style,
        scroll: None,
        hover: s.menu.look.hover,
        pad,
        compact: false,
    }
}

/// The mouse over the review: `what` at `point` of a picture `size` large. Whether the picture
/// changes.
pub(super) fn on_mouse(s: &mut State, point: (f32, f32), size: (u32, u32), what: MenuMouse) -> bool {
    let Some(r) = s.menu.review.as_ref() else { return false };
    let was = (s.menu.look.hover, s.menu.look.pad);
    s.menu.look.pad = false;
    let v = view(s, r);
    let geo = layout::Geo::new(size.0, size.1, v.style.text);
    let shape = sheet::shape_of(&v, geo);
    let hit = layout::hit(&shape, geo.to_reference(point));
    match what {
        MenuMouse::Move => {
            s.menu.look.hover = marked(hit);
            return (s.menu.look.hover, s.menu.look.pad) != was;
        }
        MenuMouse::LeftUp => return s.menu.look.pad != was.1,
        MenuMouse::Wheel(delta) => recommend::act_on(s, if delta > 0 { UP } else { DOWN }),
        MenuMouse::RightDown => recommend::act_on(s, BACK),
        MenuMouse::LeftDown => match hit {
            Hit::Hint(i) => {
                if let Some(h) = v.foot.get(i) {
                    recommend::act_on(s, h.act);
                }
            }
            Hit::Button(b) => {
                if let Some(h) = v.foot.get(b) {
                    recommend::act_on(s, h.act);
                }
            }
            Hit::Line(l) | Hit::Prev(l) | Hit::Next(l) => {
                if let Some(r) = s.menu.review.as_mut() {
                    r.row = row_on_line(&shape, l).min(r.rows() - 1);
                }
            }
            // Outside the launcher skin's panel: back, as everywhere in the menu.
            Hit::Outside if v.style.skin == Skin::Launcher => recommend::act_on(s, BACK),
            _ => return (s.menu.look.hover, s.menu.look.pad) != was,
        },
    }
    // What is under the pointer now, on the picture as it is after the click.
    s.menu.look.hover = match s.menu.review.as_ref() {
        Some(r) => {
            let v = view(s, r);
            marked(layout::hit(&sheet::shape_of(&v, geo), geo.to_reference(point)))
        }
        None => None,
    };
    true
}

#[cfg(test)]
mod tests {
    use super::super::super::recommend::{Change, Guard, Line as Proposed, Place};
    use super::super::super::{State, file::File, menu::Menu};
    use super::*;

    fn change(key: &'static str, fixed: Option<&str>) -> Change {
        Change {
            line: Proposed { place: Place::Settings, key, value: "quality", guard: Guard::Always, why: "recommend.why.fg_2x", evidence: "" },
            from: "default".to_owned(),
            fixed: fixed.map(str::to_owned),
        }
    }

    fn state() -> State {
        State {
            path: std::path::PathBuf::new(),
            file: File::parse(""),
            opts: Vec::new(),
            menu: Menu::default(),
            manager: None,
            live: false,
            applied: false,
            start: Default::default(),
        }
    }

    /// Each change is a row under its heading with what it has and what is recommended, the
    /// advice rows under theirs, the row picked's reason in the detail, and Apply and Cancel at
    /// the foot; with nothing to apply, Close alone.
    #[test]
    fn the_review_is_a_page_of_the_look() {
        let s = state();
        let r = Review {
            changes: vec![change("upscaler_mode", None), change("texture_detail", Some("PALMLINE_X"))],
            advice: vec!["Keep the page file on an SSD.".to_owned()],
            hardware: "RTX 3080 10 GB".to_owned(),
            row: 1,
        };
        let v = view(&s, &r);
        let rows: Vec<&RowView> = v.lines.iter().filter_map(|l| if let Line::Row(r) = l { Some(r) } else { None }).collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(v.lines.iter().filter(|l| matches!(l, Line::Heading(_))).count(), 2);
        assert!(rows[0].value.contains('→') && !rows[0].dim);
        assert!(rows[1].dim, "a change fixed elsewhere is greyed");
        assert_eq!(v.picked, Some(2), "the second change's line, after the heading");
        assert_eq!(v.detail.about, t("recommend.why.fg_2x"));
        assert!(v.detail.notes.iter().any(|n| n.contains("PALMLINE_X")), "{:?}", v.detail.notes);
        assert_eq!(v.legend, "RTX 3080 10 GB");
        assert_eq!(v.foot.iter().map(|h| h.act).collect::<Vec<_>>(), [CONFIRM, BACK]);
        let none = Review { changes: vec![change("texture_detail", Some("PALMLINE_X"))], advice: Vec::new(), hardware: String::new(), row: 0 };
        assert_eq!(view(&s, &none).foot.iter().map(|h| h.act).collect::<Vec<_>>(), [BACK], "nothing to apply: Close");
        let empty = Review { changes: Vec::new(), advice: Vec::new(), hardware: String::new(), row: 0 };
        let v = view(&s, &empty);
        assert_eq!(v.picked, Some(1));
        assert_eq!(v.detail.about, t("recommend.none"));
    }

    /// The page is painted in the game's skin and the launcher's.
    #[test]
    fn the_review_is_painted() {
        let s = state();
        let r = Review { changes: vec![change("upscaler_mode", None)], advice: vec!["advice".to_owned()], hardware: "PC".to_owned(), row: 0 };
        let mut v = view(&s, &r);
        assert!(super::super::paint::paint(&v, 1920, 1080).is_some());
        v.style.skin = Skin::Launcher;
        assert!(super::super::paint::paint(&v, 1920, 1080).is_some());
    }
}
