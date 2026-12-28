//! In-place DSP for interleaved float PCM. Prepare processors and update
//! parameters off the audio thread. Processing and reset never allocate.
//! Each processor owns its history, so use one instance per stream.
//!
//! ```
//! use qpw_dsp::{AudioFormat, Biquad, Compressor, Filter};
//! let format = AudioFormat::new(48_000, 2)?;
//! let mut eq = Biquad::new(format, Filter::Peak { gain_db: 3.0 }, 1_000.0, 0.8)?;
//! let mut limiter = Compressor::limiter(format, -1.0, 50.0)?;
//! let mut block = [1.0, -1.0, 0.25, 0.0];
//! eq.process(&mut block)?;
//! limiter.process(&mut block)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod dynamics;
mod filter;

pub use dynamics::{Compressor, GateSettings, NoiseGate};
pub use filter::{Biquad, Filter};
pub use qpw_audio::AudioFormat;

use std::fmt;

/// Setup errors and malformed blocks are rejected before changing state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DspError {
    /// The requested control is outside its supported range.
    InvalidParameter(&'static str),
    /// The sample count is not a multiple of the prepared channel count.
    IncompleteFrame,
}

impl fmt::Display for DspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParameter(name) => write!(f, "invalid DSP parameter {name}"),
            Self::IncompleteFrame => f.write_str("incomplete interleaved frame"),
        }
    }
}

impl std::error::Error for DspError {}

fn frames(
    samples: &mut [f32],
    format: AudioFormat,
) -> Result<std::slice::ChunksExactMut<'_, f32>, DspError> {
    let channels = usize::from(format.channels());
    if samples.len() % channels != 0 {
        return Err(DspError::IncompleteFrame);
    }
    Ok(samples.chunks_exact_mut(channels))
}

fn clean(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

/// Apply a gain in dB and clip to full scale. Invalid samples become silence.
/// Non-finite gains and gains outside -160 to +60 dB are rejected.
pub fn apply_gain_db(samples: &mut [f32], db: f32) -> Result<(), DspError> {
    if !(-160.0..=60.0).contains(&db) {
        return Err(DspError::InvalidParameter("gain_db"));
    }
    let gain = 10_f32.powf(db / 20.0);
    for sample in samples {
        *sample = (clean(*sample) * gain).clamp(-1.0, 1.0);
    }
    Ok(())
}

/// Measure RMS in dBFS. Silence, empty input and invalid samples contribute
/// zero energy. The display floor is -120 dBFS.
pub fn rms_db(samples: &[f32]) -> f32 {
    (20.0 * qpw_audio::Meter::measure(samples).rms.log10()).max(-120.0)
}
