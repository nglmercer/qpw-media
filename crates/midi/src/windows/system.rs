//! WinMM ABI boundary. This module owns all open MIDI handles.
//! The MIDI device-routing functions deliver events within Windows, so no
//! callback or application-owned message buffer crosses the ABI.

use super::{Address, Description, Direction, Driver};
use std::{io, mem::size_of};

pub(super) struct WinMm;

#[repr(C)]
#[derive(Default)]
struct Metadata {
    manufacturer: u16,
    product: u16,
    version: u32,
    name: [u16; 32],
}

#[repr(C)]
#[derive(Default)]
struct InputCaps {
    info: Metadata,
    support: u32,
}

#[repr(C)]
#[derive(Default)]
struct OutputCaps {
    info: Metadata,
    technology: u16,
    voices: u16,
    notes: u16,
    channel_mask: u16,
    support: u32,
}

const _: () = {
    assert!(size_of::<InputCaps>() == 76);
    assert!(size_of::<OutputCaps>() == 84);
};

// HMIDI, HMIDIIN and HMIDIOUT are opaque pointer-sized tokens. The interface
// query messages also accept a device index in the handle argument.
#[link(name = "winmm")]
unsafe extern "system" {
    fn midiInGetNumDevs() -> u32;
    fn midiOutGetNumDevs() -> u32;
    fn midiInGetDevCapsW(id: usize, caps: *mut InputCaps, size: u32) -> u32;
    fn midiOutGetDevCapsW(id: usize, caps: *mut OutputCaps, size: u32) -> u32;
    fn midiInMessage(device: usize, msg: u32, a: usize, b: usize) -> u32;
    fn midiOutMessage(device: usize, msg: u32, a: usize, b: usize) -> u32;

    fn midiInOpen(handle: *mut usize, id: u32, callback: usize, data: usize, flags: u32) -> u32;
    fn midiOutOpen(handle: *mut usize, id: u32, callback: usize, data: usize, flags: u32) -> u32;
    fn midiInStart(handle: usize) -> u32;
    fn midiInStop(handle: usize) -> u32;
    fn midiInClose(handle: usize) -> u32;
    fn midiOutClose(handle: usize) -> u32;
    fn midiConnect(input: usize, output: usize, reserved: usize) -> u32;
    fn midiDisconnect(input: usize, output: usize, reserved: usize) -> u32;
}

fn check(code: u32, operation: &str) -> io::Result<()> {
    let kind = match code {
        0 => return Ok(()),
        2 | 5 | 6 => io::ErrorKind::NotFound, // BADDEVICEID, INVALHANDLE, NODRIVER
        4 => io::ErrorKind::ResourceBusy,
        8 => io::ErrorKind::Unsupported,
        _ => io::ErrorKind::Other,
    };
    Err(io::Error::new(
        kind,
        format!("{operation} returned MMRESULT {code}"),
    ))
}

fn text(wide: &[u16]) -> String {
    let end = wide
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn interface(address: Address) -> Option<String> {
    const QUERY_INTERFACE: u32 = 0x080c;
    const QUERY_SIZE: u32 = 0x080d;
    let send = match address.direction {
        Direction::Source => midiInMessage,
        Direction::Sink => midiOutMessage,
    };
    let index = address.index as usize;
    let mut bytes = 0_u32;
    // SAFETY: DRV_QUERYDEVICEINTERFACESIZE uses a device index and writes a
    // single DWORD to the first argument before returning synchronously.
    let result = unsafe { send(index, QUERY_SIZE, (&raw mut bytes) as usize, 0) };
    if result != 0 || !(2..=1_048_576).contains(&bytes) || bytes % 2 != 0 {
        return None;
    }
    let mut wide = vec![0_u16; bytes as usize / 2];
    // SAFETY: the WCHAR buffer is writable for exactly the advertised byte
    // count and outlives the synchronous DRV_QUERYDEVICEINTERFACE call.
    let result = unsafe {
        send(
            index,
            QUERY_INTERFACE,
            wide.as_mut_ptr() as usize,
            bytes as usize,
        )
    };
    if result != 0 {
        return None;
    }
    let value = text(&wide);
    (!value.is_empty()).then_some(value)
}

pub(super) struct Handle {
    direction: Direction,
    raw: usize,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the last owner releases the original handle exactly once
        // with the matching API. No callbacks or submitted buffers exist.
        unsafe {
            match self.direction {
                Direction::Source => {
                    midiInStop(self.raw);
                    midiInClose(self.raw);
                }
                Direction::Sink => {
                    midiOutClose(self.raw);
                }
            }
        }
    }
}

impl Driver for WinMm {
    type Handle = Handle;

    fn count(&self, direction: Direction) -> u32 {
        // SAFETY: these functions accept no arguments and borrow no data.
        unsafe {
            match direction {
                Direction::Source => midiInGetNumDevs(),
                Direction::Sink => midiOutGetNumDevs(),
            }
        }
    }

    fn describe(&self, address: Address) -> io::Result<Description> {
        let index = address.index as usize;
        let metadata = match address.direction {
            Direction::Source => {
                let mut caps = InputCaps::default();
                // SAFETY: writable MIDIINCAPSW storage with its exact byte size.
                let status =
                    unsafe { midiInGetDevCapsW(index, &mut caps, size_of::<InputCaps>() as u32) };
                check(status, "midiInGetDevCapsW")?;
                caps.info
            }
            Direction::Sink => {
                let mut caps = OutputCaps::default();
                // SAFETY: writable MIDIOUTCAPSW storage with its exact byte size.
                let status =
                    unsafe { midiOutGetDevCapsW(index, &mut caps, size_of::<OutputCaps>() as u32) };
                check(status, "midiOutGetDevCapsW")?;
                caps.info
            }
        };
        Ok(Description {
            name: text(&metadata.name),
            manufacturer: metadata.manufacturer,
            product: metadata.product,
            version: metadata.version,
            interface: interface(address),
        })
    }

    fn open(&self, address: Address) -> io::Result<Handle> {
        let mut raw = 0;
        // SAFETY: raw is writable handle-sized storage. CALLBACK_NULL sets
        // both callback parameters to zero. Success transfers ownership.
        unsafe {
            match address.direction {
                Direction::Source => {
                    check(midiInOpen(&mut raw, address.index, 0, 0, 0), "midiInOpen")?
                }
                Direction::Sink => {
                    check(midiOutOpen(&mut raw, address.index, 0, 0, 0), "midiOutOpen")?
                }
            }
        }
        Ok(Handle {
            direction: address.direction,
            raw,
        })
    }

    fn start(&self, input: &Handle) -> io::Result<()> {
        // SAFETY: the owning route retains this live midiInOpen handle.
        check(unsafe { midiInStart(input.raw) }, "midiInStart")
    }

    fn connect(&self, input: &Handle, output: &Handle) -> io::Result<()> {
        // SAFETY: the route provides a live input and output and sets the
        // reserved pointer to NULL. Both are kept until disconnection.
        check(
            unsafe { midiConnect(input.raw, output.raw, 0) },
            "midiConnect",
        )
    }

    fn disconnect(&self, input: &Handle, output: &Handle) -> io::Result<()> {
        // SAFETY: the route retains the same input/output pair as midiConnect,
        // even during unplug cleanup. The reserved pointer must be NULL.
        check(
            unsafe { midiDisconnect(input.raw, output.raw, 0) },
            "midiDisconnect",
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn winmm_text_honors_null_padding_and_full_buffers() {
        assert_eq!(super::text(&[65, 0, 66]), "A");
        assert_eq!(super::text(&[66, 67]), "BC");
        assert_eq!(super::text(&[0; 32]), "");
        assert_eq!(super::text(&[0xD800]), "\u{fffd}");
    }
}
