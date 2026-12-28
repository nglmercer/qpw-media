use qpw_video::{Frame, FrameBuffer, FrameRate, PixelFormat, VideoError, VideoSpec};

fn spec(format: PixelFormat) -> VideoSpec {
    VideoSpec::new(2, 2, format, FrameRate::new(30, 1).unwrap()).unwrap()
}

#[test]
fn clips_padded_layers_without_allocating_a_second_canvas() {
    let rgba = spec(PixelFormat::Rgba);
    let mut canvas = FrameBuffer::allocate(rgba).unwrap();
    let address = canvas.bytes().as_ptr();
    let pixels = [
        1, 2, 3, 255, 4, 5, 6, 255, 99, 99, 7, 8, 9, 255, 10, 11, 12, 255, 99, 99,
    ];
    let layer = Frame::with_strides(rgba, &pixels, [10, 0, 0]).unwrap();
    canvas.composite(layer, -1, -1, 255).unwrap();
    canvas.composite(layer, 1, 1, 255).unwrap();
    canvas.composite(layer, i32::MIN, 0, 255).unwrap();
    canvas.composite(layer, 1, i32::MAX, 255).unwrap();
    canvas.composite(layer, 0, 0, 0).unwrap();
    assert_eq!(canvas.bytes().as_ptr(), address);
    assert_eq!(
        canvas.bytes(),
        &[10, 11, 12, 255, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 255]
    );
}

#[test]
fn combines_straight_alpha_and_opacity_even_on_translucent_pixels() {
    let rgba = spec(PixelFormat::Rgba);
    let mut canvas = FrameBuffer::new(
        rgba,
        vec![0, 0, 255, 255, 0, 0, 255, 128, 0, 0, 255, 0, 90, 80, 70, 60],
    )
    .unwrap();
    let layer = Frame::new(
        rgba,
        &[255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 128, 255, 0, 0, 0],
    )
    .unwrap();
    canvas.composite(layer, 0, 0, 128).unwrap();
    assert_eq!(
        canvas.bytes(),
        &[128, 0, 127, 255, 170, 0, 85, 192, 255, 0, 0, 64, 90, 80, 70, 60]
    );
    let wrong = FrameBuffer::allocate(spec(PixelFormat::Bgra)).unwrap();
    let before = canvas.bytes().to_vec();
    assert_eq!(
        canvas.composite(wrong.frame(), 0, 0, 255),
        Err(VideoError::SpecMismatch)
    );
    assert_eq!(canvas.bytes(), before);
}
