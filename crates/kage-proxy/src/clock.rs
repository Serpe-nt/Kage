//! The pool's source of wall-clock time, replaceable in tests.
//!
//! Timestamps the pool stores and compares come from a [`Clock`]; waits use
//! tokio's timer. In production the clock is the system clock. Tests that
//! pause tokio's timer use [`TokioClock`], which advances with it, so a test
//! can step through hours of pool life in milliseconds and still see
//! consistent timestamps.

use std::fmt;
use std::sync::{Mutex, PoisonError};

use jiff::Timestamp;
use kage_core::duration::after;

/// A source of the current time.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current time.
    fn now(&self) -> Timestamp;
}

/// The system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A clock that starts at a given time and then follows tokio's timer,
/// including a paused and manually advanced one.
#[derive(Debug, Clone, Copy)]
pub struct TokioClock {
    start: Timestamp,
    started: tokio::time::Instant,
}

impl TokioClock {
    /// A clock that reads `start` now.
    pub fn starting_at(start: Timestamp) -> Self {
        Self {
            start,
            started: tokio::time::Instant::now(),
        }
    }
}

impl Clock for TokioClock {
    fn now(&self) -> Timestamp {
        after(self.start, self.started.elapsed())
    }
}

/// A clock that only moves when told to.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<Timestamp>,
}

impl ManualClock {
    /// A clock that reads `start` until it is moved.
    pub fn new(start: Timestamp) -> Self {
        Self {
            now: Mutex::new(start),
        }
    }

    /// Moves the clock forward.
    pub fn advance(&self, by: jiff::SignedDuration) {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        *now += by;
    }

    /// Sets the clock.
    pub fn set(&self, to: Timestamp) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = to;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::Timestamp;

    use super::{Clock, ManualClock, SystemClock, TokioClock};

    #[test]
    fn the_system_clock_reads_the_current_time() {
        let before = Timestamp::now();
        let read = SystemClock.now();
        let after = Timestamp::now();

        assert!(before <= read && read <= after);
    }

    #[test]
    fn a_manual_clock_moves_only_when_told() {
        let start = "2026-10-08T12:00:00Z".parse::<Timestamp>().unwrap();
        let clock = ManualClock::new(start);
        assert_eq!(clock.now(), start);
        assert_eq!(clock.now(), start);

        clock.advance(jiff::SignedDuration::from_mins(5));
        assert_eq!(clock.now(), start + jiff::SignedDuration::from_mins(5));

        clock.set(start);
        assert_eq!(clock.now(), start);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tokio_clock_follows_the_paused_timer() {
        let start = "2026-10-08T12:00:00Z".parse::<Timestamp>().unwrap();
        let clock = TokioClock::starting_at(start);
        assert_eq!(clock.now(), start);

        tokio::time::advance(Duration::from_hours(3)).await;
        assert_eq!(clock.now(), start + jiff::SignedDuration::from_hours(3));

        tokio::time::sleep(Duration::from_secs(90)).await;
        assert_eq!(
            clock.now(),
            start + jiff::SignedDuration::from_hours(3) + jiff::SignedDuration::from_secs(90)
        );
    }
}
