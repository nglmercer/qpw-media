use super::*;

const PRODUCER: Address = Address { client: 0, port: 0 };
const MIXER: Address = Address {
    client: 42,
    port: 3,
};
const MONITOR: Address = Address {
    client: 42,
    port: 9,
};
const OWN: u8 = 128;

fn missing() -> io::Error {
    ErrorKind::NotFound.into()
}

/// Exercises the real discovery and patching paths without opening a device.
#[derive(Default)]
struct Fake {
    name: String,
    links: Vec<(Address, Address)>,
    lost_once: bool,
    broken: bool,
    enumerations: usize,
}

impl Fake {
    fn describe(port: &mut PortInfo) -> io::Result<()> {
        port.caps = match port.address {
            PRODUCER => READ | SUBS_READ,
            MIXER => READ | SUBS_READ | WRITE | SUBS_WRITE,
            MONITOR => WRITE | SUBS_WRITE,
            Address {
                client: 42,
                port: 10,
            } => READ | SUBS_READ | NO_EXPORT,
            Address {
                client: 42,
                port: 11,
            } => WRITE | SUBS_WRITE | INACTIVE,
            Address {
                client: 42,
                port: 12,
            } => WRITE,
            _ => return Err(missing()),
        };
        port.name.0[..5].copy_from_slice(b"MIDI\0");
        Ok(())
    }
}

impl Control for Fake {
    fn run(&mut self, cmd: Command<'_>) -> io::Result<()> {
        match cmd {
            Command::ClientId(id) => *id = OWN.into(),
            Command::GetClient(info) => assert_eq!(info.id, i32::from(OWN)),
            Command::SetClient(info) => self.name = info.name.text(),
            Command::NextClient(info) => {
                if info.id == -1 {
                    self.enumerations += 1;
                }
                info.id = [0, 42, i32::from(OWN)]
                    .into_iter()
                    .find(|&n| n > info.id)
                    .ok_or_else(missing)?;
                info.name.0[..4].copy_from_slice(b"S\xffQ\0");
            }
            Command::NextPort(info) => {
                assert_ne!(info.address.client, OWN);
                if self.broken {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                let mut num = info.address.port.wrapping_add(1);
                while num < 254 {
                    info.address.port = num;
                    if Self::describe(info).is_ok() {
                        return Ok(());
                    }
                    num += 1;
                }
                return Err(missing());
            }
            Command::GetPort(info) => Self::describe(info)?,
            Command::Subscriber(query) => {
                if std::mem::take(&mut self.lost_once) {
                    return Err(io::Error::from_raw_os_error(ENXIO));
                }
                let mut matches = self
                    .links
                    .iter()
                    .filter(|(source, _)| *source == query.root);
                query.count = matches.clone().count() as i32;
                query.destination = matches.nth(query.index as usize).ok_or_else(missing)?.1;
            }
            Command::Subscribe(sub) => self.links.push((sub.source, sub.destination)),
            Command::Unsubscribe(sub) => {
                let pair = (sub.source, sub.destination);
                let index = self
                    .links
                    .iter()
                    .position(|p| *p == pair)
                    .ok_or_else(missing)?;
                self.links.remove(index);
            }
        }
        Ok(())
    }
}

#[test]
fn enumerates_devices_duplex_ports_and_read_only_links() {
    let mut fake = Fake::default();
    assert_eq!(initialize(&mut fake).unwrap(), OWN);
    assert_eq!(fake.name, "qpw-midi");
    let hidden = Address {
        client: OWN,
        port: 1,
    };
    let private = Address {
        client: 42,
        port: 10,
    };
    fake.links.extend([
        (PRODUCER, MIXER),
        (PRODUCER, MIXER),
        (MIXER, MONITOR),
        (MIXER, hidden),
        (private, MONITOR),
    ]);
    let view = discover(&mut fake, OWN).unwrap();
    view.validate().unwrap();
    assert_eq!(view.devices.len(), 2);
    assert_eq!(view.devices[0].name, "S\u{fffd}Q");
    assert_eq!(view.ports.len(), 7);
    assert_eq!(view.routes.len(), 3);
    assert_eq!(view.port(0).unwrap().direction, Direction::Source);
    assert_eq!(view.port(MIXER.id()).unwrap().direction, Direction::Source);
    assert_eq!(
        view.port(MIXER.id() | DUPLEX_SINK).unwrap().direction,
        Direction::Sink
    );
    assert_eq!(
        view.destinations(0).collect::<Vec<_>>(),
        [MIXER.id() | DUPLEX_SINK]
    );
    assert!(view.editable(Route {
        source: MIXER.id(),
        sink: MONITOR.id()
    }));
    for n in 10..=12 {
        assert!(!view.port((42 << 16) | n).unwrap().connectable);
    }
}

#[test]
fn creates_and_removes_subscriptions_using_physical_addresses() {
    let mut fake = Fake::default();
    let a = Route {
        source: PRODUCER.id(),
        sink: MIXER.id() | DUPLEX_SINK,
    };
    let b = Route {
        source: PRODUCER.id(),
        sink: MONITOR.id(),
    };
    patch(&mut fake, a, true).unwrap();
    patch(&mut fake, b, true).unwrap();
    assert_eq!(fake.links, [(PRODUCER, MIXER), (PRODUCER, MONITOR)]);
    patch(&mut fake, a, false).unwrap();
    assert_eq!(discover(&mut fake, OWN).unwrap().routes, vec![b]);
    assert_eq!(
        patch(&mut fake, a, false).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn stale_invalid_or_read_only_addresses_cannot_patch_other_ports() {
    let mut fake = Fake::default();
    for (sink, expected) in [
        (MIXER.id(), ErrorKind::InvalidInput),
        (MONITOR.id() | DUPLEX_SINK, ErrorKind::InvalidInput),
        (MONITOR.id() | (1 << 40), ErrorKind::InvalidInput),
        (MONITOR.id() | 0x100, ErrorKind::InvalidInput),
        ((42 << 16) | 11, ErrorKind::PermissionDenied),
        ((42 << 16) | 4, ErrorKind::NotFound),
    ] {
        let route = Route {
            source: PRODUCER.id(),
            sink,
        };
        assert_eq!(patch(&mut fake, route, true).unwrap_err().kind(), expected);
    }
    assert!(fake.links.is_empty());
}

#[test]
fn rescan_disappearance_once_and_surface_other_errors() {
    let mut fake = Fake {
        lost_once: true,
        ..Fake::default()
    };
    discover(&mut fake, OWN).unwrap().validate().unwrap();
    assert_eq!(fake.enumerations, 2);
    fake.broken = true;
    assert_eq!(
        discover(&mut fake, OWN).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(fake.enumerations, 3);
}
