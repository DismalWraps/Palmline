//! A file's loudness as ITU-R BS.1770 measures it: the K-weighting filter
//! (a high shelf, then a high pass) at the file's own rate, the mean square
//! over 400 ms blocks a quarter apart, and the integrated value over the
//! blocks above the absolute gate (-70 LUFS) and the relative one (10 LU
//! under the mean of those). Two channels, each weighted 1.

/// One biquad section (direct form I).
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x0: f64) -> f64 {
        let y0 = self.b[0] * x0 + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x0, self.x[0]];
        self.y = [y0, self.y[0]];
        y0
    }
}

/// The two K-weighting stages at `rate`: their `b` and `a` (with `a0` 1
/// left out), from the filters' analogue specifications.
fn k_weighting(rate: f64) -> [([f64; 3], [f64; 2]); 2] {
    use std::f64::consts::PI;
    // The high shelf.
    let (f0, g, q) = (1_681.974_450_955_533, 3.999_843_853_973_347, 0.707_175_236_955_419_6);
    let k = (PI * f0 / rate).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = (
        [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    );
    // The high pass.
    let (f0, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
    let k = (PI * f0 / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    let pass = ([1.0, -2.0, 1.0], [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]);
    [shelf, pass]
}

/// Measures one file as its frames come.
#[derive(Debug, Clone)]
pub struct Meter {
    filters: [[Biquad; 2]; 2],
    /// Frames in a 100 ms step.
    step: usize,
    in_step: usize,
    sum: f64,
    /// The mean square of each 100 ms step so far.
    steps: Vec<f64>,
    frames: u64,
}

impl Meter {
    pub fn new(rate: u32) -> Meter {
        let [shelf, pass] = k_weighting(rate as f64);
        let stage = |(b, a): ([f64; 3], [f64; 2])| Biquad { b, a, x: [0.0; 2], y: [0.0; 2] };
        let chain = [stage(shelf), stage(pass)];
        Meter { filters: [chain, chain], step: (rate as usize / 10).max(1), in_step: 0, sum: 0.0, steps: Vec::new(), frames: 0 }
    }

    /// One frame of the two channels.
    pub fn push(&mut self, left: f32, right: f32) {
        let mut energy = 0.0;
        for (ch, x) in [left, right].into_iter().enumerate() {
            let [s, p] = &mut self.filters[ch];
            let y = p.run(s.run(x as f64));
            energy += y * y;
        }
        self.sum += energy;
        self.in_step += 1;
        self.frames += 1;
        if self.in_step == self.step {
            self.steps.push(self.sum / self.step as f64);
            self.sum = 0.0;
            self.in_step = 0;
        }
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// The integrated loudness in LUFS; minus infinity for silence or a
    /// file shorter than one block.
    pub fn integrated(&self) -> f32 {
        let blocks: Vec<f64> = self.steps.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect();
        let lufs = |z: f64| -0.691 + 10.0 * z.log10();
        let above = |gate: f64| blocks.iter().copied().filter(move |&z| lufs(z) > gate);
        let mean = |it: &mut dyn Iterator<Item = f64>| {
            let (mut sum, mut n) = (0.0, 0usize);
            for z in it {
                sum += z;
                n += 1;
            }
            (n > 0).then(|| sum / n as f64)
        };
        let Some(first) = mean(&mut above(-70.0)) else { return f32::NEG_INFINITY };
        let relative = lufs(first) - 10.0;
        let gate = relative.max(-70.0);
        mean(&mut above(gate)).map_or(f32::NEG_INFINITY, |z| lufs(z) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_matches_the_standards_coefficients_at_48_khz() {
        let [(b1, a1), (b2, a2)] = k_weighting(48_000.0);
        let near = |x: f64, y: f64| (x - y).abs() < 1e-8;
        assert!(near(b1[0], 1.535_124_859_586_97) && near(b1[1], -2.691_696_189_406_38) && near(b1[2], 1.198_392_810_852_85));
        assert!(near(a1[0], -1.690_659_293_182_41) && near(a1[1], 0.732_480_774_215_85));
        assert_eq!(b2, [1.0, -2.0, 1.0]);
        assert!(near(a2[0], -1.990_047_454_833_98) && near(a2[1], 0.990_072_250_366_21));
    }

    fn sine(rate: u32, freq: f32, amp: f32, seconds: f32, both: bool) -> Meter {
        let mut m = Meter::new(rate);
        for i in 0..(rate as f32 * seconds) as usize {
            let x = amp * (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin();
            m.push(x, if both { x } else { 0.0 });
        }
        m
    }

    /// The standard's own check: a full-scale 1 kHz sine in one channel is
    /// -3.01 LUFS; in both, 0.
    #[test]
    fn a_full_scale_sine_reads_as_the_standard_says() {
        let one = sine(48_000, 997.0, 1.0, 5.0, false).integrated();
        assert!((one + 3.01).abs() < 0.05, "{one}");
        let both = sine(48_000, 997.0, 1.0, 5.0, true).integrated();
        assert!(both.abs() < 0.05, "{both}");
        // At 44.1 kHz the filter is made for that rate: the same reading.
        let cd = sine(44_100, 997.0, 1.0, 5.0, true).integrated();
        assert!(cd.abs() < 0.05, "{cd}");
        // 20 dB down reads 20 dB down.
        let low = sine(48_000, 997.0, 0.1, 5.0, true).integrated();
        assert!((low + 20.0).abs() < 0.05, "{low}");
    }

    #[test]
    fn silence_has_no_loudness_and_is_gated_out() {
        let mut m = Meter::new(48_000);
        for _ in 0..48_000 * 2 {
            m.push(0.0, 0.0);
        }
        assert_eq!(m.integrated(), f32::NEG_INFINITY);
        // Half silence does not pull a sine's loudness down.
        let mut m = sine(48_000, 997.0, 1.0, 5.0, true);
        for _ in 0..48_000 * 5 {
            m.push(0.0, 0.0);
        }
        assert!(m.integrated().abs() < 0.2, "{}", m.integrated());
    }
}
