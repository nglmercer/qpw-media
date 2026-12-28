//! Queues for transferring already owned frames or application-specific
//! envelopes. Use FrameQueue instead when the producer lends raw pixels.

use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Condvar, Mutex, MutexGuard,
};
use std::time::Duration;

/// Upper bound on buffered frames per stream.
pub const MAX_QUEUE_DEPTH: usize = 8;

pub fn normalize_queue_depth(requested: usize) -> usize {
    requested.clamp(1, MAX_QUEUE_DEPTH)
}

/// Shared queue for owned frames. The queue allocates all its slots up front.
/// Its capacity limits the number of items. The caller controls their size
/// and must account for the cost of dropping an evicted item on the producer.
#[derive(Debug)]
pub struct FrameChannel<T> {
    limit: usize,
    pending: Mutex<VecDeque<T>>,
    ready: Condvar,
    arrivals: AtomicU64,
    losses: AtomicU64,
}

impl<T> FrameChannel<T> {
    /// Clamp capacity to 1–8 and return a handle shareable with a worker.
    pub fn new(capacity: usize) -> Arc<Self> {
        let limit = normalize_queue_depth(capacity);
        Arc::new(Self {
            limit,
            pending: Mutex::new(VecDeque::with_capacity(limit)),
            ready: Condvar::new(),
            arrivals: AtomicU64::new(0),
            losses: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<T>> {
        self.pending.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn capacity(&self) -> usize {
        self.limit
    }
    pub fn len(&self) -> usize {
        self.lock().len()
    }
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
    pub fn received(&self) -> u64 {
        self.arrivals.load(Ordering::Relaxed)
    }
    pub fn dropped(&self) -> u64 {
        self.losses.load(Ordering::Relaxed)
    }

    /// Never wait for the consumer. Lose the incoming frame on contention,
    /// or the oldest pending frame when the queue is full.
    pub fn push_from_callback(&self, item: T) {
        self.arrivals.fetch_add(1, Ordering::Relaxed);
        match self.pending.try_lock() {
            Ok(pending) => {
                self.insert(pending, item);
            }
            Err(_) => {
                self.losses.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Wait for the lock and return the number of frames evicted (zero or one).
    pub fn push_overwrite(&self, item: T) -> usize {
        self.arrivals.fetch_add(1, Ordering::Relaxed);
        self.insert(self.lock(), item)
    }

    fn insert(&self, mut pending: MutexGuard<'_, VecDeque<T>>, item: T) -> usize {
        let evicted = if pending.len() == self.limit {
            pending.pop_front()
        } else {
            None
        };
        pending.push_back(item);
        let count = usize::from(evicted.is_some());
        if count != 0 {
            self.losses.fetch_add(1, Ordering::Relaxed);
        }
        drop(pending);
        self.ready.notify_one();
        count
    }

    pub fn pop(&self) -> Option<T> {
        self.lock().pop_front()
    }

    /// Take only the most recent pending frame. Count every skipped frame.
    pub fn pop_latest(&self) -> Option<T> {
        let mut pending = self.lock();
        let newest = pending.pop_back()?;
        self.discard(&mut pending);
        Some(newest)
    }

    fn discard(&self, pending: &mut VecDeque<T>) {
        self.losses
            .fetch_add(pending.len() as u64, Ordering::Relaxed);
        pending.clear();
    }

    pub fn clear(&self) {
        self.discard(&mut self.lock());
    }

    /// Park a worker until data arrives, an explicit wake or the timeout.
    /// Recheck the shutdown flag before processing the next frame.
    pub fn wait_for_frame(&self, shutdown: &AtomicBool, timeout: Duration) -> bool {
        let pending = self.lock();
        if shutdown.load(Ordering::Acquire) || !pending.is_empty() {
            return !pending.is_empty();
        }
        let (pending, _) = self
            .ready
            .wait_timeout(pending, timeout)
            .unwrap_or_else(|err| err.into_inner());
        shutdown.load(Ordering::Acquire) || !pending.is_empty()
    }

    pub fn wake(&self) {
        self.ready.notify_all();
    }
}

#[derive(Debug)]
struct Slot<T> {
    value: Mutex<Option<Arc<T>>>,
    published: AtomicU64,
}

/// A cloneable preview handle. Readers retain a snapshot even after its
/// replacement. A read never removes the currently published item.
#[derive(Debug)]
pub struct Latest<T>(Arc<Slot<T>>);

impl<T> Clone for Latest<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self(Arc::new(Slot {
            value: Mutex::new(None),
            published: AtomicU64::new(0),
        }))
    }
}

impl<T> Latest<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, item: T) {
        self.publish_shared(Arc::new(item));
    }

    /// Publish an existing allocation to every reader and return the previous
    /// one for reuse. Use `Arc::get_mut` before writing to that allocation:
    /// a slower reader may still be displaying the previous frame.
    ///
    /// The lock protects only the pointer exchange. Neither presentation nor
    /// release of the old allocation happens under the lock.
    pub fn publish_shared(&self, item: Arc<T>) -> Option<Arc<T>> {
        let slot = self.0.value.lock().ok()?;
        self.store(slot, item)
    }

    /// Return false on contention instead of waiting for a reader.
    pub fn try_publish(&self, item: T) -> bool {
        let Ok(slot) = self.0.value.try_lock() else {
            return false;
        };
        self.store(slot, Arc::new(item));
        true
    }

    fn store(&self, mut slot: MutexGuard<'_, Option<Arc<T>>>, item: Arc<T>) -> Option<Arc<T>> {
        let previous = slot.replace(item);
        self.0.published.fetch_add(1, Ordering::Relaxed);
        previous
    }

    pub fn latest(&self) -> Option<Arc<T>> {
        self.0.value.lock().ok()?.as_ref().map(Arc::clone)
    }

    pub fn updates(&self) -> u64 {
        self.0.published.load(Ordering::Relaxed)
    }

    pub fn clear(&self) {
        if let Ok(mut slot) = self.0.value.lock() {
            let previous = slot.take();
            drop(slot);
            drop(previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contended_producers_return_without_waiting() {
        let channel = FrameChannel::new(2);
        let held = channel.lock();
        channel.push_from_callback(1);
        assert_eq!((channel.received(), channel.dropped()), (1, 1));
        drop(held);
        assert!(channel.is_empty());

        let slot = Latest::new();
        let held = slot.0.value.lock().unwrap();
        assert!(!slot.try_publish(2));
        drop(held);
        assert_eq!(slot.updates(), 0);
    }
}
