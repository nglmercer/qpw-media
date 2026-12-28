use crate::{Device, Kind};
use std::{fs, io, path::Path};

pub(super) fn list(kind: Kind) -> io::Result<Vec<Device>> {
    let class = match kind {
        Kind::AudioInput | Kind::AudioOutput => "/sys/class/sound",
        Kind::Video => "/sys/class/video4linux",
    };
    let entries = match fs::read_dir(class) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut devices = Vec::new();
    for entry in entries {
        let entry = entry?;
        let node = entry.file_name();
        let Some(node) = node.to_str() else { continue };
        let Some((path, label)) = identify(kind, node) else {
            continue;
        };
        let name = match fs::read_to_string(Path::new(class).join(label)) {
            Ok(s) if !s.trim().is_empty() => s.trim().to_owned(),
            _ => node.to_owned(),
        };
        devices.push(Device {
            path: path.into(),
            name,
        });
    }
    Ok(devices)
}

// ALSA PCM nodes encode card, device and direction. Ignore controls and MIDI.
fn identify(kind: Kind, node: &str) -> Option<(String, String)> {
    let suffix = match kind {
        Kind::AudioInput => 'c',
        Kind::AudioOutput => 'p',
        Kind::Video => {
            node.strip_prefix("video")?.parse::<u32>().ok()?;
            return Some((format!("/dev/{node}"), format!("{node}/name")));
        }
    };
    let (card, device) = node
        .strip_prefix("pcmC")?
        .strip_suffix(suffix)?
        .split_once('D')?;
    let card = card.parse::<u32>().ok()?;
    device.parse::<u32>().ok()?;
    Some((format!("/dev/snd/{node}"), format!("card{card}/id")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_pcm_directions_and_device_classes() {
        assert_eq!(
            identify(Kind::AudioInput, "pcmC10D2c"),
            Some(("/dev/snd/pcmC10D2c".into(), "card10/id".into()))
        );
        assert_eq!(
            identify(Kind::AudioOutput, "pcmC1D3p"),
            Some(("/dev/snd/pcmC1D3p".into(), "card1/id".into()))
        );
        for name in [
            "controlC0",
            "pcmCxD1p",
            "pcmC1D0c",
            "seq",
            "video0",
            "midiC1D0",
        ] {
            assert_eq!(identify(Kind::AudioOutput, name), None);
        }
        assert_eq!(
            identify(Kind::Video, "video15"),
            Some(("/dev/video15".into(), "video15/name".into()))
        );
        assert_eq!(identify(Kind::Video, "vbi0"), None);
    }
}
