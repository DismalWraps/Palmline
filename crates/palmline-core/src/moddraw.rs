// SPDX-License-Identifier: GPL-3.0-or-later
//! The shapes mods draw over the game (mod ABI 1.2, `draw`), once the mod
//! host checked them: what the host hands the overlay, which paints them.
//!
//! The place is the game's picture inset by [`SAFE_INSET`] at each edge (the
//! safe area). A length is in the safe area's heights ("u"), so a circle
//! stays round on any screen. Every shape stands at an anchor, a point of the
//! safe area in fractions of it (0, 0 its top left, 1, 1 its bottom right),
//! and its points are in u from the anchor, right and down: a mod that draws
//! in a corner anchors there and needs no screen size. An angle is in degrees
//! from straight up, clockwise. Every number here is finite and within the
//! ranges of [`Placed::check`], so a painter need not guard them again.

/// How far the safe area stands in from each edge of the game's picture, as
/// a fraction of the picture's width (left and right) and height (top and
/// bottom).
pub const SAFE_INSET: f32 = 0.04;

/// How far a point may lie from its anchor, in u, either way: past the
/// width of a 32:9 picture, never far beyond.
pub const POINT_MAX: f32 = 4.0;
/// The longest length, in u.
pub const LENGTH_MAX: f32 = 2.0;

/// A colour and its opacity: red, green, blue, alpha (255 solid).
pub type Rgba = [u8; 4];

/// Where a text stands against its point.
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

/// One shape; its points are in u from its anchor ([`Placed`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// A box: its top left, its size (u), its corners' radius (u) and, above
    /// 0, the thickness of an outline in place of a filled box (u).
    Rect { x: f32, y: f32, w: f32, h: f32, radius: f32, outline: f32, rgba: Rgba },
    /// A ring around `(x, y)`: its outer radius and thickness (u; a thickness
    /// of the radius or more is a disc or a pie), from `start` over `sweep`
    /// degrees (360 or more: whole; below 0 the other way), `round` ends.
    Arc { x: f32, y: f32, radius: f32, thick: f32, start: f32, sweep: f32, round: bool, rgba: Rgba },
    /// A line from `(x, y)` to `(x, y) + (dx, dy)` (u), `thick` thick (u).
    Line { x: f32, y: f32, dx: f32, dy: f32, thick: f32, round: bool, rgba: Rgba },
    /// A triangle: its first corner and the other two from it (u).
    Triangle { x: f32, y: f32, b: (f32, f32), c: (f32, f32), rgba: Rgba },
    /// Text at `(x, y)`, a line `size` high (u).
    Text { x: f32, y: f32, size: f32, text: String, align: Align, valign: Valign, bold: bool, rgba: Rgba },
}

/// A shape at its anchor: fractions of the safe area, 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub anchor: (f32, f32),
    pub shape: Shape,
}

impl Shape {
    /// The colour of the shape.
    pub fn rgba(&self) -> Rgba {
        match self {
            Shape::Rect { rgba, .. }
            | Shape::Arc { rgba, .. }
            | Shape::Line { rgba, .. }
            | Shape::Triangle { rgba, .. }
            | Shape::Text { rgba, .. } => *rgba,
        }
    }

    /// Whether every number is finite and within its range: points within
    /// plus or minus [`POINT_MAX`], lengths 0 to [`LENGTH_MAX`] (offsets of
    /// lines and corners within plus or minus it), angles within plus or
    /// minus 3600 degrees, a text 1 to 128 bytes without control characters.
    pub fn check(&self) -> bool {
        let point = |v: f32| v.is_finite() && (-POINT_MAX..=POINT_MAX).contains(&v);
        let length = |v: f32| v.is_finite() && (0.0..=LENGTH_MAX).contains(&v);
        let offset = |v: f32| v.is_finite() && (-LENGTH_MAX..=LENGTH_MAX).contains(&v);
        let angle = |v: f32| v.is_finite() && (-3600.0..=3600.0).contains(&v);
        match self {
            Shape::Rect { x, y, w, h, radius, outline, .. } => {
                point(*x) && point(*y) && length(*w) && length(*h) && length(*radius) && length(*outline)
            }
            Shape::Arc { x, y, radius, thick, start, sweep, .. } => {
                point(*x) && point(*y) && length(*radius) && length(*thick) && angle(*start) && angle(*sweep)
            }
            Shape::Line { x, y, dx, dy, thick, .. } => point(*x) && point(*y) && offset(*dx) && offset(*dy) && length(*thick),
            Shape::Triangle { x, y, b, c, .. } => point(*x) && point(*y) && offset(b.0) && offset(b.1) && offset(c.0) && offset(c.1),
            Shape::Text { x, y, size, text, .. } => {
                point(*x)
                    && point(*y)
                    && length(*size)
                    && (1..=128).contains(&text.len())
                    && !text.chars().any(char::is_control)
            }
        }
    }
}

impl Placed {
    /// Whether the anchor lies in the safe area and the shape passes
    /// [`Shape::check`].
    pub fn check(&self) -> bool {
        let fraction = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        fraction(self.anchor.0) && fraction(self.anchor.1) && self.shape.check()
    }
}

/// The shapes of every mod that draws, in load order: what the overlay paints.
pub type Layer = Vec<Placed>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checks_hold_numbers_to_their_ranges() {
        let rect = |w: f32| Shape::Rect { x: 0.5, y: 0.5, w, h: 0.1, radius: 0.0, outline: 0.0, rgba: [255; 4] };
        assert!(rect(0.2).check());
        assert!(!rect(f32::NAN).check());
        assert!(!rect(-0.1).check());
        assert!(!rect(LENGTH_MAX + 0.1).check());
        let line = |x: f32, dx: f32| Shape::Line { x, y: 0.0, dx, dy: 0.0, thick: 0.01, round: true, rgba: [0; 4] };
        assert!(line(-3.5, -1.0).check());
        assert!(!line(POINT_MAX + 0.1, 0.0).check(), "a point far from its anchor");
        assert!(!line(0.0, f32::INFINITY).check());
        let text = |t: &str| Shape::Text {
            x: 0.0,
            y: 0.0,
            size: 0.05,
            text: t.into(),
            align: Align::Left,
            valign: Valign::Middle,
            bold: false,
            rgba: [1, 2, 3, 4],
        };
        assert!(text("120 km/h").check());
        assert!(!text("").check());
        assert!(!text("a\nb").check());
        assert!(!text(&"x".repeat(129)).check());
        assert_eq!(text("x").rgba(), [1, 2, 3, 4]);
        let arc = Shape::Arc { x: 0.5, y: 0.5, radius: 0.2, thick: 0.02, start: -135.0, sweep: 270.0, round: false, rgba: [0; 4] };
        assert!(arc.check());
        assert!(Placed { anchor: (1.0, 1.0), shape: arc.clone() }.check());
        assert!(!Placed { anchor: (1.1, 0.0), shape: arc.clone() }.check(), "an anchor outside the safe area");
        assert!(!Placed { anchor: (f32::NAN, 0.0), shape: arc }.check());
    }
}
