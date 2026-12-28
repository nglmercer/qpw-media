use super::*;

#[test]
fn multiple_sends_mix_and_clear_short_tails() {
    let mut m = Matrix::new(4).unwrap();
    let mono = AudioFormat::new(48000, 1).unwrap();
    let stereo = AudioFormat::new(48000, 2).unwrap();
    let a = m.add_output(mono);
    let b = m.add_output(stereo);
    let first = m
        .add_branch(
            mono,
            &[
                Target {
                    output: a,
                    gain: 0.5,
                },
                Target {
                    output: b,
                    gain: 1.0,
                },
            ],
        )
        .unwrap();
    let second = m
        .add_branch(
            stereo,
            &[Target {
                output: b,
                gain: -1.0,
            }],
        )
        .unwrap();
    m.begin();
    m.send(first, &[1.0, 2.0]).unwrap();
    m.send(second, &[0.25, 0.75]).unwrap();
    assert_eq!(m.output(a).unwrap(), &[0.5, 1.0]);
    assert_eq!(m.output(b).unwrap(), &[0.75, 0.25, 2.0, 2.0]);
    m.begin();
    m.send(second, &[0.5, 0.0]).unwrap();
    assert_eq!(m.output(a).unwrap(), &[]);
    assert_eq!(m.output(b).unwrap(), &[-0.5, 0.0]);
    assert!(m.send(second, &[1.0]).is_err());
    assert!(m.send(first, &[1.0; 5]).is_err());
    assert_eq!(m.output(b).unwrap(), &[-0.5, 0.0]);
}

#[test]
fn bad_layouts_and_excessive_expansion_are_rejected_before_pumping() {
    let mut m = Matrix::new(480).unwrap();
    let fast = AudioFormat::new(768000, 64).unwrap();
    let slow = AudioFormat::new(1, 1).unwrap();
    let output = m.add_output(fast);
    let send = Target { output, gain: 1.0 };
    assert_eq!(
        m.add_branch(slow, &[send]),
        Err(AudioError::InvalidCapacity)
    );
    assert_eq!(
        m.add_branch(fast, &[send, send]),
        Err(AudioError::InvalidRoute(1))
    );
    assert_eq!(
        m.add_branch(
            fast,
            &[Target {
                gain: f32::NAN,
                ..send
            }]
        ),
        Err(AudioError::InvalidGain)
    );
    assert_eq!(m.add_branch(fast, &[send]), Ok(0));
}

#[test]
fn jitter_drift_and_resets_preserve_bounded_storage() {
    let mut m = Matrix::new(127).unwrap();
    let out = m.add_output(AudioFormat::new(48000, 2).unwrap());
    let branch = m
        .add_branch(
            AudioFormat::new(44100, 1).unwrap(),
            &[Target {
                output: out,
                gain: 1.0,
            }],
        )
        .unwrap();
    let capacity = m.outputs[out].samples.capacity();
    let mut frames = 0;
    for i in 0..4096 {
        m.begin();
        m.set_fill(out, if i % 2 == 0 { 0.0 } else { 1.0 }).unwrap();
        let report = m.send(branch, &[0.25; 127]).unwrap();
        assert_eq!(report.input_drops + report.output_drops, 0);
        assert!(report.queued_frames <= 2);
        assert!(report.drift_ppm.abs() <= 20.01);
        assert_eq!(m.outputs[out].samples.capacity(), capacity);
        let samples = m.output(out).unwrap();
        frames += samples.len() / 2;
        assert!(samples.iter().all(|&s| s == 0.25));
    }
    let nominal = 4096usize * 127 * 48000 / 44100;
    assert!(frames.abs_diff(nominal) < 4);
    m.reset(branch).unwrap();
    m.begin();
    m.send(branch, &[0.0; 127]).unwrap();
    assert!(m.output(out).unwrap().iter().all(|&s| s == 0.0));
}
