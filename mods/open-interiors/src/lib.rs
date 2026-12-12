// SPDX-License-Identifier: GPL-3.0-or-later
//! `open-interiors`: the story's "unavailable" flag cleared on 733 places with interiors, so
//! their doors and rooms are open before the story reaches them.
//!
//! Every 20 s it clears the flag again (the story may set it back), 40 places per in-game tick,
//! through the game's own script command (`SET_UNAVAILABLE_CONTENT_LOCATION` with `false`).
//! The four places the story itself holds a character in are left out. Off by default:
//! F1 > Mod settings > "Open all story places". Switched off, it stops clearing; what it
//! cleared stays so until the story sets it again (best tried on a save of its own).
//!
//! Ported from the "story places" part of open-all-interiors by AvixWinner (GPL-3.0,
//! <https://github.com/AvixWinner/open-all-interiors>), a Luau script for VISE. Its door, weapon
//! and teleport parts need commands not in the verified table yet. See NOTICE.md.

mod places;

use palmline_sdk::{Command, Game, Host};

use places::PLACES;

const SET_UNAVAILABLE_CONTENT_LOCATION: Command = Command(0x4FE6_BB85_FEA3_3ED6);
/// Seconds between two passes over the list.
const PASS_EVERY: f32 = 20.0;
/// Places per tick.
const PER_TICK: usize = 40;
/// How often the setting is read again.
const SETTINGS_EVERY: f32 = 1.0;

#[derive(Default)]
struct State {
    on: bool,
    /// The next place of the pass under way, or `None` between passes.
    next: Option<usize>,
    since_pass: f32,
    since_settings: f32,
    cleared: usize,
    failed: usize,
    passes: u64,
    stopped: bool,
    read_once: bool,
}

fn setting_on(host: &Host) -> bool {
    matches!(host.setting("story_places"), Ok(Some(v)) if v.trim().eq_ignore_ascii_case("true"))
}

impl State {
    fn tick(&mut self, game: &Game<'_>, dt: f32) {
        let dt = if dt.is_finite() && dt > 0.0 { dt.min(1.0) } else { 1.0 / 30.0 };
        self.since_settings += dt;
        if self.since_settings >= SETTINGS_EVERY || !self.read_once {
            self.read_once = true;
            self.since_settings = 0.0;
            let on = setting_on(&game.host());
            if on != self.on {
                game.info(if on { "open-interiors: story places on" } else { "open-interiors: story places off" });
                self.since_pass = PASS_EVERY; // a pass at once
            }
            self.on = on;
        }
        if !self.on || self.stopped {
            self.next = None;
            return;
        }
        let start = match self.next {
            Some(i) => i,
            None => {
                self.since_pass += dt;
                if self.since_pass < PASS_EVERY {
                    return;
                }
                self.since_pass = 0.0;
                self.cleared = 0;
                self.failed = 0;
                0
            }
        };
        let end = (start + PER_TICK).min(PLACES.len());
        for &place in &PLACES[start..end] {
            match game.call::<0>(SET_UNAVAILABLE_CONTENT_LOCATION, &[u64::from(place), 0]) {
                Ok(_) => self.cleared += 1,
                Err(e) => {
                    self.failed += 1;
                    if self.failed == 1 && self.cleared == 0 {
                        // No game API (another build) or the command refused: stop until the next start.
                        game.warn(&format!("open-interiors: the game refused the first call ({e}); stopped"));
                        self.stopped = true;
                        self.next = None;
                        return;
                    }
                }
            }
        }
        if end >= PLACES.len() {
            self.next = None;
            self.passes += 1;
            if self.passes == 1 {
                game.info(&format!(
                    "open-interiors: cleared the story flag on {} places ({} calls failed); again every {PASS_EVERY} s",
                    self.cleared, self.failed
                ));
            }
        } else {
            self.next = Some(end);
        }
    }
}

palmline_sdk::register!(id = "open-interiors", |m| {
    let mut state = State::default();
    m.host().info(&format!("open-interiors {}: {} places", env!("CARGO_PKG_VERSION"), PLACES.len()));
    m.on_tick(move |game, info| state.tick(game, info.dt))?;
    Ok(())
});

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use palmline_sdk::mock::MockHost;

    use super::{PLACES, SET_UNAVAILABLE_CONTENT_LOCATION};
    use crate::places::HELD_BY_THE_STORY;

    fn host(on: bool) -> (MockHost, Rc<RefCell<Vec<u64>>>) {
        let mut host = MockHost::new();
        if on {
            host.set_setting("story_places", "true");
        }
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s = seen.clone();
        host.on_command(SET_UNAVAILABLE_CONTENT_LOCATION.0, move |a| {
            assert_eq!(a.len(), 2);
            assert_eq!(a[1], 0, "the flag is cleared, never set");
            s.borrow_mut().push(a[0]);
            vec![]
        });
        host.load(crate::palmline_mod_v1).expect("the mod starts");
        (host, seen)
    }

    #[test]
    fn the_list_leaves_out_the_places_the_story_holds() {
        assert_eq!(PLACES.len(), 733);
        for h in HELD_BY_THE_STORY {
            assert!(!PLACES.contains(&h), "{h:#x}");
        }
    }

    #[test]
    fn on_it_clears_every_place_once_per_pass() {
        let (mut host, seen) = host(true);
        host.ticks(PLACES.len() / 40 + 2, 1.0 / 30.0);
        let calls = seen.borrow().clone();
        assert_eq!(calls.len(), PLACES.len());
        assert_eq!(calls, PLACES.iter().map(|&p| u64::from(p)).collect::<Vec<_>>());
        assert!(host.log_text().contains("cleared the story flag on 733 places"), "{}", host.log_text());
        // No second pass before 20 s.
        host.ticks(30 * 10, 1.0 / 30.0);
        assert_eq!(seen.borrow().len(), PLACES.len());
        host.ticks(30 * 11, 1.0 / 30.0);
        assert_eq!(seen.borrow().len(), 2 * PLACES.len());
    }

    #[test]
    fn off_by_default_it_calls_nothing() {
        let (mut host, seen) = host(false);
        host.ticks(30 * 30, 1.0 / 30.0);
        assert!(seen.borrow().is_empty());
        assert!(host.faults().is_empty());
    }
}
