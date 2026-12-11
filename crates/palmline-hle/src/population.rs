//! Fewer people and cars on the streets, switched while the title runs: the
//! settings' `fps_mode` (`PALMLINE_FPS_MODE`, on the Mod settings page), off
//! by default.
//!
//! The title asks five small functions how dense its population is to be
//! (`palmline_game::hooks::Population`): the share of the desired people it
//! keeps active, the density of people walking about and at scenarios, and
//! the density of cars on the roads and parked. Each returns a float in
//! `xmm0`. The hooks (`apps/palmline` `hooks/population.rs`) multiply what
//! each returns by [`PEOPLE`] or [`CARS`]; at 1.0 (off) they only compare
//! and jump to the function as it was. The title then places fewer people
//! and cars from its next ask on: fewer to simulate and draw in busy places,
//! which takes load off the processor. Nothing else of the picture changes.
//!
//! Ported from ByBogdy's victory-bogdy (GPL-3.0-or-later),
//! `crates/bogdy-hle/src/population.rs` and the density hooks of
//! `apps/bogdy/src/hooks.rs` (its FPS mode's people and cars; credited in
//! NOTICE.md). Its FPS mode also lowered shadow, reflection and mirror
//! quality; that part was not taken.

use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

/// The game's own numbers.
pub const OFF: u8 = 0;
/// About 60% of the people and cars.
pub const LESS: u8 = 1;
/// About 35% of the people and 40% of the cars.
pub const LEAST: u8 = 2;

/// The share of the people and of the cars at each level, in the order of
/// [`OFF`], [`LESS`], [`LEAST`] (ByBogdy's FPS mode "on" and "max").
const SHARES: [(f32, f32); 3] = [(1.0, 1.0), (0.6, 0.6), (0.35, 0.4)];

/// The factor the people's three functions' answers are multiplied by, as
/// f32 bits; 1.0 leaves them as they were. The hooks' own code reads it.
pub static PEOPLE: AtomicU32 = AtomicU32::new(ONE);
/// The same for the cars' two functions.
pub static CARS: AtomicU32 = AtomicU32::new(ONE);

/// 1.0 as f32 bits: what the hooks compare with to run the function as it was.
pub const ONE: u32 = 0x3F80_0000;

/// The level asked for.
static LEVEL: AtomicU8 = AtomicU8::new(OFF);

/// The option's value (`crate::settings`): [`OFF`], [`LESS`] or [`LEAST`]
/// (anything above is [`LEAST`]); in effect from the title's next ask.
pub fn ask(level: u8) {
    ask_in(&LEVEL, &PEOPLE, &CARS, level);
}

/// The level asked for.
pub fn asked() -> u8 {
    LEVEL.load(Ordering::Acquire)
}

/// [`ask`] with its atomics.
fn ask_in(at: &AtomicU8, people_at: &AtomicU32, cars_at: &AtomicU32, level: u8) {
    let level = level.min(LEAST);
    let (people, cars) = SHARES[usize::from(level)];
    people_at.store(people.to_bits(), Ordering::Release);
    cars_at.store(cars.to_bits(), Ordering::Release);
    if at.swap(level, Ordering::AcqRel) != level {
        tracing::info!(people, cars, "fewer people and cars: the shares of the game's own");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_level_sets_both_factors_and_off_is_exactly_one() {
        let (level, people, cars) = (AtomicU8::new(OFF), AtomicU32::new(ONE), AtomicU32::new(ONE));
        let state = |level: &AtomicU8| {
            let factor = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Acquire));
            (level.load(Ordering::Acquire), factor(&people), factor(&cars))
        };
        ask_in(&level, &people, &cars, LESS);
        assert_eq!(state(&level), (LESS, 0.6, 0.6));
        ask_in(&level, &people, &cars, LEAST);
        assert_eq!(state(&level), (LEAST, 0.35, 0.4));
        ask_in(&level, &people, &cars, 7);
        assert_eq!(state(&level).0, LEAST);
        ask_in(&level, &people, &cars, OFF);
        // The hooks pass straight through on exactly these bits.
        assert_eq!((level.load(Ordering::Relaxed), people.load(Ordering::Relaxed), cars.load(Ordering::Relaxed)), (OFF, ONE, ONE));
        assert_eq!(1.0f32.to_bits(), ONE);
    }
}
