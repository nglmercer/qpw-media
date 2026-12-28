//! WinMM with three reusable WAVEHDRs. A completion callback signals a
//! per-buffer event. Only the worker accesses samples and requeues buffers.
use super::{AudioFormat, Direction, OsStr, DRAIN_TIMEOUT, IO_TIMEOUT};
use qpw_audio::pcm::PcmFormat;
use std::{
    cell::UnsafeCell,
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::{Duration, Instant},
};

type Handle = *mut c_void;
const CALLBACK_FUNCTION: u32 = 0x30000;
const WOM_DONE: u32 = 0x3bd;
const WIM_DATA: u32 = 0x3c0;
const HEADER_BYTES: u32 = size_of::<Header>() as u32;

#[repr(C, packed)]
struct WaveFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes_per_second: u32,
    alignment: u16,
    bits: u16,
    extra: u16,
}

#[repr(C)]
struct Header {
    data: *mut u8,
    len: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: *mut Header,
    reserved: usize,
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn waveInGetNumDevs() -> u32;
    fn waveOutGetNumDevs() -> u32;
    fn waveInMessage(id: Handle, message: u32, p1: usize, p2: usize) -> u32;
    fn waveOutMessage(id: Handle, message: u32, p1: usize, p2: usize) -> u32;
    fn waveInOpen(
        h: *mut Handle,
        id: u32,
        f: *const WaveFormat,
        callback: usize,
        data: usize,
        flags: u32,
    ) -> u32;
    fn waveOutOpen(
        h: *mut Handle,
        id: u32,
        f: *const WaveFormat,
        callback: usize,
        data: usize,
        flags: u32,
    ) -> u32;
    fn waveInPrepareHeader(h: Handle, header: *mut Header, bytes: u32) -> u32;
    fn waveOutPrepareHeader(h: Handle, header: *mut Header, bytes: u32) -> u32;
    fn waveInAddBuffer(h: Handle, header: *mut Header, bytes: u32) -> u32;
    fn waveOutWrite(h: Handle, header: *mut Header, bytes: u32) -> u32;
    fn waveInStart(h: Handle) -> u32;
    fn waveInReset(h: Handle) -> u32;
    fn waveOutReset(h: Handle) -> u32;
    fn waveInUnprepareHeader(h: Handle, header: *mut Header, bytes: u32) -> u32;
    fn waveOutUnprepareHeader(h: Handle, header: *mut Header, bytes: u32) -> u32;
    fn waveInClose(h: Handle) -> u32;
    fn waveOutClose(h: Handle) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(attributes: *mut c_void, manual: i32, initial: i32, name: *const u16)
        -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForSingleObject(event: Handle, ms: u32) -> u32;
}

fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("WinMM returned MMRESULT {code}")))
    }
}

fn device_id(direction: Direction, device: Option<&OsStr>) -> io::Result<u32> {
    let Some(device) = device else {
        return Ok(u32::MAX);
    }; // WAVE_MAPPER
    let input = direction == Direction::Capture;
    // SAFETY: Counts require no pointers or open handles.
    let count = unsafe {
        if input {
            waveInGetNumDevs()
        } else {
            waveOutGetNumDevs()
        }
    };
    let path = device.to_string_lossy();
    if let Ok(id) = path.parse::<u32>() {
        if id < count {
            return Ok(id);
        }
    } else {
        // A Configuration Manager path includes the MMDevice endpoint ID
        // between '#' separators. The WinMM device order is independent.
        let message = if input { waveInMessage } else { waveOutMessage };
        for id in 0..count {
            let mut name = [0u16; 512];
            // SAFETY: DRV_QUERYFUNCTIONINSTANCEID takes a device index in
            // place of the wave handle, a writable WCHAR array and byte count.
            let status = unsafe {
                message(
                    id as Handle,
                    0x0811,
                    name.as_mut_ptr() as usize,
                    size_of_val(&name),
                )
            };
            if status == 0 {
                let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                let endpoint = String::from_utf16_lossy(&name[..end]);
                if !endpoint.is_empty()
                    && path
                        .split('#')
                        .any(|part| part.eq_ignore_ascii_case(&endpoint))
                {
                    return Ok(id);
                }
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no matching WinMM device",
    ))
}

unsafe extern "system" fn completed(_: Handle, message: u32, _: usize, param: usize, _: usize) {
    if message == WIM_DATA || message == WOM_DONE {
        // SAFETY: For data/done, param is the queued header. Its user field
        // holds a live event until the worker observes this signal. Do not
        // touch any application storage after SetEvent.
        unsafe {
            SetEvent((*(param as *const Header)).user as Handle);
        }
    }
}

struct Slot {
    header: Box<UnsafeCell<Header>>,
    bytes: Vec<u8>,
    event: OwnedHandle,
    queued: bool,
}

impl Slot {
    fn new(len: usize) -> io::Result<Self> {
        // SAFETY: Null security descriptor and name select a private,
        // auto-reset event. The returned handle is owned by this slot.
        let raw = unsafe { CreateEventW(ptr::null_mut(), 0, 0, ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The new event is valid and has exactly one owner.
        let event = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut bytes = vec![0u8; len];
        let header = Box::new(UnsafeCell::new(Header {
            data: bytes.as_mut_ptr(),
            len: len as u32,
            recorded: 0,
            user: raw as usize,
            flags: 0,
            loops: 0,
            next: ptr::null_mut(),
            reserved: 0,
        }));
        Ok(Self {
            header,
            bytes,
            event,
            queued: false,
        })
    }

    fn wait(&mut self, deadline: Instant) -> io::Result<()> {
        if !self.queued {
            return Ok(());
        }
        let ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        // SAFETY: event is owned by self and stays live across this call.
        match unsafe { WaitForSingleObject(self.event.as_raw_handle(), ms) } {
            0 => {
                self.queued = false;
                Ok(())
            }
            258 => Err(io::ErrorKind::TimedOut.into()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn submit(&mut self, handle: Handle, input: bool) -> io::Result<()> {
        debug_assert!(!self.queued);
        // SAFETY: This slot has a prepared header on the matching device.
        // Its memory is stable and exclusive to WinMM until completion.
        let status = unsafe {
            if input {
                waveInAddBuffer(handle, self.header.get(), HEADER_BYTES)
            } else {
                waveOutWrite(handle, self.header.get(), HEADER_BYTES)
            }
        };
        check(status)?;
        self.queued = true;
        Ok(())
    }
}

pub(super) struct Stream {
    handle: Handle,
    input: bool,
    slots: Vec<Slot>,
    next: usize,
}

impl Stream {
    pub(super) fn open(
        direction: Direction,
        device: Option<&OsStr>,
        format: AudioFormat,
        frames: usize,
    ) -> io::Result<Self> {
        let channels = format.channels();
        if channels > 2 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "WinMM PCM requires mono or stereo",
            ));
        }
        let id = device_id(direction, device)?;
        let alignment = 2 * channels;
        let wave = WaveFormat {
            tag: 1,
            channels,
            rate: format.sample_rate(),
            bytes_per_second: format.sample_rate() * u32::from(alignment),
            alignment,
            bits: 16,
            extra: 0,
        };
        let input = direction == Direction::Capture;
        let open = if input { waveInOpen } else { waveOutOpen };
        let mut handle = ptr::null_mut();
        // SAFETY: WAVEFORMATEX and the handle output are valid for the call.
        // The callback is a static function matching the WinMM ABI.
        check(unsafe {
            open(
                &mut handle,
                id,
                &wave,
                completed as *const () as usize,
                0,
                CALLBACK_FUNCTION,
            )
        })?;
        let mut stream = Self {
            handle,
            input,
            slots: Vec::with_capacity(3),
            next: 0,
        };
        let prepare = if input {
            waveInPrepareHeader
        } else {
            waveOutPrepareHeader
        };
        for _ in 0..3 {
            let slot = Slot::new(frames * usize::from(alignment))?;
            // SAFETY: Both allocations are stable, initialized, and outlive
            // preparation. Drop unwinds all successfully prepared slots.
            check(unsafe { prepare(handle, slot.header.get(), HEADER_BYTES) })?;
            stream.slots.push(slot);
        }
        if input {
            for slot in &mut stream.slots {
                slot.submit(handle, true)?;
            }
            // SAFETY: This open input device has three queued buffers.
            check(unsafe { waveInStart(handle) })?;
        }
        Ok(stream)
    }

    pub(super) fn read(&mut self, samples: &mut [f32]) -> io::Result<()> {
        let slot = &mut self.slots[self.next];
        slot.wait(Instant::now() + IO_TIMEOUT)?;
        // SAFETY: WinMM has returned this header and has no pending writes.
        let recorded = unsafe { (*slot.header.get()).recorded };
        if recorded as usize != slot.bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short WinMM capture block",
            ));
        }
        PcmFormat::I16Le
            .decode(&slot.bytes, samples)
            .map_err(io::Error::other)?;
        slot.submit(self.handle, true)?;
        self.next = (self.next + 1) % self.slots.len();
        Ok(())
    }

    pub(super) fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        let slot = &mut self.slots[self.next];
        slot.wait(Instant::now() + IO_TIMEOUT)?;
        // SAFETY: The event returned exclusive access to this allocation.
        // Reborrow through the same stable pointer used to prepare the header.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut((*slot.header.get()).data, slot.bytes.len()) };
        PcmFormat::I16Le
            .encode(samples, bytes)
            .map_err(io::Error::other)?;
        slot.submit(self.handle, false)?;
        self.next = (self.next + 1) % self.slots.len();
        Ok(())
    }

    pub(super) fn drain(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + DRAIN_TIMEOUT;
        for slot in &mut self.slots {
            slot.wait(deadline)?;
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let reset = if self.input {
            waveInReset
        } else {
            waveOutReset
        };
        let unprepare = if self.input {
            waveInUnprepareHeader
        } else {
            waveOutUnprepareHeader
        };
        let close = if self.input {
            waveInClose
        } else {
            waveOutClose
        };
        // SAFETY: The stream owns this device. Reset returns queued buffers.
        unsafe {
            reset(self.handle);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        for mut slot in self.slots.drain(..) {
            if slot.wait(deadline).is_err()
                // SAFETY: Completion returned the prepared header, which
                // is released on the same device that prepared it.
                || unsafe { unprepare(self.handle, slot.header.get(), HEADER_BYTES) } != 0
            {
                // A faulty driver may still hold native pointers. Losing one
                // slot in this error path is preferable to freeing live data.
                std::mem::forget(slot);
            }
        }
        // SAFETY: All accessible headers have been released, the callback
        // ignores close messages, and this is the final handle operation.
        unsafe {
            close(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winmm_layout_and_event_handoff() {
        assert_eq!(size_of::<WaveFormat>(), 18);
        assert_eq!(HEADER_BYTES, 48);
        assert_eq!(std::mem::offset_of!(Header, user), 16);
        let mut slot = Slot::new(1920).unwrap();
        slot.queued = true;
        // SAFETY: A local simulated completion owns a valid slot and event.
        unsafe { completed(ptr::null_mut(), WIM_DATA, 0, slot.header.get() as usize, 0) };
        slot.wait(Instant::now()).unwrap();
        assert!(!slot.queued);
        slot.queued = true;
        assert_eq!(
            slot.wait(Instant::now()).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
