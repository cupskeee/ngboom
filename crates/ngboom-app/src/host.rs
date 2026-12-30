//! The menu bar process's half: owns the settings and the audio session, and keeps the panel
//! informed. The panel only ever asks.
use crate::audio::{Audio, Open, Sample};
use crate::live::{Levels, Live, Status};
use crate::model::Model;
use crate::signals;
use ngboom_core::SharedSettings;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(250);
/// The level bar moves about 15 times a second, and only while the panel is open.
const METER: Duration = Duration::from_millis(66);
/// Without a session there is only a termination signal to notice.
const IDLE: Duration = Duration::from_secs(1);
/// How long the session is kept after turning off, so that a quick off and on has no gap.
const KEEP: Duration = Duration::from_secs(30);
/// Shorter problems are normal while devices change.
const FAILING: Duration = Duration::from_secs(2);
const BLOCKED: Duration = Duration::from_secs(5);
/// Changes are saved this long after the last one.
const SAVE: Duration = Duration::from_secs(1);
/// How fast the level bar falls, per second.
const FALL_DB: f32 = 24.0;

/// For the menu bar icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Notice {
    /// `active`: the sound is being changed, or will be as soon as there is some.
    Look {
        on: bool,
        active: bool,
    },
    Quit,
}

pub struct State {
    pub model: Model,
    /// The output the boost was last used on.
    output: String,
    /// Goes up with every change made here. The panel sends it back, which shows whether it had
    /// seen the change: an outdated panel must not bring back a boost that was just turned off.
    revision: u64,
    live: Live,
    panel: Option<SyncSender<String>>,
    audio: Arc<SharedSettings>,
    unsaved: Option<Instant>,
    restart: bool,
    stop: bool,
    look: Option<Notice>,
    notify: Box<dyn Fn(Notice) + Send>,
}

impl State {
    fn new(text: &str, notify: Box<dyn Fn(Notice) + Send>) -> Self {
        let model = Model::parse(text);
        let output = text.lines().find_map(|l| l.strip_prefix("output = "));
        Self {
            audio: Arc::new(SharedSettings::new(&model.settings())),
            model,
            output: output.unwrap_or_default().into(),
            revision: 0,
            live: Live::default(),
            panel: None,
            unsaved: None,
            restart: false,
            stop: false,
            look: None,
            notify,
        }
    }

    fn file_text(&self) -> String {
        format!("{}output = {}\n", self.model.to_text(), self.output)
    }

    fn send(&mut self, line: String) {
        // A panel that stopped reading is let go, and closes itself when its input ends.
        if self
            .panel
            .as_ref()
            .is_some_and(|p| p.try_send(line).is_err())
        {
            self.panel = None;
        }
    }

    fn send_model(&mut self) {
        self.send(format!("state {} {}", self.revision, self.model.to_line()));
    }

    fn applied(&mut self) {
        self.audio.store(&self.model.settings());
        self.unsaved = Some(Instant::now());
        self.show_look();
    }

    fn show_look(&mut self) {
        let problem = matches!(
            self.live.status,
            Status::Blocked | Status::Refused | Status::Failed
        );
        let look = Notice::Look {
            on: self.model.on,
            active: self.model.on && self.model.welcomed && !problem,
        };
        if self.look != Some(look) {
            self.look = Some(look);
            (self.notify)(look);
        }
    }

    /// A change made here rather than in the panel.
    fn changed(&mut self) {
        self.revision += 1;
        self.applied();
        self.send_model();
    }

    /// Before anything plays on `output`. Runs on the audio session's way to a new device.
    fn before_output(&mut self, output: &str) {
        let output = output.replace(|c: char| c.is_control(), " ");
        if output.is_empty() || output == self.output {
            return;
        }
        let known = !self.output.is_empty();
        self.output = output;
        if known {
            self.model.output_changed();
        }
        self.changed();
    }

    fn hear(&mut self, line: &str) {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "set" => match rest.split_once(' ') {
                Some((revision, model)) if revision.parse() == Ok(self.revision) => {
                    self.model = Model::parse_line(model);
                    self.applied();
                }
                _ => self.send_model(),
            },
            "retry" => self.restart = true,
            "quit" => (self.notify)(Notice::Quit),
            _ => {}
        }
    }

    fn set_live(&mut self, live: Live) {
        let old = std::mem::replace(&mut self.live, live);
        if old.status_line() != self.live.status_line() {
            self.send(self.live.status_line());
            self.show_look();
        }
        if old.levels_line() != self.live.levels_line() {
            self.send(self.live.levels_line());
        }
    }
}

/// Shared by the menu bar, the panel's reader and the audio thread.
#[derive(Clone)]
pub struct Host {
    state: Arc<Mutex<State>>,
    wake: Sender<()>,
    file: Option<PathBuf>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Host {
    /// Starts the audio thread, which ends after `limit` or `stop`. The receiver gets a message,
    /// or an error, once the session is closed.
    pub fn start(
        file: Option<PathBuf>,
        open: Open,
        limit: Option<Duration>,
        notify: Box<dyn Fn(Notice) + Send>,
    ) -> (Self, Receiver<()>) {
        let text = file.as_deref().map(std::fs::read_to_string);
        let state = State::new(&text.and_then(Result::ok).unwrap_or_default(), notify);
        let (wake, woken) = channel();
        let host = Self {
            state: Arc::new(Mutex::new(state)),
            wake,
            file,
        };
        let (done, closed) = channel();
        let (copy, start) = (host.clone(), Instant::now());
        std::thread::spawn(move || {
            let mut engine = Engine::new(copy.state.clone(), open);
            loop {
                let timed_out = limit.is_some_and(|l| start.elapsed() >= l);
                if signals::stopped() || timed_out {
                    (lock(&copy.state).notify)(Notice::Quit);
                }
                if lock(&copy.state).stop {
                    break;
                }
                let wait = engine.step(Instant::now());
                copy.save(false);
                match woken.recv_timeout(wait) {
                    Err(RecvTimeoutError::Disconnected) => break,
                    _ => while woken.try_recv().is_ok() {},
                }
            }
            drop(engine);
            let _ = done.send(());
        });
        lock(&host.state).show_look();
        (host, closed)
    }

    pub fn welcomed(&self) -> bool {
        lock(&self.state).model.welcomed
    }

    pub fn toggle(&self) {
        let mut state = lock(&self.state);
        state.model.on = !state.model.on;
        state.changed();
        drop(state);
        self.wake();
    }

    pub fn connect(&self, panel: SyncSender<String>) {
        let mut state = lock(&self.state);
        state.panel = Some(panel);
        state.send_model();
        for line in [state.live.status_line(), state.live.levels_line()] {
            state.send(line);
        }
        drop(state);
        self.wake();
    }

    pub fn disconnect(&self) {
        let mut state = lock(&self.state);
        state.panel = None;
        // The button that compares cannot be held any more.
        if state.model.comparing {
            state.model.comparing = false;
            state.applied();
        }
    }

    pub fn hear(&self, line: &str) {
        lock(&self.state).hear(line);
        self.wake();
    }

    pub fn stop(&self) {
        lock(&self.state).stop = true;
        self.wake();
        self.save(true);
    }

    fn wake(&self) {
        let _ = self.wake.send(());
    }

    fn save(&self, now: bool) {
        let Some(file) = &self.file else { return };
        let mut state = lock(&self.state);
        if state.unsaved.is_some_and(|t| now || t.elapsed() >= SAVE) {
            state.unsaved = None;
            if let Err(e) = write(file, &state.file_text()) {
                eprintln!("ngboom: {}: {e}", file.display());
            }
        }
    }
}

/// Replaces the file in one step, so a crash cannot leave half of it.
fn write(file: &Path, text: &str) -> io::Result<()> {
    let new = file.with_extension("new");
    std::fs::write(&new, text)?;
    std::fs::rename(new, file)
}

/// The audio thread. Never holds the state's lock while calling the session, which may block
/// and calls back into the state.
struct Engine {
    state: Arc<Mutex<State>>,
    open: Open,
    audio: Option<Box<dyn Audio>>,
    polled: Option<Instant>,
    /// Since when it has been failing, and why.
    failing: Option<(Instant, String)>,
    off: Option<Instant>,
    /// Sound has come through since the start, so the permission is there.
    heard: bool,
    /// Since when something else has been playing unheard, checked once a second.
    unheard: Option<Instant>,
    checked: Option<Instant>,
    metered: Instant,
}

impl Engine {
    fn new(state: Arc<Mutex<State>>, open: Open) -> Self {
        Self {
            state,
            open,
            audio: None,
            polled: None,
            failing: None,
            off: None,
            heard: false,
            unheard: None,
            checked: None,
            metered: Instant::now(),
        }
    }

    /// Does what is due and returns how long to wait.
    fn step(&mut self, now: Instant) -> Duration {
        let (on, welcomed, panel, restart) = {
            let mut state = lock(&self.state);
            let restart = std::mem::take(&mut state.restart);
            let model = &state.model;
            (model.on, model.welcomed, state.panel.is_some(), restart)
        };
        if restart {
            self.close();
        }
        self.off = if on { None } else { self.off.or(Some(now)) };
        let kept = self.off.is_none_or(|t| now.duration_since(t) < KEEP);
        if !welcomed || !kept || (!on && self.audio.is_none()) {
            self.close();
            lock(&self.state).set_live(Live::default());
            return IDLE;
        }
        if self.polled.is_none_or(|t| now.duration_since(t) >= POLL) {
            if self.polled.is_none() {
                self.show(Status::Starting, None);
            }
            self.polled = Some(now);
            match self.poll() {
                Ok(()) => self.failing = None,
                Err(e) => {
                    let since = self.failing.take().map_or(now, |(t, _)| t);
                    self.failing = Some((since, e));
                }
            }
        }
        // The peak covers the time since the last sample, so this runs at the bar's pace.
        let sample = self.audio.as_mut().map(|a| a.sample());
        let status = self.status(on, sample, now);
        self.show(status, sample.filter(|s| s.processing));
        if panel { METER } else { POLL }
    }

    fn close(&mut self) {
        self.audio = None;
        (self.polled, self.failing, self.unheard) = (None, None, None);
    }

    fn poll(&mut self) -> Result<(), String> {
        if self.audio.is_none() {
            let settings = lock(&self.state).audio.clone();
            let state = self.state.clone();
            let before = Box::new(move |output: &str| lock(&state).before_output(output));
            self.audio = Some((self.open)(settings, before)?);
        }
        self.audio.as_mut().map_or(Ok(()), |a| a.poll())
    }

    fn status(&mut self, on: bool, sample: Option<Sample>, now: Instant) -> Status {
        let processing = sample.is_some_and(|s| s.processing);
        self.heard |= processing;
        if !on {
            return Status::Off;
        }
        if sample.is_some_and(|s| s.crashed) {
            return Status::Failed;
        }
        if let Some((since, _)) = &self.failing {
            return if now.duration_since(*since) < FAILING {
                Status::Starting
            } else if self.audio.as_ref().is_some_and(|a| a.refused()) {
                Status::Refused
            } else {
                Status::Failed
            };
        }
        if processing {
            return Status::On;
        }
        let due = self.checked.is_none_or(|t| now.duration_since(t) >= IDLE);
        if !self.heard && due {
            self.checked = Some(now);
            let playing = self.audio.as_ref().is_some_and(|a| a.others_playing());
            self.unheard = playing.then(|| self.unheard.unwrap_or(now));
        }
        let unheard = self.unheard.filter(|_| !self.heard);
        if unheard.is_some_and(|t| now.duration_since(t) >= BLOCKED) {
            Status::Blocked
        } else {
            Status::Waiting
        }
    }

    fn show(&mut self, status: Status, sample: Option<Sample>) {
        let output = self.audio.as_ref().map(|a| a.output());
        let detail = match (status, &self.failing) {
            (Status::Failed | Status::Refused, Some((_, e))) => e.clone(),
            (Status::Failed, None) => "the audio engine crashed".into(),
            _ => String::new(),
        };
        let elapsed = self.metered.elapsed().as_secs_f32();
        self.metered = Instant::now();
        let mut state = lock(&self.state);
        let levels = sample.map(|s| fall(state.live.levels, s, elapsed));
        state.set_live(Live {
            status,
            output: output.unwrap_or_default(),
            detail,
            levels,
        });
    }
}

/// Rises at once and falls slowly, so that the bar can be read.
fn fall(last: Option<Levels>, new: Sample, seconds: f32) -> Levels {
    let step = FALL_DB * seconds;
    let last = last.unwrap_or(Levels {
        peak_db: -99.0,
        reduction_db: 0.0,
    });
    Levels {
        peak_db: new.peak_db.max(last.peak_db - step),
        reduction_db: new.reduction_db.min((last.reduction_db + step).min(0.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, World};
    use std::sync::mpsc::sync_channel;

    struct Bench {
        engine: Engine,
        world: demo::Shared,
        panel: Receiver<String>,
        now: Instant,
    }

    impl Bench {
        fn new(text: &str, world: World) -> Self {
            let state = State::new(text, Box::new(|_| {}));
            let state = Arc::new(Mutex::new(state));
            let world = Arc::new(Mutex::new(world));
            let (sender, panel) = sync_channel(10_000);
            lock(&state).panel = Some(sender);
            Self {
                engine: Engine::new(state, demo::open(world.clone())),
                world,
                panel,
                now: Instant::now(),
            }
        }

        fn run(&mut self, seconds: f32) -> Status {
            for _ in 0..(seconds / 0.25).ceil() as u32 {
                self.engine.step(self.now);
                self.now += POLL;
            }
            self.state().live.status
        }

        fn state(&self) -> MutexGuard<'_, State> {
            lock(&self.engine.state)
        }

        fn world(&self) -> MutexGuard<'_, World> {
            self.world.lock().unwrap()
        }

        fn audio_boost(&self) -> f32 {
            let audio = self.state().audio.clone();
            audio.load_if_changed(&mut 0).unwrap().boost_db
        }
    }

    const USED: &str = "welcomed = true\non = true\n";

    #[test]
    fn nothing_starts_before_the_welcome_or_while_off() {
        for text in ["", "on = true\n", "welcomed = true\non = false\n"] {
            let mut b = Bench::new(text, World::default());
            assert_eq!(b.run(40.0), Status::Off, "{text:?}");
            assert_eq!(b.world().opened, 0, "{text:?}");
        }
    }

    #[test]
    fn the_panel_changes_the_sound() {
        let mut b = Bench::new(USED, World::default());
        assert_eq!(b.run(1.0), Status::On);
        let mut model = Model::parse(USED);
        model.boost_db = 4.5;
        b.state().hear(&format!("set 1 {}", model.to_line()));
        assert_eq!(b.audio_boost(), 4.5);
        let text = b.state().file_text();
        assert_eq!(Model::parse(&text).boost_db, 4.5);
        assert!(text.contains("output = MacBook Pro Speakers\n"), "{text}");
    }

    #[test]
    fn a_new_output_never_gets_a_high_boost() {
        let text = format!("{USED}boost = 9\noutput = MacBook Pro Speakers\n");
        let mut b = Bench::new(&text, World::default());
        b.run(1.0);
        assert_eq!(
            b.world().first_boost_db,
            9.0,
            "the same output as last time"
        );

        b.world().output = "Headphones";
        let outdated = {
            let state = b.state();
            format!("set {} {}", state.revision, state.model.to_line())
        };
        b.run(0.5);
        assert_eq!(b.world().first_boost_db, 0.0);

        // The panel was being dragged and had not heard of it.
        b.panel.try_iter().for_each(drop);
        b.state().hear(&outdated);
        assert_eq!(b.audio_boost(), 0.0);
        let reply = b.panel.try_recv().unwrap();
        let (_, line) = reply
            .strip_prefix("state ")
            .unwrap()
            .split_once(' ')
            .unwrap();
        let model = Model::parse_line(line);
        assert_eq!(
            (model.boost_db, model.boost_before_change),
            (0.0, Some(9.0))
        );

        // Still known after a restart.
        let text = b.state().file_text();
        assert_eq!(Model::parse(&text).boost_before_change, Some(9.0));
    }

    #[test]
    fn off_keeps_the_session_for_a_moment() {
        let mut b = Bench::new(USED, World::default());
        b.run(1.0);
        b.state().model.on = false;
        assert_eq!(b.run(29.0), Status::Off);
        assert!(b.world().open);
        b.run(2.0);
        assert!(!b.world().open);
        b.state().model.on = true;
        assert_eq!(b.run(1.0), Status::On);
        assert_eq!(b.world().opened, 2);
    }

    #[test]
    fn silence_is_only_suspicious_if_nothing_was_ever_heard() {
        let denied = World {
            allowed: false,
            ..World::default()
        };
        let mut b = Bench::new(USED, denied);
        assert_eq!(b.run(4.0), Status::Waiting);
        assert_eq!(b.run(3.0), Status::Blocked);
        b.world().allowed = true;
        assert_eq!(b.run(0.5), Status::On);
        b.world().allowed = false;
        assert_eq!(
            b.run(20.0),
            Status::Waiting,
            "probably an app playing silence"
        );

        let quiet = World {
            playing: false,
            ..World::default()
        };
        assert_eq!(Bench::new(USED, quiet).run(20.0), Status::Waiting);
    }

    #[test]
    fn problems_show_after_a_moment_and_go_away() {
        let mut b = Bench::new(USED, World::default());
        b.run(1.0);
        b.world().error = Some("stopped responding");
        assert_eq!(b.run(1.0), Status::Starting);
        assert_eq!(b.run(2.0), Status::Failed);
        assert_eq!(b.state().live.detail, "stopped responding");
        b.world().refused = true;
        assert_eq!(b.run(0.5), Status::Refused);
        b.world().error = None;
        assert_eq!(b.run(0.5), Status::On);

        b.world().crashed = true;
        assert_eq!(b.run(0.5), Status::Failed);
        b.world().crashed = false;
        b.state().hear("retry");
        assert_eq!(b.run(0.5), Status::On);
        assert_eq!(b.world().opened, 2);
    }

    #[test]
    fn a_stuck_panel_is_let_go() {
        let mut state = State::new(USED, Box::new(|_| {}));
        let (sender, _receiver) = sync_channel(1);
        state.panel = Some(sender);
        state.send_model();
        assert!(state.panel.is_some());
        state.send_model();
        assert!(state.panel.is_none());
    }

    #[test]
    fn the_file_is_written_and_the_session_closed_on_stop() {
        let file = std::env::temp_dir().join(format!("ngboom-app-{}.conf", std::process::id()));
        std::fs::write(&file, USED).unwrap();
        let world = Arc::new(Mutex::new(World::default()));
        let open = demo::open(world.clone());
        let (host, closed) = Host::start(Some(file.clone()), open, None, Box::new(|_| {}));
        let start = Instant::now();
        while !world.lock().unwrap().open {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        host.toggle();
        host.stop();
        closed.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!world.lock().unwrap().open);
        assert!(!Model::parse(&std::fs::read_to_string(&file).unwrap()).on);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn the_level_bar_falls_slowly() {
        let sample = |peak_db, reduction_db| Sample {
            processing: true,
            peak_db,
            reduction_db,
            crashed: false,
        };
        let up = fall(None, sample(-10.0, -4.0), 0.1);
        assert_eq!((up.peak_db, up.reduction_db), (-10.0, -4.0));
        let down = fall(Some(up), sample(-99.0, 0.0), 0.05);
        assert!((down.peak_db + 11.2).abs() < 1e-3 && (down.reduction_db + 2.8).abs() < 1e-3);
    }
}
