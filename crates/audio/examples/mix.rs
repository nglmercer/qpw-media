//! Mix two mono or stereo WAVs at a common sample rate, preserving the longer tail.
use qpw_audio::{pcm::PcmFormat, wav, AudioFormat, Route, Router};
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, BufWriter};

fn main() -> Result<(), Box<dyn Error>> {
    let paths: Vec<_> = std::env::args_os().skip(1).collect();
    let [left, right, destination] = paths.as_slice() else {
        return Err("usage: mix first.wav second.wav output.wav".into());
    };
    let mut a = wav::Reader::new(BufReader::new(File::open(left)?))?;
    let mut b = wav::Reader::new(BufReader::new(File::open(right)?))?;
    let formats = [a.format(), b.format()];
    if formats.iter().any(|f| f.channels() > 2) {
        return Err("expected mono or stereo WAV inputs".into());
    }
    let stereo = AudioFormat::new(formats[0].sample_rate(), 2)?;
    let routes = [
        Route::new(0, 0).with_gain(0.5),
        Route::new(1, 0).with_gain(0.5),
    ];
    let mut router = Router::new(&formats, &[stereo], &routes)?;
    let total = a.remaining_frames().max(b.remaining_frames());
    let output = BufWriter::new(File::create_new(destination)?);
    let mut writer = wav::Writer::new(output, stereo, PcmFormat::I16Le, total)?;

    const FRAMES: usize = 512;
    let [na, nb] = formats.map(|f| usize::from(f.channels()));
    let mut first = vec![0.0; FRAMES * na];
    let mut second = vec![0.0; FRAMES * nb];
    let mut mix = [0.0; FRAMES * 2];
    loop {
        let fa = a.read_frames(&mut first)?;
        let fb = b.read_frames(&mut second)?;
        let frames = fa.max(fb);
        if frames == 0 {
            break;
        }
        let block = &mut mix[..frames * 2];
        router.process(&[&first[..fa * na], &second[..fb * nb]], &mut [block])?;
        writer.write_frames(block)?;
    }
    writer.finish()?;
    Ok(())
}
