//! Device-paced audio for a dedicated worker thread. Buffers contain one
//! interleaved block of floating-point samples. Open both ends at a common
//! sample rate or convert rates before routing.
//!
//! On Linux, use a PCM path from `qpw_devices::list` or `None` for the first
//! available compatible device. This opens the ALSA kernel device directly.
//! A sound server may already own it. On Windows, use the default wave mapper
//! (`None`), a decimal WinMM device index, or an interface path matching a
//! WinMM endpoint. WinMM uses 16-bit PCM.
//!
//! Calls may wait for hardware. The wait budget is two seconds per block
//! and five seconds to drain. On a stream error a partial transfer may have
//! taken place. Drop the stream and reopen it to restart at a known boundary.

use qpw_audio::AudioFormat;
use std::{ffi::OsStr, io, time::Duration};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::Stream;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Stream;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Capture,
    Playback,
}

fn block_samples(format: AudioFormat, frames: usize) -> io::Result<usize> {
    if !(1..=65536).contains(&frames) || frames > format.sample_rate() as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 65536 frames and at most one second per block",
        ));
    }
    Ok(frames * usize::from(format.channels()))
}

fn check_size(actual: usize, expected: usize) -> io::Result<()> {
    if actual != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one complete audio block",
        ));
    }
    Ok(())
}

/// One recording stream. Dropping it stops capture.
pub struct Capture {
    stream: Stream,
    samples: usize,
}

impl Capture {
    /// Open a microphone or other capture device. Each block must contain
    /// 1 to 65536 frames and span at most one second.
    pub fn open(
        device: Option<&OsStr>,
        format: AudioFormat,
        block_frames: usize,
    ) -> io::Result<Self> {
        let samples = block_samples(format, block_frames)?;
        let stream = Stream::open(Direction::Capture, device, format, block_frames)?;
        Ok(Self { stream, samples })
    }

    /// Read exactly one block. A length mismatch leaves the stream untouched.
    pub fn read(&mut self, samples: &mut [f32]) -> io::Result<()> {
        check_size(samples.len(), self.samples)?;
        self.stream.read(samples)
    }
}

/// One playback stream. Dropping it cancels any pending playback.
pub struct Playback {
    stream: Stream,
    samples: usize,
}

impl Playback {
    /// Open an output device. Each block must contain 1 to 65536 frames and
    /// span at most one second.
    pub fn open(
        device: Option<&OsStr>,
        format: AudioFormat,
        block_frames: usize,
    ) -> io::Result<Self> {
        let samples = block_samples(format, block_frames)?;
        let stream = Stream::open(Direction::Playback, device, format, block_frames)?;
        Ok(Self { stream, samples })
    }

    /// Queue one block. Integer outputs saturate at their full-scale limits.
    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        check_size(samples.len(), self.samples)?;
        self.stream.write(samples)
    }

    /// Wait until the device returns all queued frames. Subsequent writes
    /// start a new run on the same device.
    pub fn drain(&mut self) -> io::Result<()> {
        self.stream.drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_blocks_before_opening_hardware() {
        let format = AudioFormat::new(48_000, 2).unwrap();
        assert_eq!(block_samples(format, 480).unwrap(), 960);
        assert!(check_size(959, 960).is_err());
        assert!(check_size(961, 960).is_err());
        for size in [0, 48_001, usize::MAX] {
            assert!(
                matches!(Capture::open(None, format, size), Err(e) if e.kind() == io::ErrorKind::InvalidInput)
            );
            assert!(
                matches!(Playback::open(None, format, size), Err(e) if e.kind() == io::ErrorKind::InvalidInput)
            );
        }
    }
}
