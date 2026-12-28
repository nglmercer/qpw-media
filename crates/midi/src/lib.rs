//! MIDI 1.0 messages and native patch cables for Linux and Windows.
//!
//! [Patchbay] keeps a validated view of the endpoints and subscriptions. Refresh
//! it after device changes. A device owns one or more directional ports. A MIDI
//! input on the computer is a [Source](Direction::Source) in the patchbay.
//!
//! The operating system forwards native routes. No application thread or
//! user-space parser is in the signal path. Use [message] for raw byte streams.
//!
//! ```no_run
//! use qpw_midi::{Native, Patchbay};
//! let mut bay = Patchbay::new(Native::open()?)?;
//! for port in &bay.view().ports {
//!     println!("{} {:?} {}", port.id, port.direction, port.name);
//! }
//! # Ok::<(), std::io::Error>(())
//! ```

use std::io;

pub mod message;
mod patchbay;
pub use patchbay::Patchbay;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Sequencer as Native;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::WinMidi as Native;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Direction {
    Source,
    Sink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub id: u64,
    pub device: u64,
    pub name: String,
    pub direction: Direction,
    /// False for observable endpoints which reject external patching.
    pub connectable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Route {
    pub source: u64,
    pub sink: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub devices: Vec<Device>,
    pub ports: Vec<Port>,
    pub routes: Vec<Route>,
}

/// A native MIDI session or a synthetic implementation for tests. Device
/// and port IDs are opaque and have separate identity spaces. A route is
/// identified by its source and sink IDs, independent of list ordering.
pub trait Backend {
    fn snapshot(&mut self) -> io::Result<Snapshot>;
    fn connect(&mut self, route: Route) -> io::Result<()>;
    fn disconnect(&mut self, route: Route) -> io::Result<()>;
}
