//! Gateway client API v1 (`docs/gateway-client-api-v1.md`).
//!
//! [`v1`] holds the types. The published JSON Schema
//! (`dashboard/contracts/gateway-client-v1.json`) is generated from them, and
//! what the Gateway serves is validated against it. [`Client`] reads and
//! writes one paired conversation over HTTP with a device grant; [`Asking`] is how
//! an app gets one from its person. [`delivery`] is what a client owes the
//! person, which only the owner socket serves.
#![forbid(unsafe_code)]

#[cfg(feature = "http")]
mod client;
pub mod delivery;
pub mod live;
#[cfg(feature = "http")]
mod pair;
#[cfg(feature = "http")]
mod press;
mod schema;
pub mod v1;

#[cfg(feature = "http")]
pub use client::{Changes, Client, Device, Error, Spoken};
#[cfg(feature = "http")]
pub use pair::{Asking, Decision};
#[cfg(feature = "http")]
pub use press::Press;
pub use schema::schema;
