use crate::{Frame, VideoError, VideoSpec};
use std::time::Duration;

/// A frame and its presentation time relative to the start of the stream.
#[derive(Clone, Copy, Debug)]
pub struct TimedFrame<'a> {
    pub pts: Duration,
    pub frame: Frame<'a>,
}

/// Reusable storage for a video worker or preview. A full queue evicts its
/// oldest frame. The consumer borrows a slot until the next mutable operation.
///
/// The caller owns scheduling and cross-thread synchronization.
pub struct FrameQueue {
    spec: VideoSpec,
    pixels: Vec<u8>,
    times: Vec<Duration>,
    head: usize,
    len: usize,
    dropped: u64,
}

impl FrameQueue {
    /// Allocate 1–8 slots, with a combined limit of 256 MiB of pixel data.
    pub fn new(spec: VideoSpec, capacity: usize) -> Result<Self, VideoError> {
        if !(1..=crate::MAX_QUEUE_DEPTH).contains(&capacity)
            || spec.frame_bytes() * capacity > 256 * 1024 * 1024
        {
            return Err(VideoError::InvalidCapacity);
        }
        let bytes = spec.frame_bytes() * capacity;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(bytes)
            .map_err(|_| VideoError::AllocationFailed)?;
        pixels.resize(bytes, 0);
        Ok(Self {
            spec,
            pixels,
            times: vec![Duration::ZERO; capacity],
            head: 0,
            len: 0,
            dropped: 0,
        })
    }

    /// Number of available frames.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when there are no buffered frames.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of allocated slots.
    pub fn capacity(&self) -> usize {
        self.times.len()
    }

    /// Cumulative count of frames evicted or skipped by [Self::pop_latest].
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Store a frame without its row padding. A format change requires a new queue.
    pub fn push(&mut self, frame: Frame<'_>, pts: Duration) -> Result<(), VideoError> {
        if frame.spec() != self.spec {
            return Err(VideoError::SpecMismatch);
        }
        let slot = (self.head + self.len) % self.capacity();
        let bytes = self.spec.frame_bytes();
        frame.copy_to(&mut self.pixels[slot * bytes..(slot + 1) * bytes])?;
        self.times[slot] = pts;
        if self.len == self.capacity() {
            self.skip(1);
        }
        self.len += 1;
        Ok(())
    }

    fn skip(&mut self, count: usize) {
        self.head = (self.head + count) % self.capacity();
        self.len -= count;
        self.dropped = self.dropped.saturating_add(count as u64);
    }

    /// Return the oldest frame in insertion order.
    pub fn pop(&mut self) -> Option<TimedFrame<'_>> {
        if self.is_empty() {
            return None;
        }
        let slot = self.head;
        self.head = (slot + 1) % self.capacity();
        self.len -= 1;
        let bytes = self.spec.frame_bytes();
        let data = &self.pixels[slot * bytes..(slot + 1) * bytes];
        let frame = Frame::new(self.spec, data).expect("slots always match the configured format");
        Some(TimedFrame {
            pts: self.times[slot],
            frame,
        })
    }

    /// Return the newest frame and discard any older frames to minimize preview latency.
    pub fn pop_latest(&mut self) -> Option<TimedFrame<'_>> {
        self.skip(self.len.saturating_sub(1));
        self.pop()
    }

    /// Discard all pending frames after a seek or discontinuity.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}
