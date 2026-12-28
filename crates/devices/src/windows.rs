//! The only native imports in this workspace. Keep the boundary limited to
//! reading interface paths and names. No COM apartment or device handles.
use crate::{Device, Kind};
use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, ptr};

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

// mmdeviceapi.h (DEVINTERFACE_AUDIO_CAPTURE / RENDER), ks.h (KSCATEGORY_VIDEO_CAMERA).
const CAPTURE: Guid = Guid(
    0x2eef81be,
    0x33fa,
    0x4800,
    [0x96, 0x70, 0x1c, 0xd4, 0x74, 0x97, 0x2c, 0x3f],
);
const RENDER: Guid = Guid(
    0xe6327cad,
    0xdcec,
    0x4949,
    [0xae, 0x8a, 0x99, 0x1e, 0x97, 0x6a, 0x79, 0xd2],
);
const CAMERA: Guid = Guid(
    0xe5323777,
    0xf976,
    0x4f5b,
    [0x9b, 0x55, 0xb9, 0x46, 0x99, 0xc4, 0x6e, 0x44],
);

#[repr(C)]
struct PropertyKey(Guid, u32);

// devpkey.h, DEVPKEY_DeviceInterface_FriendlyName
const FRIENDLY_NAME: PropertyKey = PropertyKey(
    Guid(
        0x026e516e,
        0xb814,
        0x414b,
        [0x83, 0xcd, 0x85, 0x6d, 0x6f, 0xef, 0x48, 0x22],
    ),
    2,
);
const DEVPROP_TYPE_STRING: u32 = 0x12;
const CR_BUFFER_SMALL: u32 = 0x1a;

#[link(name = "cfgmgr32")]
unsafe extern "system" {
    fn CM_Get_Device_Interface_List_SizeW(
        length: *mut u32,
        class: *mut Guid,
        device: *mut u16,
        flags: u32,
    ) -> u32;
    fn CM_Get_Device_Interface_ListW(
        class: *mut Guid,
        device: *mut u16,
        buffer: *mut u16,
        length: u32,
        flags: u32,
    ) -> u32;
    fn CM_Get_Device_Interface_PropertyW(
        path: *const u16,
        key: *const PropertyKey,
        property_type: *mut u32,
        buffer: *mut u8,
        size: *mut u32,
        flags: u32,
    ) -> u32;
}

pub(super) fn list(kind: Kind) -> io::Result<Vec<Device>> {
    let mut class = match kind {
        Kind::AudioInput => CAPTURE,
        Kind::AudioOutput => RENDER,
        Kind::Video => CAMERA,
    };

    // A hotplug may invalidate the size before the second call.
    for _ in 0..3 {
        let mut count = 0;
        // SAFETY: Valid GUID and count pointers. Null selects all present interfaces.
        let status = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut count, &mut class, ptr::null_mut(), 0)
        };
        check(status)?;
        if count < 2 {
            return Ok(Vec::new());
        }
        // Bound the control-thread allocation to 8 MiB per enumeration.
        if count > 4 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device interface list too large",
            ));
        }
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(count as usize)
            .map_err(io::Error::other)?;
        buffer.resize(count as usize, 0u16);
        // SAFETY: The requested length and initialized buffer are in UTF-16 units.
        let status = unsafe {
            CM_Get_Device_Interface_ListW(
                &mut class,
                ptr::null_mut(),
                buffer.as_mut_ptr(),
                count,
                0,
            )
        };
        if status == CR_BUFFER_SMALL {
            continue;
        }
        check(status)?;
        return paths(&buffer)
            .map(|path| {
                let path = path?;
                let name = friendly_name(path);
                let path = OsString::from_wide(&path[..path.len() - 1]);
                Ok(Device {
                    name: name.unwrap_or_else(|| path.to_string_lossy().into_owned()),
                    path,
                })
            })
            .collect();
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "device list changed during enumeration",
    ))
}

fn check(status: u32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Configuration Manager returned {status:#x}"
        )))
    }
}

fn paths(buffer: &[u16]) -> impl Iterator<Item = io::Result<&[u16]>> {
    buffer
        .split_inclusive(|&unit| unit == 0)
        .take_while(|path| *path != [0])
        .map(|path| {
            if path.last() == Some(&0) {
                Ok(path)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unterminated device interface path",
                ))
            }
        })
}

fn friendly_name(path: &[u16]) -> Option<String> {
    if path.last() != Some(&0) {
        return None;
    }
    let mut value = [0u16; 512];
    let mut bytes = size_of_val(&value) as u32;
    let mut kind = 0;
    // SAFETY: The path ends in NUL. The writable property buffer size is in
    // bytes, and all argument storage lives until this synchronous call returns.
    let status = unsafe {
        CM_Get_Device_Interface_PropertyW(
            path.as_ptr(),
            &FRIENDLY_NAME,
            &mut kind,
            value.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    if status != 0 || kind != DEVPROP_TYPE_STRING || bytes % 2 != 0 {
        return None;
    }
    let text = value.get(..bytes as usize / 2)?.strip_suffix(&[0])?;
    (!text.is_empty()).then(|| String::from_utf16_lossy(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_paths_keep_their_nul_and_stop_at_the_first_empty_string() {
        let list = [65, 0, 66, 67, 0, 0, 99];
        let result = paths(&list).collect::<io::Result<Vec<_>>>().unwrap();
        assert_eq!(result, [&list[..2], &list[2..5]]);
        assert!(paths(&[65, 66]).next().unwrap().is_err());
        assert_eq!(paths(&[0]).count(), 0);
    }
}
