//! Durable records for moving one owned topic into its permanent workspace.
//!
//! A migration is prepared under a caller-chosen ID and committed at one
//! SQLite boundary that switches the topic directory while keeping the same
//! native session. Gateway never rewrites a native transcript itself: the
//! Claude worker relocates the exact transcript on its first resume from the
//! new directory, guided by [WorkspaceRelocation].

use super::Store;
use anyhow::Result;

impl Store {
    pub(super) fn init_workspace_migrations(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS topic_workspace_migrations(
                    id TEXT PRIMARY KEY,
                    chat_id INTEGER NOT NULL,
                    thread_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    session_id INTEGER NOT NULL,
                    harness TEXT NOT NULL,
                    native_session TEXT,
                    previous_cwd TEXT NOT NULL,
                    target_cwd TEXT NOT NULL,
                    folder TEXT NOT NULL,
                    repository TEXT,
                    state TEXT NOT NULL CHECK(state IN ('prepared','committed','aborted','reverted')),
                    committed_after_turn INTEGER,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL);
                 CREATE UNIQUE INDEX IF NOT EXISTS topic_workspace_migrations_prepared
                    ON topic_workspace_migrations(chat_id,thread_id) WHERE state='prepared';",
            )?;
        Ok(())
    }
}
