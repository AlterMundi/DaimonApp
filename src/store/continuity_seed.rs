//! A one-time continuity block for the first Claude turn after a topic moved
//! to Claude from another harness.
//!
//! The owner stages the prepared seed (the latest Observer summary and the
//! bounded exchanges after it) under the migration ID. Gateway attaches it to
//! every eligible routed Claude turn of that session until one turn that
//! carried it completes; only then is it consumed. A retry or an unconfirmed
//! attempt carries the same seed again, so delivery is idempotent and never
//! depends on a lost acknowledgement. The seed is attributed source data: it
//! is never shown as human text and authorizes no replay.

use super::Store;
use anyhow::Result;
use sha2::{Digest, Sha256};

/// Largest seed Gateway accepts. It rides in the worker start frame next to
/// the original, the standing identity and the other startup context.
pub(crate) const CONTINUITY_SEED_MAX: usize = 32 * 1024;

/// Markers the workers use to delimit the original and this block.
const RESERVED_MARKERS: &[&str] = &[
    "[Gateway original ",
    "[Gateway continuity block",
    "[end Gateway continuity block]",
];

/// Bounded, marker-free text whose digest the owner named.
pub(crate) fn validate_seed(text: &str, sha256: &str) -> Result<()> {
    anyhow::ensure!(
        !text.trim().is_empty() && text.len() <= CONTINUITY_SEED_MAX && !text.contains('\0'),
        "Continuity seed must be 1-{CONTINUITY_SEED_MAX} bytes"
    );
    anyhow::ensure!(
        !RESERVED_MARKERS.iter().any(|marker| text.contains(marker)),
        "Continuity seed contains a reserved Gateway marker"
    );
    anyhow::ensure!(
        format!("{:x}", Sha256::digest(text.as_bytes())) == sha256,
        "Continuity seed digest does not match"
    );
    Ok(())
}

impl Store {
    pub(super) fn init_continuity_seeds(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS claude_continuity_seeds(
                    migration_id TEXT PRIMARY KEY,
                    chat_id INTEGER NOT NULL,
                    thread_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    session_id INTEGER NOT NULL,
                    sha256 TEXT NOT NULL,
                    text TEXT NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('pending','consumed','withdrawn')),
                    consumed_turn INTEGER,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL);
                 CREATE UNIQUE INDEX IF NOT EXISTS claude_continuity_seeds_pending
                    ON claude_continuity_seeds(chat_id,thread_id) WHERE state='pending';
                 CREATE TABLE IF NOT EXISTS claude_continuity_seed_deliveries(
                    migration_id TEXT NOT NULL,
                    local_turn INTEGER NOT NULL,
                    input_id TEXT NOT NULL,
                    delivered_at TEXT NOT NULL,
                    PRIMARY KEY(migration_id,local_turn));",
            )?;
        // Core M5 (M5 review r3): what a seed is for, stored, never read from
        // its text.
        super::add_column_if_missing(
            &self.conn.lock().expect("store mutex poisoned"),
            "claude_continuity_seeds",
            "origin",
            "TEXT NOT NULL DEFAULT 'migration'",
        )?;
        Ok(())
    }
}
