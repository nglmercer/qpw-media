//! Synthetic WinMM boundary. No host inventory, device or handle is queried.

use super::*;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Open(Address),
    Connect(u32, u32),
    Start(u32),
    Disconnect(u32, u32),
    Close(Address),
}
type Log = Arc<Mutex<Vec<Call>>>;

struct MockHandle {
    address: Address,
    history: Log,
}

impl Drop for MockHandle {
    fn drop(&mut self) {
        self.history.lock().unwrap().push(Call::Close(self.address));
    }
}

struct Mock {
    inputs: Vec<Option<&'static str>>,
    outputs: Vec<Option<&'static str>>,
    history: Log,
    fail: Option<Call>,
    scan_error: bool,
}

impl Mock {
    fn event(&self, call: Call) -> io::Result<()> {
        self.history.lock().unwrap().push(call);
        if self.fail == Some(call) {
            Err(io::Error::other("injected driver failure"))
        } else {
            Ok(())
        }
    }

    fn calls(&self) -> Vec<Call> {
        std::mem::take(&mut *self.history.lock().unwrap())
    }

    fn names(&self, direction: Direction) -> &[Option<&'static str>] {
        match direction {
            Direction::Source => &self.inputs,
            Direction::Sink => &self.outputs,
        }
    }
}

impl Driver for Mock {
    type Handle = MockHandle;

    fn count(&self, direction: Direction) -> u32 {
        self.names(direction).len() as u32
    }

    fn describe(&self, address: Address) -> io::Result<Description> {
        if self.scan_error {
            return Err(io::Error::other("unreadable capabilities"));
        }
        Ok(Description {
            name: " Keyboard ".into(),
            manufacturer: 1,
            product: 2,
            version: 0x00030004,
            interface: self.names(address.direction)[address.index as usize].map(String::from),
        })
    }

    fn open(&self, address: Address) -> io::Result<MockHandle> {
        self.event(Call::Open(address))?;
        Ok(MockHandle {
            address,
            history: self.history.clone(),
        })
    }

    fn start(&self, input: &MockHandle) -> io::Result<()> {
        self.event(Call::Start(input.address.index))
    }

    fn connect(&self, input: &MockHandle, output: &MockHandle) -> io::Result<()> {
        self.event(Call::Connect(input.address.index, output.address.index))
    }

    fn disconnect(&self, input: &MockHandle, output: &MockHandle) -> io::Result<()> {
        self.event(Call::Disconnect(input.address.index, output.address.index))
    }
}

fn router() -> Routing<Mock> {
    Routing::new(Mock {
        inputs: vec![Some("port-A"), Some("port-B")],
        outputs: vec![Some("port-A"), Some("port-B")],
        history: Default::default(),
        fail: None,
        scan_error: false,
    })
}

const IN: Address = Address {
    direction: Direction::Source,
    index: 0,
};
const OUT: Address = Address {
    direction: Direction::Sink,
    index: 0,
};

// Known IDs from the host's saved patchbay format.
const ROUTE: Route = Route {
    source: 0x41038848d85fb4,
    sink: 0x498b589662360d,
};

#[test]
fn discovery_preserves_ids_across_index_changes_and_opens_nothing() {
    let mut midi = router();
    let snapshot = midi.scan().unwrap().snapshot;
    snapshot.validate().unwrap();
    assert_eq!(snapshot.ports[0].id, ROUTE.source);
    assert_eq!(snapshot.ports[2].id, ROUTE.sink);
    assert_eq!(snapshot.ports[0].device, 0x11038848d85fb4);
    assert_eq!(snapshot.ports[2].device, 0x298b589662360d);
    assert!(midi.driver.calls().is_empty());
    midi.driver.inputs.reverse();
    midi.connect(ROUTE).unwrap();
    assert_eq!(
        midi.driver.calls(),
        [
            Call::Open(Address { index: 1, ..IN }),
            Call::Open(OUT),
            Call::Connect(1, 0),
            Call::Start(1)
        ]
    );
    midi.driver.outputs.reverse();
    assert_eq!(midi.scan().unwrap().snapshot.routes, [ROUTE]);
    assert!(midi.driver.calls().is_empty());
}

#[test]
fn fallback_distinguishes_same_name_and_separate_directions() {
    let mut midi = router();
    midi.driver.inputs.fill(None);
    midi.driver.outputs.fill(None);
    let snapshot = midi.scan().unwrap().snapshot;
    snapshot.validate().unwrap();
    assert_eq!(snapshot.ports[0].id, 0x483c77ac9ab890);
    assert_eq!(snapshot.ports[1].id, 0x4f6a6d47f435e1);
    assert_eq!(snapshot.ports[2].id, 0x4a725c9467ad60);
}

#[test]
fn shared_endpoints_close_after_the_last_pair_only() {
    let mut midi = router();
    let ports = midi.scan().unwrap().snapshot.ports;
    let fanout = Route {
        sink: ports[3].id,
        ..ROUTE
    };
    let fanin = Route {
        source: ports[1].id,
        ..ROUTE
    };
    midi.connect(ROUTE).unwrap();
    midi.driver.calls();
    midi.connect(fanout).unwrap();
    midi.connect(fanin).unwrap();
    assert_eq!(
        midi.driver.calls(),
        [
            Call::Open(Address { index: 1, ..OUT }),
            Call::Connect(0, 1),
            Call::Open(Address { index: 1, ..IN }),
            Call::Connect(1, 0),
            Call::Start(1)
        ]
    );
    midi.disconnect(ROUTE).unwrap();
    assert_eq!(midi.driver.calls(), [Call::Disconnect(0, 0)]);
    midi.disconnect(fanout).unwrap();
    assert_eq!(
        midi.driver.calls(),
        [
            Call::Disconnect(0, 1),
            Call::Close(IN),
            Call::Close(Address { index: 1, ..OUT })
        ]
    );
    let history = midi.driver.history.clone();
    drop(midi);
    assert_eq!(
        *history.lock().unwrap(),
        [
            Call::Disconnect(1, 0),
            Call::Close(Address { index: 1, ..IN }),
            Call::Close(OUT)
        ]
    );
}

#[test]
fn attachment_failures_roll_back_open_handles() {
    let mut midi = router();
    for failure in [
        Call::Open(IN),
        Call::Open(OUT),
        Call::Connect(0, 0),
        Call::Start(0),
    ] {
        midi.driver.fail = Some(failure);
        assert!(midi.connect(ROUTE).is_err());
        assert!(midi.routes.is_empty());
        let calls = midi.driver.calls();
        let openings = calls
            .iter()
            .filter(|c| matches!(c, Call::Open(_)) && **c != failure)
            .count();
        let closes = calls.iter().filter(|c| matches!(c, Call::Close(_))).count();
        assert_eq!(openings, closes);
        assert_eq!(
            calls.contains(&Call::Disconnect(0, 0)),
            failure == Call::Start(0)
        );
    }
    midi.driver.fail = None;
    midi.connect(ROUTE).unwrap();
}

#[test]
fn invalid_and_duplicate_requests_never_acquire_handles() {
    let mut midi = router();
    assert_eq!(
        midi.connect(Route {
            source: ROUTE.sink,
            sink: ROUTE.source
        })
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        midi.connect(Route { sink: 42, ..ROUTE })
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        midi.disconnect(ROUTE).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(midi.driver.calls().is_empty());
    midi.connect(ROUTE).unwrap();
    midi.driver.calls();
    assert_eq!(
        midi.connect(ROUTE).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(midi.driver.calls().is_empty());
}

#[test]
fn failed_disconnect_is_retryable_and_unplug_releases_stale_handles() {
    let mut midi = router();
    midi.connect(ROUTE).unwrap();
    midi.driver.calls();
    midi.driver.scan_error = true;
    assert!(midi.scan().is_err());
    assert!(midi.driver.calls().is_empty());
    midi.driver.scan_error = false;
    midi.driver.fail = Some(Call::Disconnect(0, 0));
    assert!(midi.disconnect(ROUTE).is_err());
    assert_eq!(midi.scan().unwrap().snapshot.routes, [ROUTE]);
    assert_eq!(midi.driver.calls(), [Call::Disconnect(0, 0)]);
    midi.driver.inputs.remove(0);
    assert!(midi.scan().unwrap().snapshot.routes.is_empty());
    assert_eq!(
        midi.driver.calls(),
        [Call::Disconnect(0, 0), Call::Close(IN), Call::Close(OUT)]
    );
    assert_eq!(
        midi.connect(ROUTE).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(midi.driver.calls().is_empty());
}

#[test]
fn a_failed_branch_leaves_its_sibling_running() {
    let mut midi = router();
    midi.connect(ROUTE).unwrap();
    let ports = midi.scan().unwrap().snapshot.ports;
    midi.driver.calls();
    let destination = Address { index: 1, ..OUT };
    midi.driver.fail = Some(Call::Connect(0, 1));
    let sibling = Route {
        sink: ports[3].id,
        ..ROUTE
    };
    assert!(midi.connect(sibling).is_err());
    assert_eq!(
        midi.driver.calls(),
        [
            Call::Open(destination),
            Call::Connect(0, 1),
            Call::Close(destination)
        ]
    );
    assert_eq!(midi.scan().unwrap().snapshot.routes, [ROUTE]);
    midi.driver.fail = None;
    midi.connect(sibling).unwrap();
    midi.driver.calls();
    midi.driver.outputs.remove(1);
    assert_eq!(midi.scan().unwrap().snapshot.routes, [ROUTE]);
    assert_eq!(
        midi.driver.calls(),
        [Call::Disconnect(0, 1), Call::Close(destination)]
    );
}
