//! Replace only the device inventory. The production audio module still
//! negotiates its format, transfers data, handles errors and drains playback.
extern crate self as qpw_devices;
#[path = "../../crates/native/src/lib.rs"]
pub mod native;

use native::audio::{Capture, Playback};
use qpw_audio::AudioFormat;
use std::{ffi::OsString, io};

pub enum Kind {
    AudioInput,
    AudioOutput,
}

pub struct Device {
    pub path: OsString,
}

pub fn list(_: Kind) -> io::Result<Vec<Device>> {
    Ok(vec![Device {
        path: "/dev/null".into(),
    }])
}

unsafe extern "C" {
    fn verify_audio();
}

fn main() -> io::Result<()> {
    let format = AudioFormat::new(48_000, 2).unwrap();
    let mut capture = Capture::open(None, format, 480)?;
    let mut playback = Playback::open(None, format, 480)?;
    let mut samples = [0.0; 960];
    assert!(capture.read(&mut samples[1..]).is_err());
    assert!(playback.write(&samples[1..]).is_err());

    for block in 0..100 {
        capture.read(&mut samples)?;
        for (offset, &sample) in samples.iter().enumerate() {
            let expected = (block * samples.len() + offset) as i16;
            assert_eq!(sample, f32::from(expected) / 32768.0);
        }
        playback.write(&samples)?;
        if block == 50 {
            playback.drain()?;
        }
    }
    playback.drain()?;
    playback.drain()?; // No pending frames.
    drop(capture);
    drop(playback);
    // SAFETY: The C test owns the counters and both streams have stopped.
    unsafe { verify_audio() };
    println!("ALSA simulation passed (48,000 stereo frames, short transfers, recovery and drain)");
    Ok(())
}
