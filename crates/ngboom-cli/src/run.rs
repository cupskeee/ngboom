//! Live processing: session lifetime, settings file and status line.
use crate::options::{RunOptions, Tuning};
use crate::signals;
use backend::Backend;
use ngboom_core::{Settings, SharedSettings};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const INTERVAL: Duration = Duration::from_millis(250);
/// Status lines go to a log this often when stdout is not a terminal.
const LOG_INTERVAL: Duration = Duration::from_secs(5);
/// macOS reports a missing permission only as silence.
const SILENCE_HINT_AFTER: Duration = Duration::from_secs(5);
const SILENCE_HINT: &str = "capturing nothing but silence; if something is playing, allow \
    Ngboom under System Settings > Privacy & Security > Screen & System Audio Recording";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

trait Live {
    /// An error means audio is unprocessed for now; the next call tries again.
    fn poll(&mut self) -> Result<(), String>;
    fn status(&self) -> String;
    /// False while the session only listens, waiting for sound.
    fn processing(&self) -> bool;
    /// Resets to 0 when the session rebuilds itself.
    fn faults(&self) -> u64;
}

#[cfg(target_os = "macos")]
mod backend {
    use super::*;

    pub struct Backend {
        session: ngboom_macos::Session,
        stats: ngboom_macos::Stats,
    }

    impl Backend {
        pub fn start(settings: Arc<SharedSettings>) -> Result<Self, String> {
            let session = ngboom_macos::Session::start(settings).map_err(|e| e.to_string())?;
            Ok(Self {
                session,
                stats: Default::default(),
            })
        }
    }

    impl Live for Backend {
        fn poll(&mut self) -> Result<(), String> {
            self.session.poll().map_err(|e| e.to_string())?;
            self.stats = self.session.stats();
            Ok(())
        }
        fn status(&self) -> String {
            let s = &self.stats;
            if !s.processing {
                return "waiting for sound; nothing is processed yet".into();
            }
            let db = |peak| ngboom_core::math::gain_to_db(peak).max(-99.0);
            format!(
                "{:.0} Hz {} ch | in {:5.1} dB | out {:5.1} dB | limiter {:5.1} dB",
                s.sample_rate,
                s.channels,
                db(s.input_peak),
                db(s.output_peak),
                s.gain_reduction_db
            )
        }
        fn processing(&self) -> bool {
            self.stats.processing
        }
        fn faults(&self) -> u64 {
            self.stats.faults
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod backend {
    use super::*;

    pub enum Backend {}

    impl Backend {
        pub fn start(_settings: Arc<SharedSettings>) -> Result<Self, String> {
            Err("'run' only works on macOS so far; 'ngboom render' works here".into())
        }
    }

    impl Live for Backend {
        fn poll(&mut self) -> Result<(), String> {
            match *self {}
        }
        fn status(&self) -> String {
            match *self {}
        }
        fn processing(&self) -> bool {
            match *self {}
        }
        fn faults(&self) -> u64 {
            match *self {}
        }
    }
}

type Stamp = (SystemTime, u64);

struct Config {
    path: PathBuf,
    /// The version last read, whether or not it was valid.
    seen: Option<Stamp>,
    /// A newer version, read once it has stopped changing.
    pending: Option<Stamp>,
}

impl Config {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            seen: None,
            pending: None,
        }
    }

    fn error(&self, e: impl std::fmt::Display) -> String {
        format!("{}: {e}", self.path.display())
    }

    fn stamp(&self) -> Result<Stamp, String> {
        let read = || -> io::Result<_> {
            let meta = std::fs::metadata(&self.path)?;
            Ok((meta.modified()?, meta.len(), meta.is_file()))
        };
        match read().map_err(|e| self.error(e))? {
            (modified, len, true) if len <= MAX_CONFIG_BYTES => Ok((modified, len)),
            _ => Err(self.error("not a small regular file")),
        }
    }

    fn read(&self) -> Result<Tuning, String> {
        let text = std::fs::read(&self.path).map_err(|e| self.error(e))?;
        Tuning::from_file(&String::from_utf8_lossy(&text)).map_err(|e| self.error(e))
    }

    fn initial(&mut self) -> Result<Tuning, String> {
        self.seen = Some(self.stamp()?);
        self.read()
    }

    /// The file's settings once it has changed and then stayed the same for two calls. Editors
    /// truncate a file and then write it, and half a file can look valid.
    fn changed(&mut self) -> Result<Option<Tuning>, String> {
        let stamp = Some(self.stamp()?);
        if stamp == self.seen {
            self.pending = None;
            return Ok(None);
        }
        if stamp != self.pending {
            self.pending = stamp;
            return Ok(None);
        }
        let tuning = self.read();
        if Some(self.stamp()?) != stamp {
            return Ok(None);
        }
        self.seen = stamp;
        if stamp.is_some_and(|(_, len)| len == 0) {
            return Err(self.error("the file is empty"));
        }
        tuning.map(Some)
    }
}

struct Control {
    base: Tuning,
    config: Option<Config>,
}

impl Control {
    fn initial(&mut self) -> Result<Settings, String> {
        match &mut self.config {
            None => self.base.settings(),
            Some(config) => {
                let top = config.initial()?;
                self.base.overridden_by(&top).settings()
            }
        }
    }

    /// Keeps the current settings while the file is missing: editors replace files in two steps.
    fn changed(&mut self) -> Result<Option<Settings>, String> {
        let Some(config) = self.config.as_mut().filter(|c| c.path.exists()) else {
            return Ok(None);
        };
        match config.changed()? {
            Some(top) => self.base.overridden_by(&top).settings().map(Some),
            None => Ok(None),
        }
    }

    fn reload(&mut self, shared: &SharedSettings) -> Result<(), String> {
        if let Some(settings) = self.changed()? {
            shared.store(&settings);
        }
        Ok(())
    }
}

/// Time and termination, replaced in tests.
trait Host {
    fn now(&self) -> Duration;
    fn sleep(&self, time: Duration);
    fn stopped(&self) -> bool;
}

struct System(Instant);

impl Host for System {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }
    fn stopped(&self) -> bool {
        signals::stopped()
    }
}

pub fn run(options: RunOptions) -> Result<(), String> {
    let config = options.config.map(Config::new);
    let mut control = Control {
        base: options.tuning,
        config,
    };
    let shared = Arc::new(SharedSettings::new(&control.initial()?));

    signals::install();
    signals::ignore_suspend();
    let mut out = io::stdout().lock();
    let terminal = out.is_terminal();
    let result = {
        // Starting blocks while macOS shows its permission prompt.
        let _ = writeln!(
            out,
            "Starting. Allow Ngboom to record system audio if asked."
        );
        let mut session = Backend::start(shared.clone())?;
        let _ = writeln!(
            out,
            "Running. Processing starts with the first sound. Press Ctrl-C to stop."
        );
        drive(
            &mut session,
            options.seconds,
            &System(Instant::now()),
            || control.reload(&shared),
            &mut out,
            terminal,
        )
    };
    // The session is closed and normal audio restored before anything else is printed.
    if terminal {
        let _ = writeln!(out);
    }
    result
}

fn drive(
    session: &mut impl Live,
    limit: Option<Duration>,
    host: &impl Host,
    mut reload: impl FnMut() -> Result<(), String>,
    out: &mut impl Write,
    terminal: bool,
) -> Result<(), String> {
    // Each problem is reported once until it changes or goes away.
    let (mut poll_error, mut config_error) = (String::new(), String::new());
    let warn = |text: &str| {
        let clear = if terminal { "\r\x1b[K" } else { "" };
        let _ = writeln!(io::stderr(), "{clear}ngboom: {text}");
    };
    let mut faults = 0;
    let mut hinted = false;
    let mut processed = Duration::ZERO;
    let mut logged: Option<Duration> = None;
    loop {
        let left = limit.map_or(INTERVAL, |l| l.saturating_sub(host.now()));
        if host.stopped() || left.is_zero() {
            return Ok(());
        }
        host.sleep(left.min(INTERVAL));

        let line = match session.poll() {
            Ok(()) => {
                poll_error.clear();
                session.status()
            }
            Err(e) => {
                if e != poll_error {
                    warn(&format!("{e}; audio is unprocessed, trying again"));
                    poll_error = e;
                }
                "not processing".into()
            }
        };
        if session.processing() {
            (processed, hinted) = (host.now(), false);
        } else if !hinted && host.now() - processed >= SILENCE_HINT_AFTER {
            hinted = true;
            warn(SILENCE_HINT);
        }
        match reload() {
            Ok(()) => config_error.clear(),
            Err(e) if e != config_error => {
                warn(&format!("{e}; keeping the current settings"));
                config_error = e;
            }
            Err(_) => {}
        }
        if session.faults() > faults {
            warn("processing failed; audio passes unprocessed");
        }
        faults = session.faults();
        if terminal {
            let _ = write!(out, "\r\x1b[K{line}");
            let _ = out.flush();
        } else if logged.is_none_or(|t| host.now() - t >= LOG_INTERVAL) {
            logged = Some(host.now());
            let _ = writeln!(out, "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Fake {
        polls: usize,
        fail_at: usize,
    }

    impl Live for Fake {
        fn poll(&mut self) -> Result<(), String> {
            self.polls += 1;
            if self.polls == self.fail_at {
                Err("gone".into())
            } else {
                Ok(())
            }
        }
        fn status(&self) -> String {
            format!("poll {}", self.polls)
        }
        fn processing(&self) -> bool {
            true
        }
        fn faults(&self) -> u64 {
            0
        }
    }

    /// Time passes only by sleeping.
    struct FakeHost {
        time: Cell<Duration>,
        stop_at: Duration,
    }

    fn host(stop_at: Duration) -> FakeHost {
        FakeHost {
            time: Cell::default(),
            stop_at,
        }
    }

    impl Host for FakeHost {
        fn now(&self) -> Duration {
            self.time.get()
        }
        fn sleep(&self, time: Duration) {
            self.time.set(self.time.get() + time);
        }
        fn stopped(&self) -> bool {
            self.time.get() >= self.stop_at
        }
    }

    #[test]
    fn stops_on_time_limit_and_signal() {
        let mut out = Vec::new();
        let mut fake = Fake::default();
        let limit = Some(Duration::from_millis(300));
        let endless = host(Duration::MAX);
        drive(&mut fake, limit, &endless, || Ok(()), &mut out, true).unwrap();
        assert_eq!(endless.now(), Duration::from_millis(300));
        assert_eq!(out, b"\r\x1b[Kpoll 1\r\x1b[Kpoll 2");

        let mut fake = Fake::default();
        out.clear();
        let stopping = host(Duration::from_secs(6));
        drive(&mut fake, None, &stopping, || Ok(()), &mut out, false).unwrap();
        assert_eq!(fake.polls, 24);
        assert_eq!(out, b"poll 1\npoll 21\n", "a log line every 5 seconds");
    }

    #[test]
    fn keeps_going_after_a_failed_poll() {
        let mut out = Vec::new();
        let mut fake = Fake {
            fail_at: 1,
            ..Fake::default()
        };
        let stopping = host(Duration::from_millis(500));
        drive(&mut fake, None, &stopping, || Ok(()), &mut out, true).unwrap();
        assert_eq!(out, b"\r\x1b[Knot processing\r\x1b[Kpoll 2");
    }

    #[test]
    fn reload_reaches_the_audio_side() {
        let path = std::env::temp_dir().join(format!("ngboom-reload-{}.conf", std::process::id()));
        std::fs::write(&path, "boost = 3").unwrap();
        let mut control = Control {
            base: Tuning::default(),
            config: Some(Config::new(path.clone())),
        };
        let shared = SharedSettings::new(&control.initial().unwrap());
        std::fs::write(&path, "boost = 4.5").unwrap();
        control.reload(&shared).unwrap();
        control.reload(&shared).unwrap();
        let mut version = 0;
        assert_eq!(shared.load_if_changed(&mut version).unwrap().boost_db, 4.5);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn config_changes_are_picked_up() {
        let path = std::env::temp_dir().join(format!("ngboom-test-{}.conf", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut control = Control {
            base: Tuning::default(),
            config: Some(Config::new(path.clone())),
        };
        assert!(
            control.initial().is_err(),
            "a missing file is an error at start"
        );

        std::fs::write(&path, "boost = 3").unwrap();
        assert_eq!(control.initial().unwrap().boost_db, 3.0);
        assert_eq!(control.changed(), Ok(None));

        std::fs::write(&path, "boost = 4.5").unwrap();
        assert_eq!(control.changed(), Ok(None), "may still be changing");
        assert_eq!(control.changed().unwrap().unwrap().boost_db, 4.5);
        assert_eq!(control.changed(), Ok(None));

        std::fs::write(&path, "boost = loud").unwrap();
        assert_eq!(control.changed(), Ok(None));
        assert!(control.changed().is_err());
        assert_eq!(control.changed(), Ok(None), "one warning per change");

        std::fs::remove_file(&path).unwrap();
        assert_eq!(control.changed(), Ok(None));
    }

    #[test]
    fn half_saved_config_is_not_applied() {
        let path = std::env::temp_dir().join(format!("ngboom-half-{}.conf", std::process::id()));
        std::fs::write(&path, "preamp = -20\nceiling = -12").unwrap();
        let mut control = Control {
            base: Tuning::default(),
            config: Some(Config::new(path.clone())),
        };
        assert_eq!(control.initial().unwrap().preamp_db, -20.0);

        // Truncated, cut off, then complete, one poll each.
        for text in ["", "preamp = -2", "preamp = -20\nceiling = -6"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(control.changed(), Ok(None), "{text:?}");
        }
        assert_eq!(control.changed().unwrap().unwrap().ceiling_db, -6.0);

        // Emptied for good: say so and keep the settings.
        std::fs::write(&path, "").unwrap();
        assert_eq!(control.changed(), Ok(None));
        assert!(control.changed().unwrap_err().contains("empty"));
        assert_eq!(control.changed(), Ok(None));
        std::fs::remove_file(&path).unwrap();
    }
}
