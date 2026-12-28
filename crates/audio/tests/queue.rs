use qpw_audio::{sample_ring, AudioError, AudioFormat, AudioQueue};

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

#[test]
fn sample_ring_drops_only_the_excess_and_preserves_float_bits() {
    let (mut writer, mut reader) = sample_ring(3);
    let mut output = [9.0; 4];
    let samples = [f32::from_bits(0x7fc0_1234), -0.0, f32::INFINITY, 1.0];
    for _ in 0..12 {
        assert_eq!(writer.write(&samples), 3);
        assert_eq!(
            (writer.space(), writer.backlog(), reader.available()),
            (0, 3, 3)
        );
        assert_eq!(reader.read(&mut output[..2]), 2);
        assert_eq!(reader.read(&mut output[2..]), 1);
        assert_eq!(
            output.map(f32::to_bits),
            [
                samples[0].to_bits(),
                (-0.0f32).to_bits(),
                f32::INFINITY.to_bits(),
                9.0f32.to_bits()
            ]
        );
        assert_eq!(writer.space(), 3);
    }
    assert_eq!(writer.write(&samples[..1]), 1);
    reader.clone().clear();
    assert_eq!(reader.available(), 0);
    assert_eq!(writer.write(&[3.0, 4.0, 5.0]), 3);
    assert_eq!(reader.read(&mut output), 3);
    assert_eq!(output, [3.0, 4.0, 5.0, 9.0]);
}

#[test]
fn device_and_consumer_share_only_published_prefixes() {
    const COUNT: usize = 50_000;
    let (mut writer, mut reader) = sample_ring(37);
    let producer = std::thread::spawn(move || {
        let data: Vec<_> = (0..COUNT).map(|n| n as f32).collect();
        let mut pending = &data[..];
        while !pending.is_empty() {
            let n = writer.write(&pending[..pending.len().min(11)]);
            if n == 0 {
                std::thread::yield_now();
            }
            pending = &pending[n..];
        }
    });
    let mut count = 0;
    let mut output = [0.0; 23];
    while count < COUNT {
        let n = reader.read(&mut output);
        if n == 0 {
            std::thread::yield_now();
        }
        for &sample in &output[..n] {
            assert_eq!(sample, count as f32);
            count += 1;
        }
    }
    producer.join().unwrap();
}

#[test]
fn reader_handoff_never_duplicates_or_rewinds_a_block() {
    let (mut writer, mut next) = sample_ring(4096);
    let mut previous = next.clone();
    let input: Vec<f32> = (0..4096).map(|n| n as f32).collect();
    assert_eq!(writer.write(&input), input.len());
    let barrier = std::sync::Barrier::new(2);
    let take = |reader: &mut qpw_audio::SampleReader| {
        let mut out = vec![0.0; 4096];
        barrier.wait();
        let n = reader.read(&mut out);
        out.truncate(n);
        out
    };
    std::thread::scope(|scope| {
        let old = scope.spawn(|| take(&mut previous));
        let new = take(&mut next);
        let old = old.join().unwrap();
        assert!(old.is_empty() || new.is_empty());
        assert_eq!([old, new].concat(), input);
    });
    assert_eq!(writer.space(), writer.capacity());
}
