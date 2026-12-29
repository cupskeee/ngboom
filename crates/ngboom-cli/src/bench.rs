use ngboom_core::{Engine, EqLayout, MAX_BANDS, Settings};
use std::hint::black_box;
use std::time::{Duration, Instant};

const RATE: f32 = 48_000.0;
const FRAMES: usize = 512;
const TIME: Duration = Duration::from_millis(500);

pub fn bench(print: impl Fn(&str) -> Result<(), String>) -> Result<(), String> {
    if cfg!(debug_assertions) {
        print("warning: this is a debug build; use --release for real numbers\n")?;
    }
    print("48 kHz stereo, 512-frame blocks, EQ + 6 dB boost + limiter, one thread\n")?;
    let noise = noise();
    for layout in [EqLayout::Ten, EqLayout::ThirtyOne] {
        let mut engine = Engine::new(RATE, 2).map_err(|e| format!("{e:?}"))?;
        let mut eq_gains_db = [3.0; MAX_BANDS];
        eq_gains_db.iter_mut().step_by(2).for_each(|g| *g = -3.0);
        engine.set_settings(&Settings {
            boost_db: 6.0,
            eq_layout: layout,
            eq_gains_db,
            ..Settings::default()
        });

        // The first round warms up caches and lets the smoothed settings settle.
        measure(&mut engine, &noise, TIME / 5);
        let (frames, seconds) = measure(&mut engine, &noise, TIME);
        print(&format!(
            "{:2} bands: {:8.2} ns/frame, {:6.0}x realtime\n",
            layout.band_count(),
            seconds * 1e9 / frames,
            frames / f64::from(RATE) / seconds
        ))?;
    }
    Ok(())
}

fn measure(engine: &mut Engine, noise: &[f32], time: Duration) -> (f64, f64) {
    let mut block = [0.0; FRAMES * 2];
    let mut busy = Duration::ZERO;
    let mut blocks = 0u32;
    let start = Instant::now();
    while start.elapsed() < time {
        block.copy_from_slice(noise);
        let t = Instant::now();
        engine.process(black_box(&mut block));
        busy += t.elapsed();
        black_box(&block);
        blocks += 1;
    }
    (
        f64::from(blocks) * FRAMES as f64,
        busy.as_secs_f64().max(1e-9),
    )
}

fn noise() -> Vec<f32> {
    let mut x = 0x2545_F491u32;
    let next = || {
        // Marsaglia xorshift32.
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * 0.5
    };
    std::iter::repeat_with(next).take(FRAMES * 2).collect()
}
