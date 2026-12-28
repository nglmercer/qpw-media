//! One producer and one disk consumer per take. The control handle observes
//! the ring via a second reader handle that never advances the cursor.

use crate::{checked_format, files, wave, AudioFormat, RecorderError, WavWriter};
use qpw_audio::{sample_ring, SampleReader, SampleWriter};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The worker remains in Starting while paused or opening the file.
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
#[repr(u8)]
pub enum RecorderWriterState {
    #[default]
    Starting,
    Recording,
    Stopping,
    Finished,
    Error,
}

use RecorderWriterState::{Error, Finished, Recording, Starting, Stopping};

/// A control-thread snapshot. Frame counters are shared across all channels.
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderDiagnostics {
    pub frames_written: u64,
    pub dropped_frames: u64,
    pub queue_depth: usize,
    pub queue_capacity: usize,
    pub sample_rate: u32,
    pub channels: u16,
    pub writer_state: RecorderWriterState,
    pub file_bytes: u64,
    pub temporary_path: PathBuf,
    pub last_error: Option<String>,
}

/// A finalized take, ready for publication.
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderResult {
    pub temporary_path: PathBuf,
    pub frames_written: u64,
    pub dropped_frames: u64,
    pub file_bytes: u64,
}

struct Session {
    path: PathBuf,
    format: AudioFormat,
    queue: SampleReader,
    enabled: AtomicBool,
    publishing: AtomicBool,
    phase: AtomicU8,
    bytes: AtomicU64,
    lost: AtomicU64,
    error: OnceLock<String>,
}

impl Session {
    fn state(&self) -> RecorderWriterState {
        [Starting, Recording, Stopping, Finished, Error][self.phase.load(Ordering::SeqCst) as usize]
    }

    fn transition(&self, state: RecorderWriterState) {
        // An open completing after a stop cannot put the take back in Recording.
        self.phase.fetch_max(state as u8, Ordering::SeqCst);
    }

    fn fail(&self, message: String) {
        let _ = self.error.set(message);
        self.transition(Error);
    }

    fn channels(&self) -> usize {
        self.format.channels().into()
    }

    fn run(&self) -> Result<RecorderResult, RecorderError> {
        let mut file = WavWriter::create(&self.path, self.format)?;
        self.bytes.store(file.file_bytes(), Ordering::Release);
        if self.enabled.load(Ordering::Acquire) {
            self.transition(Recording);
        }
        let mut reader = self.queue.clone();
        let mut block = vec![0.0; reader.capacity().min(4096 * self.channels())];
        loop {
            // Check both flags BEFORE the final read. A push admitted before
            // Stopping either published already or is still in progress.
            let closing = self.state() == Stopping && !self.publishing.load(Ordering::SeqCst);
            let n = reader.read(&mut block);
            if n != 0 {
                file.write_interleaved(&block[..n])?;
                self.bytes.store(file.file_bytes(), Ordering::Release);
            } else if closing {
                break;
            } else {
                thread::park_timeout(Duration::from_millis(5));
            }
        }
        let header = file.finalize()?;
        Ok(RecorderResult {
            temporary_path: self.path.clone(),
            frames_written: header.frames,
            dropped_frames: self.lost.load(Ordering::Acquire),
            file_bytes: header.file_bytes,
        })
    }
}

/// Single-producer input. No file access, allocation, locks or waits in [`Self::push`].
pub struct RecorderSink {
    producer: SampleWriter,
    session: Arc<Session>,
}

impl fmt::Debug for RecorderSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecorderSink")
            .field("format", &self.audio_format())
            .field("queued_frames", &self.queue_depth())
            .finish_non_exhaustive()
    }
}

impl RecorderSink {
    /// Format expected by [`Self::push`].
    pub fn audio_format(&self) -> AudioFormat {
        self.session.format
    }

    /// Number of frames waiting to be written.
    pub fn queue_depth(&self) -> usize {
        self.producer.backlog() / self.session.channels()
    }

    /// Maximum queued frames.
    pub fn queue_capacity(&self) -> usize {
        self.producer.capacity() / self.session.channels()
    }

    /// Total frames refused due to queue pressure or worker failure.
    pub fn dropped_frames(&self) -> u64 {
        self.session.lost.load(Ordering::Acquire)
    }

    /// Offer interleaved samples and return the number of frames consumed.
    /// A partial last frame is ignored. Before resume or after a normal stop,
    /// whole frames are consumed silently so a host may leave the sink routed.
    pub fn push(&mut self, samples: &[f32]) -> usize {
        let s = &self.session;
        let width = s.channels();
        let frames = samples.len() / width;
        if frames == 0 {
            return 0;
        }
        // A single producer can publish at a time. Sequential consistency
        // orders this announcement and the phase check against stop + drain.
        s.publishing.store(true, Ordering::SeqCst);
        let accepted = match s.state() {
            Error => 0,
            Starting | Recording if s.enabled.load(Ordering::Acquire) => {
                self.producer.write(&samples[..frames * width]) / width
            }
            _ => frames,
        };
        if accepted < frames {
            s.lost
                .fetch_add((frames - accepted) as u64, Ordering::Relaxed);
        }
        s.publishing.store(false, Ordering::SeqCst);
        accepted
    }
}

/// Control handle for a single recording. Dropping it requests a stop and
/// waits for completion. Drop on a control thread, outside any audio callback.
pub struct RecorderWriter {
    session: Arc<Session>,
    worker: Option<JoinHandle<Result<RecorderResult, RecorderError>>>,
}

impl fmt::Debug for RecorderWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecorderWriter")
            .field("status", &self.status())
            .finish()
    }
}

impl RecorderWriter {
    /// Queue audio immediately, including while the worker opens the path.
    pub fn start(
        format: impl TryInto<AudioFormat, Error: fmt::Display>,
        path: impl Into<PathBuf>,
        capacity_frames: usize,
    ) -> Result<(RecorderSink, Self), RecorderError> {
        Self::spawn(checked_format(format)?, path.into(), capacity_frames, true)
    }

    /// Open the file but discard input until [`Self::resume`].
    pub fn start_paused(
        format: impl TryInto<AudioFormat, Error: fmt::Display>,
        path: impl Into<PathBuf>,
        capacity_frames: usize,
    ) -> Result<(RecorderSink, Self), RecorderError> {
        Self::spawn(checked_format(format)?, path.into(), capacity_frames, false)
    }

    /// Start a take under the supplied directory's pending directory.
    pub fn start_pending(
        directory: impl AsRef<Path>,
        format: impl TryInto<AudioFormat, Error: fmt::Display>,
        capacity_frames: usize,
    ) -> Result<(RecorderSink, Self), RecorderError> {
        Self::start(
            format,
            files::pending_path(directory.as_ref()),
            capacity_frames,
        )
    }

    /// Prepare a pending take without recording idle input.
    pub fn start_pending_paused(
        directory: impl AsRef<Path>,
        format: impl TryInto<AudioFormat, Error: fmt::Display>,
        capacity_frames: usize,
    ) -> Result<(RecorderSink, Self), RecorderError> {
        Self::start_paused(
            format,
            files::pending_path(directory.as_ref()),
            capacity_frames,
        )
    }

    fn spawn(
        format: AudioFormat,
        path: PathBuf,
        frames: usize,
        enabled: bool,
    ) -> Result<(RecorderSink, Self), RecorderError> {
        if path.as_os_str().is_empty() {
            return Err(RecorderError::InvalidPath("path is empty".into()));
        }
        // Bound the ring to the same 64 MiB sample budget as qpw_audio::AudioQueue.
        let samples = frames
            .checked_mul(format.channels().into())
            .filter(|n| (1..=16 * 1024 * 1024).contains(n))
            .ok_or_else(|| {
                RecorderError::InvalidFormat("queue must hold 1 to 16777216 samples".into())
            })?;
        let (producer, queue) = sample_ring(samples);
        let session = Arc::new(Session {
            path,
            format,
            queue,
            enabled: AtomicBool::new(enabled),
            publishing: AtomicBool::new(false),
            phase: AtomicU8::new(Starting as u8),
            bytes: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            error: OnceLock::new(),
        });
        let disk = session.clone();
        let worker = thread::Builder::new()
            .name("qpw-recording".into())
            .spawn(move || {
                let result = disk.run();
                match &result {
                    Err(e) => disk.fail(e.to_string()),
                    Ok(_) => disk.transition(Finished),
                }
                result
            })
            .map_err(|e| RecorderError::Writer(e.to_string()))?;
        Ok((
            RecorderSink {
                producer,
                session: session.clone(),
            },
            Self {
                session,
                worker: Some(worker),
            },
        ))
    }

    /// Path allocated at creation. A failed open is reported asynchronously.
    pub fn temporary_path(&self) -> &Path {
        &self.session.path
    }

    /// Begin accepting frames. A stopped take cannot be restarted.
    pub fn resume(&self) -> Result<(), RecorderError> {
        if !matches!(self.session.state(), Starting | Recording) {
            return Err(RecorderError::AlreadyStopped);
        }
        self.session.enabled.store(true, Ordering::Release);
        self.session.transition(Recording);
        Ok(())
    }

    /// Stop accepting frames and wake the worker to drain the queue.
    pub fn request_stop(&mut self) -> Result<(), RecorderError> {
        let worker = self.worker.as_ref().ok_or(RecorderError::AlreadyStopped)?;
        self.session.transition(Stopping);
        worker.thread().unpark();
        Ok(())
    }

    /// Return a completed take once, without waiting on an active worker.
    /// Worker errors remain observable after the initial delivery.
    pub fn poll(&mut self) -> Result<Option<RecorderResult>, RecorderError> {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return self.join().map(Some);
        }
        if self.worker.is_none() {
            if let Some(error) = self.session.error.get() {
                return Err(RecorderError::Writer(error.clone()));
            }
        }
        Ok(None)
    }

    /// Stop and wait until the worker has closed the file.
    pub fn finish(&mut self) -> Result<RecorderResult, RecorderError> {
        self.request_stop()?;
        self.join()
    }

    fn join(&mut self) -> Result<RecorderResult, RecorderError> {
        let worker = self.worker.take().ok_or(RecorderError::AlreadyStopped)?;
        worker.join().unwrap_or_else(|_| {
            let message = "recording worker panicked";
            self.session.fail(message.into());
            Err(RecorderError::Writer(message.into()))
        })
    }

    /// Inspect progress without waiting on file I/O.
    pub fn status(&self) -> RecorderDiagnostics {
        let s = &self.session;
        let writer_state = s.state();
        let file_bytes = s.bytes.load(Ordering::Acquire);
        RecorderDiagnostics {
            frames_written: file_bytes.saturating_sub(wave::OFFSET) / wave::stride(s.format),
            dropped_frames: s.lost.load(Ordering::Acquire),
            queue_depth: s.queue.available() / s.channels(),
            queue_capacity: s.queue.capacity() / s.channels(),
            sample_rate: s.format.sample_rate(),
            channels: s.format.channels(),
            writer_state,
            file_bytes,
            temporary_path: s.path.clone(),
            last_error: s.error.get().cloned(),
        }
    }
}

impl Drop for RecorderWriter {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let idle = !self.session.enabled.load(Ordering::Acquire);
            if self
                .finish()
                .is_ok_and(|take| idle && take.frames_written == 0)
            {
                let _ = std::fs::remove_file(self.temporary_path());
            }
        }
    }
}
