//! The clock the counter throttle reads (`discovery.md` §3.13).
//!
//! The five-second counter period is the only timing rule in the monitoring
//! protocol that a caller can feel. Keeping it behind a clock value lets a test
//! drive it directly instead of sleeping, and leaves the production path as a
//! plain monotonic clock.

use std::time::{Duration, Instant};

/// A monotonic reading, in time since the clock started.
///
/// Only differences matter, so the origin is arbitrary and a test can start at
/// zero.
pub(crate) trait Clock: Send + Sync {
    /// The time since the clock started.
    fn now(&self) -> Duration;
}

/// The clock a running process uses.
#[derive(Debug)]
pub(crate) struct SystemClock {
    /// The origin every reading is relative to.
    start: Instant,
}

impl SystemClock {
    /// A clock whose origin is now.
    pub(crate) fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }
}

/// A clock only a test moves.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct ManualClock {
    /// The current reading, in milliseconds.
    millis: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
impl ManualClock {
    /// A clock reading zero.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Moves the clock forward by `by`.
    pub(crate) fn advance(&self, by: Duration) {
        self.millis
            .fetch_add(by.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
impl Clock for ManualClock {
    fn now(&self) -> Duration {
        Duration::from_millis(self.millis.load(std::sync::atomic::Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manual_clock_moves_only_when_told() {
        let clock = ManualClock::new();

        assert_eq!(clock.now(), Duration::ZERO);

        clock.advance(Duration::from_secs(5));

        assert_eq!(clock.now(), Duration::from_secs(5));
    }
}
