//! The look's painting: the [`View`] on a canvas the size of the output, in
//! the skin its style asks for: the game's (`super::game`, the default) or
//! the launcher's, painted here.
//!
//! The launcher skin's layout is that of a 1920 x 1080 reference, scaled and kept in a 16:9
//! area in the middle (`super::layout`, whose numbers the mouse finds its
//! way by too): the game around the panel dimmed, the
//! panel in the launcher's colours (`palmline_gpu::overlay::palette`), see-
//! through as the menu's file asks. The panel holds, from the top: the title
//! and how the menu closes; the categories (left), the list (middle) and the
//! detail (right); the buttons; the note and the keys; the legend of the
//! mark and the version.

use palmline_gpu::overlay::palette::{
    BACKGROUND, BORDER, DIM, FIXED, HEADING, LATER, MARK, NOW, RAISED, RULE, SELECTED, TEXT, VALUE,
};

use super::canvas::{BODY_FACE, Canvas, Font, HEAD_FACE, Rgb};
use super::layout::{
    self, ARROW, ASK, BAR, CATEGORIES, DETAIL, FOOT_MID, FOOT_RULE, Geo, Hit, LIST_BOTTOM, NOTE_MID, PANEL, ROW,
    TITLE_MID, TITLE_RULE, VALUE_COLUMN,
};
use super::view::{Line, Skin, Takes, View};

/// The game around the panel shows this much (0..255 of the dimming's alpha).
const DIMMED: u8 = 150;

/// Sets the pixels of a box to `rgb` with alpha `alpha` (not blended: the
/// ground under the panel).
fn fill(c: &mut Canvas, w: u32, h: u32, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, alpha: u8) {
    let (x0, x1) = ((x0.round().max(0.0) as u32).min(w), (x1.round().max(0.0) as u32).min(w));
    let (y0, y1) = ((y0.round().max(0.0) as u32).min(h), (y1.round().max(0.0) as u32).min(h));
    let px = c.px();
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[rgb[2], rgb[1], rgb[0], alpha.max(1)]);
        }
    }
}

/// The picture of `v` for an output `w` x `h`, in its skin.
pub(super) fn paint(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    match v.style.skin {
        Skin::Game => super::game::paint(v, w, h),
        Skin::Launcher => paint_launcher(v, w, h),
    }
}

/// The launcher skin's picture of `v`.
fn paint_launcher(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    if w < 64 || h < 36 {
        return None;
    }
    let mut c = Canvas::new(w, h, v.chinese)?;
    let geo = Geo::new(w, h, v.style.text);
    let bx = |b: (f32, f32, f32, f32)| (geo.x(b.0), geo.y(b.1), geo.x(b.2), geo.y(b.3));
    let line_t = geo.s(2.0).max(1.0);

    // The game dimmed, the panel over it as see-through as asked.
    fill(&mut c, w, h, (0.0, 0.0, w as f32, h as f32), BACKGROUND, DIMMED);
    let panel_alpha = (255.0 * (1.0 - f32::from(v.style.see) / 100.0)).round() as u8;
    fill(&mut c, w, h, bx(PANEL), BACKGROUND, panel_alpha);
    let (px0, py0, px1, py1) = bx(PANEL);
    c.outline(px0, py0, px1, py1, line_t, BORDER, 1.0);
    c.rect(px0, py0, px1, py0 + geo.s(4.0).max(2.0), MARK, 1.0, true);

    // The title and how the menu closes.
    let title_font = geo.font(HEAD_FACE, 34.0, 600);
    let small = geo.font(BODY_FACE, 20.0, 400);
    let body = geo.font(BODY_FACE, 23.0, 400);
    let strong = geo.font(HEAD_FACE, 23.0, 600);
    c.text(geo.x(190.0), geo.y(TITLE_MID), &v.title, title_font, HEADING);
    c.text_right(geo.x(1730.0), geo.y(TITLE_MID), &v.closes, small, DIM);
    c.rect(px0, geo.y(TITLE_RULE), px1, geo.y(TITLE_RULE) + line_t, RULE, 1.0, true);

    paint_categories(&mut c, geo, v, body);
    paint_list(&mut c, geo, v, body, small);
    paint_detail(&mut c, geo, v, body, strong, small);
    paint_buttons(&mut c, geo, v, body);

    // The note (or the keys), the legend of the mark and the version.
    let room = geo.s(PANEL.2 - PANEL.0 - 80.0);
    match &v.note {
        Some(note) => {
            let note = c.fitted(note, body, room);
            c.text(geo.x(190.0), geo.y(NOTE_MID), &note, body, LATER);
        }
        None => {
            let hints = c.fitted(&v.hints, small, room);
            c.text(geo.x(190.0), geo.y(NOTE_MID), &hints, small, DIM);
        }
    }
    c.rect(px0, geo.y(FOOT_RULE), px1, geo.y(FOOT_RULE) + line_t, RULE, 1.0, true);
    let version_w = c.width(&v.version, small);
    let legend = c.fitted(&v.legend, small, room - version_w - geo.s(40.0));
    c.text(geo.x(190.0), geo.y(FOOT_MID), &legend, small, DIM);
    c.text_right(geo.x(1730.0), geo.y(FOOT_MID), &v.version, small, DIM);

    if let Some(words) = &v.ask_reset {
        paint_ask(&mut c, geo, words, v.hover, title_font, body);
    }
    Some((w, h, c.finish()))
}

/// The categories in their column, the one shown marked.
fn paint_categories(c: &mut Canvas, geo: Geo, v: &View, font: Font) {
    let (x0, x1) = (geo.x(CATEGORIES.0), geo.x(CATEGORIES.1));
    c.rect(x0, geo.y(TITLE_RULE) + geo.s(2.0), x1, geo.y(FOOT_RULE - 70.0), RAISED, 0.85, true);
    for (i, name) in v.categories.iter().enumerate() {
        let (_, b0, _, b1) = layout::category_box(i);
        let (y0, y1) = (geo.y(b0), geo.y(b1));
        let mid = (y0 + y1) / 2.0;
        let active = i == v.category;
        if active {
            c.rect(x0, y0, x1, y1, SELECTED, 1.0, true);
            c.rect(x0, y0, x0 + geo.s(6.0), y1, MARK, 1.0, true);
        } else if v.hover == Some(Hit::Category(i)) {
            c.rect(x0, y0, x1, y1, SELECTED, 0.5, true);
        }
        let name = c.fitted(name, font, geo.s(CATEGORIES.1 - CATEGORIES.0 - 50.0));
        c.text(geo.x(CATEGORIES.0 + 28.0), mid, &name, font, if active { HEADING } else { TEXT });
    }
}

/// The list of the category: headings and rows, scrolled to the row picked (or where the
/// mouse scrolled it), with its bar. Where each line and each arrow is comes from
/// `super::layout`, as the mouse finds them.
fn paint_list(c: &mut Canvas, geo: Geo, v: &View, body: Font, small: Font) {
    let headings: Vec<bool> = v.lines.iter().map(|l| matches!(l, Line::Heading(_))).collect();
    let f = &layout::LAUNCHER;
    let (ys, end) = layout::spans(f, &headings);
    let scroll = layout::scroll(f, &headings, &ys, end, v.picked, v.scroll);
    let heading_font = (HEAD_FACE, small.1, 600);
    let (lx0, lx1) = ROW;
    for (i, (l, &(y0, y1))) in v.lines.iter().zip(&ys).enumerate() {
        if !layout::drawn(f, &ys, &headings, i, scroll) {
            continue;
        }
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        let mid = geo.y((y0 + y1) / 2.0);
        match l {
            Line::Heading(title) => {
                let title = if v.chinese { title.clone() } else { title.to_uppercase() };
                c.text(geo.x(lx0 + 18.0), geo.y(y1 - 14.0), &title, heading_font, MARK);
            }
            Line::Row(r) => {
                let picked = v.picked == Some(i);
                let hovered = match v.hover {
                    Some(Hit::Line(l) | Hit::Prev(l) | Hit::Next(l)) => l == i,
                    _ => false,
                };
                if picked {
                    c.rect(geo.x(lx0), geo.y(y0 + 2.0), geo.x(lx1), geo.y(y1 - 2.0), SELECTED, 1.0, true);
                    c.rect(geo.x(lx0), geo.y(y0 + 2.0), geo.x(lx0 + 5.0), geo.y(y1 - 2.0), MARK, 1.0, true);
                } else {
                    if hovered {
                        c.rect(geo.x(lx0), geo.y(y0 + 2.0), geo.x(lx1), geo.y(y1 - 2.0), SELECTED, 0.5, true);
                    }
                    c.rect(geo.x(lx0 + 18.0), geo.y(y1) - geo.s(1.0), geo.x(lx1), geo.y(y1), RULE, 1.0, true);
                }
                let (label_ink, value_ink) = match (r.dim, picked) {
                    (true, _) => (DIM, DIM),
                    (false, true) => (HEADING, VALUE),
                    (false, false) => (TEXT, VALUE),
                };
                // The value's column: `‹` at its left, the value in its middle, `›` at its
                // right, each arrow in its own part (layout::ARROW), as the mouse clicks them.
                let arrows = r.place.is_some();
                let chevron_h = geo.s(16.0);
                if arrows {
                    let ink = |hit: Hit| if v.hover == Some(hit) { HEADING } else { value_ink };
                    c.chevron(geo.x(VALUE_COLUMN.0 + ARROW / 2.0), mid, chevron_h, false, ink(Hit::Prev(i)));
                    c.chevron(geo.x(VALUE_COLUMN.1 - ARROW / 2.0), mid, chevron_h, true, ink(Hit::Next(i)));
                }
                let room = geo.s(VALUE_COLUMN.1 - VALUE_COLUMN.0 - 2.0 * ARROW - 8.0);
                let star = if r.pending { c.width("*", body) + geo.s(4.0) } else { 0.0 };
                let value = c.fitted(&r.value, body, room - star);
                let value_w = c.width(&value, body);
                let left = geo.x((VALUE_COLUMN.0 + VALUE_COLUMN.1) / 2.0) - (value_w + star) / 2.0;
                c.text(left, mid, &value, body, value_ink);
                if r.pending {
                    c.text(left + value_w + geo.s(4.0), mid, "*", body, LATER);
                }
                let mut right = geo.x(VALUE_COLUMN.0) - geo.s(8.0);
                if let Some((n, m)) = r.place {
                    let place = format!("{n}/{m}");
                    c.text_right(right, mid, &place, small, DIM);
                    right -= c.width(&place, small) + geo.s(12.0);
                }
                let label_room = (right - geo.x(lx0 + 20.0) - geo.s(12.0)).max(geo.s(120.0));
                let label = c.fitted(&r.label, body, label_room);
                c.text(geo.x(lx0 + 20.0), mid, &label, body, label_ink);
                if let Some(done) = r.meter {
                    // How much is done: a thin bar under the label.
                    let (x0, x1) = (geo.x(lx0 + 20.0), geo.x(lx0 + 20.0) + label_room.min(geo.s(260.0)));
                    let (b0, b1) = (geo.y(y1 - 7.0), geo.y(y1 - 4.0));
                    c.rect(x0, b0, x1, b1, RULE, 1.0, true);
                    c.rect(x0, b0, x0 + (x1 - x0) * f32::from(done.min(100)) / 100.0, b1, MARK, 1.0, true);
                }
            }
        }
    }
    // More above or below: the bar at the list's right, as long as the part shown.
    if let Some(((top, bottom), (t0, t1))) = layout::bar(f, end, scroll) {
        let (bx0, bx1) = (geo.x(BAR.0), geo.x(BAR.1));
        c.rect(bx0, geo.y(top), bx1, geo.y(bottom), RULE, 1.0, true);
        let thumb = if matches!(v.hover, Some(Hit::Thumb | Hit::Bar)) { MARK } else { BORDER };
        c.rect(bx0, geo.y(t0), bx1, geo.y(t1), thumb, 1.0, true);
    }
    // The row picked's place in the category.
    let (n, m) = v.position;
    if v.picked.is_some() && m > 0 {
        c.text(geo.x(lx0 + 18.0), geo.y(LIST_BOTTOM + 22.0), &format!("{n} / {m}"), small, DIM);
    }
}

/// The detail of the row (or button) picked.
fn paint_detail(c: &mut Canvas, geo: Geo, v: &View, body: Font, strong: Font, small: Font) {
    let d = &v.detail;
    let (x0, y0, x1, y1) = (geo.x(DETAIL.0), geo.y(DETAIL.1), geo.x(DETAIL.2), geo.y(DETAIL.3));
    c.rect(x0, y0, x1, y1, RAISED, 0.92, true);
    c.outline(x0, y0, x1, y1, geo.s(1.5).max(1.0), BORDER, 1.0);
    let pad = 26.0;
    let room = geo.s(DETAIL.2 - DETAIL.0 - 2.0 * pad);
    let left = geo.x(DETAIL.0 + pad);
    let bottom = DETAIL.3 - 20.0;
    let mut y = DETAIL.1 + 40.0;
    let title_font = geo.font(HEAD_FACE, 28.0, 600);
    for l in c.wrap(&d.title, title_font, room).into_iter().take(2) {
        c.text(left, geo.y(y), &l, title_font, HEADING);
        y += 36.0;
    }
    c.rect(left, geo.y(y - 8.0), left + geo.s(90.0), geo.y(y - 8.0) + geo.s(3.0).max(1.0), MARK, 1.0, true);
    y += 26.0;
    let step = 31.0;
    for l in c.wrap(&d.about, body, room) {
        if y > bottom {
            return;
        }
        c.text(left, geo.y(y), &l, body, TEXT);
        y += step;
    }
    if let Some((takes, words)) = &d.takes {
        y += 12.0;
        let ink = match takes {
            Takes::Now => NOW,
            Takes::NextStart | Takes::Launcher => LATER,
            Takes::Fixed => FIXED,
        };
        c.disc(left + geo.s(6.0), geo.y(y), geo.s(5.0), ink);
        for l in c.wrap(words, strong, room - geo.s(22.0)) {
            c.text(left + geo.s(22.0), geo.y(y), &l, strong, ink);
            y += step;
        }
    }
    if let Some(now) = &d.now {
        for l in c.wrap(now, body, room) {
            c.text(left, geo.y(y), &l, body, VALUE);
            y += step;
        }
    }
    for note in &d.notes {
        if note.is_empty() {
            continue;
        }
        y += 6.0;
        for l in c.wrap(note, small, room) {
            if y > bottom {
                return;
            }
            c.text(left, geo.y(y), &l, small, FIXED);
            y += 27.0;
        }
    }
    if d.options.len() > 1 {
        y += 14.0;
        let line = 34.0;
        // While choosing, the list scrolls to the value the cursor is on.
        let fits = (((bottom - y) / line).floor() as usize).max(1);
        let focus = v.choosing.unwrap_or_else(|| d.options.iter().position(|o| o.1).unwrap_or(0));
        let first = (focus + 1).saturating_sub(fits).min(d.options.len().saturating_sub(fits));
        for (n, (o, current)) in d.options.iter().enumerate().skip(first).take(fits) {
            let mid = geo.y(y);
            if v.choosing == Some(n) {
                c.rect(left - geo.s(10.0), mid - geo.s(line / 2.0 - 1.0), x1 - geo.s(16.0), mid + geo.s(line / 2.0 - 1.0), SELECTED, 1.0, true);
                c.rect(left - geo.s(10.0), mid - geo.s(line / 2.0 - 1.0), left - geo.s(5.0), mid + geo.s(line / 2.0 - 1.0), MARK, 1.0, true);
            }
            let o = c.fitted(o, body, room - geo.s(20.0));
            if *current {
                c.disc(left + geo.s(5.0), mid, geo.s(4.0), VALUE);
            }
            c.text(left + geo.s(20.0), mid, &o, if *current { strong } else { body }, if *current { VALUE } else { TEXT });
            y += line;
        }
    }
}

/// The buttons under the list, the one picked marked.
fn paint_buttons(c: &mut Canvas, geo: Geo, v: &View, font: Font) {
    for (i, b) in v.buttons.iter().enumerate() {
        let (bx0, by0, bx1, by1) = layout::button_box(&layout::LAUNCHER, i, v.buttons.len());
        let (x0, y0, x1, y1) = (geo.x(bx0), geo.y(by0), geo.x(bx1), geo.y(by1));
        if b.focused {
            c.rect(x0, y0, x1, y1, SELECTED, 1.0, true);
            c.outline(x0, y0, x1, y1, geo.s(2.0).max(1.0), MARK, 1.0);
        } else if v.hover == Some(Hit::Button(i)) {
            c.rect(x0, y0, x1, y1, SELECTED, 0.6, true);
            c.outline(x0, y0, x1, y1, geo.s(1.5).max(1.0), MARK, 1.0);
        } else {
            c.rect(x0, y0, x1, y1, RAISED, 1.0, true);
            c.outline(x0, y0, x1, y1, geo.s(1.5).max(1.0), BORDER, 1.0);
        }
        let word = c.fitted(&b.word, font, x1 - x0 - geo.s(20.0));
        let ww = c.width(&word, font);
        c.text((x0 + x1 - ww) / 2.0, (y0 + y1) / 2.0, &word, font, if b.focused { HEADING } else { TEXT });
    }
}

/// Asking whether to reset the category: a box over the middle.
fn paint_ask(c: &mut Canvas, geo: Geo, [title, text, yes, no]: &[String; 4], hover: Option<Hit>, title_font: Font, body: Font) {
    let (x0, y0, x1, y1) = (geo.x(ASK.0), geo.y(ASK.1), geo.x(ASK.2), geo.y(ASK.3));
    c.rect(x0, y0, x1, y1, BACKGROUND, 1.0, true);
    c.outline(x0, y0, x1, y1, geo.s(2.0).max(1.0), BORDER, 1.0);
    c.rect(x0, y0, x1, y0 + geo.s(4.0).max(2.0), MARK, 1.0, true);
    let left = geo.x(640.0);
    let mut y = 425.0;
    c.text(left, geo.y(y), title, title_font, HEADING);
    y += 52.0;
    for l in c.wrap(text, body, geo.s(640.0)) {
        c.text(left, geo.y(y), &l, body, TEXT);
        y += 31.0;
    }
    for (i, (word, hit)) in [(yes, Hit::Yes), (no, Hit::No)].into_iter().enumerate() {
        // Yes is marked, or the one the mouse is over.
        let focused = if matches!(hover, Some(Hit::Yes | Hit::No)) { hover == Some(hit) } else { i == 0 };
        let (ax0, ay0, ax1, ay1) = layout::ask_button_box(&layout::LAUNCHER, i);
        let (bx, by0, bx1, by1) = (geo.x(ax0), geo.y(ay0), geo.x(ax1), geo.y(ay1));
        c.rect(bx, by0, bx1, by1, if focused { SELECTED } else { RAISED }, 1.0, true);
        c.outline(bx, by0, bx1, by1, geo.s(1.5).max(1.0), if focused { MARK } else { BORDER }, 1.0);
        let ww = c.width(word, body);
        c.text((bx + bx1 - ww) / 2.0, (by0 + by1) / 2.0, word, body, HEADING);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::super::menu::{BACK, CONFIRM, QUIT, RESET, RESET_ALL, RESTART};
    use super::super::view::{ButtonView, Detail, Hint, RowView, Style};
    use super::*;

    /// The settings menu's keys at the foot of the game skin, as `view::foot` makes them on the
    /// keyboard (or the pad).
    fn foot(pad: bool) -> Vec<Hint> {
        let hint = |word: &str, key: &str, act: u32| Hint { word: word.into(), keys: vec![key.into()], act };
        let mut out = vec![
            hint("Liste", if pad { "A" } else { "Enter" }, CONFIRM),
            hint("Standard wiederherstellen", if pad { "X" } else { "Leertaste" }, RESET),
            hint("Kategorie zurücksetzen", if pad { "Y" } else { "F" }, RESET_ALL),
        ];
        if !pad {
            out.push(hint("Für nächsten Start speichern", "F1", super::super::SAVE_NEXT));
        }
        out.push(hint("Neu starten", if pad { "LS" } else { "R" }, RESTART));
        out.push(hint("Spiel beenden", if pad { "RS" } else { "X" }, QUIT));
        out.push(hint("Schließen", if pad { "B" } else { "Esc" }, BACK));
        out
    }

    /// A view of every kind of line and detail, for the tests and the pictures.
    pub(in super::super) fn sample(ask_reset: bool, skin: Skin) -> View {
        let row = |label: &str, value: &str, place, dim, pending| {
            Line::Row(RowView { label: label.into(), value: value.into(), place, dim, pending, meter: None })
        };
        let mut lines = vec![Line::Heading("Ausgabe".into())];
        lines.push(row("Auflösung", "2560x1440", Some((3, 6)), false, true));
        lines.push(row("Bildrate", "60", Some((2, 5)), false, false));
        lines.push(row("Upscaler", "DLSS", Some((2, 5)), true, false));
        lines.push(Line::Heading("Bild".into()));
        for i in 0..14 {
            lines.push(row(&format!("Option {i}"), "Standard", Some((1, 4)), false, false));
        }
        View {
            chinese: false,
            title: "Palmline – Einstellungen".into(),
            heading: "Einstellungen".into(),
            closes: "F1 oder Esc schließt".into(),
            categories: ["Bild", "Upscaling & Frame Generation", "Start", "Anzeige", "Steuerung", "Speicher", "Erweitert"]
                .map(String::from)
                .to_vec(),
            category: 0,
            lines,
            picked: Some(1),
            position: (1, 17),
            detail: Detail {
                title: "Auflösung".into(),
                about: "Die Größe, in der das Spiel sein Bild ausgibt. Größer ist schärfer und kostet mehr.".into(),
                takes: Some((Takes::NextStart, "Gilt ab dem nächsten Start".into())),
                now: Some("Jetzt: 1920x1080".into()),
                notes: vec!["nvngx_dlss.dll fehlt (Ordner dlss\\ neben palmline.exe)".into()],
                options: ["Standard", "1280x720", "2560x1440", "3840x2160"].iter().enumerate().map(|(i, o)| (o.to_string(), i == 2)).collect(),
            },
            choosing: None,
            buttons: ["Schließen", "Für nächsten Start speichern", "Speichern & neu starten", "Speichern & Spiel beenden"]
                .iter()
                .map(|w| ButtonView { word: w.to_string(), focused: false })
                .collect(),
            hints: "↑↓ Zeile   ←→ Wert   Enter Liste   Q/E Kategorie   Leertaste Standard".into(),
            foot: if ask_reset {
                vec![
                    Hint { word: "Ja".into(), keys: vec!["Enter".into()], act: CONFIRM },
                    Hint { word: "Nein".into(), keys: vec!["Esc".into()], act: BACK },
                ]
            } else {
                foot(false)
            },
            note: None,
            legend: "* = geändert: gilt ab dem nächsten Start, außer live".into(),
            version: "Palmline 0.1.0".into(),
            ask_reset: ask_reset.then(|| ["Zurücksetzen?".into(), "Alle Optionen der Kategorie.".into(), "Ja".into(), "Nein".into()]),
            style: Style { see: 10, text: 1.0, skin },
            scroll: None,
            hover: None,
            pad: false,
            compact: false,
        }
    }

    /// The Display category with the menu's own rows, the menu look picked.
    fn display(skin: Skin) -> View {
        let row = |label: &str, value: &str, place| Line::Row(RowView { label: label.into(), value: value.into(), place, ..RowView::default() });
        let mut v = sample(false, skin);
        v.category = 3;
        v.lines = vec![
            Line::Heading("Fenster".into()),
            row("Fenster maximieren", "An", Some((2, 2))),
            row("HUD-Platzierung", "Standard", Some((1, 3))),
            row("HUD-Größe", "100 %", Some((3, 7))),
            Line::Heading("Menü".into()),
            row("Menü-Stil", "Palmline", Some((1, 2))),
            row("Menü-Aussehen", "Standard (Spiel)", Some((1, 3))),
            row("Durchsicht", "10 %", Some((2, 9))),
            row("Textgröße", "Klein", Some((1, 4))),
            row("Einstellungen exportieren", "Exportieren", None),
            row("Einstellungen importieren", "Importieren …", None),
        ];
        v.picked = Some(6);
        v.position = (5, 9);
        v.detail = Detail {
            title: "Menü-Aussehen".into(),
            about: "Wie das F1-Menü und das F2-Mod-Menü aussehen: wie das Menü des Spiels oder in den Farben des Launchers.".into(),
            takes: Some((Takes::Now, "Gilt sofort".into())),
            now: Some("Jetzt: Spiel".into()),
            notes: Vec::new(),
            options: ["Standard (Spiel)", "Spiel", "Launcher"].iter().enumerate().map(|(i, o)| (o.to_string(), i == 0)).collect(),
        };
        v
    }

    /// The Controls category with key bindings, a binding picked.
    fn controls(skin: Skin) -> View {
        let row = |label: &str, value: &str, place| Line::Row(RowView { label: label.into(), value: value.into(), place, ..RowView::default() });
        let mut v = sample(false, skin);
        v.category = 4;
        v.lines = vec![
            Line::Heading("Maus".into()),
            row("Profil", "Klassisch", Some((2, 3))),
            row("Maus aktiv", "An", Some((2, 2))),
            row("Empfindlichkeit", "1,0", Some((5, 12))),
            row("Y-Achse umkehren", "Aus", Some((1, 2))),
            Line::Heading("Tasten".into()),
            row("Zielen", "RMB", None),
            row("Schießen", "LMB", None),
            row("Springen", "Leertaste", None),
            row("Ducken", "Strg", None),
            row("Deckung", "Q", None),
        ];
        v.picked = Some(6);
        v.position = (5, 17);
        v.detail = Detail {
            title: "Zielen".into(),
            about: "Die Taste oder Maustaste für Zielen.".into(),
            takes: Some((Takes::Now, "Gilt sofort".into())),
            now: None,
            notes: vec!["Standard: RMB".into(), "Enter, dann die neue Taste drücken; Entf löscht, Esc bricht ab.".into()],
            options: Vec::new(),
        };
        v
    }

    #[test]
    fn paints() {
        for skin in [Skin::Game, Skin::Launcher] {
            for ask in [false, true] {
                let (w, h, px) = paint(&sample(ask, skin), 1280, 720).expect("painted");
                assert_eq!(px.len(), (w * h) as usize);
                assert!(px.iter().any(|p| p[3] == 255));
            }
        }
        // The game around the panel is dimmed, not hidden; the panel is a tenth see-through.
        let (_, _, px) = paint(&sample(false, Skin::Launcher), 1280, 720).unwrap();
        assert_eq!(px[0][3], DIMMED);
        assert!(px.iter().any(|p| p[3] == 230));
    }

    /// The compact panel: at the top left, see-through, the game untouched around it (no palms,
    /// no ground there).
    #[test]
    fn the_compact_panel_leaves_the_game_around_it() {
        let v = super::super::sheet::tests::sample_vehicles(Style { see: 10, text: 1.0, skin: Skin::Game });
        let (w, h, px) = paint(&v, 1920, 1080).unwrap();
        let at = |x: u32, y: u32| px[(y * w + x) as usize];
        assert!(at(1500, 800)[3] <= 1 && at(10, 10)[3] <= 1 && at(w - 1, h - 1)[3] <= 1, "the game shows around it");
        let rows = at(300, 400);
        assert!(rows[3] > 150 && rows[3] < 255, "its rows' ground is see-through: {rows:?}");
        assert!(at(300, 60)[3] >= 240, "its title bar nearly solid");
    }

    /// The game skin: the whole picture is the plum ground, opaque as the game's menu is
    /// (whatever the see-through setting, which is the launcher skin's), lightest at the top
    /// right; the palms darken the lower right; the launcher skin's panel colour is nowhere.
    #[test]
    fn the_game_skin_is_the_plum_ground_over_all() {
        let (w, h, px) = paint(&sample(false, Skin::Game), 1280, 720).unwrap();
        let at = |x: u32, y: u32| px[(y * w + x) as usize];
        assert!(px.iter().all(|p| p[3] == 255), "opaque");
        let bl = at(0, h - 1);
        let tr = at(w - 1, 0);
        assert!(u32::from(tr[0]) + u32::from(tr[1]) > u32::from(bl[0]) + u32::from(bl[1]), "lighter top right");
        assert!(bl[2] > bl[1] && tr[0] > tr[1], "plum: more red and blue than green");
        assert!(!px.iter().any(|p| p[..3] == palmline_gpu::overlay::palette::BACKGROUND), "no launcher ground");
        // A palm's trunk near the foot on the right is darker than the ground right of it.
        let geo = Geo::new(w, h, 1.0);
        let (trunk, beside) = (at(geo.x(1412.0) as u32, geo.y(1066.0) as u32), at(geo.x(1465.0) as u32, geo.y(1066.0) as u32));
        assert!(u32::from(trunk[0]) + 12 < u32::from(beside[0]), "{trunk:?} {beside:?}");
        // The see-through setting does not make it see-through.
        let mut v = sample(false, Skin::Game);
        v.style.see = 40;
        let (_, _, px) = paint(&v, 1280, 720).unwrap();
        assert_eq!(px[0][3], 255);
    }

    /// The two skins paint different pictures of one view, and each paints the same one twice.
    #[test]
    fn the_skin_decides_the_picture() {
        let game = paint(&sample(false, Skin::Game), 960, 540).unwrap().2;
        let launcher = paint(&sample(false, Skin::Launcher), 960, 540).unwrap().2;
        assert_ne!(game, launcher);
        assert_eq!(game, paint(&sample(false, Skin::Game), 960, 540).unwrap().2);
    }

    /// The pictures of the F1 and F2 menus in both skins, over a stand-in for the game, as PNG
    /// files in the folder `PALMLINE_MENU_SHOTS` names: to look at the look without the game.
    #[test]
    #[ignore = "writes pictures; run with PALMLINE_MENU_SHOTS=<folder>"]
    fn look_pictures() {
        let Some(dir) = std::env::var_os("PALMLINE_MENU_SHOTS") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (skin, name) in [(Skin::Game, "game"), (Skin::Launcher, "launcher")] {
            let style = Style { see: 10, text: 1.0, skin };
            let mut shots = vec![
                (format!("f1-{name}"), sample(false, skin)),
                (format!("f1-{name}-ask"), sample(true, skin)),
                (format!("f2-{name}-mods"), super::super::sheet::tests::sample_view(style)),
                (format!("f2-{name}-hotkeys"), super::super::sheet::tests::sample_hotkeys(style)),
                (format!("f2-{name}-compact"), super::super::sheet::tests::sample_vehicles(style)),
            ];
            let mut choosing = sample(false, skin);
            choosing.choosing = Some(1);
            choosing.hints = "↑↓ wählen   Enter übernehmen   Esc zurück".into();
            choosing.foot = vec![
                Hint { word: "Übernehmen".into(), keys: vec!["Enter".into()], act: CONFIRM },
                Hint { word: "Zurück".into(), keys: vec!["Esc".into()], act: BACK },
            ];
            choosing.note = Some("Auflösung: 2560x1440, gilt ab dem nächsten Start".into());
            shots.push((format!("f1-{name}-choosing"), choosing));
            shots.push((format!("f1-{name}-display"), display(skin)));
            let mut pad = controls(skin);
            pad.pad = true;
            pad.foot = foot(true);
            pad.hints = "Steuerkreuz Zeile und Wert   A Liste   LB/RB Kategorie   X Standard   Y Kategorie zurücksetzen   B schließen".into();
            shots.push((format!("f1-{name}-controls-pad"), pad));
            if skin == Skin::Launcher {
                let mut buttons = sample(false, skin);
                buttons.picked = None;
                buttons.buttons[1].focused = true;
                buttons.category = 5;
                shots.push((format!("f1-{name}-buttons"), buttons));
            }
            for (file, v) in shots {
                for (w, h) in [(1920, 1080), (3840, 2160)] {
                    let (w, h, px) = paint(&v, w, h).unwrap();
                    std::fs::write(dir.join(format!("{file}-{h}p.png")), png(w, h, &over_game(w, h, &px))).unwrap();
                }
            }
        }
    }

    /// `px` (straight alpha) over a stand-in for the game: a sky, a sun and dark houses.
    fn over_game(w: u32, h: u32, px: &[[u8; 4]]) -> Vec<[u8; 3]> {
        let mut out = Vec::with_capacity(px.len());
        for (i, p) in px.iter().enumerate() {
            let (x, y) = ((i as u32 % w) as f32 / w as f32, (i as u32 / w) as f32 / h as f32);
            let sky = [255.0 * (0.95 - 0.5 * y), 140.0 + 60.0 * y, 90.0 + 140.0 * (1.0 - y)];
            let sun = ((x - 0.7).powi(2) + (y - 0.35).powi(2)).sqrt() < 0.08;
            let house = y > 0.55 + 0.2 * ((x * 23.0).sin() * 0.5 + 0.5) * ((x * 7.0).cos().abs());
            let game: [f32; 3] = if house {
                [30.0, 32.0, 40.0]
            } else if sun {
                [255.0, 230.0, 150.0]
            } else {
                sky
            };
            let a = f32::from(p[3]) / 255.0;
            out.push(std::array::from_fn(|c| (f32::from(p[c]) * a + game[c] * (1.0 - a)).round().clamp(0.0, 255.0) as u8));
        }
        out
    }

    /// An RGB picture as a PNG file (stored, not compressed).
    fn png(w: u32, h: u32, px: &[[u8; 3]]) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let c = crc(&out[start..]);
            out.extend_from_slice(&c.to_be_bytes());
        }
        let mut raw = Vec::with_capacity((w * h * 3 + h) as usize);
        for row in px.chunks(w as usize) {
            raw.push(0);
            for p in row {
                raw.extend_from_slice(p);
            }
        }
        let mut z = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
        for (i, b) in blocks.iter().enumerate() {
            z.push(u8::from(i + 1 == blocks.len()));
            z.extend_from_slice(&(b.len() as u16).to_le_bytes());
            z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
            z.extend_from_slice(b);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in &raw {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut head = Vec::new();
        head.extend_from_slice(&w.to_be_bytes());
        head.extend_from_slice(&h.to_be_bytes());
        head.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &head);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}
