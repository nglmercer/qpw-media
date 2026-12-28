//! Explicit stream examples. No devices are opened without a subcommand.
use qpw_audio::{pcm::PcmFormat, wav, AudioFormat};
use qpw_native::{
    audio::{Capture, Playback},
    camera::Camera,
    display::Display,
};
use qpw_video::{y4m, Frame, FrameRate, PixelFormat, VideoSpec};
use std::{
    error::Error,
    ffi::OsStr,
    fs::File,
    io::{BufReader, BufWriter},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let device = args.get(2).map(|s| s.as_os_str());
    match (args.first().and_then(|s| s.to_str()), args.len()) {
        (Some("pattern"), 1) => pattern(),
        (Some("play-video"), 2) => play_video(&args[1]),
        (Some("camera"), 1 | 2) => preview(args.get(1).map(|s| s.as_os_str())),
        (Some("play-audio"), 2 | 3) => play_audio(&args[1],device),
        (Some("record-mono"), 2 | 3) => record(&args[1],device,1),
        (Some("record-stereo"), 2 | 3) => record(&args[1],device,2),
        _ => Err("expected pattern | play-video FILE.y4m | camera [DEVICE] | play-audio FILE.wav [DEVICE] | record-mono FILE.wav [DEVICE] | record-stereo FILE.wav [DEVICE]".into())
    }
}

// The display presents immediately. Schedule file frames from a common origin
// so fractional frame periods accumulate without rounding each sleep.
fn wait_for(start: Instant, index: u64, rate: FrameRate) {
    let due = Duration::from_secs_f64(
        index as f64 * f64::from(rate.denominator()) / f64::from(rate.numerator()),
    );
    if let Some(wait) = due.checked_sub(start.elapsed()) {
        thread::sleep(wait);
    }
}

fn pattern() -> Result<()> {
    let fps = FrameRate::new(30, 1)?;
    let spec = VideoSpec::new(640, 360, PixelFormat::Bgrx, fps)?;
    let mut screen = Display::open(spec)?;
    let mut data = vec![0; spec.frame_bytes()];
    let start = Instant::now();
    for n in 0..90 {
        for (i, pixel) in data.chunks_exact_mut(4).enumerate() {
            let x = i % 640;
            let y = i / 640;
            let stripe = (x + n * 7) % 640 < 16;
            pixel.copy_from_slice(if stripe {
                &[255, 255, 255, 0]
            } else if x < 320 {
                &[192, 110, 27, 0]
            } else if y < 180 {
                &[76, 160, 212, 0]
            } else {
                &[91, 45, 107, 0]
            });
        }
        wait_for(start, n as u64, fps);
        if !screen.show(Frame::new(spec, &data)?)? {
            break;
        }
    }
    Ok(())
}

fn play_video(path: &OsStr) -> Result<()> {
    let mut reader = y4m::Reader::new(BufReader::new(File::open(path)?))?;
    let spec = reader.spec();
    if spec.fps().numerator() < spec.fps().denominator() {
        return Err("the player requires at least one frame per second".into());
    }
    let mut screen = Display::open(spec)?;
    let mut data = vec![0; spec.frame_bytes()];
    let start = Instant::now();
    let mut index = 0;
    while reader.read_frame(&mut data)? {
        wait_for(start, index, spec.fps());
        if !screen.show(Frame::new(spec, &data)?)? {
            return Ok(());
        }
        index += 1;
    }
    wait_for(start, index, spec.fps());
    Ok(())
}

fn preview(device: Option<&OsStr>) -> Result<()> {
    let request = VideoSpec::new(640, 480, PixelFormat::Yuyv, FrameRate::new(30, 1)?)?;
    let mut camera = Camera::open(device, request)?;
    let spec = camera.spec();
    eprintln!("Camera {spec:?}");
    let mut screen = Display::open(spec)?;
    let mut data = vec![0; spec.frame_bytes()];
    loop {
        camera.read(&mut data)?;
        if !screen.show(Frame::new(spec, &data)?)? {
            return Ok(());
        }
    }
}

fn record(path: &OsStr, device: Option<&OsStr>, channels: u16) -> Result<()> {
    let format = AudioFormat::new(48_000, channels)?;
    let mut mic = Capture::open(device, format, 480)?;
    let file = BufWriter::new(File::create_new(path)?);
    let mut writer = wav::Writer::new(file, format, PcmFormat::I16Le, 5 * 48_000)?;
    let mut samples = vec![0.0; 480 * usize::from(channels)];
    for _ in 0..500 {
        mic.read(&mut samples)?;
        writer.write_frames(&samples)?;
    }
    writer.finish()?;
    Ok(())
}

fn play_audio(path: &OsStr, device: Option<&OsStr>) -> Result<()> {
    let mut reader = wav::Reader::new(BufReader::new(File::open(path)?))?;
    let format = reader.format();
    let frames = (format.sample_rate() as usize / 100).max(1);
    let mut sink = Playback::open(device, format, frames)?;
    let channels = usize::from(format.channels());
    let mut samples = vec![0.0; frames * channels];
    while reader.remaining_frames() > 0 {
        let count = reader.read_frames(&mut samples)?;
        samples[count * channels..].fill(0.0);
        sink.write(&samples)?;
    }
    sink.drain()?;
    Ok(())
}
