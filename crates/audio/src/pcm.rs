//! Convert packed PCM to and from interleaved floating-point samples.
//!
//! Conversion preserves sample order. A sample represents one channel of one
//! frame. Integer PCM uses the most negative value as -1.0, with 128 as silence
//! for unsigned samples. Floating-point PCM preserves finite values above unity.
//! Non-finite input becomes silence in either direction.

use crate::finite_or_zero;
use std::fmt;

/// Encoding of one packed PCM sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmFormat {
    /// Unsigned 8-bit integer.
    U8,
    /// Little-endian signed 16-bit integer.
    I16Le,
    /// Little-endian signed 24-bit integer packed in three bytes.
    I24Le,
    /// Little-endian signed 32-bit integer.
    I32Le,
    /// Little-endian IEEE 754 single precision.
    F32Le,
}

/// The two buffers do not represent the same number of samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmError {
    /// Requested representation.
    pub format: PcmFormat,
    /// Length of the floating-point slice.
    pub samples: usize,
    /// Length of the packed slice in bytes.
    pub bytes: usize,
}

impl fmt::Display for PcmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} bytes do not match {} samples of {:?}",
            self.bytes, self.samples, self.format
        )
    }
}

impl std::error::Error for PcmError {}

impl PcmFormat {
    /// Number of bytes occupied by one channel sample.
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::I16Le => 2,
            Self::I24Le => 3,
            Self::I32Le | Self::F32Le => 4,
        }
    }

    fn check(self, samples: usize, bytes: usize) -> Result<(), PcmError> {
        if samples.checked_mul(self.bytes_per_sample()) == Some(bytes) {
            Ok(())
        } else {
            Err(PcmError {
                format: self,
                samples,
                bytes,
            })
        }
    }

    /// Decode the entire buffer. A length mismatch leaves the output untouched.
    ///
    /// The low bits of 32-bit integers can be lost to floating-point rounding.
    pub fn decode(self, bytes: &[u8], samples: &mut [f32]) -> Result<(), PcmError> {
        self.check(samples.len(), bytes.len())?;
        for (b, sample) in bytes.chunks_exact(self.bytes_per_sample()).zip(samples) {
            *sample = match self {
                Self::U8 => (f32::from(b[0]) - 128.0) / 128.0,
                Self::I16Le => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
                // Left-align the signed sample to put the sign bit at bit 31.
                Self::I24Le => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
                Self::I32Le => {
                    i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
                }
                Self::F32Le => finite_or_zero(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            };
        }
        Ok(())
    }

    /// Encode the entire buffer. A length mismatch leaves the output untouched.
    ///
    /// Integer samples round to nearest (ties away from zero) and saturate to
    /// their representable range. No dithering is applied.
    pub fn encode(self, samples: &[f32], bytes: &mut [u8]) -> Result<(), PcmError> {
        self.check(samples.len(), bytes.len())?;
        for (&sample, b) in samples
            .iter()
            .zip(bytes.chunks_exact_mut(self.bytes_per_sample()))
        {
            let x = finite_or_zero(sample);
            match self {
                Self::U8 => b[0] = ((x * 128.0).round() + 128.0) as u8,
                Self::I16Le => b.copy_from_slice(&((x * 32_768.0).round() as i16).to_le_bytes()),
                Self::I24Le => {
                    let value = ((x * 8_388_608.0).round() as i32).clamp(-8_388_608, 8_388_607);
                    b.copy_from_slice(&value.to_le_bytes()[..3]);
                }
                Self::I32Le => {
                    b.copy_from_slice(&((x * 2_147_483_648.0).round() as i32).to_le_bytes())
                }
                Self::F32Le => b.copy_from_slice(&x.to_le_bytes()),
            }
        }
        Ok(())
    }
}
