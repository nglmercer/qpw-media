use crate::{Backend, Direction, Port, Route, Snapshot};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, ErrorKind},
};

impl Snapshot {
    /// Check all references, including observed routes that cannot be edited.
    pub fn validate(&self) -> io::Result<()> {
        let mut devices = BTreeSet::new();
        for device in &self.devices {
            if !devices.insert(device.id) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "duplicate MIDI device",
                ));
            }
        }
        let mut ports = BTreeMap::new();
        for port in &self.ports {
            if !devices.contains(&port.device) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "missing MIDI device",
                ));
            }
            if ports.insert(port.id, port.direction).is_some() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "duplicate MIDI port",
                ));
            }
        }
        let mut seen = BTreeSet::new();
        for &route in &self.routes {
            if ports.get(&route.source) != Some(&Direction::Source)
                || ports.get(&route.sink) != Some(&Direction::Sink)
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid MIDI route endpoints",
                ));
            }
            if !seen.insert(route) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "duplicate MIDI route",
                ));
            }
        }
        Ok(())
    }

    pub fn port(&self, id: u64) -> Option<&Port> {
        self.ports.iter().find(|p| p.id == id)
    }

    /// Iterate without copying an event for each recipient.
    pub fn destinations(&self, source: u64) -> impl Iterator<Item = u64> + '_ {
        self.routes
            .iter()
            .filter(move |r| r.source == source)
            .map(|r| r.sink)
    }

    /// Whether this pair can be edited. Existing read-only routes stay visible.
    pub fn editable(&self, route: Route) -> bool {
        self.check(route).is_ok()
    }

    fn check(&self, route: Route) -> io::Result<()> {
        for (id, dir) in [
            (route.source, Direction::Source),
            (route.sink, Direction::Sink),
        ] {
            let port = self.port(id).ok_or(ErrorKind::NotFound)?;
            if port.direction != dir {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "MIDI port direction mismatch",
                ));
            }
            if !port.connectable {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "read-only MIDI port",
                ));
            }
        }
        Ok(())
    }
}

/// A single owner keeps device operations and the local view in sync.
#[derive(Debug)]
pub struct Patchbay<B> {
    backend: B,
    view: Snapshot,
}

impl<B: Backend> Patchbay<B> {
    pub fn new(mut backend: B) -> io::Result<Self> {
        let view = backend.snapshot()?;
        view.validate()?;
        Ok(Self { backend, view })
    }

    pub fn view(&self) -> &Snapshot {
        &self.view
    }

    /// Publish only a complete, consistent snapshot. An error preserves
    /// the previous view so the owner can retry at the next inventory tick.
    pub fn refresh(&mut self) -> io::Result<&Snapshot> {
        let next = self.backend.snapshot()?;
        next.validate()?;
        self.view = next;
        Ok(&self.view)
    }

    /// Allow fan-in and fan-out. Reject duplicate and invalid pairs before
    /// touching the platform, then publish only after a successful connection.
    pub fn connect(&mut self, route: Route) -> io::Result<()> {
        self.view.check(route)?;
        if self.view.routes.contains(&route) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        self.view.routes.try_reserve(1).map_err(io::Error::other)?;
        self.backend.connect(route)?;
        self.view.routes.push(route);
        Ok(())
    }

    pub fn disconnect(&mut self, route: Route) -> io::Result<()> {
        self.view.check(route)?;
        let position = self
            .view
            .routes
            .iter()
            .position(|&r| r == route)
            .ok_or(ErrorKind::NotFound)?;
        self.backend.disconnect(route)?;
        self.view.routes.remove(position);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
