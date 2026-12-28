//! Thread-affine stream workers and independent block clocks.
mod clock;
pub use clock::{block_period, Cadence, Timing};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Cooperative streaming task. Pumps must return periodically for shutdown.
/// Drop waits for the in-flight pump to release its handles.
pub struct Worker {
    cancel: Arc<AtomicBool>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl Worker {
    /// Open on the owning thread. Only the endpoint crosses threads.
    /// A late initializer can finish opening but cannot enter its pump.
    pub fn start<T, Open, Pump>(name: &str, timeout: Duration, open: Open) -> io::Result<(Self, T)>
    where
        T: Send + 'static,
        Open: FnOnce() -> io::Result<(T, Pump)> + Send + 'static,
        Pump: FnMut() -> io::Result<bool> + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        let stopping = cancel.clone();
        let (ready, endpoint) = mpsc::sync_channel(0);
        let task = thread::Builder::new().name(name.into()).spawn(move || {
            match open() {
                Ok((endpoint, mut pump)) => {
                    if ready.send(Ok(endpoint)).is_ok() {
                        while !stopping.load(Ordering::Acquire) {
                            if !pump()? {
                                break;
                            }
                        }
                    }
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            }
            Ok(())
        })?;
        let value = match endpoint.recv_timeout(timeout) {
            Ok(result) => result?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                cancel.store(true, Ordering::Release);
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("worker exited during initialization"))
            }
        };
        Ok((
            Self {
                cancel,
                task: Some(task),
            },
            value,
        ))
    }

    pub fn finished(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(task) = &self.task {
            task.thread().unpark();
        }
    }
    pub fn close(&mut self) -> io::Result<()> {
        self.stop();
        match self.task.take() {
            Some(task) => task
                .join()
                .map_err(|_| io::Error::other("stream worker panicked"))?,
            None => Ok(()),
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
#[cfg(test)]
mod tests;
