//! Durable records for moving one owned topic into its permanent workspace.
//!
//! A migration is prepared under a caller-chosen ID and committed at one
//! SQLite boundary that switches the topic directory while keeping the same
//! native session. Gateway never rewrites a native transcript itself: the
//! Claude worker relocates the exact transcript on its first resume from the
//! new directory, guided by [WorkspaceRelocation].

use super::{
    Store, maintenance_writer_held_on, now_string, stopping, validate_workspace_adoption_on,
};
use crate::models::SessionKey;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::PathBuf;

/// The exact preparation a migration ID stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceMigration {
    pub id: String,
    pub key: SessionKey,
    pub human: i64,
    pub session_id: i64,
    pub harness: String,
    pub native_session: Option<String>,
    pub previous_cwd: PathBuf,
    pub target_cwd: PathBuf,
    pub folder: PathBuf,
    /// {"origin","commit","checkout"} for a repository checkout.
    pub repository: Option<Value>,
}

/// A committed Claude migration whose native session has not yet completed a
/// turn from the new directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceRelocation {
    pub migration_id: String,
    pub session_id: String,
    pub from: PathBuf,
}

const COLUMNS: &str = "id,chat_id,thread_id,human,session_id,harness,native_session,previous_cwd,target_cwd,folder,repository,state,committed_after_turn";

type Row = (WorkspaceMigration, String, Option<i64>);

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Row, Option<String>)> {
    let repository: Option<String> = row.get(10)?;
    Ok((
        (
            WorkspaceMigration {
                id: row.get(0)?,
                key: SessionKey::new(row.get(1)?, Some(row.get(2)?)),
                human: row.get(3)?,
                session_id: row.get(4)?,
                harness: row.get(5)?,
                native_session: row.get(6)?,
                previous_cwd: PathBuf::from(row.get::<_, String>(7)?),
                target_cwd: PathBuf::from(row.get::<_, String>(8)?),
                folder: PathBuf::from(row.get::<_, String>(9)?),
                repository: None,
            },
            row.get(11)?,
            row.get(12)?,
        ),
        repository,
    ))
}

fn migration_on(conn: &Connection, id: &str) -> Result<Option<Row>> {
    let found = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM topic_workspace_migrations WHERE id=?1"),
            [id],
            read_row,
        )
        .optional()?;
    found
        .map(
            |((mut migration, state, marker), repository)| -> Result<Row> {
                migration.repository = repository
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?;
                Ok((migration, state, marker))
            },
        )
        .transpose()
}

/// The native session Gateway would resume for this topic and harness.
pub(super) fn topic_native_session_on(
    conn: &Connection,
    session: i64,
    harness: &str,
) -> Result<Option<String>> {
    Ok(if harness == "claude" {
        conn.query_row(
            "SELECT native_thread_id FROM turns WHERE session_id=?1 AND execution_harness='claude'
               AND native_thread_id IS NOT NULL ORDER BY id DESC LIMIT 1",
            [session],
            |r| r.get(0),
        )
        .optional()?
    } else {
        conn.query_row(
            "SELECT codex_thread_id FROM sessions WHERE id=?1",
            [session],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
    })
}

/// True while the committed native session has not completed a turn from the
/// new directory.
fn relocation_pending_on(
    conn: &Connection,
    migration: &WorkspaceMigration,
    marker: i64,
) -> Result<bool> {
    let Some(native) = migration.native_session.as_deref() else {
        return Ok(false);
    };
    let resumed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=?1 AND id>?2 AND status='completed'
            AND native_thread_id=?3)",
        params![migration.session_id, marker, native],
        |r| r.get(0),
    )?;
    Ok(!resumed)
}

fn idle_on(conn: &Connection, key: SessionKey, session: i64) -> Result<bool> {
    let busy: bool = conn.query_row(
        "SELECT s.busy OR EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id AND t.status='running')
         FROM sessions s WHERE s.id=?1 AND s.chat_id=?2 AND s.thread_id=?3",
        params![session, key.chat_id, key.thread_id],
        |r| r.get(0),
    )?;
    Ok(!busy && !stopping::fenced_on(conn, key)? && !maintenance_writer_held_on(conn, key)?)
}

fn settled_key(id: &str) -> String {
    format!("topic_workspace_settled:{id}")
}

/// The console side (profile, transcript, resident console) has started to
/// follow the committed directory (Some(false)) or follows it (Some(true)).
fn settled_on(conn: &Connection, id: &str) -> Result<Option<bool>> {
    Ok(conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [settled_key(id)],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|value| value != "settling"))
}

fn readback(conn: &Connection, row: &Row) -> Result<Value> {
    let (migration, state, marker) = row;
    let current: Option<(String, i64)> = conn
        .query_row(
            "SELECT cwd,id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![migration.key.chat_id, migration.key.thread_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let pending =
        state == "committed" && relocation_pending_on(conn, migration, marker.unwrap_or_default())?;
    Ok(json!({
        "schema":"daimon.topic-workspace-migration/v1",
        "migration_id":migration.id,
        "state":state,
        "topic":migration.key.thread_id,
        "session_id":migration.session_id,
        "harness":migration.harness,
        "native_session":migration.native_session,
        "previous_cwd":migration.previous_cwd,
        "target_cwd":migration.target_cwd,
        "conversation_folder":migration.folder,
        "repository":migration.repository,
        "working_directory":current.as_ref().map(|(cwd, _)| cwd),
        "native_resume_pending":pending,
        "console_settle":match settled_on(conn, &migration.id)? {
            None => "none",
            Some(false) => "settling",
            Some(true) => "settled",
        },
    }))
}

fn same_preparation(existing: &WorkspaceMigration, requested: &WorkspaceMigration) -> bool {
    let repository = |value: &Option<Value>| {
        value
            .as_ref()
            .map(|repo| (repo["origin"].clone(), repo["checkout"].clone()))
    };
    existing.key == requested.key
        && existing.human == requested.human
        && existing.session_id == requested.session_id
        && existing.harness == requested.harness
        && existing.folder == requested.folder
        && existing.target_cwd == requested.target_cwd
        && repository(&existing.repository) == repository(&requested.repository)
}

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

    /// Whether the topic of this human has a session here and nothing of it
    /// runs or is held: only then it moves to the new core at its message. A
    /// voice that is still being written down runs, though no turn has it: its
    /// words would come after the move, to an engine that does not have it.
    pub(crate) fn topic_at_rest(&self, key: SessionKey, human: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let session: Option<i64> = conn
            .query_row(
                "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3",
                params![key.chat_id, key.thread_id, human],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = session else {
            return Ok(false);
        };
        let listening: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_voice_inputs v JOIN incoming_updates u USING(update_id)
                            WHERE v.session_id=?1 AND u.status IN ('queued','processing'))
                 OR EXISTS(SELECT 1 FROM conversation_inputs WHERE session_id=?1 AND phase='preparing')",
            [id],
            |r| r.get(0),
        )?;
        Ok(!listening && idle_on(&conn, key, id)?)
    }

    /// The recorded migration and its current readback, if the ID is known for
    /// this topic and owner.
    pub(crate) fn workspace_migration(
        &self,
        id: &str,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<(WorkspaceMigration, Value)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(row) = migration_on(&conn, id)? else {
            return Ok(None);
        };
        anyhow::ensure!(
            row.0.key == key && row.0.human == human,
            "Migration ID belongs to another topic"
        );
        let value = readback(&conn, &row)?;
        Ok(Some((row.0, value)))
    }

    /// Whether another migration of this topic is prepared or still waits for
    /// its native session to resume from the new directory.
    pub(crate) fn workspace_migration_unfinished(
        &self,
        key: SessionKey,
        except: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut open = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM topic_workspace_migrations WHERE chat_id=?1 AND thread_id=?2
               AND state IN ('prepared','committed') AND id<>?3"
        ))?;
        let rows = open
            .query_map(params![key.chat_id, key.thread_id, except], read_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for ((migration, state, marker), _) in rows {
            if state == "prepared"
                || relocation_pending_on(&conn, &migration, marker.unwrap_or_default())?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The native session the topic would resume now, for its harness.
    pub(crate) fn topic_native_session(
        &self,
        session: i64,
        harness: &str,
    ) -> Result<Option<String>> {
        topic_native_session_on(
            &self.conn.lock().expect("store mutex poisoned"),
            session,
            harness,
        )
    }

    /// Record the preparation once. Retrying the same ID returns its recorded
    /// state; a changed selection is refused.
    pub(crate) fn prepare_workspace_migration(
        &self,
        requested: &WorkspaceMigration,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(row) = migration_on(&tx, &requested.id)? {
            anyhow::ensure!(
                same_preparation(&row.0, requested),
                "Migration ID was prepared for a different selection"
            );
            return readback(&tx, &row);
        }
        let key = requested.key;
        validate_workspace_adoption_on(&tx, key, requested.human, requested.session_id)?;
        anyhow::ensure!(
            idle_on(&tx, key, requested.session_id)?,
            "Topic is active or held"
        );
        let cwd: String = tx.query_row(
            "SELECT cwd FROM sessions WHERE id=?1",
            [requested.session_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            requested.previous_cwd == std::path::Path::new(&cwd)
                && topic_native_session_on(&tx, requested.session_id, &requested.harness)?
                    == requested.native_session,
            "Topic directory or native session changed"
        );
        anyhow::ensure!(
            requested.previous_cwd != requested.target_cwd,
            "Topic already uses the selected directory"
        );
        let mut open = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM topic_workspace_migrations WHERE chat_id=?1 AND thread_id=?2
               AND state IN ('prepared','committed')"
        ))?;
        let others = open
            .query_map(params![key.chat_id, key.thread_id], read_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(open);
        for ((migration, state, marker), _) in others {
            anyhow::ensure!(
                state == "committed"
                    && !relocation_pending_on(&tx, &migration, marker.unwrap_or_default())?,
                "Another migration of this topic is unfinished"
            );
        }
        let path = |value: &PathBuf| -> Result<String> {
            Ok(value
                .to_str()
                .context("Migration path is not UTF-8")?
                .to_owned())
        };
        let now = now_string();
        tx.execute(
            "INSERT INTO topic_workspace_migrations(id,chat_id,thread_id,human,session_id,harness,native_session,
                previous_cwd,target_cwd,folder,repository,state,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'prepared',?12,?12)",
            params![
                requested.id,
                key.chat_id,
                key.thread_id,
                requested.human,
                requested.session_id,
                requested.harness,
                requested.native_session,
                path(&requested.previous_cwd)?,
                path(&requested.target_cwd)?,
                path(&requested.folder)?,
                requested.repository.as_ref().map(Value::to_string),
                now,
            ],
        )?;
        let row = migration_on(&tx, &requested.id)?.context("Migration record unavailable")?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(value)
    }

    /// Switch the topic directory at one boundary, keeping its native session.
    pub(crate) fn commit_workspace_migration(
        &self,
        id: &str,
        key: SessionKey,
        human: i64,
        session: i64,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = migration_on(&tx, id)?.context("Unknown migration")?;
        let migration = &row.0;
        anyhow::ensure!(
            migration.key == key && migration.human == human && migration.session_id == session,
            "Migration belongs to another topic or session"
        );
        match row.1.as_str() {
            "committed" => return readback(&tx, &row),
            "prepared" => {}
            _ => anyhow::bail!("Migration is no longer prepared"),
        }
        validate_workspace_adoption_on(&tx, key, human, session)?;
        anyhow::ensure!(idle_on(&tx, key, session)?, "Topic is active or held");
        anyhow::ensure!(
            topic_native_session_on(&tx, session, &migration.harness)? == migration.native_session,
            "Topic native session changed after preparation"
        );
        super::ensure_cwd_unshared_on(&tx, key, &migration.target_cwd)?;
        let changed = tx.execute(
            "UPDATE sessions SET cwd=?2,updated_at=?4 WHERE id=?1 AND cwd=?3 AND busy=0",
            params![
                session,
                migration
                    .target_cwd
                    .to_str()
                    .context("Migration path is not UTF-8")?,
                migration
                    .previous_cwd
                    .to_str()
                    .context("Migration path is not UTF-8")?,
                now_string()
            ],
        )?;
        anyhow::ensure!(changed == 1, "Topic directory changed after preparation");
        tx.execute(
            "UPDATE topic_workspace_migrations SET state='committed',updated_at=?2,
               committed_after_turn=(SELECT coalesce(max(id),0) FROM turns WHERE session_id=?3)
             WHERE id=?1 AND state='prepared'",
            params![id, now_string(), session],
        )?;
        let row = migration_on(&tx, id)?.context("Migration record unavailable")?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(value)
    }

    /// Withdraw a prepared migration, or restore the preceding directory of a
    /// committed one before any turn has been admitted in the new directory.
    pub(crate) fn abort_workspace_migration(
        &self,
        id: &str,
        key: SessionKey,
        human: i64,
        session: i64,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = migration_on(&tx, id)?.context("Unknown migration")?;
        let migration = &row.0;
        anyhow::ensure!(
            migration.key == key && migration.human == human && migration.session_id == session,
            "Migration belongs to another topic or session"
        );
        match row.1.as_str() {
            "aborted" | "reverted" => return readback(&tx, &row),
            "prepared" => {
                tx.execute(
                    "UPDATE topic_workspace_migrations SET state='aborted',updated_at=?2 WHERE id=?1",
                    params![id, now_string()],
                )?;
            }
            _ => {
                let admitted: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=?1 AND id>?2)",
                    params![session, row.2.unwrap_or_default()],
                    |r| r.get(0),
                )?;
                anyhow::ensure!(
                    !admitted && idle_on(&tx, key, session)?,
                    "The new directory already received input; recover forward"
                );
                // The transcript and console profile already name the new
                // directory; restoring the previous one would strand them.
                anyhow::ensure!(
                    settled_on(&tx, id)?.is_none(),
                    "The console settle already began in the new directory; recover forward"
                );
                let changed = tx.execute(
                    "UPDATE sessions SET cwd=?2,updated_at=?4 WHERE id=?1 AND cwd=?3 AND busy=0",
                    params![
                        session,
                        migration
                            .previous_cwd
                            .to_str()
                            .context("Migration path is not UTF-8")?,
                        migration
                            .target_cwd
                            .to_str()
                            .context("Migration path is not UTF-8")?,
                        now_string()
                    ],
                )?;
                anyhow::ensure!(changed == 1, "Topic directory changed after the migration");
                tx.execute(
                    "UPDATE topic_workspace_migrations SET state='reverted',updated_at=?2 WHERE id=?1",
                    params![id, now_string()],
                )?;
            }
        }
        let row = migration_on(&tx, id)?.context("Migration record unavailable")?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(value)
    }

    /// Record a committed Claude migration for a topic whose directory
    /// already names its own folder while its native transcript and console
    /// still use the previous directory (a topic that never had a migration
    /// record). The usual relocation, resume readback and settle then apply.
    pub(crate) fn record_workspace_repair(&self, requested: &WorkspaceMigration) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(row) = migration_on(&tx, &requested.id)? {
            let existing = &row.0;
            anyhow::ensure!(
                row.1 == "committed"
                    && existing.key == requested.key
                    && existing.human == requested.human
                    && existing.session_id == requested.session_id
                    && existing.harness == requested.harness
                    && existing.native_session == requested.native_session
                    && existing.previous_cwd == requested.previous_cwd
                    && existing.target_cwd == requested.target_cwd,
                "Migration ID was recorded for a different selection"
            );
            return readback(&tx, &row);
        }
        let key = requested.key;
        let session = requested.session_id;
        anyhow::ensure!(
            requested.harness == "claude",
            "Only a Claude topic is repaired"
        );
        validate_workspace_adoption_on(&tx, key, requested.human, session)?;
        anyhow::ensure!(idle_on(&tx, key, session)?, "Topic is active or held");
        let cwd: String = tx.query_row(
            "SELECT cwd FROM sessions WHERE id=?1 AND chat_id=?2 AND thread_id=?3",
            params![session, key.chat_id, key.thread_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            requested.target_cwd == std::path::Path::new(&cwd),
            "Topic directory changed"
        );
        anyhow::ensure!(
            requested.previous_cwd != requested.target_cwd,
            "Topic already uses the selected directory"
        );
        anyhow::ensure!(
            requested.native_session.is_some()
                && topic_native_session_on(&tx, session, "claude")? == requested.native_session,
            "Topic native session changed"
        );
        let mut open = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM topic_workspace_migrations WHERE chat_id=?1 AND thread_id=?2
               AND state IN ('prepared','committed')"
        ))?;
        let others = open
            .query_map(params![key.chat_id, key.thread_id], read_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(open);
        for ((migration, state, marker), _) in others {
            anyhow::ensure!(
                state == "committed"
                    && !relocation_pending_on(&tx, &migration, marker.unwrap_or_default())?,
                "Another migration of this topic is unfinished"
            );
        }
        let path = |value: &PathBuf| -> Result<String> {
            Ok(value
                .to_str()
                .context("Migration path is not UTF-8")?
                .to_owned())
        };
        let now = now_string();
        tx.execute(
            "INSERT INTO topic_workspace_migrations(id,chat_id,thread_id,human,session_id,harness,native_session,
                previous_cwd,target_cwd,folder,repository,state,committed_after_turn,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,NULL,'committed',
                (SELECT coalesce(max(id),0) FROM turns WHERE session_id=?5),?11,?11)",
            params![
                requested.id,
                key.chat_id,
                key.thread_id,
                requested.human,
                session,
                requested.harness,
                requested.native_session,
                path(&requested.previous_cwd)?,
                path(&requested.target_cwd)?,
                path(&requested.folder)?,
                now,
            ],
        )?;
        let row = migration_on(&tx, &requested.id)?.context("Migration record unavailable")?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(value)
    }

    /// Record the console worker's settle readback for a committed migration
    /// whose directory is still the selected one.
    pub(crate) fn record_workspace_settle(
        &self,
        id: &str,
        key: SessionKey,
        human: i64,
        session: i64,
        console: Option<&Value>,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = migration_on(&tx, id)?.context("Unknown migration")?;
        anyhow::ensure!(
            row.0.key == key && row.0.human == human && row.0.session_id == session,
            "Migration belongs to another topic or session"
        );
        anyhow::ensure!(row.1 == "committed", "Migration is not committed");
        let cwd: String = tx.query_row("SELECT cwd FROM sessions WHERE id=?1", [session], |r| {
            r.get(0)
        })?;
        anyhow::ensure!(
            row.0.target_cwd == std::path::Path::new(&cwd),
            "Topic directory changed after the migration"
        );
        // Whether this call placed the fence: false when an earlier attempt's
        // fence was already there (that attempt may have moved history).
        let placed = match console {
            // Fence abort before any console effect; a settle in progress or a
            // failed one is finished by rerunning it with the same ID.
            None => {
                anyhow::ensure!(idle_on(&tx, key, session)?, "Topic is active or held");
                tx.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,'settling') ON CONFLICT(key) DO NOTHING",
                    [settled_key(id)],
                )? == 1
            }
            Some(console) => {
                tx.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,?2)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![settled_key(id), console.to_string()],
                )?;
                true
            }
        };
        tx.commit()?;
        Ok(placed)
    }

    /// Remove a settle fence that no console effect followed.
    pub(crate) fn withdraw_workspace_settle(&self, id: &str) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "DELETE FROM bot_state WHERE key=?1 AND value='settling'",
            [settled_key(id)],
        )?;
        Ok(())
    }

    /// The exact relocation a Claude worker must perform before resuming this
    /// topic's native session from its current directory.
    pub(crate) fn claude_workspace_relocation(
        &self,
        key: SessionKey,
        session: i64,
        cwd: &std::path::Path,
    ) -> Result<Option<WorkspaceRelocation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(cwd) = cwd.to_str() else {
            return Ok(None);
        };
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM topic_workspace_migrations WHERE chat_id=?1 AND thread_id=?2
                   AND session_id=?3 AND state='committed' AND harness='claude' AND target_cwd=?4
                   AND native_session IS NOT NULL ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                params![key.chat_id, key.thread_id, session, cwd],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        let row = migration_on(&conn, &id)?.context("Migration record unavailable")?;
        if !relocation_pending_on(&conn, &row.0, row.2.unwrap_or_default())? {
            return Ok(None);
        }
        Ok(row
            .0
            .native_session
            .clone()
            .map(|session_id| WorkspaceRelocation {
                migration_id: id,
                session_id,
                from: row.0.previous_cwd.clone(),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(store: &Store, session: i64, status: &str, native: Option<&str>) -> i64 {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,execution_harness,native_thread_id)
             VALUES(?1,100,'fixture',?2,?3,'claude',?4)",
            params![session, status, now_string(), native],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn migration(
        id: &str,
        key: SessionKey,
        session: i64,
        native: &str,
        from: &str,
        to: &str,
    ) -> WorkspaceMigration {
        WorkspaceMigration {
            id: id.to_owned(),
            key,
            human: 100,
            session_id: session,
            harness: "claude".to_owned(),
            native_session: Some(native.to_owned()),
            previous_cwd: PathBuf::from(from),
            target_cwd: PathBuf::from(to),
            folder: PathBuf::from(to),
            repository: None,
        }
    }

    #[test]
    fn repair_records_a_committed_claude_move_and_settle_fences_abort() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap()
            .id;
        // Gateway already names the own folder; the transcript is still under /old.
        store
            .set_session_cwd(key, std::path::Path::new("/new"))
            .unwrap();
        let native = "0b6b3f5e-9a31-4c47-8d2f-2b1a7f0c1e11";
        turn(&store, session, "failed", Some(native));
        let id = "018f0c7e-0000-7000-8000-0000000000c1";
        let repair = migration(id, key, session, native, "/old", "/new");

        // Another native session, another directory or a busy topic is refused.
        let mut other = repair.clone();
        other.native_session = Some("1b6b3f5e-9a31-4c47-8d2f-2b1a7f0c1e11".into());
        assert!(store.record_workspace_repair(&other).is_err());
        let mut elsewhere = repair.clone();
        elsewhere.target_cwd = PathBuf::from("/elsewhere");
        assert!(store.record_workspace_repair(&elsewhere).is_err());
        store.set_session_busy(key, true).unwrap();
        assert!(store.record_workspace_repair(&repair).is_err());
        store.set_session_busy(key, false).unwrap();

        let recorded = store.record_workspace_repair(&repair).unwrap();
        assert_eq!(recorded["state"], "committed");
        assert_eq!(recorded["working_directory"], "/new");
        assert_eq!(recorded["native_resume_pending"], true);
        assert_eq!(recorded["console_settle"], "none");
        // A retry reads it back; a changed selection under the same ID is refused.
        assert_eq!(store.record_workspace_repair(&repair).unwrap(), recorded);
        let mut changed = repair.clone();
        changed.previous_cwd = PathBuf::from("/older");
        assert!(store.record_workspace_repair(&changed).is_err());
        // The next Claude turn in /new carries the relocation from /old.
        let relocation = store
            .claude_workspace_relocation(key, session, std::path::Path::new("/new"))
            .unwrap()
            .unwrap();
        assert_eq!(relocation.session_id, native);
        assert_eq!(relocation.from, PathBuf::from("/old"));

        // Once a settle began, abort cannot strand the moved transcript.
        let console = serde_json::json!({"settled": true});
        assert!(
            store
                .record_workspace_settle(id, key, 101, session, None)
                .is_err()
        );
        store
            .record_workspace_settle(id, key, 100, session, None)
            .unwrap();
        let (_, value) = store.workspace_migration(id, key, 100).unwrap().unwrap();
        assert_eq!(value["console_settle"], "settling");
        assert!(
            store
                .abort_workspace_migration(id, key, 100, session)
                .is_err()
        );
        store
            .record_workspace_settle(id, key, 100, session, Some(&console))
            .unwrap();
        let (_, value) = store.workspace_migration(id, key, 100).unwrap().unwrap();
        assert_eq!(value["console_settle"], "settled");
        store.withdraw_workspace_settle(id).unwrap();
        let (_, value) = store.workspace_migration(id, key, 100).unwrap().unwrap();
        assert_eq!(value["console_settle"], "settled");
        assert!(
            store
                .abort_workspace_migration(id, key, 100, session)
                .is_err()
        );
        assert_eq!(
            store.get_session(key).unwrap().unwrap().cwd,
            PathBuf::from("/new")
        );
        // A completed turn of the same native session ends the relocation.
        turn(&store, session, "completed", Some(native));
        assert!(
            store
                .claude_workspace_relocation(key, session, std::path::Path::new("/new"))
                .unwrap()
                .is_none()
        );
    }

    const SETTLE_ID: &str = "018f0c7e-0000-7000-8000-0000000000c2";

    /// A committed Claude migration from /old to /new, ready to settle.
    fn settle_fixture() -> (tempfile::NamedTempFile, Store, SessionKey, i64) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap()
            .id;
        store
            .set_session_cwd(key, std::path::Path::new("/new"))
            .unwrap();
        let native = "0b6b3f5e-9a31-4c47-8d2f-2b1a7f0c1e11";
        turn(&store, session, "failed", Some(native));
        store
            .record_workspace_repair(&migration(SETTLE_ID, key, session, native, "/old", "/new"))
            .unwrap();
        (file, store, key, session)
    }

    #[test]
    fn a_retry_never_withdraws_the_fence_an_earlier_attempt_placed() {
        let (_file, store, key, session) = settle_fixture();
        let id = SETTLE_ID;
        // The first attempt places the fence; its worker dies after moving
        // the transcript, before the profile: the fence stays.
        assert!(
            store
                .record_workspace_settle(id, key, 100, session, None)
                .unwrap()
        );
        // The retry finds it already there: it did not place it, so a
        // refusal of the retry does not withdraw it and abort stays refused.
        assert!(
            !store
                .record_workspace_settle(id, key, 100, session, None)
                .unwrap()
        );
        assert!(
            store
                .abort_workspace_migration(id, key, 100, session)
                .is_err()
        );
        // With the end proven, the retry finishes the move.
        store
            .record_workspace_settle(
                id,
                key,
                100,
                session,
                Some(&serde_json::json!({"settled": true})),
            )
            .unwrap();
        let (_, value) = store.workspace_migration(id, key, 100).unwrap().unwrap();
        assert_eq!(value["console_settle"], "settled");
    }

    #[test]
    fn a_first_attempt_refused_withdraws_its_own_fence_and_abort_is_allowed() {
        let (_file, store, key, session) = settle_fixture();
        let id = SETTLE_ID;
        assert!(
            store
                .record_workspace_settle(id, key, 100, session, None)
                .unwrap()
        );
        store.withdraw_workspace_settle(id).unwrap();
        let (_, value) = store.workspace_migration(id, key, 100).unwrap().unwrap();
        assert_eq!(value["console_settle"], "none");
        store
            .abort_workspace_migration(id, key, 100, session)
            .unwrap();
        assert_eq!(
            store.get_session(key).unwrap().unwrap().cwd,
            PathBuf::from("/old")
        );
    }

    #[test]
    fn claude_migration_commits_once_and_relocates_the_same_native_session_until_it_resumes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap()
            .id;
        store
            .set_session_cwd(key, std::path::Path::new("/old"))
            .unwrap();
        let native = "0b6b3f5e-9a31-4c47-8d2f-2b1a7f0c1e11";
        let first = turn(&store, session, "completed", Some(native));
        let id = "018f0c7e-0000-7000-8000-000000000001";
        let prepared = migration(id, key, session, native, "/old", "/new");

        // Preparation is recorded once and a retry reads it back.
        let before = store.prepare_workspace_migration(&prepared).unwrap();
        assert_eq!(before["state"], "prepared");
        assert_eq!(before["working_directory"], "/old");
        assert_eq!(
            store.prepare_workspace_migration(&prepared).unwrap(),
            before
        );
        let mut changed = prepared.clone();
        changed.target_cwd = PathBuf::from("/elsewhere");
        changed.folder = PathBuf::from("/elsewhere");
        assert!(store.prepare_workspace_migration(&changed).is_err());
        let other = migration(
            "018f0c7e-0000-7000-8000-000000000002",
            key,
            session,
            native,
            "/old",
            "/new",
        );
        assert!(
            store.prepare_workspace_migration(&other).is_err(),
            "one unfinished migration per topic"
        );
        assert!(
            store
                .claude_workspace_relocation(key, session, std::path::Path::new("/new"))
                .unwrap()
                .is_none()
        );

        // An active topic or a held writer cannot commit.
        store.set_session_busy(key, true).unwrap();
        assert!(
            store
                .commit_workspace_migration(id, key, 100, session)
                .is_err()
        );
        store.set_session_busy(key, false).unwrap();
        store
            .save_bot_state("native_writer_hold:100:7", "fixture")
            .unwrap();
        assert!(
            store
                .commit_workspace_migration(id, key, 100, session)
                .is_err()
        );
        store.take_bot_state("native_writer_hold:100:7").unwrap();
        assert!(
            store
                .commit_workspace_migration(id, key, 101, session)
                .is_err()
        );

        let committed = store
            .commit_workspace_migration(id, key, 100, session)
            .unwrap();
        assert_eq!(committed["state"], "committed");
        assert_eq!(committed["working_directory"], "/new");
        assert_eq!(committed["native_resume_pending"], true);
        assert_eq!(
            store
                .commit_workspace_migration(id, key, 100, session)
                .unwrap(),
            committed
        );
        assert_eq!(
            store.prepare_workspace_migration(&prepared).unwrap(),
            committed
        );
        assert_eq!(
            store
                .topic_native_session(session, "claude")
                .unwrap()
                .as_deref(),
            Some(native)
        );
        let relocation = store
            .claude_workspace_relocation(key, session, std::path::Path::new("/new"))
            .unwrap()
            .unwrap();
        assert_eq!(relocation.session_id, native);
        assert_eq!(relocation.from, PathBuf::from("/old"));
        assert!(
            store
                .claude_workspace_relocation(key, session, std::path::Path::new("/old"))
                .unwrap()
                .is_none()
        );

        // Once input reached the new directory, the old one is never restored.
        let resumed = turn(&store, session, "running", None);
        assert!(resumed > first);
        assert!(
            store
                .abort_workspace_migration(id, key, 100, session)
                .is_err()
        );
        assert!(
            store
                .claude_workspace_relocation(key, session, std::path::Path::new("/new"))
                .unwrap()
                .is_some()
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status='completed',native_thread_id=?2 WHERE id=?1",
                params![resumed, native],
            )
            .unwrap();
        assert!(
            store
                .claude_workspace_relocation(key, session, std::path::Path::new("/new"))
                .unwrap()
                .is_none()
        );
        let (_, read) = store.workspace_migration(id, key, 100).unwrap().unwrap();
        assert_eq!(read["native_resume_pending"], false);
        assert!(
            store
                .workspace_migration(id, SessionKey::new(100, Some(8)), 100)
                .is_err()
        );

        // A later migration may start, and is reverted only before new input.
        let later_id = "018f0c7e-0000-7000-8000-000000000003";
        let later = migration(later_id, key, session, native, "/new", "/newer");
        store.prepare_workspace_migration(&later).unwrap();
        store
            .commit_workspace_migration(later_id, key, 100, session)
            .unwrap();
        let reverted = store
            .abort_workspace_migration(later_id, key, 100, session)
            .unwrap();
        assert_eq!(reverted["state"], "reverted");
        assert_eq!(reverted["working_directory"], "/new");
        assert_eq!(
            store
                .abort_workspace_migration(later_id, key, 100, session)
                .unwrap(),
            reverted
        );
        assert!(
            store
                .commit_workspace_migration(later_id, key, 100, session)
                .is_err()
        );
        assert!(
            store
                .claude_workspace_relocation(key, session, std::path::Path::new("/newer"))
                .unwrap()
                .is_none()
        );

        // A prepared migration can be withdrawn without touching the topic.
        let withdrawn_id = "018f0c7e-0000-7000-8000-000000000004";
        store
            .prepare_workspace_migration(&migration(
                withdrawn_id,
                key,
                session,
                native,
                "/new",
                "/third",
            ))
            .unwrap();
        assert_eq!(
            store
                .abort_workspace_migration(withdrawn_id, key, 100, session)
                .unwrap()["state"],
            "aborted"
        );
        assert_eq!(
            store.get_session(key).unwrap().unwrap().cwd,
            PathBuf::from("/new")
        );

        // Restart keeps the committed record.
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert_eq!(
            reopened
                .workspace_migration(id, key, 100)
                .unwrap()
                .unwrap()
                .1["state"],
            "committed"
        );
    }
}
