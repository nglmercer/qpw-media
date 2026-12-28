use qpw_devices::{list, Kind};

fn main() -> std::io::Result<()> {
    for kind in [Kind::AudioInput, Kind::AudioOutput, Kind::Video] {
        let devices = list(kind)?;
        println!("{kind:?} ({})", devices.len());
        for device in devices {
            println!("  {}  {}", device.name, device.path.to_string_lossy());
        }
    }
    Ok(())
}
