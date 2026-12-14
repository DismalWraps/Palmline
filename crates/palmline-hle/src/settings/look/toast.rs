//! A short notice in the game skin's look (`super::game`): an achievement
//! unlocked, shown by the built-in Achievements mod (`apps/palmline`
//! `achievements`) through the overlay's notice place
//! (`palmline_gpu::overlay::toast`) for a few seconds.
//!
//! A card on the menu's plum ground with a pink edge on the left: a round
//! badge with a tick, a line in the menu's heading capitals ("Achievement
//! unlocked"), the achievement's name, and under it how many are unlocked,
//! with a thin bar of the part done. "Minimal" is the two lines alone on a
//! smaller card. Painted at the output's size (1080 lines are the reference),
//! opaque, square-cornered like the menu's own panels.

use std::sync::Arc;

use super::canvas::{Canvas, GAME_BODY_FACE as BODY, GAME_HEAD_FACE as HEAD, Rgb, mix_rgb};
use super::game::upper;

/// The menu's colours (`super::game`).
const PLUM_TL: Rgb = [0x61, 0x3D, 0x68];
const PLUM_TR: Rgb = [0x92, 0x52, 0x88];
const PLUM_BL: Rgb = [0x42, 0x2A, 0x4E];
const WHITE: Rgb = [0xFF, 0xFF, 0xFF];
const PINK: Rgb = [0xFD, 0x8A, 0xB4];
const DIM: Rgb = [0xB4, 0xA0, 0xBC];
/// Every achievement unlocked: the edge and the badge in a pale silver.
const SILVER: Rgb = [0xE4, 0xE8, 0xF2];

/// What a notice says, in the player's language.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    /// The line in capitals over the name ("Achievement unlocked", "3 achievements unlocked").
    pub kicker: String,
    /// The achievement's name, or its number.
    pub name: String,
    /// How many are unlocked ("12 / 55 (22 %)"); empty: no line.
    pub line: String,
    /// The part of all unlocked, 0 to 1, for the bar; none: no bar.
    pub part: Option<f32>,
    /// Every achievement is unlocked: the silver card.
    pub all: bool,
    /// The small card: the kicker and the name only.
    pub minimal: bool,
}

/// The card's size at the reference height, full and minimal.
const FULL: (f32, f32) = (470.0, 116.0);
const SMALL: (f32, f32) = (390.0, 66.0);

/// The painter of `toast` for the overlay: its picture for an output `w` x `h`, scaled by
/// `h` / 1080; none if it cannot be painted or does not fit.
pub fn painter(toast: Toast) -> palmline_gpu::overlay::Painter {
    Arc::new(move |w, h| paint(&toast, w, h))
}

/// The card's pixels (RGBA, rows top to bottom) for an output `w` x `h`.
pub fn paint(t: &Toast, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    let k = (h as f32 / 1080.0).clamp(0.5, 4.0);
    let (rw, rh) = if t.minimal { SMALL } else { FULL };
    let (cw, ch) = ((rw * k).round() as u32, (rh * k).round() as u32);
    if cw == 0 || ch == 0 || cw > w || ch > h {
        return None;
    }
    let chinese = palmline_core::i18n::language().starts_with("zh");
    let mut c = Canvas::new(cw, ch, chinese)?;
    let (fw, fh) = (cw as f32, ch as f32);
    let font = |face: &'static str, size: f32| (face, (size * k).round().max(8.0) as u32, 400);
    let edge = if t.all { SILVER } else { PINK };
    // The ground: the menu's plum, lighter to the right, a little lighter at the top.
    c.rect(0.0, 0.0, fw, fh, PLUM_BL, 1.0, true);
    c.faded((0.0, 0.0, fw, fh), PLUM_TR, true, |x| 0.85 * x);
    c.faded((0.0, 0.0, fw, fh), PLUM_TL, false, |y| 0.35 * (1.0 - y));
    c.rect(0.0, 0.0, 6.0 * k, fh, edge, 1.0, true);
    let mut x = 26.0 * k;
    if !t.minimal {
        // The badge: a ring with a tick (two for the last one).
        let (cx, cy, r) = (x + 32.0 * k, fh / 2.0, 32.0 * k);
        c.disc_a(cx, cy, r, mix_rgb(PLUM_BL, edge, 0.18), 1.0);
        c.ring(cx, cy, r, 3.0 * k, edge, 1.0);
        if t.all {
            c.ring(cx, cy, r - 7.0 * k, 1.5 * k, edge, 0.8);
        }
        let tick = 2.0 * k + 2.0;
        c.line((cx - 13.0 * k, cy + 1.0 * k), (cx - 4.0 * k, cy + 10.0 * k), tick, WHITE);
        c.line((cx - 4.0 * k, cy + 10.0 * k), (cx + 14.0 * k, cy - 10.0 * k), tick, WHITE);
        x += 64.0 * k + 22.0 * k;
    }
    let room = fw - x - 20.0 * k;
    let (kicker_font, name_font, line_font) = if t.minimal {
        (font(HEAD, 19.0), font(BODY, 24.0), font(BODY, 18.0))
    } else {
        (font(HEAD, 22.0), font(BODY, 29.0), font(BODY, 19.0))
    };
    let (kicker_mid, name_mid) = if t.minimal { (21.0 * k, 46.0 * k) } else { (27.0 * k, 59.0 * k) };
    let kicker = c.fitted(&upper(&t.kicker, chinese), kicker_font, room);
    c.text(x, kicker_mid, &kicker, kicker_font, edge);
    let name = c.fitted(&t.name, name_font, room);
    c.text(x, name_mid, &name, name_font, WHITE);
    if !t.minimal {
        if !t.line.is_empty() {
            let line = c.fitted(&t.line, line_font, room);
            c.text(x, 88.0 * k, &line, line_font, DIM);
        }
        if let Some(part) = t.part {
            let (y0, y1) = (fh - 12.0 * k, fh - 8.0 * k);
            let x1 = fw - 20.0 * k;
            c.rect(x, y0, x1, y1, WHITE, 0.18, true);
            c.rect(x, y0, x + (x1 - x) * part.clamp(0.0, 1.0), y1, edge, 1.0, true);
        }
    }
    Some((cw, ch, c.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_is_scaled_by_the_height_and_fits_or_is_not_painted() {
        let t = Toast { kicker: "Achievement unlocked".into(), name: "Achievement 12".into(), line: "12 / 55 (22 %)".into(), part: Some(0.22), ..Toast::default() };
        let (w, h, px) = paint(&t, 1920, 1080).unwrap();
        assert_eq!((w, h), (470, 116));
        assert_eq!(px.len(), (w * h) as usize);
        assert!(px.iter().all(|p| p[3] == 255), "opaque");
        let (w2, h2, _) = paint(&t, 3840, 2160).unwrap();
        assert_eq!((w2, h2), (940, 232));
        let small = Toast { minimal: true, ..t.clone() };
        assert_eq!(paint(&small, 1920, 1080).map(|p| (p.0, p.1)), Some((390, 66)));
        assert!(paint(&t, 200, 1080).is_none(), "wider than the output");
    }
}
