//! Who is served on the owner control socket, and when (#1928).
//!
//! Four requests are worked on at a time. Any other connection was dropped
//! unread, and its client saw a reset it could not tell from a dead Gateway.
//! Now every connection is read first, without a place, so a silent or slow
//! client holds none; its request then waits its turn, in order, for a
//! bounded time and in a bounded queue. Past either bound nothing was done
//! and the client may ask again: one that says it reads that answer
//! (`"accepts": ["busy"]`) gets it. Earlier clients take any `ok: false` for a
//! final refusal (a canary rolls back, the dashboard gives the message up), so
//! they get the reset they already retry on.
use serde_json::{Value, json};
use std::{io, os::fd::AsRawFd, sync::Arc, time::Duration};
use tokio::{
    io::Interest,
    net::UnixStream,
    sync::{OwnedSemaphorePermit, Semaphore},
};

/// Requests worked on at a time.
const PLACES: usize = 4;
/// Connections read at a time; the next ones wait in the listener's backlog.
const CONNECTIONS: usize = 128;
/// Requests waiting for a place at a time.
const WAITING: usize = 64;
/// Requests about deliveries at a time.
const DELIVERIES: usize = 16;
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
    /// The deliveries of the clients: one asks and waits for the next, while
    /// it answers for the ones it has.
    deliveries: Arc<Semaphore>,
    wait: Duration,
}

impl Places {
    pub(super) fn new() -> Self {
        Self::of(WAITING, WAIT)
    }

    pub(super) fn of(waiting: usize, wait: Duration) -> Self {
        let places = |n| Arc::new(Semaphore::new(n));
        Self {
            connections: places(CONNECTIONS),
            waiting: places(waiting),
            working: places(PLACES),
            transport: places(1),
            deliveries: places(DELIVERIES),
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

    /// The place of a request about deliveries, likewise.
    pub(super) async fn delivery(&self) -> Option<OwnedSemaphorePermit> {
        self.deliveries.clone().acquire_owned().await.ok()
    }
}

/// Reads a request up to its newline, which stays unread: a connection closed
/// like that is reset, not ended (see [`settle`]). At most `limit` + 1 bytes.
pub(super) async fn receive(stream: &UnixStream, limit: usize) -> io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut chunk = vec![0u8; 65536];
    while raw.len() <= limit {
        let room = chunk.len().min(limit + 1 - raw.len());
        let seen = stream
            .async_io(Interest::READABLE, || {
                // SAFETY: `chunk` is valid for `room` bytes for the call, and
                // the descriptor belongs to `stream`.
                let n = unsafe {
                    libc::recv(
                        stream.as_raw_fd(),
                        chunk.as_mut_ptr().cast(),
                        room,
                        libc::MSG_PEEK | libc::MSG_DONTWAIT,
                    )
                };
                usize::try_from(n).map_err(|_| io::Error::last_os_error())
            })
            .await?;
        if seen == 0 {
            break;
        }
        let line = chunk[..seen].iter().position(|b| *b == b'\n');
        let mut left = line.unwrap_or(seen);
        while left > 0 {
            let took = stream.try_read(&mut chunk[..left])?;
            if took == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            raw.extend_from_slice(&chunk[..took]);
            left -= took;
        }
        if line.is_some() {
            break;
        }
    }
    Ok(raw)
}

/// Takes what [`receive`] left, so the answer is followed by an end.
pub(super) fn settle(stream: &UnixStream) {
    let _ = stream.try_read(&mut [0u8; 4096]);
}

/// Whether the client reads [`busy`]. Only a command says so: an earlier
/// Gateway ignores the field there and refuses it in an envelope.
pub(super) fn reads_busy(request: &Value) -> bool {
    request["accepts"]
        .as_array()
        .is_some_and(|known| known.iter().any(|k| k == "busy"))
}

/// The answer past the bounds, for a client that reads it.
pub(super) fn busy() -> Value {
    json!({"ok": false, "busy": true, "error": "Gateway control busy: nothing was done, ask again"})
}

/// Whether a request is about deliveries.
pub(super) fn of_delivery(request: &Value) -> bool {
    request["gateway_client"]["operation"]
        .as_str()
        .is_some_and(|operation| operation.starts_with("delivery."))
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
