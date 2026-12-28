//! Ownership of pending takes and publication on the destination filesystem.

use crate::{repair_wav_header, RecorderError, WavHeader};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A recoverable interrupted or unsaved take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredRecording {
    pub path: PathBuf,
    pub header: WavHeader,
    pub modified: Option<SystemTime>,
}

/// Location used by [`crate::RecorderWriter::start_pending`].
pub fn pending_recording_dir(base: impl AsRef<Path>) -> PathBuf {
    base.as_ref().join("pending")
}

fn nonce() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let clock = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{serial:x}", clock.as_nanos(), std::process::id())
}

pub(crate) fn pending_path(base: &Path) -> PathBuf {
    pending_recording_dir(base).join(format!("recording-{}.wav.part", nonce()))
}

/// Repair regular .wav.part files in this directory, newest first. Corrupt
/// files, symlinks and inaccessible takes are left alone. Run between sessions.
pub fn scan_pending_recordings(
    directory: impl AsRef<Path>,
) -> Result<Vec<RecoveredRecording>, RecorderError> {
    let entries = match fs::read_dir(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut takes = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_name().as_encoded_bytes().ends_with(b".wav.part")
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let path = entry.path();
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        if let Ok(header) = repair_wav_header(&path) {
            takes.push(RecoveredRecording {
                path,
                header,
                modified,
            });
        }
    }
    takes.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(takes)
}

/// Suggest a free filename, adding a numeric suffix when needed. This is a
/// hint for a file picker. Use exclusive creation when actually writing.
pub fn unique_recording_path(
    directory: impl AsRef<Path>,
    stem: &str,
    extension: &str,
) -> Result<PathBuf, RecorderError> {
    let base = directory.as_ref();
    if [stem, extension]
        .iter()
        .any(|part| part.trim().is_empty() || part.contains(['/', '\\']))
    {
        return Err(RecorderError::InvalidPath(
            "expected a file name and extension".into(),
        ));
    }
    fs::create_dir_all(base)?;
    let mut path = base.join(format!("{stem}.{extension}"));
    for index in 1..=u32::MAX {
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e.into()),
            Ok(_) => path = base.join(format!("{stem} ({index}).{extension}")),
        }
    }
    Err(RecorderError::InvalidPath(
        "no unused recording name".into(),
    ))
}

/// Default stem with a UTC timestamp.
pub fn default_recording_filename(time: SystemTime) -> String {
    render_recording_filename("Recording {date} {time}", time)
}

/// Expand {date} and {time} in UTC and replace path separators, controls and
/// reserved punctuation. Pre-epoch timestamps use the Unix epoch.
pub fn render_recording_filename(template: &str, time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (year, month, day) = calendar(seconds / 86_400);
    let hour = seconds / 3600 % 24;
    let minute = seconds / 60 % 60;
    let second = seconds % 60;
    let name = template
        .replace("{date}", &format!("{year:04}-{month:02}-{day:02}"))
        .replace("{time}", &format!("{hour:02}-{minute:02}-{second:02}"))
        .replace(|c: char| c.is_control() || r#"/\\:*?"<>|"#.contains(c), "-");
    match name.trim_matches(|c: char| c.is_whitespace() || c == '.') {
        "" => "Recording".into(),
        value => value.into(),
    }
}

fn calendar(days: u64) -> (u64, usize, u64) {
    // Gregorian dates repeat every 400 years, including the century rule.
    let mut year = 1970 + 400 * (days / 146_097);
    let mut rest = days % 146_097;
    let mut months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    loop {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let length = 365 + u64::from(leap);
        if rest < length {
            months[1] += u64::from(leap);
            break;
        }
        year += 1;
        rest -= length;
    }
    let mut month = 0;
    while rest >= months[month] {
        rest -= months[month];
        month += 1;
    }
    (year, month + 1, rest + 1)
}

/// Copy a take without replacing an existing destination or deleting the source.
pub fn copy_recording_preserving_source(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> Result<(), RecorderError> {
    publish(source.as_ref(), destination.as_ref(), false)
}

/// Replace a destination using a fully written sibling file, keeping the
/// pending source even after success.
pub fn replace_recording_preserving_source(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> Result<(), RecorderError> {
    publish(source.as_ref(), destination.as_ref(), true)
}

/// Publish a replacement, then attempt to remove the pending file. A cleanup
/// failure leaves a recoverable duplicate and the save still succeeds.
pub fn copy_recording(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> Result<(), RecorderError> {
    publish(source.as_ref(), destination.as_ref(), true)?;
    let _ = fs::remove_file(source);
    Ok(())
}

fn publish(source: &Path, destination: &Path, replace: bool) -> Result<(), RecorderError> {
    let parent = destination
        .parent()
        .ok_or_else(|| RecorderError::InvalidPath("missing file name".into()))?;
    let mut input = File::open(source)?;
    fs::create_dir_all(parent)?;
    if source == destination
        || (destination.try_exists()? && source.canonicalize()? == destination.canonicalize()?)
    {
        return Err(RecorderError::InvalidPath(
            "source and destination are identical".into(),
        ));
    }

    // Keep staging files on the target filesystem even if the pending
    // directory is on a different drive. A create_new failure owns nothing.
    let staging = if replace {
        parent.join(format!(".qpw-{}.tmp", nonce()))
    } else {
        destination.to_owned()
    };
    let mut output = File::create_new(&staging)?;
    let copied = io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
    drop(output);
    let published = match copied {
        Ok(()) if replace => fs::rename(&staging, destination),
        other => other,
    };
    if let Err(error) = published {
        let _ = fs::remove_file(staging);
        return Err(error.into());
    }
    Ok(())
}
