//! Linked-channel lookahead peak limiter.
//!
//! Per frame: linked peak -> sliding maximum over the lookahead window -> required gain ->
//! hold and release envelope -> moving average over the same window -> delayed audio.
//! Every value averaged for an output frame was computed from a window containing that frame,
//! so the average never exceeds the gain the frame needs, and peaks stay under the ceiling.
use crate::{MAX_CHANNELS, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE, math};

const LOOKAHEAD_SECONDS: f32 = 0.002;
const MAX_LATENCY: usize = (MAX_SAMPLE_RATE * LOOKAHEAD_SECONDS) as usize + 1;
const MAX_WINDOW: usize = MAX_LATENCY + 1;

/// Longer than half a cycle at 20 Hz, so steady bass gets a constant gain instead of ripple.
const HOLD_SECONDS: f64 = 0.030;
/// The fast envelope recovers quickly from isolated hits.
const FAST_RELEASE_SECONDS: f64 = 0.080;
/// The slow envelope follows sustained reduction and keeps dense material from pumping.
const SLOW_ATTACK_SECONDS: f64 = 0.200;
const SLOW_RELEASE_SECONDS: f64 = 0.700;

/// Fixed-point 1.0. Integers keep the running sum of the moving average exact forever.
const ONE: u32 = 1 << 30;

/// Fixed delay for interleaved audio, `latency * channels` samples long.
pub(crate) struct Delay {
    buf: [f32; MAX_LATENCY * MAX_CHANNELS],
    len: usize,
    pos: usize,
}

impl Delay {
    pub(crate) fn new(frames: usize, channels: usize) -> Self {
        Self {
            buf: [0.0; MAX_LATENCY * MAX_CHANNELS],
            len: (frames * channels).clamp(1, MAX_LATENCY * MAX_CHANNELS),
            pos: 0,
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, sample: f32) -> f32 {
        let out = core::mem::replace(&mut self.buf[self.pos], sample);
        self.pos = wrap(self.pos + 1, self.len);
        out
    }

    pub(crate) fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }
}

#[inline]
fn wrap(i: usize, len: usize) -> usize {
    if i >= len { i - len } else { i }
}

/// Sliding maximum: a queue of decreasing peaks. Each is pushed and popped at most once.
struct SlidingMax {
    queue: [(u32, f32); MAX_WINDOW],
    head: usize,
    len: usize,
    window: usize,
    now: u32,
}

impl SlidingMax {
    fn new(window: usize) -> Self {
        Self {
            queue: [(0, 0.0); MAX_WINDOW],
            head: 0,
            len: 0,
            window,
            now: 0,
        }
    }

    #[inline]
    fn push(&mut self, peak: f32) -> f32 {
        self.now = self.now.wrapping_add(1);
        // At most one entry expires per frame. Ages stay below the window, so `now` may wrap.
        if self.len > 0 && self.now.wrapping_sub(self.queue[self.head].0) >= self.window as u32 {
            self.head = wrap(self.head + 1, MAX_WINDOW);
            self.len -= 1;
        }
        while self.len > 0 && self.queue[wrap(self.head + self.len - 1, MAX_WINDOW)].1 <= peak {
            self.len -= 1;
        }
        self.queue[wrap(self.head + self.len, MAX_WINDOW)] = (self.now, peak);
        self.len += 1;
        self.queue[self.head].1
    }
}

/// About 34 KB; box it rather than keeping it on a small stack.
pub struct Limiter {
    delay: Delay,
    peaks: SlidingMax,
    history: [u32; MAX_WINDOW],
    history_pos: usize,
    history_sum: u64,
    window: usize,
    channels: usize,
    ceiling: f64,
    enabled: bool,
    // f64: at high rates one f32 release step would round to nothing before reaching unity.
    fast: f64,
    slow: f64,
    hold_left: u32,
    hold_frames: u32,
    fast_release: f64,
    slow_attack: f64,
    slow_release: f64,
    gain: f32,
}

impl Limiter {
    /// Caller guarantees a supported sample rate and channel count.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let rate = sample_rate.clamp(MIN_SAMPLE_RATE, MAX_SAMPLE_RATE);
        let channels = channels.clamp(1, MAX_CHANNELS);
        let latency = (libm::roundf(rate * LOOKAHEAD_SECONDS) as usize).clamp(1, MAX_LATENCY);
        let window = latency + 1;
        let step = |seconds: f64| -libm::expm1(-1.0 / (seconds * rate as f64));
        Self {
            delay: Delay::new(latency, channels),
            peaks: SlidingMax::new(window),
            history: [ONE; MAX_WINDOW],
            history_pos: 0,
            history_sum: window as u64 * ONE as u64,
            window,
            channels,
            ceiling: 1.0,
            enabled: true,
            fast: 1.0,
            slow: 1.0,
            hold_left: 0,
            hold_frames: (HOLD_SECONDS * rate as f64) as u32,
            fast_release: step(FAST_RELEASE_SECONDS),
            slow_attack: step(SLOW_ATTACK_SECONDS),
            slow_release: step(SLOW_RELEASE_SECONDS),
            gain: 1.0,
        }
    }

    /// Holds for every frame passed to `process` after this call. Frames already inside the
    /// lookahead leave on a smooth ramp to the new ceiling. Non-finite values are ignored.
    pub fn set_ceiling_db(&mut self, ceiling_db: f32) {
        if ceiling_db.is_finite() {
            self.ceiling = math::db_to_gain(ceiling_db) as f64;
        }
    }

    /// Disabled keeps the same delay but applies no gain reduction, so toggling never clicks.
    /// Reduction in progress is released quickly rather than dropped.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled && !enabled {
            self.fast = self.fast.min(self.slow);
            self.slow = 1.0;
            self.hold_left = 0;
        }
        self.enabled = enabled;
    }

    /// Non-finite samples are replaced by silence.
    pub fn process(&mut self, interleaved: &mut [f32]) {
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let mut peak = 0.0f32;
            for s in frame.iter_mut() {
                if !s.is_finite() {
                    *s = 0.0;
                }
                peak = peak.max(s.abs());
            }
            let gain = self.next_gain(peak);
            for s in frame {
                *s = self.delay.push(*s) * gain;
            }
        }
    }

    #[inline]
    fn next_gain(&mut self, peak: f32) -> f32 {
        let peak = self.peaks.push(peak) as f64;
        let needed = if self.enabled && peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };

        if needed <= self.fast {
            self.fast = needed;
            self.hold_left = if self.enabled { self.hold_frames } else { 0 };
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.fast = approach(self.fast, needed, self.fast_release);
        }
        if self.enabled {
            let step = if self.fast < self.slow {
                self.slow_attack
            } else {
                self.slow_release
            };
            self.slow = approach(self.slow, self.fast, step);
        }

        // The cast rounds down, so quantization can only lower the gain.
        let quantized = (self.fast.min(self.slow) * ONE as f64) as u32;
        let oldest = core::mem::replace(&mut self.history[self.history_pos], quantized);
        self.history_pos = wrap(self.history_pos + 1, self.window);
        self.history_sum = self.history_sum - oldest as u64 + quantized as u64;
        self.gain = (self.history_sum as f64 / (self.window as f64 * ONE as f64)) as f32;
        self.gain
    }

    /// Constant delay added by the lookahead.
    pub fn latency_frames(&self) -> usize {
        self.window - 1
    }

    /// Current gain reduction, 0 or negative dB, for metering.
    pub fn gain_reduction_db(&self) -> f32 {
        math::gain_to_db(self.gain)
    }

    /// Clears audio and envelopes; keeps the ceiling and the enabled state.
    pub fn reset(&mut self) {
        self.delay.reset();
        self.peaks.head = 0;
        self.peaks.len = 0;
        self.history.fill(ONE);
        self.history_pos = 0;
        self.history_sum = self.window as u64 * ONE as u64;
        self.fast = 1.0;
        self.slow = 1.0;
        self.hold_left = 0;
        self.gain = 1.0;
    }
}

/// One-pole step that lands on the target instead of creeping towards it.
#[inline]
fn approach(value: f64, target: f64, step: f64) -> f64 {
    let distance = target - value;
    if distance.abs() < 1e-6 {
        target
    } else {
        value + distance * step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Noise, db_to_gain};
    use std::f32::consts::TAU;

    const RATES: [f32; 5] = [8_000.0, 44_100.0, 48_000.0, 192_000.0, 384_000.0];

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    fn sine(rate: f32, hz: f32, amp: f32, seconds: f32) -> Vec<f32> {
        (0..(rate * seconds) as usize)
            .map(|i| amp * (TAU * (i as f32 * hz / rate).fract()).sin())
            .collect()
    }

    #[test]
    fn sliding_max_matches_brute_force_across_counter_wrap() {
        for window in [1, 2, 17, 97, MAX_WINDOW] {
            let mut noise = Noise::new(7);
            let mut max = SlidingMax::new(window);
            max.now = u32::MAX - 1_000;
            let x: Vec<f32> = (0..4_000)
                .map(|i| match i / 1_000 {
                    1 => 1.0 - i as f32 * 1e-4,
                    2 => 0.5,
                    _ => noise.next().abs(),
                })
                .collect();
            for i in 0..x.len() {
                let want = peak(&x[(i + 1).saturating_sub(window)..=i]);
                assert_eq!(max.push(x[i]), want, "window {window} frame {i}");
            }
        }
    }

    #[test]
    fn output_never_exceeds_the_ceiling() {
        let boost = db_to_gain(24.0);
        for rate in RATES {
            for channels in [1, 2, 6, 8] {
                for ceiling_db in [0.0, -1.0, -12.0] {
                    let frames = (rate * 0.1) as usize;
                    let mut noise = Noise::new(3);
                    let mut signals = vec![vec![0.0f32; frames * channels]; 5];
                    for i in 0..frames * channels {
                        let frame = i / channels;
                        let square = if frame / 37 % 2 == 0 { boost } else { -boost };
                        let impulse = if i % 1_013 == 0 { boost } else { 0.0 };
                        let loud = noise.next() * boost;
                        let swelling = loud * (frame as f32 * 0.003).sin();
                        let absurd = if i % 777 == 5 { f32::MAX } else { loud };
                        let values = [square, impulse, loud, swelling, absurd];
                        for (signal, value) in signals.iter_mut().zip(values) {
                            signal[i] = value;
                        }
                    }
                    let ceiling = db_to_gain(ceiling_db);
                    for (n, mut x) in signals.into_iter().enumerate() {
                        let mut lim = Limiter::new(rate, channels);
                        lim.set_ceiling_db(ceiling_db);
                        lim.process(&mut x);
                        let got = peak(&x);
                        assert!(
                            got <= ceiling * (1.0 + 2.0 * f32::EPSILON),
                            "signal {n} at {rate} Hz, {channels} ch: {got} > {ceiling}"
                        );
                        // Peaks near f32::MAX need a gain that rounds to 0, so muting is right there.
                        assert!(got > 0.5 * ceiling || n == 4, "signal {n} was muted");
                    }
                }
            }
        }
    }

    #[test]
    fn quiet_audio_is_only_delayed() {
        for rate in RATES {
            for enabled in [true, false] {
                let mut lim = Limiter::new(rate, 2);
                lim.set_enabled(enabled);
                let mut noise = Noise::new(1);
                let level = if enabled { 0.99 } else { 20.0 };
                let x: Vec<f32> = (0..8_000).map(|_| noise.next() * level).collect();
                let mut y = x.clone();
                lim.process(&mut y);
                let d = lim.latency_frames() * 2;
                assert!((d as f32 / 2.0 / rate - 0.002).abs() <= 1.0 / rate);
                assert!(y[..d].iter().all(|&s| s == 0.0));
                assert_eq!(y[d..], x[..x.len() - d]);
                assert_eq!(lim.gain_reduction_db(), 0.0);
            }
        }
    }

    #[test]
    fn channels_share_one_gain() {
        let mut lim = Limiter::new(48_000.0, 2);
        let mut x: Vec<f32> = sine(48_000.0, 100.0, 4.0, 0.5)
            .into_iter()
            .flat_map(|s| [s, s * 0.125])
            .collect();
        lim.process(&mut x);
        for f in x.as_chunks::<2>().0 {
            assert!((f[0] * 0.125 - f[1]).abs() < 1e-6);
        }
    }

    #[test]
    fn steady_bass_gets_constant_gain() {
        for rate in [44_100.0, 48_000.0, 192_000.0] {
            for hz in [25.0, 40.0, 60.0, 120.0] {
                let mut lim = Limiter::new(rate, 1);
                let mut x = sine(rate, hz, 4.0, 3.0);
                let warm = (rate * 2.0) as usize;
                lim.process(&mut x[..warm]);
                let (mut lo, mut hi) = (f32::MAX, 0.0f32);
                for s in &mut x[warm..] {
                    lim.process(std::slice::from_mut(s));
                    lo = lo.min(lim.gain);
                    hi = hi.max(lim.gain);
                }
                let ripple = math::gain_to_db(hi / lo);
                assert!(ripple < 0.05, "{ripple} dB at {hz} Hz, rate {rate}");
            }
        }
    }

    #[test]
    fn attack_is_gradual_and_release_is_complete() {
        for rate in RATES {
            let mut lim = Limiter::new(rate, 1);
            let max_step = 1.001 / lim.window as f32;
            let mut last = 1.0f32;
            for i in 0..(rate * 0.2) as usize {
                let mut x = [if i == 500 { 16.0 } else { 0.01 }];
                lim.process(&mut x);
                assert!((lim.gain - last).abs() <= max_step);
                last = lim.gain;
            }
            // An isolated hit recovers within 200 ms, a sustained one within a few seconds.
            assert!(
                lim.gain_reduction_db() > -3.0,
                "{}",
                lim.gain_reduction_db()
            );
            let mut loud = vec![8.0; rate as usize];
            lim.process(&mut loud);
            assert!(lim.gain_reduction_db() < -17.0);
            let mut quiet = vec![0.01; (rate * 12.0) as usize];
            lim.process(&mut quiet);
            assert_eq!(lim.gain, 1.0);
        }
    }

    #[test]
    fn toggling_and_ceiling_changes_do_not_step() {
        let rate = 48_000.0;
        let mut lim = Limiter::new(rate, 1);
        let mut last = 1.0f32;
        for i in 0..96_000 {
            if i % 7_001 == 0 {
                lim.set_enabled(i / 7_001 % 2 == 0);
            }
            if i % 1_700 == 0 {
                lim.set_ceiling_db(-((i / 1_700 % 13) as f32));
            }
            lim.process(&mut [2.0]);
            assert!((lim.gain - last).abs() <= 1.001 / lim.window as f32);
            last = lim.gain;
        }
        lim.set_enabled(false);
        lim.process(&mut vec![2.0; 96_000]);
        assert_eq!(lim.gain, 1.0);
        lim.set_enabled(true);
        lim.set_ceiling_db(-6.0);
        let mut x = vec![2.0; 4_800];
        lim.process(&mut x);
        assert!(peak(&x[lim.latency_frames()..]) <= db_to_gain(-6.0) * (1.0 + 2.0 * f32::EPSILON));
    }

    #[test]
    fn bad_input_leaves_no_trace_after_reset_or_time() {
        let mut lim = Limiter::new(48_000.0, 2);
        lim.set_ceiling_db(f32::NAN);
        let mut x = vec![
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MIN_POSITIVE / 4.0,
        ];
        lim.process(&mut x);
        let mut y = vec![0.5; 9_600];
        lim.process(&mut y);
        assert!(y.iter().all(|s| s.is_finite()));
        assert_eq!(y[9_599], 0.5);

        lim.process(&mut [9.0; 640]);
        lim.reset();
        let (mut a, mut b) = (vec![1.5; 4_000], vec![1.5; 4_000]);
        lim.process(&mut a);
        Limiter::new(48_000.0, 2).process(&mut b);
        assert_eq!(a, b);
    }
}
