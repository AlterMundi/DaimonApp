//! Who is served on the owner control socket, and when (#1928).
//!
//! Four requests are worked on at a time. Any other connection was dropped
//! unread, and its client saw a reset it could not tell from a dead Gateway.
//! Now every connection is read first, without a place, so a silent or slow
//! client holds none; its request then waits its turn, in order, for a
//! bounded time and in a bounded queue. Past either bound the client is told
//! that nothing was done and it may ask again.
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Requests worked on at a time.
const PLACES: usize = 4;
/// Connections read at a time; the next ones wait in the listener's backlog.
const CONNECTIONS: usize = 128;
/// Requests waiting for a place at a time.
const WAITING: usize = 64;
/// How long one waits: with its own work after it, inside the 8 s the
/// shortest client (`select.py`) gives a call.
const WAIT: Duration = Duration::from_secs(4);
/// The time a request has to arrive, and an answer to be taken.
pub(super) const TRANSFER: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(super) struct Places {
    connections: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
    working: Arc<Semaphore>,
    /// The Telegram transport's own: it sends one request at a time, and its
    /// earlier releases end on a refusal they do not know.
    transport: Arc<Semaphore>,
    wait: Duration,
}

impl Places {
    pub(super) fn new() -> Self {
        Self::of(WAITING, WAIT)
    }

    fn of(waiting: usize, wait: Duration) -> Self {
        let places = |n| Arc::new(Semaphore::new(n));
        Self {
            connections: places(CONNECTIONS),
            waiting: places(waiting),
            working: places(PLACES),
            transport: places(1),
            wait,
        }
    }

    /// Before a connection is accepted: one the process can read.
    pub(super) async fn connection(&self) -> Option<OwnedSemaphorePermit> {
        self.connections.clone().acquire_owned().await.ok()
    }

    /// A place for a request already read; `None`: busy.
    pub(super) async fn work(&self) -> Option<OwnedSemaphorePermit> {
        if let Ok(place) = self.working.clone().try_acquire_owned() {
            return Some(place);
        }
        let _turn = self.waiting.clone().try_acquire_owned().ok()?;
        tokio::time::timeout(self.wait, self.working.clone().acquire_owned())
            .await
            .ok()?
            .ok()
    }

    /// The place of the Telegram transport, which waits as long as it asks.
    pub(super) async fn transport(&self) -> Option<OwnedSemaphorePermit> {
        self.transport.clone().acquire_owned().await.ok()
    }
}

/// The answer past the bounds. `busy` is for a client to read; the words
/// "control busy" for one that only sees the error.
pub(super) fn busy() -> Value {
    json!({"ok": false, "busy": true, "error": "Gateway control busy: nothing was done, ask again"})
}

/// Whether a request is the Telegram transport's.
pub(super) fn of_transport(request: &Value) -> bool {
    ["telegram_ingress", "gateway_client"]
        .iter()
        .any(|envelope| request.get(envelope).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_request_waits_its_turn_and_then_is_told_busy() {
        let places = Places::of(1, Duration::from_millis(200));
        let mut held = Vec::new();
        for _ in 0..PLACES {
            held.push(places.work().await.unwrap());
        }
        // One waits and is served when a place frees.
        let next = tokio::spawn({
            let places = places.clone();
            async move { places.work().await }
        });
        while places.waiting.available_permits() > 0 {
            tokio::task::yield_now().await;
        }
        // The queue is full: the one after it is told at once.
        let asked = std::time::Instant::now();
        assert!(places.work().await.is_none());
        assert!(asked.elapsed() < Duration::from_millis(150));
        held.pop();
        let served = next.await.unwrap();
        assert!(served.is_some());
        // No place frees: it waits its time, and leaves the queue.
        assert!(places.work().await.is_none());
        assert_eq!(places.waiting.available_permits(), 1);
        // The transport does not queue behind the others.
        assert!(places.transport().await.is_some());
    }
}
