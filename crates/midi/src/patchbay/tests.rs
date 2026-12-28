use super::*;
use crate::Device;

const PAIR: Route = Route { source: 4, sink: 9 };

#[derive(Default)]
struct Mock {
    state: Snapshot,
    fail: bool,
    writes: usize,
}

impl Backend for Mock {
    fn snapshot(&mut self) -> io::Result<Snapshot> {
        Ok(self.state.clone())
    }
    fn connect(&mut self, route: Route) -> io::Result<()> {
        self.writes += 1;
        if self.fail {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.state.routes.push(route);
        Ok(())
    }
    fn disconnect(&mut self, route: Route) -> io::Result<()> {
        self.writes += 1;
        if self.fail {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.state.routes.retain(|r| *r != route);
        Ok(())
    }
}

fn session() -> Patchbay<Mock> {
    let mut backend = Mock::default();
    backend.state.devices.push(Device {
        id: 1,
        name: "Loopback".into(),
    });
    for id in 0..12 {
        let direction = if id < 6 {
            Direction::Source
        } else {
            Direction::Sink
        };
        backend.state.ports.push(Port {
            id,
            device: 1,
            name: format!("test {id}"),
            direction,
            connectable: id != 11,
        });
    }
    Patchbay::new(backend).unwrap()
}

#[test]
fn invalid_commands_never_reach_the_driver() {
    let mut bay = session();
    for (source, sink, error) in [
        (11, 4, ErrorKind::InvalidInput),
        (4, 11, ErrorKind::PermissionDenied),
        (4, 5, ErrorKind::InvalidInput),
        (42, 6, ErrorKind::NotFound),
    ] {
        assert_eq!(
            bay.connect(Route { source, sink }).unwrap_err().kind(),
            error
        );
    }
    assert!(bay.disconnect(PAIR).is_err());
    assert_eq!(bay.backend.writes, 0);
    bay.connect(PAIR).unwrap();
    assert_eq!(
        bay.connect(PAIR).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(bay.backend.writes, 1);
}

#[test]
fn native_failure_and_invalid_snapshots_leave_valid_state_intact() {
    let mut bay = session();
    bay.backend.fail = true;
    assert!(bay.connect(PAIR).is_err());
    assert!(bay.view().routes.is_empty());
    bay.backend.fail = false;
    bay.connect(PAIR).unwrap();
    bay.backend.fail = true;
    assert!(bay.disconnect(PAIR).is_err());
    let saved = bay.view().clone();
    let duplicate = bay.backend.state.ports[0].clone();
    bay.backend.state.ports.push(duplicate);
    assert!(bay.refresh().is_err());
    assert_eq!(bay.view(), &saved);
    bay.backend.state.ports.clear();
    assert!(bay.refresh().is_err());
    assert_eq!(bay.view().routes, [PAIR]);
    bay.backend.state.routes.clear();
    assert!(bay.refresh().unwrap().ports.is_empty());
}

#[test]
fn shared_sinks_and_independent_branches_survive_repeated_edits() {
    let mut bay = session();
    for _ in 0..100 {
        for source in 0..6 {
            for sink in 6..11 {
                bay.connect(Route { source, sink }).unwrap();
            }
        }
        bay.refresh().unwrap();
        assert_eq!(bay.view().routes.len(), 30);
        bay.disconnect(PAIR).unwrap();
        assert_eq!(
            bay.view().destinations(4).collect::<Vec<_>>(),
            [6, 7, 8, 10]
        );
        assert_eq!(bay.view().destinations(5).count(), 5);
        for route in bay.view().routes.clone() {
            bay.disconnect(route).unwrap();
        }
        assert!(bay.refresh().unwrap().routes.is_empty());
    }
}
