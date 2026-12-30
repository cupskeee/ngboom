//! System audio as the host sees it, so that tests and `--demo` can replace it.
use ngboom_core::{SharedSettings, math};
use std::sync::Arc;

/// Called with an output's identifier before anything plays on it.
pub type BeforeOutput = Box<dyn FnMut(&str) + Send + Sync>;
pub type Open =
    Box<dyn Fn(Arc<SharedSettings>, BeforeOutput) -> Result<Box<dyn Audio>, String> + Send>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// False while only listening for sound.
    pub processing: bool,
    /// The highest output peak since the last sample.
    pub peak_db: f32,
    pub reduction_db: f32,
    /// The engine crashed and sound passes through unchanged.
    pub crashed: bool,
}

pub trait Audio: Send {
    /// Keeps the sound going. An error means it is unprocessed for now; the next call tries
    /// again. May block for seconds, or for as long as macOS asks for permission.
    fn poll(&mut self) -> Result<(), String>;
    fn sample(&mut self) -> Sample;
    fn output(&self) -> String;
    /// Whether the last error came from the output device itself.
    fn refused(&self) -> bool;
    fn others_playing(&self) -> bool;
}

struct System(ngboom_macos::Session);

pub fn system() -> Open {
    Box::new(|settings, mut before_output| {
        let before = Box::new(move |o: &ngboom_macos::Output| before_output(&o.uid));
        let session = ngboom_macos::Session::open(settings, before).map_err(|e| e.to_string())?;
        Ok(Box::new(System(session)) as Box<dyn Audio>)
    })
}

impl Audio for System {
    fn poll(&mut self) -> Result<(), String> {
        self.0.poll().map_err(|e| e.to_string())
    }
    fn sample(&mut self) -> Sample {
        let s = self.0.stats();
        Sample {
            processing: s.processing,
            peak_db: math::gain_to_db(s.output_peak).max(-99.0),
            reduction_db: s.gain_reduction_db,
            crashed: s.faults > 0,
        }
    }
    fn output(&self) -> String {
        self.0.output().map(|o| o.name.clone()).unwrap_or_default()
    }
    fn refused(&self) -> bool {
        self.0.refused()
    }
    fn others_playing(&self) -> bool {
        self.0.others_playing()
    }
}
