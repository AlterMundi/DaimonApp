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
ident!(
    /// A request from one conversation to another.
    ConsultationId
);
ident!(
    /// A renewable lease on a conversation or a session.
    HoldId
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

impl Timestamp {
    /// The current wall-clock time.
    pub fn now() -> Self {
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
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
