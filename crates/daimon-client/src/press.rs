//! When the person gave something, and how a request says it (#1788).

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use http_body::{Body, Frame, SizeHint};

/// What a request says of its age may fall behind by this much, which is what
/// a connection may take. Past it the request does not go.
const BEHIND: Duration = Duration::from_secs(4);

/// The moment in which the person gave something: pressed send, ended a
/// recording, asked to stop. It is made there, once, and goes unchanged through
/// what the bytes take and what is tried again: a submission asks for it.
///
/// It is a point of this device's own clock, which nobody sets and which runs
/// while the device sleeps. It cannot be written down: after a restart nobody
/// knows how long ago it was, and what was given then is given again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Press(Duration);

impl Press {
    /// Now, in the hand of the person.
    #[expect(clippy::new_without_default, reason = "a press is never a default")]
    pub fn new() -> Self {
        Self(clock())
    }

    /// The same, given this much earlier. Nothing makes one more recent.
    #[must_use]
    pub fn earlier(self, by: Duration) -> Self {
        Self(self.0.saturating_sub(by))
    }

    /// How long ago it was.
    pub fn ago(self) -> Duration {
        clock().saturating_sub(self.0)
    }

    /// The same as the contract says it.
    pub(crate) fn ago_ms(self) -> u64 {
        u64::try_from(self.ago().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Steady, and counting the time asleep.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn clock() -> Duration {
    use rustix::time::ClockId;
    #[cfg(not(target_vendor = "apple"))]
    const AWAKE_AND_ASLEEP: ClockId = ClockId::Boottime;
    // there this one goes on while the system sleeps (clock_gettime(3)), and what `Instant` uses does not
    #[cfg(target_vendor = "apple")]
    const AWAKE_AND_ASLEEP: ClockId = ClockId::Monotonic;
    let now = rustix::time::clock_gettime(AWAKE_AND_ASLEEP);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or_default(),
        u32::try_from(now.tv_nsec).unwrap_or_default(),
    )
}

/// Steady; whether it counts the time asleep is the system's.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn clock() -> Duration {
    use std::sync::OnceLock;
    use std::time::Instant;
    // room before the first one, for `earlier`
    const ROOM: Duration = Duration::from_secs(365 * 24 * 3600);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    FIRST.get_or_init(Instant::now).elapsed() + ROOM
}

/// The bytes of a submission. They leave only while the age that its request
/// says is still so: a device may fall asleep between writing the request and
/// having a connection, and no deadline runs while it sleeps.
pub(crate) struct Going {
    press: Press,
    said_ms: u64,
    bytes: Option<bytes::Bytes>,
}

impl Going {
    pub(crate) fn new(press: Press, said_ms: u64, bytes: Vec<u8>) -> Self {
        Self {
            press,
            said_ms,
            bytes: Some(bytes.into()),
        }
    }
}

/// It waited for its connection longer than one may take: none of it left.
#[derive(Debug, thiserror::Error)]
#[error("it waited too long for a connection")]
pub(crate) struct Waited;

impl Body for Going {
    type Data = bytes::Bytes;
    type Error = Waited;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<bytes::Bytes>, Waited>>> {
        let said = Duration::from_millis(self.said_ms);
        Poll::Ready(self.bytes.take().map(|bytes| {
            if self.press.ago() > said + BEHIND {
                Err(Waited)
            } else {
                Ok(Frame::data(bytes))
            }
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.bytes.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64))
    }
}

/// Whether a request ended because of [`Waited`].
pub(crate) fn waited(error: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        if error.is::<Waited>() {
            return true;
        }
        cause = error.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_only_gets_older() {
        let press = Press::new();
        let before = press.earlier(Duration::from_secs(40));
        assert!(before < press);
        assert!(before.ago_ms() >= 40_000);
        assert!(press.ago() < Duration::from_secs(40));
        // the clock of a device that started a moment ago has no such past
        assert_eq!(press.earlier(Duration::MAX), Press(Duration::ZERO));
    }

    /// A device that slept between writing the request and having a connection:
    /// what the request says is no longer so, and nothing of it leaves.
    #[tokio::test]
    async fn what_waited_for_its_connection_does_not_go() -> std::io::Result<()> {
        let at = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let to = format!("http://{}", at.local_addr()?);
        let press = Press::new();
        let slept = press.earlier(BEHIND + Duration::from_secs(1));
        let body = reqwest::Body::wrap(Going::new(slept, 0, vec![1, 2, 3]));
        let error = reqwest::Client::new().post(to).body(body).send().await;
        assert!(error.is_err_and(|error| waited(&error)));
        Ok(())
    }
}
