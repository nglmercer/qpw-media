use super::*;
use std::time::Instant;

#[test]
fn absolute_deadlines_survive_jitter_and_suspend() {
    let start = Instant::now();
    let ms = Duration::from_millis;
    let period = block_period(480, 48000);
    assert_eq!(period, ms(10));
    let mut schedule = Cadence::new(start, period);
    schedule.complete(start + ms(11), ms(2));
    assert_eq!(schedule.wait(start + ms(13)), ms(7));
    assert_eq!(schedule.timing().utilization, 0.2);
    schedule.complete(start + ms(1023), ms(14));
    assert_eq!(schedule.wait(start + ms(1037)), ms(3));
    let stats = schedule.timing();
    assert_eq!((stats.blocks, stats.overruns, stats.skipped), (2, 1, 101));
    assert_eq!(stats.max_late_by, ms(1003));
}

#[test]
fn timeout_never_activates_a_late_device() {
    let (release, blocked) = mpsc::channel();
    let (pumped, observed) = mpsc::channel();
    let result = Worker::start("late", Duration::from_millis(2), move || {
        blocked.recv().unwrap();
        Ok(((), move || {
            pumped.send(()).unwrap();
            Ok(false)
        }))
    });
    assert_eq!(result.err().unwrap().kind(), io::ErrorKind::TimedOut);
    release.send(()).unwrap();
    assert_eq!(
        observed.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[test]
fn worker_propagates_startup_and_pump_errors() {
    let timeout = Duration::from_secs(5);
    let error = Worker::start::<(), _, fn() -> io::Result<bool>>("open", timeout, || {
        Err(io::ErrorKind::NotFound.into())
    });
    assert_eq!(error.err().unwrap().kind(), io::ErrorKind::NotFound);
    let (sent, received) = mpsc::channel();
    let (mut task, id) = Worker::start("pump", timeout, move || {
        let local = std::rc::Rc::new(thread::current().id());
        Ok((*local, move || {
            sent.send(*local).unwrap();
            Err(io::ErrorKind::BrokenPipe.into())
        }))
    })
    .unwrap();
    assert_eq!(received.recv_timeout(timeout).unwrap(), id);
    assert_ne!(thread::current().id(), id);
    assert_eq!(task.close().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    task.close().unwrap();
    assert!(task.finished());
}
