//! Exercise the production V4L2 state machine with anonymous memory mappings.
#[path = "../../crates/native/src/camera/linux.rs"]
mod camera;

use camera::Camera;
use qpw_video::{FrameRate, PixelFormat, VideoSpec};
use std::{ffi::OsStr, io::ErrorKind};

unsafe extern "C" {
    fn verify_camera();
}

fn main() {
    let requested =
        VideoSpec::new(640, 480, PixelFormat::Yuyv, FrameRate::new(30, 1).unwrap()).unwrap();
    let open = || Camera::open(Some(OsStr::new("/dev/null")), requested);
    let mut camera = open().unwrap();
    let actual = VideoSpec::new(
        4,
        2,
        PixelFormat::Yuyv,
        FrameRate::new(30_000, 1001).unwrap(),
    )
    .unwrap();
    assert_eq!(camera.spec(), actual);
    let mut output = [0; 16];
    assert_eq!(
        camera.read(&mut output[..15]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    camera.read(&mut output).unwrap();
    assert_eq!(
        output,
        [2, 3, 4, 5, 6, 7, 8, 9, 14, 15, 16, 17, 18, 19, 20, 21]
    );

    // A driver error flag and a short frame must both return their buffers
    // to the queue without modifying the previous output.
    let before = output;
    for _ in 0..2 {
        assert_eq!(
            camera.read(&mut output).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(output, before);
    }
    camera.read(&mut output).unwrap();
    assert_eq!(
        output,
        [5, 6, 7, 8, 9, 10, 11, 12, 17, 18, 19, 20, 21, 22, 23, 24]
    );
    assert_eq!(
        camera.read(&mut output).unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    drop(camera);
    // SAFETY: The stream is closed. The C test checks resource counts and
    // arranges for the third mmap on the next open to fail with ENOMEM.
    unsafe { verify_camera() };
    assert!(matches!(open(), Err(e) if e.kind() == ErrorKind::OutOfMemory));
    // SAFETY: The failed open has finished cleaning up.
    unsafe { verify_camera() };
    println!("V4L2 simulation passed (negotiation, padding, requeue, timeout and mmap rollback)");
}
