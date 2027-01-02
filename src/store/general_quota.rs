//! The Codex-served general conversation and the OpenAI usage limit.
//!
//! When Codex refuses a turn of the general conversation at its usage limit
//! and no native work was observed in that turn (no message, tool, approval
//! or question), Gateway retains the refusal once. It is continued exactly
//! once: on Claude while a provider fallback serves the general, or on Codex
//! after its reset. A refusal with observed work is never continued.

use super::*;

impl Store {
    pub(super) fn init_general_quota(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS general_quota_refusals(
                    local_turn INTEGER PRIMARY KEY,
                    session_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    native_thread TEXT NOT NULL,
                    native_turn TEXT NOT NULL,
                    prompt TEXT NOT NULL,
                    resets_at INTEGER NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('retained','continued','superseded')),
                    continued_via TEXT,
                    observed_at INTEGER NOT NULL,
                    continued_at TEXT,
                    notice_at TEXT,
                    origin_message INTEGER);",
            )?;
        Ok(())
    }
}
