//! The game skin's painting (`super::view::Skin::Game`, the default): the
//! [`View`] as the game's own settings menu looks.
//!
//! The whole picture is the menu, on an opaque plum gradient (darkest bottom
//! left, lightest top right) with dark palms in the lower right, drawn here
//! from shapes ([`palms`]; no picture of the game's is used). At the top left
//! the page's name in large capitals; under it the tabs, each in a thin
//! leaning frame, the one shown white, turned by the keys at both ends (Q and
//! E, LB and RB on a pad). The rows on the left under their sections'
//! headings, the one picked on a white band fading to the right; the value,
//! its place among the values and both arrows at the row's right; a thin
//! scroll bar beside them and the row's place in the category under them.
//! The detail of the row on the right: its name centred over a thin pink
//! line, what it does, when a change takes effect, and the values to choose
//! from with round marks. At the foot, right-aligned, what each key does and
//! then the key, each key in a white box ([`paint_key`]). Titles, tabs,
//! headings and the foot in Bahnschrift SemiBold Condensed capitals, the rest
//! in Bahnschrift (`super::canvas`), both Windows' own.
//!
//! What the mouse can act on is where `super::layout::GAME` says, as the
//! mouse finds it; the tabs are laid by [`strip`] and the keys at the foot by
//! [`foot_boxes`] for both.

use std::f32::consts::PI;
use std::sync::{Mutex, PoisonError};

use palmline_gpu::overlay::palette::{FIXED, LATER, NOW};

use super::canvas::{self, Canvas, Font, GAME_BODY_FACE as BODY, GAME_HEAD_FACE as HEAD, Rgb, mix_rgb};
use super::layout::{
    self, COMPACT, COMPACT_FOOT, COMPACT_FOOT_HIGH, COMPACT_NEXT, COMPACT_PREV, COMPACT_TITLE_END, COMPACT_TOP, COMPACT_X,
    FOOT_Y, GAME, GAME_ARROW, GAME_COUNT_MID, GAME_DETAIL, GAME_NOTE_MID, GAME_PLACE_END, Geo, Hit, Rect, Strip, TAB_FADE,
    TAB_KEY_LEFT, TAB_SLANT, TAB_Y, TABS,
};
use super::view::{Hint, Line, Takes, View};

/// The gradient's corners, as the game's menu has them.
const PLUM_TL: Rgb = [0x61, 0x3D, 0x68];
const PLUM_TR: Rgb = [0x92, 0x52, 0x88];
const PLUM_BL: Rgb = [0x42, 0x2A, 0x4E];
const PLUM_BR: Rgb = [0x63, 0x3E, 0x69];
/// The palms' shade.
const PALM: Rgb = [0x40, 0x28, 0x4B];
const WHITE: Rgb = [0xFF, 0xFF, 0xFF];
/// Text on what is white: the tab shown, the row picked, a key.
const INK: Rgb = [0x22, 0x1C, 0x26];
/// The "/" of a place on the white band.
const SLASH: Rgb = [0x9A, 0x8E, 0x9E];
const PINK: Rgb = [0xFD, 0x8A, 0xB4];
const DIM: Rgb = [0xB4, 0xA0, 0xBC];
/// What this run has ("now: ...").
const LILAC: Rgb = [0xE2, 0xCC, 0xE8];
/// An empty round mark's inside, and what the reset question lays over the menu.
const HOLLOW: Rgb = [0x2A, 0x16, 0x30];
const SHADE: Rgb = [0x26, 0x15, 0x2C];

/// The game skin's text: capitals, but in Chinese, which has none.
pub(super) fn upper(text: &str, chinese: bool) -> String {
    if chinese { text.to_owned() } else { text.to_uppercase() }
}

/// The tabs' font in a picture of `geo`.
fn tab_font(geo: Geo) -> Font {
    geo.font(HEAD, 29.0, 400)
}

/// The words' font at the foot.
fn foot_font(geo: Geo) -> Font {
    geo.font(HEAD, 28.0, 400)
}

/// The names' widths last measured (names, font, whether in Chinese, pixels):
/// the mouse asks at each move, the picture at each painting.
static MEASURED: Mutex<Option<(Vec<String>, Font, bool, Vec<f32>)>> = Mutex::new(None);

/// The tabs of the category names `names` (as the view has them), `shown` the
/// one shown, as [`paint`] lays them in a picture of `geo`: for the mouse.
pub(super) fn strip(names: &[String], shown: usize, geo: Geo, chinese: bool) -> Strip {
    let font = tab_font(geo);
    let upper: Vec<String> = names.iter().map(|n| upper(n, chinese)).collect();
    let mut kept = MEASURED.lock().unwrap_or_else(PoisonError::into_inner);
    let widths = match kept.as_ref() {
        Some((n, f, c, w)) if *n == upper && *f == font && *c == chinese => w.clone(),
        _ => {
            let Some(mut c) = Canvas::new(1, 1, chinese) else { return Strip::default() };
            let w: Vec<f32> = upper.iter().map(|n| c.width(n, font)).collect();
            *kept = Some((upper, font, chinese, w.clone()));
            w
        }
    };
    layout::strip(&widths.iter().map(|w| w / geo.k.max(1e-3)).collect::<Vec<_>>(), shown)
}

/// The same, measured on the canvas being painted.
fn strip_on(c: &mut Canvas, names: &[String], shown: usize, geo: Geo, chinese: bool) -> Strip {
    let font = tab_font(geo);
    let widths: Vec<f32> = names.iter().map(|n| c.width(&upper(n, chinese), font) / geo.k.max(1e-3)).collect();
    layout::strip(&widths, shown)
}

/// The hints' parts last measured (hints, the picture's scale and the text's, whether in Chinese,
/// whether a pad's, the parts): for the mouse, as [`MEASURED`] is.
type FootMeasure = (Vec<Hint>, u32, u32, bool, bool, Vec<(f32, f32)>);
static FOOT_MEASURED: Mutex<Option<FootMeasure>> = Mutex::new(None);

/// Each hint's box at the foot as [`paint`] lays the hints `hints` in a picture of `geo` (none:
/// left out where they do not fit): for the mouse.
pub(super) fn foot_boxes(hints: &[Hint], geo: Geo, chinese: bool, pad: bool) -> Vec<Option<Rect>> {
    let key = (geo.k.to_bits(), geo.text.to_bits());
    let mut kept = FOOT_MEASURED.lock().unwrap_or_else(PoisonError::into_inner);
    let parts = match kept.as_ref() {
        Some((h, k, t, c, p, parts)) if h == hints && (*k, *t) == key && *c == chinese && *p == pad => parts.clone(),
        _ => {
            let Some(mut c) = Canvas::new(1, 1, chinese) else { return Vec::new() };
            let parts = foot_parts(&mut c, geo, hints, chinese, pad);
            *kept = Some((hints.to_vec(), key.0, key.1, chinese, pad, parts.clone()));
            parts
        }
    };
    layout::foot(&parts).into_iter().map(|b| b.map(|(r, _)| r)).collect()
}

/// Each hint's word's width and its keys' width, in reference pixels.
fn foot_parts(c: &mut Canvas, geo: Geo, hints: &[Hint], chinese: bool, pad: bool) -> Vec<(f32, f32)> {
    foot_parts_in(c, geo, hints, chinese, pad, foot_font(geo), geo)
}

/// The same, the words in `font` and the keys as large as `keys` draws them.
fn foot_parts_in(c: &mut Canvas, geo: Geo, hints: &[Hint], chinese: bool, pad: bool, font: Font, keys: Geo) -> Vec<(f32, f32)> {
    let k = geo.k.max(1e-3);
    hints
        .iter()
        .map(|h| {
            let word = if h.word.is_empty() { 0.0 } else { c.width(&upper(&h.word, chinese), font) / k };
            (word, keys_width(c, keys, &h.keys, pad) / k)
        })
        .collect()
}

/// `geo` for keys of `size` reference pixels high: the keys' own measures scaled to it.
fn keys_of(geo: Geo, size: f32) -> Geo {
    Geo { k: geo.k * size / KEY, ..geo }
}

/// The keys `keys` side by side: their width in pixels.
fn keys_width(c: &mut Canvas, geo: Geo, keys: &[String], pad: bool) -> f32 {
    let gap = geo.s(KEY_GAP);
    keys.iter().map(|k| key_width(c, geo, k, pad)).sum::<f32>() + gap * keys.len().saturating_sub(1) as f32
}

/// A key's box: as high as wide at least, its corners' rounding, the gap between two keys.
const KEY: f32 = 29.0;
const KEY_ROUND: f32 = 4.5;
const KEY_GAP: f32 = 5.0;

/// How a key is drawn.
enum KeyKind {
    /// Arrows, drawn as lines, side by side in one box.
    Arrows(Vec<char>),
    /// A round button: a mouse button, or a pad's A, B, X and Y.
    Round,
    /// A box with the key's name in it.
    Boxed,
}

fn key_kind(key: &str, pad: bool) -> KeyKind {
    if !key.is_empty() && key.chars().all(|ch| matches!(ch, '←' | '↑' | '→' | '↓')) {
        return KeyKind::Arrows(key.chars().collect());
    }
    let mouse = matches!(key.to_ascii_uppercase().as_str(), "LMB" | "RMB" | "MMB" | "MOUSE" | "MAUS");
    if mouse || (pad && matches!(key, "A" | "B" | "X" | "Y")) { KeyKind::Round } else { KeyKind::Boxed }
}

/// The font a key's name is written in inside its box: a letter large, a word smaller, as small
/// as it must be to fit (down to a floor; past that the box grows).
fn key_font(c: &mut Canvas, geo: Geo, key: &str) -> Font {
    if key.chars().count() == 1 {
        return geo.font(BODY, 21.0, 700);
    }
    let room = geo.s(KEY - 8.0);
    let mut size = 15.0;
    while size > 10.0 && c.width(key, geo.font(BODY, size, 700)) > room {
        size -= 1.0;
    }
    geo.font(BODY, size, 700)
}

/// A key's width in pixels.
fn key_width(c: &mut Canvas, geo: Geo, key: &str, pad: bool) -> f32 {
    match key_kind(key, pad) {
        KeyKind::Arrows(a) => geo.s(KEY + 12.0 * a.len().saturating_sub(1) as f32),
        KeyKind::Round => geo.s(KEY + 2.0),
        KeyKind::Boxed => {
            let font = key_font(c, geo, key);
            (c.width(key, font) + geo.s(8.0)).max(geo.s(KEY))
        }
    }
}

/// Key `key` with its left end at `x` and its middle at `mid`: a white box (or circle) with the
/// key dark in it; `lit`: the mouse is on it. Its width in pixels.
fn paint_key(c: &mut Canvas, geo: Geo, x: f32, mid: f32, key: &str, pad: bool, lit: bool) -> f32 {
    let w = key_width(c, geo, key, pad);
    let h = geo.s(KEY);
    let ground = if lit { PINK } else { WHITE };
    match key_kind(key, pad) {
        KeyKind::Arrows(arrows) => {
            c.round_rect((x, mid - h / 2.0, x + w, mid + h / 2.0), geo.s(KEY_ROUND), ground, 1.0);
            let step = geo.s(12.0);
            let first = x + w / 2.0 - step * (arrows.len() as f32 - 1.0) / 2.0;
            for (i, a) in arrows.iter().enumerate() {
                arrow(c, geo, first + step * i as f32, mid, *a);
            }
        }
        KeyKind::Round => {
            let r = w / 2.0;
            c.disc_a(x + r, mid, r, ground, 1.0);
            c.ring(x + r, mid, r, geo.s(2.0).max(1.0), [0x3A, 0x3A, 0x3A], 0.8);
            let font = key_font(c, geo, key);
            let tw = c.width(key, font);
            c.text(x + r - tw / 2.0, mid, key, font, INK);
        }
        KeyKind::Boxed => {
            c.round_rect((x, mid - h / 2.0, x + w, mid + h / 2.0), geo.s(KEY_ROUND), ground, 1.0);
            let font = key_font(c, geo, key);
            let tw = c.width(key, font);
            c.text(x + (w - tw) / 2.0, mid, key, font, INK);
        }
    }
    w
}

/// An arrow key's arrow, dark, its middle at `(x, y)`.
fn arrow(c: &mut Canvas, geo: Geo, x: f32, y: f32, which: char) {
    let (dx, dy) = match which {
        '←' => (-1.0, 0.0),
        '→' => (1.0, 0.0),
        '↑' => (0.0, -1.0),
        _ => (0.0, 1.0),
    };
    let (l, head, t) = (geo.s(7.5), geo.s(5.0), geo.s(2.2).max(1.2));
    let tip = (x + dx * l, y + dy * l);
    c.line((x - dx * l, y - dy * l), tip, t, INK);
    // The head: back from the tip and out to both sides.
    let (bx, by) = (tip.0 - dx * head, tip.1 - dy * head);
    c.line(tip, (bx - dy * head, by + dx * head), t, INK);
    c.line(tip, (bx + dy * head, by - dx * head), t, INK);
}

/// Text with its middle across at `cx`.
fn centred(c: &mut Canvas, cx: f32, mid: f32, text: &str, font: Font, rgb: Rgb) {
    let w = c.width(text, font);
    c.text(cx - w / 2.0, mid, text, font, rgb);
}

/// The picture of `v` for an output `w` x `h`.
pub(super) fn paint(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    if w < 64 || h < 36 {
        return None;
    }
    if v.compact {
        return paint_compact(v, w, h);
    }
    let mut c = Canvas::new(w, h, v.chinese)?;
    let geo = Geo::new(w, h, v.style.text);
    ground(&mut c, w, h, geo);

    // The page's name, large, at the top left.
    let title = if v.heading.is_empty() { &v.title } else { &v.heading };
    c.text(geo.x(33.0), geo.y(47.0), &upper(title, v.chinese), geo.font(HEAD, 46.0, 400), WHITE);

    paint_tabs(&mut c, geo, v, w, h);
    paint_list(&mut c, geo, v);
    paint_detail(&mut c, geo, v);

    // Over the foot on the left: what the menu says (a change, a refusal), else the legend of
    // the mark; the version small on the right.
    let line = geo.font(BODY, 20.0, 400);
    let version = geo.font(BODY, 15.0, 400);
    let room = geo.s(1851.0) - c.width(&v.version, version) - geo.s(40.0);
    match &v.note {
        Some(note) => {
            let note = c.fitted(note, line, room);
            c.text(geo.x(33.0), geo.y(GAME_NOTE_MID), &note, line, PINK);
        }
        None => {
            let legend = c.fitted(&v.legend, line, room);
            c.text(geo.x(33.0), geo.y(GAME_NOTE_MID), &legend, line, DIM);
        }
    }
    c.text_right(geo.x(1884.0), geo.y(GAME_NOTE_MID), &v.version, version, DIM);

    if let Some(words) = &v.ask_reset {
        paint_ask(&mut c, geo, v, words, w, h);
    }
    paint_foot(&mut c, geo, v);
    Some((w, h, c.finish()))
}

/// The grounds last made (their sizes and pixels, as the canvas has them), the newest last: one
/// is the same at every painting of its size, and a menu is painted at two sizes (the small test
/// painting `super::present` makes first, and the output's).
static GROUND: Mutex<Vec<(u32, u32, Vec<u8>)>> = Mutex::new(Vec::new());
const GROUNDS_KEPT: usize = 3;

/// The plum gradient with its palms over all of the picture, opaque.
fn ground(c: &mut Canvas, w: u32, h: u32, geo: Geo) {
    let mut kept = GROUND.lock().unwrap_or_else(PoisonError::into_inner);
    let at = match kept.iter().position(|(kw, kh, _)| (*kw, *kh) == (w, h)) {
        Some(i) => i,
        None => {
            if kept.len() >= GROUNDS_KEPT {
                kept.remove(0);
            }
            kept.push((w, h, ground_pixels(w, h, geo)));
            kept.len() - 1
        }
    };
    c.px().copy_from_slice(&kept[at].2);
}

/// The ground's pixels (blue, green, red, alpha): the gradient lightens fast towards the top
/// right and stays dark long towards the bottom left, as the game's does; the palms over it, the
/// ones behind fainter. Worked out finer than a byte and dithered, so the slow gradient shows
/// no bands.
fn ground_pixels(w: u32, h: u32, geo: Geo) -> Vec<u8> {
    type Mix = [f32; 3];
    fn lerp(a: Mix, b: Mix, t: f32) -> Mix {
        std::array::from_fn(|c| a[c] + (b[c] - a[c]) * t)
    }
    let f = |rgb: Rgb| -> Mix { rgb.map(f32::from) };
    let (fw, fh) = ((w.max(2) - 1) as f32, (h.max(2) - 1) as f32);
    let behind = canvas::coverage(w, h, &palms(geo, false));
    let front = canvas::coverage(w, h, &palms(geo, true));
    let palm = f(PALM);
    let columns: Vec<(Mix, Mix, f32)> = (0..w)
        .map(|x| {
            let u = x as f32 / fw;
            (lerp(f(PLUM_TL), f(PLUM_TR), 1.0 - (1.0 - u).powi(2)), lerp(f(PLUM_BL), f(PLUM_BR), u.powf(1.7)), 1.0 + 0.8 * u)
        })
        .collect();
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let v = y as f32 / fh;
        for (x, &(top, bottom, curve)) in columns.iter().enumerate() {
            let i = y * w as usize + x;
            let mut rgb = lerp(top, bottom, v.powf(curve));
            if behind[i] > 0.0 {
                rgb = lerp(rgb, palm, behind[i] * 0.45);
            }
            if front[i] > 0.0 {
                rgb = lerp(rgb, palm, front[i] * 0.85);
            }
            // Interleaved gradient noise: a steady dither, the same picture every time.
            let noise = (52.982_918 * (0.067_110_56 * x as f32 + 0.005_837_15 * y as f32).fract()).fract() - 0.5;
            let byte = |c: f32| (c + noise).round().clamp(0.0, 255.0) as u8;
            px[i * 4..i * 4 + 4].copy_from_slice(&[byte(rgb[2]), byte(rgb[1]), byte(rgb[0]), 255]);
        }
    }
    px
}

/// The palms in the lower right, in front or behind, as shapes in the picture's pixels: where
/// each one's trunk stands, its crown, its size and a seed for its fronds' play, in reference
/// pixels.
fn palms(geo: Geo, front: bool) -> Vec<Vec<(f32, f32)>> {
    const FRONT: [((f32, f32), (f32, f32), f32, u32); 4] = [
        ((1415.0, 1100.0), (1385.0, 700.0), 260.0, 7),
        ((1745.0, 1100.0), (1790.0, 770.0), 240.0, 19),
        ((1125.0, 1100.0), (1105.0, 870.0), 175.0, 31),
        ((1935.0, 1100.0), (1975.0, 640.0), 210.0, 43),
    ];
    const BEHIND: [((f32, f32), (f32, f32), f32, u32); 3] = [
        ((1565.0, 1100.0), (1585.0, 830.0), 200.0, 53),
        ((1255.0, 1100.0), (1240.0, 950.0), 150.0, 61),
        ((1660.0, 1100.0), (1640.0, 610.0), 175.0, 73),
    ];
    let mut out = Vec::new();
    for &(base, crown, size, seed) in if front { &FRONT[..] } else { &BEHIND[..] } {
        palm(&mut out, geo, base, crown, size, seed);
    }
    out
}

/// A small steady randomness for the palms: the same picture every time.
struct Seed(u32);

impl Seed {
    fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// A point on the curve from `a` through the pull of `b` to `c`, at `t`, and its direction there.
fn curve(a: (f32, f32), b: (f32, f32), c: (f32, f32), t: f32) -> ((f32, f32), (f32, f32)) {
    let s = 1.0 - t;
    let p = (s * s * a.0 + 2.0 * s * t * b.0 + t * t * c.0, s * s * a.1 + 2.0 * s * t * b.1 + t * t * c.1);
    let d = (2.0 * s * (b.0 - a.0) + 2.0 * t * (c.0 - b.0), 2.0 * s * (b.1 - a.1) + 2.0 * t * (c.1 - b.1));
    let len = (d.0 * d.0 + d.1 * d.1).sqrt().max(1e-6);
    (p, (d.0 / len, d.1 / len))
}

/// One palm: a trunk leaning a little and narrowing to its crown, and fronds all round the crown,
/// the upper ones rising, the side ones bowing, each a stem with leaflets hanging from both sides.
fn palm(out: &mut Vec<Vec<(f32, f32)>>, geo: Geo, base: (f32, f32), crown: (f32, f32), size: f32, seed: u32) {
    let mut rand = Seed(seed);
    let at = |(x, y): (f32, f32)| (geo.x(x), geo.y(y));
    // The trunk.
    let bend = ((base.0 + crown.0) / 2.0 + size * 0.14 * (rand.roll() - 0.5), (base.1 + crown.1) / 2.0);
    let mut left = Vec::new();
    let mut right = Vec::new();
    for i in 0..=16 {
        let t = i as f32 / 16.0;
        let (p, d) = curve(base, bend, crown, t);
        let half = size * (0.045 * (1.0 - t) + 0.026 * t);
        left.push(at((p.0 - d.1 * half, p.1 + d.0 * half)));
        right.push(at((p.0 + d.1 * half, p.1 - d.0 * half)));
    }
    right.reverse();
    left.extend(right);
    out.push(left);
    // The fronds, from a little behind the left round over the top to a little below the right.
    let count = 16 + (rand.roll() * 5.0) as usize;
    for k in 0..count {
        let spread = (k as f32 + 0.5 + (rand.roll() - 0.5) * 0.7) / count as f32;
        let angle = (-205.0 + 230.0 * spread).to_radians();
        let len = size * (0.72 + 0.3 * rand.roll());
        frond(out, geo, crown, angle, len, &mut rand);
    }
}

/// A frond from `crown` towards `angle` (0 to the right, turning down), `len` long.
fn frond(out: &mut Vec<Vec<(f32, f32)>>, geo: Geo, crown: (f32, f32), angle: f32, len: f32, rand: &mut Seed) {
    let at = |(x, y): (f32, f32)| (geo.x(x), geo.y(y));
    let (dx, dy) = (angle.cos(), angle.sin());
    // Side fronds bow more than rising ones.
    let droop = len * (0.18 + 0.5 * dx.abs() + 0.2 * dy.max(0.0));
    let end = (crown.0 + dx * len, crown.1 + dy * len + droop);
    let pull = (crown.0 + dx * len * 0.62, crown.1 + dy * len * 0.62 - droop * 0.15);
    // The stem, narrowing to its end.
    let mut a = Vec::new();
    let mut b = Vec::new();
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        let (p, d) = curve(crown, pull, end, t);
        let half = len * 0.013 * (1.0 - t) + 0.6;
        a.push(at((p.0 - d.1 * half, p.1 + d.0 * half)));
        b.push(at((p.0 + d.1 * half, p.1 - d.0 * half)));
    }
    b.reverse();
    a.extend(b);
    out.push(a);
    // The leaflets: longest in the middle of the stem, reaching forward and hanging down.
    let n = 15;
    for j in 0..n {
        let t = 0.1 + 0.9 * (j as f32 + 0.5) / n as f32;
        let (p, d) = curve(crown, pull, end, t);
        for side in [-1.0f32, 1.0] {
            let normal = (-d.1 * side, d.0 * side);
            let (mut ox, mut oy) = (d.0 * 0.6 + normal.0 * 0.75, d.1 * 0.6 + normal.1 * 0.75 + 0.55);
            let l = (ox * ox + oy * oy).sqrt().max(1e-6);
            (ox, oy) = (ox / l, oy / l);
            let long = len * 0.3 * (PI * t).sin().powf(0.6) * (0.75 + 0.5 * rand.roll()) + len * 0.04;
            let width = len * 0.02;
            let tip = (p.0 + ox * long, p.1 + oy * long + long * 0.12);
            let middle = (p.0 + ox * long * 0.5, p.1 + oy * long * 0.5 + long * 0.08);
            let across = (-oy * width * 0.6, ox * width * 0.6);
            out.push(
                [
                    (p.0 - d.0 * width, p.1 - d.1 * width),
                    (middle.0 + across.0, middle.1 + across.1),
                    tip,
                    (middle.0 - across.0, middle.1 - across.1),
                    (p.0 + d.0 * width, p.1 + d.1 * width),
                ]
                .into_iter()
                .map(at)
                .collect(),
            );
        }
    }
}

/// A frame with both sides leaning as "/" (the bottom further left), `a` of `rgb` over what is
/// there: filled, or only its edge `edge` thick.
fn leaning(c: &mut Canvas, geo: Geo, (x0, y0, x1, y1): Rect, rgb: Rgb, a: f32, edge: Option<f32>) {
    let s = geo.s(TAB_SLANT);
    let hh = (y1 - y0).max(1.0);
    // The distance across the leaning sides is shorter than along x: as the leaning makes it.
    let k = hh / (hh * hh + s * s).sqrt();
    c.shape((x0 - s, y0, x1 + s, y1), rgb, a, true, |px, py| {
        let off = s * ((py - y0) / hh - 0.5);
        let d = ((x0 - off - px) * k).max((px - (x1 - off)) * k).max(y0 - py).max(py - y1);
        match edge {
            Some(t) => (d + t / 2.0).abs() - t / 2.0,
            None => d,
        }
    });
}

/// The tabs in their strip, faded out where more is hidden, and the keys that turn them.
fn paint_tabs(c: &mut Canvas, geo: Geo, v: &View, w: u32, h: u32) {
    if v.categories.is_empty() {
        return;
    }
    let font = tab_font(geo);
    let strip = strip_on(c, &v.categories, v.category, geo, v.chinese);
    let (ty0, ty1) = (geo.y(TAB_Y.0), geo.y(TAB_Y.1));
    let tmid = (ty0 + ty1) / 2.0;
    let (room0, room1) = (geo.x(TABS.0), geo.x(TABS.1));
    let (slant, fade) = (geo.s(TAB_SLANT), geo.s(TAB_FADE));
    // The strip's ground before the tabs: what hidden parts and the fade go back to. It reaches
    // as far as the tabs painted reach: one in the room at one end may go well past it.
    let (near, far) = strip
        .tabs
        .iter()
        .map(|&(x0, x1)| (geo.x(x0), geo.x(x1)))
        .filter(|&(x0, x1)| x1 > room0 - slant && x0 < room1 + slant)
        .fold((room0, room1), |(near, far), (x0, x1)| (near.min(x0), far.max(x1)));
    let (sx0, sx1) = (((near - slant * 2.0).max(0.0) as u32).min(w), ((far + slant * 2.0).max(0.0) as u32).min(w));
    let (sy0, sy1) = ((ty0.floor().max(0.0) as u32).saturating_sub(1).min(h), (ty1.ceil() as u32 + 1).min(h));
    let ground: Vec<[u8; 4]> = {
        let bits = c.px();
        (sy0..sy1)
            .flat_map(|y| (sx0..sx1).map(move |x| (x, y)))
            .map(|(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                [bits[i], bits[i + 1], bits[i + 2], bits[i + 3]]
            })
            .collect()
    };
    let edge = geo.s(1.5).max(1.0);
    for (i, (name, &(x0, x1))) in v.categories.iter().zip(&strip.tabs).enumerate() {
        let (x0, x1) = (geo.x(x0), geo.x(x1));
        if x1 <= room0 - slant || x0 >= room1 + slant {
            continue;
        }
        let active = i == v.category;
        let hovered = v.hover == Some(Hit::Category(i));
        if active {
            leaning(c, geo, (x0, ty0, x1, ty1), WHITE, 1.0, None);
        } else {
            leaning(c, geo, (x0, ty0, x1, ty1), WHITE, if hovered { 0.16 } else { 0.05 }, None);
            leaning(c, geo, (x0, ty0, x1, ty1), WHITE, if hovered { 0.5 } else { 0.24 }, Some(edge));
        }
        let name = upper(name, v.chinese);
        let tw = c.width(&name, font);
        c.text((x0 + x1 - tw) / 2.0, tmid, &name, font, if active { INK } else { WHITE });
    }
    // Past the room's ends: the ground again; just inside an end with more hidden past it, a
    // fade to it.
    {
        let out = c.px();
        for y in sy0..sy1 {
            for x in sx0..sx1 {
                let fx = x as f32 + 0.5;
                let back = if fx < room0 || fx > room1 {
                    1.0
                } else if strip.hidden_right && fx > room1 - fade {
                    (fx - (room1 - fade)) / fade
                } else if strip.hidden_left && fx < room0 + fade {
                    ((room0 + fade) - fx) / fade
                } else {
                    0.0
                };
                if back > 0.0 {
                    let g = ground[((y - sy0) * (sx1 - sx0) + (x - sx0)) as usize];
                    let (i, k) = (((y * w + x) * 4) as usize, back.min(1.0));
                    for b in 0..3 {
                        out[i + b] = (f32::from(out[i + b]) * (1.0 - k) + f32::from(g[b]) * k).round() as u8;
                    }
                    // GDI's letters leave the alpha at 0: the ground's is kept.
                    out[i + 3] = g[3].max(out[i + 3]);
                }
            }
        }
    }
    let (left, right) = if v.pad { ("LB", "RB") } else { ("Q", "E") };
    let lw = key_width(c, geo, left, v.pad);
    paint_key(c, geo, geo.x(TAB_KEY_LEFT) - lw / 2.0, tmid, left, v.pad, false);
    let right_x = geo.x(strip.end + 14.0).min(room1 + geo.s(14.0));
    paint_key(c, geo, right_x, tmid, right, v.pad, false);
}

/// The band of the row picked, as the game's: white over its first part ([`BAND_SOLID`]), then
/// fading evenly to a lilac (white at [`BAND_END`] over what is under it) at its right end; the
/// fade's start leans as the tabs do, further left at the bottom ([`BAND_LEAN`]). The fade is
/// steep enough that a byte's step is a few pixels wide: no bands, and no dither to shimmer when
/// the picture is scaled.
fn band(c: &mut Canvas, (x0, y0, x1, y1): Rect) {
    c.faded_at((x0, y0, x1, y1), WHITE, |x, y| band_alpha((x0, y0, x1, y1), x, y));
}

/// How much of the band's width is white before its fade, at its middle height.
const BAND_SOLID: f32 = 0.5;
/// How much white is left at the band's right end.
const BAND_END: f32 = 0.32;
/// How far the fade's start moves left for each pixel down, in pixels (the game's band).
const BAND_LEAN: f32 = 0.64;

/// The white of the band `(x0, y0, x1, y1)` at the picture's point `(x, y)` ([`band`]).
fn band_alpha((x0, y0, x1, y1): Rect, x: f32, y: f32) -> f32 {
    let high = (y1 - y0).max(1.0);
    let start = x0 + (x1 - x0) * BAND_SOLID + (0.5 - (y - y0) / high) * high * BAND_LEAN;
    let t = ((x - start) / (x1 - start).max(1.0)).clamp(0.0, 1.0);
    1.0 - (1.0 - BAND_END) * t
}

/// A round mark: filled pink (the value chosen) or hollow.
fn mark(c: &mut Canvas, geo: Geo, cx: f32, cy: f32, chosen: bool) {
    let r = geo.s(15.0);
    if chosen {
        c.disc_a(cx, cy, r, WHITE, 0.45);
        c.disc_a(cx, cy, r - geo.s(3.0), PINK, 1.0);
    } else {
        c.disc_a(cx, cy, r, HOLLOW, 0.3);
        c.ring(cx, cy, r, geo.s(1.6).max(1.0), WHITE, 0.32);
    }
}

/// The list: headings and rows, scrolled as `super::layout` scrolls it, the bar, and the row
/// picked's place.
fn paint_list(c: &mut Canvas, geo: Geo, v: &View) {
    let f = &GAME;
    let heading_font = geo.font(HEAD, 40.0, 400);
    let label_font = geo.font(BODY, 27.0, 400);
    let count_font = geo.font(BODY, 28.0, 400);
    let line_t = geo.s(1.5).max(1.0);
    let headings: Vec<bool> = v.lines.iter().map(|l| matches!(l, Line::Heading(_))).collect();
    let (ys, end) = layout::spans(f, &headings);
    let scroll = layout::scroll(f, &headings, &ys, end, v.picked, v.scroll);
    let (lx0, lx1) = f.row;
    for (i, (l, &(y0, y1))) in v.lines.iter().zip(&ys).enumerate() {
        if !layout::drawn(f, &ys, &headings, i, scroll) {
            continue;
        }
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        let mid = geo.y((y0 + y1) / 2.0);
        match l {
            Line::Heading(title) => {
                let title = c.fitted(&upper(title, v.chinese), heading_font, geo.s(lx1 - lx0));
                c.text(geo.x(lx0), geo.y(y0 + 36.0), &title, heading_font, WHITE);
            }
            Line::Row(r) => {
                let picked = v.picked == Some(i);
                let hovered = matches!(v.hover, Some(Hit::Line(l) | Hit::Prev(l) | Hit::Next(l)) if l == i);
                let ink = if picked {
                    INK
                } else if r.dim {
                    DIM
                } else {
                    WHITE
                };
                if picked {
                    band(c, (geo.x(lx0), geo.y(y0 + 1.0), geo.x(lx1), geo.y(y1 - 1.0)));
                } else {
                    if hovered {
                        c.rect(geo.x(lx0), geo.y(y0 + 1.0), geo.x(lx1), geo.y(y1 - 1.0), WHITE, 0.08, false);
                    }
                    c.rect(geo.x(lx0), geo.y(y1) - line_t, geo.x(lx1), geo.y(y1), WHITE, 0.16, false);
                }
                // The value right-aligned before its place ("2 / 5") and both arrows; without
                // them, at the row's end.
                let mut end = geo.x(lx1 - 20.0);
                if let Some((n, m)) = r.place {
                    end = geo.x(GAME_PLACE_END);
                    let (n, m) = (n.to_string(), m.to_string());
                    let gap = geo.s(11.0);
                    c.text_right(end, mid, &m, label_font, ink);
                    let slash_end = end - c.width(&m, label_font) - gap;
                    c.text_right(slash_end, mid, "/", label_font, if picked { SLASH } else { DIM });
                    let n_end = slash_end - c.width("/", label_font) - gap;
                    c.text_right(n_end, mid, &n, label_font, ink);
                    end = n_end - c.width(&n, label_font) - geo.s(30.0);
                    let chevron_h = geo.s(19.0);
                    let arrow = |hit: Hit| if v.hover == Some(hit) && !picked { PINK } else { ink };
                    c.chevron(geo.x(GAME_ARROW - 37.0), mid, chevron_h, false, arrow(Hit::Prev(i)));
                    c.chevron(geo.x(GAME_ARROW), mid, chevron_h, true, arrow(Hit::Next(i)));
                }
                let label_x = geo.x(lx0 + 21.0);
                let label = c.fitted(&r.label, label_font, geo.s(470.0));
                c.text(label_x, mid, &label, label_font, ink);
                let mut label_end = label_x + c.width(&label, label_font);
                if r.pending {
                    // The mark of a change taken at the next start, as the legend says.
                    c.text(label_end + geo.s(6.0), mid, "*", label_font, if picked { [0xC0, 0x2A, 0x6E] } else { PINK });
                    label_end += c.width("*", label_font) + geo.s(6.0);
                }
                let room = (end - label_end - geo.s(30.0)).max(geo.s(140.0));
                let value = c.fitted(&r.value, label_font, room);
                c.text_right(end, mid, &value, label_font, ink);
                if let Some(done) = r.meter {
                    // How much is done: a thin bar under the label, pink on the plum, dark on the band.
                    let (x0, x1) = (label_x, label_x + geo.s(300.0));
                    let (b0, b1) = (geo.y(y1 - 8.0), geo.y(y1 - 4.0));
                    let (track, fill) = if picked { (INK, INK) } else { (WHITE, PINK) };
                    c.rect(x0, b0, x1, b1, track, if picked { 0.18 } else { 0.16 }, true);
                    c.rect(x0, b0, x0 + (x1 - x0) * f32::from(done.min(100)) / 100.0, b1, fill, 1.0, true);
                }
            }
        }
    }
    // More above or below: a thin line right of the list, the part shown lighter.
    if let Some(((top, bottom), (t0, t1))) = layout::bar(f, end, scroll) {
        let (bx0, bx1) = (geo.x(f.bar.0), geo.x(f.bar.1));
        c.rect(bx0, geo.y(top), bx1, geo.y(bottom), WHITE, 0.08, false);
        let a = if matches!(v.hover, Some(Hit::Thumb | Hit::Bar)) { 0.6 } else { 0.3 };
        c.rect(bx0, geo.y(t0), bx1, geo.y(t1), WHITE, a, true);
    }
    // Where the row picked is in the list, under it at the left: "1 / 9".
    let (n, m) = v.position;
    if v.picked.is_some() && m > 0 {
        let cy = geo.y(GAME_COUNT_MID);
        let here = n.to_string();
        c.text(geo.x(lx0), cy, &here, count_font, WHITE);
        let hw = c.width(&here, count_font);
        c.text(geo.x(lx0) + hw, cy, &format!("  /  {m}"), count_font, DIM);
    }
}

/// The detail of the row picked, on the right: its name centred, a thin pink line down from it,
/// then centred what it does, when a change takes effect, what this run has and the notes, and
/// the values to choose from as rows with round marks, the one chosen pink.
fn paint_detail(c: &mut Canvas, geo: Geo, v: &View) {
    let d = &v.detail;
    let (x0, top, x1) = GAME_DETAIL;
    let centre = (x0 + x1) / 2.0;
    let cx = geo.x(centre);
    let bottom = GAME_NOTE_MID - 44.0;
    let room = geo.s(760.0);
    let heading_font = geo.font(HEAD, 40.0, 400);
    let help = geo.font(BODY, 24.0, 400);
    let strong = geo.font(BODY, 24.0, 600);
    let small = geo.font(BODY, 21.0, 400);
    let step = 34.0;
    let mut y = top + 36.0;
    let title = upper(&d.title, v.chinese);
    for l in c.wrap(&title, heading_font, geo.s(x1 - x0 - 40.0)).into_iter().take(2) {
        centred(c, cx, geo.y(y), &l, heading_font, WHITE);
        y += 44.0;
    }
    if d.title.is_empty() {
        return;
    }
    // The line, faint at its top.
    let (l0, l1) = (y - 8.0, y + 64.0);
    let half = geo.s(1.1).max(0.6);
    c.faded((cx - half, geo.y(l0), cx + half, geo.y(l1)), PINK, false, |t| t.powf(0.8));
    y = l1 + 36.0;
    let say = |c: &mut Canvas, y: &mut f32, text: &str, font: Font, ink: Rgb, step: f32| -> bool {
        for l in c.wrap(text, font, room) {
            if *y > bottom {
                return false;
            }
            centred(c, cx, geo.y(*y), &l, font, ink);
            *y += step;
        }
        true
    };
    if !say(c, &mut y, &d.about, help, WHITE, step) {
        return;
    }
    if let Some((takes, words)) = &d.takes {
        y += 10.0;
        let ink = match takes {
            Takes::Now => NOW,
            Takes::NextStart | Takes::Launcher => LATER,
            Takes::Fixed => FIXED,
        };
        if !say(c, &mut y, words, strong, ink, step) {
            return;
        }
    }
    if let Some(now) = &d.now
        && !say(c, &mut y, now, help, LILAC, step)
    {
        return;
    }
    for note in d.notes.iter().filter(|n| !n.is_empty()) {
        y += 6.0;
        if !say(c, &mut y, note, small, PINK, 30.0) {
            return;
        }
    }
    if d.options.len() > 1 {
        // Rows as the list's, each with its round mark; while choosing, the one the cursor is on
        // on the band, and the rows scrolled to it.
        y += 12.0;
        let line = 54.0;
        let (ox0, ox1) = (centre - 300.0, centre + 300.0);
        let fits = (((bottom + 20.0 - y) / line).floor() as usize).max(1);
        let focus = v.choosing.unwrap_or_else(|| d.options.iter().position(|o| o.1).unwrap_or(0));
        let first = (focus + 1).saturating_sub(fits).min(d.options.len().saturating_sub(fits));
        let font = geo.font(BODY, 24.0, 400);
        for (n, (o, current)) in d.options.iter().enumerate().skip(first).take(fits) {
            let (b0, b1) = (y, y + line);
            let mid = geo.y((b0 + b1) / 2.0);
            let on = v.choosing == Some(n);
            if on {
                band(c, (geo.x(ox0), geo.y(b0 + 1.0), geo.x(ox1), geo.y(b1 - 1.0)));
            } else {
                c.rect(geo.x(ox0), geo.y(b1) - geo.s(1.5).max(1.0), geo.x(ox1), geo.y(b1), WHITE, 0.16, false);
            }
            let o = c.fitted(o, font, geo.s(ox1 - ox0 - 90.0));
            c.text(geo.x(ox0 + 20.0), mid, &o, font, if on { INK } else { WHITE });
            mark(c, geo, geo.x(ox1 - 30.0), mid, *current);
            y += line;
        }
    }
}

/// The hints at the foot: those of the view, or else those of its line of hints.
pub(super) fn foot_of(v: &View) -> Vec<Hint> {
    if v.foot.is_empty() { hints_of(&v.hints) } else { v.foot.clone() }
}

/// The hints at the foot, right-aligned as `super::layout::foot` lays them: what each does in
/// capitals, then its keys; the one the mouse is on lit.
fn paint_foot(c: &mut Canvas, geo: Geo, v: &View) {
    let hints = foot_of(v);
    let parts = foot_parts(c, geo, &hints, v.chinese, v.pad);
    paint_hints(c, geo, v, &hints, &layout::foot(&parts), foot_font(geo), geo, FOOT_Y);
}

/// The hints `hints` where `boxes` lays them, on the line at `y`: the words in `font`, the keys
/// as large as `keys` draws them.
#[allow(clippy::too_many_arguments)]
fn paint_hints(c: &mut Canvas, geo: Geo, v: &View, hints: &[Hint], boxes: &[Option<(Rect, f32)>], font: Font, keys: Geo, y: f32) {
    let mid = geo.y(y);
    for (i, (h, b)) in hints.iter().zip(boxes).enumerate() {
        let Some((rect, at)) = b else { continue };
        let lit = v.hover == Some(Hit::Hint(i));
        if !h.word.is_empty() {
            c.text(geo.x(rect.0 + 4.0), mid, &upper(&h.word, v.chinese), font, if lit { PINK } else { WHITE });
        }
        let mut x = geo.x(*at);
        for k in &h.keys {
            x += paint_key(c, keys, x, mid, k, v.pad, lit) + keys.s(KEY_GAP);
        }
    }
}

/// The compact panel's alpha: its title bar and strips nearly solid, its rows' ground less.
const COMPACT_SOLID: u8 = 242;
const COMPACT_ROWS: u8 = 205;

/// Where the compact panel's parts under its list lie for `v`: the list's end, the description's
/// lines (each with its colour), the line of keys, its hints and their parts, the panel's bottom;
/// in reference pixels.
struct CompactPlan {
    list_end: f32,
    about: Vec<(String, Rgb)>,
    about_top: f32,
    foot: layout::FootLine,
    hints: Vec<Hint>,
    parts: Vec<(f32, f32)>,
    bottom: f32,
}

/// The most lines the compact panel gives a row's description, and a note under it. Enough
/// for the trainer's longest texts at 1080p; the panel still ends well above the screen's
/// bottom (the list ends by 606, eight lines and the keys add about 250 of 1080).
const COMPACT_ABOUT_LINES: usize = 6;
const COMPACT_NOTE_LINES: usize = 3;

/// The first `most` of `lines`; the last one ends in "…" when more were left out (none was
/// cut silently before 2026-12-09: three lines, the rest gone mid-sentence).
fn clipped(mut lines: Vec<String>, most: usize) -> Vec<String> {
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }
    lines
}

fn compact_text(geo: Geo) -> Font {
    geo.font(BODY, 19.0, 400)
}

fn compact_word(geo: Geo) -> Font {
    geo.font(HEAD, 21.0, 400)
}

fn compact_plan(c: &mut Canvas, geo: Geo, v: &View) -> CompactPlan {
    let headings: Vec<bool> = v.lines.iter().map(|l| matches!(l, Line::Heading(_))).collect();
    let (_, end) = layout::spans(&COMPACT, &headings);
    let list_end = layout::compact_list_end(end);
    let font = compact_text(geo);
    let room = geo.s(COMPACT_X.1 - COMPACT_X.0 - 32.0);
    let mut about: Vec<(String, Rgb)> = clipped(c.wrap(&v.detail.about, font, room), COMPACT_ABOUT_LINES).into_iter().map(|l| (l, WHITE)).collect();
    if let Some(n) = v.detail.notes.iter().find(|n| !n.is_empty()) {
        about.extend(clipped(c.wrap(n, font, room), COMPACT_NOTE_LINES).into_iter().map(|l| (l, LILAC)));
    }
    if let Some(note) = &v.note {
        about.extend(clipped(c.wrap(note, font, room), COMPACT_NOTE_LINES).into_iter().map(|l| (l, PINK)));
    }
    let about_top = list_end;
    let about_end = if about.is_empty() { list_end } else { about_top + 14.0 + 26.0 * about.len() as f32 + 8.0 };
    let foot = layout::FootLine { y: about_end + COMPACT_FOOT_HIGH / 2.0, ..COMPACT_FOOT };
    let hints = foot_of(v);
    let parts = foot_parts_in(c, geo, &hints, v.chinese, v.pad, compact_word(geo), keys_of(geo, COMPACT_FOOT.key));
    CompactPlan { list_end, about, about_top, foot, hints, parts, bottom: about_end + COMPACT_FOOT_HIGH }
}

/// The compact panel's box, its keys' boxes and its tabs' boxes (in reference pixels; a tab slid
/// out of the room an empty box) as [`paint_compact`] lays them for `v` in a picture of `geo`:
/// for the mouse.
pub(super) fn compact_boxes(v: &View, geo: Geo) -> (Rect, Vec<Option<Rect>>, Vec<Rect>) {
    let Some(mut c) = Canvas::new(1, 1, v.chinese) else { return (layout::COMPACT.panel, Vec::new(), Vec::new()) };
    let plan = compact_plan(&mut c, geo, v);
    let boxes = layout::foot_in(&plan.foot, &plan.parts).into_iter().map(|b| b.map(|(r, _)| r)).collect();
    // A tab takes the strip's height and half the gap to its neighbours.
    let across = |x: f32| geo.to_reference((x, 0.0)).0;
    let tabs = compact_tab_plan(&mut c, geo, v)
        .tabs
        .into_iter()
        .map(|t| t.map_or((0.0, 0.0, 0.0, 0.0), |(x0, x1, _)| (across(x0) - 8.0, COMPACT_TITLE_END, across(x1) + 8.0, COMPACT.list_top)))
        .collect();
    (layout::compact_panel(plan.bottom), boxes, tabs)
}

/// Sets a box of the picture to a gradient from `left` to `right` across, `alpha` solid (not
/// blended: the panel's own ground over the game).
fn ground_box(c: &mut Canvas, w: u32, h: u32, (x0, y0, x1, y1): Rect, left: Rgb, right: Rgb, alpha: u8) {
    let (x0, x1) = ((x0.round().max(0.0) as u32).min(w), (x1.round().max(0.0) as u32).min(w));
    let (y0, y1) = ((y0.round().max(0.0) as u32).min(h), (y1.round().max(0.0) as u32).min(h));
    let span = (x1.saturating_sub(x0)).max(1) as f32;
    let colours: Vec<Rgb> = (x0..x1).map(|x| mix_rgb(left, right, (x - x0) as f32 / span)).collect();
    let px = c.px();
    for y in y0..y1 {
        for (x, rgb) in (x0..x1).zip(&colours) {
            let i = ((y * w + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[rgb[2], rgb[1], rgb[0], alpha.max(1)]);
        }
    }
}

/// The compact panel's row place ("3 / 12") at the strip's right; empty without rows.
fn compact_count(v: &View) -> String {
    let (n, m) = v.position;
    if m > 0 { format!("{n} / {m}") } else { String::new() }
}

/// The compact panel's tabs as [`paint_compact`] lays them in its strip, in picture pixels.
struct CompactTabs {
    /// Per page: where its name begins and ends, and the name as drawn (the shown one fitted to
    /// the room); none where the strip slid it out of the room.
    tabs: Vec<Option<(f32, f32, String)>>,
    /// The keys that turn the pages (Q and E, LB and RB from a pad) and where each begins; none
    /// with one page.
    keys: Option<[(&'static str, f32); 2]>,
}

/// The compact panel's tabs for `v` in a picture of `geo`: every page's name between the
/// strip's left and the row place, the keys that turn them at the ends; a strip too long for
/// the room slides so the tab shown is in sight. Laid once for the painting and once for the
/// mouse, so that what is clicked is what is drawn.
fn compact_tab_plan(c: &mut Canvas, geo: Geo, v: &View) -> CompactTabs {
    let mut out = CompactTabs { tabs: Vec::new(), keys: None };
    if v.categories.is_empty() {
        return out;
    }
    let count_w = c.width(&compact_count(v), geo.font(BODY, 18.0, 400));
    let left = geo.x(COMPACT_X.0) + geo.s(16.0);
    let right = geo.x(COMPACT_X.1) - geo.s(16.0) - if count_w > 0.0 { count_w + geo.s(16.0) } else { 0.0 };
    let font = geo.font(HEAD, 20.0, 400);
    let key_font = geo.font(BODY, 16.0, 400);
    let many = v.categories.len() > 1;
    let (prev, next) = if v.pad { ("LB", "RB") } else { ("Q", "E") };
    let (prev_w, next_w) = if many { (c.width(prev, key_font), c.width(next, key_font)) } else { (0.0, 0.0) };
    let key_gap = geo.s(12.0);
    let (from, to) = if many { (left + prev_w + key_gap, right - next_w - key_gap) } else { (left, right) };
    let names: Vec<String> = v.categories.iter().map(|p| upper(p, v.chinese)).collect();
    let widths: Vec<f32> = names.iter().map(|n| c.width(n, font)).collect();
    let gap = geo.s(22.0);
    let mut starts = Vec::with_capacity(widths.len());
    let mut total = 0.0;
    for w in &widths {
        starts.push(total);
        total += w + gap;
    }
    let shown = v.category.min(names.len() - 1);
    let room = (to - from).max(1.0);
    let shift = (starts[shown] + widths[shown] - room).max(0.0).min(starts[shown]);
    for (i, name) in names.into_iter().enumerate() {
        let x = from + starts[i] - shift;
        let on = i == shown;
        if !on && (x < from - 0.5 || x + widths[i] > to + 0.5) {
            out.tabs.push(None);
            continue;
        }
        let name = if on { c.fitted(&name, font, room) } else { name };
        let w = c.width(&name, font);
        out.tabs.push(Some((x, x + w, name)));
    }
    if many {
        // The key after the tabs: right after the last one when they all fit.
        let strip_end = (from + (total - gap) - shift).min(to);
        out.keys = Some([(prev, left), (next, strip_end + key_gap)]);
    }
    out
}

/// The compact panel's tabs painted at `mid`: the one shown white and underlined, the others
/// dim. Before 2026-12-10 only the shown page's name was there, so the F2 menu was turned blind
/// (the player's word).
fn compact_tabs(c: &mut Canvas, geo: Geo, v: &View, mid: f32) {
    let plan = compact_tab_plan(c, geo, v);
    let font = geo.font(HEAD, 20.0, 400);
    let key_font = geo.font(BODY, 16.0, 400);
    let shown = v.category.min(plan.tabs.len().saturating_sub(1));
    for (i, tab) in plan.tabs.iter().enumerate() {
        let Some((x, end, name)) = tab else { continue };
        let on = i == shown;
        c.text(*x, mid, name, font, if on { WHITE } else { DIM });
        if on {
            c.rect(*x, mid + geo.s(11.0), *end, mid + geo.s(13.0), PINK, 1.0, true);
        }
    }
    for (key, x) in plan.keys.into_iter().flatten() {
        c.text(x, mid, key, key_font, DIM);
    }
}

/// The compact panel at the top left, the game seen around it: a title bar with the page's
/// name, a strip with every tab (the shown one marked) and the row's place, the rows (the one picked on the band,
/// a value between its arrows), the description, and a line of keys.
fn paint_compact(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    let mut c = Canvas::new(w, h, v.chinese)?;
    let geo = Geo::new(w, h, v.style.text);
    // Around the panel the game shows: all but see-through (an alpha of 0 would be taken for
    // GDI's letters).
    for p in c.px().chunks_exact_mut(4) {
        p.copy_from_slice(&[0, 0, 0, 1]);
    }
    let plan = compact_plan(&mut c, geo, v);
    let f = &COMPACT;
    let (x0, x1) = (geo.x(COMPACT_X.0), geo.x(COMPACT_X.1));
    let band_y = |a: f32, b: f32| (x0, geo.y(a), x1, geo.y(b));
    // The title bar and the strip under it.
    ground_box(&mut c, w, h, band_y(COMPACT_TOP, COMPACT_TITLE_END), PLUM_TL, PLUM_TR, COMPACT_SOLID);
    let title = if v.heading.is_empty() { &v.title } else { &v.heading };
    let title_font = geo.font(HEAD, 38.0, 400);
    let title = c.fitted(&upper(title, v.chinese), title_font, x1 - x0 - geo.s(32.0));
    c.text(x0 + geo.s(16.0), geo.y((COMPACT_TOP + COMPACT_TITLE_END) / 2.0), &title, title_font, WHITE);
    ground_box(&mut c, w, h, band_y(COMPACT_TITLE_END, f.list_top), SHADE, PLUM_BL, COMPACT_SOLID);
    let strip_mid = geo.y((COMPACT_TITLE_END + f.list_top) / 2.0);
    let small = geo.font(BODY, 18.0, 400);
    c.text_right(x1 - geo.s(16.0), strip_mid, &compact_count(v), small, DIM);
    compact_tabs(&mut c, geo, v, strip_mid);
    // The rows.
    ground_box(&mut c, w, h, band_y(f.list_top, plan.list_end), PLUM_BL, PLUM_BR, COMPACT_ROWS);
    let headings: Vec<bool> = v.lines.iter().map(|l| matches!(l, Line::Heading(_))).collect();
    let (ys, end) = layout::spans(f, &headings);
    let scroll = layout::scroll(f, &headings, &ys, end, v.picked, v.scroll);
    let label_font = geo.font(BODY, 21.0, 400);
    let heading_font = geo.font(HEAD, 22.0, 400);
    let (rx0, rx1) = (geo.x(f.row.0), geo.x(f.row.1));
    let line_t = geo.s(1.0).max(1.0);
    for (i, (l, &(y0, y1))) in v.lines.iter().zip(&ys).enumerate() {
        if !layout::drawn(f, &ys, &headings, i, scroll) {
            continue;
        }
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        let mid = geo.y((y0 + y1) / 2.0);
        match l {
            Line::Heading(title) => {
                let title = c.fitted(&upper(title, v.chinese), heading_font, rx1 - rx0 - geo.s(32.0));
                c.text(rx0 + geo.s(16.0), mid, &title, heading_font, DIM);
            }
            Line::Row(r) => {
                let picked = v.picked == Some(i);
                let hovered = matches!(v.hover, Some(Hit::Line(l) | Hit::Prev(l) | Hit::Next(l)) if l == i);
                let ink = if picked {
                    INK
                } else if r.dim {
                    DIM
                } else {
                    WHITE
                };
                if picked {
                    band(&mut c, (x0, geo.y(y0), x1, geo.y(y1)));
                } else {
                    if hovered {
                        c.rect(x0, geo.y(y0), x1, geo.y(y1), WHITE, 0.08, false);
                    }
                    c.rect(rx0 + geo.s(12.0), geo.y(y1) - line_t, rx1 - geo.s(12.0), geo.y(y1), WHITE, 0.1, false);
                }
                let value_end = if r.place.is_some_and(|(_, m)| m > 1) {
                    let (p, q) = (geo.x(COMPACT_PREV), geo.x(COMPACT_NEXT));
                    let arrow = |hit: Hit| if v.hover == Some(hit) && !picked { PINK } else { ink };
                    c.chevron(p, mid, geo.s(15.0), false, arrow(Hit::Prev(i)));
                    c.chevron(q, mid, geo.s(15.0), true, arrow(Hit::Next(i)));
                    let value = c.fitted(&r.value, label_font, q - p - geo.s(30.0));
                    centred(&mut c, (p + q) / 2.0, mid, &value, label_font, ink);
                    p - geo.s(16.0)
                } else {
                    let value = c.fitted(&r.value, label_font, geo.s(200.0));
                    let vw = c.width(&value, label_font);
                    c.text_right(rx1 - geo.s(14.0), mid, &value, label_font, ink);
                    rx1 - geo.s(14.0) - vw - geo.s(16.0)
                };
                let mut label = c.fitted(&r.label, label_font, (value_end - rx0 - geo.s(16.0)).max(geo.s(60.0)));
                if r.pending {
                    label.push_str(" *");
                }
                c.text(rx0 + geo.s(16.0), mid, &label, label_font, ink);
            }
        }
    }
    if let Some(((top, bottom), (t0, t1))) = layout::bar(f, end, scroll) {
        let (bx0, bx1) = (geo.x(f.bar.0), geo.x(f.bar.1));
        c.rect(bx0, geo.y(top), bx1, geo.y(bottom), WHITE, 0.1, false);
        c.rect(bx0, geo.y(t0), bx1, geo.y(t1), WHITE, 0.4, true);
    }
    // The description, under a thin pink line.
    if !plan.about.is_empty() {
        let about_end = plan.foot.y - COMPACT_FOOT_HIGH / 2.0;
        ground_box(&mut c, w, h, band_y(plan.about_top, about_end), SHADE, SHADE, COMPACT_SOLID);
        c.rect(x0, geo.y(plan.about_top), x1, geo.y(plan.about_top) + geo.s(2.0).max(1.0), PINK, 0.9, true);
        let font = compact_text(geo);
        for (k, (line, rgb)) in plan.about.iter().enumerate() {
            c.text(x0 + geo.s(16.0), geo.y(plan.about_top + 14.0 + 13.0 + 26.0 * k as f32), line, font, *rgb);
        }
    }
    // The keys.
    ground_box(&mut c, w, h, band_y(plan.bottom - COMPACT_FOOT_HIGH, plan.bottom), SHADE, PLUM_BL, COMPACT_SOLID);
    let boxes = layout::foot_in(&plan.foot, &plan.parts);
    paint_hints(&mut c, geo, v, &plan.hints, &boxes, compact_word(geo), keys_of(geo, COMPACT_FOOT.key), plan.foot.y);
    Some((w, h, c.finish()))
}

/// The hints of a line ("key word   key word ...", or "key: word", as the mod menu writes them),
/// each key split into the keys it names: "Q/E" is Q and E, "Up/Down" the arrows, "Enter or
/// Left/Right" Enter and the arrows. Text that has no such parts is one hint without keys.
pub(super) fn hints_of(hints: &str) -> Vec<Hint> {
    let parts = key_parts(hints);
    if parts.is_empty() {
        return if hints.trim().is_empty() { Vec::new() } else { vec![Hint { word: hints.trim().to_owned(), ..Hint::default() }] };
    }
    parts.into_iter().map(|(key, word)| Hint { word, keys: split_keys(&key), act: 0 }).collect()
}

/// The keys a hint's key names.
fn split_keys(key: &str) -> Vec<String> {
    let arrows = |k: &str| -> Option<&'static str> {
        Some(match k.to_ascii_lowercase().as_str() {
            "up/down" => "↑↓",
            "left/right" => "←→",
            "up" => "↑",
            "down" => "↓",
            "left" => "←",
            "right" => "→",
            _ => return None,
        })
    };
    key.split(" or ")
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .flat_map(|k| {
            if let Some(a) = arrows(k) {
                return vec![a.to_owned()];
            }
            let pieces: Vec<&str> = k.split('/').collect();
            if pieces.len() > 1 && pieces.iter().all(|p| !p.is_empty() && p.chars().count() <= 3) {
                pieces.into_iter().map(str::to_owned).collect()
            } else {
                vec![k.to_owned()]
            }
        })
        .collect()
}

/// The parts of a line of hints: each key and what it does. Parts are three spaces apart; in each
/// the key is before ": " or else the first word.
fn key_parts(hints: &str) -> Vec<(String, String)> {
    hints
        .split("   ")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            let (key, word) = p.split_once(": ").or_else(|| p.split_once(' '))?;
            Some((key.trim().to_owned(), word.trim().to_owned()))
        })
        .collect()
}

/// Asking whether to reset the category: the menu dimmed, the question large in the middle, what
/// it does under it, and yes and no as two rows where `super::layout::GAME` has them.
fn paint_ask(c: &mut Canvas, geo: Geo, v: &View, [title, text, yes, no]: &[String; 4], w: u32, h: u32) {
    c.rect(0.0, 0.0, w as f32, h as f32, SHADE, 0.86, true);
    // The question's own band across, nearly solid, so the menu under it does not show through.
    let below = GAME.ask_buttons[1].3 + 34.0;
    c.rect(0.0, geo.y(306.0), w as f32, geo.y(below), SHADE, 0.9, true);
    let cx = geo.x(960.0);
    let big = geo.font(HEAD, 64.0, 400);
    let mut y = 380.0;
    for l in c.wrap(&upper(title, v.chinese), big, geo.s(1100.0)).into_iter().take(2) {
        centred(c, cx, geo.y(y), &l, big, WHITE);
        y += 70.0;
    }
    let half = geo.s(1.1).max(0.6);
    c.faded((cx - half, geo.y(y - 22.0), cx + half, geo.y(y + 30.0)), PINK, false, |t| t.powf(0.8));
    let help = geo.font(BODY, 25.0, 400);
    let mut ty = y + 64.0;
    for l in c.wrap(text, help, geo.s(780.0)) {
        if ty > GAME.ask_buttons[0].1 - 26.0 {
            break;
        }
        centred(c, cx, geo.y(ty), &l, help, WHITE);
        ty += 37.0;
    }
    let font = geo.font(BODY, 27.0, 400);
    for (i, (word, hit)) in [(yes, Hit::Yes), (no, Hit::No)].into_iter().enumerate() {
        // Yes is marked, or the one the mouse is over.
        let focused = if matches!(v.hover, Some(Hit::Yes | Hit::No)) { v.hover == Some(hit) } else { i == 0 };
        let (bx0, by0, bx1, by1) = layout::ask_button_box(&GAME, i);
        let (x0, y0, x1, y1) = (geo.x(bx0), geo.y(by0), geo.x(bx1), geo.y(by1));
        if focused {
            band(c, (x0, y0 + geo.s(1.0), x1, y1 - geo.s(1.0)));
        } else {
            c.rect(x0, y1 - geo.s(1.5).max(1.0), x1, y1, WHITE, 0.16, false);
        }
        c.text(x0 + geo.s(21.0), (y0 + y1) / 2.0, word, font, if focused { INK } else { WHITE });
        mark(c, geo, x1 - geo.s(30.0), (y0 + y1) / 2.0, focused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_description_says_so() {
        let lines = |n: usize| (0..n).map(|i| format!("line {i}")).collect::<Vec<_>>();
        assert_eq!(clipped(lines(2), 3), lines(2));
        assert_eq!(clipped(lines(3), 3), lines(3));
        let cut = clipped(lines(5), 3);
        assert_eq!(cut, ["line 0", "line 1", "line 2…"]);
    }

    #[test]
    fn the_hints_become_keys_and_words() {
        assert_eq!(
            key_parts("↑↓ row   ←→ value   Enter list   Q/E category"),
            [("↑↓", "row"), ("←→", "value"), ("Enter", "list"), ("Q/E", "category")].map(|(k, w)| (k.to_owned(), w.to_owned()))
        );
        // The mod menu's: the key before the colon.
        assert_eq!(
            key_parts("Up/Down: pick   Enter or Left/Right: on/off   Esc: close"),
            [("Up/Down", "pick"), ("Enter or Left/Right", "on/off"), ("Esc", "close")].map(|(k, w)| (k.to_owned(), w.to_owned()))
        );
        assert_eq!(key_parts("D-pad row and value"), [("D-pad".to_owned(), "row and value".to_owned())]);
        assert!(key_parts("").is_empty());
    }

    /// Each hint's key is split into the keys it names, each in its own box.
    #[test]
    fn a_hints_key_is_split_into_its_keys() {
        let keys = |k: &str| split_keys(k);
        assert_eq!(keys("Q/E"), ["Q", "E"]);
        assert_eq!(keys("LB/RB"), ["LB", "RB"]);
        assert_eq!(keys("Up/Down"), ["↑↓"]);
        assert_eq!(keys("Enter or Left/Right"), ["Enter", "←→"]);
        assert_eq!(keys("Esc"), ["Esc"]);
        assert_eq!(keys("Alt+Num1"), ["Alt+Num1"]);
        assert_eq!(keys("Page Up/Page Down"), ["Page Up/Page Down"], "long names stay one key");
        let hints = hints_of("Up/Down: pick   Q/E: page   Esc: close");
        assert_eq!(hints.len(), 3);
        assert_eq!((hints[1].word.as_str(), hints[1].keys.clone()), ("page", vec!["Q".to_owned(), "E".to_owned()]));
        assert!(hints.iter().all(|h| h.act == 0), "a line's hints do nothing when clicked");
        assert_eq!(hints_of("just words").len(), 1);
        assert!(hints_of("").is_empty());
    }

    /// Arrows are drawn, a mouse button and a pad's face button are round, the rest boxed.
    #[test]
    fn keys_are_drawn_by_their_kind() {
        assert!(matches!(key_kind("↑↓", false), KeyKind::Arrows(a) if a == ['↑', '↓']));
        assert!(matches!(key_kind("RMB", false), KeyKind::Round));
        assert!(matches!(key_kind("A", true), KeyKind::Round));
        assert!(matches!(key_kind("X", false), KeyKind::Boxed), "the keyboard's X is a key");
        assert!(matches!(key_kind("Esc", false), KeyKind::Boxed));
    }

    #[test]
    fn capitals_but_in_chinese() {
        assert_eq!(upper("Anzeige & Größe", false), "ANZEIGE & GRÖSSE");
        assert_eq!(upper("显示", true), "显示");
    }

    /// The picked row's band: white over its first half, then an even fade to its end's lilac,
    /// the fade's start leaning (further left at the bottom).
    #[test]
    fn the_picked_rows_band_fades_evenly() {
        let r = (100.0, 10.0, 900.0, 74.0);
        let a = |x: f32| band_alpha(r, x, 42.0);
        assert_eq!(a(110.0), 1.0);
        assert_eq!(a(480.0), 1.0, "white to its middle");
        assert!((a(899.9) - BAND_END).abs() < 0.01, "{}", a(899.9));
        let (s1, s2) = (a(600.0) - a(650.0), a(800.0) - a(850.0));
        assert!(s1 > 0.0 && (s1 - s2).abs() < 1e-4, "an even fade: {s1} {s2}");
        assert!(band_alpha(r, 495.0, 70.0) < band_alpha(r, 495.0, 14.0), "it leans");
    }

    /// The band painted over the plum shows no step: next to each other its pixels differ by a
    /// byte or so, and over a run of them it only darkens.
    #[test]
    fn the_band_shows_no_steps() {
        let (w, h) = (900u32, 80u32);
        let Some(mut c) = Canvas::new(w, h, false) else { return };
        for p in c.px().chunks_exact_mut(4) {
            p.copy_from_slice(&[PLUM_BL[2], PLUM_BL[1], PLUM_BL[0], 255]);
        }
        band(&mut c, (20.0, 8.0, 880.0, 72.0));
        let px = c.finish();
        let y = 40usize;
        let green: Vec<i32> = (20..880).map(|x| i32::from(px[y * w as usize + x][1])).collect();
        for pair in green.windows(2) {
            assert!((pair[0] - pair[1]).abs() <= 3, "a step of {} in the band", pair[0] - pair[1]);
        }
        let mean = |at: usize| green[at..at + 16].iter().sum::<i32>() as f32 / 16.0;
        let means: Vec<f32> = (0..green.len() - 16).step_by(16).map(mean).collect();
        for pair in means.windows(2) {
            assert!(pair[1] <= pair[0] + 0.75, "the band lightens again: {pair:?}");
        }
        assert!(green[0] >= 250 && green[green.len() - 1] < 140, "{} .. {}", green[0], green[green.len() - 1]);
    }
}
