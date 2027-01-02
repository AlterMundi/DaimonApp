//! Identifiers and time.
//!
//! Every identifier is an opaque string chosen by the core (or, for surface
//! and human ids, by the transport). No identifier contains a harness name
//! (§4: the harness is never part of an address or a routing key).

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! ident {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// Wraps a string as this identifier.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// The identifier as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

ident!(
    /// A conversation (today: a topic). Stable across harness changes (C2).
    ConversationId
);
ident!(
    /// One native session of a conversation at one revision.
    SessionId
);
ident!(
    /// An immutable input: a human message, a module return, a consultation.
    OriginalId
);
ident!(
    /// One attempt to hand an original to the harness, by submit or by steer.
    AttemptId
);
ident!(
    /// One adapter execution.
    TurnId
);
ident!(
    /// One published part to one destination.
    DeliveryId
);

impl DeliveryId {
    /// The one of what the being sent over Matrix with its own hand:
    /// `obligation` names that send (#1829).
    #[must_use]
    pub fn over_matrix(obligation: &str) -> Self {
        Self(format!("m-{obligation}"))
    }
}
ident!(
    /// A request from one conversation to another.
    ConsultationId
);
ident!(
    /// A renewable lease on a conversation or a session.
    HoldId
);
ident!(
    /// A topic a conversation asked the core to create on its surface (#1778).
    TopicCreationId
);
ident!(
    /// A human participant as known to the transport that admitted them.
    HumanId
);
ident!(
    /// The harness selected for a conversation. Used only to pick the adapter
    /// executable; routing uses declared capabilities.
    HarnessName
);
ident!(
    /// A controller call or continuation request issued by an adapter.
    RequestId
);

/// A value of the core's listened clock, in milliseconds: it only grows, and
/// only while the host listens to its workers ([`Core::host_listened`]). What
/// judges a worker by its time (its silence, a turn's limit, the grace of a
/// stop) is the difference of two of them; it is not a date.
///
/// [`Core::host_listened`]: crate::Core::host_listened
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(transparent)]
pub struct Listened(pub u64);

/// Milliseconds since the Unix epoch.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

/// When a person wrote something, or the core took it in: the one order of
/// all of it, compared whole. A surface dates to the second and numbers what
/// it dates; the date goes first, for Telegram numbers anew after a quiet
/// week. What has no such order has the core's own time and number, and within
/// one second counts as earlier than what Telegram dated: which of them came
/// first is not known, and so what may be older than an order waits for it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub struct Order {
    second: u64,
    place: Place,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
enum Place {
    Core { at: Timestamp, number: u64 },
    Telegram { update: u64 },
}

impl Order {
    /// Of a Telegram update, by the date of its message.
    pub fn telegram(sent: Timestamp, update: u64) -> Self {
        let place = Place::Telegram { update };
        Self {
            second: sent.0 / 1_000,
            place,
        }
    }

    /// Of what the core dates and numbers by itself.
    pub fn core(at: Timestamp, number: u64) -> Self {
        let place = Place::Core { at, number };
        Self {
            second: at.0 / 1_000,
            place,
        }
    }

    /// Of what has an identifier that the core made then.
    pub(crate) fn made(at: Timestamp, id: &str) -> Self {
        Self::core(at, made_as(id).unwrap_or(0))
    }
}

/// The number of an identifier that a core made: whole, and each later than
/// all that this core made or took in before it, whatever the clock said.
pub(crate) fn made_as(id: &str) -> Option<u64> {
    let made = id.rsplit('-').next()?;
    made.trim_start_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .ok()
}

impl Timestamp {
    /// The current wall-clock time.
    pub fn now() -> Self {
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
    }

    /// The time in RFC 3339 with nanoseconds and `+00:00` (the form the old
    /// engine writes in its rows).
    pub fn rfc3339(self) -> String {
        let ms = i64::try_from(self.0).unwrap_or(i64::MAX);
        let (secs, milli) = (ms.div_euclid(1_000), ms.rem_euclid(1_000));
        let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
        // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:09}+00:00",
            rem / 3_600,
            rem % 3_600 / 60,
            rem % 60,
            milli * 1_000_000
        )
    }

    /// This time plus `ms` milliseconds, saturating.
    #[must_use]
    pub fn plus(self, ms: u64) -> Self {
        Self(self.0.saturating_add(ms))
    }
}

/// A source of time, so the state machine can be driven deterministically.
pub trait Clock: Send {
    /// The current time.
    fn now(&self) -> Timestamp;
}

/// The wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}
