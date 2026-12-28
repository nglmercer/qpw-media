use qpw_audio::{AudioError, AudioFormat, Meter, Route, Router};

fn format(channels: u16) -> AudioFormat {
    AudioFormat::new(48_000, channels).unwrap()
}

#[test]
fn format_boundaries_and_common_clock() {
    assert!(AudioFormat::new(1, 1).is_ok());
    let high = AudioFormat::new(768_000, 64).unwrap();
    assert_eq!((high.sample_rate(), high.channels()), (768_000, 64));
    for rate in [0, 768_001] {
        assert_eq!(
            AudioFormat::new(rate, 2),
            Err(AudioError::InvalidSampleRate(rate))
        );
    }
    for count in [0, 65] {
        assert_eq!(
            AudioFormat::new(48_000, count),
            Err(AudioError::InvalidChannelCount(count))
        );
    }
    let mono = format(1);
    assert_eq!(
        Router::new(&[mono], &[], &[]).unwrap_err(),
        AudioError::NoOutputs
    );
    assert_eq!(
        Router::new(&[high], &[mono], &[]).unwrap_err(),
        AudioError::SampleRateMismatch
    );
    assert_eq!(
        Router::new(&[], &[mono, high], &[]).unwrap_err(),
        AudioError::SampleRateMismatch
    );
}

#[test]
fn fan_out_and_mix_keep_gains_and_levels_independent() {
    let mono = format(1);
    let stereo = format(2);
    let mut router = Router::new(
        &[mono, stereo],
        &[stereo, mono],
        &[
            Route::new(0, 0),
            Route::new(0, 1).with_gain(0.5),
            Route::new(1, 0).with_gain(2.0),
        ],
    )
    .unwrap();
    let mut main = [42.0; 4];
    let mut monitor = [42.0; 2];
    let inputs: &[&[f32]] = &[&[1.0, -1.0], &[0.5, 0.0, 1.0, -1.0]];
    let meters = router
        .process(inputs, &mut [&mut main, &mut monitor])
        .unwrap();
    assert_eq!(main, [2.0, 1.0, 1.0, -3.0]);
    assert_eq!(monitor, [0.5, -0.5]);
    assert_eq!(meters[0].peak, 1.0);
    assert_eq!(meters[1].rms, 0.5);
    assert_eq!(meters[2].peak, 2.0);
    assert_eq!(meters[2].rms, 1.5);

    router.set_gain(1, 0.25).unwrap();
    router.set_muted(2, true).unwrap();
    let meters = router
        .process(inputs, &mut [&mut main, &mut monitor])
        .unwrap();
    assert_eq!(meters[2], Meter::default());
    assert_eq!(monitor, [0.25, -0.25]);
    assert_eq!(main, [1.0, 1.0, -1.0, -1.0]);
    router.set_muted(2, false).unwrap();
    router
        .process(inputs, &mut [&mut main, &mut monitor])
        .unwrap();
    assert_eq!(main, [2.0, 1.0, 1.0, -3.0]);
}

#[test]
fn channel_patches_can_swap_and_sum_channels() {
    let stereo = format(2);
    let link = Route::new(0, 0);
    let mut router = Router::new(
        &[stereo],
        &[stereo],
        &[
            link.with_channels(0, 1),
            link.with_channels(1, 0),
            link.with_channels(0, 0).with_gain(0.25),
        ],
    )
    .unwrap();
    let mut out = [0.0; 4];
    let meters = router
        .process(&[&[1.0, 0.5, -1.0, 0.25]], &mut [&mut out])
        .unwrap();
    assert_eq!(out, [0.75, 1.0, 0.0, -1.0]);
    assert_eq!(meters[0].rms, 1.0);
    assert_eq!(meters[2].rms, 0.25);
}

#[test]
fn automatic_mapping_averages_for_mono_and_preserves_matching_indices() {
    let mut router = Router::new(
        &[format(3)],
        &[format(1), format(2), format(4)],
        &[Route::new(0, 0), Route::new(0, 1), Route::new(0, 2)],
    )
    .unwrap();
    let mut mono = [0.0; 2];
    let mut stereo = [0.0; 4];
    let mut quad = [7.0; 8];
    let meters = router
        .process(
            &[&[1.0, 0.5, 0.0, -1.0, f32::NAN, 1.0]],
            &mut [&mut mono, &mut stereo, &mut quad],
        )
        .unwrap();
    assert_eq!(mono, [0.5, 0.0]);
    assert_eq!(stereo, [1.0, 0.5, -1.0, 0.0]);
    assert_eq!(quad, [1.0, 0.5, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0]);
    assert_eq!(meters[0], Meter::measure(&mono));
    assert_eq!(meters[1], Meter::measure(&stereo));
    assert_eq!(meters[2], Meter::measure(&quad));
}

#[test]
fn short_or_missing_sources_contribute_silence_and_report_missing_frames() {
    let mono = format(1);
    let mut router = Router::new(
        &[mono; 3],
        &[mono],
        &[Route::new(0, 0), Route::new(1, 0), Route::new(2, 0)],
    )
    .unwrap();
    let mut out = [0.0; 4];
    router
        .process(&[&[1.0; 4], &[1.0; 4], &[1.0; 4]], &mut [&mut out])
        .unwrap();
    assert_eq!(out, [3.0; 4]);
    let meters = router.process(&[&[], &[1.0]], &mut [&mut out]).unwrap();
    assert_eq!(out, [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(meters[0].missing_frames, 4);
    assert_eq!(
        meters[1],
        Meter {
            peak: 1.0,
            rms: 0.5,
            missing_frames: 3
        }
    );
    assert_eq!(meters[2], meters[0]);
    assert_eq!(
        router.process(&[], &mut [&mut []]).unwrap(),
        &[Meter::default(); 3]
    );
    router.set_routes(&[]).unwrap();
    assert!(router.process(&[], &mut [&mut out]).unwrap().is_empty());
    assert_eq!(out, [0.0; 4]);
}

#[test]
fn malformed_blocks_do_not_touch_outputs() {
    let stereo = format(2);
    let mut router = Router::new(&[stereo], &[stereo, stereo], &[Route::new(0, 0)]).unwrap();
    let mut a = [1.0, 2.0];
    let mut b = [3.0, 4.0];
    for input in [&[1.0][..], &[0.0; 4]] {
        assert_eq!(
            router.process(&[input], &mut [&mut a, &mut b]),
            Err(AudioError::InvalidInputBlock(0))
        );
    }
    assert_eq!(
        router.process(&[], &mut [&mut a, &mut []]),
        Err(AudioError::InvalidOutputBlock(1))
    );
    assert_eq!(
        router.process(&[], &mut [&mut a[..1], &mut b]),
        Err(AudioError::InvalidOutputBlock(0))
    );
    assert_eq!(
        router.process(&[], &mut []),
        Err(AudioError::BufferCountMismatch)
    );
    assert_eq!(
        router.process(&[&[], &[]], &mut [&mut a, &mut b]),
        Err(AudioError::BufferCountMismatch)
    );
    assert_eq!(a, [1.0, 2.0]);
    assert_eq!(b, [3.0, 4.0]);
}

#[test]
fn invalid_edits_leave_the_live_mix_untouched() {
    let mono = format(1);
    let valid = Route::new(0, 0).with_gain(0.5);
    let mut router = Router::new(&[mono], &[mono], &[valid]).unwrap();
    for (route, error) in [
        (Route::new(1, 0), AudioError::InvalidInput(1)),
        (Route::new(0, 2), AudioError::InvalidOutput(2)),
        (valid.with_channels(1, 0), AudioError::InvalidChannel(1)),
        (valid.with_channels(0, 2), AudioError::InvalidChannel(2)),
        (valid.with_gain(f32::NAN), AudioError::InvalidGain),
    ] {
        assert_eq!(
            router.set_routes(&[valid.with_gain(1.0), route]),
            Err(error)
        );
    }
    for gain in [f32::INFINITY, f32::NAN, -0.25] {
        assert_eq!(router.set_gain(0, gain), Err(AudioError::InvalidGain));
    }
    assert_eq!(router.set_muted(1, true), Err(AudioError::InvalidRoute(1)));
    assert_eq!(router.routes(), &[valid]);
    let mut out = [0.0];
    router.process(&[&[1.0]], &mut [&mut out]).unwrap();
    assert_eq!(out, [0.5]);
}

#[test]
fn non_finite_samples_and_arithmetic_overflow_do_not_poison_mix_or_meter() {
    let mono = format(1);
    let mut router = Router::new(&[mono], &[mono], &[Route::new(0, 0).with_gain(2.0); 2]).unwrap();
    let mut out = [0.0; 5];
    let samples = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
    ];
    let meters = router.process(&[&samples], &mut [&mut out]).unwrap();
    assert_eq!(out, [0.0, 0.0, 0.0, f32::MAX, f32::MIN]);
    assert_eq!(meters[0], Meter::measure(&samples));
    assert!(meters[0].rms.is_finite());
    assert_eq!(Meter::measure(&[]), Meter::default());
}
