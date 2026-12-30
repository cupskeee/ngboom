//! System-wide processing on macOS 14.2+ through Core Audio process taps.
#![cfg(target_os = "macos")]
mod mapping;
mod render;
mod sys;

use mapping::{Route, StreamKind, tap_stream};
use ngboom_core::{Engine, SharedSettings};
use render::{Context, Counters, Mapping, io_proc};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use sys::{Aggregate, INPUT, InstanceLock, Io, OUTPUT, ObjectId, StreamFormat, Tap, get};

/// The HAL publishes a new aggregate device's streams asynchronously.
const READY_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_INTERVAL: Duration = Duration::from_secs(1);
/// Wireless devices can take seconds to deliver the first callback.
const FIRST_CALLBACK_TIMEOUT: Duration = Duration::from_secs(5);
const STALL_TIMEOUT: Duration = Duration::from_secs(2);
/// How long to stay live on pure silence while another process claims to be playing.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(5);
/// Comparing all formats takes about 20 property reads, so not on every poll.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub sample_rate: f32,
    pub channels: u32,
    pub callbacks: u64,
    /// False while only listening: other processes are audible directly, unprocessed.
    pub processing: bool,
    /// Highest absolute input sample since the previous call to `stats`.
    pub input_peak: f32,
    /// The same for the output, which runs about 2 ms late: a peak at the very end of one
    /// period shows up here in the next one.
    pub output_peak: f32,
    pub gain_reduction_db: f32,
    /// Panics caught in the audio callback; non-zero means audio is passing through unprocessed.
    pub faults: u64,
}

/// An output device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    /// Stays the same when the device is reconnected. Empty if macOS does not give one.
    pub uid: String,
    pub name: String,
}

/// Called with the output device before anything plays on it. Settings stored here are in
/// effect from the first sample, so a boost can be lowered before it reaches a new device.
pub type BeforeOutput = Box<dyn FnMut(&Output) + Send + Sync>;

/// Everything the pipeline was built for. Any difference later means it must be rebuilt.
#[derive(Debug, PartialEq)]
struct Layout {
    rate: f64,
    tap: StreamFormat,
    inputs: Vec<StreamFormat>,
    outputs: Vec<StreamFormat>,
    tap_stream: usize,
    route: Route,
}

impl Layout {
    fn read(device: ObjectId, aggregate: ObjectId, tap: ObjectId) -> Result<Self, Error> {
        if get::<u32>(device, b"livn", sys::GLOBAL)? == 0 {
            return Err(Error("the output device was disconnected".into()));
        }
        let rate: f64 = get(device, b"nsrt", sys::GLOBAL)?;
        let tap: StreamFormat = get(tap, b"tfmt", sys::GLOBAL)?;
        let (inputs, input_kinds) = read_streams(aggregate, INPUT)?;
        let (outputs, output_kinds) = read_streams(aggregate, OUTPUT)?;
        let (_, device_inputs) = read_streams(device, INPUT)?;
        let (_, device_outputs) = read_streams(device, OUTPUT)?;

        let channels = |kinds: &[StreamKind]| kinds.iter().map(|k| k.channels).sum::<u32>();
        let output_channels = channels(&output_kinds);
        if output_channels != channels(&device_outputs) {
            return Err(Error(
                "the output device cannot be used in an aggregate device".into(),
            ));
        }
        let preferred = get(device, b"dch2", OUTPUT).ok();
        let route = Route::new(output_channels as usize, preferred)
            .ok_or_else(|| Error("the output device has no output channels".into()))?;
        let tap_stream =
            tap_stream(&input_kinds, &device_inputs, tap.channels).map_err(|e| Error(e.into()))?;

        let aggregate_rate: f64 = get(aggregate, b"nsrt", sys::GLOBAL)?;
        let ours = [&tap, &inputs[tap_stream]].into_iter().chain(&outputs);
        for format in ours {
            if !format.is_f32() {
                return Err(Error(format!("unsupported sample format: {format:?}")));
            }
            for other in [format.sample_rate, aggregate_rate] {
                if (other - rate).abs() > 0.5 {
                    return Err(Error(format!(
                        "sample rate mismatch: output device {rate} Hz, stream {other} Hz"
                    )));
                }
            }
        }
        Ok(Self {
            rate,
            tap,
            inputs,
            outputs,
            tap_stream,
            route,
        })
    }

    /// The tap's left and right channels within the whole input buffer list.
    fn tap_channels(&self) -> [usize; 2] {
        let before = self.inputs[..self.tap_stream].iter().map(|f| f.channels);
        let first = before.sum::<u32>() as usize;
        [first, first + usize::from(self.tap.channels > 1)]
    }
}

/// The global tap can run at another rate than the output device: 48 kHz while Bluetooth
/// headphones play at 44.1 kHz. A tap on the device itself has the device's rate, but also its
/// channels, so it is only used where that means one mono or stereo stream.
fn open_tap(device: ObjectId, mute: bool) -> Result<Tap, Error> {
    let own = sys::own_process_object()?;
    let tap = Tap::global(own, mute)?;
    let format: StreamFormat = get(tap.0, b"tfmt", sys::GLOBAL)?;
    let rate: f64 = get(device, b"nsrt", sys::GLOBAL)?;
    let (outputs, _) = read_streams(device, OUTPUT)?;
    if needs_device_tap(format.sample_rate, rate, &outputs) {
        drop(tap);
        return Tap::on_device(own, mute, device);
    }
    Ok(tap)
}

fn needs_device_tap(tap_rate: f64, device_rate: f64, outputs: &[StreamFormat]) -> bool {
    (tap_rate - device_rate).abs() > 0.5 && matches!(outputs, [only] if only.channels <= 2)
}

fn read_streams(
    device: ObjectId,
    scope: u32,
) -> Result<(Vec<StreamFormat>, Vec<StreamKind>), Error> {
    let mut formats = Vec::new();
    let mut kinds = Vec::new();
    for stream in sys::streams(device, scope)? {
        let format: StreamFormat = get(stream, b"sfmt", sys::GLOBAL)?;
        kinds.push(StreamKind {
            channels: format.channels,
            terminal: get(stream, b"term", sys::GLOBAL).unwrap_or(0),
        });
        formats.push(format);
    }
    Ok((formats, kinds))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Keep,
    /// Build a new pipeline that processes (`live`) or only listens.
    Rebuild {
        live: bool,
    },
    /// Audio IO stands still: close the pipeline so other processes become audible again.
    Close,
}

/// Decides when a pipeline must be replaced. Kept free of system calls so it can be tested.
struct Watch {
    live: bool,
    callbacks: u64,
    called: Instant,
    started: bool,
    sounds: u64,
    heard: Instant,
    checked: Instant,
}

impl Watch {
    fn new(live: bool, callbacks: u64, sounds: u64, now: Instant) -> Self {
        Self {
            live,
            callbacks,
            called: now,
            started: false,
            sounds,
            heard: now,
            checked: now,
        }
    }

    /// `playing`: whether another process has audio output running.
    /// `changed`: whether the device or a format differs; true asks for a thorough check.
    fn next(
        &mut self,
        callbacks: u64,
        sounds: u64,
        now: Instant,
        playing: impl FnOnce() -> bool,
        changed: impl FnOnce(bool) -> bool,
    ) -> Action {
        if callbacks != self.callbacks {
            (self.callbacks, self.called, self.started) = (callbacks, now, true);
        }
        let timeout = if self.started {
            STALL_TIMEOUT
        } else {
            FIRST_CALLBACK_TIMEOUT
        };
        if now.duration_since(self.called) >= timeout {
            return Action::Close;
        }
        if sounds != self.sounds {
            (self.sounds, self.heard) = (sounds, now);
            if !self.live {
                return Action::Rebuild { live: true };
            }
        }
        // Something plays but the tap delivers zeros, as without permission: unmute it.
        if self.live && now.duration_since(self.heard) >= SILENCE_TIMEOUT && playing() {
            return Action::Rebuild { live: false };
        }
        let thorough = now.duration_since(self.checked) >= CHECK_INTERVAL;
        if thorough {
            self.checked = now;
        }
        if changed(thorough) {
            return Action::Rebuild { live: self.live };
        }
        Action::Keep
    }
}

/// Fields drop in declaration order, which is the required teardown order.
struct Pipeline {
    _io: Io<Context>,
    aggregate: Aggregate,
    tap: Tap,
    device: ObjectId,
    layout: Layout,
    watch: Watch,
}

impl Pipeline {
    // On an early return the locals drop in reverse order: callback, aggregate device, tap.
    /// `live`: mute the other processes and play their processed sound instead.
    /// Sets `refused` if it fails because of what `device` is or offers.
    fn start(
        device: ObjectId,
        settings: &Arc<SharedSettings>,
        counters: &Arc<Counters>,
        live: bool,
        refused: &mut bool,
    ) -> Result<Self, Error> {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let tap = open_tap(device, live)?;
        let serial = SERIAL.fetch_add(1, Relaxed);
        let uid = format!("io.github.ngboom.{}.{serial}", std::process::id());
        let aggregate = Aggregate::new(device, &tap, &uid)?;

        let deadline = Instant::now() + READY_TIMEOUT;
        let layout = loop {
            match Layout::read(device, aggregate.0, tap.0) {
                Ok(layout) => break layout,
                Err(e) if Instant::now() >= deadline => {
                    *refused = true;
                    return Err(e);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        let engine = Engine::new(layout.rate as f32, 2)
            .map_err(|e| Error(format!("cannot process {} Hz audio: {e:?}", layout.rate)))?;
        let mapping = Mapping::new(layout.tap_channels(), layout.route);
        let context = Box::new(Context::new(
            engine,
            settings.clone(),
            counters.clone(),
            live,
            mapping,
        ));
        let inside = Arc::clone(&context.inside);
        // SAFETY: `io_proc` expects a `*mut Context` and clears its `inside` flag last.
        let io = unsafe { Io::new(aggregate.0, io_proc, context, inside)? };
        if layout.inputs.len() > 1 {
            io.use_only_input(layout.tap_stream, layout.inputs.len())?;
        }
        counters.faults.store(0, Relaxed);
        let (callbacks, sounds) = counters.progress();
        io.start()?;
        Ok(Self {
            _io: io,
            aggregate,
            tap,
            device,
            layout,
            watch: Watch::new(live, callbacks, sounds, Instant::now()),
        })
    }

    fn next(&mut self, counters: &Counters) -> Action {
        let (device, aggregate, tap) = (self.device, self.aggregate.0, self.tap.0);
        let layout = &self.layout;
        let changed = |thorough| {
            sys::default_output_device().ok() != Some(device)
                || thorough && Layout::read(device, aggregate, tap).ok().as_ref() != Some(layout)
        };
        let (callbacks, sounds) = counters.progress();
        let now = Instant::now();
        self.watch
            .next(callbacks, sounds, now, sys::others_playing, changed)
    }
}

/// A running session. Dropping it stops processing and restores normal system audio.
///
/// Until the first sound is captured it only listens and leaves system audio alone, because
/// without permission macOS delivers silence, and muting would silence the Mac. The next `poll`
/// after the first sound starts processing. At most one session per user can exist.
pub struct Session {
    pipeline: Option<Pipeline>,
    settings: Arc<SharedSettings>,
    counters: Arc<Counters>,
    /// How the next pipeline starts.
    live: bool,
    failure: Option<(Instant, String)>,
    refused: bool,
    output: Option<Output>,
    before_output: BeforeOutput,
    // Last, so another session cannot start before this one is gone.
    _lock: InstanceLock,
}

impl Session {
    pub fn start(settings: Arc<SharedSettings>) -> Result<Self, Error> {
        let mut session = Self::open(settings, Box::new(|_| {}))?;
        session.build()?;
        Ok(session)
    }

    /// Like `start`, but leaves starting to the first `poll`, so that a problem with the output
    /// device does not end the session.
    pub fn open(settings: Arc<SharedSettings>, before_output: BeforeOutput) -> Result<Self, Error> {
        sys::require_supported_os()?;
        let lock = InstanceLock::acquire()?;
        sys::use_hal_notification_thread();
        Ok(Self {
            pipeline: None,
            settings,
            counters: Arc::default(),
            live: false,
            failure: None,
            refused: false,
            output: None,
            before_output,
            _lock: lock,
        })
    }

    fn build(&mut self) -> Result<(), Error> {
        // The old tap must be gone first, or the new one would capture nothing.
        self.pipeline = None;
        self.refused = false;
        let device = sys::default_output_device()?;
        let output = self.output.insert(sys::output(device));
        (self.before_output)(output);
        self.pipeline = Some(Pipeline::start(
            device,
            &self.settings,
            &self.counters,
            self.live,
            &mut self.refused,
        )?);
        Ok(())
    }

    /// The output device last used or tried.
    pub fn output(&self) -> Option<&Output> {
        self.output.as_ref()
    }

    /// Whether the last error came from the output device itself, so that only another device
    /// or other device settings will help.
    pub fn refused(&self) -> bool {
        self.refused
    }

    /// Whether another process has audio output running, even if it plays silence. If this
    /// stays true while nothing is captured, macOS may be withholding the permission.
    pub fn others_playing(&self) -> bool {
        sys::others_playing()
    }

    pub fn stats(&self) -> Stats {
        let c = &self.counters;
        let running = self.pipeline.as_ref();
        Stats {
            sample_rate: running.map_or(0.0, |p| p.layout.rate as f32),
            channels: running.map_or(0, |_| 2),
            processing: running.is_some_and(|p| p.watch.live),
            callbacks: c.callbacks.load(Relaxed),
            input_peak: f32::from_bits(c.input_peak.swap(0, Relaxed)),
            output_peak: f32::from_bits(c.output_peak.swap(0, Relaxed)),
            gain_reduction_db: f32::from_bits(c.gain_reduction_db.load(Relaxed)),
            faults: c.faults.load(Relaxed),
        }
    }
    /// Call regularly from a normal thread: starts processing at the first sound, follows
    /// default-output-device and format changes, and restarts stalled audio.
    ///
    /// An error means system audio is currently unprocessed. The session stays usable, and
    /// later calls try again, at most once per second. May block for up to about two seconds.
    pub fn poll(&mut self) -> Result<(), Error> {
        if let Some(pipeline) = &mut self.pipeline {
            match pipeline.next(&self.counters) {
                Action::Keep => return Ok(()),
                Action::Rebuild { live } => self.live = live,
                Action::Close => {
                    self.pipeline = None;
                    let message = "the audio device stopped responding";
                    self.failure = Some((Instant::now(), message.into()));
                }
            }
        }
        if let Some((at, message)) = &self.failure
            && at.elapsed() < RETRY_INTERVAL
        {
            return Err(Error(message.clone()));
        }
        match self.build() {
            Ok(()) => {
                self.failure = None;
                Ok(())
            }
            Err(e) => {
                self.failure = Some((Instant::now(), e.0.clone()));
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_can_move_between_threads() {
        fn check<T: Send + Sync>() {}
        check::<Session>();
    }

    #[test]
    fn tap_channels_follow_the_device_inputs() {
        let format = |channels| StreamFormat {
            channels,
            ..Default::default()
        };
        let mut layout = Layout {
            rate: 48_000.0,
            tap: format(2),
            inputs: vec![format(1), format(2)],
            outputs: vec![],
            tap_stream: 1,
            route: Route::Mono,
        };
        assert_eq!(layout.tap_channels(), [1, 2]);
        layout.tap = format(1);
        assert_eq!(layout.tap_channels(), [1, 1]);
        layout.tap_stream = 0;
        assert_eq!(layout.tap_channels(), [0, 0]);
    }

    #[test]
    fn device_tap_only_for_another_rate_and_one_small_stream() {
        let format = |channels| StreamFormat {
            channels,
            ..Default::default()
        };
        assert!(needs_device_tap(48e3, 44.1e3, &[format(2)]));
        assert!(needs_device_tap(48e3, 16e3, &[format(1)]));
        assert!(!needs_device_tap(48e3, 48e3, &[format(2)]));
        assert!(!needs_device_tap(48e3, 44.1e3, &[format(6)]));
        assert!(!needs_device_tap(48e3, 44.1e3, &[format(2), format(2)]));
        assert!(!needs_device_tap(48e3, 44.1e3, &[]));
    }

    /// `next` with an unchanged device; `playing` is what other processes claim.
    fn step(watch: &mut Watch, callbacks: u64, sounds: u64, now: Instant, playing: bool) -> Action {
        watch.next(callbacks, sounds, now, || playing, |_| false)
    }

    #[test]
    fn stalled_audio_is_closed() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for live in [false, true] {
            let mut watch = Watch::new(live, 7, 0, start);
            let mut next = |callbacks, ms| step(&mut watch, callbacks, 0, at(ms), false);
            assert_eq!(next(7, 4_900), Action::Keep, "slow to start");
            assert_eq!(next(7, 5_000), Action::Close);
            assert_eq!(next(8, 5_100), Action::Keep);
            assert_eq!(next(8, 7_000), Action::Keep);
            assert_eq!(next(8, 7_100), Action::Close);
            assert_eq!(next(9, 60_000), Action::Keep, "rare polls are fine");
        }
    }

    #[test]
    fn muting_starts_only_after_sound() {
        let start = Instant::now();
        let mut watch = Watch::new(false, 0, 3, start);
        for i in 1..100 {
            let now = start + Duration::from_secs(i);
            assert_eq!(step(&mut watch, i, 3, now, true), Action::Keep);
        }
        let now = start + Duration::from_secs(100);
        assert_eq!(
            step(&mut watch, 100, 4, now, true),
            Action::Rebuild { live: true }
        );
    }

    #[test]
    fn lasting_silence_unmutes_only_if_something_plays() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut watch = Watch::new(true, 0, 0, start);
        assert_eq!(step(&mut watch, 1, 1, at(1), true), Action::Keep);
        assert_eq!(step(&mut watch, 2, 1, at(5), true), Action::Keep);
        assert_eq!(step(&mut watch, 3, 1, at(6), false), Action::Keep, "paused");
        assert_eq!(
            step(&mut watch, 4, 1, at(7), true),
            Action::Rebuild { live: false }
        );
        assert_eq!(step(&mut watch, 5, 2, at(8), true), Action::Keep);
    }

    #[test]
    fn device_changes_rebuild_in_the_same_mode() {
        let start = Instant::now();
        for live in [false, true] {
            let mut watch = Watch::new(live, 0, 0, start);
            let mut thorough = Vec::new();
            for i in 1..=8 {
                let now = start + Duration::from_millis(i * 250);
                let action = watch.next(
                    i,
                    0,
                    now,
                    || false,
                    |t| {
                        thorough.push(t);
                        i == 8
                    },
                );
                let expected = if i == 8 {
                    Action::Rebuild { live }
                } else {
                    Action::Keep
                };
                assert_eq!(action, expected);
            }
            // The full comparison runs once per second.
            assert_eq!(thorough, [false, false, false, true].repeat(2));
        }
    }

    /// Reads properties only: starts no IO and creates nothing. Needs audio hardware.
    #[test]
    #[ignore = "reads this machine's audio device properties"]
    fn read_only_hal_queries() {
        sys::use_hal_notification_thread();
        let device = sys::default_output_device().unwrap();
        assert_ne!(sys::own_process_object().unwrap(), 0);
        println!("others playing: {}", sys::others_playing());
        let rate: f64 = get(device, b"nsrt", sys::GLOBAL).unwrap();
        println!("{:?}", sys::output(device));
        let (outputs, _) = read_streams(device, OUTPUT).unwrap();
        let (inputs, _) = read_streams(device, INPUT).unwrap();
        println!("rate {rate}, outputs {outputs:?}, inputs {inputs:?}");
        assert!(outputs.iter().all(StreamFormat::is_f32));
    }

    /// Creates the tap and the aggregate device but starts no IO, so nothing is recorded or muted.
    #[test]
    #[ignore = "creates a tap and an aggregate device on this machine"]
    fn formats_without_io() {
        sys::use_hal_notification_thread();
        let device = sys::default_output_device().unwrap();
        let tap = open_tap(device, false).unwrap();
        let uid = format!("io.github.ngboom.test.{}", std::process::id());
        let aggregate = Aggregate::new(device, &tap, &uid).unwrap();
        println!("{:?}", sys::output(device));
        for wait in [0, 100, 1000, 1500] {
            std::thread::sleep(Duration::from_millis(wait));
            let rate = |id| get::<f64>(id, b"nsrt", sys::GLOBAL);
            println!("after {wait} ms more");
            println!("  device    {:?}", rate(device));
            println!("  aggregate {:?}", rate(aggregate.0));
            println!(
                "  tap       {:?}",
                get::<StreamFormat>(tap.0, b"tfmt", sys::GLOBAL)
            );
            println!(
                "  inputs    {:?}",
                read_streams(aggregate.0, INPUT).map(|s| s.0)
            );
            println!(
                "  outputs   {:?}",
                read_streams(aggregate.0, OUTPUT).map(|s| s.0)
            );
            println!("  layout    {:?}", Layout::read(device, aggregate.0, tap.0));
        }
    }
}
