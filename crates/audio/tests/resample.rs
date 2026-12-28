use qpw_audio::{
    resample::{LinearResampler, ResampleError},
    AudioFormat,
};

fn stereo(input: u32, output: u32) -> LinearResampler {
    LinearResampler::new(
        AudioFormat::new(input, 2).unwrap(),
        AudioFormat::new(output, 2).unwrap(),
    )
    .unwrap()
}

#[test]
fn split_intervals_preserve_channels_and_drain_held_frame() {
    let mut r = stereo(2, 4);
    let mut out = [42.0; 10];
    assert_eq!(r.process(&[0.0, 1.0], &mut out).unwrap(), 1);
    assert_eq!(r.process(&[], &mut out[2..]).unwrap(), 0);
    assert_eq!(r.process(&[1.0, -1.0], &mut out[2..]).unwrap(), 2);
    assert_eq!(r.drain(&mut out[6..]).unwrap(), 1);
    assert_eq!(r.drain(&mut []).unwrap(), 0);
    assert_eq!(out, [0.0, 1.0, 0.5, 0.0, 1.0, -1.0, 1.0, -1.0, 42.0, 42.0]);
}

#[test]
fn fractional_rates_stay_on_the_same_timeline_across_blocks() {
    let frames: usize = 48_001;
    let input: Vec<_> = (0..frames).flat_map(|i| [i as f32, -(i as f32)]).collect();
    for (src, dst) in [(48_000, 44_100), (44_100, 48_000), (48_000, 16_000), (1, 1)] {
        let expected = (frames * dst).div_ceil(src);
        let mut r = stereo(src as u32, dst as u32);
        let mut whole = vec![0.0; 2 * expected];
        let n = r.process(&input, &mut whole).unwrap();
        assert_eq!(n + r.drain(&mut whole[2 * n..]).unwrap(), expected);
        for (k, pair) in whole.chunks_exact(2).enumerate() {
            let t = ((k * src) as f64 / dst as f64).min((frames - 1) as f64) as f32;
            assert_eq!(pair, [t, -t]);
        }
        for block in [1, 31, 128, 1024] {
            let mut split = vec![f32::NAN; whole.len()];
            let mut written = 0;
            for chunk in input.chunks(2 * block) {
                let n = r.output_frames(chunk.len() / 2).unwrap();
                let out = &mut split[2 * written..2 * (written + n)];
                assert_eq!(r.process(chunk, out).unwrap(), n);
                written += n;
            }
            assert_eq!(
                written + r.drain(&mut split[2 * written..]).unwrap(),
                expected
            );
            assert_eq!(split, whole);
        }
    }
}

#[test]
fn invalid_buffers_preserve_phase_and_output() {
    let mut r = stereo(1, 3);
    let mut output = [99.0; 6];
    assert_eq!(
        r.process(&[0.0], &mut output),
        Err(ResampleError::IncompleteFrame)
    );
    assert_eq!(
        r.process(&[0.0, 1.0], &mut output[..3]),
        Err(ResampleError::IncompleteFrame)
    );
    r.process(&[0.0, 1.0], &mut [0.0; 2]).unwrap();
    assert_eq!(
        r.process(&[3.0, 4.0], &mut output[..4]),
        Err(ResampleError::OutputTooShort {
            needed: 3,
            available: 2
        })
    );
    assert!(r.drain(&mut output[..2]).is_err());
    assert_eq!(output, [99.0; 6]);
    assert_eq!(r.process(&[3.0, 4.0], &mut output).unwrap(), 3);
    assert_eq!(output, [1.0, 2.0, 2.0, 3.0, 3.0, 4.0]);
}

#[test]
fn reset_nonfinite_and_extreme_values() {
    let mut r = stereo(1, 2);
    let mut out = [0.0; 4];
    r.process(&[1.0, 2.0], &mut out).unwrap();
    r.reset();
    assert_eq!(r.drain_frames(), 0);
    assert_eq!(r.process(&[f32::NAN, f32::INFINITY], &mut out).unwrap(), 1);
    assert_eq!(out[..2], [0.0, 0.0]);
    r.process(&[f32::MAX, -f32::MAX], &mut out).unwrap();
    r.process(&[-f32::MAX, f32::MAX], &mut out).unwrap();
    assert_eq!(out, [0.0, 0.0, -f32::MAX, f32::MAX]);
}

#[test]
fn rejects_mismatched_channels_and_prediction_overflow() {
    let mono = AudioFormat::new(48_000, 1).unwrap();
    let pair = AudioFormat::new(48_000, 2).unwrap();
    assert_eq!(
        LinearResampler::new(mono, pair).unwrap_err(),
        ResampleError::ChannelMismatch
    );
    assert_eq!(
        stereo(1, 768_000).output_frames(usize::MAX),
        Err(ResampleError::OutputTooLarge)
    );
}
