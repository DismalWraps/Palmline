// SPDX-License-Identifier: GPL-3.0-or-later
//! `speedometer`: a small dashboard while driving, as a modern car's instrument cluster.
//!
//! It shows the speed, the engine's speed with its red zone, the gear, the fuel left, the
//! engine's, body's and fuel tank's condition (with a warning before the engine fails) and each
//! tyre's state, in one of three looks (a round cluster, large figures, a low strip), drawn
//! through the mod ABI's draw list (1.2) by Palmline's overlay. Every part, its place, size,
//! opacity, units and colours are settings (F1 > Mod settings, or the launcher).
//!
//! What it shows is the game's own (`game`), read and never changed. The gear is the
//! vehicle's gearbox's where the host reads it (mod ABI 1.4); elsewhere it is learned from the
//! speed and the engine's speed and marked `EST` (`gearbox`). The engine's dial learns its top
//! per vehicle.
//!
//! It reads the motion and draws every game tick (the overlay shows each list as soon as it is
//! painted, on a thread of its own), the fuel, the condition and the tyres four times a second.
//!
//! On by default, while the player drives (and, if asked, rides along); not while the screen is
//! black or the game moves between characters. Over the game's own menus, F1, F2 and F8 the
//! overlay leaves it out.

pub mod game;
pub mod gearbox;
pub mod look;
pub mod settings;

use std::cell::RefCell;
use std::rc::Rc;

use game::{Handle, Sample, Tyre};
use gearbox::{Gearbox, Input, Range};
use look::{Readout, Wheels};
use palmline_sdk::{DrawList, Error, Game, Host};
use settings::{Settings, Units};

/// How often the settings are read again, in seconds: a change in F1 shows within it.
const SETTINGS_EVERY: f32 = 0.5;
/// How often the fuel, the condition and the tyres are read, in seconds.
const STATE_EVERY: f32 = 0.25;
/// How quickly the figures and the needle follow: the time constant of their easing, in seconds
/// (the same motion at any tick rate).
const SMOOTH: f32 = 0.05;
const DRIVER_SEAT: i32 = -1;
/// The passenger seats asked about when riding along counts.
const PASSENGER_SEATS: i32 = 7;

/// Every setting's key, as `mod.toml` declares them.
pub const SETTING_KEYS: [&str; 15] = [
    "enabled",
    "style",
    "position",
    "offset_x",
    "offset_y",
    "size",
    "opacity",
    "units",
    "show_rpm",
    "show_gear",
    "show_fuel",
    "show_condition",
    "show_tyres",
    "passenger",
    "text_size",
];
/// And the colour settings.
pub const LOOK_KEYS: [&str; 2] = ["theme", "accent"];

/// The vehicle the dashboard is for, and what it learned of it.
struct Vehicle {
    handle: Handle,
    sample: Sample,
    since_state: f32,
    range: Range,
    gearbox: Gearbox,
    /// One of the middle wheels was seen damaged: the vehicle has them.
    middle: bool,
    speed: f32,
    rpm: Option<f32>,
}

impl Vehicle {
    fn new(handle: Handle) -> Vehicle {
        Vehicle {
            handle,
            sample: Sample::default(),
            since_state: f32::MAX,
            range: Range::default(),
            gearbox: Gearbox::default(),
            middle: false,
            speed: 0.0,
            rpm: None,
        }
    }

    /// The readout of this tick, `dt` seconds after the last, `clock` seconds into the session.
    fn readout(&mut self, s: &Settings, dt: f32, clock: f32) -> Readout {
        let x = &self.sample;
        let follow = 1.0 - (-dt.max(0.0) / SMOOTH).exp();
        self.speed += (x.speed - self.speed) * follow;
        if let Some(rpm) = x.rpm {
            self.range.saw(rpm);
            let shown = self.rpm.unwrap_or(rpm);
            self.rpm = Some(shown + (rpm - shown) * follow);
        } else {
            self.rpm = None;
        }
        let top_speed = x.max_speed.unwrap_or(50.0);
        let gears = gearbox::gears_of(x.class);
        let input = Input {
            speed: x.speed,
            forward: x.forward,
            rpm: x.rpm,
            running: x.running,
            grounded: x.grounded,
            top_speed,
            redline: self.range.redline,
            gears,
        };
        let (gear, gear_estimated) = match &x.gears {
            Some(read) => (gearbox::Gear::of(read, x.running), false),
            None => (self.gearbox.take(&input, dt), true),
        };
        if x.tyres[2..4].iter().any(|t| matches!(t, Some(Tyre::Damaged | Tyre::Flat | Tyre::Gone)) || (x.wheels_read && t.is_some())) {
            self.middle = true;
        }
        let wheels = match x.class {
            Some(c) if game::CLASSES_WITHOUT_TYRES.contains(&c) => Wheels::None,
            _ if x.tyres.iter().all(Option::is_none) => Wheels::None,
            Some(game::CLASS_MOTORCYCLE | game::CLASS_CYCLE) => Wheels::Bike,
            _ => Wheels::Car { middle: self.middle },
        };
        let per = s.units.per_mps();
        Readout {
            speed: self.speed * per,
            dial_top: dial_top(top_speed * per, s.units),
            rpm: self.rpm,
            rpm_top: self.range.top(),
            red_from: self.range.red_from(),
            gear,
            gear_estimated,
            fuel: x.fuel,
            engine: x.engine,
            body: x.body,
            tank: x.tank,
            wheels,
            tyres: x.tyres.map(|t| t.unwrap_or(Tyre::Fine)),
            blink: ((clock * 2.0) as u64).is_multiple_of(2),
        }
    }
}

/// The speed dial's top: a little above the vehicle's top speed, on a mark of 20, at least
/// 120 km/h (80 mph), at most 400.
fn dial_top(top: f32, units: Units) -> f32 {
    let least = match units {
        Units::Kmh => 120.0,
        Units::Mph => 80.0,
    };
    ((top * 1.1).max(least) / 20.0).ceil().min(20.0) * 20.0
}

struct State {
    settings: Settings,
    since_settings: f32,
    clock: f32,
    vehicle: Option<Vehicle>,
    /// A list is shown.
    drawing: bool,
    /// The host cannot draw (before ABI 1.2): nothing more is tried.
    cannot_draw: bool,
    said: bool,
    list: DrawList,
}

impl State {
    fn new(host: &Host) -> State {
        State {
            settings: read_settings(host),
            since_settings: 0.0,
            clock: 0.0,
            vehicle: None,
            drawing: false,
            cannot_draw: false,
            said: false,
            list: DrawList::new(),
        }
    }

    /// The vehicle the player drives (or rides in, if that counts), or `None`.
    fn seated(&self, game: &Game<'_>) -> Option<Handle> {
        let ped = game::me(game)?;
        let v = game::vehicle_of(game, ped)?;
        if game::in_seat(game, v, DRIVER_SEAT) == Some(ped) {
            return Some(v);
        }
        (self.settings.passenger && (0..PASSENGER_SEATS).any(|seat| game::in_seat(game, v, seat) == Some(ped))).then_some(v)
    }

    fn tick(&mut self, game: &Game<'_>, dt: f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.5) } else { 0.0 };
        self.clock += dt;
        self.since_settings += dt;
        if self.since_settings >= SETTINGS_EVERY {
            self.since_settings = 0.0;
            self.settings = read_settings(&game.host());
        }
        if self.cannot_draw {
            return;
        }
        // The game's HUD away (its pause menu, a menu of Palmline's, the cinematic camera, a cut
        // scene): the dashboard too, keeping what it learned of the vehicle.
        if game.hud_hidden().is_ok_and(|hud| !hud.shown()) {
            self.clear(game);
            return;
        }
        let seat = if self.settings.enabled && !game::screen_away(game) { self.seated(game) } else { None };
        let Some(handle) = seat else {
            self.vehicle = None;
            self.clear(game);
            return;
        };
        if self.vehicle.as_ref().is_none_or(|v| v.handle != handle) {
            self.vehicle = Some(Vehicle::new(handle));
        }
        let Some(v) = self.vehicle.as_mut() else { return };
        game::read_motion(game, handle, &mut v.sample);
        v.since_state += dt;
        if v.since_state >= STATE_EVERY {
            v.since_state = 0.0;
            let before = v.sample;
            game::read_state(game, handle, &mut v.sample, self.settings.show_tyres);
            game::keep_gone(&before, &mut v.sample);
        }
        let readout = v.readout(&self.settings, dt, self.clock);
        self.list.clear();
        look::draw(&mut self.list, &readout, &self.settings);
        match game.draw(&self.list) {
            Ok(()) => self.drawing = true,
            Err(Error::Unsupported) => {
                self.cannot_draw = true;
                game.warn("speedometer: this Palmline cannot draw for mods (it needs mod ABI 1.2); the dashboard stays off");
            }
            Err(e) if !self.said => {
                self.said = true;
                game.warn(&format!("speedometer: the dashboard was not drawn: {e}"));
            }
            Err(_) => {}
        }
    }

    fn clear(&mut self, game: &Game<'_>) {
        if std::mem::take(&mut self.drawing) {
            let _ = game.draw(&DrawList::new());
        }
    }
}

fn read_settings(host: &Host) -> Settings {
    Settings::read(|key| host.setting(key).ok().flatten())
}

palmline_sdk::register!(id = "speedometer", |m| {
    let state = Rc::new(RefCell::new(State::new(&m.host())));
    let s = state.clone();
    m.on_tick(move |game, tick| s.borrow_mut().tick(game, tick.dt))?;
    let on = state.borrow().settings.enabled;
    m.host().info(&format!("speedometer {}: {}", env!("CARGO_PKG_VERSION"), if on { "on" } else { "off (F1 > Mod settings)" }));
    Ok(())
});

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use palmline_sdk::abi;
    use palmline_sdk::mock::MockHost;

    use super::*;
    use crate::gearbox::Gear;

    const ME: [u64; 2] = [7, 1];
    const OTHER: [u64; 2] = [8, 1];
    const CAR: [u64; 2] = [9, 3];
    const DT: f32 = 1.0 / 30.0;

    fn f(v: f32) -> u64 {
        u64::from(v.to_bits())
    }

    /// A host where the player sits in `seat` of a car going 20 m/s, its front right tyre
    /// damaged, three quarters of its fuel left.
    fn in_car(seat: Rc<Cell<i32>>, settings: &[(&str, &str)]) -> MockHost {
        let mut host = MockHost::new();
        for (k, v) in settings {
            host.set_setting(k, v);
        }
        host.on_command(game::PLAYER_PED_ID.0, |_| ME.to_vec());
        host.on_command(game::GET_VEHICLE_PED_IS_USING.0, |_| CAR.to_vec());
        host.on_command(game::GET_PED_IN_VEHICLE_SEAT.0, move |a| if a[2] as u32 as i32 == seat.get() { ME.to_vec() } else { OTHER.to_vec() });
        host.on_command(game::GET_ENTITY_SPEED.0, |_| vec![f(20.0)]);
        host.on_command(game::GET_ENTITY_SPEED_VECTOR.0, |_| vec![f(20.0) << 32, 0]);
        host.on_command(game::ENGINE_RPM.0, |_| vec![f(3200.0)]);
        host.on_command(game::IS_VEHICLE_ENGINE_RUNNING.0, |_| vec![1]);
        host.on_command(game::GET_VEHICLE_ESTIMATED_MAX_SPEED.0, |_| vec![f(50.0)]);
        host.on_command(game::GET_VEHICLE_CLASS.0, |_| vec![1]);
        // The game's scale: parts of whole (the body's from 0.2).
        host.on_command(game::GET_VEHICLE_ENGINE_HEALTH.0, |_| vec![f(1.0)]);
        host.on_command(game::GET_VEHICLE_BODY_HEALTH.0, |_| vec![f(0.92)]);
        host.on_command(game::GET_VEHICLE_PETROL_TANK_HEALTH.0, |_| vec![f(1.0)]);
        host.on_command(game::IS_VEHICLE_ON_ALL_WHEELS.0, |_| vec![1]);
        host.on_command(game::PETROL_CAPACITY_AND_LEVEL.0, |a| {
            // SAFETY: the mod passes pointers to two slots of its own, as the game's command
            // takes them.
            unsafe {
                *(a[2] as *mut u32) = 60.0f32.to_bits();
                *(a[3] as *mut u32) = 45.0f32.to_bits();
            }
            vec![]
        });
        host.on_command(game::IS_TYRE_BURST.0, |a| vec![u64::from(a[2] == 1 && a[3] == 0)]);
        host.on_command(game::IS_SCREEN_FADED_OUT.0, |_| vec![0]);
        host.on_command(game::IS_PLAYER_SWITCH_IN_PROGRESS.0, |_| vec![0]);
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        host
    }

    fn driver() -> Rc<Cell<i32>> {
        Rc::new(Cell::new(DRIVER_SEAT))
    }

    #[test]
    fn driving_shows_the_games_values() {
        let mut host = in_car(driver(), &[]);
        host.ticks(20, DT);
        let texts = host.drawn_texts();
        assert!(texts.contains(&"72".to_owned()), "20 m/s is 72 km/h: {texts:?}");
        assert!(texts.contains(&"75%".to_owned()), "45 of 60: {texts:?}");
        assert!(texts.contains(&"km/h".to_owned()) && texts.contains(&"EST".to_owned()));
        assert!(host.faults().is_empty(), "{:?}", host.faults());
        // The damaged tyre (front right) is drawn in its colour.
        let damaged = settings::theme("night").tyre_damaged.fade(0.9).0;
        assert!(host.drawn().iter().any(|c| c.kind == abi::PLM_DRAW_RECT && c.rgba == damaged));
    }

    #[test]
    fn miles_an_hour_and_a_look_of_its_own() {
        let mut host = in_car(driver(), &[("units", "mph"), ("style", "bar"), ("accent_color", "#00FF00")]);
        host.ticks(20, DT);
        let texts = host.drawn_texts();
        assert!(texts.contains(&"45".to_owned()) && texts.contains(&"mph".to_owned()), "{texts:?}");
        assert!(host.drawn().iter().any(|c| c.rgba == palmline_sdk::Color(0x00FF_00FF).fade(0.9).0), "the accent colour set");
    }

    #[test]
    fn a_passenger_sees_it_only_if_asked() {
        let seat = Rc::new(Cell::new(0));
        let mut host = in_car(seat.clone(), &[]);
        host.ticks(10, DT);
        assert_eq!(host.draw_count(), 0, "riding along: nothing by default");
        host.set_setting("passenger", "true");
        host.ticks(20, DT);
        assert!(host.drawn_texts().contains(&"72".to_owned()));
    }

    #[test]
    fn getting_out_or_switching_off_takes_it_away() {
        let seat = driver();
        let mut host = in_car(seat.clone(), &[]);
        host.ticks(5, DT);
        assert!(!host.drawn().is_empty());
        seat.set(3); // out of the driver's seat
        host.tick(DT);
        assert!(host.drawn().is_empty(), "an empty list at once");
        let count = host.draw_count();
        host.ticks(5, DT);
        assert_eq!(host.draw_count(), count, "nothing more while not driving");
        seat.set(DRIVER_SEAT);
        host.ticks(2, DT);
        assert!(!host.drawn().is_empty());
        host.set_setting("enabled", "false");
        host.ticks(20, DT);
        assert!(host.drawn().is_empty(), "switched off within half a second");
    }

    #[test]
    fn an_older_host_leaves_it_off_without_a_fault() {
        let mut host = MockHost::new().with_table_size(abi::HOST_V1_1_SIZE);
        host.on_command(game::PLAYER_PED_ID.0, |_| ME.to_vec());
        host.on_command(game::GET_VEHICLE_PED_IS_USING.0, |_| CAR.to_vec());
        host.on_command(game::GET_PED_IN_VEHICLE_SEAT.0, |_| ME.to_vec());
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        host.ticks(30, DT);
        assert!(host.faults().is_empty());
        assert_eq!(host.log_text().matches("cannot draw").count(), 1, "{}", host.log_text());
    }

    #[test]
    fn without_a_game_api_nothing_breaks() {
        let mut host = MockHost::new().without_game_api();
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        host.ticks(30, DT);
        assert!(host.faults().is_empty() && host.draw_count() == 0);
    }

    #[test]
    fn the_dials_top_sits_on_a_mark_above_the_top_speed() {
        assert_eq!(dial_top(180.0, Units::Kmh), 200.0);
        assert_eq!(dial_top(40.0, Units::Kmh), 120.0);
        assert_eq!(dial_top(40.0, Units::Mph), 80.0);
        assert_eq!(dial_top(900.0, Units::Kmh), 400.0);
    }

    /// `mod.toml` declares every setting the mod reads, and its defaults are the mod's own.
    #[test]
    fn the_settings_are_the_manifests() {
        let manifest = include_str!("../mod.toml");
        let mut declared = Vec::new();
        let mut defaults = HashMap::new();
        let mut current = None;
        for line in manifest.lines() {
            let line = line.trim();
            if let Some(key) = line.strip_prefix("[settings.").and_then(|l| l.strip_suffix(']')) {
                declared.push(key.to_owned());
                current = Some(key.to_owned());
            } else if let (Some(key), Some(value)) = (&current, line.strip_prefix("default = ")) {
                defaults.insert(key.clone(), value.trim_matches('"').to_owned());
            }
        }
        let mut read: Vec<String> =
            SETTING_KEYS.iter().chain(LOOK_KEYS.iter()).chain(settings::COLOR_KEYS.iter()).map(|k| k.to_string()).collect();
        read.sort();
        declared.sort();
        assert_eq!(declared, read);
        assert_eq!(Settings::read(|k| defaults.get(k).cloned()), Settings::default());
        for theme in settings::THEMES {
            assert!(manifest.contains(&format!("\"{theme}\"")), "{theme}");
        }
        for (accent, _) in settings::ACCENTS {
            assert!(manifest.contains(&format!("\"{accent}\"")), "{accent}");
        }
    }

    #[test]
    fn the_gear_comes_from_the_estimate() {
        let mut v = Vehicle::new(CAR);
        v.sample = Sample { speed: 0.1, forward: Some(0.1), rpm: Some(900.0), running: Some(true), ..Sample::default() };
        assert_eq!(v.readout(&Settings::default(), DT, 0.0).gear, Gear::Neutral);
        v.sample.running = Some(false);
        assert_eq!(v.readout(&Settings::default(), DT, 0.0).gear, Gear::Off);
        v.sample = Sample { speed: 5.0, forward: Some(-5.0), rpm: Some(2000.0), running: Some(true), ..Sample::default() };
        assert_eq!(v.readout(&Settings::default(), DT, 0.0).gear, Gear::Reverse);
        assert_eq!(v.readout(&Settings::default(), DT, 0.0).wheels, Wheels::None, "no tyres read");
    }

    /// The gearbox's gear when the host reads it: shown as it is, without `EST`; reverse is R,
    /// the engine off `-`; without a read, the estimate again.
    #[test]
    fn the_gearboxs_gear_is_shown_as_it_is() {
        let mut host = in_car(driver(), &[]);
        host.set_gears(CAR, 4, 4, 6);
        host.ticks(20, DT);
        let texts = host.drawn_texts();
        assert!(texts.contains(&"4".to_owned()) && !texts.contains(&"EST".to_owned()), "{texts:?}");
        host.set_gears(CAR, -1, -1, 6);
        host.tick(DT);
        assert!(host.drawn_texts().contains(&"R".to_owned()), "{:?}", host.drawn_texts());
        host.set_gears(CAR, 9, 9, 9);
        host.tick(DT);
        assert!(host.drawn_texts().contains(&"9".to_owned()), "a gearbox of nine: no cap of the class");
        host.remove_gears(CAR);
        host.ticks(20, DT);
        assert!(host.drawn_texts().contains(&"EST".to_owned()), "no read: the estimate");

        let read = |gear| palmline_sdk::Gears { gear, next: gear, gears: 6 };
        assert_eq!(gearbox::Gear::of(&read(3), Some(true)), Gear::Forward(3));
        assert_eq!(gearbox::Gear::of(&read(0), Some(true)), Gear::Neutral);
        assert_eq!(gearbox::Gear::of(&read(-1), None), Gear::Reverse);
        assert_eq!(gearbox::Gear::of(&read(3), Some(false)), Gear::Off);
    }

    /// The title's wheels when the host reads them: a scratched tyre is yellow, so is a bent
    /// wheel on a sound tyre, an absent middle pair is not drawn; the HUD away takes the
    /// dashboard away and back.
    #[test]
    fn the_titles_wheels_and_the_hud() {
        let mut host = in_car(driver(), &[]);
        let full = abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_TYRE | abi::PLM_WHEEL_DAMAGE;
        let hit = |health: f32, damage: f32| abi::PlmWheel { flags: full, tyre_health: health, tyre_max: 1000.0, damage };
        let wheel = |health: f32| hit(health, 0.0);
        let none = abi::PlmWheel::default();
        let p = settings::theme("night");
        let has = |host: &MockHost, c: palmline_sdk::Color| host.drawn().iter().any(|d| d.kind == abi::PLM_DRAW_RECT && d.rgba == c.fade(0.9).0);
        host.set_wheels(CAR, [wheel(1000.0), wheel(1000.0), none, none, wheel(1000.0), wheel(1000.0)]);
        host.ticks(20, DT);
        assert!(!has(&host, p.tyre_damaged) && !has(&host, p.tyre_flat), "all sound: green");
        // The front left bent on a sound tyre: the steering pulls, yellow.
        host.set_wheels(CAR, [hit(1000.0, 0.05), wheel(1000.0), none, none, wheel(1000.0), wheel(1000.0)]);
        host.ticks(20, DT);
        assert!(has(&host, p.tyre_damaged), "a bent wheel: yellow");
        assert!(!has(&host, p.tyre_flat));
        // The wheel straightened (its damage back to 0), the rear left scratched instead.
        host.set_wheels(CAR, [wheel(1000.0), wheel(1000.0), none, none, wheel(992.0), wheel(1000.0)]);
        host.ticks(20, DT);
        assert!(has(&host, p.tyre_damaged), "the rear left scratched: yellow");
        assert!(!has(&host, p.tyre_flat), "the straightened wheel is not taken as gone");
        // The front right comes off.
        host.set_wheels(CAR, [wheel(1000.0), none, none, none, wheel(992.0), wheel(1000.0)]);
        host.ticks(20, DT);
        assert!(has(&host, p.tyre_flat), "a wheel gone: red");
        // The game's pause menu: nothing drawn; then back.
        host.set_hud_hidden(abi::PLM_HUD_PAUSED);
        host.tick(DT);
        assert!(host.drawn().is_empty(), "an empty list while the HUD is away");
        host.set_hud_hidden(abi::PLM_HUD_CINEMATIC | abi::PLM_HUD_MENU);
        host.ticks(5, DT);
        assert!(host.drawn().is_empty());
        host.set_hud_hidden(0);
        host.ticks(2, DT);
        assert!(has(&host, p.tyre_flat), "back, still knowing the wheel came off");
    }

    /// What the dashboard costs the game's update thread a tick: its script calls, the readout and
    /// the draw list (through the test host, whose calls cost more than the game's). Printed.
    #[test]
    fn a_tick_is_cheap() {
        let mut host = in_car(driver(), &[]);
        host.ticks(30, DT);
        let runs: usize = 600;
        let started = std::time::Instant::now();
        host.ticks(runs, DT);
        let each = started.elapsed().as_secs_f64() * 1000.0 / runs as f64;
        eprintln!("speedometer: {each:.3} ms a tick (test host, this build's profile)");
        assert!(host.draw_count() >= runs, "a list every tick");
        assert!(each < 5.0, "{each} ms a tick");
    }
}
