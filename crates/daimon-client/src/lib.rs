//! Gateway client API v1 (`docs/gateway-client-api-v1.md`).
//!
//! [`v1`] holds the types. The published JSON Schema
//! (`dashboard/contracts/gateway-client-v1.json`) is generated from them, and
//! what the Gateway serves is validated against it. [`Client`] reads and
//! writes one paired conversation over HTTP with an enrolled device grant.
#![forbid(unsafe_code)]

mod client;
mod schema;
pub mod v1;

pub use client::{Client, Device, Error};
pub use schema::schema;
