//! WinMM device-to-device MIDI routing. Device indices are resolved before
//! each connection. Only active routes own handles.

mod system;
#[cfg(test)]
mod tests;

use crate::{Backend, Device, Direction, Port, Route, Snapshot};
use std::{collections::BTreeMap, io, sync::Arc};

/// A WinMM session. A snapshot lists all endpoints, but only routes that were
/// established in this session. Dropping the session releases its routes.
pub struct WinMidi(Routing<system::WinMm>);

impl WinMidi {
    /// Start with an empty routing table. Discovery and device opens are lazy.
    pub fn open() -> io::Result<Self> {
        Ok(Self(Routing::new(system::WinMm)))
    }
}

impl Backend for WinMidi {
    fn snapshot(&mut self) -> io::Result<Snapshot> {
        Ok(self.0.scan()?.snapshot)
    }

    fn connect(&mut self, route: Route) -> io::Result<()> {
        self.0.connect(route)
    }

    fn disconnect(&mut self, route: Route) -> io::Result<()> {
        self.0.disconnect(route)
    }
}

impl std::fmt::Debug for WinMidi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinMidi")
            .field("routes", &self.0.routes.len())
            .finish()
    }
}

// WinMM uses separate device index spaces for input and output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Address {
    direction: Direction,
    index: u32,
}

struct Description {
    name: String,
    interface: Option<String>,
    manufacturer: u16,
    product: u16,
    version: u32,
}

trait Driver {
    /// The last owner closes the OS handle. It must also stop active inputs.
    type Handle;

    fn count(&self, direction: Direction) -> u32;
    fn describe(&self, address: Address) -> io::Result<Description>;
    fn open(&self, address: Address) -> io::Result<Self::Handle>;
    fn start(&self, input: &Self::Handle) -> io::Result<()>;
    fn connect(&self, input: &Self::Handle, output: &Self::Handle) -> io::Result<()>;
    fn disconnect(&self, input: &Self::Handle, output: &Self::Handle) -> io::Result<()>;
}

#[derive(Default)]
struct Inventory {
    snapshot: Snapshot,
    addresses: BTreeMap<u64, Address>,
}

impl Inventory {
    fn discover(driver: &impl Driver) -> io::Result<Self> {
        let mut inventory = Self::default();
        for (direction, label, tag) in [
            (Direction::Source, "input", 1_u64),
            (Direction::Sink, "output", 2_u64),
        ] {
            let mut counts = BTreeMap::new();
            for index in 0..driver.count(direction) {
                let address = Address { direction, index };
                let info = driver.describe(address)?;
                // Retain the identity format of existing saved graphs. The
                // occurrence is a last resort for indistinguishable devices.
                let mut key = info.interface.unwrap_or_else(|| {
                    format!(
                        "fallback:{label}:{:04x}:{:04x}:{:08x}:{}",
                        info.manufacturer,
                        info.product,
                        info.version,
                        info.name.trim()
                    )
                });
                let n = counts.entry(key.clone()).or_insert(0_u32);
                *n += 1;
                if *n > 1 {
                    key.push_str(&format!("#{n}"));
                }
                let hash = identity(label, &key);
                let id = (4_u64 << 52) | hash;
                if inventory.addresses.insert(id, address).is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "conflicting WinMM port IDs",
                    ));
                }
                let device = (tag << 52) | hash;
                inventory.snapshot.devices.push(Device {
                    id: device,
                    name: info.name,
                });
                inventory.snapshot.ports.push(Port {
                    id,
                    device,
                    name: "midi".into(),
                    direction,
                    connectable: true,
                });
            }
        }
        Ok(inventory)
    }

    fn resolve(&self, port: u64, expected: Direction) -> io::Result<Address> {
        let address = self
            .addresses
            .get(&port)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown WinMM port"))?;
        if address.direction != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "wrong WinMM port direction",
            ));
        }
        Ok(*address)
    }
}

// Lower 52 bits of FNV-1a. The high bits are reserved for resource type
// and the host namespace. Zero is reserved by the graph.
fn identity(label: &str, key: &str) -> u64 {
    let hash = format!("winmm-midi:{label}:{key}")
        .bytes()
        .fold(14695981039346656037_u64, |value, byte| {
            (value ^ u64::from(byte)).wrapping_mul(1099511628211)
        });
    (hash & ((1_u64 << 52) - 1)).max(1)
}

struct Pair<H> {
    input: Arc<H>,
    output: Arc<H>,
}

struct Routing<D: Driver> {
    driver: D,
    routes: BTreeMap<Route, Pair<D::Handle>>,
}

impl<D: Driver> Routing<D> {
    fn new(driver: D) -> Self {
        Self {
            driver,
            routes: BTreeMap::new(),
        }
    }

    fn scan(&mut self) -> io::Result<Inventory> {
        // A failed inventory must never tear down working routes.
        let mut inventory = Inventory::discover(&self.driver)?;
        self.routes.retain(|route, pair| {
            let present = inventory.addresses.contains_key(&route.source)
                && inventory.addresses.contains_key(&route.sink);
            if present {
                inventory.snapshot.routes.push(*route);
            } else {
                // If the driver already invalidated a handle, release our
                // references anyway so a later reconnect can open it again.
                let _ = self.driver.disconnect(&pair.input, &pair.output);
            }
            present
        });
        Ok(inventory)
    }

    fn connect(&mut self, route: Route) -> io::Result<()> {
        // Resolve current system indices without retiring other links. Only
        // snapshot() can publish a change to the rest of the patchbay.
        let inventory = Inventory::discover(&self.driver)?;
        let source = inventory.resolve(route.source, Direction::Source)?;
        let sink = inventory.resolve(route.sink, Direction::Sink)?;
        if self.routes.contains_key(&route) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "duplicate WinMM route",
            ));
        }
        // Keep new handles local until every operation succeeds. Early
        // returns close just the handles that no other route still uses.
        let existing = self.routes.iter().find(|(r, _)| r.source == route.source);
        let input = match existing {
            Some((_, p)) => p.input.clone(),
            None => Arc::new(self.driver.open(source)?),
        };
        let output = match self.routes.iter().find(|(r, _)| r.sink == route.sink) {
            Some((_, p)) => p.output.clone(),
            None => Arc::new(self.driver.open(sink)?),
        };
        self.driver.connect(&input, &output)?;
        if existing.is_none() {
            if let Err(error) = self.driver.start(&input) {
                let _ = self.driver.disconnect(&input, &output);
                return Err(error);
            }
        }
        self.routes.insert(route, Pair { input, output });
        Ok(())
    }

    fn disconnect(&mut self, route: Route) -> io::Result<()> {
        let pair = self
            .routes
            .get(&route)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown WinMM route"))?;
        self.driver.disconnect(&pair.input, &pair.output)?;
        self.routes.remove(&route);
        Ok(())
    }
}

impl<D: Driver> Drop for Routing<D> {
    fn drop(&mut self) {
        for pair in self.routes.values() {
            let _ = self.driver.disconnect(&pair.input, &pair.output);
        }
        self.routes.clear();
    }
}
