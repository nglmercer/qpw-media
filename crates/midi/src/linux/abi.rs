//! Linux Sequencer UAPI from <sound/asequencer.h>. Opaque words hold
//! metadata we pass through unchanged. All fields accept every bit pattern.

use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd};

#[cfg(target_env = "musl")]
type Request = i32;
#[cfg(not(target_env = "musl"))]
type Request = std::ffi::c_ulong;

unsafe extern "C" {
    fn ioctl(fd: i32, request: Request, ...) -> i32;
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd)]
pub(super) struct Address {
    pub client: u8,
    pub port: u8,
}

#[repr(transparent)]
pub(super) struct Name(pub [u8; 64]);

impl Default for Name {
    fn default() -> Self {
        Self([0; 64])
    }
}

impl Name {
    pub fn text(&self) -> String {
        let end = self.0.iter().position(|&b| b == 0).unwrap_or(self.0.len());
        String::from_utf8_lossy(&self.0[..end]).into_owned()
    }
}

#[repr(C)]
#[derive(Default)]
pub(super) struct ClientInfo {
    pub id: i32,
    kind: i32,
    pub name: Name,
    fields: [u32; 29],
}

#[repr(C)]
#[derive(Default)]
pub(super) struct PortInfo {
    pub address: Address,
    pub name: Name,
    padding: [u8; 2],
    pub caps: u32,
    metadata: [u32; 6],
    kernel: usize,
    policy: [u32; 16],
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Query {
    pub root: Address,
    padding: [u8; 2],
    kind: i32, // 0 queries destinations subscribed to the source.
    pub index: i32,
    pub count: i32,
    pub destination: Address,
    queue_and_pad: [u8; 2],
    flags: u32,
    reserved: [u32; 16],
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Subscription {
    pub source: Address,
    pub destination: Address,
    options: [u32; 19],
}

impl ClientInfo {
    pub fn at(id: i32) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }
}
impl PortInfo {
    pub fn at(address: Address) -> Self {
        Self {
            address,
            ..Self::default()
        }
    }
}
impl Query {
    pub fn at(root: Address, index: i32) -> Self {
        Self {
            root,
            index,
            ..Self::default()
        }
    }
}
impl Subscription {
    pub fn between(source: Address, destination: Address) -> Self {
        Self {
            source,
            destination,
            ..Self::default()
        }
    }
}

const _: () = {
    assert!(size_of::<ClientInfo>() == 188);
    assert!(size_of::<PortInfo>() == 160 + size_of::<usize>());
    assert!(size_of::<Query>() == 88);
    assert!(size_of::<Subscription>() == 80);
};

/// Pair each ioctl with its exact argument type.
pub(super) enum Command<'a> {
    ClientId(&'a mut i32),
    GetClient(&'a mut ClientInfo),
    SetClient(&'a mut ClientInfo),
    GetPort(&'a mut PortInfo),
    NextClient(&'a mut ClientInfo),
    NextPort(&'a mut PortInfo),
    Subscriber(&'a mut Query),
    Subscribe(&'a mut Subscription),
    Unsubscribe(&'a mut Subscription),
}

impl Command<'_> {
    fn arguments(self) -> (Request, *mut c_void) {
        const READ: u32 = 2 << 30;
        const WRITE: u32 = 1 << 30;
        const BOTH: u32 = READ | WRITE;

        fn args<T>(mode: u32, number: u8, data: &mut T) -> (Request, *mut c_void) {
            let code = mode | (size_of::<T>() as u32) << 16 | 0x5300 | u32::from(number);
            (code as Request, std::ptr::from_mut(data).cast())
        }

        match self {
            Self::ClientId(id) => args(READ, 0x01, id),
            Self::GetClient(c) => args(BOTH, 0x10, c),
            Self::SetClient(c) => args(WRITE, 0x11, c),
            Self::GetPort(p) => args(BOTH, 0x22, p),
            Self::Subscribe(s) => args(WRITE, 0x30, s),
            Self::Unsubscribe(s) => args(WRITE, 0x31, s),
            Self::Subscriber(q) => args(BOTH, 0x4f, q),
            Self::NextClient(c) => args(BOTH, 0x51, c),
            Self::NextPort(p) => args(BOTH, 0x52, p),
        }
    }
}

pub(super) trait Control {
    fn run(&mut self, command: Command<'_>) -> io::Result<()>;
}

impl Control for File {
    fn run(&mut self, command: Command<'_>) -> io::Result<()> {
        let (code, data) = command.arguments();
        // SAFETY: Command ties the ioctl number to an initialized, writable
        // UAPI payload. Its exclusive borrow covers this synchronous call.
        let status = unsafe { ioctl(self.as_raw_fd(), code, data) };
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn matches_64_bit_sequencer_uapi() {
        assert_eq!(offset_of!(ClientInfo, name), 8);
        assert_eq!(offset_of!(PortInfo, name), 2);
        assert_eq!(offset_of!(PortInfo, caps), 68);
        assert_eq!(offset_of!(PortInfo, kernel), 96);
        assert_eq!(offset_of!(Query, index), 8);
        assert_eq!(offset_of!(Query, destination), 16);
        assert_eq!(offset_of!(Subscription, destination), 2);
        let mut info = ClientInfo::default();
        let mut port = PortInfo::default();
        let mut sub = Subscription::default();
        assert_eq!(Command::ClientId(&mut 0).arguments().0 as u32, 0x8004_5301);
        assert_eq!(
            Command::GetClient(&mut info).arguments().0 as u32,
            0xc0bc_5310
        );
        assert_eq!(
            Command::SetClient(&mut info).arguments().0 as u32,
            0x40bc_5311
        );
        assert_eq!(
            Command::GetPort(&mut port).arguments().0 as u32,
            0xc0a8_5322
        );
        assert_eq!(
            Command::Subscribe(&mut sub).arguments().0 as u32,
            0x4050_5330
        );
        assert_eq!(
            Command::Unsubscribe(&mut sub).arguments().0 as u32,
            0x4050_5331
        );
        assert_eq!(
            Command::Subscriber(&mut Query::default()).arguments().0 as u32,
            0xc058_534f
        );
        assert_eq!(
            Command::NextClient(&mut info).arguments().0 as u32,
            0xc0bc_5351
        );
        assert_eq!(
            Command::NextPort(&mut port).arguments().0 as u32,
            0xc0a8_5352
        );
    }
}
