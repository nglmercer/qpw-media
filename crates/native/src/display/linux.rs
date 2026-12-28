//! Minimal local X11 client, including XWayland. Upload rows to a pixmap,
//! then copy the complete image to the window. Disconnect to free resources.
use std::env;
use std::fs::File;
use std::io::{self, Error, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

fn malformed() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid X11 server data")
}

fn display_number(value: &str) -> io::Result<u16> {
    value
        .strip_prefix(':')
        .or_else(|| value.strip_prefix("unix:"))
        .and_then(|s| s.strip_suffix(".0").unwrap_or(s).parse().ok())
        .ok_or_else(|| {
            Error::new(
                ErrorKind::Unsupported,
                "expected a local DISPLAY such as :0",
            )
        })
}

// Xauthority contains big-endian, length-prefixed records.
fn auth_field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?) as usize;
    let field = bytes.get(2..2 + len)?;
    *bytes = &bytes[2 + len..];
    Some(field)
}

fn cookie<'a>(mut bytes: &'a [u8], display: &[u8]) -> Option<&'a [u8]> {
    while !bytes.is_empty() {
        let family = u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?);
        bytes = &bytes[2..];
        let _address = auth_field(&mut bytes)?;
        let number = auth_field(&mut bytes)?;
        let name = auth_field(&mut bytes)?;
        let data = auth_field(&mut bytes)?;
        if matches!(family, 256 | 65535)
            && (number == display || number.is_empty())
            && name == b"MIT-MAGIC-COOKIE-1"
            && data.len() == 16
        {
            return Some(data);
        }
    }
    None
}

fn authority() -> io::Result<Vec<u8>> {
    let path = env::var_os("XAUTHORITY")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".Xauthority")));
    let mut bytes = Vec::new();
    if let Some(path) = path {
        match File::open(path) {
            Ok(file) => {
                file.take(1024 * 1024).read_to_end(&mut bytes)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(bytes)
}

fn take<'a>(data: &mut &'a [u8], count: usize) -> io::Result<&'a [u8]> {
    let (value, rest) = data.split_at_checked(count).ok_or_else(malformed)?;
    *data = rest;
    Ok(value)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

struct Screen {
    root: u32,
    base: u32,
    max_request: usize,
}

fn parse_setup(mut data: &[u8]) -> io::Result<Screen> {
    let setup = take(&mut data, 32)?;
    let base = u32_at(setup, 4);
    let mask = u32_at(setup, 8);
    let max_request = usize::from(u16_at(setup, 18)) * 4;
    if setup[20] == 0 || setup[22] != 0 || mask & 3 != 3 || base & mask != 0 {
        return Err(Error::new(ErrorKind::Unsupported, "unsupported X11 setup"));
    }
    take(
        &mut data,
        usize::from(u16_at(setup, 16)).next_multiple_of(4),
    )?;
    let formats = take(&mut data, usize::from(setup[21]) * 8)?;
    let screen = take(&mut data, 40)?;
    let visual = u32_at(screen, 32);
    let mut rgb = false;
    for _ in 0..screen[39] {
        let depth = take(&mut data, 8)?;
        for _ in 0..u16_at(depth, 2) {
            let v = take(&mut data, 24)?;
            if u32_at(v, 0) == visual
                && v[4] == 4
                && u32_at(v, 8) == 0xff0000
                && u32_at(v, 12) == 0xff00
                && u32_at(v, 16) == 0xff
            {
                rgb = true;
            }
        }
    }
    if !rgb || screen[38] != 24 || !formats.chunks_exact(8).any(|f| f[..2] == [24, 32]) {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "X11 needs a 24-bit TrueColor screen with 32-bit pixels",
        ));
    }
    Ok(Screen {
        root: u32_at(screen, 0),
        base,
        max_request,
    })
}

fn connect() -> io::Result<(UnixStream, Screen)> {
    let display = display_number(&env::var("DISPLAY").unwrap_or_default())?;
    let mut stream = UnixStream::connect(format!("/tmp/.X11-unix/X{display}"))?;
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let auth = authority()?;
    let key = cookie(&auth, display.to_string().as_bytes()).unwrap_or_default();
    let name = if key.is_empty() { 0 } else { 18 };
    stream.write_all(&[b'l', 0, 11, 0, 0, 0, name, 0, key.len() as u8, 0, 0, 0])?;
    if !key.is_empty() {
        stream.write_all(b"MIT-MAGIC-COOKIE-1\0\0")?;
        stream.write_all(key)?;
    }
    let mut reply = [0; 8];
    stream.read_exact(&mut reply)?;
    if reply[0] != 1 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "X11 server denied this display connection",
        ));
    }
    let mut bytes = vec![0; usize::from(u16_at(&reply, 6)) * 4];
    stream.read_exact(&mut bytes)?;
    Ok((stream, parse_setup(&bytes)?))
}

fn pair(lo: u16, hi: u16) -> u32 {
    u32::from(lo) | (u32::from(hi) << 16)
}
fn request(stream: &mut UnixStream, op: u8, arg: u8, words: &[u32], data: &[u8]) -> io::Result<()> {
    let mut header = [0u8; 40];
    let size = 4 * (1 + words.len());
    let total = (size + data.len()).div_ceil(4);
    header[..2].copy_from_slice(&[op, arg]);
    header[2..4].copy_from_slice(&(total as u16).to_le_bytes());
    for (dest, word) in header[4..].chunks_exact_mut(4).zip(words) {
        dest.copy_from_slice(&word.to_le_bytes());
    }
    stream.write_all(&header[..size])?;
    stream.write_all(data)?;
    stream.write_all(&[0; 3][..total * 4 - size - data.len()])
}
fn packet(stream: &mut UnixStream) -> io::Result<[u8; 32]> {
    let mut reply = [0; 32];
    stream.read_exact(&mut reply)?;
    if reply[0] == 0 {
        return Err(Error::other(format!(
            "X11 request {} failed with code {}",
            reply[10], reply[1]
        )));
    }
    Ok(reply)
}
fn atom(stream: &mut UnixStream, name: &[u8]) -> io::Result<u32> {
    request(stream, 16, 0, &[name.len() as u32], name)?;
    let reply = packet(stream)?;
    if reply[0] != 1 || u32_at(&reply, 4) != 0 {
        return Err(malformed());
    }
    Ok(u32_at(&reply, 8))
}
pub(super) struct Window {
    stream: UnixStream,
    window: u32,
    gc: u32,
    pixmap: u32,
    width: u16,
    height: u16,
    chunk_rows: usize,
    protocols: u32,
    delete: u32,
}

impl Window {
    pub(super) fn open(width: u16, height: u16) -> io::Result<Self> {
        let (mut stream, screen) = connect()?;
        let chunk_rows = screen.max_request.saturating_sub(24) / (4 * usize::from(width));
        if chunk_rows == 0 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "frame row exceeds X11 request limit",
            ));
        }
        let protocols = atom(&mut stream, b"WM_PROTOCOLS")?;
        let delete = atom(&mut stream, b"WM_DELETE_WINDOW")?;
        let (window, gc, pixmap) = (screen.base | 1, screen.base | 2, screen.base | 3);
        let dimensions = pair(width, height);
        // CreateWindow, WM_NAME, WM_PROTOCOLS, CreatePixmap, CreateGC and MapWindow.
        request(
            &mut stream,
            1,
            0,
            &[window, screen.root, 0, dimensions, 0, 0, 1 << 11, 1 << 17],
            &[],
        )?;
        let title = b"qpw-media";
        request(
            &mut stream,
            18,
            0,
            &[window, 39, 31, 8, title.len() as u32],
            title,
        )?;
        request(
            &mut stream,
            18,
            0,
            &[window, protocols, 4, 32, 1],
            &delete.to_le_bytes(),
        )?;
        request(&mut stream, 53, 24, &[pixmap, window, dimensions], &[])?;
        request(&mut stream, 55, 0, &[gc, window, 1 << 16, 0], &[])?;
        request(&mut stream, 8, 0, &[window], &[])?;
        let mut this = Self {
            stream,
            window,
            gc,
            pixmap,
            width,
            height,
            chunk_rows,
            protocols,
            delete,
        };
        if !this.sync()? {
            return Err(ErrorKind::BrokenPipe.into());
        }
        Ok(this)
    }
    // A GetInputFocus round trip bounds in-flight frames and collects errors.
    fn sync(&mut self) -> io::Result<bool> {
        request(&mut self.stream, 43, 0, &[], &[])?;
        loop {
            let msg = packet(&mut self.stream)?;
            match msg[0] & 0x7f {
                1 if u32_at(&msg, 4) == 0 => return Ok(true),
                17 if u32_at(&msg, 8) == self.window => return Ok(false),
                33 if u32_at(&msg, 4) == self.window
                    && u32_at(&msg, 8) == self.protocols
                    && u32_at(&msg, 12) == self.delete =>
                {
                    return Ok(false)
                }
                1 | 35 => return Err(malformed()),
                _ => {}
            }
        }
    }
    pub(super) fn show(&mut self, pixels: &[u8]) -> io::Result<bool> {
        let row = usize::from(self.width) * 4;
        for (index, chunk) in pixels.chunks(self.chunk_rows * row).enumerate() {
            let y = (index * self.chunk_rows) as u16;
            request(
                &mut self.stream,
                72,
                2,
                &[
                    self.pixmap,
                    self.gc,
                    pair(self.width, (chunk.len() / row) as u16),
                    pair(0, y),
                    24 << 8,
                ],
                chunk,
            )?;
        }
        request(
            &mut self.stream,
            62,
            0,
            &[
                self.pixmap,
                self.window,
                self.gc,
                0,
                0,
                pair(self.width, self.height),
            ],
            &[],
        )?;
        self.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_displays_only() {
        assert_eq!(display_number(":11.0").unwrap(), 11);
        assert_eq!(display_number("unix:1").unwrap(), 1);
        for value in ["server:1", ":1.1", ":", "../../", ":0/other"] {
            assert!(display_number(value).is_err());
        }
    }

    #[test]
    fn malformed_setup_and_truncated_authority_fail_cleanly() {
        let mut record = b"\x01\x00\0\0\0\x01".to_vec();
        record.extend_from_slice(b"1\0\x12MIT-MAGIC-COOKIE-1\0\x10");
        record.extend_from_slice(&[5; 16]);
        for n in 0..record.len() {
            assert!(cookie(&record[..n], b"1").is_none());
        }
        assert_eq!(cookie(&record, b"1"), Some(&[5u8; 16][..]));
        assert!(cookie(&record, b"2").is_none());
        for n in 0..128 {
            assert!(parse_setup(&vec![0; n]).is_err());
            assert!(parse_setup(&vec![255; n]).is_err());
        }
    }
}

#[test]
#[ignore = "requires a local X11 server or Xvfb"]
fn present_and_read_back() -> io::Result<()> {
    let mut window = Window::open(640, 480)?;
    let mut pixels = vec![0u8; 640 * 480 * 4];
    for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        pixel.copy_from_slice(&[i as u8, (i / 640) as u8, 101, 255]);
    }
    for _ in 0..4 {
        assert!(window.show(&pixels)?);
    }
    request(
        &mut window.stream,
        73,
        2,
        &[window.window, pair(639, 479), pair(1, 1), u32::MAX],
        &[],
    )?;
    let reply = packet(&mut window.stream)?;
    assert_eq!(reply[0], 1);
    assert_eq!(u32_at(&reply, 4), 1);
    let mut pixel = [0; 4];
    window.stream.read_exact(&mut pixel)?;
    assert_eq!(pixel[..3], [255, 223, 101]);
    Ok(())
}
