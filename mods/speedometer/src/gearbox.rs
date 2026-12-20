// SPDX-License-Identifier: GPL-3.0-or-later
//! The gear, estimated, and the engine's range, learned: the game gives the engine's speed
//! (rpm) but neither the gear nor where the engine's red zone begins.
//!
//! - **Redline.** The highest engine speed seen in this vehicle, at least [`REDLINE_LEAST`]; the
//!   dial's top is a little above it. A new vehicle starts from the least again.
//! - **Gear.** In one gear the speed is a fixed part of the engine's speed, so the vehicle's
//!   gears are learned as it drives ([`Gearbox`]): a part that holds steady for [`STEADY_FOR`]
//!   (within [`STEADY_STEP`]) while every wheel is on the ground is a gear; parts closer than
//!   [`SAME_GEAR`] are the same one, and a gear seen for [`CONFIRM`] in all counts. The gear
//!   shown is one more than the counted gears below the part now: it follows each shift as soon
//!   as the new part holds, a gear met for the first time included (it goes in between). While
//!   the part moves (the clutch open in a shift, a wheel spinning, in the air) the last gear
//!   stays; starting off from standing is first. Before any gear counts, the gear comes from a
//!   model of an even gearbox ([`estimate`]): in the top gear the game's top speed comes at the
//!   redline, the first gear's part is [`SPAN`] times smaller, the gears between spaced evenly
//!   on a log scale; without the engine's speed, from the speed alone. A new gear is shown once
//!   it held for [`HOLD`]. Backwards is `R`, nearly still `N`, the engine off `-`.
//!
//! A vehicle first met while it moves is numbered from the lowest gear seen in it until it
//! starts off once from standing, which learns the gears below.
//!
//! The gear shown is never above the gears a vehicle of its class has at most ([`gears_of`]: 6,
//! 5 on a motorcycle). It is the fallback for a host or a game build where the vehicle's gear
//! cannot be read; where it can (mod ABI 1.4), the dashboard shows the gearbox's own gear
//! ([`Gear::of`]) and no estimate.
//!
//! Both are estimates and the dashboard says so; the speed and the engine's speed are the
//! game's.

/// The least redline, in revolutions a minute, before a higher one is seen.
pub const REDLINE_LEAST: f32 = 6000.0;
/// How many times the first gear's speed-to-engine part is below the top gear's (the model).
pub const SPAN: f32 = 3.4;
/// How long a new gear must hold before it is shown, in seconds.
pub const HOLD: f32 = 0.15;
/// Below this speed (metres a second) the vehicle is still.
const STILL: f32 = 0.6;
/// How far the part (as its logarithm, about 3 %) may move while it holds steady.
pub const STEADY_STEP: f32 = 0.03;
/// How long the part must hold steady to be a gear, in seconds.
pub const STEADY_FOR: f32 = 0.15;
/// Parts closer than this (as logarithms, about 8 %) are one gear.
pub const SAME_GEAR: f32 = 0.08;
/// How long a gear must have been seen in all to count, in seconds.
pub const CONFIRM: f32 = 0.4;
/// The most gears kept; past it the one seen least goes.
const MOST: usize = 12;
/// Below this speed (metres a second) the part is not learned: starting off, the clutch slips.
const LEARN_FROM: f32 = 2.0;
/// A gear's part follows new readings as if it had been seen this long at most (seconds).
const MEMORY: f32 = 10.0;

/// A gear as shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gear {
    Off,
    Neutral,
    Reverse,
    Forward(u8),
}

impl Gear {
    /// The gear the vehicle's gearbox holds (mod ABI 1.4, numbered as a driver counts it: -1
    /// reverse, 0 neither); off while the engine does not run.
    pub fn of(gears: &palmline_sdk::Gears, running: Option<bool>) -> Gear {
        match gears.gear {
            _ if running == Some(false) => Gear::Off,
            g if g < 0 => Gear::Reverse,
            0 => Gear::Neutral,
            g => Gear::Forward(g.min(i32::from(u8::MAX)) as u8),
        }
    }

    pub fn label(self) -> String {
        match self {
            Gear::Off => "-".into(),
            Gear::Neutral => "N".into(),
            Gear::Reverse => "R".into(),
            Gear::Forward(n) => n.to_string(),
        }
    }
}

/// How many forward gears a vehicle of a class is taken to have (the model).
pub fn gears_of(class: Option<i32>) -> u8 {
    match class {
        Some(crate::game::CLASS_MOTORCYCLE) => 5,
        Some(crate::game::CLASS_CYCLE) => 1,
        _ => 6,
    }
}

/// The engine's range in one vehicle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub redline: f32,
}

impl Default for Range {
    fn default() -> Range {
        Range { redline: REDLINE_LEAST }
    }
}

impl Range {
    pub fn saw(&mut self, rpm: f32) {
        if rpm.is_finite() && rpm < 30_000.0 {
            self.redline = self.redline.max(rpm);
        }
    }

    /// The dial's top: the redline and a tenth, up to the next thousand.
    pub fn top(&self) -> f32 {
        ((self.redline * 1.1) / 1000.0).ceil() * 1000.0
    }

    /// Where the red zone begins, as a part of the dial.
    pub fn red_from(&self) -> f32 {
        (self.redline * 0.9 / self.top()).clamp(0.0, 1.0)
    }
}

/// The model's gear, without hold: see the module.
pub fn estimate(speed: f32, forward: Option<f32>, rpm: Option<f32>, running: Option<bool>, top_speed: f32, redline: f32, gears: u8) -> Gear {
    if running == Some(false) {
        return Gear::Off;
    }
    if forward.is_some_and(|f| f < -STILL) {
        return Gear::Reverse;
    }
    if speed < STILL {
        return Gear::Neutral;
    }
    let gears = gears.max(1);
    if gears == 1 {
        return Gear::Forward(1);
    }
    let top_speed = if top_speed.is_finite() && top_speed > 1.0 { top_speed } else { 50.0 };
    let step = (gears - 1) as f32;
    let from_top = match rpm.filter(|r| *r > 100.0) {
        // How many gear steps the part now is below the top gear's.
        Some(rpm) => ((top_speed / redline) / (speed / rpm)).ln() / SPAN.ln() * step,
        // From the speed alone: the gears share the speed evenly on the same log scale.
        None => (top_speed / speed).ln() / SPAN.ln() * step,
    };
    let gear = gears as f32 - from_top.round().max(0.0);
    Gear::Forward(gear.clamp(1.0, gears as f32) as u8)
}

/// What the vehicle reads in one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Input {
    /// Metres a second, 0 or more.
    pub speed: f32,
    /// Along the vehicle's nose (below 0 backwards).
    pub forward: Option<f32>,
    pub rpm: Option<f32>,
    pub running: Option<bool>,
    /// Every wheel on the ground.
    pub grounded: Option<bool>,
    /// For the model: the game's top speed, the redline learned, the gears taken.
    pub top_speed: f32,
    pub redline: f32,
    pub gears: u8,
}

impl Input {
    fn model(&self) -> Gear {
        estimate(self.speed, self.forward, self.rpm, self.running, self.top_speed, self.redline, self.gears)
    }
}

/// One gear learned: its part (as a logarithm) and how long it was seen in all.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Learned {
    ln: f32,
    seen: f32,
}

/// The gears of one vehicle, learned as it drives, and the gear shown: see the module.
#[derive(Debug, Clone, Default)]
pub struct Gearbox {
    /// By their part, lowest (first gear) first.
    learned: Vec<Learned>,
    /// Where the part stood when it last began to hold, and for how long it held since.
    anchor: Option<f32>,
    steady: f32,
    /// The forward gear found last, while moving.
    gear: Option<u8>,
    shown: Shown,
}

impl Gearbox {
    /// The gear to show after a tick `dt` seconds long.
    pub fn take(&mut self, x: &Input, dt: f32) -> Gear {
        let found = match self.find(x, dt.max(0.0)) {
            // Never above the gears a vehicle of its class has at most ([`gears_of`]).
            Gear::Forward(n) => Gear::Forward(n.clamp(1, x.gears.max(1))),
            other => other,
        };
        self.shown.take(found, dt)
    }

    /// How many gears count now.
    pub fn counted(&self) -> usize {
        self.learned.iter().filter(|g| g.seen >= CONFIRM).count()
    }

    fn find(&mut self, x: &Input, dt: f32) -> Gear {
        if x.running == Some(false) || x.forward.is_some_and(|f| f < -STILL) || x.speed < STILL {
            self.anchor = None;
            self.steady = 0.0;
            // Starting off is in first.
            self.gear = (x.running != Some(false) && self.counted() > 0).then_some(1);
            return x.model();
        }
        if x.gears.max(1) == 1 {
            return Gear::Forward(1);
        }
        let Some(rpm) = x.rpm.filter(|r| *r > 100.0) else {
            self.anchor = None;
            self.steady = 0.0;
            return self.gear.map_or_else(|| x.model(), Gear::Forward);
        };
        let ln = (x.speed / rpm).ln();
        match self.anchor {
            Some(a) if (ln - a).abs() <= STEADY_STEP => self.steady += dt,
            _ => {
                self.anchor = Some(ln);
                self.steady = 0.0;
            }
        }
        if self.steady >= STEADY_FOR {
            if x.speed >= LEARN_FROM && x.grounded != Some(false) {
                self.learn(ln, dt);
            }
            if self.counted() > 0 {
                let below = self.learned.iter().filter(|g| g.seen >= CONFIRM && g.ln < ln - SAME_GEAR).count();
                self.gear = Some((below + 1).min(usize::from(u8::MAX)) as u8);
            }
        }
        self.gear.map_or_else(|| x.model(), Gear::Forward)
    }

    fn learn(&mut self, ln: f32, dt: f32) {
        let near = self
            .learned
            .iter_mut()
            .filter(|g| (g.ln - ln).abs() < SAME_GEAR)
            .min_by(|a, b| (a.ln - ln).abs().total_cmp(&(b.ln - ln).abs()));
        match near {
            Some(g) => {
                g.seen += dt;
                g.ln += (ln - g.ln) * (dt / g.seen.min(MEMORY)).min(1.0);
            }
            None => self.learned.push(Learned { ln, seen: dt }),
        }
        self.learned.sort_by(|a, b| a.ln.total_cmp(&b.ln));
        // Two that drifted together are one.
        let mut i = 1;
        while i < self.learned.len() {
            let (a, b) = (self.learned[i - 1], self.learned[i]);
            if b.ln - a.ln < SAME_GEAR {
                let seen = a.seen + b.seen;
                self.learned[i - 1] = Learned { ln: (a.ln * a.seen + b.ln * b.seen) / seen, seen };
                self.learned.remove(i);
            } else {
                i += 1;
            }
        }
        if self.learned.len() > MOST
            && let Some(least) = (0..self.learned.len()).min_by(|&a, &b| self.learned[a].seen.total_cmp(&self.learned[b].seen))
        {
            self.learned.remove(least);
        }
    }
}

/// The gear shown, with its hold.
#[derive(Debug, Clone, Copy)]
pub struct Shown {
    pub gear: Gear,
    next: Gear,
    held: f32,
}

impl Default for Shown {
    fn default() -> Shown {
        Shown { gear: Gear::Neutral, next: Gear::Neutral, held: 0.0 }
    }
}

impl Shown {
    /// Takes the gear found in a tick `dt` seconds long; the gear shown changes once a new one
    /// has held for [`HOLD`] (at once for off, reverse and neutral).
    pub fn take(&mut self, found: Gear, dt: f32) -> Gear {
        if found == self.gear {
            self.held = 0.0;
            self.next = found;
        } else if !matches!(found, Gear::Forward(_)) || !matches!(self.gear, Gear::Forward(_)) {
            // Into or out of off, reverse and neutral: at once.
            self.gear = found;
            self.next = found;
            self.held = 0.0;
        } else if found == self.next {
            self.held += dt.max(0.0);
            if self.held >= HOLD {
                self.gear = found;
                self.held = 0.0;
            }
        } else {
            self.next = found;
            self.held = dt.max(0.0);
        }
        self.gear
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: f32 = 50.0;
    const DT: f32 = 1.0 / 30.0;

    /// Speed and engine speed of gear `n` of 6 at engine speed `rpm`, by the model's own rule.
    fn in_gear(n: u8, rpm: f32) -> f32 {
        let part_top = TOP / REDLINE_LEAST;
        let part = part_top / SPAN.powf((6 - n) as f32 / 5.0);
        part * rpm
    }

    #[test]
    fn each_gear_is_found_from_its_speed_and_engine_speed() {
        for n in 1..=6u8 {
            for rpm in [2500.0, 4000.0, 5800.0] {
                let speed = in_gear(n, rpm);
                if speed < 1.0 {
                    continue;
                }
                let g = estimate(speed, Some(speed), Some(rpm), Some(true), TOP, REDLINE_LEAST, 6);
                assert_eq!(g, Gear::Forward(n), "gear {n} at {rpm} rpm, {speed} m/s");
            }
        }
    }

    #[test]
    fn backwards_still_and_off_are_not_forward_gears() {
        assert_eq!(estimate(3.0, Some(-3.0), Some(2000.0), Some(true), TOP, 6000.0, 6), Gear::Reverse);
        assert_eq!(estimate(0.2, Some(0.2), Some(900.0), Some(true), TOP, 6000.0, 6), Gear::Neutral);
        assert_eq!(estimate(10.0, Some(10.0), Some(3000.0), Some(false), TOP, 6000.0, 6), Gear::Off);
        assert_eq!(estimate(10.0, None, None, None, TOP, 6000.0, 1), Gear::Forward(1), "a bicycle");
        // Without the engine's speed, from the speed alone: slow is low, fast is high.
        assert_eq!(estimate(3.0, None, None, None, TOP, 6000.0, 6), Gear::Forward(1));
        assert_eq!(estimate(49.0, None, None, None, TOP, 6000.0, 6), Gear::Forward(6));
        assert_eq!(Gear::Forward(3).label(), "3");
        assert_eq!(Gear::Reverse.label(), "R");
    }

    #[test]
    fn a_new_gear_shows_after_it_held() {
        let mut shown = Shown::default();
        assert_eq!(shown.take(Gear::Forward(1), 0.03), Gear::Forward(1), "from neutral at once");
        assert_eq!(shown.take(Gear::Forward(2), 0.05), Gear::Forward(1));
        assert_eq!(shown.take(Gear::Forward(1), 0.05), Gear::Forward(1), "a flicker back resets it");
        assert_eq!(shown.take(Gear::Forward(2), 0.05), Gear::Forward(1));
        assert_eq!(shown.take(Gear::Forward(2), 0.05), Gear::Forward(1));
        assert_eq!(shown.take(Gear::Forward(2), 0.05), Gear::Forward(2), "held long enough");
        assert_eq!(shown.take(Gear::Reverse, 0.03), Gear::Reverse, "reverse at once");
    }

    #[test]
    fn the_redline_is_learned_and_the_dial_sits_above_it() {
        let mut range = Range::default();
        assert_eq!(range.top(), 7000.0);
        range.saw(5000.0);
        assert_eq!(range.redline, REDLINE_LEAST, "never below the least");
        range.saw(8200.0);
        assert_eq!(range.redline, 8200.0);
        assert_eq!(range.top(), 10_000.0);
        assert!((range.red_from() - 0.738).abs() < 0.01);
        range.saw(f32::NAN);
        range.saw(1.0e9);
        assert_eq!(range.redline, 8200.0, "nonsense is not learned");
    }

    /// A car of six gears whose parts the model does not know (a wide first, close top gears),
    /// driven as the game drives it.
    struct Car {
        parts: [f32; 6],
        box_: Gearbox,
        /// Each tick's gear shown, with the true gear (0 between gears) and the time.
        log: Vec<(f32, u8, Gear)>,
        t: f32,
        grounded: bool,
    }

    impl Car {
        fn new() -> Car {
            Car { parts: [0.0021, 0.0035, 0.0049, 0.0062, 0.0075, 0.0088], box_: Gearbox::default(), log: Vec::new(), t: 0.0, grounded: true }
        }

        fn tick(&mut self, speed: f32, rpm: f32, gear: u8) {
            let x = Input {
                speed,
                forward: Some(speed),
                rpm: Some(rpm),
                running: Some(true),
                grounded: Some(self.grounded),
                top_speed: 80.0,
                redline: 7000.0,
                gears: 6,
            };
            let shown = self.box_.take(&x, DT);
            self.t += DT;
            self.log.push((self.t, gear, shown));
        }

        /// Standing, then up through the gears (the engine from 3000 to 6500 in each, a shift
        /// of a fifth of a second between them with the clutch open), then down again.
        fn run(&mut self) {
            for _ in 0..15 {
                self.tick(0.0, 900.0, 0);
            }
            // Starting off: the clutch slips below 2 m/s.
            for k in 0..10 {
                let speed = 0.2 * k as f32;
                self.tick(speed, 2500.0 + 50.0 * k as f32, 0);
            }
            let mut speed = 0.0;
            for n in 1..=6u8 {
                let p = self.parts[n as usize - 1];
                for k in 0..=45 {
                    let rpm = 3000.0 + 3500.0 * k as f32 / 45.0;
                    speed = p * rpm;
                    self.tick(speed, rpm, n);
                }
                if n < 6 {
                    let next = speed / self.parts[n as usize];
                    for k in 0..6 {
                        self.tick(speed, 6500.0 + (next - 6500.0) * k as f32 / 5.0 + 300.0 * (k % 2) as f32, 0);
                    }
                }
            }
            for n in (1..=6u8).rev() {
                let p = self.parts[n as usize - 1];
                for k in 0..=30 {
                    let rpm = 6000.0 - 3000.0 * k as f32 / 30.0;
                    self.tick(p * rpm, rpm, n);
                }
                if n > 1 {
                    for k in 0..6 {
                        self.tick(p * 3000.0, 4500.0 + 400.0 * (k % 2) as f32, 0);
                    }
                }
            }
        }

        /// The gear shown at the end of each gear's stretch, by its true gear, in order.
        fn ends(&self) -> Vec<(u8, Gear)> {
            self.log.windows(2).filter(|w| w[0].1 != 0 && w[1].1 != w[0].1).map(|w| (w[0].1, w[0].2)).collect()
        }
    }

    /// From standing, each gear is shown within its stretch, the first time too, and after the
    /// first run every gear is shown soon after its shift.
    #[test]
    fn the_gears_are_learned_while_driving() {
        let mut car = Car::new();
        car.run();
        for (want, shown) in car.ends() {
            assert_eq!(shown, Gear::Forward(want), "the first run: {:?}", car.ends());
        }
        assert_eq!(car.box_.counted(), 6);
        car.log.clear();
        car.run();
        let ends = car.ends();
        // Up through six, down to the second (the last stretch, in first, has no end).
        assert_eq!(ends.len(), 10);
        for (want, shown) in ends {
            assert_eq!(shown, Gear::Forward(want));
        }
        // Each stretch shows its gear within half a second of its start.
        let mut start = None;
        let mut late = Vec::new();
        for w in car.log.windows(2) {
            if w[1].1 != w[0].1 {
                start = (w[1].1 != 0).then_some(w[1].0);
            }
            if let Some(s) = start
                && w[1].1 != 0
                && w[1].0 - s > 0.5
                && w[1].2 != Gear::Forward(w[1].1)
            {
                late.push((w[1].0, w[1].1, w[1].2));
            }
        }
        assert!(late.is_empty(), "{late:?}");
        // Standing: neutral, and in first again once it moves.
        car.tick(0.0, 900.0, 0);
        assert_eq!(car.log.last().unwrap().2, Gear::Neutral);
        car.tick(1.0, 2600.0, 1);
        assert_eq!(car.log.last().unwrap().2, Gear::Forward(1));
    }

    /// In the air the engine turns freely: what it reads then is no gear.
    #[test]
    fn nothing_is_learned_in_the_air() {
        let mut car = Car::new();
        car.grounded = false;
        for _ in 0..60 {
            car.tick(20.0, 7000.0, 0);
        }
        assert_eq!(car.box_.counted(), 0);
        car.grounded = true;
        for _ in 0..30 {
            car.tick(20.0, 20.0 / 0.0062, 4);
        }
        assert_eq!(car.box_.counted(), 1, "on the ground again it learns");
    }

    /// A steady part only counts as a gear once it was seen long enough; a single moment of it
    /// (a wheel spinning) does not.
    #[test]
    fn a_moment_is_no_gear() {
        let mut car = Car::new();
        for _ in 0..8 {
            car.tick(10.0, 10.0 / 0.003, 0);
        }
        assert_eq!(car.box_.counted(), 0);
    }

    /// A car of more steady parts than its class has gears never shows more than six.
    #[test]
    fn never_above_the_class_gears() {
        let mut car = Car::new();
        car.parts = [0.0012, 0.0018, 0.0026, 0.0036, 0.0050, 0.0070];
        let mut shown = Vec::new();
        for _ in 0..2 {
            car.run();
            car.parts = [0.0014, 0.0021, 0.0030, 0.0042, 0.0060, 0.0080];
        }
        for (_, _, g) in &car.log {
            if let Gear::Forward(n) = g {
                shown.push(*n);
            }
        }
        assert!(car.box_.counted() > 6, "more parts learned than gears: {}", car.box_.counted());
        assert!(shown.iter().all(|&n| (1..=6).contains(&n)), "{shown:?}");
    }
}
