//! # daimon-adapter-kit
//!
//! The shared runtime of the production adapters (core-spec A.3, M3): the
//! contract loop, two-phase submit, steering, interrupts, the stop-hook
//! continuation that asks the core before every native continuation, the
//! controller bridge (an MCP helper the harness launches), the adapter's own
//! journal of each native session and recovery after a restart.
//!
//! A harness adapter implements [`Backend`]: it translates between the
//! harness's native protocol and the normalized [`Native`] events. Everything
//! the adapter and its helpers need comes from its arguments and the
//! contract's explicit configuration, never from the ambient environment
//! (F16). See ADR 0009.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod agreements;
pub mod args;
pub mod bridge;
pub mod child;
pub mod commands;
pub mod context;
pub mod custody;
pub mod driver;
pub mod files;
pub mod journal;
pub mod launch;
pub mod mcp;
mod models;
pub mod plugins;
pub mod render;
pub mod servers;
mod words;

pub use agreements::WorkRecord;
pub use args::{Args, Mode};
pub use child::Proc;
pub use driver::{
    Backend, BackgroundTask, Continues, End, Kit, Msg, Native, OpenReq, Runs, SteerAnswer,
    UsageWindow, Waited, main_with,
};
pub use driver::{Handed, RESTORE_HOOK_S};
pub use files::Picture;
pub use journal::{JTurn, Journal};
pub use servers::{CONTROLLER, HARNESSES, Offer, Server, Transport};
