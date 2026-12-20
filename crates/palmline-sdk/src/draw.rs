// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing over the game (ABI 1.2): build a [`DrawList`] in a tick and hand
//! it to [`Game::draw`](crate::Game::draw); Palmline's overlay draws it over
//! the presented frame.
//!
//! The place is the game's picture inset by 4 % at each edge (the safe
//! area). Every length is in units of the safe area's height ("u"), so a
//! circle stays round on any screen. A point is in u from the anchor, right
//! and down; [`DrawList::anchor`] sets the anchor, a point of the safe area
//! in fractions of it (0, 0 its top left, 1, 1 its bottom right), for the
//! shapes after it. Angles are degrees, 0 straight up, clockwise.
//!
//! ```ignore
//! let mut list = DrawList::new();
//! list.anchor(1.0, 1.0); // the bottom right corner of the safe area
//! list.round_rect(-0.30, -0.12, 0.30, 0.12, 0.02, Color::rgba(0, 0, 0, 160));
//! list.text(-0.15, -0.06, 0.06, "88 km/h", TextStyle::centered(), Color::WHITE);
//! game.draw(&list)?;
//! ```
//!
//! A list stays shown while the mod sends one each tick; the host takes it
//! away two ticks after the last, and the overlay hides it while the game
//! does not tick or a menu over it is open.
//!
//! The builder keeps every list valid: numbers are clamped to the host's
//! ranges, texts lose control characters and are cut to 128 bytes, and a
//! shape with a number that is not finite, an invisible one, or one past the
//! caps is left out ([`DrawList::dropped`] counts them).

use crate::abi::{self, PlmDrawCmd};

/// How far a point may lie from its anchor, in u, either way.
pub const POINT_MAX: f32 = 4.0;
/// The longest length, in u.
pub const LENGTH_MAX: f32 = 2.0;

/// A colour with its opacity: `0xRRGGBBAA`, alpha 255 solid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Color(pub u32);

impl Color {
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const TRANSPARENT: Color = Color(0);

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color(u32::from_be_bytes([r, g, b, a]))
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::rgba(r, g, b, 255)
    }

    /// Red, green, blue, alpha.
    pub const fn parts(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }

    pub const fn alpha(self) -> u8 {
        self.parts()[3]
    }

    /// The colour with another opacity.
    pub const fn with_alpha(self, a: u8) -> Color {
        Color((self.0 & 0xFFFF_FF00) | a as u32)
    }

    /// The colour with its opacity times `f` (0 to 1).
    pub fn fade(self, f: f32) -> Color {
        let f = if f.is_finite() { f.clamp(0.0, 1.0) } else { 0.0 };
        self.with_alpha((f32::from(self.alpha()) * f).round() as u8)
    }

    /// The colour `t` of the way (0 to 1) to `other`, opacity included.
    pub fn mix(self, other: Color, t: f32) -> Color {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        let (a, b) = (self.parts(), other.parts());
        let m = |i: usize| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t).round() as u8;
        Color::rgba(m(0), m(1), m(2), m(3))
    }

    /// A colour from `RRGGBB` or `RRGGBBAA` hex digits, with or without a
    /// leading `#`; `None` for anything else.
    pub fn parse(hex: &str) -> Option<Color> {
        let digits = hex.trim();
        let digits = digits.strip_prefix('#').unwrap_or(digits);
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(digits, 16).ok()?;
        match digits.len() {
            6 => Some(Color((v << 8) | 0xFF)),
            8 => Some(Color(v)),
            _ => None,
        }
    }

    /// `#RRGGBBAA`.
    pub fn to_hex(self) -> String {
        format!("#{:08X}", self.0)
    }
}

/// Where a text stands against its point, across.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// Where a text stands against its point, down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Valign {
    Top,
    #[default]
    Middle,
    Bottom,
}

/// How a text is set: its alignment and whether in the game's narrow heavy
/// heading face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextStyle {
    pub align: Align,
    pub valign: Valign,
    pub bold: bool,
}

impl TextStyle {
    /// Centred on its point both ways.
    pub const fn centered() -> TextStyle {
        TextStyle { align: Align::Center, valign: Valign::Middle, bold: false }
    }

    pub const fn align(mut self, align: Align) -> TextStyle {
        self.align = align;
        self
    }

    pub const fn valign(mut self, valign: Valign) -> TextStyle {
        self.valign = valign;
        self
    }

    pub const fn bold(mut self) -> TextStyle {
        self.bold = true;
        self
    }

    fn flags(self) -> u32 {
        let across = match self.align {
            Align::Left => abi::PLM_DRAW_ALIGN_LEFT,
            Align::Center => abi::PLM_DRAW_ALIGN_CENTER,
            Align::Right => abi::PLM_DRAW_ALIGN_RIGHT,
        };
        let down = match self.valign {
            Valign::Top => abi::PLM_DRAW_TOP,
            Valign::Middle => 0,
            Valign::Bottom => abi::PLM_DRAW_BOTTOM,
        };
        across | down | if self.bold { abi::PLM_DRAW_BOLD } else { 0 }
    }
}

/// A list of shapes for one tick. See the module.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrawList {
    cmds: Vec<PlmDrawCmd>,
    text: Vec<u8>,
    dropped: usize,
}

fn point(v: f32) -> f32 {
    v.clamp(-POINT_MAX, POINT_MAX)
}

fn length(v: f32) -> f32 {
    v.clamp(0.0, LENGTH_MAX)
}

fn offset(v: f32) -> f32 {
    v.clamp(-LENGTH_MAX, LENGTH_MAX)
}

fn angle(v: f32) -> f32 {
    v.clamp(-3600.0, 3600.0)
}

impl DrawList {
    pub fn new() -> DrawList {
        DrawList::default()
    }

    /// Empties the list (its room stays), to build the next tick's.
    pub fn clear(&mut self) {
        self.cmds.clear();
        self.text.clear();
        self.dropped = 0;
    }

    /// How many commands the list has, anchors included.
    pub fn len(&self) -> usize {
        self.cmds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    /// How many shapes were left out (see the module).
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// The commands as the host gets them.
    pub fn commands(&self) -> &[PlmDrawCmd] {
        &self.cmds
    }

    /// The text buffer as the host gets it.
    pub fn text_bytes(&self) -> &[u8] {
        &self.text
    }

    fn push(&mut self, cmd: PlmDrawCmd, numbers: &[f32]) {
        let visible = cmd.kind == abi::PLM_DRAW_ANCHOR || cmd.rgba & 0xFF != 0;
        if !visible || numbers.iter().any(|v| !v.is_finite()) || self.cmds.len() >= abi::PLM_DRAW_MAX_CMDS {
            self.dropped += 1;
            return;
        }
        self.cmds.push(cmd);
    }

    /// Sets the anchor of the shapes after it: a point of the safe area in
    /// fractions of it, each clamped to 0 to 1.
    pub fn anchor(&mut self, x: f32, y: f32) {
        let cmd = PlmDrawCmd { kind: abi::PLM_DRAW_ANCHOR, x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0), ..Default::default() };
        self.push(cmd, &[x, y]);
    }

    /// A filled box: top left `(x, y)`, size `w` by `h`.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        self.round_rect(x, y, w, h, 0.0, color);
    }

    /// A filled box with corners of radius `r`.
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
        self.outline(x, y, w, h, r, 0.0, color);
    }

    /// A box's outline `thick` thick, inside its edge (0: filled).
    #[allow(clippy::too_many_arguments)]
    pub fn outline(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, thick: f32, color: Color) {
        let cmd = PlmDrawCmd {
            kind: abi::PLM_DRAW_RECT,
            rgba: color.0,
            x: point(x),
            y: point(y),
            w: length(w),
            h: length(h),
            a: length(r),
            b: length(thick),
            ..Default::default()
        };
        self.push(cmd, &[x, y, w, h, r, thick]);
    }

    /// A part of a ring around `(x, y)`: outer radius `radius`, `thick`
    /// thick, from `start` over `sweep` degrees, round ends if `round`.
    #[allow(clippy::too_many_arguments)]
    pub fn arc(&mut self, x: f32, y: f32, radius: f32, thick: f32, start: f32, sweep: f32, round: bool, color: Color) {
        let cmd = PlmDrawCmd {
            kind: abi::PLM_DRAW_ARC,
            rgba: color.0,
            x: point(x),
            y: point(y),
            w: length(radius),
            h: length(thick),
            a: angle(start),
            b: angle(sweep),
            flags: if round { abi::PLM_DRAW_ROUND } else { 0 },
            ..Default::default()
        };
        self.push(cmd, &[x, y, radius, thick, start, sweep]);
    }

    /// A whole ring.
    pub fn ring(&mut self, x: f32, y: f32, radius: f32, thick: f32, color: Color) {
        self.arc(x, y, radius, thick, 0.0, 360.0, false, color);
    }

    /// A filled circle.
    pub fn disc(&mut self, x: f32, y: f32, radius: f32, color: Color) {
        self.arc(x, y, radius, radius, 0.0, 360.0, false, color);
    }

    /// A line from `(x0, y0)` to `(x1, y1)`, `thick` thick, round ends if
    /// `round`. Its ends lie at most 2 u apart on each axis.
    #[allow(clippy::too_many_arguments)]
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, round: bool, color: Color) {
        let cmd = PlmDrawCmd {
            kind: abi::PLM_DRAW_LINE,
            rgba: color.0,
            x: point(x0),
            y: point(y0),
            w: offset(x1 - x0),
            h: offset(y1 - y0),
            a: length(thick),
            flags: if round { abi::PLM_DRAW_ROUND } else { 0 },
            ..Default::default()
        };
        self.push(cmd, &[x0, y0, x1, y1, thick]);
    }

    /// A filled triangle with corners `p`, `q`, `r`.
    pub fn triangle(&mut self, p: (f32, f32), q: (f32, f32), r: (f32, f32), color: Color) {
        let cmd = PlmDrawCmd {
            kind: abi::PLM_DRAW_TRIANGLE,
            rgba: color.0,
            x: point(p.0),
            y: point(p.1),
            w: offset(q.0 - p.0),
            h: offset(q.1 - p.1),
            a: offset(r.0 - p.0),
            b: offset(r.1 - p.1),
            ..Default::default()
        };
        self.push(cmd, &[p.0, p.1, q.0, q.1, r.0, r.1]);
    }

    /// A text at `(x, y)`, a line `size` high, set as `style` says.
    pub fn text(&mut self, x: f32, y: f32, size: f32, text: &str, style: TextStyle, color: Color) {
        let mut clean = String::with_capacity(text.len().min(abi::PLM_DRAW_MAX_TEXT_LEN));
        for c in text.chars().filter(|c| !c.is_control()) {
            if clean.len() + c.len_utf8() > abi::PLM_DRAW_MAX_TEXT_LEN {
                break;
            }
            clean.push(c);
        }
        if clean.is_empty() || self.text.len() + clean.len() > abi::PLM_DRAW_MAX_TEXT {
            self.dropped += 1;
            return;
        }
        let cmd = PlmDrawCmd {
            kind: abi::PLM_DRAW_TEXT,
            rgba: color.0,
            x: point(x),
            y: point(y),
            w: length(size),
            text: self.text.len() as u32,
            text_len: clean.len() as u32,
            flags: style.flags(),
            ..Default::default()
        };
        let before = self.cmds.len();
        self.push(cmd, &[x, y, size]);
        if self.cmds.len() > before {
            self.text.extend_from_slice(clean.as_bytes());
        }
    }
}
