use qpw_audio::{AudioError, AudioFormat, AudioQueue};

fn stereo() -> AudioFormat {
    AudioFormat::new(48_000, 2).unwrap()
}

#[test]
fn overflow_and_starvation_count_whole_frames_across_wraps() {
    let mut queue = AudioQueue::new(stereo(), 2).unwrap();
    assert_eq!(queue.push(&[0.1, 0.2, 0.3, 0.4]).unwrap(), 2);
    let mut first = [0.0; 2];
    assert_eq!(queue.pop(&mut first).unwrap(), 1);
    assert_eq!(first, [0.1, 0.2]);
    assert_eq!(queue.push(&[0.5, f32::NAN, 0.7, 0.8]).unwrap(), 1);
    assert_eq!(queue.dropped(), 1);
    let mut last = [1.0; 6];
    assert_eq!(queue.pop(&mut last).unwrap(), 2);
    assert_eq!(last, [0.3, 0.4, 0.5, 0.0, 0.0, 0.0]);
    assert_eq!(queue.missing(), 1);
    assert_eq!(queue.pop(&mut last).unwrap(), 0);
    assert_eq!(last, [0.0; 6]);
    assert_eq!(queue.missing(), 4);
}

#[test]
fn invalid_operations_are_atomic() {
    for size in [0, usize::MAX, 16 * 1024 * 1024] {
        assert!(matches!(
            AudioQueue::new(stereo(), size),
            Err(AudioError::InvalidCapacity)
        ));
    }
    let mut q = AudioQueue::new(stereo(), 2).unwrap();
    q.push(&[0.5, 0.25]).unwrap();
    assert!(q.push(&[1.0]).is_err());
    let mut broken = [1.0; 3];
    assert!(q.pop(&mut broken).is_err());
    assert_eq!(broken, [1.0; 3]);
    assert_eq!((q.len(), q.dropped(), q.missing()), (1, 0, 0));
    q.clear();
    assert!(q.is_empty());
}
