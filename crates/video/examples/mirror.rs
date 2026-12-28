//! Mirror a progressive I420 stream horizontally, reusing two frame buffers.
use qpw_video::{y4m, Frame, Transform};
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, BufWriter};

fn main() -> Result<(), Box<dyn Error>> {
    let paths: Vec<_> = std::env::args_os().skip(1).collect();
    let [source, destination] = paths.as_slice() else {
        return Err("usage: mirror input.y4m output.y4m".into());
    };
    let mut reader = y4m::Reader::new(BufReader::new(File::open(source)?))?;
    let spec = reader.spec();
    let mut writer = y4m::Writer::new(BufWriter::new(File::create_new(destination)?), spec)?;
    let transform = Transform {
        flip_x: true,
        ..Transform::default()
    };
    let mut input = vec![0; spec.frame_bytes()];
    let mut output = vec![0; spec.frame_bytes()];
    while reader.read_frame(&mut input)? {
        transform.apply(Frame::new(spec, &input)?, spec, &mut output)?;
        writer.write_frame(Frame::new(spec, &output)?)?;
    }
    writer.flush()?;
    Ok(())
}
