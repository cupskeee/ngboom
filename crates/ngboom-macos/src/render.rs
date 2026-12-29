//! The audio callback. Nothing here allocates, locks, waits or does I/O.
use crate::mapping::{Buffer, Route, frames, peak, read_channel, write_channel};
use crate::sys::{AudioBuffer, AudioBufferList, ObjectId};
use ngboom_core::{Engine, SharedSettings};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Relaxed, Release},
};

const BLOCK_FRAMES: usize = 512;

#[derive(Default)]
pub struct Counters {
    pub callbacks: AtomicU64,
    pub faults: AtomicU64,
    /// Callbacks in which the tap delivered a non-zero sample.
    pub sounds: AtomicU64,
    /// Bits of non-negative finite floats, which order like the floats themselves.
    pub input_peak: AtomicU32,
    pub output_peak: AtomicU32,
    pub gain_reduction_db: AtomicU32,
}

impl Counters {
    /// Callbacks so far, and how many of them had sound.
    pub fn progress(&self) -> (u64, u64) {
        (self.callbacks.load(Relaxed), self.sounds.load(Relaxed))
    }
}

pub struct Context {
    pub engine: Engine,
    pub settings: Arc<SharedSettings>,
    pub settings_version: u32,
    pub counters: Arc<Counters>,
    /// False while the tapped processes are still audible: only listen, and play silence.
    pub live: bool,
    /// True while the callback runs.
    pub inside: Arc<AtomicBool>,
    pub io: Mapping,
}

impl Context {
    /// Starts with the current settings in full effect: ramping up from neutral gains would
    /// play the first 20 ms too loud or too quiet.
    pub fn new(
        mut engine: Engine,
        settings: Arc<SharedSettings>,
        counters: Arc<Counters>,
        live: bool,
        io: Mapping,
    ) -> Self {
        let mut settings_version = 0;
        if let Some(current) = settings.load_if_changed(&mut settings_version) {
            engine.set_settings(&current);
            engine.reset();
        }
        Self {
            engine,
            settings,
            settings_version,
            counters,
            live,
            inside: Arc::default(),
            io,
        }
    }
}

pub struct Mapping {
    /// Channels of the tap within the whole input buffer list.
    tap: [usize; 2],
    route: Route,
    faulted: bool,
    scratch: [f32; BLOCK_FRAMES * 2],
}

impl Mapping {
    pub fn new(tap: [usize; 2], route: Route) -> Self {
        Self {
            tap,
            route,
            faulted: false,
            scratch: [0.0; BLOCK_FRAMES * 2],
        }
    }

    /// Run `process`; if it panics, redo this cycle unprocessed and never call it again.
    fn cycle(
        &mut self,
        input: &[AudioBuffer],
        output: &[AudioBuffer],
        counters: &Counters,
        process: impl FnMut(&mut [f32]),
    ) {
        if !self.faulted {
            let run = AssertUnwindSafe(|| self.render(input, output, counters, process));
            let Err(panic) = catch_unwind(run) else {
                return;
            };
            // Freeing the payload is not real-time safe, and its Drop could panic again.
            std::mem::forget(panic);
            self.faulted = true;
            counters.faults.fetch_add(1, Relaxed);
        }
        self.render(input, output, counters, |_| {});
    }

    fn render(
        &mut self,
        input: &[AudioBuffer],
        output: &[AudioBuffer],
        counters: &Counters,
        mut process: impl FnMut(&mut [f32]),
    ) {
        let total = match self.route {
            Route::Mono => frames(writers(output), 0),
            Route::Stereo(l, r) => frames(writers(output), l).max(frames(writers(output), r)),
        };
        let (mut input_peak, mut output_peak) = (0.0f32, 0.0f32);
        for start in (0..total).step_by(BLOCK_FRAMES) {
            let block = &mut self.scratch[..(total - start).min(BLOCK_FRAMES) * 2];
            for (side, channel) in self.tap.into_iter().enumerate() {
                read_channel(readers(input), channel, start, block, side);
            }
            input_peak = input_peak.max(peak(block));
            process(block);
            output_peak = output_peak.max(peak(block));
            let pairs = block.as_chunks::<2>().0.iter();
            match self.route {
                Route::Mono => {
                    let mix = pairs.map(|f| 0.5 * (f[0] + f[1]));
                    write_channel(writers(output), 0, start, mix);
                }
                Route::Stereo(l, r) => {
                    write_channel(writers(output), l, start, pairs.clone().map(|f| f[0]));
                    write_channel(writers(output), r, start, pairs.map(|f| f[1]));
                }
            }
        }
        if input_peak > 0.0 {
            counters.sounds.fetch_add(1, Relaxed);
        }
        counters.input_peak.fetch_max(input_peak.to_bits(), Relaxed);
        counters
            .output_peak
            .fetch_max(output_peak.to_bits(), Relaxed);
    }
}

/// Sample pointer and count, or `None` for a disabled or malformed buffer.
fn samples(b: &AudioBuffer) -> Option<(*mut f32, usize)> {
    let data = b.data.cast::<f32>();
    (!data.is_null() && data.is_aligned()).then_some((data, b.bytes as usize / 4))
}

fn readers(list: &[AudioBuffer]) -> impl Iterator<Item = Buffer<&[f32]>> {
    list.iter().map(|b| Buffer {
        samples: samples(b).map_or(&[][..], |(p, n)| unsafe {
            std::slice::from_raw_parts(p, n)
        }),
        channels: b.channels as usize,
    })
}

/// Only one iterator is alive at a time, so the slices never alias.
fn writers(list: &[AudioBuffer]) -> impl Iterator<Item = Buffer<&mut [f32]>> {
    list.iter().map(|b| Buffer {
        samples: samples(b).map_or(&mut [][..], |(p, n)| unsafe {
            std::slice::from_raw_parts_mut(p, n)
        }),
        channels: b.channels as usize,
    })
}

unsafe fn buffers<'a>(list: *const AudioBufferList) -> &'a [AudioBuffer] {
    if list.is_null() {
        return &[];
    }
    unsafe {
        let first = (&raw const (*list).first).cast();
        std::slice::from_raw_parts(first, (*list).count as usize)
    }
}

/// `client` is a `*mut Context` that only this callback uses while IO runs.
pub unsafe extern "C" fn io_proc(
    _device: ObjectId,
    _now: *const c_void,
    input: *const AudioBufferList,
    _input_time: *const c_void,
    output: *mut AudioBufferList,
    _output_time: *const c_void,
    client: *mut c_void,
) -> i32 {
    let client = client.cast::<Context>();
    if client.is_null() {
        return 0;
    }
    // `Io` keeps the flag alive until it is cleared; the context may be freed right after that.
    let inside = unsafe { Arc::as_ptr(&(*client).inside) };
    unsafe { (*inside).store(true, Relaxed) };
    let run = || {
        let context = unsafe { &mut *client };
        let (input, output) = unsafe { (buffers(input), buffers(output)) };
        let Context {
            engine,
            settings,
            settings_version,
            counters,
            live,
            io,
            ..
        } = context;
        counters.callbacks.fetch_add(1, Relaxed);
        io.cycle(input, output, counters, |block| {
            if !*live {
                block.fill(0.0);
                return;
            }
            if let Some(new) = settings.load_if_changed(settings_version) {
                engine.set_settings(&new);
            }
            engine.process(block);
            let reduction = engine.gain_reduction_db();
            counters
                .gain_reduction_db
                .store(reduction.to_bits(), Relaxed);
        });
    };
    if let Err(panic) = catch_unwind(AssertUnwindSafe(run)) {
        std::mem::forget(panic);
    }
    unsafe { (*inside).store(false, Release) };
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use ngboom_core::Settings;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::ptr::{null, null_mut};

    struct Counting;
    thread_local!(static ALLOCATIONS: Cell<usize> = const { Cell::new(0) });

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCATIONS.set(ALLOCATIONS.get() + 1);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            ALLOCATIONS.set(ALLOCATIONS.get() + 1);
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn buffer(samples: &mut [f32], channels: u32) -> AudioBuffer {
        AudioBuffer {
            channels,
            bytes: size_of_val(samples) as u32,
            data: samples.as_mut_ptr().cast(),
        }
    }

    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames * 2).map(|i| i as f32 / 8192.0).collect()
    }

    #[test]
    fn any_frame_count_is_covered_in_blocks() {
        for frames in [0, 1, 511, 512, 513, 1300, 4096] {
            let mut input = ramp(frames);
            let mut output = vec![0.0; frames * 2];
            let counters = Counters::default();
            let mut io = Mapping::new([0, 1], Route::Stereo(0, 1));
            let (i, o) = ([buffer(&mut input, 2)], [buffer(&mut output, 2)]);
            io.cycle(&i, &o, &counters, |b| b.iter_mut().for_each(|s| *s *= 2.0));
            assert!(input.iter().zip(&output).all(|(i, o)| *o == i * 2.0));
            let peak = f32::from_bits(counters.output_peak.load(Relaxed));
            assert_eq!(peak, output.last().copied().unwrap_or(0.0));
        }
    }

    #[test]
    fn mono_output_mixes_and_surround_uses_the_pair() {
        let mut input = [1.0, 0.5, 0.0, -1.0];
        let counters = Counters::default();
        let i = [buffer(&mut input, 2)];
        let mut mono = [0.0; 2];
        let o = [buffer(&mut mono, 1)];
        Mapping::new([0, 1], Route::Mono).cycle(&i, &o, &counters, |_| {});
        assert_eq!(mono, [0.75, -0.5]);
        // Two output streams: a disabled one, then four channels.
        let mut wide = [0.0; 8];
        let disabled = AudioBuffer {
            channels: 2,
            bytes: 16,
            data: null_mut(),
        };
        let o = [disabled, buffer(&mut wide, 4)];
        Mapping::new([0, 1], Route::Stereo(4, 5)).cycle(&i, &o, &counters, |_| {});
        assert_eq!(wide, [0.0, 0.0, 1.0, 0.5, 0.0, 0.0, 0.0, -1.0]);
    }

    #[test]
    fn panic_passes_input_through_and_counts_once() {
        let mut input = ramp(1000);
        let mut output = vec![0.0; 2000];
        let counters = Counters::default();
        let mut io = Mapping::new([0, 1], Route::Stereo(0, 1));
        let (i, o) = ([buffer(&mut input, 2)], [buffer(&mut output, 2)]);
        let mut calls = 0;
        for _ in 0..2 {
            io.cycle(&i, &o, &counters, |b| {
                calls += 1;
                b.fill(9.0);
                assert!(calls < 2, "second block fails");
            });
            assert_eq!(input, output);
        }
        assert_eq!(calls, 2);
        assert_eq!(counters.faults.load(Relaxed), 1);
    }

    fn context() -> Context {
        context_with(&Settings {
            boost_db: 12.0,
            ..Settings::default()
        })
    }

    fn context_with(settings: &Settings) -> Context {
        Context::new(
            Engine::new(48_000.0, 2).unwrap(),
            Arc::new(SharedSettings::new(settings)),
            Arc::default(),
            true,
            Mapping::new([0, 1], Route::Stereo(0, 1)),
        )
    }

    /// One callback with a constant input level; returns the output.
    fn play(context: &mut Context, input: &mut [f32]) -> Vec<f32> {
        let mut output = vec![9.0; input.len()];
        let i = AudioBufferList {
            count: 1,
            first: [buffer(input, 2)],
        };
        let mut o = AudioBufferList {
            count: 1,
            first: [buffer(&mut output, 2)],
        };
        call(&i, &mut o, (&raw mut *context).cast());
        output
    }

    #[test]
    fn settings_apply_from_the_first_sample_and_follow_changes() {
        let quiet = Settings {
            preamp_db: -24.0,
            ..Settings::default()
        };
        let mut context = context_with(&quiet);
        let delay = context.engine.latency_frames() * 2;
        let level = 0.5 * ngboom_core::math::db_to_gain(-24.0);
        let out = play(&mut context, &mut [0.5; 9600]);
        assert!(out[..delay].iter().all(|s| *s == 0.0));
        assert!(out[delay..].iter().all(|s| (s - level).abs() < 1e-5));

        context.settings.store(&Settings::default());
        let out = play(&mut context, &mut [0.5; 9600]);
        assert!((out[9599] - 0.5).abs() < 1e-5, "{}", out[9599]);
    }

    /// Why a status line can show more output than input although nothing was amplified.
    #[test]
    fn a_peak_at_the_end_of_a_window_is_output_in_the_next() {
        let mut context = context_with(&Settings::default());
        let counters = context.counters.clone();
        let peaks = || {
            let take = |p: &AtomicU32| f32::from_bits(p.swap(0, Relaxed));
            (take(&counters.input_peak), take(&counters.output_peak))
        };
        let mut late = [0.1; 1024];
        late[1020] = 0.5;
        play(&mut context, &mut late);
        assert_eq!(peaks(), (0.5, 0.1));
        play(&mut context, &mut [0.1; 1024]);
        assert_eq!(peaks(), (0.1, 0.5));
    }

    #[test]
    fn callback_marks_itself_as_running() {
        let mut context = context();
        let inside = Arc::clone(&context.inside);
        let done = AtomicBool::new(false);
        let seen = std::thread::scope(|scope| {
            let watcher = scope.spawn(|| {
                while !done.load(Relaxed) {
                    if inside.load(Relaxed) {
                        return true;
                    }
                }
                false
            });
            let start = std::time::Instant::now();
            while !watcher.is_finished() && start.elapsed().as_secs() < 10 {
                play(&mut context, &mut [0.1; 8192]);
            }
            done.store(true, Relaxed);
            watcher.join().unwrap()
        });
        assert!(seen);
        assert!(!inside.load(Relaxed));
    }

    fn call(input: *const AudioBufferList, output: *mut AudioBufferList, client: *mut c_void) {
        let status = unsafe { io_proc(0, null(), input, null(), output, null(), client) };
        assert_eq!(status, 0);
    }

    #[test]
    fn callback_never_allocates_and_output_is_finite() {
        let mut context = context();
        let counters = context.counters.clone();
        let client = (&raw mut context).cast();
        let mut input = ramp(700);
        input[3] = f32::NAN;
        input[4] = f32::INFINITY;
        let mut output = vec![0.0; 1400];
        let i = AudioBufferList {
            count: 1,
            first: [buffer(&mut input, 2)],
        };
        let mut o = AudioBufferList {
            count: 1,
            first: [buffer(&mut output, 2)],
        };
        let before = ALLOCATIONS.get();
        for _ in 0..20 {
            call(&i, &mut o, client);
        }
        assert_eq!(ALLOCATIONS.get(), before);
        assert!(output.iter().all(|s| s.is_finite()));
        assert_eq!(counters.callbacks.load(Relaxed), 20);
        assert_eq!(counters.faults.load(Relaxed), 0);
        assert!(!context.inside.load(Relaxed));
    }

    #[test]
    fn listening_plays_silence_and_notices_sound() {
        let mut context = context();
        context.live = false;
        let counters = context.counters.clone();
        let client = (&raw mut context).cast();
        for level in [0.0, 1e-6] {
            let mut input = [level; 1400];
            let mut output = [9.0; 1400];
            let i = AudioBufferList {
                count: 1,
                first: [buffer(&mut input, 2)],
            };
            let mut o = AudioBufferList {
                count: 1,
                first: [buffer(&mut output, 2)],
            };
            call(&i, &mut o, client);
            assert_eq!(output, [0.0; 1400]);
            assert_eq!(counters.sounds.load(Relaxed), u64::from(level > 0.0));
        }
    }

    #[test]
    fn callback_survives_null_pointers() {
        let mut context = context();
        call(null(), null_mut(), null_mut());
        call(null(), null_mut(), (&raw mut context).cast());
    }
}
