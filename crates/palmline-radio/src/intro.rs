//! Where a song's intro leaves room for the DJ: the seconds from its start
//! before the singing (or the main part) comes in, found by a rough measure
//! of its sound, so that an intro line can be spoken over them.
//!
//! The song's first [`LOOKED_AT`] seconds are taken as one channel at the
//! file's own rate. Two levels are followed in 50 ms steps: the whole sound,
//! and the band where voices are (about 300 Hz to 3.4 kHz). The intro ends
//! at the first moment where the voice band comes up by at least
//! [`RISE_DB`] over everything before it and stays up, and its share of the
//! whole sound grows too (a voice coming in, not only the drums getting
//! louder). The window is the time from the start to a little before that
//! moment; shorter than [`SHORTEST`], or no such moment: no window, and the
//! DJ speaks between the songs instead.
//!
//! Rough on purpose: it never has to find the vocals exactly, only a stretch
//! that is clearly quieter in the voice band than what follows. Kept in the
//! speech cache (`crate::speech`), measured once a song.

/// Seconds of a song looked at.
pub const LOOKED_AT: f32 = 45.0;
/// The shortest window worth speaking over, in seconds.
pub const SHORTEST: f32 = 3.0;
/// How far the voice band must come up, in dB.
pub const RISE_DB: f32 = 6.0;
/// How much its share of the whole must grow, in dB.
const SHARE_DB: f32 = 1.0;
/// The step the levels are followed in, in seconds.
const STEP: f32 = 0.05;
/// What comes after a candidate moment is judged over this long.
const AFTER: f32 = 3.0;
/// The intro is looked for from this far in (the first moments are often a
/// fade or a single hit) up to this far.
const FROM: f32 = 0.5;
const UNTIL: f32 = 30.0;
/// The window ends this far before the voice comes in.
const MARGIN: f32 = 0.4;

/// One biquad section (direct form I), as in `crate::loudness`.
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Biquad {
    /// The RBJ cookbook's high pass (`high`) or low pass at `f0` Hz, Q 0.707.
    fn new(rate: f32, f0: f32, high: bool) -> Biquad {
        let w = std::f32::consts::TAU * f0 / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b = if high {
            [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0]
        } else {
            [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0]
        };
        Biquad { b: b.map(|v| v / a0), a: [-2.0 * cos / a0, (1.0 - alpha) / a0], x: [0.0; 2], y: [0.0; 2] }
    }

    fn run(&mut self, x0: f32) -> f32 {
        let y0 = self.b[0] * x0 + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x0, self.x[0]];
        self.y = [y0, self.y[0]];
        y0
    }
}

/// The intro window of a song's start: `samples` (one channel) at `rate`.
/// `Some(end)`: from the song's start to `end` seconds the voice band is
/// clearly quieter than after; `None`: no clear window.
pub fn window(samples: &[f32], rate: u32) -> Option<f32> {
    if rate == 0 {
        return None;
    }
    let (band, whole) = levels(samples, rate);
    let n = band.len();
    let step_of = |s: f32| (s / STEP).round() as usize;
    let (from, after) = (step_of(FROM), step_of(AFTER));
    let first = step_of(SHORTEST + MARGIN);
    let last = step_of(UNTIL).min(n.saturating_sub(after));
    // Sums so far, for the mean over any span.
    let sums = |v: &[f32]| {
        let mut s = vec![0.0f64; v.len() + 1];
        for (i, x) in v.iter().enumerate() {
            s[i + 1] = s[i] + *x as f64;
        }
        s
    };
    let (sb, sw) = (sums(&band), sums(&whole));
    let mean_db = |s: &[f64], a: usize, b: usize| db(((s[b] - s[a]) / (b - a).max(1) as f64) as f32);
    for t in first..last {
        let before_band = mean_db(&sb, from, t);
        let after_band = mean_db(&sb, t, t + after);
        if after_band - before_band < RISE_DB {
            continue;
        }
        let share_before = before_band - mean_db(&sw, from, t);
        let share_after = after_band - mean_db(&sw, t, t + after);
        if share_after - share_before < SHARE_DB {
            continue;
        }
        // Stays up: every second after it is above the level before by half the rise.
        let stays = (0..3).all(|k| mean_db(&sb, t + k * after / 3, t + (k + 1) * after / 3) >= before_band + RISE_DB / 2.0);
        if !stays {
            continue;
        }
        // Where exactly it comes in: the first step from a second before on
        // whose quarter second is above the level before by half the rise.
        let quarter = step_of(0.25);
        let onset = (t.saturating_sub(step_of(1.0)).max(from)..t + after)
            .find(|&i| i + quarter <= n && mean_db(&sb, i, i + quarter) >= before_band + RISE_DB / 2.0)
            .unwrap_or(t);
        let end = onset as f32 * STEP - MARGIN;
        return (end >= SHORTEST).then_some(end);
    }
    None
}

/// The mean square of the voice band and of the whole sound, a value a step.
fn levels(samples: &[f32], rate: u32) -> (Vec<f32>, Vec<f32>) {
    let r = rate as f32;
    let mut hp = Biquad::new(r, 300.0, true);
    let mut lp = Biquad::new(r, 3_400.0, false);
    let per = ((r * STEP) as usize).max(1);
    let mut band = Vec::with_capacity(samples.len() / per + 1);
    let mut whole = Vec::with_capacity(samples.len() / per + 1);
    for chunk in samples.chunks(per) {
        let (mut b, mut w) = (0.0f32, 0.0f32);
        for &x in chunk {
            let v = lp.run(hp.run(x));
            b += v * v;
            w += x * x;
        }
        if chunk.len() == per {
            band.push(b / per as f32);
            whole.push(w / per as f32);
        }
    }
    (band, whole)
}

/// A mean square in dB (with a floor far below anything heard).
fn db(mean_square: f32) -> f32 {
    10.0 * (mean_square.max(1e-12)).log10()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: u32 = 22_050;

    /// A test song: `intro` seconds of a low bass tone and soft noise, then
    /// `rest` seconds where a "voice" comes in (a 1.2 kHz tone that comes and
    /// goes four times a second, like syllables), the bass going on.
    pub(crate) fn song(intro: f32, rest: f32, rate: u32) -> Vec<f32> {
        let n = ((intro + rest) * rate as f32) as usize;
        let mut noise = 12345u32;
        (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (noise >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                let bass = 0.3 * (std::f32::consts::TAU * 70.0 * t).sin();
                let mut x = bass + 0.01 * hiss;
                if t >= intro {
                    let syllables = 0.5 + 0.5 * (std::f32::consts::TAU * 4.0 * t).sin();
                    x += 0.25 * syllables * (std::f32::consts::TAU * 1_200.0 * t).sin();
                }
                x
            })
            .collect()
    }

    #[test]
    fn the_window_ends_before_the_voice_comes_in() {
        for intro in [5.0f32, 9.0, 14.0, 22.0] {
            let end = window(&song(intro, 12.0, RATE), RATE).unwrap_or_else(|| panic!("intro {intro}: no window"));
            assert!(end < intro && end > intro - 1.2, "intro {intro}: window to {end}");
        }
        // At another rate too.
        let end = window(&song(8.0, 10.0, 44_100), 44_100).unwrap();
        assert!(end < 8.0 && end > 6.8, "{end}");
    }

    #[test]
    fn no_clear_window_no_window() {
        // The voice from the start.
        assert_eq!(window(&song(0.0, 20.0, RATE), RATE), None);
        // Too short an intro.
        assert_eq!(window(&song(2.0, 15.0, RATE), RATE), None);
        // No voice ever: the bass alone.
        assert_eq!(window(&song(40.0, 0.0, RATE), RATE), None);
        // Silence, and nothing at all.
        assert_eq!(window(&vec![0.0; RATE as usize * 20], RATE), None);
        assert_eq!(window(&[], RATE), None);
        assert_eq!(window(&[0.1; 100], 0), None);
    }

    /// Only louder, the same sound (the bass getting louder): no voice came in.
    #[test]
    fn louder_bass_is_no_voice() {
        let mut s = song(40.0, 0.0, RATE);
        let from = 8 * RATE as usize;
        for x in &mut s[from..] {
            *x *= 4.0;
        }
        assert_eq!(window(&s, RATE), None);
    }
}
