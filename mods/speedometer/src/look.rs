// SPDX-License-Identifier: GPL-3.0-or-later
//! The three looks, drawn into a [`DrawList`] from a [`Readout`].
//!
//! Lengths are in the safe area's heights (u) at size 1; the settings' size scales them all,
//! the text size the texts, the opacity every colour. The dashboard is a box anchored at the
//! corner the settings pick, standing inside it, moved by the offsets.

use palmline_sdk::draw::{Align, Valign};
use palmline_sdk::{Color, DrawList, TextStyle};

use crate::game::Tyre;
use crate::gearbox::Gear;
use crate::settings::{Palette, Settings, Style};

/// What the wheels are, for the tyres' picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wheels {
    /// No tyres to show (a boat, an aircraft, a train; or none read).
    None,
    /// Front (wheel 0) and rear (wheel 4).
    Bike,
    /// Four corners; `middle` also the middle pair (wheels 2 and 3) once one of them was seen
    /// damaged, the only sign the game gives that a vehicle has them.
    Car { middle: bool },
}

/// What the dashboard shows, worked out.
#[derive(Debug, Clone, PartialEq)]
pub struct Readout {
    /// In the units shown.
    pub speed: f32,
    pub dial_top: f32,
    /// The engine's speed (the game's), its dial's top and where the red zone starts on it (a
    /// part of the dial); `None` for a vehicle without one.
    pub rpm: Option<f32>,
    pub rpm_top: f32,
    pub red_from: f32,
    /// The gearbox's, or estimated (`gearbox`).
    pub gear: Gear,
    /// The gear is the estimate: marked `EST`.
    pub gear_estimated: bool,
    /// Fuel left, 0 to 1 (the game's).
    pub fuel: Option<f32>,
    /// Health, a part of whole (1 sound, 0 failed; `game::health`): engine, body, fuel tank.
    pub engine: Option<f32>,
    pub body: Option<f32>,
    pub tank: Option<f32>,
    pub wheels: Wheels,
    /// By the game's wheel numbers; a wheel the vehicle lacks reads as fine.
    pub tyres: [Tyre; 6],
    /// The blink of the warnings: on half of each half second.
    pub blink: bool,
}

/// The engine is close to failing below this health (it smokes); failed at 0.
pub const ENGINE_WARN: f32 = 0.4;
const BODY_WARN: f32 = 0.3;
const TANK_WARN: f32 = 0.5;
/// At or below this a health is critical.
const CRITICAL: f32 = 0.1;
const FUEL_LOW: f32 = 0.15;
const FUEL_EMPTY: f32 = 0.05;

/// How a health reads: fine, worn, close to failing or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Health {
    Fine,
    Warn,
    Critical,
}

fn health(value: f32, warn: f32) -> Health {
    if value <= CRITICAL {
        Health::Critical
    } else if value < warn {
        Health::Warn
    } else {
        Health::Fine
    }
}

impl Readout {
    pub fn engine_health(&self) -> Option<Health> {
        self.engine.map(|e| health(e, ENGINE_WARN))
    }
}

/// Draws the dashboard as the settings say. The list is not cleared first.
pub fn draw(list: &mut DrawList, r: &Readout, s: &Settings) {
    let (w, h) = size(r, s);
    let (ax, ay) = s.position.anchor();
    list.anchor(ax, ay);
    let k = s.size;
    let origin = (-ax * w * k + s.offset.0, -ay * h * k + s.offset.1);
    let mut pen = Pen { list, o: origin, k, alpha: s.opacity, text: s.text_size, p: s.palette };
    match s.style {
        Style::Analogue => analogue(&mut pen, r, s, w, h),
        Style::Digital => digital(&mut pen, r, s, w, h),
        Style::Bar => bar(&mut pen, r, s, w),
    }
}

const PAD: f32 = 0.012;
const DIAL_R: f32 = 0.10;
const SIDE_W: f32 = 0.068;
const DIGITAL_W: f32 = 0.21;
const DIGITAL_H: f32 = 0.105;
const BAR_W: f32 = 0.31;
const BAR_H: f32 = 0.052;
const BAR_TYRES_W: f32 = 0.034;

fn has_side(r: &Readout, s: &Settings) -> bool {
    side_height(r, s) > 0.0
}

/// The box's size at size 1.
fn size(r: &Readout, s: &Settings) -> (f32, f32) {
    let side = if has_side(r, s) { SIDE_W + PAD * 0.6 } else { 0.0 };
    match s.style {
        Style::Analogue => (2.0 * (DIAL_R + PAD) + side, 2.0 * (DIAL_R + PAD)),
        Style::Digital => (DIGITAL_W + side, DIGITAL_H),
        Style::Bar => (BAR_W + if s.show_tyres && r.wheels != Wheels::None { BAR_TYRES_W } else { 0.0 }, BAR_H),
    }
}

/// A pen in the box's own lengths: scaled, moved to the box, every colour faded by the opacity.
struct Pen<'a> {
    list: &'a mut DrawList,
    o: (f32, f32),
    k: f32,
    alpha: f32,
    text: f32,
    p: Palette,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (self.o.0 + x * self.k, self.o.1 + y * self.k)
    }

    fn c(&self, c: Color) -> Color {
        c.fade(self.alpha)
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        let ((px, py), k, c) = (self.at(x, y), self.k, self.c(c));
        self.list.round_rect(px, py, w * k, h * k, radius * k, c);
    }

    #[allow(clippy::too_many_arguments)]
    fn outline(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, thick: f32, c: Color) {
        let ((px, py), k, c) = (self.at(x, y), self.k, self.c(c));
        self.list.outline(px, py, w * k, h * k, radius * k, thick * k, c);
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(&mut self, cx: f32, cy: f32, radius: f32, thick: f32, start: f32, sweep: f32, round: bool, c: Color) {
        let ((px, py), k, c) = (self.at(cx, cy), self.k, self.c(c));
        self.list.arc(px, py, radius * k, thick * k, start, sweep, round, c);
    }

    fn disc(&mut self, cx: f32, cy: f32, radius: f32, c: Color) {
        let ((px, py), k, c) = (self.at(cx, cy), self.k, self.c(c));
        self.list.disc(px, py, radius * k, c);
    }

    #[allow(clippy::too_many_arguments)]
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, round: bool, c: Color) {
        let ((ax, ay), (bx, by), k, c) = (self.at(x0, y0), self.at(x1, y1), self.k, self.c(c));
        self.list.line(ax, ay, bx, by, thick * k, round, c);
    }

    fn triangle(&mut self, a: (f32, f32), b: (f32, f32), t: (f32, f32), c: Color) {
        let (a, b, t, c) = (self.at(a.0, a.1), self.at(b.0, b.1), self.at(t.0, t.1), self.c(c));
        self.list.triangle(a, b, t, c);
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, x: f32, y: f32, size: f32, text: &str, align: Align, valign: Valign, bold: bool, c: Color) {
        let ((px, py), size, c) = (self.at(x, y), size * self.k * self.text, self.c(c));
        let mut style = TextStyle::default().align(align).valign(valign);
        if bold {
            style = style.bold();
        }
        self.list.text(px, py, size, text, style, c);
    }
}

/// A point at `r` from `(cx, cy)` at `degrees` (from straight up, clockwise).
fn polar((cx, cy): (f32, f32), r: f32, degrees: f32) -> (f32, f32) {
    let a = degrees.to_radians();
    (cx + r * a.sin(), cy - r * a.cos())
}

/// The dial's sweep: from 135 degrees left of straight up to as far right.
const DIAL_START: f32 = -135.0;
const DIAL_SWEEP: f32 = 270.0;

fn part(value: f32, top: f32) -> f32 {
    if top > 0.0 { (value / top).clamp(0.0, 1.0) } else { 0.0 }
}

/// The step between the dial's numbered marks: at most twelve of them.
fn tick_step(top: f32) -> f32 {
    [10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 80.0, 100.0].into_iter().find(|step| top / step <= 12.0).unwrap_or(100.0)
}

fn analogue(pen: &mut Pen<'_>, r: &Readout, s: &Settings, w: f32, h: f32) {
    let p = pen.p;
    let c = (w - DIAL_R - PAD, h / 2.0);
    pen.disc(c.0, c.1, DIAL_R + PAD, p.background);
    // The speed's scale, its marks and their numbers.
    let frac = part(r.speed, r.dial_top);
    pen.arc(c.0, c.1, DIAL_R, 0.005, DIAL_START, DIAL_SWEEP, false, p.text.fade(0.22));
    if frac > 0.0 {
        pen.arc(c.0, c.1, DIAL_R, 0.005, DIAL_START, DIAL_SWEEP * frac, false, p.accent);
    }
    let step = tick_step(r.dial_top);
    let marks = (r.dial_top / step).round().max(1.0) as u32;
    let every = if marks > 8 { 2 } else { 1 };
    for m in 0..=marks {
        let a = DIAL_START + DIAL_SWEEP * m as f32 / marks as f32;
        let (x0, y0) = polar(c, DIAL_R - 0.015, a);
        let (x1, y1) = polar(c, DIAL_R - 0.007, a);
        pen.line(x0, y0, x1, y1, 0.0024, false, p.text.fade(0.85));
        if m < marks {
            let half = a + DIAL_SWEEP / marks as f32 / 2.0;
            let (x0, y0) = polar(c, DIAL_R - 0.011, half);
            let (x1, y1) = polar(c, DIAL_R - 0.007, half);
            pen.line(x0, y0, x1, y1, 0.0016, false, p.text.fade(0.4));
        }
        if m % every == 0 {
            let (x, y) = polar(c, DIAL_R - 0.027, a);
            let label = format!("{}", (m as f32 * step) as u32);
            pen.text(x, y, 0.0125, &label, Align::Center, Valign::Middle, false, p.text.fade(0.75));
        }
    }
    // The engine's ring, with its red zone.
    if s.show_rpm
        && let Some(rpm) = r.rpm
    {
        let ring = DIAL_R - 0.042;
        let rp = part(rpm, r.rpm_top);
        let red = rp >= r.red_from;
        pen.arc(c.0, c.1, ring, 0.007, DIAL_START, DIAL_SWEEP, false, p.text.fade(0.14));
        let red_at = DIAL_START + DIAL_SWEEP * r.red_from;
        pen.arc(c.0, c.1, ring, 0.007, red_at, DIAL_SWEEP * (1.0 - r.red_from), false, p.redzone.fade(if red { 1.0 } else { 0.55 }));
        if rp > 0.0 {
            pen.arc(c.0, c.1, ring, 0.007, DIAL_START, DIAL_SWEEP * rp, false, if red { p.redzone } else { p.text.fade(0.9) });
        }
    }
    // The needle.
    let a = DIAL_START + DIAL_SWEEP * frac;
    let (x0, y0) = polar(c, 0.03, a);
    let (x1, y1) = polar(c, DIAL_R - 0.003, a);
    pen.line(x0, y0, x1, y1, 0.0042, true, p.needle);
    // The middle: the gear, then the speed in figures.
    if s.show_gear {
        gear(pen, r, (c.0, c.1 - 0.012), 0.044, 0.026);
    }
    let speed_at = if s.show_gear { c.1 + 0.058 } else { c.1 };
    pen.text(c.0, speed_at, 0.034, &figure(r.speed), Align::Center, Valign::Middle, true, p.text);
    pen.text(c.0, speed_at + 0.026, 0.012, s.units.label(), Align::Center, Valign::Middle, false, p.text.fade(0.6));
    if has_side(r, s) {
        let sh = side_height(r, s);
        side(pen, r, s, 0.0, (h - sh) / 2.0);
    }
}

/// The gear at `(x, y)`, `size` high, and under it at `below` that it is estimated if it is.
fn gear(pen: &mut Pen<'_>, r: &Readout, (x, y): (f32, f32), size: f32, below: f32) {
    let p = pen.p;
    pen.text(x, y, size, &r.gear.label(), Align::Center, Valign::Middle, true, p.text);
    if r.gear_estimated && matches!(r.gear, Gear::Forward(_)) {
        pen.text(x, y + below, size * 0.22, "EST", Align::Center, Valign::Middle, false, p.text.fade(0.45));
    }
}

fn figure(speed: f32) -> String {
    format!("{}", speed.max(0.0).round() as u32)
}

fn digital(pen: &mut Pen<'_>, r: &Readout, s: &Settings, w: f32, h: f32) {
    let p = pen.p;
    let mx = w - DIGITAL_W;
    pen.rect(mx, 0.0, DIGITAL_W, h, 0.014, p.background);
    // The engine's speed as a row of lights, the last ones red.
    if s.show_rpm
        && let Some(rpm) = r.rpm
    {
        const LIGHTS: usize = 16;
        let (x0, span, gap) = (mx + 0.012, DIGITAL_W - 0.024, 0.002);
        let lw = (span - gap * (LIGHTS - 1) as f32) / LIGHTS as f32;
        let lit = (part(rpm, r.rpm_top) * LIGHTS as f32).round() as usize;
        let red = ((r.red_from * LIGHTS as f32).floor() as usize).min(LIGHTS);
        for i in 0..LIGHTS {
            let colour = match (i < lit, i >= red) {
                (true, false) => p.accent,
                (true, true) => p.redzone,
                (false, false) => p.text.fade(0.12),
                (false, true) => p.redzone.fade(0.28),
            };
            pen.rect(x0 + i as f32 * (lw + gap), 0.011, lw, 0.009, 0.002, colour);
        }
    }
    let right = mx + DIGITAL_W * 0.6;
    pen.text(right, 0.06, 0.058, &figure(r.speed), Align::Right, Valign::Middle, true, p.text);
    pen.text(right, 0.093, 0.012, s.units.label(), Align::Right, Valign::Middle, false, p.text.fade(0.6));
    if s.show_gear {
        let (gx, gy) = (mx + DIGITAL_W - 0.042, 0.058);
        pen.outline(gx - 0.023, gy - 0.026, 0.046, 0.052, 0.009, 0.0025, p.text.fade(0.4));
        gear(pen, r, (gx, gy), 0.036, 0.035);
    }
    if has_side(r, s) {
        let sh = side_height(r, s);
        side(pen, r, s, 0.0, (h - sh) / 2.0);
    }
}

fn bar(pen: &mut Pen<'_>, r: &Readout, s: &Settings, w: f32) {
    let p = pen.p;
    let h = BAR_H;
    pen.rect(0.0, 0.0, w, h, 0.012, p.background);
    pen.text(0.084, h / 2.0, 0.036, &figure(r.speed), Align::Right, Valign::Middle, true, p.text);
    pen.text(0.088, h / 2.0 + 0.009, 0.0105, s.units.label(), Align::Left, Valign::Middle, false, p.text.fade(0.6));
    if s.show_gear {
        gear(pen, r, (0.134, h / 2.0 - 0.003), 0.03, 0.019);
    }
    let (x0, x1) = (0.158, BAR_W - 0.012);
    if s.show_rpm
        && let Some(rpm) = r.rpm
    {
        let rp = part(rpm, r.rpm_top);
        let span = x1 - x0;
        let red_x = x0 + span * r.red_from;
        pen.rect(x0, 0.012, span, 0.008, 0.004, p.text.fade(0.14));
        pen.rect(red_x, 0.012, x1 - red_x, 0.008, 0.004, p.redzone.fade(0.45));
        if rp > 0.0 {
            pen.rect(x0, 0.012, span * rp, 0.008, 0.004, if rp >= r.red_from { p.redzone } else { p.accent });
        }
    }
    let low = 0.036;
    if s.show_fuel
        && let Some(fuel) = r.fuel
    {
        let fw = 0.07;
        pen.rect(x0, low - 0.0025, fw, 0.005, 0.0025, p.text.fade(0.16));
        if fuel > 0.0 {
            pen.rect(x0, low - 0.0025, fw * fuel, 0.005, 0.0025, fuel_colour(r, &p, fuel));
        }
        pen.text(x0, low + 0.009, 0.0075, "FUEL", Align::Left, Valign::Middle, true, p.text.fade(0.5));
    }
    if s.show_condition {
        let names = ["ENG", "BODY", "TANK"];
        let values = [(r.engine, ENGINE_WARN), (r.body, BODY_WARN), (r.tank, TANK_WARN)];
        for (i, ((value, warn), name)) in values.iter().zip(names).enumerate() {
            let Some(v) = value else { continue };
            let x = x0 + 0.086 + i as f32 * 0.023;
            let state = health(*v, *warn);
            let colour = health_colour(&p, state, r.blink);
            if i == 0 && state != Health::Fine {
                warning_mark(pen, (x, low), 0.011, colour);
            } else {
                pen.disc(x, low, 0.0042, colour);
            }
            pen.text(x, low + 0.009, 0.0072, name, Align::Center, Valign::Middle, true, p.text.fade(0.5));
        }
    }
    if s.show_tyres && r.wheels != Wheels::None {
        tyres(pen, r, (BAR_W + BAR_TYRES_W / 2.0 - 0.006, h / 2.0), 0.04);
    }
}

fn fuel_colour(r: &Readout, p: &Palette, fuel: f32) -> Color {
    if fuel < FUEL_EMPTY {
        if r.blink { p.redzone } else { p.redzone.fade(0.35) }
    } else if fuel < FUEL_LOW {
        p.warning
    } else {
        p.accent
    }
}

fn health_colour(p: &Palette, state: Health, blink: bool) -> Color {
    match state {
        Health::Fine => p.text.fade(0.8),
        Health::Warn => p.warning,
        Health::Critical if blink => p.redzone,
        Health::Critical => p.redzone.fade(0.35),
    }
}

/// A warning triangle with its mark, `size` high, its middle at `(x, y)`.
fn warning_mark(pen: &mut Pen<'_>, (x, y): (f32, f32), size: f32, colour: Color) {
    let half = size * 0.58;
    pen.triangle((x, y - size / 2.0), (x + half, y + size / 2.0), (x - half, y + size / 2.0), colour);
    pen.line(x, y - size * 0.18, x, y + size * 0.16, size * 0.13, false, pen.p.background.with_alpha(255));
    pen.disc(x, y + size * 0.32, size * 0.075, pen.p.background.with_alpha(255));
}

/// The side panel's height at size 1 (0: nothing to show in it).
fn side_height(r: &Readout, s: &Settings) -> f32 {
    if s.style == Style::Bar {
        return 0.0;
    }
    let mut h = 0.0;
    let mut items = 0;
    if s.show_fuel && r.fuel.is_some() {
        h += FUEL_H;
        items += 1;
    }
    if s.show_condition && (r.engine.is_some() || r.body.is_some() || r.tank.is_some()) {
        h += CONDITION_H;
        items += 1;
    }
    if s.show_tyres && r.wheels != Wheels::None {
        h += TYRES_H;
        items += 1;
    }
    if items == 0 { 0.0 } else { h + 0.016 + 0.006 * (items - 1) as f32 }
}

const FUEL_H: f32 = 0.028;
const CONDITION_ROW: f32 = 0.0135;
const CONDITION_H: f32 = 3.0 * CONDITION_ROW;
const TYRES_H: f32 = 0.056;

/// The side panel at `(x, y)`, its ground and what it shows.
fn side(pen: &mut Pen<'_>, r: &Readout, s: &Settings, x: f32, y: f32) {
    let sh = side_height(r, s);
    let p = pen.p;
    pen.rect(x, y, SIDE_W, sh, 0.012, p.background);
    side_items(pen, r, s, x, y);
}

fn side_items(pen: &mut Pen<'_>, r: &Readout, s: &Settings, x: f32, y: f32) {
    let p = pen.p;
    let (left, right) = (x + 0.008, x + SIDE_W - 0.008);
    let mut y = y + 0.008;
    if s.show_fuel
        && let Some(fuel) = r.fuel
    {
        pen.text(left, y + 0.006, 0.0105, "FUEL", Align::Left, Valign::Middle, true, p.text.fade(0.6));
        let percent = format!("{}%", (fuel * 100.0).round() as u32);
        pen.text(right, y + 0.006, 0.0105, &percent, Align::Right, Valign::Middle, false, p.text.fade(0.85));
        pen.rect(left, y + 0.017, right - left, 0.005, 0.0025, p.text.fade(0.16));
        if fuel > 0.0 {
            pen.rect(left, y + 0.017, (right - left) * fuel, 0.005, 0.0025, fuel_colour(r, &p, fuel));
        }
        y += FUEL_H + 0.006;
    }
    if s.show_condition && (r.engine.is_some() || r.body.is_some() || r.tank.is_some()) {
        let rows = [("ENG", r.engine, ENGINE_WARN), ("BODY", r.body, BODY_WARN), ("TANK", r.tank, TANK_WARN)];
        for (i, (name, value, warn)) in rows.into_iter().enumerate() {
            let mid = y + CONDITION_ROW * (i as f32 + 0.5);
            let Some(v) = value else { continue };
            let state = health(v, warn);
            let colour = health_colour(&p, state, r.blink);
            pen.text(left, mid, 0.0092, name, Align::Left, Valign::Middle, true, if state == Health::Fine { p.text.fade(0.6) } else { colour });
            let (b0, b1) = (left + 0.025, right - 0.012);
            pen.rect(b0, mid - 0.002, b1 - b0, 0.004, 0.002, p.text.fade(0.16));
            let fill = v.clamp(0.0, 1.0);
            if fill > 0.0 {
                pen.rect(b0, mid - 0.002, (b1 - b0) * fill, 0.004, 0.002, colour);
            }
            if i == 0 && state != Health::Fine {
                warning_mark(pen, (right - 0.004, mid), 0.0105, colour);
            }
        }
        y += CONDITION_H + 0.006;
    }
    if s.show_tyres && r.wheels != Wheels::None {
        tyres(pen, r, (x + SIDE_W / 2.0, y + TYRES_H / 2.0), TYRES_H - 0.006);
    }
}

/// The tyres seen from above, `h` high, its middle at `(cx, cy)`: each wheel in the colour of
/// its tyre's state.
fn tyres(pen: &mut Pen<'_>, r: &Readout, (cx, cy): (f32, f32), h: f32) {
    let p = pen.p;
    let colour = |t: Tyre| match t {
        Tyre::Fine => p.tyre_ok,
        Tyre::Damaged => p.tyre_damaged,
        Tyre::Flat | Tyre::Gone => p.tyre_flat,
    };
    let (ww, wh) = (0.13 * h, 0.22 * h);
    match r.wheels {
        Wheels::None => {}
        Wheels::Bike => {
            pen.line(cx, cy - 0.28 * h, cx, cy + 0.28 * h, 0.05 * h, true, p.text.fade(0.5));
            let bw = 0.12 * h;
            for (wheel, y) in [(0, cy - 0.34 * h), (4, cy + 0.34 * h)] {
                pen.rect(cx - bw / 2.0, y - 0.15 * h, bw, 0.3 * h, bw / 2.0, colour(r.tyres[wheel]));
            }
        }
        Wheels::Car { middle } => {
            let (bw, bh) = (0.34 * h, 0.8 * h);
            pen.outline(cx - bw / 2.0, cy - bh / 2.0, bw, bh, 0.1 * h, 0.045 * h, p.text.fade(0.55));
            let xl = cx - bw / 2.0 - 0.03 * h - ww;
            let xr = cx + bw / 2.0 + 0.03 * h;
            let (front, rear) = (cy - bh / 2.0 + 0.04 * h, cy + bh / 2.0 - 0.04 * h - wh);
            let mut wheels = vec![(0, xl, front), (1, xr, front), (4, xl, rear), (5, xr, rear)];
            if middle {
                wheels.extend([(2, xl, cy - wh / 2.0), (3, xr, cy - wh / 2.0)]);
            }
            for (wheel, x, y) in wheels {
                pen.rect(x, y, ww, wh, 0.03 * h, colour(r.tyres[wheel]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use palmline_sdk::abi;

    pub(crate) fn readout() -> Readout {
        Readout {
            speed: 88.0,
            dial_top: 240.0,
            rpm: Some(4200.0),
            rpm_top: 7000.0,
            red_from: 6000.0 * 0.9 / 7000.0,
            gear: Gear::Forward(3),
            gear_estimated: true,
            fuel: Some(0.62),
            engine: Some(0.25),
            body: Some(0.9),
            tank: Some(1.0),
            wheels: Wheels::Car { middle: true },
            tyres: [Tyre::Fine, Tyre::Damaged, Tyre::Fine, Tyre::Flat, Tyre::Fine, Tyre::Fine],
            blink: true,
        }
    }

    fn texts(list: &DrawList) -> Vec<String> {
        list.commands()
            .iter()
            .filter(|c| c.kind == abi::PLM_DRAW_TEXT)
            .map(|c| String::from_utf8_lossy(&list.text_bytes()[c.text as usize..(c.text + c.text_len) as usize]).into_owned())
            .collect()
    }

    #[test]
    fn every_look_fits_the_hosts_rules_wherever_it_stands() {
        for style in ["analogue", "digital", "bar"] {
            for position in ["bottom right", "bottom left", "bottom middle", "top right", "top left"] {
                for size in ["0.5", "1", "2"] {
                    let s = Settings::read(|k| match k {
                        "style" => Some(style.into()),
                        "position" => Some(position.into()),
                        "size" => Some(size.into()),
                        "offset_x" => Some("-0.5".into()),
                        "text_size" => Some("1.5".into()),
                        _ => None,
                    });
                    let mut list = DrawList::new();
                    draw(&mut list, &readout(), &s);
                    assert_eq!(list.dropped(), 0, "{style} at {position}, size {size}");
                    assert!(list.len() <= abi::PLM_DRAW_MAX_CMDS / 2, "{style}: {} shapes", list.len());
                    for c in list.commands().iter().skip(1) {
                        for v in [c.x, c.y] {
                            assert!(v.abs() < palmline_sdk::draw::POINT_MAX, "{style} at {position}: a point at {v}");
                        }
                    }
                    let t = texts(&list);
                    assert!(t.contains(&"88".to_owned()), "{style}: {t:?}");
                }
            }
        }
    }

    #[test]
    fn the_box_stands_inside_its_corner() {
        let s = Settings::default();
        let mut list = DrawList::new();
        draw(&mut list, &readout(), &s);
        let anchor = list.commands()[0];
        assert_eq!((anchor.kind, anchor.x, anchor.y), (abi::PLM_DRAW_ANCHOR, 1.0, 1.0), "bottom right by default");
        // Every point lies up and left of the corner.
        for c in list.commands().iter().skip(1) {
            assert!(c.x <= 0.001 && c.y <= 0.001, "{c:?}");
        }
    }

    #[test]
    fn parts_switched_off_are_not_drawn() {
        let r = readout();
        let all = Settings::read(|k| (k == "style").then(|| "digital".into()));
        let none = Settings::read(|k| match k {
            "style" => Some("digital".into()),
            "show_rpm" | "show_gear" | "show_fuel" | "show_condition" | "show_tyres" => Some("false".into()),
            _ => None,
        });
        let (mut a, mut b) = (DrawList::new(), DrawList::new());
        draw(&mut a, &r, &all);
        draw(&mut b, &r, &none);
        assert!(texts(&a).contains(&"3".to_owned()) && texts(&a).contains(&"EST".to_owned()), "{:?}", texts(&a));
        assert!(texts(&a).contains(&"62%".to_owned()));
        assert_eq!(texts(&b), ["88", "km/h"]);
        assert!(b.len() < a.len() / 3);
    }

    #[test]
    fn warnings_are_drawn_and_blink() {
        let mut r = readout();
        r.engine = Some(0.05);
        r.fuel = Some(0.02);
        let s = Settings::default();
        let colours = |r: &Readout| {
            let mut list = DrawList::new();
            draw(&mut list, r, &s);
            list.commands().iter().map(|c| c.rgba).collect::<Vec<_>>()
        };
        let on = colours(&r);
        r.blink = false;
        let off = colours(&r);
        assert_ne!(on, off, "a failing engine and an empty tank blink");
        assert_eq!(health(0.25, ENGINE_WARN), Health::Warn);
        assert_eq!(health(0.05, ENGINE_WARN), Health::Critical);
        assert_eq!(health(0.9, ENGINE_WARN), Health::Fine);
    }

    #[test]
    fn the_dials_marks_are_few() {
        assert_eq!(tick_step(240.0), 20.0);
        assert_eq!(tick_step(400.0), 40.0);
        assert_eq!(tick_step(120.0), 10.0);
    }
}
