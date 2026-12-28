//! Sequential YUV4MPEG2 streams for files and pipes.
//!
//! Supports progressive (`Ip`) 8-bit I420 with a known frame rate, square or
//! unspecified pixels, centered chroma (`C420jpeg`, `C420` or omitted), and
//! limited range. Headers are bounded to 1024 bytes including the newline.
//! Use buffered I/O on a worker thread. No seeking or codec is required.

use crate::{Frame, FrameRate, PixelFormat, VideoSpec};
use std::io::{self, BufRead, ErrorKind, Read, Write};

const HEADER_LIMIT: usize = 1024;

/// Writer for a single stream with fixed dimensions and frame rate.
pub struct Writer<W> {
    output: W,
    spec: VideoSpec,
}

impl<W: Write> Writer<W> {
    /// Emit a stream header immediately. Only I420 is accepted.
    pub fn new(mut output: W, spec: VideoSpec) -> io::Result<Self> {
        if spec.format() != PixelFormat::I420 {
            return Err(io::Error::new(ErrorKind::InvalidInput, "expected I420"));
        }
        writeln!(
            output,
            "YUV4MPEG2 W{} H{} F{}:{} Ip A1:1 C420jpeg XCOLORRANGE=LIMITED",
            spec.width(),
            spec.height(),
            spec.fps().numerator(),
            spec.fps().denominator()
        )?;
        Ok(Self { output, spec })
    }

    /// Write one frame, omitting row padding. A mismatched frame is rejected
    /// before any bytes are written.
    pub fn write_frame(&mut self, frame: Frame<'_>) -> io::Result<()> {
        if frame.spec() != self.spec {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "frame format changed",
            ));
        }
        self.output.write_all(b"FRAME\n")?;
        if frame.bytes().len() == self.spec.frame_bytes() {
            return self.output.write_all(frame.bytes());
        }
        for (plane, (active, rows)) in self.spec.planes().into_iter().enumerate() {
            for y in 0..rows {
                self.output.write_all(&frame.row(plane, y)[..active])?;
            }
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }

    /// Return the underlying writer without flushing it.
    pub fn into_inner(self) -> W {
        self.output
    }
}

/// Reader with a reusable header buffer and caller-owned pixel storage.
pub struct Reader<R> {
    input: R,
    spec: VideoSpec,
    header: String,
}

impl<R: BufRead> Reader<R> {
    /// Parse the stream header, leaving the first frame unread.
    pub fn new(mut input: R) -> io::Result<Self> {
        let mut header = String::with_capacity(HEADER_LIMIT);
        let line = read_header(&mut input, &mut header)?.ok_or(ErrorKind::UnexpectedEof)?;
        let spec = parse_spec(line)?;
        Ok(Self {
            input,
            spec,
            header,
        })
    }

    pub fn spec(&self) -> VideoSpec {
        self.spec
    }

    /// Read one tightly packed frame. Returns false only at clean EOF.
    /// A wrong buffer length consumes no input. A truncated frame may have
    /// overwritten part of the buffer before returning an I/O error.
    pub fn read_frame(&mut self, output: &mut [u8]) -> io::Result<bool> {
        if output.len() != self.spec.frame_bytes() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "wrong frame length",
            ));
        }
        let Some(line) = read_header(&mut self.input, &mut self.header)? else {
            return Ok(false);
        };
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("FRAME") || !fields.all(metadata) {
            return Err(invalid("unsupported frame header"));
        }
        self.input.read_exact(output)?;
        Ok(true)
    }

    pub fn into_inner(self) -> R {
        self.input
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn read_header<'a>(
    input: &mut impl BufRead,
    header: &'a mut String,
) -> io::Result<Option<&'a str>> {
    header.clear();
    let bytes = input.take(HEADER_LIMIT as u64).read_line(header)?;
    if bytes == 0 {
        return Ok(None);
    }
    let Some(line) = header.strip_suffix('\n') else {
        if bytes == HEADER_LIMIT {
            return Err(invalid("header exceeds 1024 bytes"));
        }
        return Err(ErrorKind::UnexpectedEof.into());
    };
    if !line.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
        return Err(invalid("invalid header character"));
    }
    Ok(Some(line))
}

// Ignore private metadata except declarations that affect sample interpretation.
fn metadata(field: &str) -> bool {
    if field.starts_with("XCOLORRANGE=") {
        field == "XCOLORRANGE=LIMITED"
    } else if field.starts_with("XYSCSS=") {
        matches!(field, "XYSCSS=420JPEG" | "XYSCSS=420")
    } else {
        field.starts_with('X') && field.len() > 1
    }
}

fn parse_spec(line: &str) -> io::Result<VideoSpec> {
    let mut fields = line.split_ascii_whitespace();
    if fields.next() != Some("YUV4MPEG2") {
        return Err(invalid("missing YUV4MPEG2 signature"));
    }
    let (mut width, mut height, mut rate) = (None, None, None);
    let (mut progressive, mut chroma, mut aspect) = (false, false, false);
    for field in fields {
        // All fields are nonempty ASCII after read_header.
        match field.split_at(1) {
            ("W", w) if width.is_none() => width = Some(number(w)?),
            ("H", h) if height.is_none() => height = Some(number(h)?),
            ("F", fps) if rate.is_none() => {
                let (n, d) = fps
                    .split_once(':')
                    .ok_or_else(|| invalid("missing fps ratio"))?;
                rate = Some(
                    FrameRate::new(number(n)?, number(d)?).map_err(|_| invalid("invalid fps"))?,
                );
            }
            ("I", "p") if !progressive => progressive = true,
            ("C", "420jpeg" | "420") if !chroma => chroma = true,
            ("A", "1:1" | "0:0") if !aspect => aspect = true,
            ("X", _) if metadata(field) => (),
            _ => return Err(invalid("unsupported or duplicate stream field")),
        }
    }
    match (width, height, rate, progressive) {
        (Some(w), Some(h), Some(fps), true) => VideoSpec::new(w, h, PixelFormat::I420, fps)
            .map_err(|_| invalid("invalid I420 dimensions")),
        _ => Err(invalid("expected width, height, rate and progressive scan")),
    }
}

fn number(text: &str) -> io::Result<u32> {
    text.parse().map_err(|_| invalid("invalid header number"))
}
