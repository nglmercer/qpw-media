use crate::{Frame, FrameBuffer, PixelFormat, VideoError};

impl FrameBuffer {
    /// Composite a straight-alpha RGBA layer over this RGBA canvas in place.
    /// The layer's top-left corner is at `(x, y)` in canvas pixels. Offscreen
    /// pixels and input row padding are ignored. Opacity ranges from 0 (leave
    /// the canvas unchanged) to 255 (apply the layer's own alpha).
    ///
    /// Blends encoded channel values without color space conversion or any
    /// temporary allocation. Call repeatedly in back-to-front order.
    pub fn composite(
        &mut self,
        layer: Frame<'_>,
        x: i32,
        y: i32,
        opacity: u8,
    ) -> Result<(), VideoError> {
        let canvas = self.spec();
        let source = layer.spec();
        if canvas.format() != PixelFormat::Rgba || source.format() != PixelFormat::Rgba {
            return Err(VideoError::SpecMismatch);
        }
        let (x, y) = (i64::from(x), i64::from(y));
        let left = x.max(0);
        let top = y.max(0);
        let right = (x + i64::from(source.width())).min(i64::from(canvas.width()));
        let bottom = (y + i64::from(source.height())).min(i64::from(canvas.height()));
        if opacity == 0 || right <= left || bottom <= top {
            return Ok(());
        }
        let len = (right - left) as usize * 4;
        let src = (left - x) as usize * 4;
        let stride = canvas.strides()[0];
        for row in top..bottom {
            let dst = row as usize * stride + left as usize * 4;
            let input = &layer.row(0, (row - y) as usize)[src..src + len];
            let output = &mut self.bytes_mut()[dst..dst + len];
            for (over, under) in input.chunks_exact(4).zip(output.chunks_exact_mut(4)) {
                source_over(over, under, opacity);
            }
        }
        Ok(())
    }
}

fn source_over(over: &[u8], under: &mut [u8], opacity: u8) {
    // Keep the full product until the final rounding. Total weight is at
    // most 255^3, so even the weighted color numerator fits in u32.
    const SCALE: u32 = 255 * 255;
    let coverage = u32::from(over[3]) * u32::from(opacity);
    if coverage == 0 {
        return;
    }
    if coverage == SCALE {
        under.copy_from_slice(over);
        return;
    }
    let front = coverage * 255;
    let back = u32::from(under[3]) * (SCALE - coverage);
    let total = front + back;
    for i in 0..3 {
        let color = u32::from(over[i]) * front + u32::from(under[i]) * back;
        under[i] = ((color + total / 2) / total) as u8;
    }
    under[3] = ((total + SCALE / 2) / SCALE) as u8;
}
