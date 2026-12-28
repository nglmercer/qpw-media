//! Allocation-free building blocks for interleaved audio in a host graph.
//!
//! Sanitize input once at the source boundary. Gain, mapping and accumulation
//! then use ordinary `f32` arithmetic, preserving headroom, signed gains and
//! non-finite results. This lets a host detect processor failures and fall
//! back to the original signal. For automatic sanitization and bounded sums,
//! use [`crate::Router`].

use crate::finite_or_zero;

/// Replace NaN and infinite samples with silence, leaving finite samples intact.
pub fn sanitize(samples: &mut [f32]) {
    for sample in samples {
        *sample = finite_or_zero(*sample);
    }
}

/// Apply linear gain in place. Unity gain leaves every bit untouched.
pub fn apply_gain(samples: &mut [f32], gain: f32) {
    if gain != 1.0 {
        for sample in samples {
            *sample *= gain;
        }
    }
}

/// Accumulate a signal into a mix with its own linear gain.
///
/// Returns the number of **samples** added, bounded by the shorter slice.
/// The source and any unused destination tail remain unchanged. The caller
/// controls the summation order and clears the accumulator between blocks.
pub fn mix_into(signal: &[f32], mix: &mut [f32], gain: f32) -> usize {
    for (&sample, sum) in signal.iter().zip(&mut *mix) {
        *sum += if gain == 1.0 { sample } else { sample * gain };
    }
    signal.len().min(mix.len())
}

/// Channel-count conversion without a speaker-layout assumption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelMap {
    /// Copy equally sized frames verbatim.
    Identity,
    /// Broadcast the first channel.
    Replicate,
    /// Average the input channels into channel zero.
    Fold,
    /// Align channels by index and pad missing channels with silence.
    Positional,
}

impl ChannelMap {
    /// Select the mapping for a particular pair of channel counts.
    pub fn between(input_channels: u16, output_channels: u16) -> Self {
        if input_channels == output_channels {
            Self::Identity
        } else if input_channels == 1 {
            Self::Replicate
        } else if output_channels == 1 {
            Self::Fold
        } else {
            Self::Positional
        }
    }

    /// Overwrite complete frames and return the number written. Any partial
    /// frame and the tail of the output remain untouched. Zero channels on
    /// either side produce zero frames.
    ///
    /// Use the counts supplied to [`Self::between`]. Identity requires the
    /// same number of channels on both sides.
    pub fn apply(
        self,
        input: &[f32],
        input_channels: u16,
        output: &mut [f32],
        output_channels: u16,
    ) -> usize {
        let width = usize::from(input_channels);
        let stride = usize::from(output_channels);
        if width == 0 || stride == 0 {
            return 0;
        }
        let frames = (input.len() / width).min(output.len() / stride);
        let pairs = input
            .chunks_exact(width)
            .zip(output.chunks_exact_mut(stride));
        match self {
            Self::Identity => {
                output[..frames * stride].copy_from_slice(&input[..frames * width]);
            }
            Self::Replicate => {
                for (src, dst) in pairs {
                    dst.fill(src[0]);
                }
            }
            Self::Fold => {
                let weight = (width as f32).recip();
                for (src, dst) in pairs {
                    dst[0] = src.iter().copied().sum::<f32>() * weight;
                }
            }
            Self::Positional => {
                let common = width.min(stride);
                for (src, dst) in pairs {
                    let (active, padding) = dst.split_at_mut(common);
                    active.copy_from_slice(&src[..common]);
                    padding.fill(0.0);
                }
            }
        }
        frames
    }
}
