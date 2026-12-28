use crate::frame::check_length;
use crate::{Frame, PixelFormat, VideoError, VideoSpec};

/// Region of the input, in pixels, measured from the top left.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A single pass over the target image. The default converts formats and
/// scales as needed, using the entire input and preserving color.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Transform {
    pub crop: Option<Rect>,
    pub flip_x: bool,
    pub flip_y: bool,
    pub grayscale: bool,
}

/// Location sampled within each output pixel or chroma group.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sampling {
    /// Sample pixel centers and average adjacent pixels for subsampled chroma.
    #[default]
    Center,
    /// Sample the top-left edge of each pixel and chroma group independently.
    TopLeft,
}

/// Input level range for BT.601 YUV to RGB conversion.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum YuvRange {
    #[default]
    Limited,
    Full,
}

/// How the integer RGB-to-gray matrix quantizes luma.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LumaRounding {
    #[default]
    Nearest,
    Floor,
}

/// Pixel processing conventions. Defaults match [`Transform::apply`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransformOptions {
    pub sampling: Sampling,
    pub input_range: YuvRange,
    pub luma_rounding: LumaRounding,
    /// Also keep the unused byte when scaling or desaturating RGBx/BGRx
    /// within the same format. This never turns padding into visible alpha.
    pub preserve_x: bool,
}

impl Transform {
    /// Crop, mirror and scale to the target dimensions with nearest-neighbor
    /// sampling. Each output chroma sample averages its 2×1 or 2×2 pixel group.
    /// Alpha is preserved between alpha formats and otherwise treated as opaque.
    /// Geometry-only RGBx/BGRx operations without scaling preserve the X byte.
    ///
    /// Both specifications must have the same frame rate. The output slice
    /// must have exactly `target.frame_bytes()` bytes. Errors leave it unchanged.
    pub fn apply(
        &self,
        input: Frame<'_>,
        target: VideoSpec,
        output: &mut [u8],
    ) -> Result<(), VideoError> {
        self.apply_with(input, target, output, TransformOptions::default())
    }

    /// Apply this transform with explicit sampling, color and rounding rules.
    pub fn apply_with(
        &self,
        input: Frame<'_>,
        target: VideoSpec,
        output: &mut [u8],
        options: TransformOptions,
    ) -> Result<(), VideoError> {
        let source = input.spec();
        if source.fps() != target.fps() {
            return Err(VideoError::SpecMismatch);
        }
        if source == target && *self == Self::default() {
            return input.copy_to(output);
        }
        if source == target
            && self.grayscale
            && !self.flip_x
            && !self.flip_y
            && self.crop.is_none()
            && matches!(source.format(), PixelFormat::Nv12 | PixelFormat::I420)
        {
            // The Y plane already contains exactly the required luma.
            input.copy_to(output)?;
            output[source.width() as usize * source.height() as usize..].fill(128);
            return Ok(());
        }
        check_length(output, target.frame_bytes())?;
        let crop = self.crop.unwrap_or(Rect {
            x: 0,
            y: 0,
            width: source.width(),
            height: source.height(),
        });
        if crop.width == 0
            || crop.height == 0
            || crop.width > source.width().saturating_sub(crop.x)
            || crop.height > source.height().saturating_sub(crop.y)
        {
            return Err(VideoError::InvalidCrop);
        }

        // A crop or flip that preserves the layout can move whole rows or
        // pixels directly. Avoid resampling already-subsampled chroma.
        let aligned = match source.format() {
            PixelFormat::Nv12 | PixelFormat::I420 => (crop.x | crop.y) % 2 == 0,
            PixelFormat::Yuyv => false,
            _ => true,
        };
        if !self.grayscale
            && aligned
            && source.format() == target.format()
            && crop.width == target.width()
            && crop.height == target.height()
        {
            self.copy_region(input, target, crop, output);
            return Ok(());
        }

        let (width, height) = (target.width() as usize, target.height() as usize);
        let keep_x = options.preserve_x && source.format() == target.format();
        let sample = |x, y| {
            let sx = crop.x as usize
                + map_axis(x, width, crop.width as usize, self.flip_x, options.sampling);
            let sy = crop.y as usize
                + map_axis(
                    y,
                    height,
                    crop.height as usize,
                    self.flip_y,
                    options.sampling,
                );
            let pixel = read_pixel(&input, sx, sy, keep_x);
            if self.grayscale {
                pixel.gray(options.luma_rounding)
            } else {
                pixel
            }
        };
        match target.format() {
            PixelFormat::Yuyv | PixelFormat::I420 | PixelFormat::Nv12 => {
                write_yuv(target, output, options.sampling, sample);
            }
            format => {
                let bgr = matches!(format, PixelFormat::Bgrx | PixelFormat::Bgra);
                let alpha = keep_x || matches!(format, PixelFormat::Rgba | PixelFormat::Bgra);
                for (y, row) in output.chunks_exact_mut(width * 4).enumerate() {
                    for (x, dest) in row.chunks_exact_mut(4).enumerate() {
                        let [r, g, b, a] = sample(x, y).rgba(options.input_range);
                        let a = if alpha { a } else { 255 };
                        dest.copy_from_slice(&if bgr { [b, g, r, a] } else { [r, g, b, a] });
                    }
                }
            }
        }
        Ok(())
    }

    fn copy_region(&self, input: Frame<'_>, target: VideoSpec, crop: Rect, output: &mut [u8]) {
        let mut offset = 0;
        for (plane, (bytes, rows)) in target.planes().into_iter().enumerate() {
            if rows == 0 {
                break;
            }
            let unit = match target.format() {
                PixelFormat::Nv12 if plane == 1 => 2,
                PixelFormat::I420 | PixelFormat::Nv12 => 1,
                _ => 4,
            };
            let divisor = if plane == 0 { 1 } else { 2 };
            let start = crop.x as usize / divisor * unit;
            let top = crop.y as usize / divisor;
            for row in 0..rows {
                let y = if self.flip_y { rows - row - 1 } else { row };
                let src = &input.row(plane, top + y)[start..start + bytes];
                let dst = &mut output[offset..offset + bytes];
                offset += bytes;
                if self.flip_x {
                    for (to, from) in dst.chunks_exact_mut(unit).zip(src.rchunks_exact(unit)) {
                        to.copy_from_slice(from);
                    }
                } else {
                    dst.copy_from_slice(src);
                }
            }
        }
    }
}

// All dimensions are at most 7680.
fn map_axis(index: usize, target: usize, source: usize, flip: bool, sampling: Sampling) -> usize {
    let offset = usize::from(sampling == Sampling::Center);
    let position = (2 * index + offset) * source / (2 * target);
    if flip {
        source - 1 - position
    } else {
        position
    }
}

fn read_pixel(frame: &Frame<'_>, x: usize, y: usize, keep_x: bool) -> Pixel {
    let row = frame.row(0, y);
    match frame.spec().format() {
        PixelFormat::Nv12 => {
            let uv = frame.row(1, y / 2);
            let offset = x / 2 * 2;
            Pixel::Yuv([row[x], uv[offset], uv[offset + 1]])
        }
        PixelFormat::I420 => Pixel::Yuv([
            row[x],
            frame.row(1, y / 2)[x / 2],
            frame.row(2, y / 2)[x / 2],
        ]),
        PixelFormat::Yuyv => {
            let offset = x / 2 * 4;
            Pixel::Yuv([row[x * 2], row[offset + 1], row[offset + 3]])
        }
        format => {
            let offset = x * 4;
            let mut rgba = [
                row[offset],
                row[offset + 1],
                row[offset + 2],
                row[offset + 3],
            ];
            if matches!(format, PixelFormat::Bgrx | PixelFormat::Bgra) {
                rgba.swap(0, 2);
            }
            if !keep_x && matches!(format, PixelFormat::Rgbx | PixelFormat::Bgrx) {
                rgba[3] = 255;
            }
            Pixel::Rgba(rgba)
        }
    }
}

fn write_yuv(
    target: VideoSpec,
    output: &mut [u8],
    sampling: Sampling,
    sample: impl Fn(usize, usize) -> Pixel,
) {
    let (width, height) = (target.width() as usize, target.height() as usize);
    let packed = target.format() == PixelFormat::Yuyv;
    let rows = if packed { 1 } else { 2 };
    let count = if sampling == Sampling::Center {
        rows * 2
    } else {
        1
    };
    let luma_size = width * height;
    for y in (0..height).step_by(rows) {
        for x in (0..width).step_by(2) {
            let (mut sum_u, mut sum_v) = (0usize, 0usize);
            for dy in 0..rows {
                for dx in 0..2 {
                    let [luma, u, v] = sample(x + dx, y + dy).yuv();
                    let index = (y + dy) * width + x + dx;
                    output[if packed { 2 * index } else { index }] = luma;
                    if count > 1 || (dx == 0 && dy == 0) {
                        sum_u += u as usize;
                        sum_v += v as usize;
                    }
                }
            }
            let u = ((sum_u + count / 2) / count) as u8;
            let v = ((sum_v + count / 2) / count) as u8;
            let chroma = (y / 2 * width + x) / 2;
            let (ui, vi) = match target.format() {
                PixelFormat::I420 => (luma_size + chroma, luma_size + luma_size / 4 + chroma),
                PixelFormat::Nv12 => (luma_size + 2 * chroma, luma_size + 2 * chroma + 1),
                _ => (2 * (y * width + x) + 1, 2 * (y * width + x) + 3),
            };
            output[ui] = u;
            output[vi] = v;
        }
    }
}

// Keep YUV samples in their original space when changing only the layout.
// BT.601 matrix coefficients below are rounded to 8 fractional bits.
enum Pixel {
    Rgba([u8; 4]),
    Yuv([u8; 3]),
}

impl Pixel {
    fn gray(self, rounding: LumaRounding) -> Self {
        match self {
            Self::Yuv([y, _, _]) => Self::Yuv([y, 128, 128]),
            Self::Rgba([r, g, b, a]) => {
                let bias = if rounding == LumaRounding::Nearest {
                    128
                } else {
                    0
                };
                let y = (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b) + bias) >> 8;
                Self::Rgba([y as u8, y as u8, y as u8, a])
            }
        }
    }

    fn rgba(self, range: YuvRange) -> [u8; 4] {
        match self {
            Self::Rgba(rgba) => rgba,
            Self::Yuv([y, u, v]) => {
                let u = i32::from(u) - 128;
                let v = i32::from(v) - 128;
                let (base, red, green, blue) = match range {
                    YuvRange::Limited => (
                        298 * (i32::from(y) - 16) + 128,
                        409 * v,
                        -100 * u - 208 * v,
                        516 * u,
                    ),
                    // Full-range fixed-point BT.601. Subtract the truncated
                    // green correction by rounding its negation upward.
                    YuvRange::Full => {
                        (i32::from(y) * 256, 359 * v, 255 - 88 * u - 183 * v, 454 * u)
                    }
                };
                let channel = |c: i32| ((base + c) >> 8).clamp(0, 255) as u8;
                [channel(red), channel(green), channel(blue), 255]
            }
        }
    }

    fn yuv(self) -> [u8; 3] {
        match self {
            Self::Yuv(yuv) => yuv,
            Self::Rgba(rgba) => {
                let [r, g, b, _] = rgba.map(i32::from);
                [
                    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8,
                    (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8,
                    (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8,
                ]
            }
        }
    }
}
