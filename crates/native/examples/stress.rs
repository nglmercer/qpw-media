//! Repeatable synthetic workload. No device discovery, windows or file I/O.
use qpw_audio::AudioFormat;
use qpw_dsp::{Biquad, Filter};
use qpw_native::clock::thread_cpu_time;
use qpw_router::{Matrix, Target};
use qpw_video::{FrameBuffer, FrameRate, PixelFormat, VideoSpec};
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn measure(
    name: &str,
    n: usize,
    budget: Duration,
    mut cycle: impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    let mut samples = Vec::with_capacity(n);
    let before = thread_cpu_time();
    for i in 0..n {
        let start = Instant::now();
        cycle(i)?;
        samples.push(start.elapsed());
    }
    let cpu = before
        .zip(thread_cpu_time())
        .map(|(a, b)| b.saturating_sub(a));
    samples.sort_unstable();
    let misses = samples.iter().filter(|&&t| t > budget).count();
    println!(
        "{name} cycles={n} p50={:?} p99={:?} max={:?} over_budget={misses} thread_cpu={cpu:?}",
        samples[n / 2],
        samples[n * 99 / 100],
        samples[n - 1]
    );
    Ok(())
}
fn main() -> Result<()> {
    let n = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(2000);
    if !(100..=1_000_000).contains(&n) {
        return Err("choose 100 to 1000000 cycles".into());
    }
    let stereo = AudioFormat::new(48000, 2)?;
    let mut matrix = Matrix::new(480)?;
    let targets = [stereo, AudioFormat::new(44100, 1)?].map(|format| Target {
        output: matrix.add_output(format),
        gain: 0.125,
    });
    let mut sources = Vec::new();
    for i in 0..8 {
        let id = matrix.add_branch(stereo, &targets)?;
        let eq = Biquad::new(stereo, Filter::Peak { gain_db: 3.0 }, 1200.0, 0.8)?;
        sources.push((id, eq, [i as f32 * 0.01; 960]));
    }
    measure(
        "8 stereo inputs, EQ, 2 outputs",
        n,
        Duration::from_millis(10),
        |i| {
            matrix.begin();
            matrix.set_fill(1, (i % 100) as f64 / 100.0)?;
            for (id, eq, input) in &mut sources {
                let mut block = *input;
                eq.process(&mut block)?;
                let stats = matrix.send(*id, &block)?;
                assert_eq!(stats.input_drops + stats.output_drops, 0);
            }
            for out in 0..2 {
                assert!(!black_box(matrix.output(out).unwrap()).is_empty());
            }
            Ok(())
        },
    )?;
    let fps = FrameRate::new(30, 1)?;
    let make = |w, h| -> Result<_> {
        let spec = VideoSpec::new(w, h, PixelFormat::Rgba, fps)?;
        Ok(FrameBuffer::new(spec, vec![128; spec.frame_bytes()])?)
    };
    let mut canvas = make(1920, 1080)?;
    let layer = make(640, 360)?;
    measure(
        "RGBA 640x360 over 1080p",
        n / 10,
        Duration::from_secs_f64(1.0 / 30.0),
        |i| {
            canvas.composite(layer.frame(), (i % 1280) as i32, 100, 160)?;
            black_box(canvas.bytes());
            Ok(())
        },
    )
}
