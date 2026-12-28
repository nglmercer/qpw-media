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
        let source = input.spec();
        if source.fps() != target.fps() {
            return Err(VideoError::SpecMismatch);
        }
        if source == target && *self == Self::default() {
            return input.copy_to(output);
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
        let sample = |x, y| {
            let sx = crop.x as usize + map_axis(x, width, crop.width as usize, self.flip_x);
            let sy = crop.y as usize + map_axis(y, height, crop.height as usize, self.flip_y);
            let pixel = read_pixel(&input, sx, sy);
            if self.grayscale {
                pixel.gray()
            } else {
                pixel
            }
        };
        match target.format() {
            PixelFormat::Yuyv | PixelFormat::I420 | PixelFormat::Nv12 => {
                write_yuv(target, output, sample);
            }
            format => {
                let bgr = matches!(format, PixelFormat::Bgrx | PixelFormat::Bgra);
                let alpha = matches!(format, PixelFormat::Rgba | PixelFormat::Bgra);
                for (y, row) in output.chunks_exact_mut(width * 4).enumerate() {
                    for (x, dest) in row.chunks_exact_mut(4).enumerate() {
                        let [r, g, b, a] = sample(x, y).rgba();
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

// Sample at the center of a target pixel. All dimensions are at most 7680.
fn map_axis(index: usize, target: usize, source: usize, flip: bool) -> usize {
    let position = (2 * index + 1) * source / (2 * target);
    if flip {
        source - 1 - position
    } else {
        position
    }
}

fn read_pixel(frame: &Frame<'_>, x: usize, y: usize) -> Pixel {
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
            if matches!(format, PixelFormat::Rgbx | PixelFormat::Bgrx) {
                rgba[3] = 255;
            }
            Pixel::Rgba(rgba)
        }
    }
}

fn write_yuv(target: VideoSpec, output: &mut [u8], sample: impl Fn(usize, usize) -> Pixel) {
    let (width, height) = (target.width() as usize, target.height() as usize);
    let packed = target.format() == PixelFormat::Yuyv;
    let rows = if packed { 1 } else { 2 };
    let luma_size = width * height;
    for y in (0..height).step_by(rows) {
        for x in (0..width).step_by(2) {
            let (mut sum_u, mut sum_v) = (0usize, 0usize);
            for dy in 0..rows {
                for dx in 0..2 {
                    let [luma, u, v] = sample(x + dx, y + dy).yuv();
                    let index = (y + dy) * width + x + dx;
                    output[if packed { 2 * index } else { index }] = luma;
                    sum_u += u as usize;
                    sum_v += v as usize;
                }
            }
            let u = ((sum_u + rows) / (rows * 2)) as u8;
            let v = ((sum_v + rows) / (rows * 2)) as u8;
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
    fn gray(self) -> Self {
        match self {
            Self::Yuv([y, _, _]) => Self::Yuv([y, 128, 128]),
            Self::Rgba([r, g, b, a]) => {
                let y = (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b) + 128) >> 8;
                Self::Rgba([y as u8, y as u8, y as u8, a])
            }
        }
    }

    fn rgba(self) -> [u8; 4] {
        match self {
            Self::Rgba(rgba) => rgba,
            Self::Yuv([y, u, v]) => {
                let y = 298 * (i32::from(y) - 16);
                let u = i32::from(u) - 128;
                let v = i32::from(v) - 128;
                let channel = |c: i32| ((y + c + 128) >> 8).clamp(0, 255) as u8;
                [
                    channel(409 * v),
                    channel(-100 * u - 208 * v),
                    channel(516 * u),
                    255,
                ]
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
