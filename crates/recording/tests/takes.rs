use qpw_audio::{pcm::PcmFormat, wav};
use qpw_recording::*;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "qpw-recording-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stereo() -> AudioFormat {
    AudioFormat::new(48_000, 2).unwrap()
}

#[test]
fn paused_recording_drains_whole_frames_and_counts_only_active_losses() {
    let dir = Directory::new();
    let (mut sink, mut writer) = RecorderWriter::start_pending_paused(&dir.0, stereo(), 2).unwrap();
    assert_eq!(sink.push(&[1.0; 20]), 10);
    assert_eq!(sink.queue_depth(), 0);
    assert_eq!(writer.status().writer_state, RecorderWriterState::Starting);
    writer.resume().unwrap();
    assert_eq!(sink.push(&[2.0, -0.75, 1.0, f32::NAN, 3.0, 3.0, 0.1]), 2);
    writer.request_stop().unwrap();
    assert!(writer.resume().is_err());
    assert_eq!(sink.push(&[0.0; 100]), 50);
    let deadline = Instant::now() + Duration::from_secs(5);
    let take = loop {
        if let Some(take) = writer.poll().unwrap() {
            break take;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert_eq!(writer.poll().unwrap(), None);
    assert_eq!(writer.status().queue_depth, 0);
    assert_eq!(writer.status().writer_state, RecorderWriterState::Finished);
    assert_eq!((take.frames_written, take.dropped_frames), (2, 1));
    assert_eq!(take.file_bytes, 44 + 16);
    let mut reader = wav::Reader::new(File::open(take.temporary_path).unwrap()).unwrap();
    let mut data = [0.0; 4];
    assert_eq!(reader.read_frames(&mut data).unwrap(), 2);
    assert_eq!(data, [2.0, -0.75, 1.0, 0.0]);
}

#[test]
fn completed_take_matches_accepted_prefixes_during_a_concurrent_stop() {
    let dir = Directory::new();
    let (mut sink, mut writer) = RecorderWriter::start_pending(&dir.0, stereo(), 64).unwrap();
    let block = [0.5; 34];
    assert_eq!(sink.push(&block), 17);
    let producer = std::thread::spawn(move || {
        for _ in 0..500 {
            sink.push(&block);
        }
    });
    let take = writer.finish().unwrap();
    producer.join().unwrap();
    assert!((17..=17 * 501).contains(&take.frames_written));
    assert_eq!(writer.status().queue_depth, 0);
    assert_eq!(
        read_wav_header(take.temporary_path).unwrap().frames,
        take.frames_written
    );
}

#[test]
fn invalid_requests_and_worker_failures_do_not_replace_existing_files() {
    let dir = Directory::new();
    let path = dir.0.join("exists.wav.part");
    fs::write(&path, b"keep").unwrap();
    for size in [0, usize::MAX] {
        assert!(RecorderWriter::start(stereo(), &path, size).is_err());
    }
    let (mut sink, mut writer) = RecorderWriter::start_paused(stereo(), &path, 4).unwrap();
    assert!(
        matches!(writer.finish(), Err(RecorderError::Io(e)) if e.kind() == ErrorKind::AlreadyExists)
    );
    assert_eq!(sink.push(&[0.0; 4]), 0);
    assert_eq!(sink.dropped_frames(), 2);
    assert_eq!(writer.status().writer_state, RecorderWriterState::Error);
    assert!(writer.status().last_error.is_some());
    assert!(writer.poll().is_err());
    drop(writer);
    assert_eq!(fs::read(path).unwrap(), b"keep");
}

#[test]
fn dropping_an_idle_take_cleans_up_the_placeholder_only() {
    let dir = Directory::new();
    let (mut sink, writer) = RecorderWriter::start_pending_paused(&dir.0, stereo(), 4).unwrap();
    let path = writer.temporary_path().to_owned();
    drop(writer);
    assert!(!path.exists());
    assert_eq!(sink.push(&[0.0; 4]), 2);
    let (mut sink, writer) = RecorderWriter::start_pending(&dir.0, stereo(), 4).unwrap();
    let path = writer.temporary_path().to_owned();
    sink.push(&[1.0, 2.0]);
    drop(writer);
    assert_eq!(read_wav_header(path).unwrap().frames, 1);
}

#[test]
fn interrupted_stereo_take_recovers_only_complete_frames() {
    let dir = Directory::new();
    let path = dir.0.join("first.wav.part");
    let mut writer = WavWriter::create(&path, stereo()).unwrap();
    assert!(writer.write_interleaved(&[1.0]).is_err());
    writer.write_interleaved(&[-0.5, 0.5]).unwrap();
    drop(writer);
    assert_eq!(read_wav_header(&path).unwrap().frames, 0);
    File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&[0xaa; 7])
        .unwrap();
    let invalid = dir.0.join("other.wav.part");
    let pcm = wav::compact_header(stereo(), PcmFormat::I16Le, 0).unwrap();
    fs::write(&invalid, pcm).unwrap();
    let ignored = dir.0.join("unrelated.wav");
    fs::copy(&path, &ignored).unwrap();
    let pending = scan_pending_recordings(&dir.0).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].header.frames, 1);
    assert_eq!(pending[0].path, path);
    assert_eq!(fs::metadata(&path).unwrap().len(), 52);
    assert_eq!(read_wav_header(&path).unwrap(), pending[0].header);
    assert_eq!(fs::read(invalid).unwrap(), pcm);
    assert_eq!(fs::metadata(ignored).unwrap().len(), 59);
}

#[test]
fn publication_handles_collisions_failed_replacements_and_path_aliases() {
    let dir = Directory::new();
    let pending = dir.0.join("take.wav.part");
    let saved = dir.0.join("take.wav");
    fs::write(&pending, b"first").unwrap();
    copy_recording_preserving_source(&pending, &saved).unwrap();
    fs::write(&pending, b"second").unwrap();
    assert!(copy_recording_preserving_source(&pending, &saved).is_err());
    assert_eq!(fs::read(&saved).unwrap(), b"first");
    let other = unique_recording_path(&dir.0, "take", "wav").unwrap();
    assert_eq!(other, dir.0.join("take (1).wav"));
    fs::create_dir(&other).unwrap();
    assert!(copy_recording(&pending, &other).is_err());
    assert!(copy_recording(&pending, other.join("..").join("take.wav.part")).is_err());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    replace_recording_preserving_source(&pending, &saved).unwrap();
    assert_eq!(fs::read(&pending).unwrap(), b"second");
    assert_eq!(fs::read(&saved).unwrap(), b"second");
    copy_recording(&pending, &saved).unwrap();
    assert!(!pending.exists());
}

#[test]
fn filenames_handle_leap_days_and_forbidden_characters() {
    let leap = UNIX_EPOCH + Duration::from_secs(951_782_400 + 3_723);
    assert_eq!(
        default_recording_filename(leap),
        "Recording 2000-02-29 01-02-03"
    );
    assert_eq!(
        render_recording_filename("..A/B:C? {date}", UNIX_EPOCH),
        "A-B-C- 1970-01-01"
    );
    assert_eq!(render_recording_filename("...", UNIX_EPOCH), "Recording");
}
