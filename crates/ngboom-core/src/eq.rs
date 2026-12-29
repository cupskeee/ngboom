//! Graphic equalizer.
//!
//! Each band is a peaking filter in the trapezoidal state-variable form (A. Simper,
//! "Solving the continuous SVF equations using trapezoidal integration", 2013). Its steady-state
//! response equals the Audio EQ Cookbook peaking biquad (R. Bristow-Johnson), but it keeps its
//! precision at 20 Hz with high sample rates and stays stable while the gain moves.
//!
//! Neighbouring bands overlap, so slider values are not used as filter gains directly.
//! `Bank::solve` finds the filter gains whose combined response hits the sliders at each centre.
//!
//! Measured error at the centres, 44.1 to 192 kHz: at most 0.02 dB for all sliders at +20 dB,
//! +/-12 dB zigzags and random +/-12 dB curves. Beyond that a filter can hit `MAX_FILTER_DB`:
//! about 6 dB off for random +/-20 dB curves and 8.3 dB for a full +/-20 dB zigzag. With all
//! sliders at +6 dB the response between centres stays within 5.0 to 6.1 dB.
use crate::{EqLayout, MAX_BANDS, MAX_CHANNELS};

const TEN: [f32; 10] = [
    31.5, 63.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];
const THIRTY_ONE: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1_000.0, 1_250.0, 1_600.0, 2_000.0, 2_500.0, 3_150.0, 4_000.0, 5_000.0,
    6_300.0, 8_000.0, 10_000.0, 12_500.0, 16_000.0, 20_000.0,
];

/// Bands centred at or above this fraction of the sample rate are skipped.
const USABLE: f64 = 0.46;
const RAMP_SECONDS: f32 = 0.02;
const MAX_SLIDER_DB: f32 = 20.0;
/// Limit for a single filter. Leaves room to compensate for opposing neighbours.
const MAX_FILTER_DB: f64 = 30.0;
/// Filters quieter than this are switched off.
const NEGLIGIBLE_DB: f64 = 0.01;
const SOLVE_STEPS: usize = 6;
const SOLVE_TOLERANCE_DB: f64 = 0.02;
/// Samples beyond this (+180 dBFS) or NaN are treated as silence. Overlapping filters cannot add
/// up to the 580 dB still left below `f32::MAX`, so nothing downstream can overflow.
const MAX_INPUT: f32 = 1e9;
/// Frames per pass, so a pass stays in the L1 cache.
const BLOCK: usize = 512;

pub struct GraphicEq {
    channels: usize,
    ramp_frames: usize,
    ramp_left: usize,
    requested: (EqLayout, [f32; MAX_BANDS]),
    // Both banks run in series. A layout switch ramps one to flat and the other to its target.
    // With all sliders far from 0 this lifts bass for a moment (measured at 31.5 Hz: 11 dB with
    // all at -20 dB, 4 dB at -12 dB, 0.4 dB at +6 dB). A plain crossfade of the two outputs is no
    // better, because the new filters start empty; it would need about 200 ms of warm-up.
    ten: Bank<10>,
    thirty_one: Bank<31>,
}

impl GraphicEq {
    /// Caller guarantees a supported sample rate and channel count.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        Self {
            channels: channels.clamp(1, MAX_CHANNELS),
            ramp_frames: ((sample_rate * RAMP_SECONDS) as usize).max(1),
            ramp_left: 0,
            requested: (EqLayout::Ten, [0.0; MAX_BANDS]),
            ten: Bank::new(&TEN, 1.2, sample_rate),
            thirty_one: Bank::new(&THIRTY_ONE, 0.4, sample_rate),
        }
    }

    /// Real-time safe. New gains are reached smoothly, without clicks.
    pub fn set_gains(&mut self, layout: EqLayout, gains_db: &[f32; MAX_BANDS]) {
        let mut wanted = [0.0; MAX_BANDS];
        for (w, &g) in wanted.iter_mut().zip(gains_db).take(layout.band_count()) {
            if g.is_finite() {
                *w = g.clamp(-MAX_SLIDER_DB, MAX_SLIDER_DB);
            }
        }
        if self.requested == (layout, wanted) {
            return;
        }
        self.requested = (layout, wanted);
        self.ramp_left = self.ramp_frames;
        const FLAT: [f32; MAX_BANDS] = [0.0; MAX_BANDS];
        let (ten, thirty_one) = match layout {
            EqLayout::Ten => (&wanted, &FLAT),
            EqLayout::ThirtyOne => (&FLAT, &wanted),
        };
        self.ten.retarget(ten, self.ramp_frames);
        self.thirty_one.retarget(thirty_one, self.ramp_frames);
    }

    /// Bit-exact passthrough while flat. A trailing partial frame is left untouched.
    pub fn process(&mut self, interleaved: &mut [f32]) {
        let whole = interleaved.len() - interleaved.len() % self.channels;
        let mut rest = &mut interleaved[..whole];
        while !rest.is_empty() && (self.ten.active || self.thirty_one.active) {
            let ramping = self.ramp_left > 0;
            let limit = if ramping { self.ramp_left } else { BLOCK };
            let frames = (rest.len() / self.channels).min(limit).min(BLOCK);
            let (block, tail) = rest.split_at_mut(frames * self.channels);
            rest = tail;
            for x in block.iter_mut() {
                // False for NaN too.
                let valid = x.abs() <= MAX_INPUT;
                *x = if valid { *x } else { 0.0 };
            }
            self.ten.process(block, self.channels, ramping);
            self.thirty_one.process(block, self.channels, ramping);
            if ramping {
                self.ramp_left -= frames;
                if self.ramp_left == 0 {
                    self.ten.settle();
                    self.thirty_one.settle();
                }
            }
        }
    }

    /// Clears filter memory and jumps to the latest gains.
    pub fn reset(&mut self) {
        self.ramp_left = 0;
        self.ten.reset();
        self.thirty_one.reset();
    }
}

/// Nominal centre frequencies in Hz for a layout.
pub fn band_frequencies(layout: EqLayout) -> &'static [f32] {
    match layout {
        EqLayout::Ten => &TEN,
        EqLayout::ThirtyOne => &THIRTY_ONE,
    }
}

/// The filters of one layout.
struct Bank<const N: usize> {
    bands: [Band; N],
    /// Bands below the usable Nyquist limit; the rest never run.
    usable: usize,
    /// Any band running or about to.
    active: bool,
    /// Inverse of the matrix "dB at centre i per dB of filter j".
    inverse: [[f32; N]; N],
}

impl<const N: usize> Bank<N> {
    fn new(centres: &[f32; N], octaves: f64, sample_rate: f32) -> Self {
        let fs = f64::from(sample_rate);
        let bands = centres.map(|f| Band::new(f64::from(f), octaves, fs));
        let usable = centres
            .iter()
            .take_while(|&&f| f64::from(f) < USABLE * fs)
            .count();
        Self {
            inverse: invert(&bands, usable),
            bands,
            usable,
            active: false,
        }
    }

    fn retarget(&mut self, sliders_db: &[f32], ramp_frames: usize) {
        let gains = self.solve(sliders_db);
        self.active = false;
        for (band, gain) in self.bands.iter_mut().zip(gains) {
            band.retarget(gain, ramp_frames as f64);
            self.active |= band.is_active();
        }
    }

    /// Filter gains in dB that make the combined response meet the sliders at every centre.
    /// The matrix alone would do if dB responses scaled with gain; they nearly do, so a few
    /// corrections against the true response remove the difference.
    fn solve(&self, sliders_db: &[f32]) -> [f64; N] {
        let mut gains = [0.0; N];
        let bands = &self.bands[..self.usable];
        for _ in 0..SOLVE_STEPS {
            let mut shapes = [(1.0, 1.0); N];
            for ((shape, band), &gain) in shapes.iter_mut().zip(bands).zip(&gains) {
                *shape = band.shape(gain);
            }
            let mut error = [0.0; N];
            let mut worst: f64 = 0.0;
            for ((e, at), &slider) in error.iter_mut().zip(bands).zip(sliders_db) {
                let (mut num, mut den) = (1.0, 1.0);
                for (band, &(boost, cut)) in bands.iter().zip(&shapes) {
                    let d = band.detune(at.g);
                    num *= d + boost;
                    den *= d + cut;
                }
                *e = f64::from(slider) - 10.0 * libm::log10(num / den);
                worst = worst.max(e.abs());
            }
            if worst < SOLVE_TOLERANCE_DB {
                break;
            }
            for (gain, row) in gains.iter_mut().zip(&self.inverse).take(self.usable) {
                let step: f64 = row.iter().zip(&error).map(|(&m, e)| f64::from(m) * e).sum();
                *gain = (*gain + step).clamp(-MAX_FILTER_DB, MAX_FILTER_DB);
            }
        }
        gains.map(|g| if g.abs() < NEGLIGIBLE_DB { 0.0 } else { g })
    }

    fn process(&mut self, block: &mut [f32], channels: usize, ramping: bool) {
        if !self.active {
            return;
        }
        for band in self.bands.iter_mut().filter(|b| b.is_active()) {
            // Fixed frame sizes let the compiler unroll the common cases.
            match channels {
                1 => band.process::<1>(block, ramping),
                2 => band.process::<2>(block, ramping),
                _ => band.process_any(block, channels, ramping),
            }
        }
    }

    fn settle(&mut self) {
        self.active = false;
        for band in &mut self.bands {
            band.settle();
            self.active |= band.is_active();
        }
    }

    fn reset(&mut self) {
        self.settle();
        for band in &mut self.bands {
            band.state = Default::default();
        }
    }
}

/// Gauss-Jordan elimination. The matrix is diagonally strong, so no pivoting is needed.
fn invert<const N: usize>(bands: &[Band; N], usable: usize) -> [[f32; N]; N] {
    const PROBE_DB: f64 = 6.0;
    let mut a = [[0.0; N]; N];
    let mut inv = [[0.0; N]; N];
    for i in 0..N {
        a[i][i] = 1.0;
        inv[i][i] = 1.0;
        if i < usable {
            for j in 0..usable {
                let (boost, cut) = bands[j].shape(PROBE_DB);
                let d = bands[j].detune(bands[i].g);
                a[i][j] = 10.0 * libm::log10((d + boost) / (d + cut)) / PROBE_DB;
            }
        }
    }
    for p in 0..N {
        let scale = 1.0 / a[p][p];
        for j in 0..N {
            a[p][j] *= scale;
            inv[p][j] *= scale;
        }
        for i in (0..N).filter(|&i| i != p) {
            let f = a[i][p];
            for j in 0..N {
                a[i][j] -= f * a[p][j];
                inv[i][j] -= f * inv[p][j];
            }
        }
    }
    inv.map(|row| row.map(|v| v as f32))
}

/// The part of a filter that depends on its gain.
#[derive(Clone, Copy, Default)]
struct Coeffs {
    a1: f64,
    /// Level of the band-pass signal added to the input; 0 means the filter is flat.
    mix: f64,
}

struct Band {
    /// Prewarped centre, tan(pi * f / fs).
    g: f64,
    q: f64,
    now: Coeffs,
    step: Coeffs,
    target: Coeffs,
    state: [[f64; 2]; MAX_CHANNELS],
}

impl Band {
    fn new(centre: f64, octaves: f64, fs: f64) -> Self {
        use core::f64::consts::PI;
        // Out-of-range centres get harmless values; `usable` keeps those bands off.
        let warp = |f: f64| libm::tan(PI * (f / fs).min(USABLE));
        let g = warp(centre);
        // The bilinear transform squeezes bands near Nyquist. Placing the lower half-gain edge
        // where the analogue filter has it keeps the side that is still audible in shape.
        let edge = warp(centre * libm::exp2(-octaves / 2.0)) / g;
        let mut band = Self {
            g,
            q: edge / (1.0 - edge * edge).max(1e-3),
            now: Coeffs::default(),
            step: Coeffs::default(),
            target: Coeffs::default(),
            state: Default::default(),
        };
        band.now = band.coeffs(0.0);
        band.target = band.now;
        band
    }

    fn coeffs(&self, gain_db: f64) -> Coeffs {
        let a = libm::pow(10.0, gain_db / 40.0);
        let k = 1.0 / (self.q * a);
        Coeffs {
            a1: 1.0 / (1.0 + self.g * (self.g + k)),
            mix: k * (a * a - 1.0),
        }
    }

    /// Power response at prewarped frequency `at` is `(d + boost) / (d + cut)`, d = `detune(at)`.
    fn shape(&self, gain_db: f64) -> (f64, f64) {
        let a2 = libm::pow(10.0, gain_db / 20.0);
        let q2 = self.q * self.q;
        (a2 / q2, 1.0 / (a2 * q2))
    }

    fn detune(&self, at: f64) -> f64 {
        let r = at / self.g;
        let d = r - 1.0 / r;
        d * d
    }

    fn is_active(&self) -> bool {
        self.now.mix != 0.0 || self.target.mix != 0.0
    }

    fn retarget(&mut self, gain_db: f64, ramp_frames: f64) {
        self.target = self.coeffs(gain_db);
        self.step = Coeffs {
            a1: (self.target.a1 - self.now.a1) / ramp_frames,
            mix: (self.target.mix - self.now.mix) / ramp_frames,
        };
    }

    fn settle(&mut self) {
        self.now = self.target;
        self.step = Coeffs::default();
        if !self.is_active() {
            self.state = Default::default();
        }
    }

    fn process<const C: usize>(&mut self, block: &mut [f32], ramping: bool) {
        let mut state = [[0.0; 2]; C];
        state.copy_from_slice(&self.state[..C]);
        let (frames, _) = block.as_chunks_mut::<C>();
        self.run(frames.iter_mut().map(|f| &mut f[..]), &mut state, ramping);
        self.state[..C].copy_from_slice(&state);
    }

    fn process_any(&mut self, block: &mut [f32], channels: usize, ramping: bool) {
        let mut state = self.state;
        self.run(block.chunks_exact_mut(channels), &mut state, ramping);
        self.state = state;
    }

    #[inline(always)]
    fn run<'a>(
        &mut self,
        frames: impl Iterator<Item = &'a mut [f32]>,
        state: &mut [[f64; 2]],
        ramping: bool,
    ) {
        let g = self.g;
        let Coeffs { mut a1, mut mix } = self.now;
        let step = if ramping {
            self.step
        } else {
            Coeffs::default()
        };
        for frame in frames {
            // Any a1 between two valid values is itself a valid filter with positive damping, and
            // g never changes, so the ramp only ever passes through passive (stable) filters.
            a1 += step.a1;
            mix += step.mix;
            let a2 = g * a1;
            let a3 = g * a2;
            for (x, [s1, s2]) in frame.iter_mut().zip(state.iter_mut()) {
                let input = f64::from(*x);
                let v3 = input - *s2;
                let v1 = a1 * *s1 + a2 * v3;
                let v2 = *s2 + a2 * *s1 + a3 * v3;
                *s1 = 2.0 * v1 - *s1;
                *s2 = 2.0 * v2 - *s2;
                *x = (input + mix * v1) as f32;
            }
        }
        self.now = Coeffs { a1, mix };
        // Stop decaying tails before they reach slow subnormal numbers.
        for s in state.iter_mut().flatten() {
            if s.abs() < 1e-30 {
                *s = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATES: [f32; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    const LAYOUTS: [EqLayout; 2] = [EqLayout::Ten, EqLayout::ThirtyOne];

    struct Rng(u32);
    impl Rng {
        /// Uniform in -1..1 (xorshift32).
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    fn settled(fs: f32, channels: usize, layout: EqLayout, gains: &[f32; MAX_BANDS]) -> GraphicEq {
        let mut eq = GraphicEq::new(fs, channels);
        eq.set_gains(layout, gains);
        eq.reset();
        eq
    }

    /// Measured dB response at `freqs`, from the impulse response of the real process path.
    fn measure(eq: &mut GraphicEq, fs: f32, freqs: &[f32]) -> Vec<f64> {
        let mut ir = vec![0.0; (fs * 1.5) as usize];
        ir[0] = 1.0;
        eq.process(&mut ir);
        freqs
            .iter()
            .map(|&f| {
                let (s, c) = (TAU * f64::from(f) / f64::from(fs)).sin_cos();
                let (mut re, mut im, mut pr, mut pi) = (0.0, 0.0, 1.0, 0.0);
                for &h in &ir {
                    re += f64::from(h) * pr;
                    im += f64::from(h) * pi;
                    (pr, pi) = (pr * c - pi * s, pr * s + pi * c);
                }
                10.0 * (re * re + im * im).log10()
            })
            .collect()
    }

    fn worst_error(fs: f32, layout: EqLayout, gains: &[f32; MAX_BANDS]) -> f64 {
        let freqs = band_frequencies(layout);
        measure(&mut settled(fs, 1, layout, gains), fs, freqs)
            .iter()
            .zip(gains)
            .zip(freqs)
            .filter(|(_, f)| f64::from(**f) < USABLE * f64::from(fs))
            .map(|((m, g), _)| (m - f64::from(*g)).abs())
            .fold(0.0, f64::max)
    }

    #[test]
    fn typical_curves_are_accurate_at_every_centre() {
        for layout in LAYOUTS {
            let n = layout.band_count();
            let curve = |f: &dyn Fn(f32) -> f32| {
                let mut g = [0.0; MAX_BANDS];
                (0..n).for_each(|i| g[i] = f(i as f32 / (n - 1) as f32));
                g
            };
            let mut curves = vec![
                curve(&|_| 6.0),
                curve(&|_| -6.0),
                curve(&|t| 12.0 - 24.0 * t),
                curve(&|t| 6.0 * (t * 6.3).cos()),
                curve(&|t| if t < 0.5 { 6.0 } else { -6.0 }),
            ];
            for i in [0, n / 2, n - 1] {
                let mut single = [0.0; MAX_BANDS];
                single[i] = 12.0;
                curves.push(single);
            }
            let shapes = curves.len();
            curves.extend(crate::presets::PRESETS.iter().map(|p| p.gains_for(layout)));
            for fs in RATES {
                let count = if fs == 48_000.0 { curves.len() } else { shapes };
                for (i, gains) in curves[..count].iter().enumerate() {
                    let error = worst_error(fs, layout, gains);
                    assert!(error < 0.2, "{layout:?} {fs} curve {i}: {error:.3} dB");
                }
            }
        }
    }

    #[test]
    fn sine_level_matches_slider() {
        for (fs, freq, band) in [
            (44_100.0, 63.0, 1),
            (48_000.0, 1_000.0, 5),
            (192_000.0, 16_000.0, 9),
        ] {
            let mut gains = [0.0; MAX_BANDS];
            gains[band] = 9.0;
            let mut eq = settled(fs, 1, EqLayout::Ten, &gains);
            let mut buf = sine(fs, freq, 0.1, fs as usize);
            eq.process(&mut buf);
            let tail = &buf[buf.len() / 2..];
            let power = tail.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / tail.len() as f64;
            let level = 10.0 * (power * 2.0 / 0.01).log10();
            assert!((level - 9.0).abs() < 0.1, "{freq} Hz: {level}");
        }
    }

    #[test]
    fn extreme_rates_skip_unusable_bands() {
        for fs in [crate::MIN_SAMPLE_RATE, 22_050.0, crate::MAX_SAMPLE_RATE] {
            for layout in LAYOUTS {
                assert!(worst_error(fs, layout, &[6.0; MAX_BANDS]) < 0.2);
            }
        }
        // 16 kHz does not exist at an 8 kHz rate, so its slider does nothing.
        let mut gains = [0.0; MAX_BANDS];
        gains[9] = 12.0;
        assert_passthrough(&mut settled(8_000.0, 1, EqLayout::Ten, &gains));
    }

    fn sine(fs: f32, freq: f32, level: f32, frames: usize) -> Vec<f32> {
        let w = TAU * f64::from(freq) / f64::from(fs);
        (0..frames)
            .map(|i| level * (w * i as f64).sin() as f32)
            .collect()
    }

    fn assert_passthrough(eq: &mut GraphicEq) {
        let mut rng = Rng(5);
        let mut input: Vec<f32> = (0..1001).map(|_| rng.next()).collect();
        input[..5].copy_from_slice(&[-0.0, 1e-42, f32::MAX, f32::NAN, f32::INFINITY]);
        let mut out = input.clone();
        eq.process(&mut out);
        assert!(
            input
                .iter()
                .zip(&out)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }

    #[test]
    fn flat_is_bit_exact() {
        let mut eq = GraphicEq::new(48_000.0, 2);
        assert_passthrough(&mut eq);
        for layout in LAYOUTS {
            eq.set_gains(layout, &[0.0; MAX_BANDS]);
            assert_passthrough(&mut eq);
            // Also after returning from a curve.
            eq.set_gains(layout, &[8.0; MAX_BANDS]);
            eq.process(&mut [0.5; 4000]);
            eq.set_gains(layout, &[0.0; MAX_BANDS]);
            eq.process(&mut [0.5; 4000]);
            assert_passthrough(&mut eq);
        }
    }

    #[test]
    fn channels_do_not_affect_each_other() {
        let gains: [f32; MAX_BANDS] = std::array::from_fn(|i| (i as f32).sin() * 12.0);
        for channels in 1..=MAX_CHANNELS {
            let mut rng = Rng(11);
            let mono: Vec<Vec<f32>> = (0..channels)
                .map(|c| {
                    (0..3000)
                        .map(|_| if c == 1 { 0.0 } else { rng.next() })
                        .collect()
                })
                .collect();
            let mut mixed: Vec<f32> = (0..3000 * channels)
                .map(|i| mono[i % channels][i / channels])
                .collect();
            let mut eq = GraphicEq::new(48_000.0, channels);
            eq.set_gains(EqLayout::ThirtyOne, &gains);
            eq.process(&mut mixed);
            for (c, input) in mono.iter().enumerate() {
                let mut alone = input.clone();
                let mut eq = GraphicEq::new(48_000.0, 1);
                eq.set_gains(EqLayout::ThirtyOne, &gains);
                eq.process(&mut alone);
                assert!(mixed.iter().skip(c).step_by(channels).eq(alone.iter()));
            }
        }
    }

    #[test]
    fn result_does_not_depend_on_buffer_size() {
        let mut rng = Rng(23);
        let input: Vec<f32> = (0..8000).map(|_| rng.next()).collect();
        let run = |size: usize| {
            let mut eq = GraphicEq::new(48_000.0, 2);
            eq.set_gains(EqLayout::Ten, &[5.0; MAX_BANDS]);
            let mut buf = input.clone();
            buf.chunks_mut(size).for_each(|b| eq.process(b));
            buf
        };
        let whole = run(8000);
        for size in [2, 14, 256, 1026] {
            assert_eq!(run(size), whole);
        }
    }

    #[test]
    fn partial_frame_is_untouched() {
        let mut eq = settled(48_000.0, 4, EqLayout::Ten, &[12.0; MAX_BANDS]);
        let mut buf = [0.25; 11];
        eq.process(&mut buf);
        assert_ne!(buf[7], 0.25);
        assert_eq!(buf[8..], [0.25; 3]);
        eq.process(&mut []);
    }

    #[test]
    fn stable_under_rapid_random_changes() {
        for fs in [44_100.0, 192_000.0] {
            let mut rng = Rng(99);
            let mut eq = GraphicEq::new(fs, 2);
            let mut peak: f32 = 0.0;
            for _ in 0..3000 {
                let layout = LAYOUTS[usize::from(rng.next() > 0.0)];
                eq.set_gains(layout, &std::array::from_fn(|_| rng.next() * 25.0));
                let frames = (rng.next().abs() * 200.0) as usize;
                let mut buf: Vec<f32> = (0..frames * 2).map(|_| rng.next()).collect();
                eq.process(&mut buf);
                assert!(buf.iter().all(|x| x.is_finite()));
                peak = buf.iter().fold(peak, |p, x| p.max(x.abs()));
            }
            assert!(peak < 50.0, "{peak}");
            let mut silence = vec![0.0; fs as usize * 2];
            (0..20).for_each(|_| {
                silence.fill(0.0);
                eq.process(&mut silence);
            });
            assert!(silence.iter().all(|x| *x == 0.0));
        }
    }

    #[test]
    fn changes_do_not_click() {
        let fs = 48_000.0;
        let flat = [0.0; MAX_BANDS];
        let up = [6.0; MAX_BANDS];
        let alternating = std::array::from_fn(|i| if i % 2 == 0 { 10.0 } else { -10.0 });
        let changes = [
            (EqLayout::Ten, flat, EqLayout::Ten, up),
            (EqLayout::Ten, up, EqLayout::Ten, flat),
            (EqLayout::Ten, up, EqLayout::ThirtyOne, up),
            (EqLayout::ThirtyOne, up, EqLayout::Ten, up),
            (EqLayout::ThirtyOne, alternating, EqLayout::Ten, alternating),
        ];
        for (i, (from, a, to, b)) in changes.into_iter().enumerate() {
            for freq in [50.0, 125.0, 1_000.0] {
                let mut eq = settled(fs, 1, from, &a);
                let mut buf = sine(fs, freq, 0.1, 96_000);
                // Switch at a peak of the wave, where a gain step is largest.
                let at = 48_000 + (fs / freq / 4.0) as usize;
                let (before, after) = buf.split_at_mut(at);
                eq.process(before);
                eq.set_gains(to, &b);
                eq.process(after);
                let stats = |s: &[f32]| {
                    let peak = s.iter().fold(0.0f32, |p, x| p.max(x.abs()));
                    let slope = s.windows(2).fold(0.0f32, |p, w| p.max((w[1] - w[0]).abs()));
                    (peak, slope)
                };
                let (p0, s0) = stats(&buf[24_000..at]);
                let (p1, s1) = stats(&buf[72_000..]);
                let (peak, slope) = stats(&buf[at - 1..72_000]);
                let ramp = p0.max(p1) / 960.0;
                assert!(
                    slope < 1.1 * s0.max(s1) + 2.0 * ramp,
                    "{i} {freq}: {slope} {s0} {s1}"
                );
                assert!(peak < 1.25 * p0.max(p1), "{i} {freq}: {peak} {p0} {p1}");
            }
        }
    }

    #[test]
    fn recovers_from_bad_input() {
        for layout in LAYOUTS {
            let gains = [20.0; MAX_BANDS];
            let mut eq = settled(48_000.0, 2, layout, &gains);
            let bad = [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
                1e9,
                -1e9,
                f32::MIN,
            ];
            let mut buf: Vec<f32> = bad.iter().cycle().take(7000).copied().collect();
            eq.process(&mut buf);
            assert!(buf.iter().all(|x| x.is_finite()));
            for _ in 0..10 {
                eq.process(&mut [0.0; 96_000]);
            }
            let mut signal = [0.1; 2000];
            let mut expected = signal;
            eq.process(&mut signal);
            settled(48_000.0, 2, layout, &gains).process(&mut expected);
            assert_eq!(signal, expected);

            // Bad gains count as 0 and out-of-range gains are clamped.
            eq.set_gains(layout, &[f32::NAN; MAX_BANDS]);
            eq.reset();
            assert_passthrough(&mut eq);
            eq.set_gains(layout, &[1e30; MAX_BANDS]);
            assert_eq!(eq.requested.1[0], MAX_SLIDER_DB);
        }
    }

    #[test]
    #[ignore = "prints measurements"]
    fn report_extremes() {
        for layout in LAYOUTS {
            for fs in RATES {
                let zigzag = |db: f32| {
                    let g = std::array::from_fn(|i| if i % 2 == 0 { -db } else { db });
                    worst_error(fs, layout, &g)
                };
                let mut rng = Rng(7);
                let mut random = |scale: f32| {
                    (0..30)
                        .map(|_| {
                            let g = std::array::from_fn(|_| rng.next() * scale);
                            worst_error(fs, layout, &g)
                        })
                        .fold(0.0, f64::max)
                };
                println!(
                    "{layout:?} {fs}: all+20 {:.2}, zigzag6 {:.2}, zigzag9 {:.2}, zigzag12 {:.2}, zigzag20 {:.2}, random6 {:.2}, random12 {:.2}, random20 {:.2}",
                    worst_error(fs, layout, &[20.0; MAX_BANDS]),
                    zigzag(6.0),
                    zigzag(9.0),
                    zigzag(12.0),
                    zigzag(20.0),
                    random(6.0),
                    random(12.0),
                    random(20.0),
                );
            }
            let grid: Vec<f32> = (0..200).map(|i| 32.0 * 1.0317f32.powi(i)).collect();
            let mut eq = settled(48_000.0, 1, layout, &[6.0; MAX_BANDS]);
            let m = measure(&mut eq, 48_000.0, &grid);
            println!(
                "{layout:?} all+6 between centres: {:.2}..{:.2} dB",
                m.iter().copied().fold(f64::MAX, f64::min),
                m.iter().copied().fold(f64::MIN, f64::max)
            );
        }
    }

    #[test]
    #[ignore = "timing, run with --release"]
    fn report_speed() {
        for layout in LAYOUTS {
            let mut eq = settled(48_000.0, 2, layout, &[6.0; MAX_BANDS]);
            let mut rng = Rng(3);
            let mut buf: Vec<f32> = (0..1024).map(|_| rng.next() * 0.1).collect();
            let start = std::time::Instant::now();
            for _ in 0..10_000 {
                eq.process(std::hint::black_box(&mut buf));
                buf.iter_mut().for_each(|x| *x *= 0.4);
            }
            let used = start.elapsed().as_secs_f64();
            let audio = 10_000.0 * 512.0 / 48_000.0;
            let start = std::time::Instant::now();
            for i in 0..1_000 {
                let g = std::array::from_fn(|b| ((b * 7 + i) % 41) as f32 - 20.0);
                eq.set_gains(layout, std::hint::black_box(&g));
            }
            println!(
                "{layout:?}: {:.3}% of a core, set_gains {:.1} us",
                100.0 * used / audio,
                start.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}
