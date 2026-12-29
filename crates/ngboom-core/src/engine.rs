//! Signal chain: preamp, EQ, boost, limiter.
use crate::eq::GraphicEq;
use crate::limiter::{Delay, Limiter};
use crate::{
    EqLayout, Error, MAX_BANDS, MAX_CHANNELS, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE, Settings, math,
};

const RAMP_SECONDS: f32 = 0.020;
const BLOCK_FRAMES: usize = 64;
/// +120 dBFS. Keeps absurd but finite input from overflowing the filters.
const MAX_INPUT: f32 = 1e6;
/// -300 dBFS. Smaller values become 0 before they can turn into slow denormals.
const SILENCE: f32 = 1e-15;

/// Linear ramp that lands exactly on its target after a fixed number of frames.
struct Ramp {
    target: f32,
    step: f32,
    left: u32,
    frames: u32,
}

impl Ramp {
    fn new(value: f32, sample_rate: f32) -> Self {
        Self {
            target: value,
            step: 0.0,
            left: 0,
            frames: (sample_rate * RAMP_SECONDS) as u32,
        }
    }

    fn value(&self) -> f32 {
        if self.left == 0 {
            self.target
        } else {
            self.target - self.step * self.left as f32
        }
    }

    fn set(&mut self, target: f32) {
        // Re-sending the same target must not restart the ramp.
        if target != self.target {
            self.step = (target - self.value()) / self.frames as f32;
            self.target = target;
            self.left = self.frames;
        }
    }

    #[inline]
    fn next(&mut self) -> f32 {
        self.left = self.left.saturating_sub(1);
        self.value()
    }

    fn settled_at(&self, value: f32) -> bool {
        self.left == 0 && self.target == value
    }
}

/// Large (tens of kilobytes of delay lines): keep it in a `Box` or a `static`, not on the stack.
/// Starts with `Settings::default()`.
pub struct Engine {
    channels: usize,
    preamp: Ramp,
    eq: GraphicEq,
    eq_target: (EqLayout, [f32; MAX_BANDS]),
    boost: Ramp,
    limiter: Limiter,
    /// 0 is dry, 1 is processed.
    mix: Ramp,
    dry_delay: Delay,
    dry: [f32; BLOCK_FRAMES * MAX_CHANNELS],
}

impl Engine {
    pub fn new(sample_rate: f32, channels: usize) -> Result<Self, Error> {
        // `contains` is false for NaN.
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(Error::UnsupportedSampleRate);
        }
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(Error::UnsupportedChannelCount);
        }
        let limiter = Limiter::new(sample_rate, channels);
        let mut engine = Self {
            channels,
            preamp: Ramp::new(1.0, sample_rate),
            eq: GraphicEq::new(sample_rate, channels),
            eq_target: (EqLayout::Ten, [0.0; MAX_BANDS]),
            boost: Ramp::new(1.0, sample_rate),
            mix: Ramp::new(1.0, sample_rate),
            dry_delay: Delay::new(limiter.latency_frames(), channels),
            limiter,
            dry: [0.0; BLOCK_FRAMES * MAX_CHANNELS],
        };
        engine.set_settings(&Settings::default());
        Ok(engine)
    }

    /// Real-time safe. Sanitizes its input; all changes are smoothed, including bypass.
    /// Call `reset` afterwards to apply gains at once, for example before the first block.
    pub fn set_settings(&mut self, settings: &Settings) {
        let s = settings.sanitized();
        self.preamp.set(math::db_to_gain(s.preamp_db));
        self.boost.set(math::db_to_gain(s.boost_db));
        self.mix.set(if s.bypass { 0.0 } else { 1.0 });
        self.limiter.set_ceiling_db(s.ceiling_db);
        self.limiter.set_enabled(s.limiter_enabled);

        let mut gains = [0.0; MAX_BANDS];
        if s.eq_enabled {
            let used = s.eq_layout.band_count();
            for (gain, wanted) in gains.iter_mut().zip(s.eq_gains_db).take(used) {
                *gain = wanted;
            }
        }
        if self.eq_target != (s.eq_layout, gains) {
            self.eq_target = (s.eq_layout, gains);
            self.eq.set_gains(s.eq_layout, &gains);
        }
    }

    /// Any number of whole frames; a trailing partial frame is left untouched.
    /// Non-finite samples are treated as silence.
    pub fn process(&mut self, interleaved: &mut [f32]) {
        let whole = interleaved.len() - interleaved.len() % self.channels;
        for block in interleaved[..whole].chunks_mut(BLOCK_FRAMES * self.channels) {
            self.process_block(block);
        }
    }

    fn process_block(&mut self, block: &mut [f32]) {
        let channels = self.channels;
        let dry_frames = self.dry.chunks_exact_mut(channels);
        for (frame, dry) in block.chunks_exact_mut(channels).zip(dry_frames) {
            let gain = self.preamp.next();
            for (s, d) in frame.iter_mut().zip(dry) {
                let x = if s.is_finite() { *s } else { 0.0 };
                *d = self.dry_delay.push(x);
                *s = flush(x).clamp(-MAX_INPUT, MAX_INPUT) * gain;
            }
        }

        self.eq.process(block);

        let mut healthy = true;
        for frame in block.chunks_exact_mut(channels) {
            let gain = self.boost.next();
            for s in frame {
                healthy &= s.is_finite();
                *s = flush(*s) * gain;
            }
        }
        if !healthy {
            // The limiter mutes the bad samples; this stops the filters from repeating them.
            self.eq.reset();
        }

        self.limiter.process(block);

        // The processed path keeps running while bypassed so that leaving bypass is seamless.
        if self.mix.settled_at(1.0) {
            return;
        }
        let dry_frames = self.dry.chunks_exact(channels);
        for (frame, dry) in block.chunks_exact_mut(channels).zip(dry_frames) {
            let mix = self.mix.next();
            if mix == 0.0 {
                frame.copy_from_slice(dry);
            } else {
                for (s, d) in frame.iter_mut().zip(dry) {
                    *s = d * (1.0 - mix) + *s * mix;
                }
            }
        }
    }

    /// Constant, whatever the settings, including bypass.
    pub fn latency_frames(&self) -> usize {
        self.limiter.latency_frames()
    }

    /// 0 or negative dB; 0 while bypassed.
    pub fn gain_reduction_db(&self) -> f32 {
        if self.mix.settled_at(0.0) {
            0.0
        } else {
            self.limiter.gain_reduction_db()
        }
    }

    /// Clears all audio history and finishes gain and bypass ramps; keeps the settings.
    pub fn reset(&mut self) {
        self.preamp.left = 0;
        self.boost.left = 0;
        self.mix.left = 0;
        self.eq.reset();
        self.limiter.reset();
        self.dry_delay.reset();
    }
}

#[inline]
fn flush(x: f32) -> f32 {
    if x.abs() < SILENCE { 0.0 } else { x }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Noise, db_to_gain};

    const RATES: [f32; 5] = [8_000.0, 44_100.0, 48_000.0, 96_000.0, 384_000.0];

    fn engine(rate: f32, channels: usize) -> Box<Engine> {
        Box::new(Engine::new(rate, channels).unwrap())
    }

    fn noise(len: usize, amp: f32) -> Vec<f32> {
        let mut n = Noise::new(11);
        (0..len).map(|_| n.next() * amp).collect()
    }

    fn loud() -> Settings {
        let mut s = Settings {
            preamp_db: 24.0,
            boost_db: 24.0,
            ..Settings::default()
        };
        s.eq_gains_db = [20.0; MAX_BANDS];
        s
    }

    #[test]
    fn rejects_unsupported_formats() {
        for rate in [f32::NAN, f32::INFINITY, -1.0, 0.0, 7_999.0, 384_001.0] {
            assert_eq!(
                Engine::new(rate, 2).err(),
                Some(Error::UnsupportedSampleRate)
            );
        }
        for channels in [0, MAX_CHANNELS + 1, usize::MAX] {
            assert_eq!(
                Engine::new(48_000.0, channels).err(),
                Some(Error::UnsupportedChannelCount)
            );
        }
        for channels in 1..=MAX_CHANNELS {
            assert!(Engine::new(MIN_SAMPLE_RATE, channels).is_ok());
            assert!(Engine::new(MAX_SAMPLE_RATE, channels).is_ok());
        }
    }

    #[test]
    fn builds_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| engine(384_000.0, 8).process(&mut [0.1; 64]))
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn settled_bypass_is_bit_exact_and_latency_matched() {
        for rate in RATES {
            for channels in [1, 2, 5, 8] {
                let mut e = engine(rate, channels);
                e.set_settings(&Settings {
                    bypass: true,
                    ..loud()
                });
                let settle = ((rate * 0.03) as usize) * channels;
                let mut x = noise(settle + 3_000 * channels, 3.0);
                x[settle + 7] = 1e-42;
                x[settle + 8] = -0.0;
                x[settle + 9] = f32::MAX;
                let mut y = x.clone();
                e.process(&mut y);
                let d = e.latency_frames() * channels;
                for i in settle + d..y.len() {
                    assert_eq!(y[i].to_bits(), x[i - d].to_bits());
                }
                assert_eq!(e.gain_reduction_db(), 0.0);
            }
        }
    }

    #[test]
    fn neutral_settings_only_delay() {
        for rate in RATES {
            let mut e = engine(rate, 2);
            let x = noise(8_000, 0.5);
            let mut y = x.clone();
            e.process(&mut y);
            let d = e.latency_frames() * 2;
            for i in d..y.len() {
                assert!((y[i] - x[i - d]).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn block_size_does_not_change_the_output() {
        for (rate, channels) in [(8_000.0, 1), (44_100.0, 2), (48_000.0, 6), (384_000.0, 8)] {
            let frames = 6_000;
            let input = noise(frames * channels, 0.7);
            let run = |sizes: &[usize]| {
                let mut e = engine(rate, channels);
                let mut out = input.clone();
                // Changes land on the same frames for every block size, mid-ramp included.
                let segments = [
                    loud(),
                    Settings {
                        bypass: true,
                        ..loud()
                    },
                    Settings {
                        ceiling_db: -9.0,
                        eq_layout: EqLayout::ThirtyOne,
                        ..loud()
                    },
                    Settings {
                        limiter_enabled: false,
                        eq_enabled: false,
                        ..Settings::default()
                    },
                ];
                let segment_len = frames / segments.len() * channels;
                for (segment, settings) in out.chunks_mut(segment_len).zip(segments) {
                    e.set_settings(&settings);
                    let (mut rest, mut i) = (segment, 0);
                    while !rest.is_empty() {
                        let n = (sizes[i % sizes.len()] * channels).min(rest.len());
                        let (now, later) = rest.split_at_mut(n);
                        e.process(now);
                        (rest, i) = (later, i + 1);
                    }
                }
                out
            };
            let whole = run(&[frames]);
            for sizes in [&[1][..], &[7], &[64], &[65], &[512], &[1, 333, 2, 64, 90]] {
                assert_eq!(run(sizes), whole, "{sizes:?} at {rate} Hz, {channels} ch");
            }
        }
    }

    #[test]
    fn full_boost_stays_under_the_ceiling() {
        for rate in RATES {
            for channels in [1, 2, 8] {
                let mut e = engine(rate, channels);
                e.set_settings(&loud());
                let mut noise = noise((rate * 0.15) as usize * channels, 1.0);
                let mut square: Vec<f32> = (0..noise.len())
                    .map(|i| {
                        if i / channels / 50 % 2 == 0 {
                            1.0
                        } else {
                            -1.0
                        }
                    })
                    .collect();
                e.process(&mut noise);
                e.process(&mut square);
                let limit = db_to_gain(-1.0) * (1.0 + 2.0 * f32::EPSILON);
                assert!(noise.iter().chain(&square).all(|s| s.abs() <= limit));
                assert!(e.gain_reduction_db() < -20.0);
            }
        }
    }

    #[test]
    fn gain_and_bypass_changes_are_smooth() {
        let rate = 48_000.0;
        let mut e = engine(rate, 1);
        let flat = Settings {
            limiter_enabled: false,
            ..Settings::default()
        };
        let steps = [
            Settings {
                preamp_db: -20.0,
                ..flat
            },
            Settings {
                bypass: true,
                ..flat
            },
            Settings {
                preamp_db: -20.0,
                ..flat
            },
            Settings {
                boost_db: 6.0,
                ..flat
            },
            flat,
        ];
        e.process(&mut [0.5; 9_600]);
        let mut last = 0.5;
        for s in steps {
            e.set_settings(&s);
            let mut x = [0.5; 2_400];
            for block in x.chunks_mut(100) {
                // Hosts may resend unchanged settings on every callback.
                e.set_settings(&s);
                e.process(block);
            }
            for y in x {
                assert!((y - last).abs() < 0.002, "step from {last} to {y}");
                last = y;
            }
            let gain = if s.bypass {
                1.0
            } else {
                db_to_gain(s.preamp_db + s.boost_db)
            };
            assert!((last - 0.5 * gain).abs() < 1e-5);
        }
    }

    #[test]
    fn recovers_from_any_input() {
        for bypass in [false, true] {
            let mut e = engine(48_000.0, 2);
            e.set_settings(&Settings { bypass, ..loud() });
            let mut bad = [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
                f32::MIN,
                1e-42,
                -0.0,
            ]
            .repeat(2_000);
            e.process(&mut bad);
            assert!(bad.iter().all(|s| s.is_finite()));
            e.set_settings(&Settings::default());
            e.process(&mut vec![0.0; 48_000 * 2 * 12]);
            let mut x = noise(9_600, 0.25);
            let want = x.clone();
            e.process(&mut x);
            let d = e.latency_frames() * 2;
            for i in d..x.len() {
                assert!((x[i] - want[i - d]).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn non_finite_settings_are_harmless() {
        let mut e = engine(48_000.0, 2);
        e.set_settings(&Settings {
            preamp_db: f32::NAN,
            boost_db: f32::INFINITY,
            ceiling_db: f32::NAN,
            eq_gains_db: [f32::NEG_INFINITY; MAX_BANDS],
            ..Settings::default()
        });
        let mut x = noise(9_600, 1.0);
        e.process(&mut x);
        assert!(x.iter().all(|s| s.abs() <= 1.0));
    }

    #[test]
    fn partial_frames_and_empty_buffers_are_left_alone() {
        let mut e = engine(48_000.0, 4);
        e.process(&mut []);
        e.process(&mut [0.3; 3]);
        let mut x = [0.3; 4 * 70 + 3];
        e.process(&mut x);
        assert_eq!(x[280..], [0.3; 3]);
        assert_eq!(x[0], 0.0);
    }

    #[test]
    fn reset_clears_audio_and_keeps_settings() {
        let settings = Settings {
            preamp_db: -6.0,
            ..Settings::default()
        };
        let mut e = engine(48_000.0, 2);
        e.set_settings(&settings);
        e.process(&mut noise(5_000, 1.0));
        e.reset();
        let mut x = vec![0.5; 4_800];
        e.process(&mut x);
        let d = e.latency_frames() * 2;
        assert!(x[..d].iter().all(|&s| s == 0.0));
        assert!((x[d + 2_000] - 0.5 * db_to_gain(-6.0)).abs() < 1e-5);

        // Neither the filters nor the dry path may replay old audio.
        for bypass in [false, true] {
            let mut e = engine(48_000.0, 2);
            e.set_settings(&Settings { bypass, ..loud() });
            e.process(&mut noise(5_000, 1.0));
            e.reset();
            let mut x = vec![0.0; 4_800];
            e.process(&mut x);
            assert!(x.iter().all(|&s| s == 0.0), "bypass {bypass}");
        }
    }
}
