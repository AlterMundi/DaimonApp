//! Provider quota evidence.
//!
//! A worker refusal before native submission because the provider has no
//! room (every Claude pool slot limited, or an adapter's
//! `provider_quota_exhausted`) is recorded on the retained original and in
//! `provider_exhaustion`. Gateway never moves such an original to another
//! provider: it stays with its own topic and
//! provider, the human hears once with the reset, and the ordinary delivery
//! schedule delivers it there once the provider has room. The retired
//! `provider_fallbacks` table is kept read-only as history.

use super::*;
use crate::execution::Harness;

/// The provider's name as the human knows it.
pub(crate) fn display_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Codex => "Codex",
        Harness::Claude => "Claude",
        Harness::Antigravity => "Antigravity",
        Harness::Goose => "Goose",
        Harness::Muse => "Muse",
        Harness::Qwen => "Qwen",
        Harness::MiniMax => "MiniMax",
    }
}

impl Store {
    pub(super) fn init_provider_fallbacks(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS provider_fallbacks(
                    id TEXT PRIMARY KEY,
                    session_id INTEGER NOT NULL,
                    chat_id INTEGER NOT NULL,
                    thread_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    native TEXT NOT NULL,
                    fallback TEXT NOT NULL,
                    cause TEXT NOT NULL,
                    resets_at INTEGER NOT NULL,
                    reset_known INTEGER NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('active','returned')),
                    prior_codex_thread TEXT,
                    prior_force_fresh INTEGER,
                    fallback_codex_thread TEXT,
                    codex_seed TEXT,
                    codex_seed_turn INTEGER,
                    notice_at TEXT,
                    started_at TEXT NOT NULL,
                    ended_at TEXT);
                 CREATE UNIQUE INDEX IF NOT EXISTS provider_fallbacks_active
                    ON provider_fallbacks(session_id) WHERE state='active';
                 CREATE TABLE IF NOT EXISTS provider_exhaustion(
                    harness TEXT PRIMARY KEY,
                    until INTEGER NOT NULL,
                    reason TEXT NOT NULL,
                    observed_at TEXT NOT NULL);",
            )?;
        Ok(())
    }
}
