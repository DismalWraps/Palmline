//! Clock and weather: the host reads them into `WorldState` once a second;
//! a joined player applies the host's.
//!
//! - Clock: `GET_CLOCK_HOURS` / `MINUTES` / `SECONDS` and `IS_CLOCK_PAUSED`;
//!   set with `SET_CLOCK_TIME` when the local clock is more than
//!   [`CLOCK_SLACK`] game minutes off (the game's clock runs on between two
//!   messages), and the pause with `PAUSE_CLOCK` when the host's changes.
//! - Weather: `GET_CURR_WEATHER_STATE` (three pointers to our own locals);
//!   set at once by its index with the game's own setter (`WEATHER_SET_NOW`
//!   of the title code) where it is checked, else with
//!   `SET_CURR_WEATHER_STATE`. The setter takes a hash it looks up in
//!   the game's weather table and uses an unknown one's index -1 unchecked,
//!   so both hashes are first looked up in that table, read here
//!   (`Game::weathers`): a hash that is not there never reaches the setter.

use palmline_game::commands as c;
use palmline_modhost::command;
use palmline_net::WorldState;

use super::game::Game;

/// How many game minutes the local clock may be off before it is set.
pub(crate) const CLOCK_SLACK: u32 = 2;
/// How far the weather's blend may be off before it is set.
const MIX_SLACK: f32 = 0.05;

/// The weather now: the two hashes the sky blends and how far.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Weather {
    pub from: u32,
    pub to: u32,
    pub mix: f32,
}

/// `GET_CURR_WEATHER_STATE` into three locals; `None` when it is not
/// checked or gives a blend out of 0..1.
pub(crate) fn read_weather(game: &mut dyn Game) -> Option<Weather> {
    if !game.has(c::GET_CURR_WEATHER_STATE) {
        return None;
    }
    let mut from = 0u32;
    let mut to = 0u32;
    let mut mix = 0f32;
    let args = [(&raw mut from) as u64, (&raw mut to) as u64, (&raw mut mix) as u64];
    game.call(c::GET_CURR_WEATHER_STATE, &args, 0)?;
    // SAFETY: our own locals, which the handler wrote through the pointers.
    let (from, to, mix) = unsafe { ((&raw const from).read_volatile(), (&raw const to).read_volatile(), (&raw const mix).read_volatile()) };
    (mix.is_finite() && (0.0..=1.0).contains(&mix)).then_some(Weather { from, to, mix })
}

/// The game's clock: hour, minute, second (0 where not checked), paused.
pub(crate) fn read_clock(game: &mut dyn Game) -> Option<(u8, u8, u8, bool)> {
    let int = |game: &mut dyn Game, hash: u64| game.call(hash, &[], 1).map(|r| r[0] as u32 as i32);
    let h = int(game, c::GET_CLOCK_HOURS)?;
    let m = int(game, c::GET_CLOCK_MINUTES)?;
    let s = int(game, c::GET_CLOCK_SECONDS).unwrap_or(0);
    let paused = game.call(c::IS_CLOCK_PAUSED, &[], 1).is_some_and(|r| r[0] & 0xFF != 0);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h as u8, m as u8, s.clamp(0, 59) as u8, paused))
}

/// The host's world for the wire: its clock and weather (the weather zero
/// when it cannot be read; a player then keeps its own).
pub(crate) fn read_world(game: &mut dyn Game, seq: u32, time_ms: u32) -> Option<WorldState> {
    let (hour, minute, second, clock_paused) = read_clock(game)?;
    let w = read_weather(game).unwrap_or(Weather { from: 0, to: 0, mix: 0.0 });
    Some(WorldState { seq, time_ms, hour, minute, second, clock_paused, weather: w.from, next_weather: w.to, transition: w.mix })
}

/// Whether `hash` is one of the game's weathers.
pub(crate) fn weather_known(hash: u32, table: &[u32]) -> bool {
    hash != 0 && table.contains(&hash)
}

/// Minutes between two times of day, the short way round the clock.
pub(crate) fn clock_distance(a: (u8, u8), b: (u8, u8)) -> u32 {
    let m = |(h, m): (u8, u8)| u32::from(h) * 60 + u32::from(m);
    let d = m(a).abs_diff(m(b)) % 1440;
    d.min(1440 - d)
}

/// The joined side's applying of the host's world.
#[derive(Debug, Default)]
pub(crate) struct Applier {
    /// The host's pause last seen (so the local game's own pauses are not fought).
    paused: Option<bool>,
    /// An unknown weather pair said once.
    refused: Option<(u32, u32)>,
}

impl Applier {
    /// Applies `w` to the game; says what it set or refused.
    pub(crate) fn apply(&mut self, game: &mut dyn Game, w: &WorldState, say: &mut dyn FnMut(String)) {
        if let Some((h, m, _, _)) = read_clock(game)
            && clock_distance((h, m), (w.hour, w.minute)) > CLOCK_SLACK
        {
            let args = [command::int(w.hour.into()), command::int(w.minute.into()), command::int(w.second.into()), 0];
            if game.call(c::SET_CLOCK_TIME, &args, 0).is_some() {
                say(format!("clock {h:02}:{m:02} set to the host's {:02}:{:02}:{:02}", w.hour, w.minute, w.second));
            }
        }
        // The local game's own pause is left alone until the host's changes.
        if w.clock_paused != self.paused.unwrap_or(false) && game.call(c::PAUSE_CLOCK, &[u64::from(w.clock_paused)], 0).is_some() {
            say(format!("clock {} as the host's", if w.clock_paused { "paused" } else { "running" }));
        }
        self.paused = Some(w.clock_paused);
        if w.weather == 0 && w.next_weather == 0 {
            return;
        }
        let table = game.weathers().unwrap_or_default();
        if !weather_known(w.weather, &table) || !weather_known(w.next_weather, &table) {
            if self.refused != Some((w.weather, w.next_weather)) {
                self.refused = Some((w.weather, w.next_weather));
                say(format!(
                    "weather {:#010x} -> {:#010x} not set: {}",
                    w.weather,
                    w.next_weather,
                    if table.is_empty() { "the game's weather table cannot be read" } else { "not in the game's weather table" }
                ));
            }
            return;
        }
        // At once by its index where the game's own setter is checked: the
        // weather the host's blend is nearer to. The script command's setter
        // (below) left the test save on another weather (2026-12-09).
        let target = if w.transition < 0.5 { w.weather } else { w.next_weather };
        if let Some(index) = table.iter().position(|&h| h == target) {
            let now = read_weather(game);
            if now.is_some_and(|n| n.from == target && n.to == target) {
                return;
            }
            if game.set_weather_now(index as u32, false).is_some() {
                say(format!("weather set at once to the host's {target:#010x} (index {index}; was {now:?})"));
                return;
            }
        }
        let now = read_weather(game);
        let same = now.is_some_and(|n| n.from == w.weather && n.to == w.next_weather && (n.mix - w.transition).abs() <= MIX_SLACK);
        if same || !game.has(c::SET_CURR_WEATHER_STATE) {
            return;
        }
        let mix = if w.transition.is_finite() { w.transition.clamp(0.0, 1.0) } else { 0.0 };
        let args = [u64::from(w.weather), u64::from(w.next_weather), command::float(mix), 0];
        game.call(c::SET_CURR_WEATHER_STATE, &args, 0);
        say(format!("weather set to the host's {:#010x} -> {:#010x} at {mix:.2} (was {now:?})", w.weather, w.next_weather));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::game::tests::Fake;

    fn world(hour: u8, minute: u8, weather: u32, next: u32) -> WorldState {
        WorldState { seq: 1, time_ms: 0, hour, minute, second: 0, clock_paused: false, weather, next_weather: next, transition: 0.5 }
    }

    #[test]
    fn the_clock_distance_goes_round_midnight() {
        assert_eq!(clock_distance((23, 59), (0, 1)), 2);
        assert_eq!(clock_distance((12, 0), (0, 0)), 720);
        assert_eq!(clock_distance((6, 30), (6, 30)), 0);
    }

    #[test]
    fn an_unknown_weather_never_reaches_the_setter() {
        let mut game = Fake::default();
        game.answers.insert(c::GET_CLOCK_HOURS, vec![10]);
        game.answers.insert(c::GET_CLOCK_MINUTES, vec![0]);
        game.weathers = Some(vec![0x1111, 0x2222]);
        let mut a = Applier::default();
        let mut lines = Vec::new();
        a.apply(&mut game, &world(10, 1, 0x1111, 0x3333), &mut |l| lines.push(l));
        a.apply(&mut game, &world(10, 1, 0x1111, 0x3333), &mut |l| lines.push(l));
        assert!(game.called(c::SET_CURR_WEATHER_STATE).is_empty());
        assert_eq!(lines.iter().filter(|l| l.contains("not in the game's weather table")).count(), 1, "said once: {lines:?}");
        // Without a readable table nothing is set either.
        game.weathers = None;
        a.apply(&mut game, &world(10, 1, 0x1111, 0x2222), &mut |l| lines.push(l));
        assert!(game.called(c::SET_CURR_WEATHER_STATE).is_empty());
        // A known pair is set, with the blend.
        game.weathers = Some(vec![0x1111, 0x2222]);
        a.apply(&mut game, &world(10, 1, 0x1111, 0x2222), &mut |l| lines.push(l));
        assert_eq!(game.called(c::SET_CURR_WEATHER_STATE), [vec![0x1111, 0x2222, command::float(0.5), 0]]);
        assert!(game.called(c::SET_CLOCK_TIME).is_empty(), "the clock was 1 minute off");
    }

    #[test]
    fn the_weather_is_set_at_once_by_its_index_where_that_setter_is_checked() {
        let mut game = Fake { set_now: Some(Vec::new()), weathers: Some(vec![0x1111, 0x2222, 0x3333]), ..Fake::default() };
        game.answers.insert(c::GET_CLOCK_HOURS, vec![10]);
        game.answers.insert(c::GET_CLOCK_MINUTES, vec![0]);
        let mut a = Applier::default();
        let mut lines = Vec::new();
        // Blend 0.5 is nearer the next weather: index 2.
        a.apply(&mut game, &world(10, 0, 0x2222, 0x3333), &mut |l| lines.push(l));
        assert_eq!(game.set_now, Some(vec![(2, false)]));
        assert!(game.called(c::SET_CURR_WEATHER_STATE).is_empty(), "the hash setter is the fallback only");
        // Nearer the first: index 1.
        let early = WorldState { transition: 0.2, ..world(10, 0, 0x2222, 0x3333) };
        a.apply(&mut game, &early, &mut |l| lines.push(l));
        assert_eq!(game.set_now, Some(vec![(2, false), (1, false)]));
        // An unknown weather is not set at all.
        a.apply(&mut game, &world(10, 0, 0x9999, 0x3333), &mut |l| lines.push(l));
        assert_eq!(game.set_now.as_ref().map(Vec::len), Some(2));
        assert!(lines.iter().any(|l| l.contains("at once")), "{lines:?}");
    }

    #[test]
    fn the_clock_is_set_when_it_is_off_and_the_pause_on_its_change() {
        let mut game = Fake::default();
        game.answers.insert(c::GET_CLOCK_HOURS, vec![10]);
        game.answers.insert(c::GET_CLOCK_MINUTES, vec![0]);
        let mut a = Applier::default();
        a.apply(&mut game, &world(16, 30, 0, 0), &mut |_| {});
        assert_eq!(game.called(c::SET_CLOCK_TIME), [vec![16, 30, 0, 0]]);
        assert!(game.called(c::PAUSE_CLOCK).is_empty(), "a running clock is left as it is");
        let paused = WorldState { clock_paused: true, ..world(10, 0, 0, 0) };
        a.apply(&mut game, &paused, &mut |_| {});
        a.apply(&mut game, &paused, &mut |_| {});
        assert_eq!(game.called(c::PAUSE_CLOCK), [vec![1]], "once, when the host's pause changes");
        a.apply(&mut game, &world(10, 0, 0, 0), &mut |_| {});
        assert_eq!(game.called(c::PAUSE_CLOCK), [vec![1], vec![0]]);
        assert!(game.called(c::SET_CURR_WEATHER_STATE).is_empty(), "no weather from the host: none set");
    }

    #[test]
    fn the_host_reads_its_world() {
        let mut game = Fake::default();
        game.answers.insert(c::GET_CLOCK_HOURS, vec![23]);
        game.answers.insert(c::GET_CLOCK_MINUTES, vec![59]);
        game.answers.insert(c::GET_CLOCK_SECONDS, vec![30]);
        // The fake writes nothing through the pointers: the weather reads as zeros.
        let w = read_world(&mut game, 4, 1000).unwrap();
        assert_eq!((w.hour, w.minute, w.second, w.weather), (23, 59, 30, 0));
        game.answers.insert(c::GET_CLOCK_HOURS, vec![24]);
        assert!(read_world(&mut game, 5, 2000).is_none(), "out of range");
    }
}
