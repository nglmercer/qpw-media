//! Read-only device inventory for the control thread.
//!
//! The operating system may advertise inaccessible devices, virtual interfaces
//! or multiple nodes for the same camera. A listed path does not guarantee
//! permission to open a stream or support for a particular format.

use std::{ffi::OsString, io};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

/// Native interfaces to query. Video nodes may also carry metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AudioInput,
    AudioOutput,
    Video,
}

/// One OS device interface in the current snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// A device node on Linux or a symbolic interface path on Windows.
    /// Paths can change across reconnections.
    pub path: OsString,
    /// Display label. Names need not be unique.
    pub name: String,
}

/// Query a single class, in path order. Does not activate any device.
///
/// Linux uses sysfs. Windows uses the Configuration Manager API. Missing
/// device classes yield an empty list. Access and enumeration errors propagate.
pub fn list(kind: Kind) -> io::Result<Vec<Device>> {
    #[cfg(target_os = "linux")]
    let inventory = linux::list;
    #[cfg(windows)]
    let inventory = windows::list;
    #[cfg(not(any(target_os = "linux", windows)))]
    let inventory = |_: Kind| -> io::Result<Vec<Device>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported operating system",
        ))
    };

    let mut devices = inventory(kind)?;
    devices.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(devices)
}
