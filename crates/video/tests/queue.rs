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

#[test]
fn owned_channel_bounds_backlog_and_preserves_application_metadata() {
    use qpw_video::FrameChannel;
    let channel = FrameChannel::new(2);
    for sequence in 10..14 {
        channel.push_from_callback((sequence, vec![sequence; 8]));
    }
    assert_eq!(
        (channel.len(), channel.received(), channel.dropped()),
        (2, 4, 2)
    );
    assert_eq!(channel.pop_latest(), Some((13, vec![13; 8])));
    assert_eq!(channel.dropped(), 3);
    channel.push_overwrite((42, vec![]));
    channel.clear();
    assert_eq!(channel.dropped(), 4);
    assert!(channel.is_empty());
}

#[test]
fn latest_snapshots_live_across_replacement_and_clear() {
    use qpw_video::Latest;
    let slot = Latest::new();
    let reader = slot.clone();
    slot.publish(vec![5]);
    let old = reader.latest().unwrap();
    assert!(slot.try_publish(vec![9]));
    assert_eq!(*reader.latest().unwrap(), vec![9]);
    slot.clear();
    assert_eq!(reader.updates(), 2);
    assert!(reader.latest().is_none());
    assert_eq!(*old, vec![5]);
}

#[test]
fn display_and_readers_share_pixels_until_the_last_reader_releases_them() {
    use qpw_video::Latest;
    use std::sync::Arc;

    let slot = Latest::new();
    let mut display = Arc::new([1, 2, 3, 255]);
    assert!(slot.publish_shared(display.clone()).is_none());
    let slow = slot.latest().unwrap();
    let fast = slot.clone().latest().unwrap();
    assert!(Arc::ptr_eq(&display, &slow) && Arc::ptr_eq(&slow, &fast));
    display = Arc::new([7, 8, 9, 255]);
    let mut previous = slot.publish_shared(display.clone()).unwrap();
    drop(fast);
    assert!(Arc::get_mut(&mut previous).is_none());
    assert_eq!(*slow, [1, 2, 3, 255]);
    assert!(Arc::ptr_eq(&display, &slot.latest().unwrap()));
    drop(slow);
    Arc::get_mut(&mut previous).unwrap()[0] = 4;
    assert!(Arc::ptr_eq(
        &display,
        &slot.publish_shared(previous).unwrap()
    ));
    assert_eq!(*slot.latest().unwrap(), [4, 2, 3, 255]);
    assert_eq!(slot.updates(), 3);
}
