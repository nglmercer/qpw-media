//! Native user32 window and a top-down, opaque 32-bit GDI bitmap.
use std::{ffi::c_void, io, ptr};

type Handle = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
#[derive(Default)]
struct Msg {
    window: Handle,
    code: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[repr(C)]
#[derive(Default)]
struct Bitmap {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    compression: u32,
    bytes: u32,
    resolution: [i32; 2],
    colors: u32,
    important: u32,
    palette: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        params: Handle,
    ) -> Handle;
    fn AdjustWindowRect(rect: *mut Rect, style: u32, menu: i32) -> i32;
    fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn DestroyWindow(window: Handle) -> i32;
    fn IsWindow(window: Handle) -> i32;
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
    fn PeekMessageW(msg: *mut Msg, window: Handle, min: u32, max: u32, remove: u32) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn StretchDIBits(
        dc: Handle,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
        pixels: *const u8,
        info: *const Bitmap,
        usage: u32,
        operation: u32,
    ) -> i32;
    #[cfg(test)]
    fn GetPixel(dc: Handle, x: i32, y: i32) -> u32;
}

pub(super) struct Window {
    handle: Handle,
    bitmap: Bitmap,
}

impl Window {
    pub(super) fn open(width: u16, height: u16) -> io::Result<Self> {
        let class: Vec<_> = "STATIC\0".encode_utf16().collect();
        let name: Vec<_> = "qpw-media\0".encode_utf16().collect();
        let style = 0x10cf0000; // WS_VISIBLE | WS_OVERLAPPEDWINDOW
        let bitmap = Bitmap {
            size: 40,
            width: i32::from(width),
            height: -i32::from(height),
            planes: 1,
            bits: 32,
            ..Default::default()
        };
        let mut rect = Rect {
            right: bitmap.width,
            bottom: -bitmap.height,
            ..Default::default()
        };
        let null = ptr::null_mut();
        // SAFETY: Rect is writable. The system class and title are NUL-terminated,
        // and all optional handles and the user-data pointer are null.
        let handle = unsafe {
            if AdjustWindowRect(&mut rect, style, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
            CreateWindowExW(
                0,
                class.as_ptr(),
                name.as_ptr(),
                style,
                i32::MIN,
                i32::MIN,
                rect.right - rect.left,
                rect.bottom - rect.top,
                null,
                null,
                null,
                null,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle, bitmap })
    }

    pub(super) fn show(&mut self, pixels: &[u8]) -> io::Result<bool> {
        let bitmap = &self.bitmap;
        if pixels.len() != bitmap.width as usize * (-bitmap.height) as usize * 4 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut msg = Msg::default();
        let mut rect = Rect::default();
        // SAFETY: The window stays on its creating thread. Dispatch only messages
        // obtained for this window. Recheck its lifetime before acquiring a DC.
        unsafe {
            while PeekMessageW(&mut msg, self.handle, 0, 0, 1) != 0 {
                if msg.code == 0x10 || (msg.code == 0x100 && msg.wparam == 27) {
                    DestroyWindow(self.handle);
                    self.handle = ptr::null_mut();
                    return Ok(false);
                }
                DispatchMessageW(&msg);
                if IsWindow(self.handle) == 0 {
                    self.handle = ptr::null_mut();
                    return Ok(false);
                }
            }
            if GetClientRect(self.handle, &mut rect) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if rect.right == 0 || rect.bottom == 0 {
            return Ok(true);
        }
        // SAFETY: The buffer length was checked against the 32-bit bitmap.
        // StretchDIBits reads it synchronously. The DC is released even on error.
        let lines = unsafe {
            let dc = GetDC(self.handle);
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let count = StretchDIBits(
                dc,
                0,
                0,
                rect.right,
                rect.bottom,
                0,
                0,
                bitmap.width,
                -bitmap.height,
                pixels.as_ptr(),
                bitmap,
                0,
                0x00cc0020,
            );
            ReleaseDC(self.handle, dc);
            count
        };
        if lines <= 0 {
            return Err(io::Error::other("GDI failed to present frame"));
        }
        Ok(true)
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: The window is owned by this thread and has not been closed.
            unsafe {
                DestroyWindow(self.handle);
            }
        }
    }
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn present_and_read_back() -> io::Result<()> {
    let mut window = Window::open(640, 480)?;
    let pixels = [30, 80, 200, 255].repeat(640 * 480);
    for _ in 0..4 {
        assert!(window.show(&pixels)?);
    }
    // SAFETY: Query one pixel of our own live window and release the borrowed DC.
    let color = unsafe {
        let dc = GetDC(window.handle);
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = GetPixel(dc, 20, 20);
        ReleaseDC(window.handle, dc);
        result
    };
    assert_eq!(color, 0x001e50c8);
    Ok(())
}
