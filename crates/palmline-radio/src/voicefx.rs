//! The spoken DJ's broadcast sound: a short chain over each line Piper
//! made (`crate::speech`), before it is kept as a WAV file, so that the
//! voice sounds like a presenter in a studio and not like a bare
//! text-to-speech file.
//!
//! In this order, one channel at the line's own rate:
//!
//! 1. **High pass** at [`HIGH_PASS_HZ`] (24 dB an octave): no rumble, no DC.
//! 2. **Low-mid cut** at [`LOW_MID_HZ`] and **presence lift** at
//!    [`PRESENCE_HZ`] (two peaking filters): less boom, clearer words.
//! 3. **Level**: the spoken parts brought to [`LEVEL_DB`] before the
//!    compressor, so that it works the same on a soft and a loud voice.
//! 4. **Compressor**: fast attack, [`RATIO`]:1 above [`THRESHOLD_DB`] with
//!    a soft knee: an even, close voice.
//! 5. **Soft saturation** (`tanh`, light): a little warmth on the peaks.
//! 6. **Room**: a tiny, short plate (four damped combs and two all-passes,
//!    about 0.15 s long), [`WET`] of it mixed in: very dry.
//! 7. **Loudness** to the station's ([`crate::gain::TARGET_LUFS`]), then a
//!    **limiter** with a short look-ahead holds every peak under
//!    [`CEILING_DB`]. The mixer's own gain (measured as for the songs, kept
//!    in `clips.tsv`) then has little left to do.
//!
//! Done once a line, when it is made, not while it plays: the mixer's
//! thread stays as light as before, the loudness kept for the line is that
//! of what is heard, and the F1 menu's preview plays the same file. Off
//! (`PALMLINE_RADIO_DJ_FX=0`, F1), the lines are kept as Piper made them;
//! the switch is part of a line's key, so either way has its own files.

use crate::gain::{TARGET_LUFS, db_to_gain};
use crate::loudness::Meter;

/// Counts up with each change of the chain below, so that lines made by an
/// older one are made again (it is part of a line's key).
pub const VERSION: u32 = 1;

pub const HIGH_PASS_HZ: f64 = 90.0;
pub const LOW_MID_HZ: f64 = 320.0;
pub const LOW_MID_DB: f64 = -2.5;
pub const PRESENCE_HZ: f64 = 3_200.0;
pub const PRESENCE_DB: f64 = 3.5;
/// The spoken parts' level going into the compressor, dBFS (RMS).
pub const LEVEL_DB: f32 = -20.0;
pub const THRESHOLD_DB: f32 = -26.0;
pub const RATIO: f32 = 3.5;
const KNEE_DB: f32 = 6.0;
const ATTACK_S: f32 = 0.002;
const RELEASE_S: f32 = 0.090;
/// `tanh(DRIVE * x) / DRIVE`: the same for small values, gently rounded peaks.
const DRIVE: f32 = 1.6;
/// The room's share of the sound (under a tenth: very dry).
pub const WET: f32 = 0.07;
/// The highest peak, dBFS.
pub const CEILING_DB: f32 = -1.0;
const LOOKAHEAD_S: f32 = 0.0015;
const LIMIT_RELEASE_S: f32 = 0.060;
/// The most the limiter's loss of loudness is made up, in dB.
const LIMIT_MAKEUP_DB: f32 = 6.0;
/// Silence added at the end for the room and the release to die away.
pub const TAIL_S: f32 = 0.15;

/// One biquad section (transposed direct form II, in f64: steady at low
/// frequencies and low rates). The RBJ cookbook's filters.
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn from(b: [f64; 3], a0: f64, a: [f64; 2]) -> Biquad {
        Biquad { b: b.map(|v| v / a0), a: a.map(|v| v / a0), z: [0.0; 2] }
    }

    fn high_pass(rate: f64, f0: f64, q: f64) -> Biquad {
        let w = std::f64::consts::TAU * f0 / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let b = [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0];
        Biquad::from(b, 1.0 + alpha, [-2.0 * cos, 1.0 - alpha])
    }

    fn peaking(rate: f64, f0: f64, q: f64, db: f64) -> Biquad {
        let a = 10f64.powf(db / 40.0);
        let w = std::f64::consts::TAU * f0 / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let b = [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a];
        Biquad::from(b, 1.0 + alpha / a, [-2.0 * cos, 1.0 - alpha / a])
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The equaliser: the high pass (two sections, Butterworth), the low-mid
/// cut and the presence lift (left out where the rate has no room for it).
fn equalise(samples: &mut [f32], rate: u32) {
    let r = rate as f64;
    let mut chain = vec![Biquad::high_pass(r, HIGH_PASS_HZ, 0.541_196), Biquad::high_pass(r, HIGH_PASS_HZ, 1.306_563)];
    chain.push(Biquad::peaking(r, LOW_MID_HZ, 1.0, LOW_MID_DB));
    if PRESENCE_HZ * 2.4 < r {
        chain.push(Biquad::peaking(r, PRESENCE_HZ, 0.8, PRESENCE_DB));
    }
    for x in samples.iter_mut() {
        let mut v = *x as f64;
        for f in &mut chain {
            v = f.run(v);
        }
        *x = v as f32;
    }
}

fn db(v: f32) -> f32 {
    20.0 * v.max(1e-9).log10()
}

/// The RMS of the spoken parts: the 20 ms blocks no more than 40 dB under
/// the loudest; `None` for silence.
fn spoken_rms(samples: &[f32], rate: u32) -> Option<f32> {
    let per = (rate as usize / 50).max(1);
    let blocks: Vec<f32> = samples.chunks(per).map(|c| c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).collect();
    let loudest = blocks.iter().copied().fold(0.0f32, f32::max);
    if loudest < 1e-12 {
        return None;
    }
    let floor = loudest * 1e-4;
    let (sum, n) = blocks.iter().filter(|&&b| b >= floor).fold((0.0f64, 0usize), |(s, n), &b| (s + b as f64, n + 1));
    Some(((sum / n.max(1) as f64) as f32).sqrt())
}

/// A coefficient for a one-pole smoother of `seconds` at `rate`.
fn coefficient(seconds: f32, rate: u32) -> f32 {
    (-1.0 / (seconds * rate as f32).max(1.0)).exp()
}

/// The compressor's gain change in dB for a level in dB (soft knee).
fn gain_change(level: f32) -> f32 {
    let over = level - THRESHOLD_DB;
    let slope = 1.0 / RATIO - 1.0;
    if 2.0 * over < -KNEE_DB {
        0.0
    } else if 2.0 * over > KNEE_DB {
        slope * over
    } else {
        let k = over + KNEE_DB / 2.0;
        slope * k * k / (2.0 * KNEE_DB)
    }
}

fn compress(samples: &mut [f32], rate: u32) {
    let (att, rel) = (coefficient(ATTACK_S, rate), coefficient(RELEASE_S, rate));
    let mut env = 0.0f32;
    for x in samples.iter_mut() {
        let a = x.abs();
        let c = if a > env { att } else { rel };
        env = c * env + (1.0 - c) * a;
        *x *= db_to_gain(gain_change(db(env)));
    }
}

fn saturate(samples: &mut [f32]) {
    for x in samples.iter_mut() {
        *x = (DRIVE * *x).tanh() / DRIVE;
    }
}

/// A damped feedback comb.
struct Comb {
    line: Vec<f32>,
    at: usize,
    feedback: f32,
    damp: f32,
    low: f32,
}

impl Comb {
    fn run(&mut self, x: f32) -> f32 {
        let out = self.line[self.at];
        self.low = out * (1.0 - self.damp) + self.low * self.damp;
        self.line[self.at] = x + self.low * self.feedback;
        self.at = (self.at + 1) % self.line.len();
        out
    }
}

struct AllPass {
    line: Vec<f32>,
    at: usize,
    gain: f32,
}

impl AllPass {
    fn run(&mut self, x: f32) -> f32 {
        let delayed = self.line[self.at];
        let v = x + delayed * self.gain;
        self.line[self.at] = v;
        self.at = (self.at + 1) % self.line.len();
        delayed - v * self.gain
    }
}

/// The tiny plate: [`WET`] of it mixed into the dry sound.
fn room(samples: &mut [f32], rate: u32) {
    let len = |s: f32| ((s * rate as f32) as usize).max(1);
    let mut combs: Vec<Comb> = [0.0113f32, 0.0137, 0.0163, 0.0191]
        .iter()
        .map(|&s| Comb { line: vec![0.0; len(s)], at: 0, feedback: 0.45, damp: 0.35, low: 0.0 })
        .collect();
    let mut passes: Vec<AllPass> = [0.0050f32, 0.0017].iter().map(|&s| AllPass { line: vec![0.0; len(s)], at: 0, gain: 0.5 }).collect();
    for x in samples.iter_mut() {
        let dry = *x;
        let mut wet = combs.iter_mut().map(|c| c.run(dry)).sum::<f32>() / 4.0;
        for p in &mut passes {
            wet = p.run(wet);
        }
        *x = (1.0 - WET) * dry + WET * wet;
    }
}

/// The integrated loudness of one channel, as the radio measures its files
/// (a mono file is heard on both sides).
pub fn loudness(samples: &[f32], rate: u32) -> f32 {
    let mut m = Meter::new(rate);
    for &x in samples {
        m.push(x, x);
    }
    m.integrated()
}

/// Holds every peak under [`CEILING_DB`]: the gain each sample needs, the
/// least of the next look-ahead's, averaged over the look-ahead (so it is
/// down before the peak, and smooth), and let back up over the release.
fn limit(samples: &mut [f32], rate: u32) {
    let ceiling = db_to_gain(CEILING_DB);
    let n = samples.len();
    let ahead = ((LOOKAHEAD_S * rate as f32) as usize).max(1);
    let need: Vec<f32> = samples.iter().map(|x| if x.abs() > ceiling { ceiling / x.abs() } else { 1.0 }).collect();
    // The least over [i, i + ahead]: a plain scan (the look-ahead is a few dozen samples).
    let hold: Vec<f32> = (0..n).map(|i| need[i..(i + ahead + 1).min(n)].iter().copied().fold(1.0, f32::min)).collect();
    let rel = coefficient(LIMIT_RELEASE_S, rate);
    let mut sum = 0.0f64;
    let mut g = 1.0f32;
    for i in 0..n {
        sum += hold[i] as f64;
        if i > ahead {
            sum -= hold[i - ahead - 1] as f64;
        }
        // Every value averaged is at most the gain the peaks ahead need, so the mean is too.
        let want = (sum / (i.min(ahead) + 1) as f64) as f32;
        g = if want < g { want } else { want + (g - want) * rel };
        samples[i] = (samples[i] * g).clamp(-ceiling, ceiling);
    }
}

/// The whole chain over a line (one channel at `rate`): what is kept and
/// heard. Silence stays silence; nothing comes out above [`CEILING_DB`].
pub fn process(input: &[f32], rate: u32) -> Vec<f32> {
    let mut s: Vec<f32> = input.iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect();
    if rate == 0 || s.is_empty() {
        return s;
    }
    s.extend(std::iter::repeat_n(0.0, (TAIL_S * rate as f32) as usize));
    equalise(&mut s, rate);
    let Some(rms) = spoken_rms(&s, rate) else { return vec![0.0; s.len()] };
    let pre = db_to_gain((LEVEL_DB - db(rms)).clamp(-12.0, 36.0));
    s.iter_mut().for_each(|x| *x *= pre);
    compress(&mut s, rate);
    saturate(&mut s);
    room(&mut s, rate);
    let lufs = loudness(&s, rate);
    if !lufs.is_finite() {
        limit(&mut s, rate);
        return s;
    }
    let g = db_to_gain((TARGET_LUFS - lufs).clamp(-20.0, 24.0));
    s.iter_mut().for_each(|x| *x *= g);
    // The limiter takes some loudness off the peaks: up again, at most
    // [`LIMIT_MAKEUP_DB`] in all, and limited anew.
    let mut extra = 0.0f32;
    loop {
        let mut out: Vec<f32> = s.iter().map(|x| x * db_to_gain(extra)).collect();
        limit(&mut out, rate);
        let short = TARGET_LUFS - loudness(&out, rate);
        if !short.is_finite() || short < 0.3 || extra >= LIMIT_MAKEUP_DB {
            return out;
        }
        extra = (extra + short).min(LIMIT_MAKEUP_DB);
    }
}

/// A 16-bit mono WAV file of `samples`, its rate given as `rate`.
pub fn wav_mono16(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut b = Vec::with_capacity(44 + data_len);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data_len as u32).to_le_bytes());
    for x in samples {
        let v = (x.clamp(-1.0, 1.0) * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 22_050;

    /// Speech-like test sound: a 140 Hz buzz with its overtones up to 5 kHz,
    /// in syllables (on and off four times a second) with short pauses.
    fn voice(seconds: f32, amp: f32, rate: u32) -> Vec<f32> {
        let n = (seconds * rate as f32) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let syllable = (std::f32::consts::TAU * 4.0 * t).sin().max(0.0);
                let gap = if (t % 1.0) > 0.8 { 0.0 } else { 1.0 };
                // Schroeder's phases: the overtones do not all peak at once, as in a voice.
                let buzz: f32 = (1..=35)
                    .map(|h| {
                        let h = h as f32;
                        (std::f32::consts::TAU * 140.0 * h * t + std::f32::consts::PI * h * h / 35.0).sin() / h
                    })
                    .sum();
                amp * syllable * gap * buzz / 2.5
            })
            .collect()
    }

    fn peak(s: &[f32]) -> f32 {
        s.iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    fn mean(s: &[f32]) -> f32 {
        s.iter().sum::<f32>() / s.len().max(1) as f32
    }

    /// The level of a sine of `hz` through the equaliser alone, in dB.
    fn through_eq(hz: f32) -> f32 {
        let n = RATE as usize;
        let mut s: Vec<f32> = (0..n).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin()).collect();
        equalise(&mut s, RATE);
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        db(rms(&s[n / 2..])) - db(0.5 / std::f32::consts::SQRT_2)
    }

    /// Soft and loud voices come out at the station's loudness, within a dB
    /// and a half, never above the ceiling, without DC.
    #[test]
    fn soft_and_loud_lines_come_out_alike() {
        for amp in [0.02f32, 0.1, 0.5, 1.0, 3.0] {
            let out = process(&voice(3.0, amp, RATE), RATE);
            let lufs = loudness(&out, RATE);
            assert!((lufs - TARGET_LUFS).abs() < 1.5, "amp {amp}: {lufs} LUFS");
            assert!(peak(&out) <= db_to_gain(CEILING_DB) + 1e-6, "amp {amp}: peak {}", peak(&out));
            assert!(out.iter().all(|x| x.is_finite()));
        }
    }

    /// A line with a strong DC offset and rumble loses both.
    #[test]
    fn dc_and_rumble_are_taken_out() {
        let v = voice(3.0, 0.3, RATE);
        let with: Vec<f32> = v.iter().enumerate().map(|(i, x)| x + 0.3 + 0.2 * (std::f32::consts::TAU * 20.0 * i as f32 / RATE as f32).sin()).collect();
        let out = process(&with, RATE);
        assert!(mean(&out).abs() < 1e-3, "DC {}", mean(&out));
        assert!(through_eq(30.0) < -20.0, "30 Hz: {} dB", through_eq(30.0));
        assert!(through_eq(90.0) < -2.0 && through_eq(90.0) > -4.5, "90 Hz: {} dB", through_eq(90.0));
    }

    /// The presence band comes up, the low mids go down, the rest stays.
    #[test]
    fn the_equaliser_lifts_presence_and_cuts_low_mids() {
        let (presence, low_mid, mid) = (through_eq(3_200.0), through_eq(320.0), through_eq(1_000.0));
        assert!((presence - 3.5).abs() < 0.5, "3.2 kHz: {presence}");
        assert!((low_mid + 2.5).abs() < 0.5, "320 Hz: {low_mid}");
        assert!(mid.abs() < 1.2, "1 kHz: {mid}");
        // At a low rate without room for the presence band, no lift and no harm.
        let mut s = voice(1.0, 0.3, 6_000);
        equalise(&mut s, 6_000);
        assert!(s.iter().all(|x| x.is_finite()));
    }

    /// Silence, nothing, and broken samples: no noise made, no NaN.
    #[test]
    fn silence_stays_silence() {
        let out = process(&vec![0.0; RATE as usize], RATE);
        assert!(out.iter().all(|&x| x == 0.0));
        assert!(process(&[], RATE).is_empty());
        let mut v = voice(1.0, 0.3, RATE);
        v[100] = f32::NAN;
        v[200] = f32::INFINITY;
        assert!(process(&v, RATE).iter().all(|x| x.is_finite()));
        assert_eq!(process(&[0.5, 0.5], 0), vec![0.5, 0.5], "no rate: left as it is");
    }

    /// The compressor narrows the range: a steady tone 12 dB softer comes
    /// out about 12 / ratio dB softer, both above the threshold; so does
    /// a voice through the whole chain (by less than half).
    #[test]
    fn the_compressor_evens_the_voice() {
        let tone = |amp: f32| -> Vec<f32> { (0..RATE as usize).map(|i| amp * (std::f32::consts::TAU * 500.0 * i as f32 / RATE as f32).sin()).collect() };
        let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
        let (mut loud, mut soft) = (tone(0.5), tone(0.5 * db_to_gain(-12.0)));
        compress(&mut loud, RATE);
        compress(&mut soft, RATE);
        let tail = RATE as usize / 2;
        let drop = db(rms(&loud[tail..])) - db(rms(&soft[tail..]));
        assert!((drop - 12.0 / RATIO).abs() < 1.0, "{drop} dB");
        let mut v = voice(4.0, 0.5, RATE);
        let half = v.len() / 2;
        for x in &mut v[half..] {
            *x *= db_to_gain(-12.0);
        }
        let out = process(&v, RATE);
        let drop = db(rms(&out[..half])) - db(rms(&out[half..2 * half]));
        assert!(drop > 0.0 && drop < 6.0, "{drop} dB");
        assert!((gain_change(THRESHOLD_DB - 10.0)).abs() < 1e-6);
        assert!((gain_change(THRESHOLD_DB + 20.0) - 20.0 * (1.0 / RATIO - 1.0)).abs() < 1e-4);
    }

    /// The room is dry: after a click, what rings on is a small part, and
    /// gone within the tail.
    #[test]
    fn the_room_is_short_and_dry() {
        let mut s = vec![0.0f32; RATE as usize];
        s[0] = 1.0;
        room(&mut s, RATE);
        assert!((s[0] - (1.0 - WET)).abs() < 1e-6);
        let ring: f32 = s[1..].iter().map(|x| x * x).sum();
        assert!(ring < 0.01, "{ring}");
        let late = (TAIL_S * RATE as f32) as usize * 2;
        assert!(s[late..].iter().all(|x| x.abs() < 1e-4), "rings on after {} s", 2.0 * TAIL_S);
    }

    /// The limiter holds a full-scale burst under its ceiling and leaves
    /// quiet parts alone.
    #[test]
    fn the_limiter_holds_the_ceiling() {
        let mut s: Vec<f32> = (0..RATE as usize).map(|i| if i % 50 < 2 { 4.0 } else { 0.1 }).collect();
        limit(&mut s, RATE);
        assert!(peak(&s) <= db_to_gain(CEILING_DB) + 1e-6);
        let mut quiet = vec![0.2f32; 1000];
        limit(&mut quiet, RATE);
        assert!(quiet.iter().all(|&x| (x - 0.2).abs() < 1e-6));
    }

    #[test]
    fn the_wav_file_is_what_was_given() {
        let b = wav_mono16(&[0.0, 0.5, -1.0, 2.0], 22_712);
        assert_eq!(&b[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 22_712);
        assert_eq!(b.len(), 44 + 8);
        let v: Vec<i16> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(v, [0, 16384, -32768, 32767]);
    }
}
