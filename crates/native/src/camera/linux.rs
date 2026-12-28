//! Linux V4L2 streaming capture, single-planar API, 64-bit Linux UAPI.

use qpw_video::{Frame, FrameRate, PixelFormat, VideoSpec, MAX_FRAME_BYTES};
use std::{
    ffi::{c_ulong, c_void, OsStr},
    fs::{File, OpenOptions},
    io::{self, ErrorKind},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, OpenOptionsExt},
    },
    ptr,
    time::{Duration, Instant},
};

const VIDEO_CAPTURE: u32 = 1;
const CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
const CAP_EXT_PIX_FORMAT: u32 = 0x0020_0000;
const PIX_FMT_PRIV_MAGIC: u32 = 0xfeed_cafe;
const MEMORY_MMAP: u32 = 1;
const FIELD_NONE: u32 = 1;
const CAP_STREAMING: u32 = 0x0400_0000;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const CAP_TIMEPERFRAME: u32 = 0x1000;
const BUF_FLAG_ERROR: u32 = 0x40;
const O_NONBLOCK: i32 = 0o4000;
const O_NOCTTY: i32 = 0o400;

#[cfg(target_env = "musl")]
type Request = i32;
#[cfg(not(target_env = "musl"))]
type Request = c_ulong;

unsafe extern "C" {
    fn ioctl(fd: i32, request: Request, ...) -> i32;
    fn poll(fds: *mut c_void, nfds: c_ulong, timeout: i32) -> i32;
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

// linux/videodev2.h. Only the active single-plane fields are named. Unused
// union storage and alignment gaps are explicit and zeroed on input.
#[repr(C)]
#[derive(Default)]
struct Capability {
    info: [u32; 21],
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C, align(8))]
#[derive(Default)]
struct Format {
    kind: u32,
    padding: u32,
    width: u32,
    height: u32,
    fourcc: u32,
    field: u32,
    stride: u32,
    size_image: u32,
    colorspace: u32,
    private: u32,
    flags: u32,
    encoding: u32,
    quantization: u32,
    transfer: u32,
    reserved: [[u32; 19]; 2],
}

#[repr(C)]
#[derive(Default)]
struct StreamParams {
    kind: u32,
    capability: u32,
    mode: u32,
    seconds: u32,
    frames: u32,
    reserved: [[u32; 23]; 2],
}

#[repr(C)]
#[derive(Default)]
struct RequestBuffers {
    count: u32,
    kind: u32,
    memory: u32,
    capabilities: u32,
    flags_reserved: u32,
}

#[repr(C, align(8))]
#[derive(Default)]
struct Buffer {
    index: u32,
    kind: u32,
    bytes_used: u32,
    flags: u32,
    field: u32,
    padding_time_sequence: [u32; 10],
    memory: u32,
    offset: u32,
    union_padding: u32,
    length: u32,
    reserved: [u32; 3],
}

impl Buffer {
    fn new(index: u32) -> Self {
        Self {
            index,
            kind: VIDEO_CAPTURE,
            memory: MEMORY_MMAP,
            ..Self::default()
        }
    }
}

// Bind each VIDIOC_* operation to one C layout. The encoded _IOC_SIZE
// guards against accidentally changing a struct without changing its ABI.
macro_rules! command {
    ($name:ident, $code:literal, $ty:ty) => {
        fn $name(file: &File, argument: &mut $ty) -> io::Result<()> {
            const CODE: u32 = $code;
            const _: () = assert!(((CODE >> 16) & 0x3fff) as usize == size_of::<$ty>());
            // SAFETY: Each request below takes exactly one pointer to the paired
            // initialized, writable UAPI layout. It retains no userspace pointer.
            let rc = unsafe {
                ioctl(
                    file.as_raw_fd(),
                    CODE as Request,
                    ptr::from_mut(argument).cast::<c_void>(),
                )
            };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    };
}

command!(query_cap, 0x8068_5600, Capability);
command!(set_format, 0xc0d0_5605, Format);
command!(request_buffers, 0xc014_5608, RequestBuffers);
command!(query_buffer, 0xc058_5609, Buffer);
command!(queue, 0xc058_560f, Buffer);
command!(dequeue, 0xc058_5611, Buffer);
command!(stream_on, 0x4004_5612, u32);
command!(stream_off, 0x4004_5613, u32);
command!(get_params, 0xc0cc_5615, StreamParams);
command!(set_params, 0xc0cc_5616, StreamParams);

const FORMATS: [(PixelFormat, [u8; 4]); 7] = [
    (PixelFormat::Yuyv, *b"YUYV"),
    (PixelFormat::Nv12, *b"NV12"),
    (PixelFormat::I420, *b"YU12"),
    (PixelFormat::Bgrx, *b"XR24"),
    (PixelFormat::Bgra, *b"AR24"),
    (PixelFormat::Rgbx, *b"XB24"),
    (PixelFormat::Rgba, *b"AB24"),
];

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::Unsupported, message)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

struct Layout {
    spec: VideoSpec,
    strides: [usize; 3],
    bytes: usize,
}

impl Layout {
    fn negotiated(format: &Format, fps: FrameRate) -> io::Result<Self> {
        if format.kind != VIDEO_CAPTURE || format.field != FIELD_NONE {
            return Err(unsupported("expected progressive V4L2 capture"));
        }
        let &(pixel, _) = FORMATS
            .iter()
            .find(|(_, code)| *code == format.fourcc.to_le_bytes())
            .ok_or_else(|| unsupported("unsupported V4L2 pixel format, try YUYV"))?;
        let spec = VideoSpec::new(format.width, format.height, pixel, fps)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
        let stride = format.stride as usize;
        if stride < spec.strides()[0] {
            return Err(invalid("V4L2 row is shorter than its active pixels"));
        }
        let strides = match pixel {
            PixelFormat::I420 if stride % 2 != 0 => return Err(invalid("odd V4L2 I420 stride")),
            PixelFormat::I420 => [stride, stride / 2, stride / 2],
            PixelFormat::Nv12 => [stride, stride, 0],
            _ => [stride, 0, 0],
        };
        // qpw-video interprets YUV as limited-range BT.601. Linux defaults
        // depend on colorspace, even when both extended fields are zero.
        if matches!(
            pixel,
            PixelFormat::Yuyv | PixelFormat::I420 | PixelFormat::Nv12
        ) {
            let bt601 = match format.encoding {
                0 => !matches!(format.colorspace, 2 | 3 | 10 | 12),
                1 => true,
                _ => false,
            };
            let limited =
                format.quantization == 2 || (format.quantization == 0 && format.colorspace != 7);
            if !bt601 || !limited {
                return Err(unsupported("expected limited-range BT.601 YUV"));
            }
        }
        // VideoSpec bounds height to 4320. Stride is u32 on a 64-bit host.
        let h = spec.height() as usize;
        let bytes = stride * h + (strides[1] + strides[2]) * (h / 2);
        if bytes > format.size_image as usize || format.size_image as usize > MAX_FRAME_BYTES {
            return Err(invalid("invalid V4L2 image size"));
        }
        Ok(Self {
            spec,
            strides,
            bytes,
        })
    }

    fn check_payload(&self, buffer: &Buffer, mapped: usize) -> io::Result<()> {
        let used = buffer.bytes_used as usize;
        if buffer.kind != VIDEO_CAPTURE
            || buffer.memory != MEMORY_MMAP
            || buffer.flags & BUF_FLAG_ERROR != 0
            || used < self.bytes
            || used > mapped
        {
            return Err(invalid("short or damaged V4L2 frame"));
        }
        Ok(())
    }
}

fn configure(file: &File, requested: VideoSpec) -> io::Result<Layout> {
    let mut cap = Capability::default();
    query_cap(file, &mut cap)?;
    let flags = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    };
    let required = CAP_VIDEO_CAPTURE | CAP_STREAMING;
    if flags & required != required {
        return Err(unsupported(
            "device lacks V4L2 single-plane streaming capture",
        ));
    }
    let &(_, code) = FORMATS
        .iter()
        .find(|(pixel, _)| *pixel == requested.format())
        .ok_or_else(|| unsupported("unsupported camera format"))?;
    let mut format = Format {
        kind: VIDEO_CAPTURE,
        width: requested.width(),
        height: requested.height(),
        fourcc: u32::from_le_bytes(code),
        field: FIELD_NONE,
        ..Format::default()
    };
    if flags & CAP_EXT_PIX_FORMAT != 0 {
        format.private = PIX_FMT_PRIV_MAGIC;
    }
    set_format(file, &mut format)?;

    let mut params = StreamParams {
        kind: VIDEO_CAPTURE,
        ..StreamParams::default()
    };
    get_params(file, &mut params)?;
    if params.capability & CAP_TIMEPERFRAME != 0 {
        params.seconds = requested.fps().denominator();
        params.frames = requested.fps().numerator();
        set_params(file, &mut params)?;
    }
    let fps = FrameRate::new(params.frames, params.seconds)
        .map_err(|_| unsupported("device did not report a supported V4L2 frame rate"))?;
    Layout::negotiated(&format, fps)
}

struct Mapping {
    addr: *mut c_void,
    len: usize,
}

impl Mapping {
    fn map(file: &File, buffer: &Buffer, layout: &Layout) -> io::Result<Self> {
        let len = buffer.length as usize;
        if len < layout.bytes || len > MAX_FRAME_BYTES {
            return Err(invalid("invalid V4L2 mapping size"));
        }
        // SAFETY: The kernel just returned this length and offset for this
        // MMAP buffer. PROT_READ | PROT_WRITE and MAP_SHARED are required.
        let addr = unsafe {
            mmap(
                ptr::null_mut(),
                len,
                3,
                1,
                file.as_raw_fd(),
                i64::from(buffer.offset),
            )
        };
        if addr == ptr::without_provenance_mut(usize::MAX) {
            return Err(io::Error::last_os_error());
        }
        let mapping = Self { addr, len };
        if addr.is_null() {
            return Err(invalid("V4L2 buffer mapped at address zero"));
        }
        Ok(mapping)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: Only successful mappings have a Mapping owner. No slices
        // escape read(), and each mapping is released exactly once.
        unsafe { munmap(self.addr, self.len) };
    }
}

/// A progressive raw V4L2 camera stream. Dropping it stops streaming and
/// releases the buffers and file descriptor.
pub struct Camera {
    layout: Layout,
    buffers: Vec<Mapping>,
    file: File,
}

impl Camera {
    /// Open a V4L2 node (default `/dev/video0`). The driver may adjust the
    /// requested size, pixel format or frame rate. Inspect [Self::spec] first.
    pub fn open(device: Option<&OsStr>, requested: VideoSpec) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NONBLOCK | O_NOCTTY)
            .open(device.unwrap_or_else(|| OsStr::new("/dev/video0")))?;
        if !file.metadata()?.file_type().is_char_device() {
            return Err(unsupported("expected a V4L2 character device"));
        }
        let layout = configure(&file, requested)?;
        let mut req = RequestBuffers {
            count: 4,
            kind: VIDEO_CAPTURE,
            memory: MEMORY_MMAP,
            ..RequestBuffers::default()
        };
        request_buffers(&file, &mut req)?;
        if !(1..=8).contains(&req.count) {
            return Err(unsupported("expected 1 to 8 V4L2 buffers"));
        }
        let mut buffers = Vec::with_capacity(req.count as usize);
        for index in 0..req.count {
            let mut info = Buffer::new(index);
            query_buffer(&file, &mut info)?;
            buffers.push(Mapping::map(&file, &info, &layout)?);
            queue(&file, &mut Buffer::new(index))?;
        }
        stream_on(&file, &mut { VIDEO_CAPTURE })?;
        Ok(Self {
            layout,
            buffers,
            file,
        })
    }

    /// Negotiated format with tightly packed rows.
    pub fn spec(&self) -> VideoSpec {
        self.layout.spec
    }

    /// Wait up to two seconds for one frame. Supply exactly
    /// `self.spec().frame_bytes()` bytes. No row padding is returned.
    pub fn read(&mut self, output: &mut [u8]) -> io::Result<()> {
        if output.len() != self.spec().frame_bytes() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "wrong camera frame size",
            ));
        }
        let buffer = wait_frame(&self.file)?;
        let mapping = self
            .buffers
            .get(buffer.index as usize)
            .ok_or_else(|| invalid("invalid V4L2 buffer index"))?;
        let result = self
            .layout
            .check_payload(&buffer, mapping.len)
            .and_then(|()| {
                // SAFETY: DQBUF transferred this specific mapped buffer to us.
                // The full frame fits within bytesused and the mapping. The slice
                // never escapes this block and expires before QBUF can restart DMA.
                let bytes = unsafe {
                    std::slice::from_raw_parts(mapping.addr.cast::<u8>(), self.layout.bytes)
                };
                Frame::with_strides(self.spec(), bytes, self.layout.strides)
                    .and_then(|frame| frame.copy_to(output))
                    .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
            });
        // Return damaged buffers too so a single bad frame cannot drain the pool.
        queue(&self.file, &mut Buffer::new(buffer.index))?;
        result
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        let _ = stream_off(&self.file, &mut { VIDEO_CAPTURE });
        // Field order then unmaps all buffers before close releases the queue.
    }
}

fn wait_frame(file: &File) -> io::Result<Buffer> {
    const POLLIN: i16 = 1;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut fd = PollFd {
            fd: file.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        let millis = left.as_nanos().div_ceil(1_000_000) as i32;
        // SAFETY: fd is one initialized, writable pollfd and file is live.
        let ready = unsafe { poll(ptr::from_mut(&mut fd).cast(), 1, millis) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            return Err(ErrorKind::TimedOut.into());
        }
        if fd.revents & POLLIN == 0 {
            return Err(io::Error::other("V4L2 camera stopped or disconnected"));
        }
        let mut buffer = Buffer::new(0);
        match dequeue(file, &mut buffer) {
            Ok(()) => return Ok(buffer),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                continue
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of};

    #[test]
    fn layouts_match_64_bit_linux_videodev2_and_poll() {
        assert_eq!(size_of::<PollFd>(), 8);
        assert_eq!(offset_of!(Capability, capabilities), 84);
        assert_eq!(offset_of!(Capability, device_caps), 88);
        assert_eq!(align_of::<Format>(), 8);
        assert_eq!(offset_of!(Format, width), 8);
        assert_eq!(offset_of!(Format, stride), 24);
        assert_eq!(offset_of!(Format, size_image), 28);
        assert_eq!(offset_of!(Format, encoding), 44);
        assert_eq!(offset_of!(StreamParams, seconds), 12);
        assert_eq!(align_of::<Buffer>(), 8);
        assert_eq!(offset_of!(Buffer, memory), 60);
        assert_eq!(offset_of!(Buffer, offset), 64);
        assert_eq!(offset_of!(Buffer, length), 72);
    }

    fn format(code: &[u8; 4]) -> Format {
        Format {
            kind: VIDEO_CAPTURE,
            width: 4,
            height: 2,
            field: FIELD_NONE,
            fourcc: u32::from_le_bytes(*code),
            stride: 12,
            size_image: 36,
            ..Format::default()
        }
    }

    #[test]
    fn uses_actual_geometry_and_strips_padded_rows() {
        let rate = FrameRate::new(30_000, 1001).unwrap();
        let data: Vec<u8> = (0..36).collect();
        for (code, expected) in [
            (
                b"YUYV",
                vec![0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19],
            ),
            (b"NV12", vec![0, 1, 2, 3, 12, 13, 14, 15, 24, 25, 26, 27]),
            (b"YU12", vec![0, 1, 2, 3, 12, 13, 14, 15, 24, 25, 30, 31]),
        ] {
            let layout = Layout::negotiated(&format(code), rate).unwrap();
            assert_eq!(layout.spec.fps(), rate);
            let frame =
                Frame::with_strides(layout.spec, &data[..layout.bytes], layout.strides).unwrap();
            let mut output = vec![0; layout.spec.frame_bytes()];
            frame.copy_to(&mut output).unwrap();
            assert_eq!(output, expected);
        }
    }

    #[test]
    fn rejects_misleading_or_out_of_range_driver_formats() {
        let rate = FrameRate::new(30, 1).unwrap();
        for format in [
            format(b"MJPG"),
            Format {
                field: 4,
                ..format(b"YUYV")
            },
            Format {
                width: 3,
                ..format(b"YUYV")
            },
            Format {
                stride: 7,
                ..format(b"YUYV")
            },
            Format {
                stride: 5,
                ..format(b"YU12")
            },
            Format {
                size_image: 23,
                ..format(b"YUYV")
            },
            Format {
                stride: u32::MAX,
                size_image: u32::MAX,
                ..format(b"YUYV")
            },
            Format {
                colorspace: 3,
                ..format(b"YUYV")
            },
            Format {
                quantization: 1,
                ..format(b"NV12")
            },
        ] {
            assert!(Layout::negotiated(&format, rate).is_err());
        }
    }

    #[test]
    fn checks_payload_against_mapped_memory_before_creating_a_slice() {
        let rate = FrameRate::new(30, 1).unwrap();
        let layout = Layout::negotiated(&format(b"YUYV"), rate).unwrap();
        let mut buffer = Buffer::new(0);
        buffer.bytes_used = 23;
        assert!(layout.check_payload(&buffer, 32).is_err());
        buffer.bytes_used = 24;
        assert!(layout.check_payload(&buffer, 32).is_ok());
        assert!(layout.check_payload(&buffer, 23).is_err());
        buffer.flags = BUF_FLAG_ERROR;
        assert!(layout.check_payload(&buffer, 32).is_err());
    }
}
