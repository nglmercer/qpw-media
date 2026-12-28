//! Synchronous Media Foundation capture. Raw COM pointers keep the reader
//! and its matching COM/MF shutdown calls on the thread that opened it.
use qpw_video::{Frame, FrameRate, PixelFormat, VideoSpec, MAX_FRAME_BYTES};
use std::{
    ffi::{c_void, OsStr},
    io::{self, Error, ErrorKind},
    os::windows::ffi::OsStrExt,
    ptr::null_mut,
};

// mfapi.h, mfidl.h and mfreadwrite.h.
const VIDEO: u32 = 0xffff_fffc; // MF_SOURCE_READER_FIRST_VIDEO_STREAM
const ERROR_OR_EOF: u32 = 0x01 | 0x02;
const TYPE_CHANGED: u32 = 0x10 | 0x20;
const NO_MORE_TYPES: i32 = 0xc00d_36b9u32 as i32;
const ATTRIBUTE_NOT_FOUND: i32 = 0xc00d_36e6u32 as i32;
const SOURCE_TYPE: Guid = guid(0xc60ac5fe_252a_478f_a0ef_bc8fa5f7cad3);
const VIDCAP: Guid = guid(0x8ac3587a_4ae7_42d8_99e0_0a6013eef90f);
const SYMBOLIC_LINK: Guid = guid(0x58f0aad8_22bf_4f8a_bb3d_d2c4978c6e2f);
const MAJOR: Guid = guid(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const SUBTYPE: Guid = guid(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const SIZE: Guid = guid(0x1652c33d_d6b2_4012_b834_72030849a37d);
const RATE: Guid = guid(0xc459a2e8_3d2c_4e44_b132_fee5156c7bb0);
const STRIDE: Guid = guid(0x644b4e48_1e02_4516_b0eb_c01ca9d49ac6);
const YUY2: Guid = fourcc(*b"YUY2");
const NV12: Guid = fourcc(*b"NV12");
const MJPG: Guid = fourcc(*b"MJPG");
const RGB32: Guid = fourcc(22u32.to_le_bytes()); // D3DFMT_X8R8G8B8

#[derive(Default, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const fn guid(id: u128) -> Guid {
    Guid(
        (id >> 96) as u32,
        (id >> 80) as u16,
        (id >> 64) as u16,
        (id as u64).to_be_bytes(),
    )
}

const fn fourcc(code: [u8; 4]) -> Guid {
    Guid(
        u32::from_le_bytes(code),
        0,
        16,
        [128, 0, 0, 170, 0, 56, 155, 113],
    )
}

type Ptr<T> = *mut *const T;
type Hr = i32;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> Hr;
    fn CoUninitialize();
}
#[link(name = "mfplat")]
unsafe extern "system" {
    fn MFStartup(version: u32, flags: u32) -> Hr;
    fn MFShutdown() -> Hr;
    fn MFCreateAttributes(out: *mut Ptr<Attributes>, count: u32) -> Hr;
    fn MFCreateMediaType(out: *mut Ptr<Attributes>) -> Hr;
    #[cfg(test)]
    fn MFCreateSample(out: *mut Ptr<Sample>) -> Hr;
    #[cfg(test)]
    fn MFCreateMemoryBuffer(length: u32, out: *mut Ptr<Buffer>) -> Hr;
}
#[link(name = "mf")]
unsafe extern "system" {
    fn MFCreateDeviceSource(attributes: Ptr<Attributes>, out: *mut Ptr<Source>) -> Hr;
}
#[link(name = "mfreadwrite")]
unsafe extern "system" {
    fn MFCreateSourceReaderFromMediaSource(
        source: Ptr<Source>,
        attributes: Ptr<Attributes>,
        out: *mut Ptr<Reader>,
    ) -> Hr;
}

// Vtable prefixes from mfobjects.h, mfidl.h and mfreadwrite.h. Unused slots
// are pointer-sized. IMFMediaType begins with the IMFAttributes methods.
#[repr(C)]
struct Unknown {
    _skip: [usize; 2],
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct Attributes {
    _skip: [usize; 7],
    get_u32: unsafe extern "system" fn(Ptr<Self>, *const Guid, *mut u32) -> Hr,
    get_u64: unsafe extern "system" fn(Ptr<Self>, *const Guid, *mut u64) -> Hr,
    _double: usize,
    get_guid: unsafe extern "system" fn(Ptr<Self>, *const Guid, *mut Guid) -> Hr,
    _more: [usize; 13],
    set_guid: unsafe extern "system" fn(Ptr<Self>, *const Guid, *const Guid) -> Hr,
    set_string: unsafe extern "system" fn(Ptr<Self>, *const Guid, *const u16) -> Hr,
}

#[repr(C)]
struct Source {
    _skip: [usize; 12],
    shutdown: unsafe extern "system" fn(Ptr<Self>) -> Hr,
}

#[repr(C)]
struct Reader {
    _skip: [usize; 5],
    native: unsafe extern "system" fn(Ptr<Self>, u32, u32, *mut Ptr<Attributes>) -> Hr,
    current: unsafe extern "system" fn(Ptr<Self>, u32, *mut Ptr<Attributes>) -> Hr,
    set: unsafe extern "system" fn(Ptr<Self>, u32, *mut u32, Ptr<Attributes>) -> Hr,
    _position: usize,
    read: unsafe extern "system" fn(
        Ptr<Self>,
        u32,
        u32,
        *mut u32,
        *mut u32,
        *mut i64,
        *mut Ptr<Sample>,
    ) -> Hr,
}

#[repr(C)]
struct Sample {
    _skip: [usize; 41],
    contiguous: unsafe extern "system" fn(Ptr<Self>, *mut Ptr<Buffer>) -> Hr,
    #[cfg(test)]
    add: unsafe extern "system" fn(Ptr<Self>, Ptr<Buffer>) -> Hr,
}

#[repr(C)]
struct Buffer {
    _skip: [usize; 3],
    lock: unsafe extern "system" fn(Ptr<Self>, *mut *mut u8, *mut u32, *mut u32) -> Hr,
    unlock: unsafe extern "system" fn(Ptr<Self>) -> Hr,
    #[cfg(test)]
    _length: usize,
    #[cfg(test)]
    set_length: unsafe extern "system" fn(Ptr<Self>, u32) -> Hr,
}

fn check(name: &str, hr: Hr) -> io::Result<()> {
    if hr < 0 {
        let kind = if hr as u32 == 0x8007_0005 {
            ErrorKind::PermissionDenied
        } else {
            ErrorKind::Other
        };
        return Err(Error::new(
            kind,
            format!("{name} failed (HRESULT {hr:#010x})"),
        ));
    }
    Ok(())
}

// Each instance owns exactly one non-null interface reference from MF.
struct Com<T>(Ptr<T>);

impl<T> Com<T> {
    fn v(&self) -> &T {
        // SAFETY: the interface owns a live immutable vtable starting at T.
        unsafe { &**self.0 }
    }

    // On success, call must initialize its out parameter with an owned T.
    unsafe fn receive(name: &str, call: impl FnOnce(*mut Ptr<T>) -> Hr) -> io::Result<Self> {
        let mut ptr = null_mut();
        check(name, call(&mut ptr))?;
        if ptr.is_null() {
            return Err(Error::other(format!("{name} returned a null interface")));
        }
        Ok(Self(ptr))
    }
}

impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        // SAFETY: every COM interface begins with IUnknown. Consume our reference.
        unsafe {
            ((*(*self.0).cast::<Unknown>()).release)(self.0.cast());
        }
    }
}

struct Runtime;

impl Runtime {
    fn start() -> io::Result<Self> {
        // SAFETY: reserved is null, COINIT_MULTITHREADED is zero. Balance
        // S_OK and S_FALSE on this thread, even if MF startup fails.
        unsafe {
            check("CoInitializeEx", CoInitializeEx(null_mut(), 0))?;
            if let Err(e) = check("MFStartup", MFStartup(0x0002_0070, 0)) {
                CoUninitialize();
                return Err(e);
            }
        }
        Ok(Self)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: all owned COM references have already been dropped.
        unsafe {
            MFShutdown();
            CoUninitialize();
        }
    }
}

fn open_reader(device: Option<&OsStr>) -> io::Result<Com<Reader>> {
    let device = device.unwrap_or_else(|| OsStr::new("0"));
    let path = if let Some(index) = device.to_str().and_then(|s| s.parse().ok()) {
        qpw_devices::list(qpw_devices::Kind::Video)?
            .into_iter()
            .nth(index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "camera index unavailable"))?
            .path
    } else {
        device.to_owned()
    };
    let mut wide: Vec<u16> = path.encode_wide().collect();
    if wide.is_empty() || wide.contains(&0) {
        return Err(Error::new(ErrorKind::InvalidInput, "invalid camera path"));
    }
    wide.push(0);
    // SAFETY: the UTF-16 path is terminated and remains live through SetString.
    // Each constructor returns an owned interface of its declared type.
    unsafe {
        let attrs = Com::receive("MFCreateAttributes", |out| MFCreateAttributes(out, 2))?;
        check(
            "SetGUID",
            (attrs.v().set_guid)(attrs.0, &SOURCE_TYPE, &VIDCAP),
        )?;
        check(
            "SetString",
            (attrs.v().set_string)(attrs.0, &SYMBOLIC_LINK, wide.as_ptr()),
        )?;
        let source = Com::receive("MFCreateDeviceSource", |out| {
            MFCreateDeviceSource(attrs.0, out)
        })?;
        let result = Com::receive("MFCreateSourceReaderFromMediaSource", |out| {
            MFCreateSourceReaderFromMediaSource(source.0, null_mut(), out)
        });
        // With default attributes the source reader shuts down the source
        // on release. We retain this obligation only if creation failed.
        if result.is_err() {
            (source.v().shutdown)(source.0);
        }
        result
    }
}

fn invalid(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    Error::new(ErrorKind::InvalidData, e)
}

impl Com<Attributes> {
    fn pair(&self, key: &Guid) -> io::Result<(u32, u32)> {
        let mut value = 0;
        // SAFETY: the key and aligned 64-bit output live through GetUINT64.
        check("GetUINT64", unsafe {
            (self.v().get_u64)(self.0, key, &mut value)
        })?;
        Ok(((value >> 32) as u32, value as u32))
    }

    fn describe(&self) -> io::Result<(VideoSpec, bool)> {
        let mut kind = Guid::default();
        // SAFETY: media type inherits IMFAttributes. The GUID output is writable.
        check("GetGUID", unsafe {
            (self.v().get_guid)(self.0, &SUBTYPE, &mut kind)
        })?;
        let format = match kind {
            YUY2 | MJPG => PixelFormat::Yuyv, // MJPEG requires decoding first.
            NV12 => PixelFormat::Nv12,
            g if g == fourcc(*b"I420") || g == fourcc(*b"IYUV") => PixelFormat::I420,
            RGB32 => PixelFormat::Bgrx,
            _ => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    "unsupported camera subtype",
                ))
            }
        };
        let (width, height) = self.pair(&SIZE)?;
        let (num, den) = self.pair(&RATE)?;
        let fps = FrameRate::new(num, den).map_err(invalid)?;
        Ok((
            VideoSpec::new(width, height, format, fps).map_err(invalid)?,
            kind == MJPG,
        ))
    }
}

fn rank(spec: VideoSpec, requested: VideoSpec, compressed: bool) -> (u32, u64, bool, bool) {
    let rate = |fps: FrameRate| u64::from(fps.numerator()) * 1000 / u64::from(fps.denominator());
    (
        spec.width().abs_diff(requested.width()) + spec.height().abs_diff(requested.height()),
        rate(spec.fps()).abs_diff(rate(requested.fps())),
        compressed,
        spec.format() != requested.format(),
    )
}

impl Com<Reader> {
    fn layout(&self) -> io::Result<(VideoSpec, i32)> {
        // SAFETY: GetCurrentMediaType supplies an owned media type.
        let media = unsafe {
            Com::receive("GetCurrentMediaType", |out| {
                (self.v().current)(self.0, VIDEO, out)
            })?
        };
        let (spec, compressed) = media.describe()?;
        if compressed {
            return Err(invalid("camera output is still compressed"));
        }
        let mut raw = 0;
        // SAFETY: MF_MT_DEFAULT_STRIDE is a signed stride stored as UINT32.
        let hr = unsafe { (media.v().get_u32)(media.0, &STRIDE, &mut raw) };
        let row = spec.strides()[0] as i32;
        let stride = if hr == ATTRIBUTE_NOT_FOUND {
            if spec.format() == PixelFormat::Bgrx {
                -row
            } else {
                row
            }
        } else {
            check("GetUINT32(stride)", hr)?;
            raw as i32
        };
        if stride.unsigned_abs() < row as u32 || stride.unsigned_abs() as usize > MAX_FRAME_BYTES {
            return Err(invalid("invalid camera stride"));
        }
        Ok((spec, stride))
    }

    fn configure(&self, requested: VideoSpec) -> io::Result<(VideoSpec, i32)> {
        let mut modes = Vec::new();
        for index in 0..4096 {
            let mut raw = null_mut();
            // SAFETY: returned IMFMediaType owns one reference. Only the
            // inherited IMFAttributes prefix is used for format inspection.
            let hr = unsafe { (self.v().native)(self.0, VIDEO, index, &mut raw) };
            if hr == NO_MORE_TYPES {
                break;
            }
            check("GetNativeMediaType", hr)?;
            if raw.is_null() {
                return Err(invalid("missing native media type"));
            }
            let media = Com(raw);
            if let Ok((spec, compressed)) = media.describe() {
                modes.push((rank(spec, requested, compressed), media, compressed));
            }
        }
        modes.sort_by_key(|m| m.0);
        let mut failure = Error::new(ErrorKind::Unsupported, "no usable camera mode");
        for (_, media, compressed) in modes {
            // SAFETY: passing the native type returned by this reader. The
            // reserved parameter is null. Optional decoding uses a new media type.
            unsafe {
                if let Err(e) = check(
                    "SetCurrentMediaType",
                    (self.v().set)(self.0, VIDEO, null_mut(), media.0),
                ) {
                    failure = e;
                    continue;
                }
                if compressed {
                    let decoded = Com::receive("MFCreateMediaType", |out| MFCreateMediaType(out))?;
                    check(
                        "SetGUID",
                        (decoded.v().set_guid)(decoded.0, &MAJOR, &fourcc(*b"vids")),
                    )?;
                    for target in [YUY2, NV12] {
                        check(
                            "SetGUID",
                            (decoded.v().set_guid)(decoded.0, &SUBTYPE, &target),
                        )?;
                        if (self.v().set)(self.0, VIDEO, null_mut(), decoded.0) >= 0 {
                            break;
                        }
                    }
                }
            }
            match self.layout() {
                Ok(layout) => return Ok(layout),
                Err(e) => failure = e,
            }
        }
        Err(failure)
    }
}

fn unpack(spec: VideoSpec, stride: i32, bytes: &[u8], output: &mut [u8]) -> io::Result<()> {
    let pitch = stride.unsigned_abs() as usize;
    let strides = match spec.format() {
        PixelFormat::Nv12 => [pitch, pitch, 0],
        PixelFormat::I420 if pitch % 2 == 1 => return Err(invalid("odd planar camera stride")),
        PixelFormat::I420 => [pitch, pitch / 2, pitch / 2],
        _ => [pitch, 0, 0],
    };
    let frame = Frame::with_strides(spec, bytes, strides).map_err(invalid)?;
    if stride < 0 {
        if strides[1] != 0 || output.len() != spec.frame_bytes() {
            return Err(invalid("invalid bottom-up camera layout"));
        }
        let row = spec.strides()[0];
        for (dst, src) in output.chunks_exact_mut(row).zip(bytes.rchunks_exact(pitch)) {
            dst.copy_from_slice(&src[..row]);
        }
        Ok(())
    } else {
        frame.copy_to(output).map_err(invalid)
    }
}

impl Com<Sample> {
    fn copy(&self, spec: VideoSpec, stride: i32, output: &mut [u8]) -> io::Result<()> {
        let (mut data, mut capacity, mut length) = (null_mut(), 0, 0);
        // SAFETY: ConvertToContiguousBuffer supplies an owned IMFMediaBuffer.
        // Lock gives the contiguous representation, not a hardware surface.
        let buffer = unsafe {
            let buffer = Com::receive("ConvertToContiguousBuffer", |out| {
                (self.v().contiguous)(self.0, out)
            })?;
            check(
                "Lock",
                (buffer.v().lock)(buffer.0, &mut data, &mut capacity, &mut length),
            )?;
            buffer
        };
        let result = if data.is_null() || length > capacity || length as usize > MAX_FRAME_BYTES {
            Err(invalid("invalid camera sample buffer"))
        } else {
            // SAFETY: the MF lock guarantees length readable bytes for this
            // sample until Unlock. No view escapes the synchronous copy.
            let bytes = unsafe { std::slice::from_raw_parts(data, length as usize) };
            unpack(spec, stride, bytes, output)
        };
        // SAFETY: Lock succeeded. All views ended above, before release.
        check("Unlock", unsafe { (buffer.v().unlock)(buffer.0) })?;
        result
    }
}

/// A synchronous camera stream. Open and use on a dedicated MTA thread.
pub struct Camera {
    reader: Option<Com<Reader>>,
    spec: VideoSpec,
    stride: i32,
    _runtime: Runtime, // drop last, after the reader releases the source
}

impl Camera {
    /// Select a symbolic link or a zero-based camera index in qpw-devices
    /// order. None opens index zero. Native modes are ranked by dimensions,
    /// frame rate and format. MJPEG needs a compatible system decoder.
    pub fn open(device: Option<&OsStr>, requested: VideoSpec) -> io::Result<Self> {
        let runtime = Runtime::start()?;
        let reader = open_reader(device)?;
        let (spec, stride) = reader.configure(requested)?;
        Ok(Self {
            reader: Some(reader),
            spec,
            stride,
            _runtime: runtime,
        })
    }

    /// The negotiated raw frame format, which can differ from the request.
    pub fn spec(&self) -> VideoSpec {
        self.spec
    }

    /// Block until a sample arrives and copy one tightly packed top-down frame.
    /// Reopen the camera after device loss or a midstream format change.
    pub fn read(&mut self, output: &mut [u8]) -> io::Result<()> {
        if output.len() != self.spec.frame_bytes() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "wrong camera output length",
            ));
        }
        let reader = self
            .reader
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::BrokenPipe, "camera closed"))?;
        for _ in 0..32 {
            let mut flags = 0;
            let mut raw = null_mut();
            // SAFETY: synchronous ReadSample permits null stream and timestamp
            // outputs. Any non-null sample returned carries one owned reference.
            let hr = unsafe {
                (reader.v().read)(
                    reader.0,
                    VIDEO,
                    0,
                    null_mut(),
                    &mut flags,
                    null_mut(),
                    &mut raw,
                )
            };
            if let Err(error) = check("ReadSample", hr) {
                self.reader = None;
                return Err(error);
            }
            let sample = (!raw.is_null()).then(|| Com(raw));
            if flags & ERROR_OR_EOF != 0 {
                self.reader = None;
                return Err(Error::new(ErrorKind::BrokenPipe, "camera stream ended"));
            }
            if flags & TYPE_CHANGED != 0 {
                match reader.layout() {
                    Ok((spec, stride)) if spec == self.spec => self.stride = stride,
                    _ => {
                        self.reader = None;
                        return Err(invalid("camera format changed, reopen the stream"));
                    }
                }
            }
            if let Some(sample) = sample {
                return sample.copy(self.spec, self.stride, output);
            }
        }
        Err(Error::new(
            ErrorKind::WouldBlock,
            "camera returned only stream events",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn com_slots_match_mf_headers() {
        let p = size_of::<usize>();
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(offset_of!(Unknown, release), 2 * p);
        assert_eq!(offset_of!(Attributes, get_u32), 7 * p);
        assert_eq!(offset_of!(Attributes, get_u64), 8 * p);
        assert_eq!(offset_of!(Attributes, get_guid), 10 * p);
        assert_eq!(offset_of!(Attributes, set_guid), 24 * p);
        assert_eq!(offset_of!(Attributes, set_string), 25 * p);
        assert_eq!(offset_of!(Source, shutdown), 12 * p);
        assert_eq!(offset_of!(Reader, native), 5 * p);
        assert_eq!(offset_of!(Reader, current), 6 * p);
        assert_eq!(offset_of!(Reader, set), 7 * p);
        assert_eq!(offset_of!(Reader, read), 9 * p);
        assert_eq!(offset_of!(Sample, contiguous), 41 * p);
        assert_eq!(offset_of!(Sample, add), 42 * p);
        assert_eq!(offset_of!(Buffer, lock), 3 * p);
        assert_eq!(offset_of!(Buffer, unlock), 4 * p);
        assert_eq!(offset_of!(Buffer, set_length), 6 * p);
        assert_eq!(YUY2.0, 0x3259_5559);
    }

    #[test]
    fn system_media_type_round_trips_without_opening_a_device() -> io::Result<()> {
        let _runtime = Runtime::start()?;
        let mut actual = Guid::default();
        // SAFETY: MF is active, MFCreateMediaType supplies one owned reference,
        // and all GUID arguments are valid until the calls return.
        unsafe {
            let media = Com::receive("MFCreateMediaType", |out| MFCreateMediaType(out))?;
            check("SetGUID", (media.v().set_guid)(media.0, &SUBTYPE, &YUY2))?;
            check(
                "GetGUID",
                (media.v().get_guid)(media.0, &SUBTYPE, &mut actual),
            )?;
        }
        assert!(actual == YUY2);
        Ok(())
    }

    fn spec(format: PixelFormat, fps: u32) -> VideoSpec {
        VideoSpec::new(2, 2, format, FrameRate::new(fps, 1).unwrap()).unwrap()
    }

    #[test]
    fn copies_a_real_media_foundation_sample_twice() -> io::Result<()> {
        let _runtime = Runtime::start()?;
        let bytes = [16u8, 128, 64, 128, 235, 128, 16, 128];
        let size = bytes.len() as u32;
        // SAFETY: both MF objects return an owned reference. The newly
        // allocated buffer provides at least size bytes until Unlock.
        let sample = unsafe {
            let sample = Com::receive("MFCreateSample", |out| MFCreateSample(out))?;
            let buf = Com::receive("MFCreateMemoryBuffer", |out| {
                MFCreateMemoryBuffer(size, out)
            })?;
            let mut data = null_mut();
            check(
                "Lock",
                (buf.v().lock)(buf.0, &mut data, null_mut(), null_mut()),
            )?;
            data.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            check("Unlock", (buf.v().unlock)(buf.0))?;
            check("SetCurrentLength", (buf.v().set_length)(buf.0, size))?;
            check("AddBuffer", (sample.v().add)(sample.0, buf.0))?;
            sample
        };
        for _ in 0..2 {
            let mut out = [0; 8];
            sample.copy(spec(PixelFormat::Yuyv, 30), 4, &mut out)?;
            assert_eq!(out, bytes);
        }
        Ok(())
    }

    #[test]
    fn selects_closest_rate_then_prefers_native_format() {
        let want = spec(PixelFormat::Yuyv, 30);
        let alt = spec(PixelFormat::Nv12, 30);
        let slow = spec(PixelFormat::Yuyv, 15);
        assert!(rank(want, want, false) < rank(alt, want, false));
        assert!(rank(alt, want, false) < rank(want, want, true));
        assert!(rank(want, want, true) < rank(slow, want, false));
    }

    #[test]
    fn copies_padded_and_bottom_up_rows_without_exposing_padding() {
        let input = [1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0];
        let mut out = [0; 8];
        let format = spec(PixelFormat::Yuyv, 30);
        unpack(format, 6, &input, &mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
        unpack(format, -6, &input, &mut out).unwrap();
        assert_eq!(out, [5, 6, 7, 8, 1, 2, 3, 4]);
        assert!(unpack(format, 6, &input[..11], &mut out).is_err());
        assert!(unpack(format, i32::MIN, &input, &mut out).is_err());
    }

    #[test]
    fn strips_chroma_padding_and_rejects_invalid_planar_layouts() {
        let input = [1, 2, 0, 0, 3, 4, 0, 0, 5, 6, 7, 0];
        let mut out = [0; 6];
        let planar = spec(PixelFormat::I420, 30);
        unpack(planar, 4, &input, &mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4, 5, 7]);
        assert!(unpack(planar, -4, &input, &mut out).is_err());
        assert!(unpack(planar, 3, &input, &mut out).is_err());
        unpack(spec(PixelFormat::Nv12, 30), 4, &input, &mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4, 5, 6]);
    }
}
