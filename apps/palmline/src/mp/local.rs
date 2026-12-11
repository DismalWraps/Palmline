//! The local player, read each tick into the wire's `PlayerState`: the
//! position (`GET_ENTITY_COORDS` of `PLAYER_PED_ID`), the heading
//! (`GET_ENTITY_HEADING`), the speed from the change of position, and
//! whether the player sits in a vehicle (the player's vehicle global). No
//! animation is read in phase 1: the motion is guessed from the speed.

use palmline_game::commands as c;
use palmline_modhost::command;
use palmline_net::wire::{MAP_HALF_EXTENT, MAX_PED_SPEED, MAX_Z, MIN_Z};
use palmline_net::{Anim, Motion, PlayerId, PlayerState};

use super::game::Game;

/// One reading of the local player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Reading {
    pub ped: [u64; 2],
    pub position: [f32; 3],
    /// Radians as the game gives them, [0, 2pi).
    pub heading: f32,
    pub in_vehicle: bool,
}

/// The player's ped handle, or `None` while there is none.
pub(crate) fn player_ped(game: &mut dyn Game) -> Option<[u64; 2]> {
    let r = game.call(c::PLAYER_PED_ID, &[], 2)?;
    (r[0] != 0 || r[1] != 0).then_some([r[0], r[1]])
}

/// An entity's position.
pub(crate) fn coords(game: &mut dyn Game, handle: [u64; 2]) -> Option<[f32; 3]> {
    game.call(c::GET_ENTITY_COORDS, &[handle[0], handle[1], 0], 2).map(|r| command::vec3(&r[..2]))
}

/// An entity's heading, radians.
pub(crate) fn heading(game: &mut dyn Game, handle: [u64; 2]) -> Option<f32> {
    game.call(c::GET_ENTITY_HEADING, &[handle[0], handle[1]], 1).map(|r| f32::from_bits(r[0] as u32))
}

/// The local player now; `None` while there is none.
pub(crate) fn read(game: &mut dyn Game) -> Option<Reading> {
    let ped = player_ped(game)?;
    let position = coords(game, ped)?;
    let heading = heading(game, ped).unwrap_or(0.0);
    let in_vehicle = game.player_vehicle().is_some_and(|v| v != 0);
    Some(Reading { ped, position, heading, in_vehicle })
}

/// An angle into -pi..pi, as the wire wants it.
pub(crate) fn wire_angle(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if !a.is_finite() {
        return 0.0;
    }
    let r = a.rem_euclid(TAU);
    if r > PI { r - TAU } else { r }
}

/// The motion and move blend (0 to 3) a velocity suggests: horizontal speed
/// below 0.2 m/s idle, 2.5 walk, 5.5 run, else sprint; rising faster than
/// 2 m/s a jump, falling faster than 4 m/s a fall. Rough, to be tuned in game.
pub(crate) fn motion(velocity: [f32; 3], in_vehicle: bool) -> (Motion, f32) {
    let flat = (velocity[0] * velocity[0] + velocity[1] * velocity[1]).sqrt();
    // Still, walk, run, sprint: the game's move blend 0, 1, 2, 3.
    let blend = [0.2, 2.5, 5.5].iter().filter(|&&b| flat >= b).count() as f32;
    if in_vehicle {
        return (Motion::InVehicle, 0.0);
    }
    let m = if velocity[2] > 2.0 {
        Motion::Jump
    } else if velocity[2] < -4.0 {
        Motion::Fall
    } else if flat < 0.2 {
        Motion::Idle
    } else if flat < 2.5 {
        Motion::Walk
    } else if flat < 5.5 {
        Motion::Run
    } else {
        Motion::Sprint
    };
    (m, blend)
}

/// A state the wire takes, or `None` for a reading it would refuse (not
/// finite, off the map); a speed over the wire's most is scaled down to it
/// (a teleport, not a run).
pub(crate) fn sendable(mut s: PlayerState) -> Option<PlayerState> {
    let p = s.position;
    if !p.iter().all(|v| v.is_finite()) || p[0].abs() > MAP_HALF_EXTENT || p[1].abs() > MAP_HALF_EXTENT || !(MIN_Z..=MAX_Z).contains(&p[2]) {
        return None;
    }
    if !s.velocity.iter().all(|v| v.is_finite()) {
        s.velocity = [0.0; 3];
    }
    let speed = s.velocity.iter().map(|v| v * v).sum::<f32>().sqrt();
    if speed > MAX_PED_SPEED {
        let k = MAX_PED_SPEED * 0.999 / speed;
        s.velocity = s.velocity.map(|v| v * k);
    }
    s.heading = wire_angle(s.heading);
    s.anim.move_blend = if s.anim.move_blend.is_finite() { s.anim.move_blend.clamp(0.0, 3.0) } else { 0.0 };
    Some(s)
}

/// Above this the change of position is a teleport: no velocity from it.
const TELEPORT_SPEED: f32 = 150.0;

/// The sender's side: the last reading's place and time, the velocity
/// between the last two, the message count.
#[derive(Debug, Default)]
pub(crate) struct Local {
    last: Option<(f64, [f32; 3])>,
    velocity: [f32; 3],
    seq: u32,
}

impl Local {
    /// Takes the reading of time `now` (seconds): the velocity from the
    /// change since the last one, when some time passed.
    pub(crate) fn update(&mut self, now: f64, r: &Reading) {
        if let Some((t, p)) = self.last {
            let dt = (now - t) as f32;
            if dt < 0.001 {
                return;
            }
            let v = [(r.position[0] - p[0]) / dt, (r.position[1] - p[1]) / dt, (r.position[2] - p[2]) / dt];
            let speed = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            self.velocity = if speed.is_finite() && speed < TELEPORT_SPEED { v } else { [0.0; 3] };
        }
        self.last = Some((now, r.position));
    }

    pub(crate) fn velocity(&self) -> [f32; 3] {
        self.velocity
    }

    /// The state to send at sender time `time_ms`.
    pub(crate) fn state(&mut self, time_ms: u32, r: &Reading) -> Option<PlayerState> {
        self.seq = self.seq.wrapping_add(1);
        let (motion, move_blend) = motion(self.velocity, r.in_vehicle);
        sendable(PlayerState {
            player: PlayerId(0),
            seq: self.seq,
            time_ms,
            position: r.position,
            velocity: self.velocity,
            heading: r.heading,
            anim: Anim { motion, move_blend, ..Anim::default() },
            vehicle: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::game::tests::Fake;

    #[test]
    fn angles_go_into_minus_pi_to_pi() {
        use std::f32::consts::PI;
        assert_eq!(wire_angle(0.0), 0.0);
        assert!((wire_angle(1.5 * PI) + 0.5 * PI).abs() < 1e-5);
        assert!((wire_angle(-0.5 * PI) + 0.5 * PI).abs() < 1e-5);
        assert!(wire_angle(PI) <= PI);
        assert_eq!(wire_angle(f32::NAN), 0.0);
    }

    #[test]
    fn the_motion_follows_the_speed_and_the_vehicle() {
        assert_eq!(motion([0.0, 0.1, 0.0], false), (Motion::Idle, 0.0));
        assert_eq!(motion([1.4, 0.0, 0.0], false).0, Motion::Walk);
        assert_eq!(motion([0.0, 4.0, 0.0], false), (Motion::Run, 2.0));
        assert_eq!(motion([7.0, 0.0, 0.0], false), (Motion::Sprint, 3.0));
        assert_eq!(motion([0.0, 0.0, 3.0], false).0, Motion::Jump);
        assert_eq!(motion([0.0, 0.0, -6.0], false).0, Motion::Fall);
        assert_eq!(motion([20.0, 0.0, 0.0], true).0, Motion::InVehicle);
    }

    fn state(position: [f32; 3], velocity: [f32; 3]) -> PlayerState {
        PlayerState { player: PlayerId(0), seq: 1, time_ms: 0, position, velocity, heading: 4.0, anim: Anim::default(), vehicle: None }
    }

    #[test]
    fn only_what_the_wire_takes_is_sent() {
        let s = sendable(state([1.0, 2.0, 3.0], [0.0; 3])).unwrap();
        assert!(s.heading <= std::f32::consts::PI && s.heading >= -std::f32::consts::PI);
        assert!(sendable(state([30_000.0, 0.0, 0.0], [0.0; 3])).is_none(), "off the map");
        assert!(sendable(state([0.0, 0.0, -2_000.0], [0.0; 3])).is_none(), "under the map");
        assert!(sendable(state([f32::NAN, 0.0, 0.0], [0.0; 3])).is_none());
        let fast = sendable(state([0.0; 3], [500.0, 0.0, 0.0])).unwrap();
        assert!(fast.velocity[0] < MAX_PED_SPEED);
        // What `sendable` lets through, the wire decodes.
        let bytes = palmline_net::wire::encode(&palmline_net::wire::Message::Player(fast));
        assert!(palmline_net::wire::decode(palmline_net::wire::Channel::State, &bytes).is_ok());
    }

    #[test]
    fn the_velocity_comes_from_the_change_of_place_and_a_teleport_has_none() {
        let mut l = Local::default();
        let at = |x: f32| Reading { ped: [1, 2], position: [x, 0.0, 0.0], heading: 0.0, in_vehicle: false };
        l.update(0.0, &at(0.0));
        assert_eq!(l.velocity(), [0.0; 3]);
        l.update(0.5, &at(1.0));
        assert!((l.velocity()[0] - 2.0).abs() < 1e-5);
        l.update(0.5, &at(5.0));
        assert!((l.velocity()[0] - 2.0).abs() < 1e-5, "no time passed: kept");
        l.update(1.0, &at(500.0));
        assert_eq!(l.velocity(), [0.0; 3], "a teleport");
        let s = l.state(7, &at(500.0)).unwrap();
        assert_eq!((s.seq, s.time_ms, s.anim.motion), (1, 7, Motion::Idle));
    }

    #[test]
    fn a_reading_needs_a_player() {
        let mut none = Fake::default();
        assert!(read(&mut none).is_none());
        let mut game = Fake::with_player();
        game.vehicle = 0x1234;
        let r = read(&mut game).unwrap();
        assert_eq!(r.position, [10.0, 20.0, 5.0]);
        assert!(r.in_vehicle);
    }
}
