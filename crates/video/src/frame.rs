use std::fmt;

/// Maximum size of a frame, including row padding (128 MiB).
pub const MAX_FRAME_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_VIDEO_WIDTH: u32 = 7680;
pub const MAX_VIDEO_HEIGHT: u32 = 4320;
pub const MAX_VIDEO_FPS: u32 = 240;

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

/// Byte order in memory. YUV defaults to BT.601 limited range.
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

impl PixelFormat {
    /// Check stream geometry and chroma alignment before allocating any storage.
    pub fn validate_dimensions(self, width: u32, height: u32) -> Result<(), VideoError> {
        let aligned = match self {
            Self::Nv12 | Self::I420 => width % 2 == 0 && height % 2 == 0,
            Self::Yuyv => width % 2 == 0,
            _ => true,
        };
        if !aligned
            || !(1..=MAX_VIDEO_WIDTH).contains(&width)
            || !(1..=MAX_VIDEO_HEIGHT).contains(&height)
        {
            return Err(VideoError::InvalidDimensions);
        }
        Ok(())
    }

    /// Tight storage estimate before validation, or `None` on overflow.
    /// For 4:2:0 it assumes half as many chroma bytes as pixels, rounding
    /// down. Use [`VideoSpec::new`] to reject misaligned and oversized frames.
    pub fn storage_bytes(self, width: u32, height: u32) -> Option<usize> {
        let pixels = (width as usize).checked_mul(height as usize)?;
        match self {
            Self::Nv12 | Self::I420 => pixels.checked_add(pixels / 2),
            Self::Yuyv => pixels.checked_mul(2),
            _ => pixels.checked_mul(4),
        }
    }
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
        if numerator == 0
            || u64::from(numerator) > u64::from(MAX_VIDEO_FPS) * u64::from(denominator)
        {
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
        format.validate_dimensions(width, height)?;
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
        self.format
            .storage_bytes(self.width, self.height)
            .expect("validated frame dimensions")
    }

    /// Byte offsets of one tightly packed plane, or `None` for an absent plane.
    pub fn plane_range(self, plane: usize) -> Option<std::ops::Range<usize>> {
        let planes = self.planes();
        let &(width, rows) = planes.get(plane)?;
        if rows == 0 {
            return None;
        }
        let start: usize = planes[..plane].iter().map(|(w, h)| w * h).sum();
        Some(start..start + width * rows)
    }
}

/// Reusable owned storage. Metadata such as device IDs and capture times
/// stays with the application. The buffer can be borrowed as a [`Frame`].
#[derive(Clone, Debug)]
pub struct FrameBuffer {
    spec: VideoSpec,
    bytes: Vec<u8>,
}

impl FrameBuffer {
    /// Take ownership of exactly one frame, retaining the vector's capacity.
    pub fn new(spec: VideoSpec, bytes: Vec<u8>) -> Result<Self, VideoError> {
        check_length(&bytes, spec.frame_bytes())?;
        Ok(Self { spec, bytes })
    }

    /// Adopt a filled prefix from a larger reusable capture buffer.
    pub fn from_prefix(
        spec: VideoSpec,
        mut bytes: Vec<u8>,
        filled: usize,
    ) -> Result<Self, VideoError> {
        bytes.truncate(filled);
        if filled != spec.frame_bytes() || bytes.len() != filled {
            return Err(VideoError::LengthMismatch {
                expected: spec.frame_bytes(),
                actual: bytes.len(),
            });
        }
        Ok(Self { spec, bytes })
    }

    pub fn allocate(spec: VideoSpec) -> Result<Self, VideoError> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(spec.frame_bytes())
            .map_err(|_| VideoError::AllocationFailed)?;
        bytes.resize(spec.frame_bytes(), 0);
        Ok(Self { spec, bytes })
    }

    pub fn spec(&self) -> VideoSpec {
        self.spec
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn frame(&self) -> Frame<'_> {
        Frame::new(self.spec, &self.bytes).expect("buffer length is fixed at construction")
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
