use qpw_video::{
    Frame, FrameRate,
    PixelFormat::{self, *},
    Rect, Transform, VideoError, VideoSpec, MAX_FRAME_BYTES,
};

fn spec(w: u32, h: u32, format: PixelFormat) -> VideoSpec {
    VideoSpec::new(w, h, format, FrameRate::new(30_000, 1001).unwrap()).unwrap()
}

#[test]
fn frame_rates_are_exact_and_canonical() {
    for (n, d) in [(0, 1), (0, 0), (1, 0), (240_001, 1_000), (u32::MAX, 1)] {
        assert_eq!(FrameRate::new(n, d), Err(VideoError::InvalidFrameRate));
    }
    assert!(FrameRate::new(240, 1).is_ok());
    assert_eq!(FrameRate::new(u32::MAX, u32::MAX), FrameRate::new(1, 1));
    assert_eq!(FrameRate::new(60_000, 2002), FrameRate::new(30_000, 1001));
}

#[test]
fn validates_geometry_and_chroma_alignment() {
    let fps = FrameRate::new(30, 1).unwrap();
    for (w, h, format) in [
        (0, 1, Rgba),
        (1, 0, Bgrx),
        (7681, 1, Rgbx),
        (1, 4321, Bgra),
        (2, 3, Nv12),
        (3, 2, I420),
        (3, 3, Yuyv),
    ] {
        assert_eq!(
            VideoSpec::new(w, h, format, fps),
            Err(VideoError::InvalidDimensions)
        );
    }
    assert!(spec(7680, 4320, Rgba).frame_bytes() <= MAX_FRAME_BYTES);
    assert_eq!(spec(2, 3, Yuyv).frame_bytes(), 12);
    assert_eq!(spec(2, 2, Nv12).strides(), [2, 2, 0]);
    assert_eq!(spec(4, 2, I420).strides(), [4, 2, 2]);
}

#[test]
fn validates_all_strides_before_access_and_strips_padding() {
    let source = spec(2, 2, I420);
    assert_eq!(
        Frame::with_strides(source, &[], [usize::MAX, 1, 1]).unwrap_err(),
        VideoError::FrameTooLarge
    );
    assert_eq!(
        Frame::with_strides(source, &[], [MAX_FRAME_BYTES / 2, 1, 1]).unwrap_err(),
        VideoError::FrameTooLarge
    );
    assert_eq!(
        Frame::with_strides(source, &[], [2, 0, 1]).unwrap_err(),
        VideoError::InvalidStride
    );
    assert_eq!(
        Frame::with_strides(spec(2, 2, Nv12), &[], [2, 2, 1]).unwrap_err(),
        VideoError::InvalidStride
    );
    assert!(Frame::new(source, &[0; 5]).is_err());
    assert!(Frame::new(source, &[0; 7]).is_err());
    let bytes = [1, 2, 99, 3, 4, 99, 5, 99, 6, 99, 99];
    let frame = Frame::with_strides(source, &bytes, [3, 2, 3]).unwrap();
    let mut dest = [0; 6];
    frame.copy_to(&mut dest).unwrap();
    assert_eq!(dest, [1, 2, 3, 4, 5, 6]);
    assert_eq!(frame.bytes(), bytes);
}

#[test]
fn convert_bt601_red_black_and_white() {
    let source = spec(2, 2, Rgba);
    let yuv = spec(2, 2, Nv12);
    for (rgb, expected) in [
        ([255, 0, 0, 128], [82, 82, 82, 82, 90, 240]),
        ([0, 0, 0, 255], [16, 16, 16, 16, 128, 128]),
        ([255, 255, 255, 255], [235, 235, 235, 235, 128, 128]),
    ] {
        let pixels = rgb.repeat(4);
        let mut data = [0; 6];
        let mut back = [0; 16];
        let convert = Transform::default();
        convert
            .apply(Frame::new(source, &pixels).unwrap(), yuv, &mut data)
            .unwrap();
        assert_eq!(data, expected);
        convert
            .apply(Frame::new(yuv, &data).unwrap(), source, &mut back)
            .unwrap();
        for pixel in back.chunks_exact(4) {
            assert_eq!(pixel[3], 255);
            assert!((0..3).all(|i| pixel[i].abs_diff(rgb[i]) <= 1));
        }
    }
}

#[test]
fn preserves_yuv_values_and_averages_chroma_by_group() {
    let packed = [1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 11, 14, 13, 16, 15, 18];
    let src = Frame::new(spec(4, 2, Yuyv), &packed).unwrap();
    let mut nv12 = [0; 12];
    let mut i420 = [0; 12];
    let mut yuyv = [0; 16];
    let convert = Transform::default();
    convert.apply(src, spec(4, 2, Nv12), &mut nv12).unwrap();
    assert_eq!(nv12, [1, 3, 5, 7, 9, 11, 13, 15, 7, 9, 11, 13]);
    let src = Frame::new(spec(4, 2, Nv12), &nv12).unwrap();
    convert.apply(src, spec(4, 2, I420), &mut i420).unwrap();
    assert_eq!(i420, [1, 3, 5, 7, 9, 11, 13, 15, 7, 11, 9, 13]);
    let src = Frame::new(spec(4, 2, I420), &i420).unwrap();
    convert.apply(src, spec(4, 2, Yuyv), &mut yuyv).unwrap();
    assert_eq!(
        yuyv,
        [1, 7, 3, 9, 5, 11, 7, 13, 9, 7, 11, 9, 13, 11, 15, 13]
    );
    let gray = Transform {
        grayscale: true,
        ..Default::default()
    };
    gray.apply(src, src.spec(), &mut nv12).unwrap();
    assert_eq!(nv12, [1, 3, 5, 7, 9, 11, 13, 15, 128, 128, 128, 128]);
}

#[test]
fn crop_mirror_and_scale_preserve_alpha_and_skip_padding() {
    let bytes = [
        0, 0, 0, 1, 0, 0, 255, 2, 0, 255, 0, 3, 99, 0, 0, 0, 4, 255, 0, 0, 5, 255, 255, 255, 6, 99,
    ];
    let source = Frame::with_strides(spec(3, 2, Bgra), &bytes, [13, 0, 0]).unwrap();
    let transform = Transform {
        crop: Some(Rect {
            x: 1,
            y: 0,
            width: 2,
            height: 2,
        }),
        flip_x: true,
        flip_y: true,
        grayscale: true,
    };
    let mut out = [0; 32];
    transform.apply(source, spec(4, 2, Rgba), &mut out).unwrap();
    for (pair, (luma, alpha)) in out
        .chunks_exact(8)
        .zip([(255, 6), (29, 5), (149, 3), (77, 2)])
    {
        assert_eq!(pair, [luma, luma, luma, alpha].repeat(2));
    }
}

#[test]
fn invalid_transform_never_changes_the_target() {
    let source = Frame::new(spec(2, 2, Nv12), &[0; 6]).unwrap();
    let mut out = [42; 6];
    let other_rate = VideoSpec::new(2, 2, Nv12, FrameRate::new(60, 1).unwrap()).unwrap();
    let identity = Transform::default();
    assert_eq!(
        identity.apply(source, other_rate, &mut out),
        Err(VideoError::SpecMismatch)
    );
    assert!(identity
        .apply(source, source.spec(), &mut out[..5])
        .is_err());
    for (x, width) in [(0, 0), (1, 2), (u32::MAX, 1), (1, u32::MAX)] {
        let bad = Transform {
            crop: Some(Rect {
                x,
                y: 0,
                width,
                height: 1,
            }),
            ..Default::default()
        };
        assert_eq!(
            bad.apply(source, source.spec(), &mut out),
            Err(VideoError::InvalidCrop)
        );
    }
    assert_eq!(out, [42; 6]);
}

#[test]
fn all_format_pairs_can_crop_at_odd_coordinates_and_resize() {
    const FORMATS: [PixelFormat; 7] = [Rgba, Bgra, Rgbx, Bgrx, Yuyv, I420, Nv12];
    fn white(spec: VideoSpec) -> Vec<u8> {
        let pixels = (spec.width() * spec.height()) as usize;
        match spec.format() {
            Yuyv => [235, 128, 235, 128].repeat(pixels / 2),
            I420 | Nv12 => [vec![235; pixels], vec![128; pixels / 2]].concat(),
            _ => vec![255; pixels * 4],
        }
    }
    let transform = Transform {
        crop: Some(Rect {
            x: 1,
            y: 1,
            width: 3,
            height: 3,
        }),
        ..Transform::default()
    };
    for source in FORMATS.map(|format| spec(4, 4, format)) {
        let bytes = white(source);
        let frame = Frame::new(source, &bytes).unwrap();
        for target in FORMATS.map(|format| spec(6, 2, format)) {
            let mut output = vec![0; target.frame_bytes()];
            transform.apply(frame, target, &mut output).unwrap();
            assert_eq!(output, white(target), "{source:?} to {target:?}");
        }
    }
}

#[test]
fn aligned_crop_and_mirrors_move_whole_chroma_pairs_and_preserve_x() {
    let planes = [
        1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12, 0, 13, 14, 15, 16, 17, 18, 0,
    ];
    let src = Frame::with_strides(spec(6, 2, Nv12), &planes, [7, 7, 0]).unwrap();
    let t = Transform {
        crop: Some(Rect {
            x: 2,
            y: 0,
            width: 4,
            height: 2,
        }),
        flip_x: true,
        flip_y: true,
        grayscale: false,
    };
    let mut out = [0; 12];
    t.apply(src, spec(4, 2, Nv12), &mut out).unwrap();
    assert_eq!(out, [12, 11, 10, 9, 6, 5, 4, 3, 17, 18, 15, 16]);
    let packed = Frame::new(spec(2, 1, Bgrx), &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    Transform {
        flip_x: true,
        ..Default::default()
    }
    .apply(packed, packed.spec(), &mut out[..8])
    .unwrap();
    assert_eq!(out[..8], [5, 6, 7, 8, 1, 2, 3, 4]);
}
