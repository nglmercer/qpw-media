use crate::AudioError;

/// Sample rate and channel count of an interleaved PCM stream.
///
/// One frame contains one sample per channel, in channel order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioFormat {
    sample_rate: u32,
    channels: u16,
}

impl AudioFormat {
    /// Accepts sample rates of 1 to 768,000 Hz and 1 to 64 channels.
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, AudioError> {
        if !(1..=768_000).contains(&sample_rate) {
            return Err(AudioError::InvalidSampleRate(sample_rate));
        }
        if !(1..=64).contains(&channels) {
            return Err(AudioError::InvalidChannelCount(channels));
        }
        Ok(Self {
            sample_rate,
            channels,
        })
    }

    /// Number of frames per second.
    pub const fn sample_rate(self) -> u32 {
        self.sample_rate
    }

    /// Number of samples per frame.
    pub const fn channels(self) -> u16 {
        self.channels
    }
}
