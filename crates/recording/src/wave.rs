//! Compact float WAV files with a fixed data offset across open, close and
//! recovery. A placeholder reports zero data bytes until the take is closed.

use crate::{checked_format, AudioFormat, RecorderError};
use qpw_audio::{pcm::PcmFormat, wav};
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::Path;

const FLOAT: PcmFormat = PcmFormat::F32Le;
pub(crate) const OFFSET: u64 = wav::COMPACT_HEADER_BYTES as u64;
/// Classic RIFF stores the length after its first eight bytes in a u32.
pub const MAX_RIFF_DATA_BYTES: u64 = u32::MAX as u64 + 8 - OFFSET;

pub(crate) fn stride(format: AudioFormat) -> u64 {
    u64::from(format.channels()) * FLOAT.bytes_per_sample() as u64
}

/// Size of the complete interleaved frames in a compact float WAV file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavHeader {
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
    pub data_bytes: u64,
    pub file_bytes: u64,
}

impl WavHeader {
    fn from_payload(format: AudioFormat, bytes: u64) -> Result<Self, RecorderError> {
        let width = stride(format);
        let frames = bytes / width;
        let data_bytes = frames * width;
        if data_bytes > MAX_RIFF_DATA_BYTES {
            return Err(RecorderError::TooLarge { bytes: data_bytes });
        }
        Ok(Self {
            sample_rate: format.sample_rate(),
            channels: format.channels(),
            frames,
            data_bytes,
            file_bytes: OFFSET + data_bytes,
        })
    }
}

/// Seekable disk writer for takes of unknown duration. All calls perform
/// synchronous file I/O. Use [`crate::RecorderWriter`] for real-time input.
#[derive(Debug)]
pub struct WavWriter {
    file: File,
    format: AudioFormat,
    header: WavHeader,
}

impl WavWriter {
    /// Exclusively create a recording, including missing directories.
    pub fn create(
        path: impl AsRef<Path>,
        format: impl TryInto<AudioFormat, Error: std::fmt::Display>,
    ) -> Result<Self, RecorderError> {
        let format = checked_format(format)?;
        let bytes = wav::compact_header(format, FLOAT, 0)?;
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create_new(path)?;
        file.write_all(&bytes)?;
        Ok(Self {
            file,
            format,
            header: WavHeader::from_payload(format, 0)?,
        })
    }

    /// Validated input format.
    pub fn format(&self) -> AudioFormat {
        self.format
    }
    /// Number of frames successfully appended.
    pub fn frames(&self) -> u64 {
        self.header.frames
    }
    /// Size of the audio payload.
    pub fn data_bytes(&self) -> u64 {
        self.header.data_bytes
    }
    /// Combined size of the header and audio payload.
    pub fn file_bytes(&self) -> u64 {
        self.header.file_bytes
    }

    /// Append a block of whole frames. Reject partial frames and RIFF overflow
    /// before touching the file. After an I/O failure drop the writer and
    /// recover the file with [`repair_wav_header`].
    pub fn write_interleaved(&mut self, samples: &[f32]) -> Result<(), RecorderError> {
        let channels = usize::from(self.format.channels());
        if samples.len() % channels != 0 {
            return Err(RecorderError::InvalidFormat(format!(
                "{} samples are not a whole number of {channels}-channel frames",
                samples.len()
            )));
        }
        let next = WavHeader::from_payload(
            self.format,
            self.data_bytes() + std::mem::size_of_val(samples) as u64,
        )?;
        let mut buffer = [0u8; 16 * 1024];
        for block in samples.chunks(buffer.len() / FLOAT.bytes_per_sample()) {
            let bytes = &mut buffer[..std::mem::size_of_val(block)];
            FLOAT.encode(block, bytes).map_err(std::io::Error::other)?;
            self.file.write_all(bytes)?;
        }
        self.header = next;
        Ok(())
    }

    /// Commit the payload length and close the file.
    pub fn finalize(mut self) -> Result<WavHeader, RecorderError> {
        commit(&mut self.file, self.format, self.header)
    }
}

fn commit(
    file: &mut File,
    format: AudioFormat,
    header: WavHeader,
) -> Result<WavHeader, RecorderError> {
    // from_payload has checked the RIFF limit. Generate the replacement first
    // so an invalid header can never truncate a pending take.
    let bytes = wav::compact_header(format, FLOAT, header.frames as u32)?;
    file.rewind()?;
    file.write_all(&bytes)?;
    file.set_len(header.file_bytes)?;
    file.flush()?;
    Ok(header)
}

fn inspect(file: &mut File) -> Result<(AudioFormat, u64, u64), RecorderError> {
    let available = file
        .metadata()?
        .len()
        .checked_sub(OFFSET)
        .ok_or_else(|| RecorderError::InvalidWav("file is shorter than its header".into()))?;
    let mut bytes = [0; wav::COMPACT_HEADER_BYTES];
    file.read_exact(&mut bytes)?;
    let (format, encoding, declared) =
        wav::inspect_compact_header(bytes).map_err(|e| RecorderError::InvalidWav(e.to_string()))?;
    if encoding != FLOAT {
        return Err(RecorderError::InvalidWav(
            "expected 32-bit IEEE float samples".into(),
        ));
    }
    Ok((format, u64::from(declared), available))
}

/// Report the declared audio length, limited to complete frames on disk.
pub fn read_wav_header(path: impl AsRef<Path>) -> Result<WavHeader, RecorderError> {
    let (format, declared, available) = inspect(&mut File::open(path)?)?;
    WavHeader::from_payload(format, declared.min(available))
}

/// Reconstruct both lengths using the physical size of an interrupted take.
/// An incomplete last frame is removed. Never run on an active writer.
pub fn repair_wav_header(path: impl AsRef<Path>) -> Result<WavHeader, RecorderError> {
    let mut file = File::options().read(true).write(true).open(path)?;
    let (format, _, available) = inspect(&mut file)?;
    let header = WavHeader::from_payload(format, available)?;
    commit(&mut file, format, header)
}
