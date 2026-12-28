use qpw_dsp::{
    apply_gain_db, rms_db, AudioFormat, Biquad, Compressor, DspError, Filter, GateSettings,
    NoiseGate,
};

fn stereo() -> AudioFormat {
    AudioFormat::new(48_000, 2).unwrap()
}

#[test]
fn decibel_gain_sanitizes_and_clips() {
    let mut input = [0.25, -0.75, f32::NAN, f32::INFINITY];
    apply_gain_db(&mut input, 20.0 * 2_f32.log10()).unwrap();
    assert_eq!(input, [0.5, -1.0, 0.0, 0.0]);
    assert_eq!(rms_db(&[]), -120.0);
    assert!((rms_db(&[0.5, -0.5]) + 6.0206).abs() < 0.001);
    assert!(apply_gain_db(&mut input, f32::NAN).is_err());
    assert_eq!(input[0], 0.5);
}

#[test]
fn cutoffs_and_channel_histories_are_independent() {
    for (filter, dc) in [(Filter::LowPass, 1.0), (Filter::HighPass, 0.0)] {
        let mut band = Biquad::new(stereo(), filter, 2_000.0, 0.7).unwrap();
        let mut input = [1.0, 0.0].repeat(512);
        let mut whole = input.clone();
        band.process(&mut whole).unwrap();
        band.reset();
        for chunk in input.chunks_mut(14) {
            band.process(chunk).unwrap();
        }
        assert_eq!(input, whole);
        assert!((input[1022] - dc).abs() < 1e-6);
        assert!(input.iter().skip(1).step_by(2).all(|&x| x == 0.0));
    }
}

#[test]
fn parametric_band_meets_the_center_gain() {
    let format = AudioFormat::new(48_000, 1).unwrap();
    let mut eq = Biquad::new(format, Filter::Peak { gain_db: 6.0 }, 12_000.0, 1.0).unwrap();
    let mut tone = [1.0, 0.0, -1.0, 0.0].repeat(100);
    let before = rms_db(&tone);
    eq.process(&mut tone).unwrap();
    assert!((rms_db(&tone[200..]) - before - 6.0).abs() < 0.001);
}

#[test]
fn compressor_obeys_ratio_and_preserves_stereo_balance() {
    let mut compressor = Compressor::new(stereo(), -12.0, 2.0, 0.0, 0.0).unwrap();
    let mut block = [1.0, -0.5, 0.125, f32::NAN];
    compressor.process(&mut block).unwrap();
    assert!((rms_db(&block[..1]) + 6.0).abs() < 1e-5);
    assert_eq!(block[1], -block[0] / 2.0);
    assert_eq!(block[2..], [0.125, 0.0]);
}

#[test]
fn limiter_caps_peaks_and_releases_across_calls() {
    let mut limiter = Compressor::limiter(stereo(), 0.0, 20.0).unwrap();
    let mut impulse = [-4.0, 1.0];
    limiter.process(&mut impulse).unwrap();
    assert_eq!(impulse, [-1.0, 0.25]);
    let mut tail = [0.5; 4];
    limiter.process(&mut tail).unwrap();
    assert!(0.125 < tail[0] && tail[0] < tail[2] && tail[2] < 0.5);
    limiter.reset();
    let mut block = [0.5, -0.2, f32::MAX, -f32::MAX];
    limiter.process(&mut block).unwrap();
    assert_eq!(block[..2], [0.5, -0.2]);
    assert!(block.iter().all(|x| x.abs() <= 1.0));
}

const GATE: GateSettings = GateSettings {
    threshold_db: -20.0,
    attack_ms: 0.0,
    hold_ms: 2.0,
    release_ms: 0.0,
};

#[test]
fn gate_tracks_loudest_channel_and_holds_whole_frames() {
    let mut gate = NoiseGate::new(AudioFormat::new(1_000, 2).unwrap(), GATE).unwrap();
    let mut opening = [0.05, 1.0, 0.05, f32::NAN];
    gate.process(&mut opening).unwrap();
    assert_eq!(opening, [0.05, 1.0, 0.05, 0.0]);
    gate.configure(GateSettings {
        hold_ms: 0.0,
        ..GATE
    })
    .unwrap();
    let mut tail = [0.05; 4];
    gate.process(&mut tail).unwrap();
    assert_eq!(tail, [0.05, 0.05, 0.0, 0.0]);
    gate.process(&mut [1.0, 1.0]).unwrap();
    gate.reset();
    gate.process(&mut tail).unwrap();
    assert_eq!(tail, [0.0; 4]);
}

#[test]
fn malformed_blocks_and_parameters_are_rejected_before_processing() {
    let mut gate = NoiseGate::new(stereo(), GATE).unwrap();
    let mut partial = [1.0, 0.0, 0.05];
    assert_eq!(gate.process(&mut partial), Err(DspError::IncompleteFrame));
    assert_eq!(partial, [1.0, 0.0, 0.05]);
    assert!(gate
        .configure(GateSettings {
            attack_ms: -1.0,
            ..GATE
        })
        .is_err());
    let mut quiet = [0.05; 2];
    gate.process(&mut quiet).unwrap();
    assert_eq!(quiet, [0.0; 2]);
    for hz in [f32::NAN, 0.0, 24_000.0, 48_000.0] {
        assert!(Biquad::new(stereo(), Filter::LowPass, hz, 0.7).is_err());
    }
    assert!(Compressor::new(stereo(), -6.0, 0.5, 0.0, 1.0).is_err());
    assert!(Compressor::limiter(stereo(), 1.0, 0.0).is_err());
}

#[test]
fn long_attack_can_open_at_the_highest_supported_rate() {
    let mut gate = NoiseGate::new(
        AudioFormat::new(768_000, 1).unwrap(),
        GateSettings {
            attack_ms: 60_000.0,
            ..GATE
        },
    )
    .unwrap();
    let mut data = [1.0, 1.0];
    gate.process(&mut data).unwrap();
    assert!(data[0] > 0.0 && data[1] > data[0]);
}
