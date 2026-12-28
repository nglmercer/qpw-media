use super::*;

type Event = Result<(u64, Vec<u8>), Error>;

fn decode(storage: &mut [u8], chunks: &[(u64, &[u8])]) -> Vec<Event> {
    let mut decoder = Decoder::new(storage);
    let mut events = Vec::new();
    for &(time, bytes) in chunks {
        decoder.feed(time, bytes, |event| {
            events.push(event.map(|p| (p.timestamp_us, p.bytes().to_vec())));
        });
    }
    if let Err(err) = decoder.finish() {
        events.push(Err(err));
    }
    events
}

#[test]
fn every_channel_voice_message_round_trips_with_running_status() {
    for channel in 0..16 {
        for (kind, len) in [
            (0x80, 3),
            (0x90, 3),
            (0xa0, 3),
            (0xb0, 3),
            (0xc0, 2),
            (0xd0, 2),
            (0xe0, 3),
        ] {
            let raw = [kind | channel, 0x7f, 0];
            let packet = Packet::new(9, &raw[..len]).unwrap();
            assert_eq!(packet.channel(), Some(channel));
            let mut encoder = Encoder::new(true);
            let mut out = [0; 6];
            assert_eq!(encoder.encode(packet, &mut out), Ok(len));
            assert_eq!(encoder.encode(packet, &mut out[len..]), Ok(len - 1));
            assert_eq!(
                decode(&mut [], &[(9, &out[..2 * len - 1])]),
                vec![Ok((9, raw[..len].to_vec())); 2]
            );
        }
    }
}

#[test]
fn real_time_bytes_interleave_without_consuming_data_or_running_status() {
    let events = decode(
        &mut [],
        &[
            (3, &[0x92, 60]),
            (4, &[0xf8, 100]),
            (5, &[61]),
            (6, &[0xf9, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff, 0]),
        ],
    );
    assert_eq!(
        events,
        [
            Ok((4, vec![0xf8])),
            Ok((3, vec![0x92, 60, 100])),
            Err(Error::InvalidStatus(0xf9)),
            Ok((6, vec![0xfa])),
            Ok((6, vec![0xfb])),
            Ok((6, vec![0xfc])),
            Err(Error::InvalidStatus(0xfd)),
            Ok((6, vec![0xfe])),
            Ok((6, vec![0xff])),
            Ok((5, vec![0x92, 61, 0])),
        ]
    );
}

#[test]
fn system_common_and_reserved_statuses_cancel_running_status() {
    for message in [
        &[0xf1, 1][..],
        &[0xf2, 0, 127],
        &[0xf3, 5],
        &[0xf6],
        &[0xf0, 0x7d, 0xf7],
    ] {
        let packet = Packet::new(1, message).unwrap();
        assert_eq!(packet.channel(), None);
        let mut encoder = Encoder::new(true);
        let note = Packet::new(1, &[0x80, 55, 0]).unwrap();
        let mut out = [0; 3];
        encoder.encode(note, &mut out).unwrap();
        encoder.encode(packet, &mut out).unwrap();
        assert_eq!(encoder.encode(note, &mut out), Ok(3));
        assert_eq!(
            decode(&mut [0; 4], &[(0, &[0xd3, 1]), (1, message), (2, &[123])]),
            [
                Ok((0, vec![0xd3, 1])),
                Ok((1, message.to_vec())),
                Err(Error::UnexpectedData(123))
            ]
        );
    }
    for status in [0xf4, 0xf5, 0xf7] {
        assert_eq!(
            decode(&mut [], &[(0, &[0xc0, 1, status, 0])]),
            [
                Ok((0, vec![0xc0, 1])),
                Err(Error::InvalidStatus(status)),
                Err(Error::UnexpectedData(0)),
            ]
        );
    }
}

#[test]
fn sysex_preserves_first_timestamp_and_allows_clock_inside_an_exact_fit() {
    let events = decode(
        &mut [0; 5],
        &[(8, &[0xf0, 0x7d]), (9, &[1, 0xf8]), (10, &[2, 0xf7])],
    );
    assert_eq!(
        events,
        [Ok((9, vec![0xf8])), Ok((8, vec![0xf0, 0x7d, 1, 2, 0xf7]))]
    );
}

#[test]
fn oversized_sysex_reports_once_then_recovers_at_eox_or_next_status() {
    for capacity in 0..=3 {
        let mut memory = [0; 3];
        let events = decode(
            &mut memory[..capacity],
            &[
                (1, &[0xf0, 0x7d, 2, 3, 4]),
                (2, &[0xfe, 6, 7, 0xf7, 0xf0, 0x7d, 1, 0xc1, 2]),
            ],
        );
        assert_eq!(
            events,
            [
                Err(Error::SysExOverflow),
                Ok((2, vec![0xfe])),
                Err(Error::SysExOverflow),
                Ok((2, vec![0xc1, 2])),
            ]
        );
    }
}

#[test]
fn bad_input_cannot_hide_the_next_valid_status() {
    assert_eq!(
        decode(
            &mut [0; 8],
            &[(1, &[0x90, 5, 0xf0, 0x7d, 0xf6, 0xc1, 0, 0xe0])]
        ),
        [
            Err(Error::Truncated(0x90)),
            Err(Error::Truncated(0xf0)),
            Ok((1, vec![0xf6])),
            Ok((1, vec![0xc1, 0])),
            Err(Error::Truncated(0xe0))
        ]
    );
    let mut rx = Decoder::new(&mut []);
    rx.feed(0, &[0x90, 60], |_| panic!("incomplete"));
    rx.reset();
    rx.feed(0, &[60], |event| {
        assert_eq!(event, Err(Error::UnexpectedData(60)))
    });
    assert_eq!(rx.finish(), Ok(()));
}

#[test]
fn encoding_is_atomic_and_real_time_preserves_compression() {
    let mut encoder = Encoder::new(true);
    let mut out = [0; 3];
    let note = Packet::new(0, &[0x90, 60, 1]).unwrap();
    let other = Packet::new(0, &[0x91, 60, 2]).unwrap();
    encoder.encode(note, &mut out).unwrap();
    assert_eq!(
        encoder.encode(other, &mut out[..2]),
        Err(Error::OutputTooSmall { needed: 3 })
    );
    assert_eq!(out, note.bytes());
    encoder
        .encode(Packet::new(0, &[0xf8]).unwrap(), &mut out)
        .unwrap();
    assert_eq!(encoder.encode(note, &mut out), Ok(2));
    assert_eq!(&out[..2], &[60, 1]);
    encoder.reset();
    assert_eq!(encoder.encode(note, &mut out), Ok(3));
}

#[test]
fn packet_validation_checks_boundaries_and_embedded_status() {
    for bytes in [&[][..], &[0xc0], &[0xc0, 1, 2], &[0xf0, 0x7d]] {
        assert_eq!(Packet::new(0, bytes), Err(Error::InvalidLength));
    }
    assert_eq!(Packet::new(0, &[0x21]), Err(Error::InvalidStatus(0x21)));
    assert_eq!(
        Packet::new(0, &[0x80, 0x80, 1]),
        Err(Error::InvalidData(0x80))
    );
    assert_eq!(
        Packet::new(0, &[0xf0, 0xf8, 0xf7]),
        Err(Error::InvalidData(0xf8))
    );
}
