//! What a Gateway left waiting when another took its place.
//!
//! A release before this one could hold what people wrote while it was being
//! replaced: the journal row of a plain Telegram message moved from
//! `processing` to `rollout_held` before any handler ran. Nothing holds a
//! message any more, but the one that installs this release does, so what it
//! left is claimed here, oldest first, back to `processing`, and runs as an
//! ordinary update. One whose admission generation was retired, or whose author
//! is no longer allowed, becomes `undetermined` for an explicit retry instead of
//! being replayed.
//!
//! What returns to whoever asked and was still queued is marked before the
//! startup changes it to `retained_unsent`, so that it is queued again. An
//! uncertain input is never replayed.
use super::Store;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

const DEFERRED: &str = "portable_rollout_deferred:";
/// The journal status of a Telegram update that the Gateway before held.
const HELD_UPDATE: &str = "rollout_held";

/// Whether the original was marked to be queued again.
pub(super) fn deferred_on(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
        [format!("{DEFERRED}{id}")],
        |r| r.get(0),
    )?)
}

/// Preserve the predecessor's queue classification before startup changes it to
/// retained_unsent. A reservation or a native receipt excludes automatic recovery.
/// What returns to whoever asked (an answer, or the notice that there is none) is
/// preserved whatever the harness: its sender
/// holds the receipt already, so nobody else delivers it again.
pub(super) fn preserve_restart_queue_on(conn: &Connection, writer: &str) -> Result<()> {
    let installed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='interaction_session_requests' AND type='table')",
        [],
        |row| row.get(0),
    )?;
    if !installed {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO bot_state(key,value)
         SELECT ?1||i.id, i.instance_id FROM interaction_instructions i
         JOIN interaction_sources s ON s.id=i.input_id
         WHERE i.instance_id<>?2 AND i.phase='queued'
           AND s.channel='local-session-result'
           -- Codex admission records its bound thread: no attempt yet.
           AND (json_extract(i.doc,'$.native_thread') IS NULL
                OR json_extract(i.doc,'$.native_thread')
                   =json_extract(i.doc,'$.target_execution.native_session'))
           AND json_extract(i.doc,'$.local_turn') IS NULL
           AND json_extract(i.doc,'$.native_turn') IS NULL
           AND json_extract(i.doc,'$.native_muse_command_id') IS NULL
           AND NOT coalesce(json_extract(i.doc,'$.native_input_accepted'), 0)",
        params![DEFERRED, writer],
    )?;
    Ok(())
}

impl Store {
    /// Topics with held updates.
    pub(crate) fn rollout_held_update_topics(&self) -> Result<Vec<crate::models::SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut statement = conn.prepare(
            "SELECT DISTINCT json_extract(payload_json,'$.message.chat.id'),
                    COALESCE(json_extract(payload_json,'$.message.message_thread_id'),0)
             FROM incoming_updates WHERE status=?1",
        )?;
        let rows = statement.query_map([HELD_UPDATE], |row| {
            Ok(crate::models::SessionKey {
                chat_id: row.get(0)?,
                thread_id: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Claim the oldest held update of a topic. An update whose admission generation was retired or
    /// whose author is no longer allowed becomes `undetermined` (kept for an
    /// explicit human retry, never replayed). A Stop fence or a held native
    /// writer keeps it held.
    pub(crate) fn claim_rollout_held_update(
        &self,
        key: crate::models::SessionKey,
    ) -> Result<Option<crate::telegram::Update>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        loop {
            let row: Option<(i64, String, Option<String>, bool)> = tx
                .query_row(
                    "SELECT i.update_id,i.payload_json,i.media_group_id,
                        COALESCE(e.value=COALESCE(current.value,'initial') AND u.allowed=1,0)
                     FROM incoming_updates i
                     LEFT JOIN sessions s ON s.chat_id=?1 AND s.thread_id=?2
                     LEFT JOIN users u ON u.tg_user_id=json_extract(i.payload_json,'$.message.from.id')
                     LEFT JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
                     LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'
                         ||COALESCE(s.creator_user_id,json_extract(i.payload_json,'$.message.from.id'))
                     WHERE i.status=?3 AND i.turn_id IS NULL
                       AND json_extract(i.payload_json,'$.message.chat.id')=?1
                       AND COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0)=?2
                     ORDER BY i.update_id LIMIT 1",
                    params![key.chat_id, key.thread_id, HELD_UPDATE],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((update_id, payload, group, eligible)) = row else {
                tx.commit()?;
                return Ok(None);
            };
            if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)?
            {
                return Ok(None);
            }
            tx.execute(
                "UPDATE incoming_updates SET status=?1,updated_at=?2,instance_id=?3
                 WHERE update_id=?4 AND status=?5",
                params![
                    if eligible {
                        "processing"
                    } else {
                        "undetermined"
                    },
                    super::now_string(),
                    self.instance_id,
                    update_id,
                    HELD_UPDATE
                ],
            )?;
            if eligible {
                let update = crate::telegram::Update::from_journal(&payload, group)?;
                tx.commit()?;
                return Ok(Some(update));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn restart_preserves_only_what_returns_to_whoever_asked() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE bot_state(key TEXT PRIMARY KEY,value TEXT);
             CREATE TABLE interaction_instructions(id,input_id,instance_id,phase,doc);
             CREATE TABLE interaction_session_requests(target_instruction,human_id,phase,doc);
             CREATE TABLE interaction_sources(id,human_id,channel,update_id);",
        )?;
        for (id, writer, phase, channel, hold, local, accepted, harness) in [
            (
                "queue",
                "old",
                "queued",
                "local-session",
                false,
                None,
                false,
                "claude",
            ),
            (
                "waiting",
                "old",
                "queued",
                "local-session",
                true,
                None,
                false,
                "muse",
            ),
            (
                "reserved",
                "old",
                "queued",
                "local-session",
                false,
                Some(7),
                false,
                "qwen",
            ),
            (
                "accepted",
                "old",
                "queued",
                "local-session",
                false,
                None,
                true,
                "minimax",
            ),
            (
                "submitting",
                "old",
                "submitting",
                "local-session",
                false,
                None,
                false,
                "claude",
            ),
            (
                "historical",
                "old",
                "retained_unsent",
                "local-session",
                false,
                None,
                false,
                "claude",
            ),
            (
                "current",
                "next",
                "queued",
                "local-session",
                false,
                None,
                false,
                "claude",
            ),
            (
                "return",
                "old",
                "queued",
                "local-session-result",
                false,
                None,
                false,
                "claude",
            ),
            (
                "telegram",
                "old",
                "queued",
                "telegram:42",
                false,
                None,
                false,
                "claude",
            ),
            (
                "telegram-reserved",
                "old",
                "queued",
                "telegram:42",
                false,
                Some(8),
                false,
                "claude",
            ),
            (
                "telegram-missing-update",
                "old",
                "queued",
                "telegram:42",
                false,
                None,
                false,
                "claude",
            ),
            (
                "codex",
                "old",
                "queued",
                "local-session",
                false,
                None,
                false,
                "codex",
            ),
            (
                "return-codex",
                "old",
                "queued",
                "local-session-result",
                false,
                None,
                false,
                "codex",
            ),
            (
                "return-reserved",
                "old",
                "queued",
                "local-session-result",
                false,
                Some(9),
                false,
                "codex",
            ),
            (
                "return-accepted",
                "old",
                "queued",
                "local-session-result",
                false,
                None,
                true,
                "claude",
            ),
            (
                "return-submitting",
                "old",
                "submitting",
                "local-session-result",
                false,
                None,
                false,
                "codex",
            ),
        ] {
            db.execute(
                "INSERT INTO interaction_instructions VALUES (?1,?1,?2,?3,?4)",
                params![
                    id,
                    writer,
                    phase,
                    json!({"target_execution":{"harness":harness},
                        "local_turn":local,"native_input_accepted":accepted})
                    .to_string()
                ],
            )?;
            db.execute(
                "INSERT INTO interaction_sources VALUES (?1,100,?2,?3)",
                params![
                    id,
                    channel,
                    matches!(id, "telegram" | "telegram-reserved").then_some(42)
                ],
            )?;
            if channel != "local-session" {
                continue;
            }
            db.execute(
                "INSERT INTO interaction_session_requests VALUES (?1,100,'requested',?2)",
                params![
                    id,
                    if hold {
                        r#"{"hold":{"phase":"held"}}"#
                    } else {
                        "{}"
                    }
                ],
            )?;
        }
        for _ in 0..2 {
            preserve_restart_queue_on(&db, "next")?;
        }
        let mut markers = db.prepare("SELECT key,value FROM bot_state ORDER BY key")?;
        let rows = markers
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Only what returns to whoever asked.
        let kept =
            ["return", "return-codex"].map(|id| (format!("{DEFERRED}{id}"), "old".to_string()));
        assert_eq!(rows, kept);
        Ok(())
    }

    fn open(path: &std::path::Path) -> Store {
        Store::open(path, &[100], &super::super::tests::defaults()).unwrap()
    }

    /// A message of a person that the Gateway before held.
    fn held(store: &Store, update: i64, thread: i64) {
        let raw = json!({"update_id":update,"direct_human_text":true,"message":{
            "date":0,"message_id":update,"message_thread_id":thread,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":format!("Message {update}")}});
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
            [format!("stop_input_epoch:{update}")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
             VALUES(?1,?2,?3,'before',?4)",
            params![
                update,
                raw.to_string(),
                HELD_UPDATE,
                super::super::now_string()
            ],
        )
        .unwrap();
    }

    fn update_status(store: &Store, update: i64) -> String {
        store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM incoming_updates WHERE update_id=?1",
                [update],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn held_telegram_updates_survive_restart_and_are_claimed_once_in_order() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let work = crate::models::SessionKey::new(100, Some(7));
        store
            .ensure_session(work, 100, &super::super::tests::defaults())
            .unwrap();
        for update in [72, 71] {
            held(&store, update, 7);
        }
        drop(store);
        let store = open(file.path());
        assert_eq!(update_status(&store, 71), "rollout_held");
        assert_eq!(update_status(&store, 72), "rollout_held");
        assert_eq!(store.rollout_held_update_topics().unwrap(), vec![work]);
        let first = store.claim_rollout_held_update(work).unwrap().unwrap();
        assert_eq!(first.update_id, 71);
        assert_eq!(update_status(&store, 71), "processing");
        let second = store.claim_rollout_held_update(work).unwrap().unwrap();
        assert_eq!(second.update_id, 72);
        assert!(store.claim_rollout_held_update(work).unwrap().is_none());
        assert!(store.rollout_held_update_topics().unwrap().is_empty());
    }

    #[test]
    fn a_held_telegram_update_with_a_retired_generation_is_never_replayed() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let work = crate::models::SessionKey::new(100, Some(7));
        held(&store, 81, 7);
        store
            .save_bot_state("stop_admission_epoch:100", "later")
            .unwrap();
        assert!(store.claim_rollout_held_update(work).unwrap().is_none());
        assert_eq!(update_status(&store, 81), "undetermined");
    }
}
