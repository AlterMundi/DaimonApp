//! A durable, attributed publication hold on one conversation's journal
//! (#1829 rollback).
//!
//! It lives in the journal itself, so it outlasts a restart of its host and
//! owes nothing to an engine flag lease: a handover lease that expires, or a
//! conversation that stays with its engine, leaves it in place. While it is
//! `closed`, every new part is refused, fresh or completion; while it is
//! `drain`, only a completion of a pinned group's missing part (still
//! bounded by its own window and anchor checks) is admitted. Exact repeats,
//! receipts, confirmations, the list and retirement are served throughout,
//! because they are answered before or without admission. It pauses
//! publication only: the conversation's ordinary inputs and its owner are not
//! involved. Only the cutover that placed it changes or lifts it.
//!
//! **Across versions.** The host checks it in its admission callback
//! ([`admits`]) for a precise refusal, and the journal enforces it itself: a
//! trigger refuses the insert of a part the hold forbids. A trigger is part
//! of the database file, so a writer of an earlier release, which knows
//! nothing of the hold (`SabioAstra`'s review of #1862: 147b6866 committed a
//! fresh part on a `closed` journal), is refused too and adds no row. The
//! table and the trigger exist only in a standalone journal (a new-core
//! entry's, [`crate::init_standalone`]); the old engine's store, whose
//! continuity exporter of earlier releases refuses an unknown table, never
//! gets them.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};

/// The table and its guard, created with a standalone journal only.
pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS conversation_matrix_publication_holds(
    entry_session INTEGER PRIMARY KEY REFERENCES sessions(id),cutover_id TEXT NOT NULL,
    actor TEXT NOT NULL,acquired_at_ms INTEGER NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('closed','drain')),changed_at_ms INTEGER NOT NULL);
    CREATE TRIGGER IF NOT EXISTS conversation_matrix_publication_hold_guard
    BEFORE INSERT ON conversation_matrix_publications
    WHEN EXISTS(SELECT 1 FROM conversation_matrix_publication_holds h
      WHERE h.entry_session=NEW.entry_session AND (h.mode='closed' OR NEW.completion_json IS NULL))
    BEGIN SELECT RAISE(ABORT,'Publication admission is paused for this conversation: a publication hold holds it'); END;";

/// A cutover id is an operator-chosen label: bounded, printable, no spaces.
pub fn valid_cutover_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// The hold on `session` now, if any.
pub fn read(conn: &Connection, session: i64) -> Result<Option<Value>> {
    Ok(conn
        .query_row(
            "SELECT cutover_id,actor,acquired_at_ms,mode,changed_at_ms
             FROM conversation_matrix_publication_holds WHERE entry_session=?1",
            [session],
            |r| {
                Ok(
                    json!({"cutover_id": r.get::<_, String>(0)?, "actor": r.get::<_, String>(1)?,
                    "acquired_at_ms": r.get::<_, i64>(2)?, "mode": r.get::<_, String>(3)?,
                    "changed_at_ms": r.get::<_, i64>(4)?}),
                )
            },
        )
        .optional()?)
}

/// Refuses a new part while a hold forbids it. The host calls it from the
/// commit's admission callback, inside the commit's transaction, so no
/// acquire can come between this and the write; the journal's trigger
/// refuses the same parts for any writer.
pub fn admits(conn: &Connection, session: i64, completion: bool) -> Result<()> {
    let held: Option<(String, String)> = conn
        .query_row(
            "SELECT cutover_id,mode FROM conversation_matrix_publication_holds WHERE entry_session=?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match held {
        None => Ok(()),
        Some((_, mode)) if mode == "drain" && completion => Ok(()),
        Some((id, mode)) if mode == "drain" => bail!(
            "Publication admission is paused for this conversation: publication hold {id} admits only completions"
        ),
        Some((id, _)) => {
            bail!(
                "Publication admission is paused for this conversation: publication hold {id} holds it"
            )
        }
    }
}

fn reply(conn: &Connection, session: i64, changed: bool) -> Result<Value> {
    // Read back after the transaction committed.
    Ok(json!({"changed": changed, "hold": read(conn, session)?}))
}

/// Places a `closed` hold, or confirms that this cutover already holds
/// (keeping its attribution, time and mode, so a repeat preserves `drain`).
/// Another cutover's hold refuses.
pub fn acquire(
    conn: &mut Connection,
    session: i64,
    cutover_id: &str,
    actor: &str,
    now: i64,
) -> Result<Value> {
    anyhow::ensure!(valid_cutover_id(cutover_id), "Invalid cutover id");
    anyhow::ensure!(!actor.trim().is_empty(), "Publication hold actor required");
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed = match read(&tx, session)? {
        Some(h) if h["cutover_id"] == cutover_id => false,
        Some(_) => bail!("Another operation holds this conversation's publications"),
        None => {
            tx.execute(
                "INSERT INTO conversation_matrix_publication_holds VALUES(?1,?2,?3,?4,'closed',?4)",
                params![session, cutover_id, actor, now],
            )?;
            true
        }
    };
    tx.commit()?;
    let back = reply(conn, session, changed)?;
    anyhow::ensure!(
        back["hold"]["cutover_id"] == cutover_id,
        "Publication hold did not read back"
    );
    // A repeated acquire keeps the hold as it is, `drain` included: after a
    // recovery, `close` (and `status`) establishes `closed`.
    Ok(back)
}

/// Switches this cutover's hold between `closed` and `drain`.
pub fn set_mode(
    conn: &mut Connection,
    session: i64,
    cutover_id: &str,
    drain: bool,
    now: i64,
) -> Result<Value> {
    anyhow::ensure!(valid_cutover_id(cutover_id), "Invalid cutover id");
    let mode = if drain { "drain" } else { "closed" };
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed = match read(&tx, session)? {
        None => bail!("No publication hold to change"),
        Some(h) if h["cutover_id"] != cutover_id => {
            bail!("This conversation's publication hold belongs to another operation")
        }
        Some(h) if h["mode"] == mode => false,
        Some(_) => {
            tx.execute(
                "UPDATE conversation_matrix_publication_holds SET mode=?2,changed_at_ms=?3 WHERE entry_session=?1",
                params![session, mode, now],
            )?;
            true
        }
    };
    tx.commit()?;
    let back = reply(conn, session, changed)?;
    // Both the owner and the mode: another cutover cannot have taken it
    // between the commit and this read without this one noticing.
    anyhow::ensure!(
        back["hold"]["cutover_id"] == cutover_id && back["hold"]["mode"] == mode,
        "Publication hold did not read back"
    );
    Ok(back)
}

/// Lifts the hold only if this cutover placed it. Absent is success, so a
/// repeated release after a lost reply is harmless.
pub fn release(conn: &mut Connection, session: i64, cutover_id: &str) -> Result<Value> {
    anyhow::ensure!(valid_cutover_id(cutover_id), "Invalid cutover id");
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed = match read(&tx, session)? {
        None => false,
        Some(h) if h["cutover_id"] == cutover_id => {
            tx.execute(
                "DELETE FROM conversation_matrix_publication_holds WHERE entry_session=?1",
                [session],
            )?;
            true
        }
        Some(_) => bail!("This conversation's publication hold belongs to another operation"),
    };
    tx.commit()?;
    let back = reply(conn, session, changed)?;
    anyhow::ensure!(
        back["hold"].is_null(),
        "Publication hold did not read back as released"
    );
    Ok(back)
}
