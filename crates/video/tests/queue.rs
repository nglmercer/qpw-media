use qpw_video::{Frame, FrameQueue, FrameRate, PixelFormat, VideoError, VideoSpec};
use std::time::Duration;

fn spec(width: u32) -> VideoSpec {
    VideoSpec::new(width, 1, PixelFormat::Rgba, FrameRate::new(25, 1).unwrap()).unwrap()
}

#[test]
fn rejects_unbounded_storage_before_allocating() {
    let large = VideoSpec::new(7680, 4320, PixelFormat::Rgba, spec(1).fps()).unwrap();
    for (spec, size) in [(spec(1), 0), (spec(1), 9), (large, 3), (large, usize::MAX)] {
        assert!(matches!(
            FrameQueue::new(spec, size),
            Err(VideoError::InvalidCapacity)
        ));
    }
}

#[test]
fn overload_wraps_and_preserves_pts_and_unpadded_pixels() {
    let mut q = FrameQueue::new(spec(1), 3).unwrap();
    assert!(q.pop_latest().is_none());
    for i in 0..7 {
        let padded = [i, 1, 2, 255, 0, 0];
        let frame = Frame::with_strides(spec(1), &padded, [6, 0, 0]).unwrap();
        q.push(frame, Duration::from_millis(u64::from(i) * 40))
            .unwrap();
    }
    assert_eq!((q.len(), q.dropped()), (3, 4));
    let wrong = Frame::new(spec(2), &[0; 8]).unwrap();
    assert_eq!(q.push(wrong, Duration::ZERO), Err(VideoError::SpecMismatch));
    let oldest = q.pop().unwrap();
    assert_eq!(oldest.pts, Duration::from_millis(160));
    assert_eq!(oldest.frame.bytes(), [4, 1, 2, 255]);
    let preview = q.pop_latest().unwrap();
    assert_eq!(preview.pts, Duration::from_millis(240));
    assert_eq!(preview.frame.bytes(), [6, 1, 2, 255]);
    assert_eq!(q.dropped(), 5);
    assert!(q.pop().is_none());
}

#[test]
fn single_slot_can_be_reused_after_disconnect() {
    let mut q = FrameQueue::new(spec(1), 1).unwrap();
    let input = Frame::new(spec(1), &[1; 4]).unwrap();
    q.push(input, Duration::ZERO).unwrap();
    q.clear();
    assert!(q.pop().is_none());
    q.push(input, Duration::from_secs(1)).unwrap();
    assert_eq!(q.pop().unwrap().pts, Duration::from_secs(1));
    assert_eq!(q.dropped(), 0);
}
