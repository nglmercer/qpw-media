use crate::{finite_or_zero, AudioError, AudioFormat};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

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

/// Allocate an inter-thread PCM ring for one writer and one active reader.
///
/// Capacity and transfer counts are in individual samples. A zero capacity
/// selects the minimum of one sample. All allocation happens here. Each
/// transfer publishes its entire accepted prefix with one release store.
/// Neither side waits for the other, and the ring preserves every sample bit.
pub fn sample_ring(capacity: usize) -> (SampleWriter, SampleReader) {
    let shared = Arc::new(Storage {
        samples: (0..capacity.max(1)).map(|_| AtomicU32::new(0)).collect(),
        front: AtomicUsize::new(0),
        end: AtomicUsize::new(0),
        reading: AtomicBool::new(false),
    });
    (SampleWriter(shared.clone()), SampleReader(shared))
}

struct Storage {
    samples: Box<[AtomicU32]>,
    // Positions span two laps. Equal positions mean empty and positions
    // one lap apart mean full, even for non-power-of-two capacities.
    front: AtomicUsize,
    end: AtomicUsize,
    reading: AtomicBool,
}

impl Storage {
    fn count(&self, front: usize, end: usize) -> usize {
        if front <= end {
            end - front
        } else {
            2 * self.samples.len() - front + end
        }
    }

    fn slots(&self, position: usize) -> impl Iterator<Item = &AtomicU32> {
        let (before, after) = self.samples.split_at(position % self.samples.len());
        after.iter().chain(before)
    }
}

/// Producer endpoint of a [`sample_ring`].
pub struct SampleWriter(Arc<Storage>);

impl SampleWriter {
    /// Fixed sample capacity.
    pub fn capacity(&self) -> usize {
        self.0.samples.len()
    }

    /// Number of samples waiting for the reader.
    pub fn backlog(&self) -> usize {
        self.0.count(
            self.0.front.load(Ordering::Acquire),
            self.0.end.load(Ordering::Relaxed),
        )
    }

    /// Number of samples that fit without overwriting queued data.
    pub fn space(&self) -> usize {
        self.capacity() - self.backlog()
    }

    /// Store the prefix that fits. Returns the number of samples accepted.
    pub fn write(&mut self, input: &[f32]) -> usize {
        let end = self.0.end.load(Ordering::Relaxed);
        let n = input.len().min(self.space());
        for (slot, sample) in self.0.slots(end).zip(&input[..n]) {
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
        self.0
            .end
            .store((end + n) % (2 * self.capacity()), Ordering::Release);
        n
    }
}

/// Reader endpoint of a [`sample_ring`]. A clone shares the same cursor,
/// allowing an idle handle to hand off a stream to a replacement worker.
/// Only one reader should be active. Overlapping calls return immediately
/// without consuming or clearing samples.
#[derive(Clone)]
pub struct SampleReader(Arc<Storage>);

impl SampleReader {
    /// Fixed sample capacity.
    pub fn capacity(&self) -> usize {
        self.0.samples.len()
    }

    /// Number of samples available to read.
    pub fn available(&self) -> usize {
        self.0
            .count(
                self.0.front.load(Ordering::Acquire),
                self.0.end.load(Ordering::Acquire),
            )
            .min(self.capacity())
    }

    /// Read available samples, leaving any unused output untouched.
    pub fn read(&mut self, output: &mut [f32]) -> usize {
        if self.0.reading.swap(true, Ordering::Acquire) {
            return 0;
        }
        let front = self.0.front.load(Ordering::Relaxed);
        let end = self.0.end.load(Ordering::Acquire);
        let n = self.0.count(front, end).min(output.len());
        for (slot, sample) in self.0.slots(front).zip(&mut output[..n]) {
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        self.0
            .front
            .store((front + n) % (2 * self.capacity()), Ordering::Release);
        self.0.reading.store(false, Ordering::Release);
        n
    }

    /// Consume all samples published before this call's snapshot.
    pub fn clear(&mut self) {
        if !self.0.reading.swap(true, Ordering::Acquire) {
            let end = self.0.end.load(Ordering::Acquire);
            self.0.front.store(end, Ordering::Release);
            self.0.reading.store(false, Ordering::Release);
        }
    }
}
