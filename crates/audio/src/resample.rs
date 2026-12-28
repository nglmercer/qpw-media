//! Streaming sample-rate conversion for fixed or independently clocked streams.
//!
//! [`LinearResampler`] uses exact integer timing for fixed rates.
//! [`VariableResampler`] supports runtime adjustments and caller-managed staging.
//!
//! Linear interpolation is inexpensive and adds at most one input frame of
//! lookahead. It has no anti-aliasing filter. Band-limit the source before
//! downsampling if it contains frequencies above the new Nyquist frequency.

use crate::{finite_or_zero, AudioFormat};
use std::fmt;

mod variable;
pub use variable::{Converted, VariableResampler};

/// A format or buffer mismatch. Errors never advance the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResampleError {
    /// Channel mapping is a separate processing step.
    ChannelMismatch,
    /// A slice contains a partial interleaved frame.
    IncompleteFrame,
    /// The predicted frame count exceeds the platform's addressable range.
    OutputTooLarge,
    /// The output slice cannot fit the entire block.
    OutputTooShort {
        /// Required number of frames.
        needed: usize,
        /// Number of frames in the provided slice.
        available: usize,
    },
}

impl fmt::Display for ResampleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChannelMismatch => f.write_str("input and output channel counts must match"),
            Self::IncompleteFrame => f.write_str("buffer contains a partial frame"),
            Self::OutputTooLarge => f.write_str("output frame count overflow"),
            Self::OutputTooShort { needed, available } => {
                write!(f, "need {needed} output frames, got {available}")
            }
        }
    }
}

impl std::error::Error for ResampleError {}

/// Resamples a continuous stream. Allocates one frame at construction.
///
/// Use [`Self::process`] for successive blocks and [`Self::drain`] once at
/// end of stream. Together they produce exactly
/// `ceil(input_frames * output_rate / input_rate)` frames, irrespective of
/// block boundaries. Non-finite samples are treated as silence.
///
/// ```
/// use qpw_audio::{AudioFormat, resample::LinearResampler};
///
/// let input = AudioFormat::new(24_000, 1)?;
/// let output = AudioFormat::new(48_000, 1)?;
/// let mut converter = LinearResampler::new(input, output)?;
/// let mut samples = [0.0; 4];
/// let n = converter.process(&[0.0, 1.0], &mut samples)?;
/// assert_eq!(converter.drain(&mut samples[n..])?, 1);
/// assert_eq!(samples, [0.0, 0.5, 1.0, 1.0]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct LinearResampler {
    input_rate: u64,
    output_rate: u64,
    previous: Box<[f32]>,
    // Distance from the previous input frame to the next output sample.
    // Each input interval spans output_rate ticks, each output interval
    // spans input_rate ticks. Initially the first sample lands at time 0.
    next: u64,
}

impl LinearResampler {
    /// Create a converter for two formats with the same channel count.
    pub fn new(input: AudioFormat, output: AudioFormat) -> Result<Self, ResampleError> {
        if input.channels() != output.channels() {
            return Err(ResampleError::ChannelMismatch);
        }
        let output_rate = u64::from(output.sample_rate());
        Ok(Self {
            input_rate: u64::from(input.sample_rate()),
            output_rate,
            previous: vec![0.0; usize::from(input.channels())].into_boxed_slice(),
            next: output_rate,
        })
    }

    /// Predict the exact frame count for the next call to [`Self::process`].
    /// For fixed-size blocks, the maximum is `ceil(input_frames * output_rate / input_rate)`.
    pub fn output_frames(&self, input_frames: usize) -> Result<usize, ResampleError> {
        let end = input_frames as u128 * u128::from(self.output_rate);
        let first = u128::from(self.next);
        if end < first {
            return Ok(0);
        }
        let count = 1 + (end - first) / u128::from(self.input_rate);
        usize::try_from(count).map_err(|_| ResampleError::OutputTooLarge)
    }

    fn check_output(&self, output: &[f32], needed: usize) -> Result<(), ResampleError> {
        if output.len() % self.previous.len() != 0 {
            return Err(ResampleError::IncompleteFrame);
        }
        let available = output.len() / self.previous.len();
        if available < needed {
            return Err(ResampleError::OutputTooShort { needed, available });
        }
        Ok(())
    }

    /// Consume the entire input and return the number of frames written.
    /// Both slices must contain whole frames. Excess output is untouched.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<usize, ResampleError> {
        let channels = self.previous.len();
        if input.len() % channels != 0 {
            return Err(ResampleError::IncompleteFrame);
        }
        let count = self.output_frames(input.len() / channels)?;
        self.check_output(output, count)?;
        let mut offset = 0;
        for frame in input.chunks_exact(channels) {
            while self.next <= self.output_rate {
                let weight = self.next as f64 / self.output_rate as f64;
                for ch in 0..channels {
                    let a = f64::from(self.previous[ch]);
                    let b = f64::from(finite_or_zero(frame[ch]));
                    output[offset + ch] = (a * (1.0 - weight) + b * weight) as f32;
                }
                offset += channels;
                self.next += self.input_rate;
            }
            self.next -= self.output_rate;
            for (previous, &sample) in self.previous.iter_mut().zip(frame) {
                *previous = finite_or_zero(sample);
            }
        }
        Ok(count)
    }

    /// Number of output frames pending at the end of this stream.
    pub fn drain_frames(&self) -> usize {
        self.output_rate
            .saturating_sub(self.next)
            .div_ceil(self.input_rate) as usize
    }

    /// Hold the last frame until the stream ends, then reset. Returns the
    /// number of frames written. Repeated calls on an empty stream return zero.
    pub fn drain(&mut self, output: &mut [f32]) -> Result<usize, ResampleError> {
        let count = self.drain_frames();
        self.check_output(output, count)?;
        for frame in output.chunks_exact_mut(self.previous.len()).take(count) {
            frame.copy_from_slice(&self.previous);
        }
        self.reset();
        Ok(count)
    }

    /// Discard pending samples and phase, e.g. after a seek or device change.
    pub fn reset(&mut self) {
        self.previous.fill(0.0);
        self.next = self.output_rate;
    }
}
