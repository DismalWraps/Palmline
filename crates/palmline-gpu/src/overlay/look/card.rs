//! A small card over the game in its menu look (`super`): the benchmark's count, run and result
//! (`crate::overlay::bench`), the pipelines' progress (`crate::pipeline`) and the car radio's
//! station (`apps/palmline` `radio`).
//!
//! The card is the notices' (an achievement's, `palmline_hle`'s toast): the menu's plum, lighter
//! to the right, with a pink edge on the left; a line in the headings' capitals in pink (what it
//! is), a large title in capitals, lines of a name and its value (the value at the right, each
//! over a thin line as the menu's rows), a thin bar of the part done, quieter notes, and at the
//! foot, right-aligned, what a key does and the key in a white box, as the menu's foot has them.
//! Painted at the output's size (1080 lines are the reference), opaque, square-cornered, only
//! when what it says changes: its owner shows a new card then, nothing paints it at each frame.

use std::sync::Arc;

use super::canvas::{Canvas, Font, GAME_BODY_FACE as BODY, GAME_HEAD_FACE as HEAD, Rgb};
use super::{DIM, INK, PINK, PLUM_BL, PLUM_TL, PLUM_TR, WHITE, chinese, upper};

/// What a card says, in the player's language.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// The small line in capitals at the top: what the card is ("Benchmark"); empty: none.
    pub kicker: String,
    /// The large line under it (a verdict, a station); empty: none.
    pub title: String,
    /// The title's colour; none: white.
    pub title_rgb: Option<Rgb>,
    /// Lines of a name and its value.
    pub lines: Vec<(String, String)>,
    /// A thin bar of the part done, 0 to 1; none: no bar.
    pub bar: Option<f32>,
    /// Quieter lines under it, broken to the card's width (a file's path, a note).
    pub notes: Vec<String>,
    /// Keys at the foot: what each does, and its key.
    pub keys: Vec<(String, String)>,
}

/// The card's width at the reference height, and its widest.
const WIDTH: f32 = 470.0;
const WIDEST: f32 = 640.0;
/// The pink edge's width and the text's margins.
const EDGE: f32 = 6.0;
const LEFT: f32 = 26.0;
const RIGHT: f32 = 22.0;
/// The margin over the first line and under the last.
const TOP: f32 = 12.0;
const BOTTOM: f32 = 12.0;
/// Each part's height.
const KICKER_HIGH: f32 = 28.0;
const TITLE_HIGH: f32 = 42.0;
const LINE_HIGH: f32 = 32.0;
const BAR_HIGH: f32 = 20.0;
const NOTE_HIGH: f32 = 24.0;
const KEYS_HIGH: f32 = 42.0;
/// The most lines a note is broken into.
const NOTE_LINES: usize = 3;
/// A key's box: its height, its corners' rounding, the gap between a word and its key.
const KEY: f32 = 27.0;
const KEY_ROUND: f32 = 4.5;
const KEY_GAP: f32 = 8.0;

/// The fonts at the scale `k`.
struct Fonts {
    kicker: Font,
    title: Font,
    line: Font,
    note: Font,
    word: Font,
    key: Font,
}

fn fonts(k: f32) -> Fonts {
    let font = |face: &'static str, size: f32, weight: i32| (face, (size * k).round().max(8.0) as u32, weight);
    Fonts {
        kicker: font(HEAD, 22.0, 400),
        title: font(HEAD, 34.0, 400),
        line: font(BODY, 22.0, 400),
        note: font(BODY, 18.0, 400),
        word: font(HEAD, 22.0, 400),
        key: font(BODY, 16.0, 700),
    }
}

/// The card's painter for the overlay: its picture for an output `w` x `h`.
pub fn painter(card: Card) -> crate::overlay::Painter {
    Arc::new(move |w, h| paint(&card, w, h))
}

/// The scale of a card on an output `h` lines high.
fn scale(h: u32) -> f32 {
    (h as f32 / 1080.0).clamp(0.5, 4.0)
}

/// The card's width in reference pixels: as wide as its title and lines need, between
/// [`WIDTH`] and [`WIDEST`].
fn width_of(c: &mut Canvas, card: &Card, f: &Fonts, k: f32, chinese: bool) -> f32 {
    let mut need = 0.0f32;
    if !card.title.is_empty() {
        need = need.max(c.width(&upper(&card.title, chinese), f.title) / k);
    }
    for (label, value) in &card.lines {
        need = need.max((c.width(label, f.line) + c.width(value, f.line)) / k + 30.0);
    }
    let keys: f32 = card.keys.iter().map(|(word, key)| key_width(c, f, word, key, k, chinese) / k + 18.0).sum();
    (need.max(keys) + LEFT + RIGHT).clamp(WIDTH, WIDEST)
}

/// A key's word and its box: their width in pixels.
fn key_width(c: &mut Canvas, f: &Fonts, word: &str, key: &str, k: f32, chinese: bool) -> f32 {
    let word = if word.is_empty() { 0.0 } else { c.width(&upper(word, chinese), f.word) + KEY_GAP * k };
    word + (c.width(key, f.key) + 10.0 * k).max(KEY * k)
}

/// The card's height in reference pixels, with its notes broken to `room` pixels.
fn height_of(card: &Card, notes: &[String]) -> f32 {
    let mut h = TOP + BOTTOM;
    if !card.kicker.is_empty() {
        h += KICKER_HIGH;
    }
    if !card.title.is_empty() {
        h += TITLE_HIGH;
    }
    h += LINE_HIGH * card.lines.len() as f32;
    if card.bar.is_some() {
        h += BAR_HIGH;
    }
    h += NOTE_HIGH * notes.len() as f32;
    if !card.keys.is_empty() {
        h += KEYS_HIGH;
    }
    h
}

/// The notes broken into lines `room` pixels wide, each at most [`NOTE_LINES`] lines (the last
/// ending in "…" where more was left out).
fn note_lines(c: &mut Canvas, card: &Card, font: Font, room: f32) -> Vec<String> {
    let mut out = Vec::new();
    for note in card.notes.iter().filter(|n| !n.is_empty()) {
        let mut lines = c.wrap(note, font, room);
        if lines.len() > NOTE_LINES {
            lines.truncate(NOTE_LINES);
            if let Some(last) = lines.last_mut() {
                *last = c.fitted(&format!("{last}…"), font, room);
            }
        }
        // A word wider than the room (a long path) is cut to it.
        out.extend(lines.into_iter().map(|l| c.fitted(&l, font, room)));
    }
    out
}

/// The card's pixels (RGBA, rows top to bottom) for an output `w` x `h`; none if it cannot be
/// painted or does not fit.
pub fn paint(card: &Card, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    let k = scale(h);
    let chinese = chinese();
    let f = fonts(k);
    // Measured first: the card is as high as what it says.
    let (rw, notes) = {
        let mut m = Canvas::new(1, 1, chinese)?;
        let rw = width_of(&mut m, card, &f, k, chinese);
        let notes = note_lines(&mut m, card, f.note, (rw - LEFT - RIGHT) * k);
        (rw, notes)
    };
    let rh = height_of(card, &notes);
    let (cw, ch) = ((rw * k).round() as u32, (rh * k).round() as u32);
    if cw == 0 || ch == 0 || cw > w || ch > h {
        return None;
    }
    let mut c = Canvas::new(cw, ch, chinese)?;
    let (fw, fh) = (cw as f32, ch as f32);
    // The ground: the menu's plum, lighter to the right, a little lighter at the top; the edge.
    c.rect(0.0, 0.0, fw, fh, PLUM_BL, 1.0, true);
    c.faded((0.0, 0.0, fw, fh), PLUM_TR, true, |x| 0.85 * x);
    c.faded((0.0, 0.0, fw, fh), PLUM_TL, false, |y| 0.35 * (1.0 - y));
    c.rect(0.0, 0.0, EDGE * k, fh, PINK, 1.0, true);
    let (x0, x1) = (LEFT * k, fw - RIGHT * k);
    let room = x1 - x0;
    let mut y = TOP * k;
    if !card.kicker.is_empty() {
        let kicker = c.fitted(&upper(&card.kicker, chinese), f.kicker, room);
        c.text(x0, y + KICKER_HIGH * k / 2.0, &kicker, f.kicker, PINK);
        y += KICKER_HIGH * k;
    }
    if !card.title.is_empty() {
        let title = c.fitted(&upper(&card.title, chinese), f.title, room);
        c.text(x0, y + TITLE_HIGH * k / 2.0, &title, f.title, card.title_rgb.unwrap_or(WHITE));
        y += TITLE_HIGH * k;
    }
    let rule = (1.5 * k).max(1.0);
    for (label, value) in &card.lines {
        let mid = y + LINE_HIGH * k / 2.0;
        let value = c.fitted(value, f.line, room * 0.6);
        let value_w = c.width(&value, f.line);
        let label = c.fitted(label, f.line, (room - value_w - 16.0 * k).max(0.0));
        c.text(x0, mid, &label, f.line, DIM);
        c.text_right(x1, mid, &value, f.line, WHITE);
        c.rect(x0, y + LINE_HIGH * k - rule, x1, y + LINE_HIGH * k, WHITE, 0.16, false);
        y += LINE_HIGH * k;
    }
    if let Some(part) = card.bar {
        let (b0, b1) = (y + 8.0 * k, y + 13.0 * k);
        c.rect(x0, b0, x1, b1, WHITE, 0.18, true);
        c.rect(x0, b0, x0 + room * part.clamp(0.0, 1.0), b1, PINK, 1.0, true);
        y += BAR_HIGH * k;
    }
    for line in &notes {
        c.text(x0, y + NOTE_HIGH * k / 2.0, line, f.note, DIM);
        y += NOTE_HIGH * k;
    }
    if !card.keys.is_empty() {
        // Right-aligned, the last key at the right margin.
        let mid = y + KEYS_HIGH * k / 2.0;
        let mut right = x1;
        for (word, key) in card.keys.iter().rev() {
            let bw = (c.width(key, f.key) + 10.0 * k).max(KEY * k);
            let (bx0, half) = (right - bw, KEY * k / 2.0);
            c.round_rect((bx0, mid - half, right, mid + half), KEY_ROUND * k, WHITE, 1.0);
            let tw = c.width(key, f.key);
            c.text(bx0 + (bw - tw) / 2.0, mid, key, f.key, INK);
            right = bx0;
            if !word.is_empty() {
                right -= KEY_GAP * k;
                let word = upper(word, chinese);
                c.text_right(right, mid, &word, f.word, WHITE);
                right -= c.width(&word, f.word);
            }
            right -= 18.0 * k;
        }
    }
    Some((cw, ch, c.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Card {
        Card {
            kicker: "Benchmark".into(),
            title: "Steady 30 FPS".into(),
            lines: vec![("FPS average".into(), "30.1".into()), ("1% low".into(), "28.4".into())],
            bar: Some(0.4),
            notes: vec!["Saved to C:\\Palmline\\logs\\benchmark-latest.txt".into()],
            keys: vec![("Close".into(), "Shift+F9".into())],
            ..Card::default()
        }
    }

    /// A card is scaled by the output's height, opaque, as high as what it says, and not
    /// painted where it does not fit.
    #[test]
    fn a_card_is_scaled_by_the_height_and_fits_or_is_not_painted() {
        let card = sample();
        let (w, h, px) = paint(&card, 1920, 1080).expect("painted");
        assert_eq!(px.len(), (w * h) as usize);
        assert!(px.iter().all(|p| p[3] == 255), "opaque");
        assert!((WIDTH as u32..=WIDEST as u32).contains(&w), "{w}");
        let (w2, h2, _) = paint(&card, 3840, 2160).expect("painted at 4K");
        assert!(w2.abs_diff(w * 2) <= 2 && h2.abs_diff(h * 2) <= 2, "{w}x{h} against {w2}x{h2}");
        let short = Card { lines: Vec::new(), notes: Vec::new(), keys: Vec::new(), bar: None, ..card.clone() };
        let (_, hs, _) = paint(&short, 1920, 1080).expect("painted");
        assert!(hs < h, "a card with less to say is lower");
        assert!(paint(&card, 300, 1080).is_none(), "wider than the output");
    }

    /// A long title or path does not widen the card past its widest; an empty card is a thin one.
    #[test]
    fn long_texts_are_fitted_and_an_empty_card_still_paints() {
        let long = Card { title: "x".repeat(300), notes: vec!["y".repeat(900)], ..sample() };
        let (w, _, _) = paint(&long, 1920, 1080).expect("painted");
        assert!(w <= WIDEST as u32 + 1, "{w}");
        assert!(paint(&Card::default(), 1920, 1080).is_some());
    }
}
