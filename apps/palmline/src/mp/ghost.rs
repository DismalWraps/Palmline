//! The one-PC test (`PALMLINE_MP_GHOST`, developer switch, off by default):
//! a second player in this process, over UDP on 127.0.0.1, that the game's
//! session takes as a real peer. The run checks itself and ends itself
//! after [`RUN`] with one `mp ghost: PASS|FAIL ...` line; nothing waits for
//! anyone.
//!
//! - `circle`: the game hosts; the ghost joins and walks a circle of
//!   [`RADIUS`] m around where the player stood when it joined, at
//!   [`SPEED`] m/s, facing along the circle.
//! - `echo[:<delay ms>[:<offset m>]]`: the game hosts; the ghost sends the
//!   player's own states `delay` ms later (3000), `offset` m to the right
//!   (2): it walks the player's way behind them (with a recorded route,
//!   `PALMLINE_INPUT_REPLAY`, the same every run).
//! - `join`: the ghost hosts and the game joins; the ghost's world has the
//!   clock 6 hours on and another weather from the game's table; the game's
//!   clock and weather must follow.
//!
//! PASS for `circle` and `echo`: the ghost's first state within
//! [`FIRST_WITHIN`] s; after it, an interpolated place in at least 95 % of
//! ticks; that place against the path the ghost sent (100 ms back) with a
//! median error under 0.3 m and a 95th percentile under 1 m. With puppets
//! (`PALMLINE_MP_CREATE`) also: the puppet made within [`FIRST_WITHIN`] s,
//! present in 95 % of ticks after, and read back (`GET_ENTITY_COORDS`)
//! against where it was put with the same error bounds. PASS for `join`:
//! the game joined, the clock within [`super::world::CLOCK_SLACK`] + 1 game
//! minutes of the ghost's, the weather read back as the ghost's, and the
//! ghost got the game's player states.

use std::collections::VecDeque;
use std::time::Duration;

use palmline_net::interp::{DEFAULT_DELAY, PLAYER_HZ, WORLD_HZ};
use palmline_net::{
    Anim, Character, Client, Host, HostConfig, Identity, JoinConfig, Motion, PlayerId, PlayerState, SendClock, SessionEvent, WorldState,
};

use super::local::{self, Reading};
use super::world;

/// How long the test runs once the ghost started.
pub(crate) const RUN: Duration = Duration::from_secs(30);
/// By when the first state (and the puppet) must be there.
pub(crate) const FIRST_WITHIN: f64 = 10.0;
pub(crate) const RADIUS: f32 = 2.5;
pub(crate) const SPEED: f32 = 1.4;
/// The error bounds, metres.
const MEDIAN_MOST: f32 = 0.3;
const P95_MOST: f32 = 1.0;
/// The share of ticks with a place.
const PRESENT_LEAST: f32 = 0.95;

/// What `PALMLINE_MP_GHOST` asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Circle,
    Echo { delay_ms: u32, offset_m: f32 },
    Join,
}

impl Mode {
    pub(crate) fn name(&self) -> String {
        match self {
            Mode::Circle => "circle".to_owned(),
            Mode::Echo { delay_ms, offset_m } => format!("echo:{delay_ms}:{offset_m}"),
            Mode::Join => "join".to_owned(),
        }
    }
}

/// `PALMLINE_MP_GHOST`'s value: `None` off.
pub(crate) fn parse_mode(value: &str) -> Result<Option<Mode>, String> {
    let v = value.trim().to_ascii_lowercase();
    let mut parts = v.split(':');
    let mode = match parts.next().unwrap_or("") {
        "" | "0" | "off" | "no" | "false" => return Ok(None),
        "circle" | "1" | "on" => Mode::Circle,
        "join" => Mode::Join,
        "echo" => {
            let delay_ms = match parts.next() {
                Some(d) => d.parse::<u32>().ok().filter(|d| (100..=60_000).contains(d)).ok_or("echo's delay: 100 to 60000 ms")?,
                None => 3000,
            };
            let offset_m = match parts.next() {
                Some(o) => o.parse::<f32>().ok().filter(|o| o.is_finite() && o.abs() <= 50.0).ok_or("echo's offset: -50 to 50 m")?,
                None => 2.0,
            };
            Mode::Echo { delay_ms, offset_m }
        }
        other => return Err(format!("{other:?} is no ghost mode: use circle, echo[:<delay ms>[:<offset m>]] or join")),
    };
    if parts.next().is_some() {
        return Err(format!("{value:?}: too many parts"));
    }
    Ok(Some(mode))
}

/// The circle's place, heading and velocity `t` seconds in, around `center`.
pub(crate) fn circle_at(center: [f32; 3], t: f32) -> ([f32; 3], f32, [f32; 3]) {
    let w = SPEED / RADIUS;
    let a = w * t;
    let position = [center[0] + RADIUS * a.cos(), center[1] + RADIUS * a.sin(), center[2]];
    // Counter-clockwise: moving along (-sin a, cos a), which is heading a (forward is (-sin h, cos h)).
    let velocity = [-SPEED * a.sin(), SPEED * a.cos(), 0.0];
    (position, local::wire_angle(a), velocity)
}

/// The value at quantile `q` (0 to 1) of `v`; `None` when empty.
pub(crate) fn quantile(v: &[f32], q: f32) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    let i = ((s.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
    Some(s[i])
}

/// Counts of one kind of presence and its errors.
#[derive(Debug, Default, Clone)]
pub(crate) struct Track {
    pub first: Option<f64>,
    pub ticks: u32,
    pub present: u32,
    pub errors: Vec<f32>,
}

impl Track {
    /// One tick at `t` (seconds since the ghost started): `error` when there was a place.
    pub(crate) fn tick(&mut self, t: f64, error: Option<f32>) {
        if self.first.is_none() && error.is_some() {
            self.first = Some(t);
        }
        if self.first.is_some() {
            self.ticks += 1;
            if let Some(e) = error {
                self.present += 1;
                self.errors.push(e);
            }
        }
    }

    /// Whether it passes, and its summary.
    pub(crate) fn verdict(&self, what: &str) -> (bool, String) {
        let share = if self.ticks == 0 { 0.0 } else { self.present as f32 / self.ticks as f32 };
        let median = quantile(&self.errors, 0.5);
        let p95 = quantile(&self.errors, 0.95);
        let ok = self.first.is_some_and(|f| f <= FIRST_WITHIN)
            && share >= PRESENT_LEAST
            && median.is_some_and(|m| m < MEDIAN_MOST)
            && p95.is_some_and(|p| p < P95_MOST);
        let first = self.first.map_or_else(|| "never".to_owned(), |f| format!("after {f:.1} s"));
        let m = |x: Option<f32>| x.map_or_else(|| "-".to_owned(), |x| format!("{x:.3} m"));
        (ok, format!("{what} {first}, present in {} of {} ticks, median error {}, p95 error {}", self.present, self.ticks, m(median), m(p95)))
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(&b).map(|(p, q)| (p - q) * (p - q)).sum::<f32>().sqrt()
}

/// The position in `sent` (time, place) at `at`, linearly between the two around it.
fn sent_at(sent: &VecDeque<(f64, [f32; 3])>, at: f64) -> Option<[f32; 3]> {
    let after = sent.iter().position(|(t, _)| *t >= at)?;
    if after == 0 {
        return (sent[0].0 - at < 0.06).then_some(sent[0].1);
    }
    let (t0, a) = sent[after - 1];
    let (t1, b) = sent[after];
    let k = if t1 > t0 { ((at - t0) / (t1 - t0)) as f32 } else { 1.0 };
    Some([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k])
}

/// The ghost's end of the session.
enum End {
    Client(Box<Client>),
    Host(Box<Host>),
}

/// What the game's side showed of the ghost this tick.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct View {
    /// The ghost's interpolated state (circle, echo).
    pub sample: Option<PlayerState>,
    /// Whether a puppet of the ghost exists, and where it read back.
    pub puppet: Option<Option<[f32; 3]>>,
    /// The game's clock and weather (join).
    pub clock: Option<(u8, u8)>,
    pub weather: Option<world::Weather>,
    /// Whether the game's session is joined.
    pub joined: bool,
}

/// What the ghost takes from the game each tick: the local player's reading
/// (the circle's centre, echo's source), and for join the game's clock, its
/// weather table and the weather it blends to now (the target's choice).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seen<'a> {
    pub reading: Option<&'a Reading>,
    pub clock: Option<(u8, u8)>,
    pub weathers: &'a [u32],
    pub current: Option<u32>,
}

/// The ghost player and its checks.
pub(crate) struct Ghost {
    mode: Mode,
    end: End,
    /// Session time it started (seconds).
    started: f64,
    center: Option<[f32; 3]>,
    send: SendClock,
    seq: u32,
    /// What it sent: session time, place (the path the checks compare with).
    sent: VecDeque<(f64, [f32; 3])>,
    /// The player's readings to echo: session time, reading.
    echo: VecDeque<(f64, Reading)>,
    network: Track,
    puppet: Track,
    puppets_on: bool,
    /// Join: the ghost's clock and weather, what the game showed, the game's states seen.
    target: Option<(u8, u8)>,
    target_weather: Option<u32>,
    clock_followed: bool,
    weather_followed: bool,
    states_from_game: u32,
    world_seq: u32,
    joined_seen: bool,
    pub(crate) over: bool,
}

/// The ghost's identity: like the game's, named "ghost", the other character.
pub(crate) fn identity(of: &Identity) -> Identity {
    let character = if of.character == Character::Jason { Character::Lucia } else { Character::Jason };
    Identity { nickname: "ghost".to_owned(), character, ..of.clone() }
}

impl Ghost {
    /// The ghost joining the game's host at `addr` (circle, echo).
    pub(crate) fn join(mode: Mode, addr: std::net::SocketAddr, game: &Identity, t: f64, puppets_on: bool) -> Result<Ghost, String> {
        let client = Client::join(JoinConfig { host: addr, identity: identity(game), password: None }).map_err(|e| e.to_string())?;
        Ok(Ghost::new(mode, End::Client(Box::new(client)), t, puppets_on))
    }

    /// The ghost hosting on 127.0.0.1 (join); the game joins its [`Ghost::addr`].
    pub(crate) fn host(game: &Identity, t: f64) -> Result<Ghost, String> {
        let host = Host::start(HostConfig {
            bind: "127.0.0.1:0".parse().expect("an address"),
            max_players: 2,
            rules: Default::default(),
            identity: identity(game),
            password: None,
            session_name: "ghost".to_owned(),
            discovery: None,
        })
        .map_err(|e| e.to_string())?;
        Ok(Ghost::new(Mode::Join, End::Host(Box::new(host)), t, false))
    }

    fn new(mode: Mode, end: End, t: f64, puppets_on: bool) -> Ghost {
        Ghost {
            mode,
            end,
            started: t,
            center: None,
            send: SendClock::new(if mode == Mode::Join { WORLD_HZ } else { PLAYER_HZ }),
            seq: 0,
            sent: VecDeque::new(),
            echo: VecDeque::new(),
            network: Track::default(),
            puppet: Track::default(),
            puppets_on,
            target: None,
            target_weather: None,
            clock_followed: false,
            weather_followed: false,
            states_from_game: 0,
            world_seq: 0,
            joined_seen: false,
            over: false,
        }
    }

    /// Where the ghost hosts (join).
    pub(crate) fn addr(&self) -> Option<std::net::SocketAddr> {
        match &self.end {
            End::Host(h) => Some(h.local_addr()),
            End::Client(_) => None,
        }
    }

    /// The ghost's player id in the game's session (circle, echo).
    pub(crate) fn player(&self) -> Option<PlayerId> {
        match &self.end {
            End::Client(c) => c.player_id(),
            End::Host(_) => Some(PlayerId(0)),
        }
    }

    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// The ghost's side of one tick at session time `t`: its network, then
    /// what it sends.
    pub(crate) fn tick(&mut self, dt: Duration, t: f64, game: &Seen<'_>, say: &mut dyn FnMut(String)) {
        if self.over {
            return;
        }
        let Seen { reading, clock, weathers, current } = *game;
        let events = match &mut self.end {
            End::Client(c) => c.update(dt),
            End::Host(h) => h.update(dt),
        };
        for e in events {
            match e {
                SessionEvent::Joined { you, .. } => say(format!("the ghost joined the game's session as player {}", you.0)),
                SessionEvent::PlayerJoined(p) => say(format!("the ghost's session: player {} {:?} joined", p.id.0, p.nickname)),
                SessionEvent::Player(_) => self.states_from_game += 1,
                SessionEvent::Rejected(r) => say(format!("the ghost was refused: {r:?}")),
                SessionEvent::Disconnected(why) => say(format!("the ghost was disconnected: {why}")),
                SessionEvent::Dropped { player, why } => say(format!("the ghost's session dropped {player:?}: {why}")),
                _ => {}
            }
        }
        let gt = t - self.started;
        let time_ms = (gt * 1000.0) as u64 as u32;
        if let Some(r) = reading {
            // The first readings after the join can still be the world's origin: the circle
            // goes round the first real place (before 2026-12-11 it went round the origin,
            // out of the player's sight).
            if self.center.is_none() && r.position[0].abs() + r.position[1].abs() > 1.0 {
                self.center = Some(r.position);
            }
            if let Mode::Echo { delay_ms, .. } = self.mode {
                self.echo.push_back((t, *r));
                while self.echo.front().is_some_and(|(e, _)| t - e > f64::from(delay_ms) / 1000.0 + 2.0) {
                    self.echo.pop_front();
                }
            }
        }
        if !self.send.due(dt) {
            return;
        }
        match self.mode {
            Mode::Join => {
                let target = *self.target.get_or_insert_with(|| clock.map_or((12, 0), |(h, m)| ((h + 6) % 24, m)));
                if self.target_weather.is_none() {
                    self.target_weather = weathers.iter().copied().find(|&w| w != 0 && Some(w) != current);
                }
                let w = self.target_weather.unwrap_or(0);
                self.world_seq += 1;
                let state = WorldState {
                    seq: self.world_seq,
                    time_ms,
                    hour: target.0,
                    minute: target.1,
                    second: 0,
                    clock_paused: false,
                    weather: w,
                    next_weather: w,
                    transition: 0.0,
                };
                if let End::Host(h) = &mut self.end {
                    h.send_world(state);
                    h.update(Duration::ZERO);
                }
            }
            Mode::Circle | Mode::Echo { .. } => {
                let state = match self.mode {
                    Mode::Circle => {
                        let Some(center) = self.center else { return };
                        let (position, heading, velocity) = circle_at(center, gt as f32);
                        Some((position, heading, velocity, Motion::Walk))
                    }
                    Mode::Echo { delay_ms, offset_m } => {
                        let back = t - f64::from(delay_ms) / 1000.0;
                        self.echo.iter().rev().find(|(e, _)| *e <= back).map(|(_, r)| {
                            let h = r.heading;
                            (super::create::beside(r.position, h, offset_m), h, [0.0; 3], Motion::Walk)
                        })
                    }
                    Mode::Join => None,
                };
                let Some((position, heading, velocity, motion)) = state else { return };
                self.seq += 1;
                let s = PlayerState {
                    player: PlayerId(0),
                    seq: self.seq,
                    time_ms,
                    position,
                    velocity,
                    heading,
                    anim: Anim { motion, move_blend: 1.0, ..Anim::default() },
                    vehicle: None,
                };
                let Some(s) = local::sendable(s) else { return };
                if let End::Client(c) = &mut self.end
                    && c.player_id().is_some()
                {
                    c.send_player(s);
                    c.update(Duration::ZERO);
                    self.sent.push_back((t, s.position));
                    while self.sent.len() > 200 {
                        self.sent.pop_front();
                    }
                }
            }
        }
    }

    /// What the game showed this tick, at session time `t`.
    pub(crate) fn observe(&mut self, t: f64, view: &View) {
        if self.over {
            return;
        }
        let gt = t - self.started;
        match self.mode {
            Mode::Join => {
                self.joined_seen |= view.joined;
                if gt < 2.0 {
                    return;
                }
                if let (Some(target), Some(clock)) = (self.target, view.clock) {
                    self.clock_followed |= world::clock_distance(target, clock) <= world::CLOCK_SLACK + 1;
                }
                if let (Some(w), Some(now)) = (self.target_weather, view.weather) {
                    self.weather_followed |= now.from == w && now.to == w;
                }
            }
            _ => {
                let expected = sent_at(&self.sent, t - DEFAULT_DELAY.as_secs_f64());
                let error = match (view.sample, expected) {
                    (Some(s), Some(e)) => Some(distance(s.position, e)),
                    _ => None,
                };
                self.network.tick(gt, error);
                if self.puppets_on {
                    let error = match (view.puppet, view.sample) {
                        (Some(Some(at)), Some(s)) => Some(distance(at, s.position)),
                        _ => None,
                    };
                    self.puppet.tick(gt, error);
                }
            }
        }
    }

    /// Whether its time is up at session time `t`.
    pub(crate) fn due(&self, t: f64) -> bool {
        !self.over && t - self.started >= RUN.as_secs_f64()
    }

    /// The end line: PASS or FAIL and why.
    pub(crate) fn verdict(&self) -> String {
        let (ok, text) = match self.mode {
            Mode::Join => {
                let weather = match self.target_weather {
                    Some(w) => format!("weather {w:#010x} {}", if self.weather_followed { "followed" } else { "NOT followed" }),
                    None => "weather not tried (the game's weather table could not be read)".to_owned(),
                };
                let ok = self.joined_seen && self.clock_followed && self.weather_followed && self.states_from_game > 0;
                let target = self.target.map_or_else(|| "-".to_owned(), |(h, m)| format!("{h:02}:{m:02}"));
                (
                    ok,
                    format!(
                        "the game {} the ghost's session; clock {target} {}; {weather}; {} player states from the game",
                        if self.joined_seen { "joined" } else { "did NOT join" },
                        if self.clock_followed { "followed" } else { "NOT followed" },
                        self.states_from_game
                    ),
                )
            }
            _ => {
                let (net_ok, net) = self.network.verdict("ghost's states: first");
                if self.puppets_on {
                    let (p_ok, p) = self.puppet.verdict("puppet: made");
                    (net_ok && p_ok, format!("{net}; {p}"))
                } else {
                    (net_ok, format!("{net}; no puppet (network side only: no confirmed ped creation)"))
                }
            }
        };
        format!("{} ({}, {} s): {text}", if ok { "PASS" } else { "FAIL" }, self.mode.name(), RUN.as_secs())
    }

    /// Leaves or closes the ghost's session.
    pub(crate) fn close(&mut self) {
        match &mut self.end {
            End::Client(c) => c.disconnect(),
            End::Host(h) => h.shutdown(),
        }
        self.over = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modes_parse_with_their_defaults() {
        assert_eq!(parse_mode(""), Ok(None));
        assert_eq!(parse_mode("0"), Ok(None));
        assert_eq!(parse_mode("circle"), Ok(Some(Mode::Circle)));
        assert_eq!(parse_mode(" JOIN "), Ok(Some(Mode::Join)));
        assert_eq!(parse_mode("echo"), Ok(Some(Mode::Echo { delay_ms: 3000, offset_m: 2.0 })));
        assert_eq!(parse_mode("echo:1500"), Ok(Some(Mode::Echo { delay_ms: 1500, offset_m: 2.0 })));
        assert_eq!(parse_mode("echo:1500:-1.5"), Ok(Some(Mode::Echo { delay_ms: 1500, offset_m: -1.5 })));
        for bad in ["walk", "echo:5", "echo:1000:99", "echo:x", "circle:1", "echo:1000:1:2"] {
            assert!(parse_mode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_circle_keeps_its_radius_speed_and_faces_along_it() {
        let c = [100.0, -50.0, 7.0];
        for t in [0.0, 1.0, 4.2, 30.0] {
            let (p, h, v) = circle_at(c, t);
            assert!((distance(p, c) - RADIUS).abs() < 1e-3);
            assert!((distance(v, [0.0; 3]) - SPEED).abs() < 1e-3);
            assert_eq!(p[2], 7.0);
            // Forward (-sin h, cos h) is the velocity's direction.
            let f = [-h.sin() * SPEED, h.cos() * SPEED, 0.0];
            assert!(distance(f, v) < 1e-3, "t {t}");
            // Moving dt along v lands on the circle at t + dt.
            let (q, _, _) = circle_at(c, t + 0.01);
            let step = [p[0] + v[0] * 0.01, p[1] + v[1] * 0.01, p[2]];
            assert!(distance(q, step) < 1e-3);
        }
    }

    #[test]
    fn quantiles_and_the_verdict() {
        assert_eq!(quantile(&[], 0.5), None);
        assert_eq!(quantile(&[3.0, 1.0, 2.0], 0.5), Some(2.0));
        assert_eq!(quantile(&[3.0, 1.0, 2.0], 1.0), Some(3.0));
        let mut ok = Track::default();
        ok.tick(0.5, None);
        for i in 0..100 {
            ok.tick(1.0 + f64::from(i) * 0.03, Some(0.05));
        }
        let (pass, text) = ok.verdict("x");
        assert!(pass, "{text}");
        assert_eq!((ok.ticks, ok.present), (100, 100), "ticks before the first place do not count");
        let mut late = Track::default();
        late.tick(12.0, Some(0.0));
        assert!(!late.verdict("x").0, "first after 10 s");
        let mut gaps = Track::default();
        for i in 0..100 {
            gaps.tick(1.0, (i % 10 != 0).then_some(0.0));
        }
        assert!(!gaps.verdict("x").0, "present in 90 %");
        let mut off = Track::default();
        for _ in 0..100 {
            off.tick(1.0, Some(0.5));
        }
        assert!(!off.verdict("x").0, "median 0.5 m");
    }

    #[test]
    fn the_sent_path_is_interpolated() {
        let sent: VecDeque<(f64, [f32; 3])> = [(1.0, [0.0, 0.0, 0.0]), (1.1, [1.0, 0.0, 0.0])].into_iter().collect();
        assert_eq!(sent_at(&sent, 1.05), Some([0.5, 0.0, 0.0]));
        assert_eq!(sent_at(&sent, 2.0), None, "after the last");
        assert_eq!(sent_at(&sent, 0.5), None, "long before the first");
    }

    /// The whole check over real UDP on 127.0.0.1, without a game: the game's
    /// host, the ghost joining, its states buffered and sampled as the session does.
    #[test]
    fn a_ghost_over_loopback_passes_its_network_check() {
        use palmline_net::SnapshotBuffer;
        let id = Identity {
            nickname: "Host".into(),
            character: Character::Lucia,
            palmline_version: "test".into(),
            game_blake3: [7; 32],
            mods: vec![],
        };
        let mut host = Host::start(HostConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            max_players: 2,
            rules: Default::default(),
            identity: id.clone(),
            password: None,
            session_name: "test".into(),
            discovery: None,
        })
        .unwrap();
        let mut ghost = Ghost::join(Mode::Circle, host.local_addr(), &id, 0.0, false).unwrap();
        let reading = Reading { ped: [1, 1], position: [10.0, 10.0, 1.0], heading: 0.0, in_vehicle: false };
        let mut buffer: SnapshotBuffer<PlayerState> = SnapshotBuffer::default();
        let start = std::time::Instant::now();
        let step = Duration::from_millis(16);
        let mut t = 0.0;
        let mut lines = Vec::new();
        while t < 6.0 {
            std::thread::sleep(step);
            t = start.elapsed().as_secs_f64();
            let seen = Seen { reading: Some(&reading), clock: None, weathers: &[], current: None };
            ghost.tick(step, t, &seen, &mut |l| lines.push(l));
            for e in host.update(step) {
                if let SessionEvent::Player(s) = e {
                    buffer.push(t, s);
                }
            }
            let view = View { sample: buffer.sample(t), ..View::default() };
            ghost.observe(t, &view);
        }
        // Shortened: judge the six seconds as the 30 would be.
        let (ok, text) = ghost.network.verdict("states");
        ghost.close();
        host.shutdown();
        assert!(ok, "{text}; {lines:?}");
    }
}
