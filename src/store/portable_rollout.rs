//! Temporary admission fence for replacing a Gateway collector. Native workers
//! and the SQLite writer keep operating while the fence is armed.
//!
//! Admission pause: while the fence is armed for the current writer, routed
//! dispatch holds every new turn for every harness, Codex included. The input
//! stays retained (`retained_unsent` plus a deferral marker) and nothing is
//! rejected or reported as failed. Input that steers into an already active
//! turn of the same harness is not held, because it starts no new turn; portable
//! originals are additionally held at native preparation. Held originals are
//! requeued with their original admission generation on cancel, after the
//! window expires (by the periodic known-unsent recovery), or by the successor
//! writer at startup, since the fence binds only the writer that armed it. Only
//! inputs without a local turn or native identity are requeued; an uncertain
//! input is never replayed. `rollout begin UUID [SECONDS]` arms the window
//! (default 180 s, bounded to 30..=1800 s).
//!
//! Classic Telegram messages that would start a new turn (a plain human
//! message, not a command or an album, in a topic with no running turn) are
//! held too: their journal row moves from `processing` to `rollout_held`
//! before any handler runs. Later messages of a topic with held updates are
//! held behind them, so order is kept. A restart leaves `rollout_held` as it
//! is. Once no window is armed for the current writer (cancel, expiry, or a
//! successor writer), the topic dispatcher claims them oldest first back to
//! `processing` and runs them as ordinary updates; one whose admission
//! generation was retired, or whose author is no longer allowed, becomes
//! `undetermined` for an explicit retry instead of being replayed.
use super::Store;
use crate::interaction::{Instruction, TransportPhase};
use anyhow::{Result, bail};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const FENCE: &str = "portable_rollout";
const DEFERRED: &str = "portable_rollout_deferred:";
/// Classic Telegram updates held by an armed window keep this journal status.
const HELD_UPDATE: &str = "rollout_held";
const WINDOW_SECONDS: i64 = 180;
const WINDOW_BOUNDS: std::ops::RangeInclusive<i64> = 30..=1800;

#[derive(Deserialize, Serialize)]
struct Rollout {
    id: Uuid,
    writer: String,
    expires_at: i64,
}

fn fence_on(conn: &Connection, writer: &str) -> Result<Option<Rollout>> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [FENCE], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let fence: Rollout = serde_json::from_str(&raw)?;
    Ok((fence.writer == writer && fence.expires_at > Utc::now().timestamp()).then_some(fence))
}

fn ensure_writer_on(conn: &Connection, writer: &str) -> Result<()> {
    anyhow::ensure!(
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?,
        "Rollout requires the current SQLite writer"
    );
    Ok(())
}

pub(super) fn defer_on(conn: &Connection, writer: &str, input: &Instruction) -> Result<bool> {
    let Some(fence) = fence_on(conn, writer)? else {
        return Ok(false);
    };
    let mut deferred = input.clone();
    deferred.phase = TransportPhase::RetainedUnsent;
    let changed = conn.execute(
        "UPDATE interaction_instructions SET phase='retained_unsent',doc=?2 WHERE id=?1 AND phase='queued'",
        params![input.id, serde_json::to_string(&deferred)?],
    )?;
    anyhow::ensure!(changed == 1, "Portable original changed before deferral");
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES (?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![format!("{DEFERRED}{}", input.id), fence.id.to_string()],
    )?;
    Ok(true)
}

/// Whether the original is retained by a rollout, to start once it is over.
pub(super) fn deferred_on(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
        [format!("{DEFERRED}{id}")],
        |r| r.get(0),
    )?)
}

pub(super) fn claimed_on(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM bot_state WHERE key=?1",
        [format!("{DEFERRED}{id}")],
    )?;
    Ok(())
}

/// Preserve the predecessor's queue classification before startup changes it to
/// retained_unsent. A reservation or a native receipt excludes automatic recovery.
/// What returns to whoever asked (an answer, or the notice that there is none) is
/// preserved whatever the harness, and with no resident worker too: its sender
/// holds the receipt already, so nobody else delivers it again.
pub(super) fn preserve_restart_queue_on(
    conn: &Connection,
    writer: &str,
    recover_resident: bool,
) -> Result<()> {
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
           AND (
               (s.channel='local-session-result'
                -- Codex admission records its bound thread: no attempt yet.
                AND (json_extract(i.doc,'$.native_thread') IS NULL
                     OR json_extract(i.doc,'$.native_thread')
                        =json_extract(i.doc,'$.target_execution.native_session')))
               OR (?3 AND json_extract(i.doc,'$.target_execution.harness')<>'codex'
                   AND json_extract(i.doc,'$.native_thread') IS NULL
                   AND ((s.channel GLOB 'telegram:*' AND s.update_id IS NOT NULL)
                        OR (s.channel='local-session' AND EXISTS (
                            SELECT 1 FROM interaction_session_requests r
                            WHERE r.target_instruction=i.id AND r.human_id=s.human_id
                              AND r.phase='requested' AND json_extract(r.doc,'$.hold') IS NULL
                        ))))
           )
           AND json_extract(i.doc,'$.local_turn') IS NULL
           AND json_extract(i.doc,'$.native_turn') IS NULL
           AND json_extract(i.doc,'$.native_muse_command_id') IS NULL
           AND NOT coalesce(json_extract(i.doc,'$.native_input_accepted'), 0)",
        params![DEFERRED, writer, recover_resident],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn portable_rollout_control(
        &self,
        verb: &str,
        id: Uuid,
        window: Option<i64>,
    ) -> Result<Value> {
        anyhow::ensure!(
            window.is_none() || verb == "begin",
            "Only rollout begin accepts a window"
        );
        let window = window.unwrap_or(WINDOW_SECONDS);
        anyhow::ensure!(
            WINDOW_BOUNDS.contains(&window),
            "Rollout window must be {}..={} seconds",
            WINDOW_BOUNDS.start(),
            WINDOW_BOUNDS.end()
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_writer_on(&tx, &self.instance_id)?;
        let active = fence_on(&tx, &self.instance_id)?;
        let fence = match verb {
            "begin" => {
                if let Some(fence) = active {
                    anyhow::ensure!(fence.id == id, "Another rollout is already draining");
                    Some(fence)
                } else {
                    let fence = Rollout {
                        id,
                        writer: self.instance_id.clone(),
                        expires_at: Utc::now().timestamp() + window,
                    };
                    tx.execute(
                        "INSERT INTO bot_state(key,value) VALUES(?1,?2)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        params![FENCE, serde_json::to_string(&fence)?],
                    )?;
                    Some(fence)
                }
            }
            "status" => active.filter(|f| f.id == id),
            "cancel" => {
                anyhow::ensure!(
                    active.is_some_and(|f| f.id == id),
                    "Rollout fence has changed or expired"
                );
                tx.execute("DELETE FROM bot_state WHERE key=?1", [FENCE])?;
                None
            }
            _ => bail!("Use rollout begin UUID [SECONDS] | status UUID | cancel UUID"),
        };
        let preparing: i64 = tx.query_row(
            "SELECT count(*) FROM turns WHERE status='running'
             AND execution_harness IS NOT NULL AND execution_harness!='codex'
             AND resident_attempt IS NULL",
            [],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(json!({
            "rollout": id,
            "armed": fence.is_some(),
            "ready": fence.is_some() && preparing == 0,
            "preparing": preparing,
            "expires_at": fence.as_ref().map(|value| value.expires_at),
        }))
    }

    /// Hold a queued input that would start a new turn while this writer's
    /// rollout fence is armed. Returns false when no fence is armed.
    pub(crate) fn rollout_defer_admission(&self, input: &Instruction) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(current) = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
        else {
            return Ok(false);
        };
        if current.phase != TransportPhase::Queued || current.local_turn.is_some() {
            return Ok(false);
        }
        let deferred = defer_on(&tx, &self.instance_id, &current)?;
        tx.commit()?;
        Ok(deferred)
    }

    /// Hold a classic Telegram update that would start a new turn while this
    /// writer's window is armed. The caller has already moved the update to
    /// `processing`; a running turn in the topic lets it through (it steers or
    /// queues as usual) unless earlier updates of the topic are already held.
    pub(crate) fn rollout_hold_update(
        &self,
        update_id: i64,
        key: crate::models::SessionKey,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if fence_on(&tx, &self.instance_id)?.is_none() {
            return Ok(false);
        }
        let (earlier, running): (bool, bool) = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM incoming_updates WHERE status=?3 AND update_id<?4
                 AND json_extract(payload_json,'$.message.chat.id')=?1
                 AND COALESCE(json_extract(payload_json,'$.message.message_thread_id'),0)=?2),
             EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
                 WHERE s.chat_id=?1 AND s.thread_id=?2 AND t.status='running')",
            params![key.chat_id, key.thread_id, HELD_UPDATE, update_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if running && !earlier {
            return Ok(false);
        }
        let held = tx.execute(
            "UPDATE incoming_updates SET status=?2,updated_at=?3
             WHERE update_id=?1 AND instance_id=?4 AND status='processing' AND turn_id IS NULL",
            params![
                update_id,
                HELD_UPDATE,
                super::now_string(),
                self.instance_id
            ],
        )? == 1;
        tx.commit()?;
        Ok(held)
    }

    /// Topics with held classic updates, once no window is armed for this writer.
    pub(crate) fn rollout_held_update_topics(&self) -> Result<Vec<crate::models::SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if fence_on(&conn, &self.instance_id)?.is_some() {
            return Ok(Vec::new());
        }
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

    /// Claim the oldest held classic update of a topic once no window is armed
    /// for this writer. An update whose admission generation was retired or
    /// whose author is no longer allowed becomes `undetermined` (kept for an
    /// explicit human retry, never replayed). A Stop fence or a held native
    /// writer keeps it held.
    pub(crate) fn claim_rollout_held_update(
        &self,
        key: crate::models::SessionKey,
    ) -> Result<Option<crate::telegram::Update>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if fence_on(&tx, &self.instance_id)?.is_some() {
            return Ok(None);
        }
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

    pub(crate) fn requeue_rollout_originals(
        &self,
        human: i64,
        limit: usize,
    ) -> Result<Vec<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_writer_on(&tx, &self.instance_id)?;
        if fence_on(&tx, &self.instance_id)?.is_some() {
            return Ok(Vec::new());
        }
        tx.execute(
            "DELETE FROM bot_state AS marker WHERE marker.key IN (
                SELECT b.key FROM bot_state b
                LEFT JOIN interaction_instructions i ON b.key=?1||i.id
                WHERE b.key GLOB (?1||'*')
                  AND (i.id IS NULL OR i.phase NOT IN ('retained_unsent','queued'))
                LIMIT ?2
             )",
            params![DEFERRED, limit],
        )?;
        let ids = {
            let mut statement = tx.prepare(
                "SELECT i.id FROM bot_state b
                 JOIN interaction_instructions i ON b.key=?1||i.id
                 JOIN interaction_sources s ON s.id=i.input_id
                 WHERE s.human_id=?2 AND i.phase='retained_unsent'
                   AND json_extract(i.doc,'$.local_turn') IS NULL
                   -- Codex admission records its bound thread; only a transport
                   -- receipt (local turn, native turn, acceptance) marks an attempt.
                   AND (json_extract(i.doc,'$.native_thread') IS NULL
                        OR json_extract(i.doc,'$.native_thread')
                           =json_extract(i.doc,'$.target_execution.native_session'))
                   AND json_extract(i.doc,'$.native_turn') IS NULL
                   AND json_extract(i.doc,'$.native_muse_command_id') IS NULL
                   AND NOT coalesce(json_extract(i.doc,'$.native_input_accepted'), 0)
                 ORDER BY i.rowid LIMIT ?3",
            )?;
            statement
                .query_map(params![DEFERRED, human, limit], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut ready = Vec::new();
        for id in ids {
            let Some(mut input) = super::interaction::instruction_on(&tx, &id, human)? else {
                continue;
            };
            let caller: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT caller_chat,caller_topic FROM interaction_session_requests
                     WHERE target_instruction=?1 AND human_id=?2",
                    params![id, human],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((chat, topic)) = caller {
                let caller = crate::models::SessionKey::new(chat, Some(topic));
                if super::stopping::fenced_on(&tx, caller)?
                    || super::maintenance_writer_held_on(&tx, caller)?
                {
                    claimed_on(&tx, &id)?;
                    continue;
                }
            }
            if !super::routed_portable::deferred_original_current_on(
                &tx,
                &input,
                &self.instance_id,
            )? {
                // Keep the source retained for ordinary scoped recovery if
                // the current admission conditions no longer allow it.
                claimed_on(&tx, &id)?;
                continue;
            }
            input.phase = TransportPhase::Queued;
            if input
                .target_execution
                .as_ref()
                .is_none_or(|binding| !binding.harness.is_portable())
            {
                // Portable originals release their marker at native preparation.
                // A Codex original is released here; a later armed window marks
                // it again when dispatch holds it.
                claimed_on(&tx, &id)?;
            }
            tx.execute(
                "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3
                 WHERE id=?1 AND phase='retained_unsent'",
                params![id, serde_json::to_string(&input)?, self.instance_id],
            )?;
            ready.push(input);
        }
        tx.commit()?;
        Ok(ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{RequestRelation, ReturnRoute, SourceInput};
    use crate::models::SessionKey;

    fn open(path: &std::path::Path) -> Store {
        Store::open(path, &[100], &super::super::tests::defaults()).unwrap()
    }

    fn expires_at(value: &Value) -> i64 {
        value["expires_at"].as_i64().unwrap()
    }

    fn journal(store: &Store, update: i64, thread: i64) {
        let raw = json!({"update_id":update,"direct_human_text":true,"message":{
            "date":0,"message_id":update,"message_thread_id":thread,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":"Start the next step."}});
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
            [update],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
             VALUES(?1,?2,'processing',?3,?4)",
            params![
                update,
                raw.to_string(),
                store.instance_id,
                Utc::now().to_rfc3339()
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

    fn running_turn(store: &Store, key: SessionKey) {
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        let session = store.get_session(key).unwrap().unwrap();
        store
            .record_turn_started(
                session.id,
                &crate::models::TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "Work".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
    }

    #[test]
    fn held_telegram_updates_survive_restart_and_are_claimed_once_in_order() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let work = SessionKey::new(100, Some(7));
        let busy = SessionKey::new(100, Some(8));
        store
            .ensure_session(work, 100, &super::super::tests::defaults())
            .unwrap();
        running_turn(&store, busy);
        for (update, thread) in [(71, 7), (72, 7), (73, 8)] {
            journal(&store, update, thread);
        }
        // Without an armed window nothing is held.
        assert!(!store.rollout_hold_update(71, work).unwrap());
        store
            .portable_rollout_control("begin", Uuid::now_v7(), Some(600))
            .unwrap();
        assert!(store.rollout_hold_update(71, work).unwrap());
        // A turn now runs in the topic, but an earlier update is held: keep order.
        running_turn(&store, work);
        assert!(store.rollout_hold_update(72, work).unwrap());
        // A running turn with nothing held lets the message steer or queue.
        assert!(!store.rollout_hold_update(73, busy).unwrap());
        assert_eq!(update_status(&store, 73), "processing");
        // The armed window keeps them held.
        assert!(store.claim_rollout_held_update(work).unwrap().is_none());
        assert!(store.rollout_held_update_topics().unwrap().is_empty());
        let predecessor = store.instance_id.clone();
        drop(store);
        let store = open(file.path());
        assert_ne!(store.instance_id, predecessor);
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
        let work = SessionKey::new(100, Some(7));
        journal(&store, 81, 7);
        let rollout = Uuid::now_v7();
        store
            .portable_rollout_control("begin", rollout, None)
            .unwrap();
        assert!(store.rollout_hold_update(81, work).unwrap());
        store
            .save_bot_state("stop_admission_epoch:100", "later")
            .unwrap();
        store
            .portable_rollout_control("cancel", rollout, None)
            .unwrap();
        assert!(store.claim_rollout_held_update(work).unwrap().is_none());
        assert_eq!(update_status(&store, 81), "undetermined");
    }

    #[test]
    fn begin_accepts_a_bounded_window_and_keeps_the_default() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let now = Utc::now().timestamp();
        let default = Uuid::now_v7();
        let armed = store
            .portable_rollout_control("begin", default, None)
            .unwrap();
        assert_eq!(armed["armed"], true);
        assert!((expires_at(&armed) - now - WINDOW_SECONDS).abs() <= 2);
        // Repeating begin keeps the armed window; another rollout is refused.
        assert!(
            store
                .portable_rollout_control("begin", Uuid::now_v7(), None)
                .is_err()
        );
        store
            .portable_rollout_control("cancel", default, None)
            .unwrap();
        for refused in [0, 29, 1801, -5] {
            assert!(
                store
                    .portable_rollout_control("begin", Uuid::now_v7(), Some(refused))
                    .is_err(),
                "{refused}"
            );
        }
        let selected = Uuid::now_v7();
        assert!(
            store
                .portable_rollout_control("status", selected, Some(600))
                .is_err()
        );
        let now = Utc::now().timestamp();
        let armed = store
            .portable_rollout_control("begin", selected, Some(600))
            .unwrap();
        assert!((expires_at(&armed) - now - 600).abs() <= 2);
        let status = store
            .portable_rollout_control("status", selected, None)
            .unwrap();
        assert_eq!(status["armed"], true);
        assert_eq!(expires_at(&status), expires_at(&armed));
        for edge in [30, 1800] {
            store
                .portable_rollout_control("cancel", selected, None)
                .ok();
            let id = Uuid::now_v7();
            assert!(
                store
                    .portable_rollout_control("begin", id, Some(edge))
                    .is_ok()
            );
            store.portable_rollout_control("cancel", id, None).unwrap();
        }
    }

    /// A Codex Telegram original in its own topic, after Telegram dispatch
    /// finished (`handled`), as routing dispatch sees it.
    fn codex_original(store: &Store, update: i64) -> Instruction {
        let key = SessionKey::new(100, Some(7));
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(key, "native-7").unwrap();
        let session = store.get_session(key).unwrap().unwrap();
        let text = "Continue the plan.";
        let raw = json!({"update_id":update,"direct_human_text":true,"message":{
            "date":0,"message_id":update,"message_thread_id":7,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":text}});
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
                [update],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(?1,?2,'handled',?3,?4)",
                params![
                    update,
                    raw.to_string(),
                    store.instance_id,
                    Utc::now().to_rfc3339()
                ],
            )
            .unwrap();
        }
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "telegram:123".into(),
            event_id: update.to_string(),
            update_id: Some(update),
            human_id: 100,
            target_sessions: vec![session.id],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(update),
            },
            text: text.into(),
        };
        let (input, fresh) = store
            .interaction_admit(&source, key, RequestRelation::New)
            .unwrap();
        assert!(fresh);
        assert!(
            input
                .target_execution
                .as_ref()
                .is_none_or(|binding| binding.harness == crate::execution::Harness::Codex)
        );
        store
            .interaction_bind_epoch(&input.id, 100, "initial")
            .unwrap();
        store
            .interaction_instruction(&input.id, 100)
            .unwrap()
            .unwrap()
    }

    fn held(store: &Store, input: &Instruction) -> (TransportPhase, bool, i64) {
        let current = store
            .interaction_instruction(&input.id, 100)
            .unwrap()
            .unwrap();
        let conn = store.conn.lock().unwrap();
        let marked = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
                [format!("{DEFERRED}{}", input.id)],
                |row| row.get(0),
            )
            .unwrap();
        let turns = conn
            .query_row("SELECT count(*) FROM turns", [], |row| row.get(0))
            .unwrap();
        (current.phase, marked, turns)
    }

    #[test]
    fn armed_window_holds_a_codex_original_until_cancel_requeues_it_once() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let input = codex_original(&store, 61);
        // Without a fence, admission is not held.
        assert!(!store.rollout_defer_admission(&input).unwrap());
        let rollout = Uuid::now_v7();
        store
            .portable_rollout_control("begin", rollout, Some(120))
            .unwrap();
        assert!(store.rollout_defer_admission(&input).unwrap());
        assert_eq!(
            held(&store, &input),
            (TransportPhase::RetainedUnsent, true, 0)
        );
        // The armed window keeps it held.
        assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
        assert_eq!(held(&store, &input).0, TransportPhase::RetainedUnsent);
        store
            .portable_rollout_control("cancel", rollout, None)
            .unwrap();
        let resumed = store.requeue_rollout_originals(100, 16).unwrap();
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].id, input.id);
        assert_eq!(resumed[0].phase, TransportPhase::Queued);
        assert_eq!(resumed[0].admission_epoch.as_deref(), Some("initial"));
        assert_eq!(held(&store, &input), (TransportPhase::Queued, false, 0));
        assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
    }

    #[test]
    fn expired_window_requeues_a_held_codex_original_without_restart() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let input = codex_original(&store, 62);
        store
            .portable_rollout_control("begin", Uuid::now_v7(), None)
            .unwrap();
        assert!(store.rollout_defer_admission(&input).unwrap());
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE bot_state SET value=json_set(value,'$.expires_at',?2) WHERE key=?1",
                params![FENCE, Utc::now().timestamp() - 1],
            )
            .unwrap();
        let resumed = store.requeue_rollout_originals(100, 16).unwrap();
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].id, input.id);
        assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
    }

    #[test]
    fn successor_writer_requeues_a_held_codex_original_once() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let input = codex_original(&store, 63);
        store
            .portable_rollout_control("begin", Uuid::now_v7(), Some(1800))
            .unwrap();
        assert!(store.rollout_defer_admission(&input).unwrap());
        let predecessor = store.instance_id.clone();
        drop(store);
        // Startup runs init_interaction(true) under a new writer identity.
        let store = open(file.path());
        assert_ne!(store.instance_id, predecessor);
        assert_eq!(
            held(&store, &input),
            (TransportPhase::RetainedUnsent, true, 0)
        );
        let resumed = store.requeue_rollout_originals(100, 16).unwrap();
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].id, input.id);
        assert_eq!(resumed[0].admission_epoch.as_deref(), Some("initial"));
        assert_eq!(held(&store, &input), (TransportPhase::Queued, false, 0));
        assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
    }

    #[test]
    fn a_held_original_with_a_local_turn_is_never_requeued() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let input = codex_original(&store, 64);
        let rollout = Uuid::now_v7();
        store
            .portable_rollout_control("begin", rollout, None)
            .unwrap();
        assert!(store.rollout_defer_admission(&input).unwrap());
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.local_turn',9) WHERE id=?1",
                [&input.id],
            )
            .unwrap();
        store
            .portable_rollout_control("cancel", rollout, None)
            .unwrap();
        assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
        assert_eq!(held(&store, &input).0, TransportPhase::RetainedUnsent);
    }

    #[test]
    fn restart_preserves_only_existing_portable_queue_admissions() -> Result<()> {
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
        for (resident, kept) in [
            // Without a resident worker, only what returns to whoever asked.
            (false, &["return", "return-codex"][..]),
            (true, &["queue", "return", "return-codex", "telegram"][..]),
        ] {
            preserve_restart_queue_on(&db, "next", resident)?;
            preserve_restart_queue_on(&db, "next", resident)?;
            let mut markers = db.prepare("SELECT key,value FROM bot_state ORDER BY key")?;
            let rows = markers
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let kept = kept
                .iter()
                .map(|id| (format!("{DEFERRED}{id}"), "old".to_string()));
            assert_eq!(rows, kept.collect::<Vec<_>>());
        }
        Ok(())
    }
}
