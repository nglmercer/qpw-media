//! Present raw video frames to a desktop window. The application sets the
//! cadence. For camera preview the capture calls normally provide the pacing.

use qpw_video::{Frame, PixelFormat, Transform, VideoSpec};
use std::io;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::Window;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Window;

/// A local X11/XWayland or Windows desktop window. Call `show` on its owner thread.
pub struct Display {
    window: Window,
    target: VideoSpec,
    pixels: Vec<u8>,
    closed: bool,
}

impl Display {
    /// Create a window at the requested video dimensions.
    pub fn open(spec: VideoSpec) -> io::Result<Self> {
        let target = VideoSpec::new(spec.width(), spec.height(), PixelFormat::Bgrx, spec.fps())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(target.frame_bytes())
            .map_err(io::Error::other)?;
        pixels.resize(target.frame_bytes(), 0);
        let window = Window::open(target.width() as u16, target.height() as u16)?;
        Ok(Self {
            window,
            target,
            pixels,
            closed: false,
        })
    }

    /// Convert and present one frame. Returns false if the user closed the window.
    /// Input size can vary. Its frame rate must match the configured rate.
    pub fn show(&mut self, frame: Frame<'_>) -> io::Result<bool> {
        if !self.closed {
            Transform::default()
                .apply(frame, self.target, &mut self.pixels)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.closed = !self.window.show(&self.pixels)?;
        }
        Ok(!self.closed)
    }
}
