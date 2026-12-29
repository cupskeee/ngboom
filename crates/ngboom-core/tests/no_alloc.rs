//! Proves that the audio-thread API never touches the heap.
use ngboom_core::{Engine, EqLayout, MAX_BANDS, Settings, SharedSettings, presets::PRESETS};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

struct Counting;
// Per thread, so the test harness cannot disturb the count.
thread_local!(static HEAP_CALLS: Cell<usize> = const { Cell::new(0) });

// The default `realloc` and `alloc_zeroed` go through these two.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HEAP_CALLS.set(HEAP_CALLS.get() + 1);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HEAP_CALLS.set(HEAP_CALLS.get() + 1);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn heap_calls(f: impl FnOnce()) -> usize {
    let before = HEAP_CALLS.get();
    f();
    HEAP_CALLS.get() - before
}

#[test]
fn counter_sees_heap_use() {
    assert_eq!(heap_calls(|| drop(black_box(Box::new(1)))), 2);
}

#[test]
fn audio_thread_api_never_allocates() {
    let flat = Settings::default();
    let mut sequence = vec![
        Settings {
            preamp_db: 24.0,
            boost_db: 24.0,
            eq_gains_db: [20.0; MAX_BANDS],
            ..flat
        },
        Settings {
            eq_layout: EqLayout::ThirtyOne,
            eq_gains_db: std::array::from_fn(|i| if i % 2 == 0 { 20.0 } else { -20.0 }),
            ..flat
        },
        Settings {
            bypass: true,
            ..flat
        },
        Settings {
            limiter_enabled: false,
            eq_enabled: false,
            ..flat
        },
        Settings {
            preamp_db: f32::NAN,
            boost_db: f32::INFINITY,
            ceiling_db: f32::NEG_INFINITY,
            eq_gains_db: [f32::NAN; MAX_BANDS],
            ..flat
        },
    ];
    sequence.extend(PRESETS.iter().map(|p| Settings {
        eq_layout: EqLayout::ThirtyOne,
        eq_gains_db: p.gains_for(EqLayout::ThirtyOne),
        ..flat
    }));

    for rate in [8_000.0, 44_100.0, 48_000.0, 384_000.0] {
        for channels in [1, 2, 6, 8] {
            let mut engine = Box::new(Engine::new(rate, channels).unwrap());
            let shared = SharedSettings::new(&flat);
            let mut version = 0;
            let mut loads = 0;
            // A trailing partial frame and bad samples are included.
            let mut audio: Vec<f32> = (0..700 * channels + channels - 1)
                .map(|i| match i % 97 {
                    5 => f32::NAN,
                    6 => f32::INFINITY,
                    7 => f32::MAX,
                    8 => 1e-42,
                    n => n as f32 / 97.0 - 0.5,
                })
                .collect();
            let calls = heap_calls(|| {
                for settings in &sequence {
                    shared.store(settings);
                    for _ in 0..3 {
                        if let Some(new) = shared.load_if_changed(&mut version) {
                            engine.set_settings(&new);
                            loads += 1;
                        }
                        engine.process(black_box(&mut audio));
                        black_box((engine.gain_reduction_db(), engine.latency_frames()));
                    }
                }
                engine.reset();
            });
            assert_eq!(calls, 0, "{rate} Hz, {channels} ch");
            assert_eq!(loads, sequence.len());
        }
    }
}
