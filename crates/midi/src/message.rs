//! MIDI 1.0 wire messages with caller-supplied timestamps in microseconds.
//! Each stream needs its own [Encoder] and [Decoder]. Neither allocates.
//! Timestamps are local metadata and are never written into the MIDI stream.
//!
//! ```
//! use qpw_midi::message::{Decoder, Encoder, Packet};
//!
//! let on = Packet::new(120, &[0x90, 60, 96])?;
//! let off = Packet::new(900, &[0x80, 60, 0])?;
//! let mut tx = Encoder::default();
//! let mut rx = Decoder::new(&mut []);
//! let mut buffer = [0; 3];
//! for event in [on, off] {
//!     let count = tx.encode(event, &mut buffer)?;
//!     rx.feed(event.timestamp_us, &buffer[..count], |decoded| {
//!         assert_eq!(decoded, Ok(event));
//!     });
//! }
//! rx.finish()?;
//! # Ok::<(), qpw_midi::message::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidLength,
    InvalidStatus(u8),
    InvalidData(u8),
    UnexpectedData(u8),
    /// An unfinished message was interrupted by a status or end of stream.
    Truncated(u8),
    SysExOverflow,
    OutputTooSmall {
        needed: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength => f.write_str("invalid MIDI packet length"),
            Self::InvalidStatus(b) => write!(f, "invalid MIDI status {b:#04x}"),
            Self::InvalidData(b) => write!(f, "expected seven-bit MIDI data, got {b:#04x}"),
            Self::UnexpectedData(b) => write!(f, "no active MIDI status for {b:#04x}"),
            Self::Truncated(b) => write!(f, "incomplete MIDI message with status {b:#04x}"),
            Self::SysExOverflow => f.write_str("MIDI SysEx exceeds decoder capacity"),
            Self::OutputTooSmall { needed } => write!(f, "MIDI output needs {needed} bytes"),
        }
    }
}

impl std::error::Error for Error {}

// Includes the status byte. SysEx is framed separately.
fn short_len(status: u8) -> usize {
    match status {
        0x80..=0xbf | 0xe0..=0xef | 0xf2 => 3,
        0xc0..=0xdf | 0xf1 | 0xf3 => 2,
        0xf6 | 0xf8 | 0xfa..=0xfc | 0xfe | 0xff => 1,
        _ => 0,
    }
}

/// One complete message with explicit status. SysEx includes both F0 and F7.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Packet<'a> {
    /// Time of the first byte actually received for this message.
    pub timestamp_us: u64,
    bytes: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Validate wire framing and seven-bit data. Use [Decoder] first if
    /// messages contain interleaved real-time events or implicit status.
    pub fn new(timestamp_us: u64, bytes: &'a [u8]) -> Result<Self, Error> {
        let (&status, rest) = bytes.split_first().ok_or(Error::InvalidLength)?;
        let payload = if status == 0xf0 {
            rest.strip_suffix(&[0xf7]).ok_or(Error::InvalidLength)?
        } else {
            match short_len(status) {
                0 => return Err(Error::InvalidStatus(status)),
                len if len != bytes.len() => return Err(Error::InvalidLength),
                _ => rest,
            }
        };
        if let Some(&byte) = payload.iter().find(|&&b| b >= 0x80) {
            return Err(Error::InvalidData(byte));
        }
        Ok(Self {
            timestamp_us,
            bytes,
        })
    }

    pub fn bytes(self) -> &'a [u8] {
        self.bytes
    }

    pub fn status(self) -> u8 {
        self.bytes[0]
    }

    /// Zero-based MIDI channel, or None for system messages.
    pub fn channel(self) -> Option<u8> {
        (self.status() < 0xf0).then_some(self.status() & 0xf)
    }
}

/// Writes explicit status by default. Enable running status for serial
/// streams where the receiver sees every preceding byte.
#[derive(Debug, Default)]
pub struct Encoder {
    compress: bool,
    running: Option<u8>,
}

impl Encoder {
    pub fn new(running_status: bool) -> Self {
        Self {
            compress: running_status,
            running: None,
        }
    }

    /// Clear the remembered channel status after reconnecting.
    pub fn reset(&mut self) {
        self.running = None;
    }

    /// Return the number of bytes written. Insufficient space leaves the
    /// output and running status unchanged, so the packet can be retried.
    pub fn encode(&mut self, packet: Packet<'_>, output: &mut [u8]) -> Result<usize, Error> {
        let status = packet.status();
        let skip = self.compress && self.running == Some(status);
        let wire = &packet.bytes()[usize::from(skip)..];
        let needed = wire.len();
        output
            .get_mut(..needed)
            .ok_or(Error::OutputTooSmall { needed })?
            .copy_from_slice(wire);
        if status < 0xf8 {
            self.running = (status < 0xf0).then_some(status);
        }
        Ok(needed)
    }
}

#[derive(Debug)]
enum Pending {
    Idle,
    Short(usize),
    SysEx(usize),
    DiscardSysEx,
}

/// Streaming decoder. Pass storage for one complete SysEx message, or
/// an empty slice to reject SysEx. Overflow reports one error and skips
/// the rest of that message while still delivering real-time bytes.
#[derive(Debug)]
pub struct Decoder<'a> {
    sysex: &'a mut [u8],
    short: [u8; 3],
    pending: Pending,
    running: Option<u8>,
    timestamp_us: u64,
}

impl<'a> Decoder<'a> {
    pub fn new(sysex: &'a mut [u8]) -> Self {
        Self {
            sysex,
            short: [0; 3],
            pending: Pending::Idle,
            running: None,
            timestamp_us: 0,
        }
    }

    /// Discard any partial message and running status.
    pub fn reset(&mut self) {
        self.pending = Pending::Idle;
        self.running = None;
    }

    /// End the stream, reporting an incomplete message before resetting.
    pub fn finish(&mut self) -> Result<(), Error> {
        let result = match self.pending {
            Pending::Short(_) => Err(Error::Truncated(self.short[0])),
            Pending::SysEx(_) => Err(Error::Truncated(0xf0)),
            Pending::Idle | Pending::DiscardSysEx => Ok(()),
        };
        self.reset();
        result
    }

    /// Accept an arbitrary chunk. The callback receives messages as they
    /// complete, with running status expanded. Real-time messages are emitted
    /// immediately, so a subsequent event can have an earlier timestamp.
    /// After an error, decoding continues in the same chunk.
    pub fn feed(
        &mut self,
        timestamp_us: u64,
        bytes: &[u8],
        mut emit: impl FnMut(Result<Packet<'_>, Error>),
    ) {
        for &byte in bytes {
            if byte >= 0xf8 {
                // Includes reserved real-time bytes, which report an error
                // without disturbing an interrupted message.
                emit(Packet::new(timestamp_us, &[byte]));
            } else if byte == 0xf7
                && matches!(self.pending, Pending::SysEx(_) | Pending::DiscardSysEx)
            {
                if let Pending::SysEx(used) = self.pending {
                    self.sysex[used] = byte;
                    emit(Ok(Packet {
                        timestamp_us: self.timestamp_us,
                        bytes: &self.sysex[..=used],
                    }));
                }
                self.reset();
            } else if byte >= 0x80 {
                if let Err(err) = self.finish() {
                    emit(Err(err));
                }
                self.timestamp_us = timestamp_us;
                if byte == 0xf0 {
                    if self.sysex.len() < 2 {
                        self.pending = Pending::DiscardSysEx;
                        emit(Err(Error::SysExOverflow));
                    } else {
                        self.sysex[0] = byte;
                        self.pending = Pending::SysEx(1);
                    }
                } else if short_len(byte) > 1 {
                    self.running = (byte < 0xf0).then_some(byte);
                    self.short[0] = byte;
                    self.pending = Pending::Short(1);
                } else {
                    emit(Packet::new(timestamp_us, &[byte]));
                }
            } else {
                match self.data(timestamp_us, byte) {
                    Ok(None) => {}
                    Ok(Some(packet)) => emit(Ok(packet)),
                    Err(err) => emit(Err(err)),
                }
            }
        }
    }

    fn data(&mut self, timestamp_us: u64, byte: u8) -> Result<Option<Packet<'_>>, Error> {
        let used = match self.pending {
            Pending::Idle => {
                self.short[0] = self.running.ok_or(Error::UnexpectedData(byte))?;
                self.timestamp_us = timestamp_us;
                1
            }
            Pending::Short(used) => used,
            Pending::SysEx(used) => {
                // Always reserve the last byte for the EOX marker.
                if used + 1 == self.sysex.len() {
                    self.pending = Pending::DiscardSysEx;
                    return Err(Error::SysExOverflow);
                }
                self.sysex[used] = byte;
                self.pending = Pending::SysEx(used + 1);
                return Ok(None);
            }
            Pending::DiscardSysEx => return Ok(None),
        };
        self.short[used] = byte;
        if used + 1 == short_len(self.short[0]) {
            self.pending = Pending::Idle;
            Ok(Some(Packet {
                timestamp_us: self.timestamp_us,
                bytes: &self.short[..=used],
            }))
        } else {
            self.pending = Pending::Short(used + 1);
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests;
