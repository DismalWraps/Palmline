// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's script commands the dashboard reads, and what it makes of their answers. It only
//! reads: nothing here changes the game.
//!
//! Every slot is 8 bytes: an integer, float or bool in its low bytes; a handle in two slots; a
//! vector in two (`x, y` in the first, `z` in the second). The hashes are build 1.0.2.1's. Each
//! is one whose handler Palmline's command catalog proves at start (the handler names the hash
//! itself); on another build the host has no game API and every call says so.
//!
//! What is the game's own value and what is not:
//!
//! - speed, the engine's speed (rpm), the fuel level and capacity, the engine's, body's and
//!   tank's health and each tyre's state are the game's;
//! - the gear is the game's where the host reads the vehicle's gearbox (mod ABI 1.4
//!   `vehicle_gears`); elsewhere no command gives it (the vehicle commands that read the
//!   drivetrain part give the engine's speed, the fuel and flags, none a gear), so
//!   [`crate::gearbox`] learns the vehicle's gears from the speed and the engine's speed, and
//!   says it estimates;
//! - nor is the engine's top speed (its redline): the dial learns it per vehicle.
//!
//! The three healths are a part of whole in this build, not the 1000 of older games: each
//! handler answers 1 less the part's damage (title+0x1733D60 and title+0x4AAA890 for the engine
//! and the tank; the body's, title+0x1A9C9C0, reads back 0.2 + 0.8 of its health). [`health`]
//! makes all three 0 to 1.

use palmline_sdk::{Command, Game};

/// A game entity's 16-byte handle, as the commands take and give it.
pub type Handle = [u64; 2];

pub const PLAYER_PED_ID: Command = Command(0x6471_F11F_F69D_8A77);
pub const GET_VEHICLE_PED_IS_USING: Command = Command(0xE5D1_5782_9F6B_52FE);
pub const GET_PED_IN_VEHICLE_SEAT: Command = Command(0x8F49_AC99_44BF_22DD);
pub const GET_ENTITY_SPEED: Command = Command(0x5ACC_207E_0494_5AEF);
pub const GET_ENTITY_SPEED_VECTOR: Command = Command(0x95BE_623A_0D24_F67E);
pub const GET_VEHICLE_CLASS: Command = Command(0xB9A1_D69F_41F0_839E);
pub const GET_VEHICLE_ESTIMATED_MAX_SPEED: Command = Command(0x6EAD_60F4_01AD_0CBB);
pub const GET_VEHICLE_ENGINE_HEALTH: Command = Command(0xBC4D_DF7E_6F24_0053);
pub const GET_VEHICLE_BODY_HEALTH: Command = Command(0x81CC_3E91_BDEE_C47A);
pub const GET_VEHICLE_PETROL_TANK_HEALTH: Command = Command(0x92AF_6741_E1A5_64CA);
pub const IS_VEHICLE_ENGINE_RUNNING: Command = Command(0xD336_13CF_E552_CF8A);
pub const IS_SCREEN_FADED_OUT: Command = Command(0x20D0_07B8_0AB8_D37F);
pub const IS_PLAYER_SWITCH_IN_PROGRESS: Command = Command(0xAD68_86E2_12DF_34E0);
/// The engine's speed in revolutions a minute: the mean over the vehicle's engines of each one's
/// turning rate (radians a second, times 60 / 2 pi); -1 for a vehicle without an engine part.
pub const ENGINE_RPM: Command = Command(0xC69F_D0AC_27EB_DCDC);
/// The vehicle's fuel: it writes the sum of its tanks' capacity to the first pointer and of what
/// they hold to the second; nothing for a vehicle without tanks.
pub const PETROL_CAPACITY_AND_LEVEL: Command = Command(0x9D38_25FF_88C2_ACF0);
/// Whether a wheel's tyre is damaged (or, with the last argument set, flat). False for a wheel
/// the vehicle does not have, a wheel broken off included. In the title the tyre's health is
/// below 1000 for damaged and 0 for flat; nothing else of a wheel (locked, spinning, sliding, its
/// own health) has a command in this build, so the dashboard tells no more than these.
pub const IS_TYRE_BURST: Command = Command(0x0522_993D_5719_2214);
/// Whether every wheel touches the ground: the gears are learned only then (in the air the
/// engine turns freely).
pub const IS_VEHICLE_ON_ALL_WHEELS: Command = Command(0xD69A_B11F_F2A2_EE6A);

/// The least health the body's command reads back: 0.2 + 0.8 of the body's own.
pub const BODY_FLOOR: f32 = 0.2;

/// Which health a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Engine,
    Body,
    Tank,
}

/// A health as the game answers it, made a part of whole (0 failed, 1 sound). A value above 1.5
/// is taken as on the older scale of 1000 (a game build that answers so).
pub fn health(part: Part, value: f32) -> f32 {
    let v = if value > 1.5 { value / 1000.0 } else { value };
    let v = match part {
        Part::Body if value <= 1.5 => (v - BODY_FLOOR) / (1.0 - BODY_FLOOR),
        _ => v,
    };
    v.clamp(0.0, 1.0)
}

/// `GET_VEHICLE_CLASS` of motorcycles and of bicycles.
pub const CLASS_MOTORCYCLE: i32 = 8;
pub const CLASS_CYCLE: i32 = 13;
/// Boats, helicopters, planes and trains: no tyres to show.
pub const CLASSES_WITHOUT_TYRES: [i32; 4] = [14, 15, 16, 21];

/// The wheel numbers `IS_TYRE_BURST` takes: front left and right, middle left and right, rear
/// left and right (a bike's front is 0, its rear 4). The game does not check the number, so
/// nothing else is ever passed.
pub const WHEELS: [i32; 6] = [0, 1, 2, 3, 4, 5];

pub fn as_bool(slot: u64) -> bool {
    slot & 0xFF != 0
}

pub fn as_f32(slot: u64) -> f32 {
    f32::from_bits(slot as u32)
}

/// The local player's ped, or `None` while there is none (or no game API).
pub fn me(game: &Game<'_>) -> Option<Handle> {
    let r = game.call::<2>(PLAYER_PED_ID, &[]).ok()?;
    (r != [0, 0]).then_some(r)
}

/// The vehicle the ped is in or getting into, or `None`.
pub fn vehicle_of(game: &Game<'_>, ped: Handle) -> Option<Handle> {
    let r = game.call::<2>(GET_VEHICLE_PED_IS_USING, &[ped[0], ped[1], 0]).ok()?;
    (r != [0, 0]).then_some(r)
}

/// The ped in a seat (-1 the driver's), or `None`.
pub fn in_seat(game: &Game<'_>, vehicle: Handle, seat: i32) -> Option<Handle> {
    let r = game.call::<2>(GET_PED_IN_VEHICLE_SEAT, &[vehicle[0], vehicle[1], seat as u32 as u64]).ok()?;
    (r != [0, 0]).then_some(r)
}

/// Whether the screen is black or the game moves between characters: no dashboard then.
pub fn screen_away(game: &Game<'_>) -> bool {
    let ask = |c| game.call::<1>(c, &[]).ok().is_some_and(|r| as_bool(r[0]));
    ask(IS_SCREEN_FADED_OUT) || ask(IS_PLAYER_SWITCH_IN_PROGRESS)
}

fn float_of(game: &Game<'_>, command: Command, h: Handle) -> Option<f32> {
    let v = as_f32(game.call::<1>(command, &[h[0], h[1]]).ok()?[0]);
    v.is_finite().then_some(v)
}

/// A tyre as the game has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tyre {
    Fine,
    /// Damaged (burst, shot, worn by a crash) but still holding some air: its health below full.
    Damaged,
    /// Flat, on the rim (its health at 0).
    Flat,
    /// Broken off: it read damaged or flat, then as no wheel (sound) with no repair between.
    Gone,
}

/// A wheel read damaged, flat or gone that reads sound again without a repair (the engine's or
/// the body's health risen) is gone: the tyre command reads a wheel broken off as sound. From
/// the title's wheels (mod ABI 1.3) a wheel gone is known as such, and one that reads sound
/// again was mended (a wheel straightened by a repair that left the engine and body as they were).
pub fn keep_gone(before: &Sample, now: &mut Sample) {
    let rose = |a: Option<f32>, b: Option<f32>| matches!((a, b), (Some(a), Some(b)) if b > a + 0.02);
    if rose(before.engine, now.engine) || rose(before.body, now.body) {
        return;
    }
    for (was, tyre) in before.tyres.iter().zip(now.tyres.iter_mut()) {
        // From the title's wheels: one that was on the vehicle and is not now came off.
        let off = now.wheels_read && was.is_some() && tyre.is_none();
        let guessed = !now.wheels_read && matches!(was, Some(Tyre::Damaged | Tyre::Flat | Tyre::Gone)) && *tyre == Some(Tyre::Fine);
        if off || guessed {
            *tyre = Some(Tyre::Gone);
        }
    }
}

/// What the vehicle reads now; `None` where a command failed or has no answer.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
    /// Metres a second, always 0 or more.
    pub speed: f32,
    /// Metres a second along the vehicle's nose (below 0 backwards).
    pub forward: Option<f32>,
    pub rpm: Option<f32>,
    pub running: Option<bool>,
    /// The game's estimate of the vehicle's top speed, metres a second.
    pub max_speed: Option<f32>,
    pub class: Option<i32>,
    /// Every wheel on the ground.
    pub grounded: Option<bool>,
    /// Fuel left, 0 to 1 of the tanks' capacity.
    pub fuel: Option<f32>,
    /// Health, each a part of whole ([`health`]: 1 sound, 0 failed): the engine's, the body's
    /// and the fuel tank's.
    pub engine: Option<f32>,
    pub body: Option<f32>,
    pub tank: Option<f32>,
    /// By [`WHEELS`]' numbers.
    pub tyres: [Option<Tyre>; 6],
    /// The tyres came from the title's wheels ([`read_wheels`]): a wheel not on the vehicle is
    /// `None` there, not sound.
    pub wheels_read: bool,
    /// The gear as the vehicle's gearbox holds it (mod ABI 1.4), if the host read it.
    pub gears: Option<palmline_sdk::Gears>,
}

/// What changes every tick: the speeds and the engine.
pub fn read_motion(game: &Game<'_>, v: Handle, s: &mut Sample) {
    s.speed = float_of(game, GET_ENTITY_SPEED, v).unwrap_or(0.0).abs();
    s.forward = game
        .call::<2>(GET_ENTITY_SPEED_VECTOR, &[v[0], v[1], 1])
        .ok()
        .map(|r| f32::from_bits((r[0] >> 32) as u32))
        .filter(|y| y.is_finite());
    s.rpm = float_of(game, ENGINE_RPM, v).filter(|r| *r >= 0.0);
    s.running = game.call::<1>(IS_VEHICLE_ENGINE_RUNNING, &[v[0], v[1]]).ok().map(|r| as_bool(r[0]));
    s.grounded = game.call::<1>(IS_VEHICLE_ON_ALL_WHEELS, &[v[0], v[1]]).ok().map(|r| as_bool(r[0]));
    s.gears = game.vehicle_gears(v).ok().filter(|g| g.gears > 0);
}

/// What changes slowly: read a few times a second.
pub fn read_state(game: &Game<'_>, v: Handle, s: &mut Sample, tyres: bool) {
    s.max_speed = float_of(game, GET_VEHICLE_ESTIMATED_MAX_SPEED, v).filter(|m| *m > 1.0);
    s.class = game.call::<1>(GET_VEHICLE_CLASS, &[v[0], v[1]]).ok().map(|r| r[0] as u32 as i32);
    s.engine = float_of(game, GET_VEHICLE_ENGINE_HEALTH, v).map(|h| health(Part::Engine, h));
    s.body = float_of(game, GET_VEHICLE_BODY_HEALTH, v).map(|h| health(Part::Body, h));
    s.tank = float_of(game, GET_VEHICLE_PETROL_TANK_HEALTH, v).map(|h| health(Part::Tank, h));
    s.fuel = fuel(game, v);
    s.tyres = [None; 6];
    s.wheels_read = false;
    if tyres && !s.class.is_some_and(|c| CLASSES_WITHOUT_TYRES.contains(&c)) {
        if let Ok(wheels) = game.vehicle_wheels(v) {
            s.tyres = read_wheels(&wheels);
            s.wheels_read = true;
        } else {
            for (i, wheel) in WHEELS.iter().enumerate() {
                s.tyres[i] = tyre(game, v, *wheel);
            }
        }
    }
}

/// A tyre's health as a part of whole at or above this is sound (one point of the game's 1000
/// short of full is still sound).
pub const TYRE_SOUND: f32 = 0.999;

/// A wheel's own damage (0 sound to 1, mod ABI 1.4) above this is damage: the same one point of
/// 1000 the tyre is allowed.
pub const WHEEL_SOUND: f32 = 1.0 - TYRE_SOUND;

/// The tyres from the title's wheels (mod ABI 1.3): a wheel not on the vehicle is none; a tyre
/// sound at full health, flat at 0, damaged between (a scratch already); a tyre whose health
/// was not read is taken as sound. A wheel bent or hit itself (1.4: what makes the steering pull)
/// is damaged too while its tyre holds; a flat tyre stays flat.
pub fn read_wheels(wheels: &[palmline_sdk::Wheel; 6]) -> [Option<Tyre>; 6] {
    wheels.map(|w| {
        w.present.then(|| match w.tyre_part() {
            Some(p) if p <= 0.0 => Tyre::Flat,
            Some(p) if p < TYRE_SOUND => Tyre::Damaged,
            _ if w.damage.is_some_and(|d| d > WHEEL_SOUND) => Tyre::Damaged,
            _ => Tyre::Fine,
        })
    })
}

/// The fuel left as a part of the capacity. The command writes through two pointers: here to
/// two slots of our own, set to NaN first, so that a vehicle without tanks reads as none.
fn fuel(game: &Game<'_>, v: Handle) -> Option<f32> {
    let nan = u64::from(f32::NAN.to_bits());
    let mut capacity: u64 = nan;
    let mut level: u64 = nan;
    let args = [v[0], v[1], std::ptr::addr_of_mut!(capacity) as u64, std::ptr::addr_of_mut!(level) as u64];
    game.call::<0>(PETROL_CAPACITY_AND_LEVEL, &args).ok()?;
    // SAFETY: plain reads of our own slots, which the game may have written during the call.
    let (capacity, level) = unsafe { (std::ptr::read_volatile(&capacity), std::ptr::read_volatile(&level)) };
    let (capacity, level) = (as_f32(capacity), as_f32(level));
    (capacity.is_finite() && level.is_finite() && capacity > 0.0).then(|| (level / capacity).clamp(0.0, 1.0))
}

fn tyre(game: &Game<'_>, v: Handle, wheel: i32) -> Option<Tyre> {
    let ask = |completely: u64| game.call::<1>(IS_TYRE_BURST, &[v[0], v[1], wheel as u32 as u64, completely]).ok().map(|r| as_bool(r[0]));
    Some(match (ask(0)?, ask(1)?) {
        (_, true) => Tyre::Flat,
        (true, false) => Tyre::Damaged,
        (false, false) => Tyre::Fine,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wheel broken off reads sound: it stays gone until a repair; a repair makes it sound.
    #[test]
    fn a_wheel_broken_off_stays_gone_until_a_repair() {
        let mut before = Sample { engine: Some(0.6), body: Some(0.5), ..Sample::default() };
        before.tyres = [Some(Tyre::Fine), Some(Tyre::Flat), Some(Tyre::Damaged), None, Some(Tyre::Fine), Some(Tyre::Fine)];
        let mut now = before;
        now.tyres = [Some(Tyre::Fine), Some(Tyre::Fine), Some(Tyre::Fine), None, Some(Tyre::Damaged), Some(Tyre::Fine)];
        keep_gone(&before, &mut now);
        assert_eq!(now.tyres, [Some(Tyre::Fine), Some(Tyre::Gone), Some(Tyre::Gone), None, Some(Tyre::Damaged), Some(Tyre::Fine)]);
        let mut later = now;
        later.tyres[1] = Some(Tyre::Fine);
        keep_gone(&now, &mut later);
        assert_eq!(later.tyres[1], Some(Tyre::Gone), "still gone");
        let mut repaired = later;
        repaired.body = Some(1.0);
        repaired.tyres = [Some(Tyre::Fine); 6];
        keep_gone(&later, &mut repaired);
        assert_eq!(repaired.tyres, [Some(Tyre::Fine); 6], "a repair makes them sound");
    }

    /// The title's wheels: absent wheels are none, any damage is yellow, 0 is flat; a wheel that
    /// was on and is not any more is gone.
    #[test]
    fn the_titles_wheels_give_the_tyres() {
        use palmline_sdk::Wheel;
        let at = |part: f32| Wheel { present: true, tyre: Some((part * 1000.0, 1000.0)), damage: None };
        let wheels = [at(1.0), at(0.985), Wheel::default(), Wheel::default(), at(0.0), Wheel { present: true, tyre: None, damage: None }];
        let tyres = read_wheels(&wheels);
        assert_eq!(tyres, [Some(Tyre::Fine), Some(Tyre::Damaged), None, None, Some(Tyre::Flat), Some(Tyre::Fine)]);
        // The wheels' own damage: bent with a sound tyre is yellow, a flat tyre stays red, a
        // trace below one point of 1000 and a wheel never read stay green.
        let bent = |part: f32, damage: f32| Wheel { present: true, tyre: Some((part * 1000.0, 1000.0)), damage: Some(damage) };
        let wheels = [bent(1.0, 0.02), bent(0.0, 1.0), bent(1.0, 0.0005), bent(1.0, 0.0), at(1.0), Wheel { present: true, tyre: None, damage: Some(0.3) }];
        assert_eq!(read_wheels(&wheels), [Some(Tyre::Damaged), Some(Tyre::Flat), Some(Tyre::Fine), Some(Tyre::Fine), Some(Tyre::Fine), Some(Tyre::Damaged)]);
        let before = Sample { tyres, wheels_read: true, ..Sample::default() };
        let mut now = Sample { tyres: [Some(Tyre::Fine), None, None, None, Some(Tyre::Flat), Some(Tyre::Fine)], wheels_read: true, ..Sample::default() };
        keep_gone(&before, &mut now);
        assert_eq!(now.tyres[1], Some(Tyre::Gone), "the front right came off");
        assert_eq!(now.tyres[2], None, "no middle wheels, none came off");
        // From the title's wheels a damaged wheel that reads sound again was mended, not lost,
        // even with the engine and body untouched.
        let before = Sample { tyres: [Some(Tyre::Damaged), Some(Tyre::Fine), None, None, Some(Tyre::Fine), Some(Tyre::Fine)], wheels_read: true, ..Sample::default() };
        let mut now = Sample { tyres: [Some(Tyre::Fine), Some(Tyre::Fine), None, None, Some(Tyre::Fine), Some(Tyre::Fine)], wheels_read: true, ..Sample::default() };
        keep_gone(&before, &mut now);
        assert_eq!(now.tyres[0], Some(Tyre::Fine), "a straightened wheel is green again");
    }

    /// Each command named here is the one the SDK's list gives by that name, where it has it.
    #[test]
    fn the_hashes_are_the_named_commands() {
        for (name, command) in [
            ("PLAYER_PED_ID", PLAYER_PED_ID),
            ("GET_VEHICLE_PED_IS_USING", GET_VEHICLE_PED_IS_USING),
            ("GET_PED_IN_VEHICLE_SEAT", GET_PED_IN_VEHICLE_SEAT),
            ("GET_ENTITY_SPEED", GET_ENTITY_SPEED),
            ("GET_ENTITY_SPEED_VECTOR", GET_ENTITY_SPEED_VECTOR),
            ("GET_VEHICLE_ESTIMATED_MAX_SPEED", GET_VEHICLE_ESTIMATED_MAX_SPEED),
            ("GET_VEHICLE_ENGINE_HEALTH", GET_VEHICLE_ENGINE_HEALTH),
            ("GET_VEHICLE_BODY_HEALTH", GET_VEHICLE_BODY_HEALTH),
            ("GET_VEHICLE_PETROL_TANK_HEALTH", GET_VEHICLE_PETROL_TANK_HEALTH),
            ("_GET_IS_VEHICLE_ENGINE_RUNNING", IS_VEHICLE_ENGINE_RUNNING),
            ("IS_SCREEN_FADED_OUT", IS_SCREEN_FADED_OUT),
            ("IS_PLAYER_SWITCH_IN_PROGRESS", IS_PLAYER_SWITCH_IN_PROGRESS),
            ("_GET_VEHICLE_ENGINE_RPM", ENGINE_RPM),
            ("_GET_VEHICLE_PETROL_CAPACITY_AND_LEVEL", PETROL_CAPACITY_AND_LEVEL),
            ("_IS_VEHICLE_TYRE_BURST", IS_TYRE_BURST),
            ("IS_VEHICLE_ON_ALL_WHEELS", IS_VEHICLE_ON_ALL_WHEELS),
        ] {
            assert_eq!(palmline_sdk::natives::by_name(name), Some(command), "{name}");
        }
    }

    /// The game's healths are parts of whole: a sound car is full, a damaged one in between, and
    /// the body's floor of 0.2 is its empty.
    #[test]
    fn healths_are_parts_of_whole() {
        assert_eq!(health(Part::Engine, 1.0), 1.0);
        assert!((health(Part::Engine, 0.62) - 0.62).abs() < 1e-6);
        assert_eq!(health(Part::Tank, -0.3), 0.0);
        assert_eq!(health(Part::Body, 1.0), 1.0);
        assert_eq!(health(Part::Body, BODY_FLOOR), 0.0);
        assert!((health(Part::Body, 0.6) - 0.5).abs() < 1e-6);
        // The older scale, should a build answer so.
        assert!((health(Part::Engine, 650.0) - 0.65).abs() < 1e-6);
        assert!((health(Part::Body, 900.0) - 0.9).abs() < 1e-6);
        assert_eq!(health(Part::Engine, -4000.0), 0.0);
    }
}
