//! The levels the mixer multiplies by: fades, crossfades, the DJ's ducking,
//! the volume.
//!
//! A [`Fader`] moves a level in a straight line to a target over a given
//! time, one step a frame. What is heard of a fading voice is that level
//! through [`equal_power`], so that two voices crossfading (one going up as
//! the other goes down over the same time) keep the loudness of one.

use std::f32::consts::FRAC_PI_2;

/// Frames a second: everything is mixed at 48 kHz.
pub const RATE: u32 = 48_000;

/// Crossfade between two songs (equal-power, see [`equal_power`]): every
/// song change, in every order the songs come in.
pub const CROSSFADE: f32 = 3.0;
/// Fade in and out when the radio starts, stops, pauses or changes station.
pub const FADE: f32 = 0.3;
/// How far a song goes down under the DJ's voice, and how fast.
pub const DUCK_DB: f32 = -9.0;
pub const DUCK_DOWN: f32 = 0.25;
pub const DUCK_UP: f32 = 0.6;
/// The loudness every song is brought to.
pub const TARGET_LUFS: f32 = -14.0;
/// The most a quiet file is raised and a loud one lowered.
pub const MOST_UP_DB: f32 = 6.0;
pub const MOST_DOWN_DB: f32 = -20.0;

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The gain that brings a file of `lufs` to [`TARGET_LUFS`], within limits.
pub fn loudness_gain_db(lufs: f32) -> f32 {
    if !lufs.is_finite() {
        return 0.0;
    }
    (TARGET_LUFS - lufs).clamp(MOST_DOWN_DB, MOST_UP_DB)
}

/// The gain of a ReplayGain track gain (made for a reference of -18 LUFS)
/// at [`TARGET_LUFS`], within the same limits.
pub fn replaygain_db(track_gain_db: f32) -> f32 {
    if !track_gain_db.is_finite() {
        return 0.0;
    }
    (track_gain_db + (TARGET_LUFS + 18.0)).clamp(MOST_DOWN_DB, MOST_UP_DB)
}

/// A ReplayGain tag's value (`-7.32 dB`) in dB.
pub fn parse_replaygain(text: &str) -> Option<f32> {
    let t = text.trim();
    let t = t.strip_suffix("dB").or_else(|| t.strip_suffix("db")).unwrap_or(t).trim();
    t.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The volume (0 to 100) as a gain: its square, so that the steps sound
/// even (70 is about -6 dB).
pub fn volume_gain(percent: u32) -> f32 {
    let v = percent.min(100) as f32 / 100.0;
    v * v
}

/// The equal-power curve: a level of 0 to 1 as heard.
pub fn equal_power(level: f32) -> f32 {
    (level.clamp(0.0, 1.0) * FRAC_PI_2).sin()
}

/// A level moving in a straight line to its target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fader {
    pub value: f32,
    target: f32,
    step: f32,
}

impl Fader {
    pub fn at(value: f32) -> Fader {
        Fader { value, target: value, step: 0.0 }
    }

    /// Goes to `target` in `seconds` (at once for 0).
    pub fn to(&mut self, target: f32, seconds: f32) {
        self.target = target;
        let frames = seconds * RATE as f32;
        self.step = if frames < 1.0 { f32::INFINITY } else { (target - self.value).abs() / frames };
        if self.step == 0.0 {
            self.value = target;
        }
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// Whether it stands at its target.
    pub fn still(&self) -> bool {
        self.value == self.target
    }

    /// The level for the next frame.
    pub fn step(&mut self) -> f32 {
        if self.value < self.target {
            self.value = (self.value + self.step).min(self.target);
        } else if self.value > self.target {
            self.value = (self.value - self.step).max(self.target);
        }
        self.value
    }
}

/// Keeps a mixed sample inside the output's range: straight up to 0.8,
/// then bent smoothly towards 1, never over.
pub fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let over = (a - KNEE) / (1.0 - KNEE);
    let bent = KNEE + (1.0 - KNEE) * (over / (1.0 + over));
    bent.copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(seconds: f32) -> usize {
        (seconds * RATE as f32).round() as usize
    }

    #[test]
    fn a_fade_takes_its_time_and_stops_at_its_target() {
        let mut f = Fader::at(0.0);
        f.to(1.0, FADE);
        let n = frames(FADE);
        let mut last = 0.0;
        for _ in 0..n - 1 {
            let v = f.step();
            assert!(v >= last && v < 1.0);
            last = v;
        }
        assert!((f.step() - 1.0).abs() < 1e-3);
        for _ in 0..10 {
            f.step();
        }
        assert_eq!(f.value, 1.0);
        assert!(f.still());
        f.to(0.0, 0.0);
        assert_eq!(f.step(), 0.0, "at once");
    }

    #[test]
    fn a_crossfade_keeps_the_power_of_one_song() {
        let mut out = Fader::at(1.0);
        let mut inn = Fader::at(0.0);
        out.to(0.0, CROSSFADE);
        inn.to(1.0, CROSSFADE);
        for i in 0..frames(CROSSFADE) {
            let (a, b) = (equal_power(out.step()), equal_power(inn.step()));
            let power = a * a + b * b;
            // Within 0.02 dB: the two levels step in f32 over 144 000 frames.
            assert!((power - 1.0).abs() < 5e-3, "frame {i}: {power}");
        }
        assert!(equal_power(out.value) < 1e-3 && (equal_power(inn.value) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_dj_ducks_the_song_by_nine_db() {
        let duck = db_to_gain(DUCK_DB);
        assert!((duck - 0.3548).abs() < 1e-3);
        let mut f = Fader::at(1.0);
        f.to(duck, DUCK_DOWN);
        for _ in 0..frames(DUCK_DOWN) + 2 {
            f.step();
        }
        assert!((f.value - duck).abs() < 1e-6);
        f.to(1.0, DUCK_UP);
        let half = frames(DUCK_UP) / 2;
        for _ in 0..half {
            f.step();
        }
        assert!((f.value - (duck + 1.0) / 2.0).abs() < 1e-2, "half way up: {}", f.value);
    }

    #[test]
    fn loudness_and_replaygain_meet_the_target() {
        assert_eq!(loudness_gain_db(-14.0), 0.0);
        assert_eq!(loudness_gain_db(-8.0), -6.0);
        assert_eq!(loudness_gain_db(-30.0), MOST_UP_DB);
        assert_eq!(loudness_gain_db(f32::NEG_INFINITY), 0.0);
        // ReplayGain 2 aims at -18 LUFS: a song it lowers by 6 dB is at -12.
        assert_eq!(replaygain_db(-6.0), -2.0);
        assert_eq!(parse_replaygain("-7.32 dB"), Some(-7.32));
        assert_eq!(parse_replaygain("+1.5"), Some(1.5));
        assert_eq!(parse_replaygain("loud"), None);
    }

    #[test]
    fn the_volume_is_squared_and_capped() {
        assert_eq!(volume_gain(100), 1.0);
        assert_eq!(volume_gain(0), 0.0);
        assert!((volume_gain(70) - 0.49).abs() < 1e-6);
        assert_eq!(volume_gain(250), 1.0);
    }

    #[test]
    fn clipping_is_soft_and_never_over_one() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.8), -0.8);
        for x in [0.9f32, 1.0, 2.0, 50.0, -3.0] {
            let y = soft_clip(x);
            assert!(y.abs() < 1.0 && y.signum() == x.signum(), "{x} -> {y}");
        }
        assert!(soft_clip(0.81) > 0.8 && soft_clip(1.5) > soft_clip(1.2));
    }
}
