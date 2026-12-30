//! Made-up sound for `--demo` and the tests. Follows the settings like the real thing.
use crate::audio::{Audio, BeforeOutput, Open, Sample};
use crate::live::Levels;
use ngboom_core::{Settings, SharedSettings};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// What the pretend Mac is doing.
#[derive(Clone)]
pub struct World {
    pub output: &'static str,
    pub playing: bool,
    pub allowed: bool,
    pub error: Option<&'static str>,
    pub refused: bool,
    pub crashed: bool,
    /// Pipelines opened so far, and whether one is open.
    pub opened: usize,
    pub open: bool,
    /// The boost in effect when sound first reached an output.
    pub first_boost_db: f32,
}

impl Default for World {
    fn default() -> Self {
        Self {
            output: "MacBook Pro Speakers",
            playing: true,
            allowed: true,
            error: None,
            refused: false,
            crashed: false,
            opened: 0,
            open: false,
            first_boost_db: 0.0,
        }
    }
}

pub type Shared = Arc<Mutex<World>>;

struct Fake {
    world: Shared,
    settings: Arc<SharedSettings>,
    before_output: BeforeOutput,
    output: &'static str,
    start: Instant,
}

pub fn open(world: Shared) -> Open {
    Box::new(move |settings, before_output| {
        let mut w = world.lock().unwrap();
        (w.opened, w.open) = (w.opened + 1, true);
        Ok(Box::new(Fake {
            world: world.clone(),
            settings,
            before_output,
            output: "",
            start: Instant::now(),
        }) as Box<dyn Audio>)
    })
}

/// A handful of steady tones, loud enough to need the limiter at high boosts.
pub fn levels(time: f64, s: &Settings) -> Levels {
    let t = time as f32;
    let music = -11.0 + 1.6 * (t * 2.1).sin() + 1.1 * (t * 5.3).sin();
    if s.bypass {
        return Levels {
            peak_db: music,
            reduction_db: 0.0,
        };
    }
    let lift = if s.eq_enabled {
        0.5 * s.eq_gains_db.iter().copied().fold(0.0, f32::max)
    } else {
        0.0
    };
    let wanted = music + lift + s.boost_db;
    Levels {
        peak_db: wanted.min(s.ceiling_db),
        reduction_db: (s.ceiling_db - wanted).min(0.0),
    }
}

impl Fake {
    fn settings(&self) -> Settings {
        self.settings.load_if_changed(&mut 0).unwrap_or_default()
    }
}

impl Audio for Fake {
    fn poll(&mut self) -> Result<(), String> {
        let world = self.world.lock().unwrap().clone();
        if self.output != world.output {
            self.output = world.output;
            (self.before_output)(world.output);
            self.world.lock().unwrap().first_boost_db = self.settings().boost_db;
        }
        world.error.map_or(Ok(()), |e| Err(e.into()))
    }
    fn sample(&mut self) -> Sample {
        let w = self.world.lock().unwrap().clone();
        let l = levels(self.start.elapsed().as_secs_f64(), &self.settings());
        Sample {
            processing: w.playing && w.allowed && w.error.is_none(),
            peak_db: l.peak_db,
            reduction_db: l.reduction_db,
            crashed: w.crashed,
        }
    }
    fn output(&self) -> String {
        self.output.into()
    }
    fn refused(&self) -> bool {
        self.world.lock().unwrap().refused
    }
    fn others_playing(&self) -> bool {
        self.world.lock().unwrap().playing
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.world.lock().unwrap().open = false;
    }
}
