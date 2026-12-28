use std::fmt;

/// Maximum size of a frame, including row padding (128 MiB).
pub const MAX_FRAME_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoError {
    InvalidDimensions,
    InvalidFrameRate,
    InvalidStride,
    FrameTooLarge,
    InvalidCrop,
    LengthMismatch { expected: usize, actual: usize },
    InvalidCapacity,
    SpecMismatch,
    AllocationFailed,
}

impl fmt::Display for VideoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => f.write_str("invalid dimensions for this pixel format"),
            Self::InvalidFrameRate => {
                f.write_str("frame rate must be positive and at most 240 fps")
            }
            Self::InvalidStride => f.write_str("row stride does not match the plane layout"),
            Self::FrameTooLarge => f.write_str("frame exceeds 128 MiB"),
            Self::InvalidCrop => f.write_str("crop must be nonempty and inside the source frame"),
            Self::LengthMismatch { expected, actual } => {
                write!(f, "expected {expected} frame bytes, got {actual}")
            }
            Self::InvalidCapacity => f.write_str("invalid frame queue capacity"),
            Self::SpecMismatch => f.write_str("incompatible video specifications"),
            Self::AllocationFailed => f.write_str("could not allocate video buffer"),
        }
    }
}

impl std::error::Error for VideoError {}

/// Byte order in memory. YUV uses BT.601 limited range throughout this crate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PixelFormat {
    /// Red, green, blue, unused.
    Rgbx,
    /// Blue, green, red, unused.
    Bgrx,
    /// Red, green, blue, straight alpha.
    Rgba,
    /// Blue, green, red, straight alpha.
    Bgra,
    /// 4:2:0 with one luma plane followed by interleaved U,V.
    Nv12,
    /// 4:2:0 with separate Y, U and V planes in that order.
    I420,
    /// Packed 4:2:2 in groups of Y0, U, Y1, V.
    Yuyv,
}

/// A positive, reduced fraction of frames per second.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FrameRate {
    numerator: u32,
    denominator: u32,
}

impl FrameRate {
    /// Accepts rates up to 240 fps, including fractional rates such as 30000/1001.
    pub fn new(numerator: u32, denominator: u32) -> Result<Self, VideoError> {
        if numerator == 0 || u64::from(numerator) > 240 * u64::from(denominator) {
            return Err(VideoError::InvalidFrameRate);
        }
        let (mut a, mut b) = (numerator, denominator);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        Ok(Self {
            numerator: numerator / a,
            denominator: denominator / a,
        })
    }

    pub fn numerator(self) -> u32 {
        self.numerator
    }

    pub fn denominator(self) -> u32 {
        self.denominator
    }
}

/// Validated geometry and timing for a raw video stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct VideoSpec {
    width: u32,
    height: u32,
    format: PixelFormat,
    fps: FrameRate,
}

impl VideoSpec {
    /// Width and height are bounded by 7680 × 4320. Chroma subsampling
    /// requires even widths for YUV and even heights for 4:2:0.
    pub fn new(
        width: u32,
        height: u32,
        format: PixelFormat,
        fps: FrameRate,
    ) -> Result<Self, VideoError> {
        if !(1..=7680).contains(&width) || !(1..=4320).contains(&height) {
            return Err(VideoError::InvalidDimensions);
        }
        let aligned = match format {
            PixelFormat::Nv12 | PixelFormat::I420 => width % 2 == 0 && height % 2 == 0,
            PixelFormat::Yuyv => width % 2 == 0,
            _ => true,
        };
        if !aligned {
            return Err(VideoError::InvalidDimensions);
        }
        Ok(Self {
            width,
            height,
            format,
            fps,
        })
    }

    pub fn width(self) -> u32 {
        self.width
    }

    pub fn height(self) -> u32 {
        self.height
    }

    pub fn format(self) -> PixelFormat {
        self.format
    }

    pub fn fps(self) -> FrameRate {
        self.fps
    }

    // (active bytes per row, row count) for each plane. The maximum tight
    // layout is 7680 * 4320 * 4 bytes, which also fits on 32-bit hosts.
    pub(crate) fn planes(self) -> [(usize, usize); 3] {
        let (w, h) = (self.width as usize, self.height as usize);
        match self.format {
            PixelFormat::Nv12 => [(w, h), (w, h / 2), (0, 0)],
            PixelFormat::I420 => [(w, h), (w / 2, h / 2), (w / 2, h / 2)],
            PixelFormat::Yuyv => [(2 * w, h), (0, 0), (0, 0)],
            _ => [(4 * w, h), (0, 0), (0, 0)],
        }
    }

    /// Minimum row strides per plane, in bytes. Unused planes have zero stride.
    pub fn strides(self) -> [usize; 3] {
        self.planes().map(|(bytes, _)| bytes)
    }

    /// Byte count for a tightly packed frame.
    pub fn frame_bytes(self) -> usize {
        self.planes().iter().map(|(bytes, rows)| bytes * rows).sum()
    }
}

/// Borrowed view over consecutive planes with optional row padding.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    spec: VideoSpec,
    bytes: &'a [u8],
    strides: [usize; 3],
    offsets: [usize; 3],
}

impl fmt::Debug for Frame<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("spec", &self.spec)
            .field("strides", &self.strides)
            .finish_non_exhaustive()
    }
}

impl<'a> Frame<'a> {
    /// The slice must contain exactly one tightly packed frame.
    pub fn new(spec: VideoSpec, bytes: &'a [u8]) -> Result<Self, VideoError> {
        Self::with_strides(spec, bytes, spec.strides())
    }

    /// Strides include any padding at the end of every row, even the last row
    /// of each plane. Supply zero for unused planes. Planes follow each other
    /// without gaps, and the byte length must match the layout exactly.
    pub fn with_strides(
        spec: VideoSpec,
        bytes: &'a [u8],
        strides: [usize; 3],
    ) -> Result<Self, VideoError> {
        let mut offsets = [0; 3];
        let mut size = 0usize;
        for (i, (active, rows)) in spec.planes().into_iter().enumerate() {
            if strides[i] < active || (rows == 0 && strides[i] != 0) {
                return Err(VideoError::InvalidStride);
            }
            offsets[i] = size;
            size = strides[i]
                .checked_mul(rows)
                .and_then(|plane| size.checked_add(plane))
                .filter(|&total| total <= MAX_FRAME_BYTES)
                .ok_or(VideoError::FrameTooLarge)?;
        }
        check_length(bytes, size)?;
        Ok(Self {
            spec,
            bytes,
            strides,
            offsets,
        })
    }

    pub fn spec(&self) -> VideoSpec {
        self.spec
    }

    /// Original bytes with all row padding.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn strides(&self) -> [usize; 3] {
        self.strides
    }

    pub(crate) fn row(&self, plane: usize, y: usize) -> &'a [u8] {
        let start = self.offsets[plane] + y * self.strides[plane];
        &self.bytes[start..start + self.strides[plane]]
    }

    /// Copy active rows into an exactly sized buffer, stripping padding.
    pub fn copy_to(&self, output: &mut [u8]) -> Result<(), VideoError> {
        check_length(output, self.spec.frame_bytes())?;
        if output.len() == self.bytes.len() {
            output.copy_from_slice(self.bytes);
            return Ok(());
        }
        let mut offset = 0;
        for (plane, (active, rows)) in self.spec.planes().into_iter().enumerate() {
            for y in 0..rows {
                output[offset..offset + active].copy_from_slice(&self.row(plane, y)[..active]);
                offset += active;
            }
        }
        Ok(())
    }
}

pub(crate) fn check_length(bytes: &[u8], expected: usize) -> Result<(), VideoError> {
    if bytes.len() != expected {
        return Err(VideoError::LengthMismatch {
            expected,
            actual: bytes.len(),
        });
    }
    Ok(())
}
