//! Portable audio core. `no_std`, no allocation, no locks, no I/O, no OS calls.
//! All audio is interleaved `f32`.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod engine;
pub mod eq;
pub mod limiter;
pub mod math;
pub mod presets;
pub mod settings;
pub mod shared;

pub use engine::Engine;
pub use settings::{EqLayout, Settings};
pub use shared::SharedSettings;

pub const MAX_BANDS: usize = 31;
pub const MAX_CHANNELS: usize = 8;
pub const MIN_SAMPLE_RATE: f32 = 8_000.0;
pub const MAX_SAMPLE_RATE: f32 = 384_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    UnsupportedSampleRate,
    UnsupportedChannelCount,
}
