use crate::{finite_or_zero, AudioError, AudioFormat};
use std::collections::VecDeque;

/// A FIFO of whole interleaved frames, with storage reserved at construction.
///
/// The owner decides how to synchronize access. Overflow drops the tail of
/// the incoming block. Underflow fills the missing part of a read with silence.
pub struct AudioQueue {
    format: AudioFormat,
    samples: VecDeque<f32>,
    capacity: usize,
    dropped: u64,
    missing: u64,
}

impl AudioQueue {
    /// Capacity is in frames. The queue accepts at most 64 MiB of samples.
    pub fn new(format: AudioFormat, capacity: usize) -> Result<Self, AudioError> {
        let count = capacity
            .checked_mul(usize::from(format.channels()))
            .filter(|n| (1..=16 * 1024 * 1024).contains(n))
            .ok_or(AudioError::InvalidCapacity)?;
        let mut samples = VecDeque::new();
        samples
            .try_reserve_exact(count)
            .map_err(|_| AudioError::AllocationFailed)?;
        Ok(Self {
            format,
            samples,
            capacity,
            dropped: 0,
            missing: 0,
        })
    }

    /// Audio format of every stored frame.
    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Number of whole frames currently available.
    pub fn len(&self) -> usize {
        self.samples.len() / usize::from(self.format.channels())
    }

    /// True when there are no buffered frames.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Maximum number of buffered frames.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Total frames rejected due to overflow.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Total frames replaced with silence due to underflow.
    pub fn missing(&self) -> u64 {
        self.missing
    }

    /// Store as many whole frames as fit and return the accepted frame count.
    pub fn push(&mut self, input: &[f32]) -> Result<usize, AudioError> {
        let channels = usize::from(self.format.channels());
        if input.len() % channels != 0 {
            return Err(AudioError::InvalidInputBlock(0));
        }
        let frames = input.len() / channels;
        let accepted = frames.min(self.capacity - self.len());
        self.samples.extend(
            input[..accepted * channels]
                .iter()
                .copied()
                .map(finite_or_zero),
        );
        self.dropped = self.dropped.saturating_add((frames - accepted) as u64);
        Ok(accepted)
    }

    /// Fill an entire output block and return the number of frames read before
    /// silence was added. A partial frame leaves the queue and output untouched.
    pub fn pop(&mut self, output: &mut [f32]) -> Result<usize, AudioError> {
        let channels = usize::from(self.format.channels());
        if output.len() % channels != 0 {
            return Err(AudioError::InvalidOutputBlock(0));
        }
        let frames = output.len() / channels;
        let read = frames.min(self.len());
        let (data, tail) = output.split_at_mut(read * channels);
        for (out, value) in data.iter_mut().zip(self.samples.drain(..read * channels)) {
            *out = value;
        }
        tail.fill(0.0);
        self.missing = self.missing.saturating_add((frames - read) as u64);
        Ok(read)
    }

    /// Forget any buffered samples after a discontinuity. Counters are cumulative.
    pub fn clear(&mut self) {
        self.samples.clear();
    }
}
