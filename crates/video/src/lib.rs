//! Portable raw video frames and CPU transforms.
//!
//! Frame data stays with the caller. A borrowed [`Frame`] validates the layout
//! of a capture buffer, including any row padding. [`Transform::apply`] writes
//! a tightly packed frame into caller-provided memory without allocating.
//!
//! ```
//! use qpw_video::{Frame, FrameRate, PixelFormat, Transform, VideoSpec};
//!
//! let fps = FrameRate::new(30_000, 1_001)?;
//! let source = VideoSpec::new(2, 1, PixelFormat::Bgrx, fps)?;
//! let preview = VideoSpec::new(2, 1, PixelFormat::Rgba, fps)?;
//! let frame = Frame::new(source, &[0, 0, 255, 0, 255, 0, 0, 0])?;
//! let mut output = vec![0; preview.frame_bytes()];
//! let mirror = Transform { flip_x: true, ..Transform::default() };
//! mirror.apply(frame, preview, &mut output)?;
//! assert_eq!(output, [0, 0, 255, 255, 255, 0, 0, 255]);
//! # Ok::<(), qpw_video::VideoError>(())
//! ```

#![forbid(unsafe_code)]

mod channel;
mod composite;
mod frame;
mod queue;
mod transform;
pub mod y4m;

pub use channel::{normalize_queue_depth, FrameChannel, Latest, MAX_QUEUE_DEPTH};
pub use frame::{
    Frame, FrameBuffer, FrameRate, PixelFormat, VideoError, VideoSpec, MAX_FRAME_BYTES,
    MAX_VIDEO_FPS, MAX_VIDEO_HEIGHT, MAX_VIDEO_WIDTH,
};
pub use queue::{FrameQueue, TimedFrame};
pub use transform::{LumaRounding, Rect, Sampling, Transform, TransformOptions, YuvRange};
