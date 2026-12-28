//! Portable audio processing on interleaved `f32` samples.
//!
//! A [`Router`] mixes one block at a time and borrows all sample buffers
//! from its caller. Convert streams to a common sample rate before routing.
//!
//! ```
//! use qpw_audio::{AudioFormat, Route, Router};
//!
//! let mic = AudioFormat::new(48_000, 1)?;
//! let speakers = AudioFormat::new(48_000, 2)?;
//! let mut router = Router::new(&[mic], &[speakers], &[Route::new(0, 0).with_gain(0.5)])?;
//! let mut out = [0.0; 4];
//! let levels = router.process(&[&[1.0, -0.5]], &mut [&mut out])?;
//! assert_eq!(out, [0.5, 0.5, -0.25, -0.25]);
//! assert_eq!(levels[0].peak, 0.5);
//! # Ok::<(), qpw_audio::AudioError>(())
//! ```

pub mod dsp;
mod format;
mod meter;
pub mod pcm;
mod queue;
pub mod resample;
mod router;
pub mod wav;

pub use format::AudioFormat;
pub use meter::Meter;
pub use queue::{sample_ring, AudioQueue, SampleReader, SampleWriter};
pub use router::{Route, Router};

use std::fmt;

/// Invalid format, route, or audio buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioError {
    /// Rate in Hz outside the supported range.
    InvalidSampleRate(u32),
    /// Channel count outside the supported range.
    InvalidChannelCount(u16),
    /// An endpoint uses a different rate than the first output.
    SampleRateMismatch,
    /// The router needs at least one output to determine the block size.
    NoOutputs,
    /// Route refers to an unknown input.
    InvalidInput(usize),
    /// Route refers to an unknown output.
    InvalidOutput(usize),
    /// A channel index is outside the corresponding endpoint.
    InvalidChannel(u16),
    /// Route index is out of range.
    InvalidRoute(usize),
    /// Gain is negative or non-finite.
    InvalidGain,
    /// Too many input buffers or the wrong number of output buffers.
    BufferCountMismatch,
    /// Input at this index contains a partial frame or exceeds the block size.
    InvalidInputBlock(usize),
    /// Output at this index contains a partial frame or has a different duration.
    InvalidOutputBlock(usize),
    /// Queue capacity is zero or exceeds the storage limit.
    InvalidCapacity,
    /// Memory could not be reserved.
    AllocationFailed,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSampleRate(hz) => write!(f, "expected 1 to 768000 Hz, got {hz} Hz"),
            Self::InvalidChannelCount(n) => write!(f, "expected 1 to 64 channels, got {n}"),
            Self::SampleRateMismatch => f.write_str("all endpoints must use the same sample rate"),
            Self::NoOutputs => f.write_str("a router needs at least one output"),
            Self::InvalidInput(n) => write!(f, "unknown input {n}"),
            Self::InvalidOutput(n) => write!(f, "unknown output {n}"),
            Self::InvalidChannel(n) => write!(f, "channel {n} out of range"),
            Self::InvalidRoute(n) => write!(f, "unknown route {n}"),
            Self::InvalidGain => f.write_str("gain must be finite and non-negative"),
            Self::BufferCountMismatch => f.write_str("buffer count does not match endpoints"),
            Self::InvalidInputBlock(n) => write!(f, "input {n} has a partial frame or is too long"),
            Self::InvalidOutputBlock(n) => write!(
                f,
                "output {n} has a partial frame or a different frame count"
            ),
            Self::InvalidCapacity => f.write_str("invalid audio queue capacity"),
            Self::AllocationFailed => f.write_str("could not reserve memory for audio"),
        }
    }
}

impl std::error::Error for AudioError {}

pub(crate) fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}
