//! # daimon-core
//!
//! The continuity core of the Daimon Gateway (docs/core-spec.md, milestone
//! M2). It holds conversations, sessions, originals, the queue, turns,
//! results, deliveries, consultations, goals and holds (A.3), behind one
//! adapter contract ([`contract`]) that every harness implements.
//!
//! The core lives beside the old engine and is not wired into production.
//! It is reached through a [`host::Host`], which runs the state machine
//! ([`engine::Core`]) on one thread and one adapter worker per session.
//!
//! Invariants it keeps structurally (§4): one writer per native session; the
//! harness is never part of an address or a routing key and never taken from
//! a default; no captured epochs; human originals ahead of module work; an
//! outcome written once and a proven fact never relabeled `uncertain`; every
//! original carries its return address and one owner of its answer; one steer
//! rule with the same attempt states as submit; no native continuation
//! without the current goal revision, no pause and no pending human original;
//! no module on a turn's critical path; every retained record bounded.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod budget;
pub mod client;
pub mod contract;
pub mod declaration;
pub mod direction;
pub mod engine;
pub mod error;
pub mod events;
pub mod files;
pub mod history;
pub mod host;
pub mod ids;
pub mod lease;
pub mod margin;
pub mod model;
pub mod observe;
pub mod process;
pub mod project;
pub mod provenance;
pub mod release;
pub mod report;
pub mod segment;
pub mod store;
pub mod wake;

pub use engine::{Core, CoreConfig, Effect, ProjectStands, ProjectView, Stands, Successor};
pub use error::CoreError;
pub use store::Store;
