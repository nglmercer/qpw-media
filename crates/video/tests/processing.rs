use qpw_video::{
    Frame, FrameBuffer, FrameRate, LumaRounding,
    PixelFormat::{self, *},
    Sampling, Transform, TransformOptions, VideoError, VideoSpec, YuvRange,
};

fn spec(width: u32, height: u32, format: PixelFormat) -> VideoSpec {
    VideoSpec::new(
        width,
        height,
        format,
        FrameRate::new(30_000, 1_001).unwrap(),
    )
    .unwrap()
}

#[test]
fn frame_storage_checks_sizes_and_retains_filled_memory() {
    let spec = spec(4, 2, I420);
    let bytes: Vec<u8> = (0..20).collect();
    let storage = bytes.as_ptr();
    let mut pixels = FrameBuffer::from_prefix(spec, bytes, 12).unwrap();
    assert_eq!(storage, pixels.bytes().as_ptr());
    assert_eq!(pixels.frame().bytes().len(), 12);
    assert_eq!(spec.plane_range(0), Some(0..8));
    assert_eq!(spec.plane_range(1), Some(8..10));
    assert_eq!(spec.plane_range(2), Some(10..12));
    assert_eq!(spec.plane_range(3), None);
    pixels.bytes_mut()[11] = 42;
    assert_eq!(pixels.into_bytes()[11], 42);
    assert_eq!(FrameBuffer::allocate(spec).unwrap().bytes(), &[0; 12]);
    assert!(FrameBuffer::new(spec, vec![0; 13]).is_err());
    for (len, filled) in [(11, 12), (20, 11), (20, 13), (12, usize::MAX)] {
        assert!(matches!(
            FrameBuffer::from_prefix(spec, vec![0; len], filled),
            Err(VideoError::LengthMismatch { expected: 12, .. })
        ));
    }
    assert_eq!(Bgra.storage_bytes(u32::MAX, u32::MAX), None);
}

#[test]
fn independent_chroma_grid_with_top_left_sampling() {
    let bytes: Vec<u8> = (0..36).collect();
    let options = TransformOptions {
        sampling: Sampling::TopLeft,
        ..Default::default()
    };
    for (format, expected) in [(I420, [24, 25, 30, 31]), (Nv12, [24, 25, 26, 27])] {
        let input = Frame::new(spec(6, 4, format), &bytes).unwrap();
        let mut output = [0; 12];
        Transform::default()
            .apply_with(input, spec(4, 2, format), &mut output, options)
            .unwrap();
        assert_eq!(&output[..8], &[0, 1, 3, 4, 12, 13, 15, 16]);
        assert_eq!(&output[8..], &expected);
    }
}

#[test]
fn grayscale_rounding_and_padding_are_opt_in() {
    let source = spec(2, 1, Bgrx);
    let frame = Frame::new(source, &[0, 0, 255, 49, 255, 0, 0, 11]).unwrap();
    let gray = Transform {
        grayscale: true,
        ..Default::default()
    };
    let mut result = [0; 8];
    gray.apply(frame, source, &mut result).unwrap();
    assert_eq!(result, [77, 77, 77, 255, 29, 29, 29, 255]);
    let options = TransformOptions {
        luma_rounding: LumaRounding::Floor,
        preserve_x: true,
        ..Default::default()
    };
    gray.apply_with(frame, source, &mut result, options)
        .unwrap();
    assert_eq!(result, [76, 76, 76, 49, 28, 28, 28, 11]);
    gray.apply_with(frame, spec(2, 1, Rgba), &mut result, options)
        .unwrap();
    assert_eq!(result, [76, 76, 76, 255, 28, 28, 28, 255]);
}

#[test]
fn full_range_preserves_black_and_white_and_rounds_signed_chroma() {
    let target = spec(2, 2, Rgba);
    let options = TransformOptions {
        input_range: YuvRange::Full,
        ..Default::default()
    };
    for format in [Nv12, I420] {
        let neutral = Frame::new(spec(2, 2, format), &[0, 16, 235, 255, 128, 128]).unwrap();
        let mut output = [0; 16];
        Transform::default()
            .apply_with(neutral, target, &mut output, options)
            .unwrap();
        assert_eq!(
            output,
            [0, 0, 0, 255, 16, 16, 16, 255, 235, 235, 235, 255, 255, 255, 255, 255]
        );
        let color = Frame::new(spec(2, 2, format), &[64, 64, 64, 64, 150, 110]).unwrap();
        Transform::default()
            .apply_with(color, target, &mut output, options)
            .unwrap();
        assert_eq!(output.as_slice(), [38, 70, 103, 255].repeat(4));
    }
}
