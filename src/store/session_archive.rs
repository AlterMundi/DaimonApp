//! Archive and restore of exact owned sessions (#1561).
//!
//! Archiving hides a session from the default lists (Interaction targets,
//! topic inventory, observer views) and refuses new session_requests to it.
//! It deletes nothing: the session row and id, turns, native binding, history
//! and workspace stay, and restore returns the session exactly to visible. It is
//! Gateway state only: no Telegram call. A topic Telegram reports as deleted is
//! a separate fact (the topic catalog's lifecycle 'deleted'); it offers archive
//! but never archives.
//!
//! session_archive is the current state per session; session_archive_receipts
//! is the append-only journal, one receipt per requested item, keyed by the
//! caller's request_id so a rerun returns the same receipts without writing.
use super::*;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Items in one archive or restore request.
pub(crate) const MAX_ARCHIVE_BATCH: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ArchiveAction {
    Archive,
    Restore,
}

/// What an archive does with work of the topic that never ended. The owner
/// decides it for one exact topic; without a word of theirs it refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unsettled {
    Refuse,
    /// Ends this exact unconfirmed attempt.
    Dismiss(uuid::Uuid),
    /// Ends the messages whose end is not known and those never sent, with
    /// nothing sent, and writes them down in the receipt. Never what is under way.
    Close,
}

/// A decision about to be written, and what its receipt says.
pub(crate) type Decision<'a> = Box<dyn FnOnce() -> Result<Value> + 'a>;

impl ArchiveAction {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "archive" => Some(Self::Archive),
            "restore" => Some(Self::Restore),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Restore => "restore",
        }
    }
}

/// Who asks and where: the requesting human, the chats that human may select
/// in, and conversations that cannot be archived (the Interaction general).
pub(crate) struct ArchiveScope {
    pub human: i64,
    pub chats: Vec<i64>,
    pub protected: Vec<SessionKey>,
}

const ARCHIVED: &str =
    "EXISTS(SELECT 1 FROM session_archive a WHERE a.session_id=s.id AND a.archived=1)";

/// The SQL condition, on a sessions row aliased 's', that it is archived.
pub(crate) fn archived_condition() -> &'static str {
    ARCHIVED
}

pub(super) fn session_archived_on(conn: &Connection, session: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_archive WHERE session_id=?1 AND archived=1)",
        [session],
        |row| row.get(0),
    )?)
}

fn valid_request_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn receipt(
    chat: i64,
    thread: i64,
    session: Option<i64>,
    outcome: &str,
    detail: Option<&str>,
    at: &str,
) -> Value {
    let mut value =
        json!({"chat_id":chat,"thread_id":thread,"session_id":session,"outcome":outcome,"at":at});
    if let Some(detail) = detail {
        if let Some(decision) = detail.strip_prefix("owner_dismissal:") {
            value["dismissal"] = serde_json::from_str(decision).unwrap_or(Value::Null);
        } else if let Some(closed) = detail.strip_prefix("closed_unsettled:") {
            value["closed_unsettled"] = serde_json::from_str(closed).unwrap_or(Value::Null);
        } else {
            value["detail"] = json!(detail);
        }
    }
    value
}

/// Whether another conversation still waits for what it asked of this session.
fn requested_on(tx: &Connection, session: i64) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_session_requests r
             JOIN interaction_instructions i ON i.id=r.target_instruction
             WHERE i.session_id=?1 AND r.phase='requested')",
        [session],
        |r| r.get(0),
    )?)
}

/// Ends the messages of the session that never ended, by its owner's decision:
/// each keeps the phase it was in and the decision. What the receipt says of it.
fn close_unsettled_on(
    tx: &Connection,
    session: i64,
    human: i64,
    reason: Option<&str>,
    at: &str,
) -> Result<Value> {
    let found = {
        let mut query = tx.prepare(
            "SELECT id,phase FROM interaction_instructions
             WHERE session_id=?1 AND phase IN ('uncertain','retained_unsent') ORDER BY sequence,id",
        )?;
        query
            .query_map([session], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut phases = serde_json::Map::new();
    for (id, phase) in found {
        let decision = json!({"decision":"closed_by_owner","human_id":human,"phase_before":phase,
            "original_preservation":"unknown","replayed":false,"reason":reason,"at":at});
        tx.execute(
            "UPDATE interaction_instructions SET phase='cancelled',
               doc=json_set(doc,'$.phase','cancelled','$.owner_archive_dismissal',json(?2)) WHERE id=?1",
            params![id, decision.to_string()],
        )?;
        let ids = phases.entry(phase).or_insert_with(|| json!([]));
        ids.as_array_mut().context("Not a list")?.push(json!(id));
    }
    Ok(
        json!({"decision":"closed_by_owner","phases_before":phases,"sent":false,"delivery":"unknown"}),
    )
}

pub(crate) fn archived_threads_on(conn: &Connection, chat: i64) -> Result<HashSet<i64>> {
    let mut query = conn.prepare_cached(&format!(
        "SELECT s.thread_id FROM sessions s WHERE s.chat_id=?1 AND {ARCHIVED}"
    ))?;
    let rows = query
        .query_map([chat], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(rows)
}

impl Store {
    pub(super) fn init_session_archive(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS session_archive(
                 session_id INTEGER PRIMARY KEY,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                 human_id INTEGER NOT NULL,archived INTEGER NOT NULL CHECK(archived IN (0,1)),
                 reason TEXT,request_id TEXT NOT NULL,changed_at TEXT NOT NULL);
                 CREATE INDEX IF NOT EXISTS session_archive_chat ON session_archive(chat_id,thread_id);
                 CREATE TABLE IF NOT EXISTS session_archive_receipts(
                 id INTEGER PRIMARY KEY AUTOINCREMENT,request_id TEXT NOT NULL,human_id INTEGER NOT NULL,
                 action TEXT NOT NULL,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                 session_id INTEGER,outcome TEXT NOT NULL,detail TEXT,reason TEXT,at TEXT NOT NULL,
                 UNIQUE(human_id,request_id,chat_id,thread_id));
                 CREATE INDEX IF NOT EXISTS session_archive_receipts_session ON session_archive_receipts(session_id);
                 CREATE TRIGGER IF NOT EXISTS session_archive_receipts_no_update
                 BEFORE UPDATE ON session_archive_receipts
                 BEGIN SELECT RAISE(ABORT,'session archive receipts are append-only'); END;
                 CREATE TRIGGER IF NOT EXISTS session_archive_receipts_no_delete
                 BEFORE DELETE ON session_archive_receipts
                 BEGIN SELECT RAISE(ABORT,'session archive receipts are append-only'); END;",
            )?;
        Ok(())
    }

    /// The same with what is unsettled refused, as the tests ask it.
    #[cfg(test)]
    pub(crate) fn session_archive_apply(
        &self,
        scope: &ArchiveScope,
        action: ArchiveAction,
        request_id: &str,
        reason: Option<&str>,
        chat: i64,
        threads: &[i64],
    ) -> Result<Value> {
        self.session_archive_apply_deciding(
            scope,
            action,
            request_id,
            reason,
            chat,
            threads,
            Unsettled::Refuse,
            &|_, work| work(),
        )
    }

    /// Archive or restore an exact list of threads of one chat. One receipt per
    /// item: archived, already_archived, restored, not_archived or refused
    /// (with its detail). The batch commits as one transaction. The same
    /// request_id returns its retained receipts and writes nothing; reusing it
    /// for a different selection is an error. A new decision, up to its commit, is
    /// made by `decide`, given the first of them, with this store locked: it may
    /// hold what the decision depends on, or refuse, and then nothing is written.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn session_archive_apply_deciding(
        &self,
        scope: &ArchiveScope,
        action: ArchiveAction,
        request_id: &str,
        reason: Option<&str>,
        chat: i64,
        threads: &[i64],
        unsettled_work: Unsettled,
        decide: &dyn Fn(SessionKey, Decision<'_>) -> Result<Value>,
    ) -> Result<Value> {
        anyhow::ensure!(
            unsettled_work == Unsettled::Refuse
                || (action == ArchiveAction::Archive && threads.len() == 1),
            "What to do with unsettled work is decided for exactly one topic to archive"
        );
        let close = unsettled_work == Unsettled::Close;
        let (dismiss, receipt_action) = match unsettled_work {
            Unsettled::Refuse => (None, action.as_str().to_owned()),
            Unsettled::Close => (None, "archive_close_unsettled".to_owned()),
            Unsettled::Dismiss(id) => (
                Some(id.to_string()),
                format!("archive_dismiss_unknown_attempt:{id}"),
            ),
        };
        anyhow::ensure!(
            valid_request_id(request_id),
            "request_id must be 1-128 characters of letters, digits, '_', '-', '.' or ':'"
        );
        anyhow::ensure!(
            !threads.is_empty() && threads.len() <= MAX_ARCHIVE_BATCH,
            "Select 1-{MAX_ARCHIVE_BATCH} exact sessions"
        );
        let unique = threads.iter().collect::<HashSet<_>>();
        anyhow::ensure!(unique.len() == threads.len(), "A session is selected twice");
        let reason = reason.map(str::trim).filter(|r| !r.is_empty());
        if let Some(reason) = reason {
            anyhow::ensure!(
                reason.chars().count() <= 500 && !reason.chars().any(char::is_control),
                "The reason has at most 500 characters on one line"
            );
        }
        anyhow::ensure!(
            action == ArchiveAction::Restore || reason.is_some(),
            "Archive requires a reason"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let prior = {
            let mut query = tx.prepare(
                "SELECT action,chat_id,thread_id,session_id,outcome,detail,at FROM session_archive_receipts
                 WHERE human_id=?1 AND request_id=?2 ORDER BY id",
            )?;
            query
                .query_map(params![scope.human, request_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let document = |receipts: Vec<Value>, replayed: bool| {
            json!({"schema":"telecodex.session-archive/v1","request_id":request_id,"action":action.as_str(),
                "chat_id":chat,"replayed":replayed,"telegram":"not_called","receipts":receipts})
        };
        if !prior.is_empty() {
            let same = prior.len() == threads.len()
                && prior
                    .iter()
                    .all(|(a, c, t, ..)| a == &receipt_action && *c == chat && unique.contains(t));
            anyhow::ensure!(
                same,
                "request_id {request_id} was already used for a different selection; choose a new request_id"
            );
            let receipts = threads
                .iter()
                .filter_map(|thread| prior.iter().find(|p| p.2 == *thread))
                .map(|(_, c, t, s, o, d, at)| receipt(*c, *t, *s, o, d.as_deref(), at))
                .collect();
            return Ok(document(receipts, true));
        }
        let first = SessionKey {
            chat_id: chat,
            thread_id: threads[0],
        };
        let work: Decision<'_> = Box::new(move || {
            let at = now_string();
            let mut receipts = Vec::with_capacity(threads.len());
            for &thread in threads {
                let mut decided = None;
                let key = SessionKey {
                    chat_id: chat,
                    thread_id: thread,
                };
                let row: Option<(i64, i64, bool)> = tx
                    .query_row(
                        "SELECT s.id,s.creator_user_id,COALESCE(u.allowed,0) FROM sessions s
                     LEFT JOIN users u ON u.tg_user_id=s.creator_user_id
                     WHERE s.chat_id=?1 AND s.thread_id=?2",
                        params![chat, thread],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                let (session, outcome, detail) = if !scope.chats.contains(&chat) {
                    (None, "refused", Some("foreign_chat"))
                } else if thread < 0 {
                    (None, "refused", Some("invalid_thread"))
                } else if scope.protected.contains(&key) {
                    (row.map(|r| r.0), "refused", Some("entry_conversation"))
                } else if let Some((session, creator, allowed)) = row {
                    if creator != scope.human || !allowed {
                        (Some(session), "refused", Some("not_owned"))
                    } else {
                        let current: Option<bool> = tx
                            .query_row(
                                "SELECT archived FROM session_archive WHERE session_id=?1",
                                [session],
                                |r| r.get(0),
                            )
                            .optional()?;
                        let archived = current == Some(true);
                        let dismissal_turn: Option<i64> = if let Some(id) = &dismiss {
                            tx.query_row(
                            "SELECT t.id FROM interaction_instructions i
                             JOIN interaction_sources x ON x.id=i.input_id
                             JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=i.session_id
                             JOIN bot_state root ON root.key='execution_root:'||t.id AND root.value=json_quote(i.id)
                             JOIN turn_failure_reasons f ON f.turn_id=t.id
                             WHERE i.id=?1 AND i.session_id=?2 AND i.phase='uncertain'
                               AND x.human_id=?3 AND x.origin_chat=?4 AND x.origin_thread=?5
                               AND x.channel LIKE 'telegram:%' AND x.origin_message IS NOT NULL AND x.update_id IS NOT NULL
                               AND t.from_user_id=?3 AND t.status='failed' AND t.execution_harness='claude'
                               AND t.native_thread_id=json_extract(i.doc,'$.native_thread')
                               AND f.reason='console_draft_unconfirmed'
                               AND json_extract(i.doc,'$.native_turn') IS NULL
                               AND coalesce(json_extract(i.doc,'$.native_input_accepted'),0)=0
                               AND json_extract(i.doc,'$.rollout_cut.claim') IS NULL
                               AND NOT EXISTS(SELECT 1 FROM incoming_updates u
                                   JOIN native_input_receipts n ON n.update_id=u.update_id
                                   WHERE u.turn_id=t.id)
                               AND NOT EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=x.update_id)
                               AND NOT EXISTS(SELECT 1 FROM turns later
                                   WHERE later.session_id=t.session_id AND later.id>t.id)",
                            params![id, session, scope.human, chat, thread],
                            |r| r.get(0),
                        ).optional()?
                        } else {
                            None
                        };
                        let dismissal_held = unsettled_work != Unsettled::Refuse
                            && (super::stopping::fenced_on(&tx, key)?
                                || super::maintenance_writer_held_on(&tx, key)?);
                        let unsettled = dismissal_held || (action == ArchiveAction::Archive && !archived
                        && tx.query_row(
                            "SELECT busy!=0
                                OR EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id AND t.status IN ('queued','running'))
                                OR EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.session_id=s.id
                                    AND (i.phase IN ('queued','submitting','steering')
                                        OR NOT ?3 AND i.phase IN ('uncertain','retained_unsent'))
                                    AND (?2 IS NULL OR i.id!=?2)
                                    AND NOT (i.phase='retained_unsent' AND EXISTS (
                                        SELECT 1 FROM late_original_packets p
                                        JOIN json_each(p.originals) member ON member.value=i.id
                                        JOIN interaction_instructions carrier ON carrier.id=p.instruction
                                            AND carrier.session_id=i.session_id
                                        WHERE p.session_id=i.session_id
                                            AND p.instruction=json_extract(i.doc,'$.late_context.instruction')
                                            AND json_extract(carrier.doc,'$.native_thread') IS NOT NULL
                                            AND (carrier.phase='accepted'
                                                OR json_extract(carrier.doc,'$.native_input_accepted')=1)
                                    )))
                             FROM sessions s WHERE s.id=?1",
                            params![session, dismiss.as_deref().filter(|_| dismissal_turn.is_some()), close],
                            |row| row.get::<_, bool>(0),
                        )?);
                        match (action, archived) {
                            (ArchiveAction::Archive, _)
                                if dismiss.is_some() && (archived || dismissal_turn.is_none()) =>
                            {
                                (
                                    Some(session),
                                    "refused",
                                    Some("unknown_attempt_not_eligible"),
                                )
                            }
                            (ArchiveAction::Archive, true) => {
                                (Some(session), "already_archived", None)
                            }
                            // Closing the message would leave its asker waiting.
                            (ArchiveAction::Archive, false)
                                if close && requested_on(&tx, session)? =>
                            {
                                (Some(session), "refused", Some("open_request"))
                            }
                            (ArchiveAction::Archive, false) if unsettled => {
                                (Some(session), "refused", Some("unsettled_work"))
                            }
                            (ArchiveAction::Restore, false) => {
                                (Some(session), "not_archived", None)
                            }
                            (ArchiveAction::Archive, false) | (ArchiveAction::Restore, true) => {
                                if let (Some(id), Some(turn)) = (&dismiss, dismissal_turn) {
                                    let decision = json!({"decision":"dismissed_by_owner",
                                    "human_id":scope.human,"instruction":id,"local_turn":turn,
                                    "original_preservation":"unknown","replayed":false,
                                    "reason":reason,"at":at});
                                    anyhow::ensure!(tx.execute(
                                    "UPDATE interaction_instructions SET phase='cancelled',
                                       doc=json_set(doc,'$.phase','cancelled','$.owner_archive_dismissal',json(?2))
                                     WHERE id=?1 AND session_id=?3 AND phase='uncertain'",
                                    params![id, decision.to_string(), session],
                                )? == 1, "Selected attempt changed");
                                    decided = Some(format!("owner_dismissal:{decision}"));
                                }
                                if close {
                                    let closed =
                                        close_unsettled_on(&tx, session, scope.human, reason, &at)?;
                                    decided = Some(format!("closed_unsettled:{closed}"));
                                }
                                tx.execute(
                                "INSERT INTO session_archive(session_id,chat_id,thread_id,human_id,archived,reason,request_id,changed_at)
                                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                                 ON CONFLICT(session_id) DO UPDATE SET chat_id=excluded.chat_id,thread_id=excluded.thread_id,
                                 human_id=excluded.human_id,archived=excluded.archived,reason=excluded.reason,
                                 request_id=excluded.request_id,changed_at=excluded.changed_at",
                                params![
                                    session,
                                    chat,
                                    thread,
                                    scope.human,
                                    action == ArchiveAction::Archive,
                                    reason,
                                    request_id,
                                    at
                                ],
                            )?;
                                let done = if action == ArchiveAction::Archive {
                                    "archived"
                                } else {
                                    "restored"
                                };
                                (Some(session), done, None)
                            }
                        }
                    }
                } else {
                    (None, "refused", Some("unknown_session"))
                };
                let detail = decided.as_deref().or(detail);
                tx.execute(
                "INSERT INTO session_archive_receipts(request_id,human_id,action,chat_id,thread_id,session_id,outcome,detail,reason,at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    request_id,
                    scope.human,
                    receipt_action,
                    chat,
                    thread,
                    session,
                    outcome,
                    detail,
                    reason,
                    at
                ],
            )?;
                receipts.push(receipt(chat, thread, session, outcome, detail, &at));
            }
            tx.commit()?;
            Ok(document(receipts, false))
        });
        decide(first, work)
    }

    /// The owner's archived sessions (all chats, or one), for restore.
    pub(crate) fn session_archive_list(&self, human: i64, chat: Option<i64>) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT a.session_id,a.chat_id,a.thread_id,a.reason,a.request_id,a.changed_at,
                    COALESCE(json_extract(b.value,'$.name.value'),s.session_title),
                    json_extract(b.value,'$.lifecycle.value')
             FROM session_archive a JOIN sessions s ON s.id=a.session_id
             LEFT JOIN bot_state b ON b.key='topic_catalog:'||s.chat_id||':'||s.thread_id
             WHERE a.archived=1 AND a.human_id=?1 AND s.creator_user_id=?1 AND (?2 IS NULL OR a.chat_id=?2)
             ORDER BY a.chat_id,a.thread_id LIMIT 1001",
        )?;
        let items = query
            .query_map(params![human, chat], |r| {
                Ok(json!({"session_id":r.get::<_, i64>(0)?,"chat_id":r.get::<_, i64>(1)?,
                    "thread_id":r.get::<_, i64>(2)?,"stable_selector":format!("t{}", r.get::<_, i64>(2)?),
                    "reason":r.get::<_, Option<String>>(3)?,"request_id":r.get::<_, String>(4)?,
                    "archived_at":r.get::<_, String>(5)?,"title":r.get::<_, Option<String>>(6)?,
                    "telegram_lifecycle":r.get::<_, Option<String>>(7)?}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let truncated = items.len() > 1000;
        Ok(
            json!({"schema":"telecodex.session-archive-list/v1","truncated":truncated,
            "items":items.into_iter().take(1000).collect::<Vec<_>>()}),
        )
    }

    /// Whether the current session at this address is archived.
    pub(crate) fn session_archived(&self, key: SessionKey) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.chat_id=?1 AND s.thread_id=?2 AND {ARCHIVED})"
            ),
            params![key.chat_id, key.thread_id],
            |r| r.get(0),
        )?)
    }

    /// Thread ids of the archived sessions of one chat.
    pub(crate) fn archived_threads(&self, chat: i64) -> Result<HashSet<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        archived_threads_on(&conn, chat)
    }

    /// Whether the topic catalog holds Telegram's evidence that this topic
    /// was deleted (an explicit missing-topic answer or a deletion receipt).
    pub(crate) fn topic_deleted_in_telegram(&self, key: SessionKey) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT json_extract(value,'$.lifecycle.value')='deleted' FROM bot_state WHERE key=?1",
                [format!("topic_catalog:{}:{}", key.chat_id, key.thread_id)],
                |r| r.get::<_, Option<bool>>(0),
            )
            .optional()?
            .flatten()
            .unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TurnRequest;

    const FORUM: i64 = -1001;

    fn scope() -> ArchiveScope {
        ArchiveScope {
            human: 100,
            chats: vec![100, FORUM],
            protected: vec![SessionKey::new(FORUM, Some(1))],
        }
    }

    fn outcomes(doc: &Value) -> Vec<(i64, String, Option<String>)> {
        doc["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["thread_id"].as_i64().unwrap(),
                    r["outcome"].as_str().unwrap().to_owned(),
                    r["detail"].as_str().map(str::to_owned),
                )
            })
            .collect()
    }

    fn inventory_threads(store: &Store) -> Vec<i64> {
        let mut threads: Vec<i64> = store.topic_inventory(100, 7).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["key"]["thread_id"].as_i64().unwrap())
            .collect();
        threads.sort();
        threads
    }

    fn receipts_count(store: &Store) -> i64 {
        store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM session_archive_receipts", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    #[test]
    fn archive_owner_dismissal_is_exact_terminal_audited_and_atomic() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let session = store.ensure_session(SessionKey::new(FORUM, Some(7)), 100, &defaults)?;
        let instruction = uuid::Uuid::new_v4();
        let native = uuid::Uuid::new_v4();
        let attempt = {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,execution_harness,native_thread_id)
                 VALUES(?1,100,'retained','failed','test','claude',?2)",
                params![session.id, native.to_string()],
            )?;
            let attempt = conn.last_insert_rowid();
            conn.execute("INSERT INTO turn_failure_reasons(turn_id,reason) VALUES(?1,'console_draft_unconfirmed')", [attempt])?;
            conn.execute("INSERT INTO interaction_sources(id,human_id,update_id,channel,event_id,origin_chat,origin_thread,origin_message,doc,created_at)
                 VALUES('original',100,198,'telegram:fixture','event',?1,7,13,'{}','test')", [FORUM])?;
            conn.execute("INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES(?1,'original',?2,1,'uncertain',?3,'fixture')",
                params![instruction.to_string(), session.id,
                    json!({"phase":"uncertain","local_turn":attempt,"native_thread":native}).to_string()])?;
            attempt
        };
        let apply = |actor: &ArchiveScope, request_id: &str, selection| {
            store.session_archive_apply_deciding(
                actor,
                ArchiveAction::Archive,
                request_id,
                Some("owner-approved archival"),
                FORUM,
                &[7],
                Unsettled::Dismiss(selection),
                &|_, work| work(),
            )
        };
        let mut foreign = scope();
        foreign.human = 101;
        assert_eq!(
            apply(&foreign, "foreign", instruction)?["receipts"][0]["detail"],
            "not_owned"
        );
        assert_eq!(
            apply(&scope(), "wrong", uuid::Uuid::new_v4())?["receipts"][0]["detail"],
            "unknown_attempt_not_eligible"
        );
        assert_eq!(
            apply(&scope(), "no-root", instruction)?["receipts"][0]["detail"],
            "unknown_attempt_not_eligible"
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
                params![format!("execution_root:{attempt}"), instruction.to_string()],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(198,'{}','settled','fixture','test')",
                [],
            )?;
            conn.execute(
                "INSERT INTO native_input_receipts(update_id,native_thread,native_turn,observed_at)
                 VALUES(198,?1,'accepted','test')",
                [native.to_string()],
            )?;
        }
        assert_eq!(
            apply(&scope(), "has-receipt", instruction)?["receipts"][0]["detail"],
            "unknown_attempt_not_eligible"
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM native_input_receipts WHERE update_id=198", [])?;
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE sessions SET busy=1 WHERE id=?1", [session.id])?;
        assert_eq!(
            apply(&scope(), "busy", instruction)?["receipts"][0]["detail"],
            "unsettled_work"
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE sessions SET busy=0 WHERE id=?1", [session.id])?;
        let first = apply(&scope(), "approved", instruction)?;
        assert_eq!(first["receipts"][0]["outcome"], "archived");
        let decision = &first["receipts"][0]["dismissal"];
        assert_eq!(decision["local_turn"], attempt);
        assert_eq!(decision["human_id"], 100);
        assert_eq!(decision["original_preservation"], "unknown");
        assert_eq!(decision["replayed"], false);
        let again = apply(&scope(), "approved", instruction)?;
        assert_eq!(again["replayed"], true);
        assert_eq!(again["receipts"][0]["dismissal"], *decision);
        assert!(apply(&scope(), "approved", uuid::Uuid::new_v4()).is_err());
        store.session_archive_apply(
            &scope(),
            ArchiveAction::Restore,
            "restore",
            None,
            FORUM,
            &[7],
        )?;
        let conn = store.conn.lock().unwrap();
        let (phase, doc): (String, String) = conn.query_row(
            "SELECT phase,doc FROM interaction_instructions WHERE id=?1",
            [instruction.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(phase, "cancelled");
        assert_eq!(
            serde_json::from_str::<Value>(&doc)?["owner_archive_dismissal"],
            *decision
        );
        Ok(())
    }

    #[test]
    fn archive_closes_what_never_ended_and_sends_nothing() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let session = store.ensure_session(SessionKey::new(FORUM, Some(7)), 100, &defaults)?;
        let side = Connection::open(file.path())?;
        let put = |id: &str, phase: &str| -> Result<()> {
            side.execute("INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                 VALUES(?1,100,'telegram:fixture',?1,?2,7,'{}','test')", params![id, FORUM])?;
            side.execute("INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES(?1,?1,?2,(SELECT count(*) FROM interaction_instructions),?3,?4,'fixture')",
                params![id, session.id, phase, json!({"phase":phase}).to_string()])?;
            Ok(())
        };
        for (id, phase) in [
            ("a", "uncertain"),
            ("b", "uncertain"),
            ("c", "retained_unsent"),
            ("done", "accepted"),
        ] {
            put(id, phase)?;
        }
        let kept = || -> Result<Vec<(String, String, String)>> {
            let mut q = side
                .prepare("SELECT id,phase,doc FROM interaction_instructions WHERE id!='under-way' ORDER BY id")?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let before = kept()?;
        let archive = |request: &str, threads: &[i64], what| {
            store.session_archive_apply_deciding(
                &scope(),
                ArchiveAction::Archive,
                request,
                Some("not used any more"),
                FORUM,
                threads,
                what,
                &|_, work| work(),
            )
        };
        let refused = |request: &str, what| -> Result<()> {
            let doc = archive(request, &[7], what)?;
            assert_eq!(doc["receipts"][0]["detail"], "unsettled_work", "{request}");
            assert!(!store.session_archived(SessionKey::new(FORUM, Some(7)))?);
            assert_eq!(kept()?, before, "{request}");
            Ok(())
        };
        refused("no-word", Unsettled::Refuse)?;

        // Whatever is under way refuses as before.
        side.execute("UPDATE sessions SET busy=1", [])?;
        refused("busy", Unsettled::Close)?;
        side.execute("UPDATE sessions SET busy=0", [])?;
        for status in ["queued", "running"] {
            side.execute("INSERT INTO turns(session_id,from_user_id,prompt,status,started_at) VALUES(?1,100,'x',?2,'test')", params![session.id, status])?;
            refused(status, Unsettled::Close)?;
            side.execute("DELETE FROM turns", [])?;
        }
        put("under-way", "queued")?;
        for phase in ["queued", "submitting", "steering"] {
            side.execute(
                "UPDATE interaction_instructions SET phase=?1 WHERE id='under-way'",
                [phase],
            )?;
            refused(&format!("message-{phase}"), Unsettled::Close)?;
        }
        side.execute(
            "DELETE FROM interaction_instructions WHERE id='under-way'",
            [],
        )?;
        // For one named topic, and only to archive it.
        assert!(archive("two", &[7, 8], Unsettled::Close).is_err());

        let done = archive("close", &[7], Unsettled::Close)?;
        assert_eq!(done["receipts"][0]["outcome"], "archived");
        let closed = json!({"decision":"closed_by_owner","sent":false,"delivery":"unknown",
            "phases_before":{"uncertain":["a","b"],"retained_unsent":["c"]}});
        assert_eq!(done["receipts"][0]["closed_unsettled"], closed);
        let after = kept()?;
        for (id, phase, doc) in &after {
            let doc: Value = serde_json::from_str(doc)?;
            if id == "done" {
                assert_eq!(phase, "accepted");
                continue;
            }
            let was = before.iter().find(|b| b.0 == *id).map(|b| b.1.as_str());
            assert_eq!(
                (phase.as_str(), &doc["phase"]),
                ("cancelled", &json!("cancelled"))
            );
            assert_eq!(doc["owner_archive_dismissal"]["phase_before"].as_str(), was);
        }
        let again = archive("close", &[7], Unsettled::Close)?;
        assert_eq!(
            (
                &again["replayed"],
                &again["receipts"][0]["closed_unsettled"]
            ),
            (&json!(true), &closed)
        );
        // The same request is not another decision.
        assert!(archive("close", &[7], Unsettled::Refuse).is_err());

        let back = store.session_archive_apply(
            &scope(),
            ArchiveAction::Restore,
            "back",
            None,
            FORUM,
            &[7],
        )?;
        assert_eq!(back["receipts"][0]["outcome"], "restored");
        assert_eq!(kept()?, after);
        let turns: i64 = side.query_row("SELECT count(*) FROM turns", [], |r| r.get(0))?;
        assert_eq!(turns, 0);
        Ok(())
    }

    #[test]
    fn archive_requires_native_acceptance_for_a_retained_originals_late_packet() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let topic = SessionKey::new(FORUM, Some(7));
        let session = store.ensure_session(topic, 100, &defaults)?;
        {
            let conn = store.conn.lock().unwrap();
            for (id, sequence, phase, doc) in [
                (
                    "original",
                    1,
                    "retained_unsent",
                    json!({"late_context":{"instruction":"carrier"}}),
                ),
                ("carrier", 2, "uncertain", json!({"native_thread":"native"})),
            ] {
                conn.execute(
                    "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                     VALUES(?1,100,'conversation',?1,?2,7,'{}','2026-12-18')",
                    params![id, FORUM],
                )?;
                conn.execute(
                    "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                     VALUES(?1,?1,?2,?3,?4,?5,'fixture')",
                    params![id, session.id, sequence, phase, doc.to_string()],
                )?;
            }
            conn.execute(
                "INSERT INTO late_original_packets(id,human_id,session_id,instruction,originals,mode,created_at)
                 VALUES('packet',100,?1,'carrier',json_array('original'),'automatic','2026-12-18')",
                [session.id],
            )?;
        }
        let archive = |id: &str| {
            store.session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                id,
                Some("fixture"),
                FORUM,
                &[7],
            )
        };
        assert_eq!(
            archive("uncertain")?["receipts"][0]["detail"],
            "unsettled_work"
        );
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET phase='accepted' WHERE id='carrier'",
            [],
        )?;
        assert_eq!(archive("accepted")?["receipts"][0]["outcome"], "archived");
        Ok(())
    }

    #[test]
    fn archive_keeps_history_binding_and_workspace_across_restart_and_restore() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let (kept, other, foreign, general) = (
            SessionKey::new(FORUM, Some(7)),
            SessionKey::new(FORUM, Some(8)),
            SessionKey::new(FORUM, Some(9)),
            SessionKey::new(FORUM, Some(1)),
        );
        let private = SessionKey::new(100, None);
        store.ensure_session(kept, 100, &defaults).unwrap();
        store.ensure_session(other, 100, &defaults).unwrap();
        store.ensure_session(foreign, 101, &defaults).unwrap();
        store.ensure_session(general, 100, &defaults).unwrap();
        store.ensure_session(private, 100, &defaults).unwrap();
        store.set_session_codex_thread(kept, "native-kept").unwrap();
        store.set_session_cwd(kept, workspace.path()).unwrap();
        let before = store.get_session(kept).unwrap().unwrap();
        let request = TurnRequest {
            session_key: kept,
            from_user_id: 100,
            prompt: "history to keep".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let turn = store.record_turn_started(before.id, &request).unwrap();
        let busy = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                "req-running",
                Some("fixture"),
                FORUM,
                &[7],
            )
            .unwrap();
        assert_eq!(busy["receipts"][0]["detail"], "unsettled_work");
        store
            .record_turn_finished(turn, "completed", Some("settled"))
            .unwrap();
        let readback = |store: &Store| {
            let session = store.get_session(kept).unwrap().unwrap();
            let prompt: String = store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT prompt FROM turns WHERE id=?1 AND session_id=?2",
                    params![turn, session.id],
                    |r| r.get(0),
                )
                .unwrap();
            (session.id, session.codex_thread_id, session.cwd, prompt)
        };
        let original = readback(&store);
        assert_eq!(original.1.as_deref(), Some("native-kept"));
        assert_eq!(inventory_threads(&store), vec![0, 1, 7, 8]);

        let batch = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                "req-1",
                Some("finished work"),
                FORUM,
                &[7, 8, 9, 404, 1],
            )
            .unwrap();
        assert!(store.record_turn_started(before.id, &request).is_err());
        assert_eq!(batch["replayed"], false);
        assert_eq!(batch["telegram"], "not_called");
        assert_eq!(
            outcomes(&batch),
            vec![
                (7, "archived".into(), None),
                (8, "archived".into(), None),
                (9, "refused".into(), Some("not_owned".into())),
                (404, "refused".into(), Some("unknown_session".into())),
                (1, "refused".into(), Some("entry_conversation".into())),
            ]
        );
        assert_eq!(batch["receipts"][0]["session_id"], original.0);
        // The same request returns the same receipts and writes nothing.
        let written = receipts_count(&store);
        let rerun = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                "req-1",
                Some("finished work"),
                FORUM,
                &[7, 8, 9, 404, 1],
            )
            .unwrap();
        assert_eq!(rerun["replayed"], true);
        assert_eq!(rerun["receipts"], batch["receipts"]);
        assert_eq!(receipts_count(&store), written);
        // The same request id cannot select something else.
        assert!(
            store
                .session_archive_apply(
                    &scope(),
                    ArchiveAction::Archive,
                    "req-1",
                    Some("x"),
                    FORUM,
                    &[7]
                )
                .is_err()
        );
        assert!(
            store
                .session_archive_apply(
                    &scope(),
                    ArchiveAction::Restore,
                    "req-1",
                    None,
                    FORUM,
                    &[7, 8, 9, 404, 1]
                )
                .is_err()
        );
        // Validation refuses before any write.
        assert!(
            store
                .session_archive_apply(&scope(), ArchiveAction::Archive, "req-2", None, FORUM, &[7])
                .is_err()
        );
        assert!(
            store
                .session_archive_apply(
                    &scope(),
                    ArchiveAction::Archive,
                    "bad id",
                    Some("r"),
                    FORUM,
                    &[7]
                )
                .is_err()
        );
        assert!(
            store
                .session_archive_apply(
                    &scope(),
                    ArchiveAction::Archive,
                    "req-2",
                    Some("r"),
                    FORUM,
                    &[7, 7]
                )
                .is_err()
        );
        assert!(
            store
                .session_archive_apply(
                    &scope(),
                    ArchiveAction::Archive,
                    "req-2",
                    Some("r"),
                    FORUM,
                    &[]
                )
                .is_err()
        );
        assert_eq!(receipts_count(&store), written);
        // Stale selection and a foreign chat.
        let stale = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                "req-2",
                Some("again"),
                FORUM,
                &[7],
            )
            .unwrap();
        assert_eq!(outcomes(&stale), vec![(7, "already_archived".into(), None)]);
        let elsewhere = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                "req-3",
                Some("r"),
                -2002,
                &[7],
            )
            .unwrap();
        assert_eq!(
            outcomes(&elsewhere),
            vec![(7, "refused".into(), Some("foreign_chat".into()))]
        );

        // Hidden from the default inventory, listed as archived, nothing lost.
        assert_eq!(inventory_threads(&store), vec![0, 1]);
        assert!(store.session_archived(kept).unwrap());
        assert!(!store.session_archived(foreign).unwrap());
        assert_eq!(
            store.archived_threads(FORUM).unwrap(),
            HashSet::from([7, 8])
        );
        let listed = store.session_archive_list(100, Some(FORUM)).unwrap();
        assert_eq!(listed["items"].as_array().unwrap().len(), 2);
        assert_eq!(listed["items"][0]["stable_selector"], "t7");
        assert_eq!(listed["items"][0]["reason"], "finished work");
        assert!(
            store.session_archive_list(101, None).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(readback(&store), original);

        // A restart keeps the archive, the receipts and the history.
        drop(store);
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        assert_eq!(readback(&store), original);
        assert!(store.session_archived(kept).unwrap());
        assert_eq!(
            store
                .session_archive_apply(
                    &scope(),
                    ArchiveAction::Archive,
                    "req-1",
                    Some("finished work"),
                    FORUM,
                    &[7, 8, 9, 404, 1]
                )
                .unwrap()["receipts"],
            batch["receipts"]
        );
        assert_eq!(inventory_threads(&store), vec![0, 1]);

        // Restore returns it exactly to visible; a second restore is stale.
        let restored = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Restore,
                "req-4",
                None,
                FORUM,
                &[7, 9],
            )
            .unwrap();
        assert_eq!(
            outcomes(&restored),
            vec![
                (7, "restored".into(), None),
                (9, "refused".into(), Some("not_owned".into()))
            ]
        );
        let again = store
            .session_archive_apply(&scope(), ArchiveAction::Restore, "req-5", None, FORUM, &[7])
            .unwrap();
        assert_eq!(outcomes(&again), vec![(7, "not_archived".into(), None)]);
        assert_eq!(inventory_threads(&store), vec![0, 1, 7]);
        assert_eq!(readback(&store), original);
        assert!(!store.session_archived(kept).unwrap());

        // A private chat (no topics, Telegram not involved) archives too.
        let private_batch = store
            .session_archive_apply(
                &scope(),
                ArchiveAction::Archive,
                "req-6",
                Some("old chat"),
                100,
                &[0],
            )
            .unwrap();
        assert_eq!(outcomes(&private_batch), vec![(0, "archived".into(), None)]);
        assert_eq!(inventory_threads(&store), vec![1, 7]);

        // Receipts are append-only.
        assert!(
            store
                .conn
                .lock()
                .unwrap()
                .execute("DELETE FROM session_archive_receipts", [])
                .is_err()
        );
    }

    #[test]
    fn telegram_deletion_evidence_offers_archive_but_neither_archives_nor_deletes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(FORUM, Some(7));
        store.ensure_session(key, 100, &defaults).unwrap();
        store.set_session_codex_thread(key, "native").unwrap();
        assert!(!store.topic_deleted_in_telegram(key).unwrap());
        store
            .observe_topic(
                key,
                None,
                None,
                Some("deleted"),
                json!({"kind":"lifecycle_receipt","operation":"telegram_missing"}),
            )
            .unwrap();
        drop(store);
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        assert!(store.topic_deleted_in_telegram(key).unwrap());
        assert!(!store.session_archived(key).unwrap());
        assert_eq!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native")
        );
        let inventory = store.topic_inventory(100, 7).unwrap();
        let item = &inventory["items"][0];
        assert_eq!(item["lifecycle"], "deleted");
        assert_eq!(item["offer_archive"], true);
        assert!(
            store.session_archive_list(100, None).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
