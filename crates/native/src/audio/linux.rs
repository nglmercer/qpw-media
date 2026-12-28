//! Linux PCM UAPI, <sound/asound.h>. The kernel performs interleaved
//! transfers through read(2) and write(2). There are no shared memory maps.
use super::{AudioFormat, Direction, OsStr, DRAIN_TIMEOUT, IO_TIMEOUT};
use qpw_audio::pcm::PcmFormat;
use qpw_devices::{list, Kind};
use std::{
    ffi::{c_ulong, c_void},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    time::{Duration, Instant},
};

#[cfg(target_env = "musl")]
type Request = i32;
#[cfg(not(target_env = "musl"))]
type Request = c_ulong;

unsafe extern "C" {
    fn ioctl(fd: i32, request: Request, ...) -> i32;
    fn poll(fds: *mut c_void, nfds: c_ulong, timeout: i32) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const O_NONBLOCK: i32 = 0x800;
const O_NOFOLLOW: i32 = 0x20000;
const HW_PARAMS: Request = (0xc000_4111u32 | ((size_of::<Params>() as u32) << 16)) as Request;
const PREPARE: Request = 0x4140;
const DROP: Request = 0x4143;
const DRAIN: Request = 0x4144;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Interval {
    min: u32,
    max: u32,
    flags: u32,
}

impl Interval {
    fn integers(min: u32, max: u32) -> Self {
        Self {
            min,
            max,
            flags: 1 << 2,
        }
    }
}

#[repr(C)]
struct Params {
    flags: u32,
    masks: [[u32; 8]; 8],      // access, format, subformat, 5 reserved
    intervals: [Interval; 21], // first parameter is SAMPLE_BITS (8), 9 reserved
    requested: u32,
    results: [u32; 5],
    fifo: c_ulong,
    reserved: [u8; 64],
}

impl Params {
    fn new(format: AudioFormat, frames: u32) -> Self {
        let mut params = Self {
            flags: 0,
            masks: [[0; 8]; 8],
            intervals: [Interval::default(); 21],
            requested: u32::MAX,
            results: [0; 5],
            fifo: 0,
            reserved: [0; 64],
        };
        params.masks[0][0] = 1 << 3; // RW_INTERLEAVED
        params.masks[1][0] = (1 << 2) | (1 << 10) | (1 << 14); // S16, S32, FLOAT
        params.masks[1][1] = 1; // S24_3LE (32)
        params.masks[2][0] = 1; // STD
        for interval in &mut params.intervals[..12] {
            interval.max = u32::MAX;
        }
        let channels = u32::from(format.channels());
        let rate = format.sample_rate();
        params.intervals[10 - 8] = Interval::integers(channels, channels);
        params.intervals[11 - 8] = Interval::integers(rate, rate);
        // Allow drivers to align interrupt periods independent of caller blocks.
        params.intervals[13 - 8] = Interval::integers(frames.div_ceil(2), frames * 2);
        params.intervals[15 - 8] = Interval::integers(2, 8);
        params.intervals[17 - 8] = Interval::integers(frames * 2, frames * 4);
        params
    }

    fn configure(&mut self, file: &File) -> io::Result<PcmFormat> {
        // SAFETY: HW_PARAMS takes one writable snd_pcm_hw_params for this
        // synchronous call. The layout is checked against the 64-bit UAPI.
        let status = unsafe { ioctl(file.as_raw_fd(), HW_PARAMS, self as *mut Params) };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        match self.masks[1][..2] {
            [4, 0] => Ok(PcmFormat::I16Le),
            [1024, 0] => Ok(PcmFormat::I32Le),
            [16384, 0] => Ok(PcmFormat::F32Le),
            [0, 1] => Ok(PcmFormat::I24Le),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported ALSA sample format",
            )),
        }
    }
}

const _: () = assert!(size_of::<Params>() == 608);

fn command(file: &File, request: Request) -> io::Result<()> {
    debug_assert!(matches!(request, PREPARE | DROP | DRAIN));
    // SAFETY: The PCM prepare, drop, and drain commands take no payload.
    let status = unsafe { ioctl(file.as_raw_fd(), request, 0 as c_ulong) };
    if status < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

fn wait(file: &File, events: i16, deadline: Instant) -> io::Result<()> {
    let mut fd = PollFd {
        fd: file.as_raw_fd(),
        events,
        revents: 0,
    };
    loop {
        let ms = remaining(deadline)?.as_millis().max(1) as i32;
        // SAFETY: fd is a live pollfd and the array count is exactly one.
        let status = unsafe { poll((&mut fd as *mut PollFd).cast(), 1, ms) };
        if status > 0 {
            // Retry read/write even on POLLERR so ALSA reports the precise
            // error, in particular EPIPE on capture overrun/playback underrun.
            return Ok(());
        }
        if status < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

pub(super) struct Stream {
    file: File,
    pcm: PcmFormat,
    bytes: Vec<u8>,
    pending: bool,
}

impl Stream {
    pub(super) fn open(
        direction: Direction,
        device: Option<&OsStr>,
        format: AudioFormat,
        frames: usize,
    ) -> io::Result<Self> {
        let kind = match direction {
            Direction::Capture => Kind::AudioInput,
            Direction::Playback => Kind::AudioOutput,
        };
        let mut error = io::Error::new(io::ErrorKind::NotFound, "no matching ALSA PCM node");
        for candidate in list(kind)? {
            if device.is_some_and(|path| candidate.path != path) {
                continue;
            }
            let open = || -> io::Result<Self> {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(O_NONBLOCK | O_NOFOLLOW)
                    .open(candidate.path)?;
                let pcm = Params::new(format, frames as u32).configure(&file)?;
                command(&file, PREPARE)?;
                let len = frames * usize::from(format.channels()) * pcm.bytes_per_sample();
                Ok(Self {
                    file,
                    pcm,
                    bytes: vec![0; len],
                    pending: false,
                })
            };
            match open() {
                Ok(stream) => return Ok(stream),
                Err(e) => error = e,
            }
        }
        Err(error)
    }

    fn transfer(&mut self, direction: Direction) -> io::Result<()> {
        let deadline = Instant::now() + IO_TIMEOUT;
        let mut offset = 0;
        let mut recovered = false;
        while offset < self.bytes.len() {
            remaining(deadline)?;
            let (result, event) = match direction {
                Direction::Capture => (self.file.read(&mut self.bytes[offset..]), POLLIN),
                Direction::Playback => (self.file.write(&self.bytes[offset..]), POLLOUT),
            };
            match result {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "ALSA stream stopped",
                    ))
                }
                Ok(n) => offset += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    wait(&self.file, event, deadline)?
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe && !recovered => {
                    command(&self.file, PREPARE)?;
                    recovered = true;
                    // Discard stale capture samples on discontinuity. Already
                    // submitted playback samples must never be replayed.
                    if direction == Direction::Capture {
                        offset = 0;
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub(super) fn read(&mut self, samples: &mut [f32]) -> io::Result<()> {
        self.transfer(Direction::Capture)?;
        self.pcm
            .decode(&self.bytes, samples)
            .map_err(io::Error::other)
    }

    pub(super) fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.pcm
            .encode(samples, &mut self.bytes)
            .map_err(io::Error::other)?;
        self.transfer(Direction::Playback)?;
        self.pending = true;
        Ok(())
    }

    pub(super) fn drain(&mut self) -> io::Result<()> {
        if !self.pending {
            return Ok(());
        }
        let deadline = Instant::now() + DRAIN_TIMEOUT;
        loop {
            remaining(deadline)?;
            match command(&self.file, DRAIN) {
                Ok(()) => break,
                // A nonblocking drain can be in progress while POLLOUT is
                // already set. Avoid spinning on the available write space.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        self.pending = false;
        command(&self.file, PREPARE)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = command(&self.file, DROP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_hw_params_match_uapi() {
        assert_eq!(HW_PARAMS as u32, 0xc2604111);
        assert_eq!(std::mem::offset_of!(Params, intervals), 260);
        assert_eq!(std::mem::offset_of!(Params, requested), 512);
        assert_eq!(std::mem::offset_of!(Params, fifo), 536);
        let p = Params::new(AudioFormat::new(48_000, 2).unwrap(), 480);
        assert_eq!(p.masks[0][0], 8);
        assert_eq!(p.intervals[2].min, 2);
        assert_eq!(p.intervals[3].max, 48_000);
        assert_eq!((p.intervals[9].min, p.intervals[9].max), (960, 1920));
    }
}
