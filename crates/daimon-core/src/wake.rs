//! A change counter other threads wait on (cross-check a6): a consumer of
//! the core's state (a surface writer) is woken when an operation changed
//! something, instead of polling the core at a fixed interval.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

/// See the module documentation.
#[derive(Debug, Default)]
pub struct Wake {
    seq: Mutex<u64>,
    changed: Condvar,
}

impl Wake {
    /// Records a change and wakes every waiter.
    pub fn bump(&self) {
        let mut seq = self.seq.lock().unwrap_or_else(PoisonError::into_inner);
        *seq += 1;
        self.changed.notify_all();
    }

    /// The changes recorded so far.
    pub fn seen(&self) -> u64 {
        *self.seq.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until a change after `seen` is recorded or `timeout` passes;
    /// returns the changes recorded by then.
    pub fn wait(&self, seen: u64, timeout: Duration) -> u64 {
        let seq = self.seq.lock().unwrap_or_else(PoisonError::into_inner);
        let (seq, _) = self
            .changed
            .wait_timeout_while(seq, timeout, |s| *s == seen)
            .unwrap_or_else(PoisonError::into_inner);
        *seq
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::Wake;

    #[test]
    fn a_change_wakes_a_waiter_before_its_timeout() {
        let wake = Arc::new(Wake::default());
        let seen = wake.seen();
        let other = wake.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.bump();
        });
        let start = Instant::now();
        assert_eq!(wake.wait(seen, Duration::from_secs(5)), seen + 1);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(t.join().is_ok());
        // Nothing new: the wait ends at its timeout with the same count.
        assert_eq!(wake.wait(seen + 1, Duration::from_millis(10)), seen + 1);
    }
}
