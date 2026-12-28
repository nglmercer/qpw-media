//! One virtual controller, two receivers and an unrelated destination.
use qpw_midi::{
    message::{Decoder, Encoder},
    Device, Direction, Port, Route, Snapshot,
};

#[test]
fn interleaved_clock_reaches_both_subscribers_with_independent_running_status() {
    let mut view = Snapshot::default();
    for id in 1..=4 {
        view.devices.push(Device {
            id,
            name: format!("test-{id}"),
        });
        view.ports.push(Port {
            id,
            device: id,
            name: "midi".into(),
            direction: if id == 1 {
                Direction::Source
            } else {
                Direction::Sink
            },
            connectable: true,
        });
    }
    view.routes
        .extend([Route { source: 1, sink: 2 }, Route { source: 1, sink: 3 }]);
    view.validate().unwrap();

    let mut outputs = [Vec::new(), Vec::new(), Vec::new()];
    let mut encoders = [Encoder::new(true), Encoder::new(true), Encoder::new(true)];
    let mut decoder = Decoder::new(&mut []);
    for (timestamp, bytes) in [(100, &[0xb0, 7, 90, 7][..]), (101, &[0xf8, 50])] {
        decoder.feed(timestamp, bytes, |packet| {
            let packet = packet.unwrap();
            for sink in view.destinations(1) {
                let index = sink as usize - 2;
                let mut buffer = [0; 3];
                let n = encoders[index].encode(packet, &mut buffer).unwrap();
                outputs[index].extend_from_slice(&buffer[..n]);
            }
        });
    }
    decoder.finish().unwrap();
    assert_eq!(outputs[0], [0xb0, 7, 90, 0xf8, 7, 50]);
    assert_eq!(outputs[1], outputs[0]);
    assert!(outputs[2].is_empty());
}
