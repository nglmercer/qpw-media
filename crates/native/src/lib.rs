//! Native, synchronous stream APIs for Linux and Windows.
//!
//! Open streams on dedicated worker threads. Audio is paced by the device.
//! Video presentation belongs on the thread that created the window.

#[cfg(not(all(
    target_pointer_width = "64",
    any(target_os = "linux", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
compile_error!("qpw-native supports x86_64 and aarch64 Linux and Windows");

pub mod audio;
pub mod camera;
pub mod clock;
pub mod display;
