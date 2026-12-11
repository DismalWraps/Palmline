// SPDX-License-Identifier: GPL-3.0-or-later
//! Send rates and interpolation buffers.
//!
//! Owners send snapshots at a fixed rate ([`SendClock`]); receivers keep
//! them in a [`SnapshotBuffer`] and show the remote entity about
//! [`DEFAULT_DELAY`] in the past, interpolating between the two snapshots
//! around that moment, and extrapolating at most [`DEFAULT_MAX_EXTRAPOLATION`]
//! when packets are late.

use std::collections::VecDeque;
use std::time::Duration;

use crate::wire::{PlayerState, VehicleState};

/// How often player transforms are sent (Hz).
pub const PLAYER_HZ: u32 = 20;
/// How often vehicle states are sent (Hz).
pub const VEHICLE_HZ: u32 = 30;
/// How often the host sends the clock and weather (Hz).
pub const WORLD_HZ: u32 = 1;
/// How far in the past remote entities are shown.
pub const DEFAULT_DELAY: Duration = Duration::from_millis(100);
/// How far beyond the newest snapshot a remote entity is moved on.
pub const DEFAULT_MAX_EXTRAPOLATION: Duration = Duration::from_millis(250);

/// Says when the next snapshot is due at a fixed rate.
#[derive(Debug, Clone)]
pub struct SendClock {
    interval: Duration,
    waited: Duration,
}

impl SendClock {
    /// A clock of `hz` sends per second (at least 1); the first is due at once.
    pub fn new(hz: u32) -> SendClock {
        let interval = Duration::from_secs(1) / hz.max(1);
        SendClock { interval, waited: interval }
    }

    /// Advances by `dt`: whether a snapshot is due now. Never more than one
    /// per call, and a long frame does not queue up sends.
    pub fn due(&mut self, dt: Duration) -> bool {
        self.waited += dt;
        if self.waited >= self.interval {
            // Keep the phase of a normal frame; a hitch drops the backlog.
            let rest = self.waited - self.interval;
            self.waited = if rest >= self.interval { Duration::ZERO } else { rest };
            true
        } else {
            false
        }
    }
}

/// A snapshot that can be blended.
pub trait Snapshot: Clone {
    /// The sender's clock, in milliseconds (wrapping).
    fn time_ms(&self) -> u32;
    /// The state `t` (0 to 1) of the way from `self` to `next`.
    fn lerp(&self, next: &Self, t: f32) -> Self;
    /// The state `secs` seconds after `self`, at its velocity.
    fn extrapolate(&self, secs: f32) -> Self;
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn advance(p: [f32; 3], v: [f32; 3], secs: f32) -> [f32; 3] {
    [p[0] + v[0] * secs, p[1] + v[1] * secs, p[2] + v[2] * secs]
}

/// The angle `t` of the way from `a` to `b` the short way round, in -π..π.
fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let mut d = (b - a) % TAU;
    if d > PI {
        d -= TAU;
    } else if d < -PI {
        d += TAU;
    }
    let mut r = a + d * t;
    if r > PI {
        r -= TAU;
    } else if r < -PI {
        r += TAU;
    }
    r
}

/// Normalised linear blend of two unit quaternions, the short way.
fn nlerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let mut q = [0.0; 4];
    for i in 0..4 {
        q[i] = a[i] + (b[i] * sign - a[i]) * t;
    }
    let n = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 1e-6 { q.map(|x| x / n) } else { a }
}

impl Snapshot for PlayerState {
    fn time_ms(&self) -> u32 {
        self.time_ms
    }

    fn lerp(&self, next: &Self, t: f32) -> Self {
        // Discrete fields switch half-way.
        let base = if t < 0.5 { *self } else { *next };
        PlayerState {
            position: lerp3(self.position, next.position, t),
            velocity: lerp3(self.velocity, next.velocity, t),
            heading: lerp_angle(self.heading, next.heading, t),
            anim: crate::wire::Anim { move_blend: self.anim.move_blend + (next.anim.move_blend - self.anim.move_blend) * t, ..base.anim },
            ..base
        }
    }

    fn extrapolate(&self, secs: f32) -> Self {
        PlayerState { position: advance(self.position, self.velocity, secs), ..*self }
    }
}

impl Snapshot for VehicleState {
    fn time_ms(&self) -> u32 {
        self.time_ms
    }

    fn lerp(&self, next: &Self, t: f32) -> Self {
        let base = if t < 0.5 { *self } else { *next };
        VehicleState {
            position: lerp3(self.position, next.position, t),
            rotation: nlerp(self.rotation, next.rotation, t),
            velocity: lerp3(self.velocity, next.velocity, t),
            angular_velocity: lerp3(self.angular_velocity, next.angular_velocity, t),
            steer: self.steer + (next.steer - self.steer) * t,
            throttle: self.throttle + (next.throttle - self.throttle) * t,
            brake: self.brake + (next.brake - self.brake) * t,
            ..base
        }
    }

    fn extrapolate(&self, secs: f32) -> Self {
        VehicleState { position: advance(self.position, self.velocity, secs), ..*self }
    }
}

/// The most snapshots a buffer keeps.
const CAPACITY: usize = 32;

/// The snapshots of one remote entity, and the state to show for a moment.
///
/// Times: `now` is the receiver's own clock in seconds (any origin, rising).
/// The sender's millisecond clock is unwrapped and mapped onto it by an
/// offset that follows the fastest delivery seen, drifting slowly up so a
/// clock difference that grows is followed too.
#[derive(Debug, Clone)]
pub struct SnapshotBuffer<T> {
    samples: VecDeque<(f64, T)>,
    delay: f64,
    max_extrapolation: f64,
    /// The last sender time seen: unwrapped seconds and the raw value.
    last: Option<(f64, u32)>,
    /// Receiver time minus sender time, seconds.
    offset: Option<f64>,
}

impl<T: Snapshot> Default for SnapshotBuffer<T> {
    fn default() -> Self {
        SnapshotBuffer::new(DEFAULT_DELAY, DEFAULT_MAX_EXTRAPOLATION)
    }
}

impl<T: Snapshot> SnapshotBuffer<T> {
    pub fn new(delay: Duration, max_extrapolation: Duration) -> SnapshotBuffer<T> {
        SnapshotBuffer {
            samples: VecDeque::with_capacity(CAPACITY),
            delay: delay.as_secs_f64(),
            max_extrapolation: max_extrapolation.as_secs_f64(),
            last: None,
            offset: None,
        }
    }

    /// Takes a snapshot that arrived at `now`. One older than the newest
    /// is dropped (it came out of order): `false`.
    pub fn push(&mut self, now: f64, sample: T) -> bool {
        let raw = sample.time_ms();
        let remote = match self.last {
            None => f64::from(raw) / 1000.0,
            Some((secs, last_raw)) => {
                let step = raw.wrapping_sub(last_raw) as i32;
                if step <= 0 {
                    return false;
                }
                secs + f64::from(step) / 1000.0
            }
        };
        self.last = Some((remote, raw));
        let seen = now - remote;
        self.offset = Some(match self.offset {
            None => seen,
            Some(off) if seen < off => seen,
            Some(off) => off + (seen - off) * 0.02,
        });
        if self.samples.len() == CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back((remote, sample));
        true
    }

    /// Whether nothing has arrived yet.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The newest snapshot as it came.
    pub fn latest(&self) -> Option<&T> {
        self.samples.back().map(|(_, s)| s)
    }

    /// The state to show at `now`.
    pub fn sample(&self, now: f64) -> Option<T> {
        let offset = self.offset?;
        let at = now - offset - self.delay;
        let (first_t, first) = self.samples.front()?;
        if at <= *first_t {
            return Some(first.clone());
        }
        for pair in self.samples.iter().collect::<Vec<_>>().windows(2) {
            let ((t0, a), (t1, b)) = (pair[0], pair[1]);
            if at <= *t1 {
                let t = ((at - t0) / (t1 - t0)).clamp(0.0, 1.0) as f32;
                return Some(a.lerp(b, t));
            }
        }
        let (last_t, last) = self.samples.back()?;
        let ahead = (at - last_t).min(self.max_extrapolation);
        Some(last.extrapolate(ahead as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Anim, Motion, PlayerId};

    fn at(time_ms: u32, x: f32, vx: f32) -> PlayerState {
        PlayerState {
            player: PlayerId(1),
            seq: time_ms,
            time_ms,
            position: [x, 0.0, 0.0],
            velocity: [vx, 0.0, 0.0],
            heading: 0.0,
            anim: Anim::default(),
            vehicle: None,
        }
    }

    #[test]
    fn the_send_clock_keeps_its_rate_and_does_not_queue() {
        let mut clock = SendClock::new(20);
        let frame = Duration::from_micros(16_667);
        let sends = (0..600).filter(|_| clock.due(frame)).count();
        assert!((199..=201).contains(&sends), "{sends} sends in 10 s at 20 Hz");
        // A 2 s hitch sends once, not forty times.
        let mut clock = SendClock::new(20);
        clock.due(frame);
        assert!(clock.due(Duration::from_secs(2)));
        assert!(!clock.due(Duration::from_millis(1)));
    }

    #[test]
    fn it_interpolates_one_delay_in_the_past() {
        let mut buf = SnapshotBuffer::new(Duration::from_millis(100), Duration::from_millis(250));
        // Sender clock starts at 5 s; packets take 30 ms.
        for i in 0..10u32 {
            let t = 5000 + i * 50;
            buf.push(f64::from(t) / 1000.0 + 0.03 + 100.0, at(t, i as f32, 20.0));
        }
        // Receiver time for sender time 5.300: 105.330; minus the delay: 5.200 → x = 4.
        let shown = buf.sample(105.33).unwrap();
        assert!((shown.position[0] - 4.0).abs() < 1e-3, "{shown:?}");
        let half = buf.sample(105.355).unwrap();
        assert!((half.position[0] - 4.5).abs() < 1e-3, "{half:?}");
    }

    #[test]
    fn it_extrapolates_a_limited_time_past_the_newest() {
        let mut buf = SnapshotBuffer::new(Duration::from_millis(100), Duration::from_millis(250));
        buf.push(10.0, at(0, 0.0, 10.0));
        buf.push(10.05, at(50, 0.5, 10.0));
        // 1 s after the newest: moved on 250 ms at 10 m/s, not 1 s.
        let shown = buf.sample(10.05 + 1.1).unwrap();
        assert!((shown.position[0] - 3.0).abs() < 1e-3, "{shown:?}");
    }

    #[test]
    fn out_of_order_snapshots_are_dropped_and_clocks_may_wrap() {
        let mut buf = SnapshotBuffer::default();
        assert!(buf.push(1.0, at(u32::MAX - 10, 0.0, 0.0)));
        assert!(buf.push(1.02, at(9, 1.0, 0.0)));
        assert!(!buf.push(1.03, at(u32::MAX - 5, 9.0, 0.0)));
        assert_eq!(buf.latest().unwrap().position[0], 1.0);
    }

    #[test]
    fn headings_turn_the_short_way() {
        let a = PlayerState { heading: 3.0, ..at(0, 0.0, 0.0) };
        let b = PlayerState { heading: -3.0, ..at(50, 0.0, 0.0) };
        let mid = a.lerp(&b, 0.5);
        assert!(mid.heading.abs() > 3.1, "{}", mid.heading);
    }

    #[test]
    fn discrete_fields_switch_half_way() {
        let a = PlayerState { anim: Anim { motion: Motion::Walk, ..Anim::default() }, ..at(0, 0.0, 0.0) };
        let b = PlayerState { anim: Anim { motion: Motion::Run, move_blend: 2.0, ..Anim::default() }, ..at(50, 0.0, 0.0) };
        assert_eq!(a.lerp(&b, 0.25).anim.motion, Motion::Walk);
        assert_eq!(a.lerp(&b, 0.75).anim.motion, Motion::Run);
        assert!((a.lerp(&b, 0.25).anim.move_blend - 0.5).abs() < 1e-6);
    }

    #[test]
    fn vehicle_rotation_blends_to_a_unit_quaternion() {
        let q = nlerp([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2], 0.5);
        let n: f32 = q.iter().map(|x| x * x).sum();
        assert!((n - 1.0).abs() < 1e-5);
        // The short way: the negated quaternion is the same rotation.
        let q2 = nlerp([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, -std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2], 0.5);
        for i in 0..4 {
            assert!((q[i] - q2[i]).abs() < 1e-5);
        }
    }
}
