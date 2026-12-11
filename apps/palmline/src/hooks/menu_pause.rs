//! F1 pauses the game; F2 does not. While the settings menu is open the
//! game is asked for a time scale of 0 through its script command
//! `SET_TIME_SCALE` (`palmline_game::commands`), and for 1 again when it
//! closes. `PALMLINE_MENU_PAUSE=0`, or the menu's own row (Display, Menu),
//! turns it off.
//!
//! - The wish is the settings menu's (`palmline_hle::settings::pause_wanted`:
//!   the menu open, the switch on, the title not being ended). Whatever
//!   thread opens or closes the menu (the input's poll: F1, Esc, B, the
//!   pad's View + Menu; a click; the menu's buttons) only changes that
//!   state; nothing there calls the game.
//! - The call is made here, on the title's update thread right after its
//!   in-game tick ([`after_tick`], where the mod host and `PALMLINE_MOD_TICK`
//!   call commands too), at the first tick after the wish changed. The wish
//!   waits there as a level, the latest wins: a menu opened and closed
//!   between two ticks calls nothing.
//! - Only with the command checked against this image's bytes
//!   (`super::mod_tick::verified`, all or none): otherwise one line says why
//!   at the start, and nothing is called.
//! - The game is not left at 0: the scale goes back to 1 at the first tick
//!   after the menu closed (whichever way), the switch was turned off or the
//!   title began to end; when the player's ped is gone (a loading screen that
//!   ticks); and when no in-game tick came for [`LEFT_PLAY`] (the game's own
//!   menu or a loading screen, which do not tick). After the last two the
//!   menu pauses again only once it was closed and opened again. A crash or
//!   an exit ends the process, and the time scale with it.
//! - With the game's scripts at a time scale of their own when the menu
//!   opened (a slow motion), 1 is what comes back, not theirs.
//!
//! Log: one line at the start (`menu pause: F1 pauses the game through ...`),
//! then one per pause and per its end at debug level, at info level with
//! `PALMLINE_MOD_TICK` (which also adds the pause's state and how far the
//! player moved to its line a second, to see the world stand still).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_modhost::command;

/// No in-game tick for this long while paused: the game left play (its own
/// menu, a loading screen), and the scale goes back to 1. Longer than a
/// hitch (a pipeline made at once), shorter than a loading screen.
const LEFT_PLAY: Duration = Duration::from_secs(2);

/// The checked handlers, set once before the title runs.
struct Armed {
    set_time_scale: usize,
    player_ped: usize,
}

static ARMED: OnceLock<Armed> = OnceLock::new();
static MACHINE: Mutex<Machine> = Mutex::new(Machine { held: false, let_go: false, last_tick: None, since: None });
/// In-game ticks seen, for the log.
static TICKS: AtomicU64 = AtomicU64::new(0);

/// Why the scale goes back to 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    /// The wish ended: the menu closed, the switch went off, or the title ends.
    Ended,
    /// No in-game tick for [`LEFT_PLAY`].
    LeftPlay(Duration),
    /// No player's ped.
    NoPlayer,
}

/// What to ask of the game at this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// Time scale 0.
    Stop,
    /// Time scale 1.
    Go(Why),
}

/// The pause between ticks, on the update thread.
#[derive(Debug)]
struct Machine {
    /// 0 was asked and 1 not yet.
    held: bool,
    /// Given back while the menu stayed open (the game left play, or no
    /// player): not asked again until the wish ends.
    let_go: bool,
    /// The last in-game tick.
    last_tick: Option<Instant>,
    /// When 0 was asked.
    since: Option<Instant>,
}

impl Machine {
    /// One in-game tick at `now` with the menu's wish `wanted`: what to ask
    /// of the game, if anything. `player` says whether the player's ped is
    /// there; it is asked only while the menu wants the pause.
    fn step(&mut self, wanted: bool, now: Instant, player: impl FnOnce() -> bool) -> Option<Ask> {
        let gap = self.last_tick.map(|t| now.saturating_duration_since(t)).filter(|&d| d >= LEFT_PLAY);
        self.last_tick = Some(now);
        if !wanted {
            self.let_go = false;
            return self.release(Why::Ended);
        }
        if self.let_go {
            return None;
        }
        if let (true, Some(gap)) = (self.held, gap) {
            self.let_go = true;
            return self.release(Why::LeftPlay(gap));
        }
        match (self.held, player()) {
            (true, false) => {
                self.let_go = true;
                self.release(Why::NoPlayer)
            }
            (false, true) => {
                self.held = true;
                self.since = Some(now);
                Some(Ask::Stop)
            }
            _ => None,
        }
    }

    fn release(&mut self, why: Why) -> Option<Ask> {
        self.since = None;
        std::mem::take(&mut self.held).then_some(Ask::Go(why))
    }
}

fn machine() -> std::sync::MutexGuard<'static, Machine> {
    MACHINE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Checks `SET_TIME_SCALE` and `PLAYER_PED_ID` of the build at `base`
/// (`size` bytes mapped) and arms the pause. Call once before the title
/// runs, after `reflex` placed the in-game tick's hook. The switch is read
/// at each tick (the menu's row changes it), so this arms the pause also
/// while it is off.
pub fn menu_pause(blake3_hex: &str, base: usize, size: usize) {
    if !super::phases::ingame_tick_hooked() {
        tracing::warn!("menu pause: F1 does not pause the game: the in-game tick is not hooked for this build");
        return;
    }
    let list = match super::mod_tick::verified(blake3_hex, base, size) {
        Ok(list) => list,
        Err(e) => {
            tracing::warn!("menu pause: F1 does not pause the game: SET_TIME_SCALE is not verified for this build ({e})");
            return;
        }
    };
    let at = |hash: u64| list.iter().find(|x| x.hash == hash).map(|x| x.address);
    let (Some(set_time_scale), Some(player_ped)) = (at(c::SET_TIME_SCALE), at(c::PLAYER_PED_ID)) else {
        tracing::warn!("menu pause: F1 does not pause the game: the build's command table lacks SET_TIME_SCALE or PLAYER_PED_ID");
        return;
    };
    if ARMED.set(Armed { set_time_scale, player_ped }).is_ok() {
        tracing::info!(
            "menu pause: F1 pauses the game through the script command SET_TIME_SCALE (0.0 while it is open, 1.0 when it closes, \
             asked on the update thread after the in-game tick); F2 does not pause; {}",
            if palmline_hle::settings::menu_pause_on() { "on" } else { "off now (PALMLINE_MENU_PAUSE=0)" }
        );
    }
}

/// After the title's in-game tick, on its update thread: asks the game for
/// the time scale the menu's wish calls for, if it changed.
pub(super) fn after_tick() {
    let Some(armed) = ARMED.get() else { return };
    let tick = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    let wanted = palmline_hle::settings::pause_wanted();
    let now = Instant::now();
    let mut m = machine();
    let since = m.since;
    let player = || {
        // SAFETY: a handler checked against this image at the start, with no
        // arguments, on the title's update thread after its tick.
        unsafe { command::call(armed.player_ped, &[], 2) }.is_ok_and(|r| r[0] != 0 || r[1] != 0)
    };
    let Some(ask) = m.step(wanted, now, player) else { return };
    drop(m);
    let scale = if ask == Ask::Stop { 0.0f32 } else { 1.0 };
    // SAFETY: as above; the scale in one slot, no result.
    if unsafe { command::call(armed.set_time_scale, &[command::float(scale)], 0) }.is_err() {
        tracing::warn!("menu pause: SET_TIME_SCALE({scale:.1}) was not called");
        return;
    }
    let held = since.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
    let line = match ask {
        Ask::Stop => format!("menu pause: F1 open: time scale 0.0 asked (in-game tick {tick})"),
        Ask::Go(Why::Ended) => format!("menu pause: {}: time scale 1.0 asked after {held:.1} s (in-game tick {tick})", ended()),
        Ask::Go(Why::LeftPlay(gap)) => format!(
            "menu pause: no in-game tick for {:.1} s while F1 paused the game (its own menu or a loading screen): time scale 1.0 \
             asked; F1 pauses again once closed and opened",
            gap.as_secs_f32()
        ),
        Ask::Go(Why::NoPlayer) => {
            "menu pause: the player's ped is gone while F1 paused the game: time scale 1.0 asked; F1 pauses again once closed and \
             opened"
                .to_owned()
        }
    };
    match ask {
        Ask::Go(Why::LeftPlay(_) | Why::NoPlayer) => tracing::info!("{line}"),
        _ if super::mod_tick::investigating() => tracing::info!("{line}"),
        _ => tracing::debug!("{line}"),
    }
}

/// Why the wish ended, for the log.
fn ended() -> &'static str {
    if palmline_hle::modules::lifecycle::ending() {
        "the game is ending"
    } else if !palmline_hle::settings::is_open() {
        "F1 closed"
    } else {
        "the pause was turned off"
    }
}

/// What the pause does now, for `PALMLINE_MOD_TICK`'s line a second.
pub(super) fn state() -> String {
    if ARMED.get().is_none() {
        return "F1 pause not armed".to_owned();
    }
    let m = machine();
    match m.since {
        Some(t) if m.held => format!("F1 pause: time scale 0 for {:.1} s", t.elapsed().as_secs_f32()),
        _ if m.let_go => "F1 pause: given back, the game left play".to_owned(),
        _ => "F1 pause: time scale 1".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> Machine {
        Machine { held: false, let_go: false, last_tick: None, since: None }
    }

    const FRAME: Duration = Duration::from_millis(33);

    /// Open: 0 once at the next tick, nothing while it stays open; closed: 1
    /// once at the next tick, nothing after.
    #[test]
    fn open_stops_once_and_close_goes_once() {
        let mut m = machine();
        let mut t = Instant::now();
        let mut tick = |m: &mut Machine, wanted| {
            t += FRAME;
            m.step(wanted, t, || true)
        };
        assert_eq!(tick(&mut m, false), None, "closed and never paused: nothing called");
        assert_eq!(tick(&mut m, true), Some(Ask::Stop));
        for _ in 0..10 {
            assert_eq!(tick(&mut m, true), None, "asked once");
        }
        assert_eq!(tick(&mut m, false), Some(Ask::Go(Why::Ended)));
        assert_eq!(tick(&mut m, false), None, "given back once");
        assert_eq!(tick(&mut m, true), Some(Ask::Stop), "and again at the next open");
    }

    /// The wish waits as a level: opened and closed between two ticks, no
    /// call at all; closed and opened again, the pause stays.
    #[test]
    fn the_latest_wish_wins_between_ticks() {
        let mut m = machine();
        let t = Instant::now();
        // The input opened the menu and closed it again before the tick: the
        // tick sees it closed.
        assert_eq!(m.step(false, t, || true), None);
        assert_eq!(m.step(true, t + FRAME, || true), Some(Ask::Stop));
        // Closed and opened between two ticks: it stays paused, no call.
        assert_eq!(m.step(true, t + 2 * FRAME, || true), None);
        assert!(m.held);
    }

    /// No in-game tick for a while (the game's own menu, a loading screen):
    /// 1 at the next tick, and not 0 again until the menu closes and opens.
    #[test]
    fn a_gap_in_the_ticks_gives_the_time_back() {
        let mut m = machine();
        let t = Instant::now();
        assert_eq!(m.step(true, t, || true), Some(Ask::Stop));
        assert_eq!(m.step(true, t + LEFT_PLAY / 2, || true), None, "a hitch is no gap");
        let after = t + LEFT_PLAY / 2 + LEFT_PLAY + FRAME;
        assert_eq!(m.step(true, after, || true), Some(Ask::Go(Why::LeftPlay(LEFT_PLAY + FRAME))));
        assert_eq!(m.step(true, after + FRAME, || true), None, "let go while the menu stays open");
        assert_eq!(m.step(false, after + 2 * FRAME, || true), None, "already given back");
        assert_eq!(m.step(true, after + 3 * FRAME, || true), Some(Ask::Stop), "opened again");
    }

    /// Without a player's ped (the start menu, a loading screen that ticks)
    /// the menu does not pause; a paused game whose ped goes is given back.
    #[test]
    fn no_player_no_pause() {
        let mut m = machine();
        let t = Instant::now();
        assert_eq!(m.step(true, t, || false), None, "the start menu");
        assert_eq!(m.step(true, t + FRAME, || true), Some(Ask::Stop), "once the player is there");
        assert_eq!(m.step(true, t + 2 * FRAME, || false), Some(Ask::Go(Why::NoPlayer)));
        assert_eq!(m.step(true, t + 3 * FRAME, || true), None, "not again while open");
        assert_eq!(m.step(false, t + 4 * FRAME, || true), None);
    }

    /// The player is asked for only while the menu wants the pause.
    #[test]
    fn the_player_is_asked_only_while_wanted() {
        let mut m = machine();
        let t = Instant::now();
        let asked = std::cell::Cell::new(0);
        let player = || {
            asked.set(asked.get() + 1);
            true
        };
        m.step(false, t, player);
        assert_eq!(asked.get(), 0);
        m.step(true, t + FRAME, player);
        assert_eq!(asked.get(), 1);
        m.step(false, t + 2 * FRAME, player);
        assert_eq!(asked.get(), 1);
    }

    /// While paused the machine knows since when, for the log.
    #[test]
    fn the_pause_knows_since_when() {
        let mut m = machine();
        let t = Instant::now();
        m.step(true, t, || true);
        assert_eq!(m.since, Some(t));
        m.step(false, t + FRAME, || true);
        assert_eq!(m.since, None);
    }
}
