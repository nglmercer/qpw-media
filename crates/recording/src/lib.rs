//! Asynchronous recording of interleaved floating-point audio.
//!
//! Keep the [`RecorderSink`] on the audio thread and the [`RecorderWriter`]
//! on a control thread. The latter owns a background disk worker. An interrupted
//! take in the pending directory can be recovered on the next launch with
//! [`scan_pending_recordings`]. Scan only after all writers have stopped.
//!
//! ```no_run
//! use qpw_recording::{AudioFormat, RecorderWriter};
//!
//! let format = AudioFormat::new(48_000, 2)?;
//! let (mut input, mut control) = RecorderWriter::start_pending("takes", format, 12_000)?;
//! assert_eq!(input.push(&[0.25, -0.25]), 1);
//! let take = control.finish()?;
//! assert_eq!(take.frames_written, 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod files;
mod session;
mod wave;

pub use files::{
    copy_recording, copy_recording_preserving_source, default_recording_filename,
    pending_recording_dir, render_recording_filename, replace_recording_preserving_source,
    scan_pending_recordings, unique_recording_path, RecoveredRecording,
};
pub use qpw_audio::AudioFormat;
pub use session::{
    RecorderDiagnostics, RecorderResult, RecorderSink, RecorderWriter, RecorderWriterState,
};
pub use wave::{read_wav_header, repair_wav_header, WavHeader, WavWriter, MAX_RIFF_DATA_BYTES};

use std::{fmt, io};

/// A setup, recording or file management failure.
#[derive(Debug)]
pub enum RecorderError {
    InvalidFormat(String),
    InvalidPath(String),
    TooLarge { bytes: u64 },
    Writer(String),
    AlreadyStopped,
    InvalidWav(String),
    Io(io::Error),
}

impl fmt::Display for RecorderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat(reason) => write!(f, "recording format is invalid: {reason}"),
            Self::InvalidPath(reason) => write!(f, "recording path is invalid: {reason}"),
            Self::TooLarge { bytes } => write!(
                f,
                "recording WAV file is too large for classic RIFF ({bytes} bytes)"
            ),
            Self::Writer(reason) => write!(f, "recording writer thread failed: {reason}"),
            Self::AlreadyStopped => f.write_str("recording writer has already been stopped"),
            Self::InvalidWav(reason) => {
                write!(f, "recording file is not a valid float32 WAV: {reason}")
            }
            Self::Io(error) => write!(f, "could not access recording file: {error}"),
        }
    }
}

impl std::error::Error for RecorderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for RecorderError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn checked_format(
    format: impl TryInto<AudioFormat, Error: fmt::Display>,
) -> Result<AudioFormat, RecorderError> {
    format
        .try_into()
        .map_err(|e| RecorderError::InvalidFormat(e.to_string()))
}
