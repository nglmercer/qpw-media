use qpw_audio::pcm::PcmFormat::{self, *};

const FORMATS: [PcmFormat; 5] = [U8, I16Le, I24Le, I32Le, F32Le];

#[test]
fn known_packed_samples_round_trip() {
    let cases: &[(PcmFormat, &[u8])] = &[
        (U8, &[0, 64, 128, 160]),
        (I16Le, &[0, 128, 0, 192, 0, 0, 0, 32]),
        (I24Le, &[0, 0, 128, 0, 0, 192, 0, 0, 0, 0, 0, 32]),
        (
            I32Le,
            &[0, 0, 0, 128, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 0, 32],
        ),
        (
            F32Le,
            &[0, 0, 128, 191, 0, 0, 0, 191, 0, 0, 0, 0, 0, 0, 128, 62],
        ),
    ];
    for &(format, bytes) in cases {
        let mut samples = [0.0; 4];
        format.decode(bytes, &mut samples).unwrap();
        assert_eq!(samples, [-1.0, -0.5, 0.0, 0.25]);
        let mut encoded = vec![0; bytes.len()];
        format.encode(&samples, &mut encoded).unwrap();
        assert_eq!(encoded, bytes);
    }
}

#[test]
fn integer_endpoints_clip_and_pcm24_preserves_low_bits() {
    for format in [U8, I16Le, I24Le, I32Le] {
        let width = format.bytes_per_sample();
        let mut packed = vec![0; width * 4];
        format.encode(&[-2.0, -1.0, 1.0, 2.0], &mut packed).unwrap();
        let mut min = vec![0; width];
        let mut max = vec![255; width];
        if format != U8 {
            min[width - 1] = 128;
            max[width - 1] = 127;
        }
        assert_eq!(packed, [&min[..], &min, &max, &max].concat());
    }
    let mut raw = [0; 6];
    let half_step = 0.5 / 8_388_608.0;
    I24Le.encode(&[-half_step, half_step], &mut raw).unwrap();
    assert_eq!(raw, [255, 255, 255, 1, 0, 0]);
    let mut samples = [0.0; 2];
    I24Le.decode(&raw, &mut samples).unwrap();
    assert_eq!(samples, [-2.0 * half_step, 2.0 * half_step]);
}

#[test]
fn non_finite_is_silence_but_float_headroom_survives() {
    let invalid = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
    for format in FORMATS {
        let mut encoded = vec![255; 3 * format.bytes_per_sample()];
        format.encode(&invalid, &mut encoded).unwrap();
        assert!(encoded
            .iter()
            .all(|&v| v == if format == U8 { 128 } else { 0 }));
    }
    let mut samples = [1.0; 3];
    F32Le
        .decode(&invalid.map(f32::to_le_bytes).concat(), &mut samples)
        .unwrap();
    assert_eq!(samples, [0.0; 3]);
    let mut bytes = [0; 12];
    F32Le.encode(&[-2.0, 3.5, f32::MAX], &mut bytes).unwrap();
    F32Le.decode(&bytes, &mut samples).unwrap();
    assert_eq!(samples, [-2.0, 3.5, f32::MAX]);
}

#[test]
fn mismatched_sizes_are_rejected_before_writing() {
    for format in FORMATS {
        let mut raw = vec![42; format.bytes_per_sample() + 1];
        let mut samples = [0.25];
        assert!(format.decode(&raw, &mut samples).is_err());
        assert!(format.encode(&samples, &mut raw).is_err());
        assert_eq!(samples, [0.25]);
        assert!(raw.iter().all(|&v| v == 42));
        format.decode(&[], &mut []).unwrap();
        format.encode(&[], &mut []).unwrap();
    }
}
