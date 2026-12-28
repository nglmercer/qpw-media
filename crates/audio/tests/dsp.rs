use qpw_audio::dsp::{apply_gain, mix_into, sanitize, ChannelMap};
use qpw_audio::resample::{Converted, VariableResampler};

#[test]
fn explicit_source_cleanup_preserves_headroom_and_signed_zero() {
    let mut signal = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, 2.0, -1.25];
    sanitize(&mut signal);
    assert_eq!(signal, [0.0, 0.0, 0.0, 0.0, 2.0, -1.25]);
    assert_eq!(signal[3].to_bits(), (-0.0f32).to_bits());
    apply_gain(&mut signal, -2.0);
    assert_eq!(&signal[4..], &[-4.0, 2.5]);
    let mut raw = [f32::NAN, f32::MAX];
    apply_gain(&mut raw, 2.0);
    assert!(raw[0].is_nan());
    assert!(raw[1].is_infinite());
}

#[test]
fn fan_in_is_additive_and_each_signal_has_an_independent_length_and_gain() {
    let first = [1.0, 0.5, 3.0];
    let mut mix = [0.0; 4];
    assert_eq!(mix_into(&first, &mut mix, 2.0), 3);
    assert_eq!(mix, [2.0, 1.0, 6.0, 0.0]);
    assert_eq!(mix_into(&[1.0; 6], &mut mix, -0.5), 4);
    assert_eq!(mix, [1.5, 0.5, 5.5, -0.5]);
    assert_eq!(mix_into(&first, &mut mix[..1], 1.0), 1);
    assert_eq!(mix, [2.5, 0.5, 5.5, -0.5]);
}

#[test]
fn remapping_handles_uneven_frames_and_keeps_the_unused_tail() {
    let input = [1.0, 2.0, 3.0, 4.0, 5.0];
    let mut dst = [99.0; 7];
    for (from, to, expected) in [
        (2, 2, [1.0, 2.0, 3.0, 4.0, 99.0, 99.0, 99.0]),
        (2, 3, [1.0, 2.0, 0.0, 3.0, 4.0, 0.0, 99.0]),
        (1, 3, [1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 99.0]),
        (2, 1, [1.5, 3.5, 99.0, 99.0, 99.0, 99.0, 99.0]),
    ] {
        dst.fill(99.0);
        let mapped = ChannelMap::between(from, to).apply(&input, from, &mut dst, to);
        assert_eq!(mapped, 2);
        assert_eq!(dst, expected);
    }
    assert_eq!(ChannelMap::between(3, 2).apply(&input, 3, &mut dst, 2), 1);
    assert_eq!(ChannelMap::between(0, 2).apply(&input, 0, &mut dst, 2), 0);
    assert_eq!(ChannelMap::between(2, 0).apply(&input, 2, &mut dst, 0), 0);
    assert_eq!(dst, [1.0, 2.0, 99.0, 99.0, 99.0, 99.0, 99.0]);
}

#[test]
fn equal_rate_copy_preserves_bits_and_has_no_pending_frame() {
    let mut converter = VariableResampler::new(48_000, 48_000, 2);
    let input = [0.0, -0.0, f32::NAN, 2.0, -1.0];
    let mut output = [8.0; 5];
    let result = converter.process_or_copy(&input, &mut output);
    assert_eq!(
        result,
        Converted {
            consumed: 2,
            produced: 2
        }
    );
    assert_eq!(
        output.map(f32::to_bits),
        [0.0, -0.0, f32::NAN, 2.0, 8.0].map(f32::to_bits)
    );
    assert_eq!(converter.process(&input, &mut output).produced, 1);
}

#[test]
fn changing_the_drift_retains_subframe_timing_until_reset() {
    let mut converter = VariableResampler::new(48_000, 48_000, 1);
    converter.set_drift(1.0);
    assert_eq!(converter.drift_ppm(), 200.0);
    let mut out = [0.0];
    let first = converter.process_or_copy(&[0.0, 1.0], &mut out);
    assert_eq!(
        first,
        Converted {
            consumed: 1,
            produced: 1
        }
    );
    converter.set_drift(-1.0);
    assert_eq!(converter.drift_ppm(), -200.0);
    converter.process_or_copy(&[1.0, 2.0], &mut out);
    assert_eq!(out, [1.0002]);
    // After a further reduced step the next point lies at 0.9998.
    let pending = converter.process(&[2.0, 3.0], &mut out);
    assert_eq!(pending.consumed, 0);
    converter.reset();
    assert_eq!(converter.drift_ppm(), -200.0);
    converter.process(&[7.0, 8.0], &mut out);
    assert_eq!(out, [7.0]);
    converter.set_drift(0.0);
    assert!(converter.is_passthrough());
}

#[test]
fn decimation_may_skip_entire_input_blocks_without_emitting_a_sample() {
    let mut converter = VariableResampler::new(48_000, 8_000, 1);
    let mut out = [-1.0; 2];
    for i in 0..4 {
        let first = (2 * i) as f32;
        let result = converter.process(&[first, first + 1.0], &mut out);
        assert_eq!(result.consumed, 2);
        assert_eq!(result.produced, usize::from(i % 3 == 0));
        assert_eq!(out, [if i == 3 { 6.0 } else { 0.0 }, -1.0]);
    }
}

#[test]
fn fractional_rate_and_small_output_slices_preserve_the_stereo_timeline() {
    let mut converter = VariableResampler::new(44_100, 48_000, 2);
    let input: Vec<_> = (0..129).flat_map(|n| [n as f32, -(n as f32)]).collect();
    let mut staged = Vec::new();
    let mut frames = 0;
    for chunk in input.chunks(14) {
        staged.extend_from_slice(chunk);
        loop {
            let mut output = [99.0; 7];
            let result = converter.process(&staged, &mut output);
            staged.drain(..result.consumed * 2);
            for pair in output[..result.produced * 2].chunks_exact(2) {
                let position = frames as f32 * 147.0 / 160.0;
                assert!((pair[0] - position).abs() < 2e-5);
                assert_eq!(pair[1], -pair[0]);
                frames += 1;
            }
            assert!(output[result.produced * 2..].iter().all(|&x| x == 99.0));
            if result.produced == 0 {
                break;
            }
        }
    }
    assert_eq!(frames, 140);
    assert_eq!(staged, [128.0, -128.0]);
}

#[test]
fn planar_meter_ignores_invalid_samples_without_diluting_the_rms() {
    use qpw_audio::Meter;
    let planes = [[0.25, f32::NAN], [-0.75, f32::INFINITY]];
    assert_eq!(
        Meter::measure_finite(planes.into_iter().flatten()),
        Some(Meter::measure(&[0.25, -0.75]))
    );
    assert_eq!(Meter::measure_finite([f32::NAN]), None);
    assert_eq!(Meter::measure_finite([]), None);
}
