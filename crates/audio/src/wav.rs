//! Streaming RIFF/WAVE for integer PCM (tag 1) and IEEE float32 (tag 3).
//!
//! Only sequential I/O is needed. Buffer files with [`std::io::BufReader`] or
//! [`std::io::BufWriter`] as appropriate. Keep blocking I/O off audio callbacks.
//!
//! ```
//! use qpw_audio::{AudioFormat, pcm::PcmFormat, wav::{Reader, Writer}};
//!
//! let format = AudioFormat::new(48_000, 2)?;
//! let mut writer = Writer::new(Vec::new(), format, PcmFormat::I16Le, 1)?;
//! writer.write_frames(&[0.5, -0.5])?;
//! let bytes = writer.finish()?;
//! let mut reader = Reader::new(bytes.as_slice())?;
//! let mut samples = [0.0; 2];
//! assert_eq!(reader.read_frames(&mut samples)?, 1);
//! assert_eq!(samples, [0.5, -0.5]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::{pcm::PcmFormat, AudioFormat};
use std::io::{
    self, Error,
    ErrorKind::{InvalidData, InvalidInput},
    Read, Write,
};

const BLOCK: usize = 4096;

fn read<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn skip(input: &mut impl Read, mut bytes: u32) -> io::Result<()> {
    let mut buffer = [0; BLOCK];
    while bytes > 0 {
        let n = (bytes as usize).min(BLOCK);
        input.read_exact(&mut buffer[..n])?;
        bytes -= n as u32;
    }
    Ok(())
}

fn read_format(input: &mut impl Read) -> io::Result<(AudioFormat, PcmFormat)> {
    let tag = u16::from_le_bytes(read(input)?);
    let channels = u16::from_le_bytes(read(input)?);
    let rate = u32::from_le_bytes(read(input)?);
    let byte_rate = u32::from_le_bytes(read(input)?);
    let align = u16::from_le_bytes(read(input)?);
    let bits = u16::from_le_bytes(read(input)?);
    let format = AudioFormat::new(rate, channels).map_err(|e| Error::new(InvalidData, e))?;
    let encoding = match (tag, bits) {
        (1, 8) => PcmFormat::U8,
        (1, 16) => PcmFormat::I16Le,
        (1, 24) => PcmFormat::I24Le,
        (1, 32) => PcmFormat::I32Le,
        (3, 32) => PcmFormat::F32Le,
        _ => return Err(Error::new(InvalidData, "unsupported WAV encoding")),
    };
    if align != channels * (bits / 8) || byte_rate != rate * u32::from(align) {
        return Err(Error::new(
            InvalidData,
            "inconsistent WAV frame or byte rate",
        ));
    }
    Ok((format, encoding))
}

/// Reads the first data chunk, including its final padding byte if needed.
pub struct Reader<R> {
    input: R,
    format: AudioFormat,
    encoding: PcmFormat,
    remaining: u32,
    padded: bool,
}

impl<R: Read> Reader<R> {
    /// Read the header and skip ancillary chunks until audio data begins.
    pub fn new(mut input: R) -> io::Result<Self> {
        let id = read::<4>(&mut input)?;
        let size = u32::from_le_bytes(read(&mut input)?);
        let kind = read::<4>(&mut input)?;
        if &id != b"RIFF" || &kind != b"WAVE" || size < 4 || size % 2 != 0 {
            return Err(Error::new(InvalidData, "invalid RIFF/WAVE header"));
        }
        let mut left = size - 4;
        let mut spec = None;
        while left >= 8 {
            let id = read::<4>(&mut input)?;
            let len = u32::from_le_bytes(read(&mut input)?);
            left -= 8;
            // Both the RIFF budget and each padded chunk are even. Check
            // before rounding up so an untrusted u32::MAX cannot wrap.
            if len > left {
                return Err(Error::new(InvalidData, "chunk exceeds RIFF size"));
            }
            let padded = len + len % 2;
            left -= padded;
            match &id {
                b"fmt " => {
                    if spec.is_some() || len < 16 || len == 17 {
                        return Err(Error::new(InvalidData, "invalid WAV format chunk"));
                    }
                    spec = Some(read_format(&mut input)?);
                    if len > 16 {
                        let extra = u16::from_le_bytes(read(&mut input)?);
                        if u32::from(extra) > len - 18 {
                            return Err(Error::new(InvalidData, "truncated WAV format extension"));
                        }
                        skip(&mut input, padded - 18)?;
                    }
                }
                b"data" => {
                    let (format, encoding) =
                        spec.ok_or_else(|| Error::new(InvalidData, "missing WAV format"))?;
                    let align = u32::from(format.channels()) * encoding.bytes_per_sample() as u32;
                    if len % align != 0 {
                        return Err(Error::new(InvalidData, "partial WAV frame"));
                    }
                    return Ok(Self {
                        input,
                        format,
                        encoding,
                        remaining: len / align,
                        padded: len != padded,
                    });
                }
                _ => skip(&mut input, padded)?,
            }
        }
        Err(Error::new(InvalidData, "missing WAV data"))
    }

    /// Sample rate and number of channels in the stream.
    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// On-disk representation of one channel sample.
    pub fn encoding(&self) -> PcmFormat {
        self.encoding
    }

    /// Frames declared by the header that have yet to be read.
    pub fn remaining_frames(&self) -> u32 {
        self.remaining
    }

    /// Fill as many whole interleaved frames as fit and return their count.
    /// Excess samples remain untouched. A failed read may have consumed part
    /// of a frame and the reader must be discarded.
    pub fn read_frames(&mut self, samples: &mut [f32]) -> io::Result<usize> {
        let channels = usize::from(self.format.channels());
        let frames = (samples.len() / channels).min(self.remaining as usize);
        let width = self.encoding.bytes_per_sample();
        let mut bytes = [0; BLOCK];
        for chunk in samples[..frames * channels].chunks_mut(BLOCK / width) {
            let raw = &mut bytes[..chunk.len() * width];
            self.input.read_exact(raw)?;
            self.encoding.decode(raw, chunk).map_err(Error::other)?;
        }
        self.remaining -= frames as u32;
        if self.remaining == 0 && self.padded {
            read::<1>(&mut self.input)?;
            self.padded = false;
        }
        Ok(frames)
    }
}

/// Size of a fixed WAV header containing a 16-byte format chunk and data chunk.
pub const COMPACT_HEADER_BYTES: usize = 44;

/// Build a fixed-size WAV header for a recorder that updates its length in
/// place. A placeholder uses zero frames. Float output omits the
/// extension and fact chunk for compatibility with existing 44-byte layouts.
/// For general streaming output prefer [`Writer`].
pub fn compact_header(
    format: AudioFormat,
    encoding: PcmFormat,
    frames: u32,
) -> io::Result<[u8; COMPACT_HEADER_BYTES]> {
    let mut header = [0; COMPACT_HEADER_BYTES];
    write_header(&mut &mut header[..], format, encoding, frames, false)?;
    Ok(header)
}

/// Inspect the format and declared data bytes of a [`compact_header`].
///
/// A recorder can lose power between updating the two length fields. Validate
/// the rest of the header independently of both lengths, and return the raw
/// data length for the caller to check against the available whole frames.
/// Use [`Reader`] for finalized files where both lengths must be valid.
pub fn inspect_compact_header(
    mut header: [u8; COMPACT_HEADER_BYTES],
) -> io::Result<(AudioFormat, PcmFormat, u32)> {
    let mut length = [0; 4];
    length.copy_from_slice(&header[40..]);
    header[4..8].copy_from_slice(&36u32.to_le_bytes());
    header[40..].fill(0);
    let reader = Reader::new(&header[..])?;
    Ok((
        reader.format(),
        reader.encoding(),
        u32::from_le_bytes(length),
    ))
}

fn write_header(
    output: &mut impl Write,
    format: AudioFormat,
    encoding: PcmFormat,
    frames: u32,
    fact: bool,
) -> io::Result<bool> {
    let float = encoding == PcmFormat::F32Le;
    let bits = encoding.bytes_per_sample() as u16 * 8;
    let align = format.channels() * (bits / 8);
    let byte_rate = format.sample_rate() * u32::from(align);
    let len = u64::from(frames) * u64::from(align);
    // Float adds a 2-byte format extension length and a 12-byte fact chunk.
    let overhead = if fact { 50 } else { 36 };
    let size = u32::try_from(overhead + len + len % 2)
        .map_err(|_| Error::new(InvalidInput, "stream exceeds RIFF size limit"))?;

    output.write_all(b"RIFF")?;
    output.write_all(&size.to_le_bytes())?;
    output.write_all(b"WAVEfmt ")?;
    output.write_all(&(if fact { 18u32 } else { 16 }).to_le_bytes())?;
    output.write_all(&(if float { 3u16 } else { 1 }).to_le_bytes())?;
    output.write_all(&format.channels().to_le_bytes())?;
    output.write_all(&format.sample_rate().to_le_bytes())?;
    output.write_all(&byte_rate.to_le_bytes())?;
    output.write_all(&align.to_le_bytes())?;
    output.write_all(&bits.to_le_bytes())?;
    if fact {
        output.write_all(&0u16.to_le_bytes())?;
        output.write_all(b"fact")?;
        output.write_all(&4u32.to_le_bytes())?;
        output.write_all(&frames.to_le_bytes())?;
    }
    output.write_all(b"data")?;
    output.write_all(&(len as u32).to_le_bytes())?;
    Ok(len % 2 != 0)
}

/// Writes a single data chunk with a known frame count. Call [`Self::finish`]
/// to check the final length and append padding.
pub struct Writer<W> {
    output: W,
    channels: usize,
    encoding: PcmFormat,
    remaining: Option<u32>,
    padded: bool,
}

impl<W: Write> Writer<W> {
    /// Validate the declared stream size and write the header without seeking.
    pub fn new(
        mut output: W,
        format: AudioFormat,
        encoding: PcmFormat,
        frames: u32,
    ) -> io::Result<Self> {
        let padded = write_header(
            &mut output,
            format,
            encoding,
            frames,
            encoding == PcmFormat::F32Le,
        )?;
        Ok(Self {
            output,
            channels: usize::from(format.channels()),
            encoding,
            remaining: Some(frames),
            padded,
        })
    }

    /// Write whole interleaved frames. A partial frame or too many frames
    /// is rejected before any output. An I/O error invalidates the writer.
    pub fn write_frames(&mut self, samples: &[f32]) -> io::Result<()> {
        let remaining = self
            .remaining
            .ok_or_else(|| Error::other("previous WAV write failed"))?;
        let frames = samples.len() / self.channels;
        if samples.len() % self.channels != 0 || frames > remaining as usize {
            return Err(Error::new(InvalidInput, "invalid WAV frame count"));
        }
        self.remaining = None;
        let width = self.encoding.bytes_per_sample();
        let mut bytes = [0; BLOCK];
        for chunk in samples.chunks(BLOCK / width) {
            let raw = &mut bytes[..chunk.len() * width];
            self.encoding.encode(chunk, raw).map_err(Error::other)?;
            self.output.write_all(raw)?;
        }
        self.remaining = Some(remaining - frames as u32);
        Ok(())
    }

    /// Check the frame count, pad odd-size data, flush, and return the output.
    pub fn finish(mut self) -> io::Result<W> {
        if self.remaining != Some(0) {
            return Err(Error::new(InvalidInput, "incomplete WAV data"));
        }
        if self.padded {
            self.output.write_all(&[0])?;
        }
        self.output.flush()?;
        Ok(self.output)
    }
}
