//! A bounded hand-off between a producer thread and its consumer.
//!
//! Media cannot wait: when the consumer is late, the oldest item is dropped and
//! counted rather than blocking the producer. That keeps a slow decoder from
//! stalling the network thread and turns latency into a visible counter instead
//! of unbounded memory growth.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

struct State<T> {
    items: VecDeque<T>,
    closed: bool,
}

/// A bounded queue that drops the oldest item when full.
pub struct Queue<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
    capacity: usize,
    dropped: AtomicU64,
}

impl<T> Queue<T> {
    /// Creates a queue that holds at most `capacity` items.
    ///
    /// # Panics
    ///
    /// Panics when `capacity` is zero, which would silently discard everything.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "a queue needs room for at least one item");

        Self {
            state: Mutex::new(State {
                items: VecDeque::with_capacity(capacity),
                closed: false,
            }),
            ready: Condvar::new(),
            capacity,
            dropped: AtomicU64::new(0),
        }
    }

    /// Adds an item, dropping the oldest when the queue is full.
    ///
    /// Returns whether something had to be dropped.
    pub fn push(&self, item: T) -> bool {
        self.push_with_eviction(item).is_some()
    }

    /// Adds an item, dropping the oldest when the queue is full.
    ///
    /// Returns the item that was dropped to make room, or `None` when there was
    /// room. A caller that counts drops by kind uses this to account for the item
    /// that actually left, rather than assuming it was the kind just pushed.
    pub fn push_with_eviction(&self, item: T) -> Option<T> {
        let mut state = self.lock();
        let mut evicted = None;

        if state.items.len() >= self.capacity {
            evicted = state.items.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }

        state.items.push_back(item);
        drop(state);

        self.ready.notify_one();

        evicted
    }

    /// Takes the oldest item if one is waiting.
    pub fn try_pop(&self) -> Option<T> {
        self.lock().items.pop_front()
    }

    /// Waits up to `timeout` for an item.
    ///
    /// Returns `None` when the timeout expires, or when the queue was closed and
    /// drained.
    pub fn pop_timeout(&self, timeout: Duration) -> Option<T> {
        let deadline = std::time::Instant::now().checked_add(timeout);
        let mut state = self.lock();

        loop {
            if let Some(item) = state.items.pop_front() {
                return Some(item);
            }

            if state.closed {
                return None;
            }

            state = match deadline {
                None => self
                    .ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
                Some(deadline) => {
                    let now = std::time::Instant::now();

                    if now >= deadline {
                        return None;
                    }

                    self.ready
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .0
                }
            };
        }
    }

    /// How many items are waiting.
    pub fn len(&self) -> usize {
        self.lock().items.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many items have been dropped because the consumer was late.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Wakes every waiter so they can observe the queue ending.
    pub fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State<T>> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::Queue;
    use std::time::Duration;

    #[test]
    fn drops_the_oldest_when_full() {
        let queue = Queue::new(2);

        assert!(!queue.push(1));
        assert!(!queue.push(2));
        assert!(queue.push(3));

        assert_eq!(queue.try_pop(), Some(2));
        assert_eq!(queue.try_pop(), Some(3));
        assert_eq!(queue.dropped(), 1);
    }

    #[test]
    fn push_with_eviction_names_the_item_that_was_dropped() {
        let queue = Queue::new(2);

        assert_eq!(queue.push_with_eviction("one"), None);
        assert_eq!(queue.push_with_eviction("two"), None);
        assert_eq!(queue.push_with_eviction("three"), Some("one"));
        assert_eq!(queue.try_pop(), Some("two"));
        assert_eq!(queue.try_pop(), Some("three"));
    }

    #[test]
    fn wakes_a_waiter() {
        let queue = std::sync::Arc::new(Queue::new(4));
        let producer = {
            let queue = std::sync::Arc::clone(&queue);

            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                queue.push(7);
            })
        };

        assert_eq!(queue.pop_timeout(Duration::from_secs(1)), Some(7));
        producer.join().expect("producer");
    }

    #[test]
    fn closing_ends_a_wait() {
        let queue: Queue<u8> = Queue::new(1);
        queue.close();

        assert_eq!(queue.pop_timeout(Duration::from_millis(10)), None);
    }
}
