//! Direct ALSA Sequencer subscriptions. Linux forwards events between
//! subscribed ports, including after the control client closes.

mod abi;
#[cfg(test)]
mod tests;

use self::abi::{Address, ClientInfo, Command, Control, Name, PortInfo, Query, Subscription};
use crate::{Backend, Device, Direction, Port, Route, Snapshot};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, ErrorKind},
};

const READ: u32 = 1;
const WRITE: u32 = 1 << 1;
const SUBS_READ: u32 = 1 << 5;
const SUBS_WRITE: u32 = 1 << 6;
const NO_EXPORT: u32 = 1 << 7;
const INACTIVE: u32 = 1 << 8;
const ENXIO: i32 = 6;

// Retain client:port encoded in two 16-bit fields for existing graph IDs.
// Duplex ports use a separate logical ID for their writable side.
const DUPLEX_SINK: u64 = 1 << 32;

/// ALSA Sequencer control client. This session creates no event ports.
#[derive(Debug)]
pub struct Sequencer {
    file: File,
    client: u8,
}

impl Sequencer {
    /// Open the Linux control device and name our own sequencer client.
    pub fn open() -> io::Result<Self> {
        let mut file = File::options()
            .read(true)
            .write(true)
            .open("/dev/snd/seq")?;
        let client = initialize(&mut file)?;
        Ok(Self { file, client })
    }
}

impl Backend for Sequencer {
    fn snapshot(&mut self) -> io::Result<Snapshot> {
        discover(&mut self.file, self.client)
    }

    fn connect(&mut self, route: Route) -> io::Result<()> {
        patch(&mut self.file, route, true)
    }

    fn disconnect(&mut self, route: Route) -> io::Result<()> {
        patch(&mut self.file, route, false)
    }
}

fn initialize(control: &mut impl Control) -> io::Result<u8> {
    let mut id = -1;
    control.run(Command::ClientId(&mut id))?;
    let client = u8::try_from(id).map_err(|_| ErrorKind::InvalidData)?;
    let mut info = ClientInfo::at(id);
    control.run(Command::GetClient(&mut info))?;
    info.name = Name::default();
    info.name.0[..8].copy_from_slice(b"qpw-midi");
    control.run(Command::SetClient(&mut info))?;
    Ok(client)
}

impl Address {
    fn id(self) -> u64 {
        (u64::from(self.client) << 16) | u64::from(self.port)
    }

    fn decode(id: u64) -> io::Result<Self> {
        if id & !(DUPLEX_SINK | 0x00ff_00ff) != 0 {
            return Err(ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            client: (id >> 16) as u8,
            port: id as u8,
        })
    }
}

impl PortInfo {
    fn endpoint(&self, direction: Direction) -> Option<(u64, bool)> {
        let (required, subs, tag) = match direction {
            Direction::Source => (READ, SUBS_READ, 0),
            Direction::Sink => (
                WRITE,
                SUBS_WRITE,
                if self.caps & READ == 0 {
                    0
                } else {
                    DUPLEX_SINK
                },
            ),
        };
        let allowed = self.caps & (subs | NO_EXPORT | INACTIVE) == subs;
        (self.caps & required != 0).then_some((self.address.id() | tag, allowed))
    }
}

fn discover(control: &mut impl Control, own: u8) -> io::Result<Snapshot> {
    // A port can disappear between enumerating clients and asking for their
    // subscribers. Rebuild once before reporting a persistent failure.
    match scan(control, own) {
        Err(e) if e.raw_os_error() == Some(ENXIO) => scan(control, own),
        result => result,
    }
}

fn next(control: &mut impl Control, command: Command<'_>) -> io::Result<bool> {
    match control.run(command) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn scan(control: &mut impl Control, own: u8) -> io::Result<Snapshot> {
    let mut view = Snapshot::default();
    let mut sinks = BTreeMap::new();
    let mut previous = -1;
    loop {
        let mut client = ClientInfo::at(previous);
        if !next(control, Command::NextClient(&mut client))? {
            break;
        }
        if client.id <= previous {
            return Err(ErrorKind::InvalidData.into());
        }
        previous = client.id;
        let id = u8::try_from(client.id).map_err(|_| ErrorKind::InvalidData)?;
        if id == own {
            continue;
        }
        view.devices.push(Device {
            id: u64::from(id),
            name: client.name.text(),
        });

        // The sequencer increments this byte before the search. 255 wraps to 0.
        let mut cursor = Address {
            client: id,
            port: u8::MAX,
        };
        loop {
            let mut info = PortInfo::at(cursor);
            if !next(control, Command::NextPort(&mut info))? {
                break;
            }
            if info.address.client != id
                || info.address.port == u8::MAX
                || (cursor.port != u8::MAX && info.address.port <= cursor.port)
            {
                return Err(ErrorKind::InvalidData.into());
            }
            cursor = info.address;
            for direction in [Direction::Source, Direction::Sink] {
                if let Some((port, connectable)) = info.endpoint(direction) {
                    if direction == Direction::Sink {
                        sinks.insert(cursor, port);
                    }
                    view.ports.push(Port {
                        id: port,
                        device: u64::from(id),
                        name: info.name.text(),
                        direction,
                        connectable,
                    });
                }
            }
        }
    }

    // Resolve destinations only after seeing every client, including duplex
    // sinks whose logical ID differs from their physical address.
    let mut routes = BTreeSet::new();
    for port in &view.ports {
        if port.direction != Direction::Source {
            continue;
        }
        let root = Address::decode(port.id)?;
        for index in 0..i32::MAX {
            let mut query = Query::at(root, index);
            if !next(control, Command::Subscriber(&mut query))? {
                break;
            }
            if let Some(&sink) = sinks.get(&query.destination) {
                routes.insert(Route {
                    source: port.id,
                    sink,
                });
            }
            if index + 1 >= query.count {
                break;
            }
        }
    }
    view.routes.extend(routes);
    Ok(view)
}

fn endpoint(control: &mut impl Control, id: u64, direction: Direction) -> io::Result<Address> {
    let address = Address::decode(id)?;
    let mut info = PortInfo::at(address);
    control.run(Command::GetPort(&mut info))?;
    match info.endpoint(direction) {
        Some((actual, _)) if actual != id => Err(ErrorKind::InvalidInput.into()),
        Some((_, false)) => Err(ErrorKind::PermissionDenied.into()),
        Some((_, true)) => Ok(address),
        None => Err(ErrorKind::InvalidInput.into()),
    }
}

fn patch(control: &mut impl Control, route: Route, connect: bool) -> io::Result<()> {
    let source = endpoint(control, route.source, Direction::Source)?;
    let destination = endpoint(control, route.sink, Direction::Sink)?;
    let mut sub = Subscription::between(source, destination);
    control.run(if connect {
        Command::Subscribe(&mut sub)
    } else {
        Command::Unsubscribe(&mut sub)
    })
}
