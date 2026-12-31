//! Integrator duties delivered to a Claude-served general conversation.
//!
//! A Codex-served general receives returns as native tool outputs. When the
//! general is served by Claude, each duty becomes one attributed next-turn
//! input of the same native session. This journal is its receipt: one row per
//! (kind, source, attempt), never replayed after it may have reached the
//! native session. See docs/general-conversation-harness.md.
use super::*;
use crate::{execution::Harness, store::ClaudeContinuation, store::valid_claude_scope};
use serde_json::{Value, json};

/// Bound for one attributed delivery, the same as a portable original.
pub(crate) const MAX_GENERAL_DELIVERY_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GeneralDeliveryRecord {
    pub id: String,
    /// The worker coordinate of this attempt (a UUID), never reused.
    pub input_id: String,
    pub human: i64,
    pub session: i64,
    pub kind: String,
    pub source: String,
    pub attempt: u8,
    pub harness: Harness,
    pub body: String,
    pub phase: String,
    pub local_turn: Option<i64>,
    pub native_session: Option<String>,
}

/// The stable receipt identity of one delivery attempt.
pub(crate) fn general_delivery_id(kind: &str, source: &str, attempt: u8) -> String {
    format!("{kind}:{source}@{attempt}")
}

fn read_on(conn: &Connection, id: &str) -> Result<Option<GeneralDeliveryRecord>> {
    conn
        .query_row(
            "SELECT id,human_id,session_id,kind,source,attempt,harness,body,phase,local_turn,native_session,input_id
             FROM general_deliveries WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, u8>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, String>(11)?,
                ))
            },
        )
        .optional()?
        .map(
            |(id, human, session, kind, source, attempt, harness, body, phase, local_turn, native, input_id)| {
                Ok::<_, anyhow::Error>(GeneralDeliveryRecord {
                    id,
                    input_id,
                    human,
                    session,
                    kind,
                    source,
                    attempt,
                    harness: serde_json::from_value(Value::String(harness))?,
                    body,
                    phase,
                    local_turn,
                    native_session: native,
                })
            },
        )
        .transpose()
}

/// The current entry generation; a /new or Stop retires earlier deliveries.
fn generation_on(conn: &Connection, session: i64) -> Result<String> {
    conn.query_row(
        "SELECT generation FROM conversation_entry_generations WHERE session_id=?1",
        [session],
        |r| r.get(0),
    )
    .context("Entry generation unavailable")
}

fn admitted_on(conn: &Connection, record: &GeneralDeliveryRecord, writer: &str) -> Result<bool> {
    let entry: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT s.chat_id,s.thread_id,d.generation FROM general_deliveries d
             JOIN sessions s ON s.id=d.session_id AND s.creator_user_id=d.human_id
             JOIN users u ON u.tg_user_id=d.human_id AND u.allowed=1
             WHERE d.id=?1 AND d.instance_id=?2 AND s.force_fresh_thread=0",
            params![record.id, writer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((chat, thread, generation)) = entry else {
        return Ok(false);
    };
    let key = SessionKey::new(chat, Some(thread));
    Ok(generation_on(conn, record.session)? == generation
        && !crate::store::stopping::fenced_on(conn, key)?
        && !crate::store::maintenance_writer_held_on(conn, key)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?)
}

/// A Claude turn carrying a delivery may use the integrating controller only
/// while its delivery is the exact one being sent by this writer.
pub(in crate::store) fn general_delivery_controller_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<Option<Harness>> {
    Ok(
        general_delivery_controller_record_on(conn, local, key, human, writer)?
            .map(|record| record.harness),
    )
}

/// The exact delivery a running Claude turn of the general carries, as
/// `general_delivery_controller_on` admits it.
pub(in crate::store) fn general_delivery_controller_record_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<Option<GeneralDeliveryRecord>> {
    let id: Option<String> = conn
        .query_row(
            "SELECT d.id FROM general_deliveries d
             JOIN turns t ON t.id=d.local_turn AND t.session_id=d.session_id AND t.from_user_id=d.human_id
             JOIN sessions s ON s.id=d.session_id
             JOIN conversation_entry_generations g ON g.session_id=t.session_id
             WHERE t.id=?1 AND d.human_id=?2 AND d.instance_id=?3 AND d.phase='sending'
               AND s.chat_id=?4 AND s.thread_id=?5 AND t.status='running' AND t.completed_at IS NULL
               AND t.execution_generation=g.generation AND d.generation=g.generation
               AND t.native_thread_id IS NOT NULL AND t.execution_harness=d.harness",
            params![local, human, writer, key.chat_id, key.thread_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = id else {
        return Ok(None);
    };
    let record = read_on(conn, &id)?.context("Delivery disappeared")?;
    anyhow::ensure!(
        admitted_on(conn, &record, writer)?,
        "Delivery admission changed"
    );
    Ok(Some(record))
}

/// Whether the general session has an uncertain delivery that it has not gone
/// on past: see [`oldest_uncertain_on`].
pub(in crate::store) fn uncertain_on(conn: &Connection, session: i64) -> Result<bool> {
    Ok(oldest_uncertain_on(conn, session)?.is_some())
}
/// A turn `t` that its native session continues from, or is held by: a human
/// original or a delivery of the general that Claude may have received.
const CONTINUED_FROM: &str = "t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
   AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||t.id
     AND value=json_quote(t.resident_attempt))
   AND (EXISTS(SELECT 1 FROM general_deliveries d WHERE d.local_turn=t.id)
     OR EXISTS(SELECT 1 FROM conversation_inputs p WHERE p.local_turn=t.id
       AND NOT (p.phase='claude_rejected' AND json_type(p.doc,'$.subscription_limit') IS 'object')
       AND NOT (t.status='failed' AND p.phase='claude_rejected'
                AND json_extract(p.doc,'$.native_submission_proven_unsent') IS 1)))";
/// The uncertain delivery that has waited longest for its settlement, and since
/// when (ms). Not one that its native session has gone on past, which a later
/// completed turn of that session and generation shows: a session has one
/// writer, and [`general_continuation_on`] lets no turn into it while the one
/// before is neither completed nor at a confirmed end. Such a delivery stays
/// `uncertain`, since what became of it is still not known.
pub(in crate::store) fn oldest_uncertain_on(
    conn: &Connection,
    session: i64,
) -> Result<Option<(String, i64)>> {
    let oldest: Option<(String, String)> = conn
        .query_row(
            &format!(
                "SELECT held.id,held.updated_at FROM general_deliveries held
                 WHERE held.session_id=?1 AND held.phase='uncertain'
                   AND NOT EXISTS(SELECT 1 FROM turns was JOIN turns t
                      ON t.session_id=was.session_id AND t.from_user_id=was.from_user_id
                     AND t.execution_generation=was.execution_generation
                     AND t.native_thread_id=was.native_thread_id AND t.id>was.id
                     WHERE was.id=held.local_turn AND t.status='completed' AND {CONTINUED_FROM})
                 ORDER BY held.updated_at,held.rowid LIMIT 1"
            ),
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    // An unreadable time is an old one: the delivery is told, not hidden.
    Ok(oldest.map(|(id, at)| {
        let since = chrono::DateTime::parse_from_rfc3339(&at).map_or(0, |at| at.timestamp_millis());
        (id, since)
    }))
}

/// The latest Claude continuation of the general: either a human original or
/// a delivery turn. Only a completed turn of the same body is resumed, or an
/// uncertain delivery the owner explicitly settled (its input is never sent
/// again; the general continues the same native session after it). A turn
/// whose worker proved that it wrote nothing is passed over.
pub(in crate::store) fn general_continuation_on(
    conn: &Connection,
    session: i64,
    local: i64,
    human: i64,
    body: &Value,
) -> Result<Option<ClaudeContinuation>> {
    let cutoff = crate::store::claude_renewal_cutoff_on(conn, local)?;
    type Prior = (String, Option<String>, Option<String>, Option<String>, bool);
    let prior: Option<Prior> = conn
        .query_row(
            &format!("SELECT t.status,t.native_thread_id,t.execution_native_scope,t.execution_body,
               EXISTS(SELECT 1 FROM general_deliveries s WHERE s.local_turn=t.id AND s.phase='settled')
                 OR EXISTS(SELECT 1 FROM bot_state guard WHERE guard.key='claude_loop_guard_stop:'||t.id
                   AND guard.value=json_quote(t.native_thread_id)) FROM turns t
             JOIN turns current ON current.id=?1 AND current.session_id=t.session_id
             WHERE t.session_id=?2 AND t.id<current.id AND t.id>?4 AND t.from_user_id=?3
               AND t.execution_generation=current.execution_generation AND {CONTINUED_FROM}
             ORDER BY t.id DESC LIMIT 1"),
            params![local, session, human, cutoff],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    // `settled`: the owner settled the delivery, or a console loop-guard stop
    // left the session at a confirmed interrupt boundary.
    let Some((status, Some(session_id), Some(scope), Some(identity), settled)) = prior else {
        return Ok(None);
    };
    Ok(((status == "completed" || settled)
        && valid_claude_scope(&scope)
        && serde_json::from_str::<Value>(&identity)? == *body)
        .then_some(ClaudeContinuation {
            session_id,
            scope,
            quota_boundary: false,
        }))
}

/// A delivery turn newer than `after` that the general's next human turn
/// must resume instead of an older human original.
pub(in crate::store) fn newer_delivery_turn_on(
    conn: &Connection,
    session: i64,
    after: i64,
    local: i64,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM general_deliveries d JOIN turns t ON t.id=d.local_turn
          WHERE d.session_id=?1 AND t.id>?2 AND t.id<?3 AND t.execution_harness='claude'
            AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||t.id
              AND value=json_quote(t.resident_attempt)))",
        params![session, after, local],
        |r| r.get(0),
    )?)
}

/// A running, exposed Claude turn of the general session that a steer may enter.
pub(in crate::store) fn general_turn_running_on(
    conn: &Connection,
    session: i64,
    human: i64,
    local: i64,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns t JOIN conversation_entry_generations g ON g.session_id=t.session_id
          WHERE t.id=?1 AND t.session_id=?2 AND t.from_user_id=?3 AND t.status='running'
            AND t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
            AND t.execution_generation=g.generation)",
        params![local, session, human],
        |r| r.get(0),
    )?)
}

/// One input that entered a general turn as a steer, echoed with that turn.
/// `reply` is set when the worker answered it separately.
pub(in crate::store) struct SteeredEcho {
    pub source: String,
    pub author: String,
    pub input: String,
    pub reply: Option<String>,
}

/// Settle the steers a general turn accepted, in the same transaction as the
/// turn itself: `completed` replies them, otherwise they stay unconfirmed
/// (never resent). Returns the echoes of a completed turn, in ingress (capture) order.
pub(in crate::store) fn settle_general_steers_on(
    conn: &Connection,
    session: i64,
    human: i64,
    local: i64,
    outcome: &Value,
    completed: bool,
) -> Result<Vec<SteeredEcho>> {
    let separate = |id: &str| -> Option<String> {
        outcome["steerResults"].as_array()?.iter().find(|result| {
            result["ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|value| value == id))
        })?["text"]
            .as_str()
            .map(|text| crate::interaction::visible_answer(text).to_owned())
    };
    let mut echoes = Vec::new();
    let inputs: Vec<(String, String, bool)> = {
        let mut statement = conn.prepare(
            "SELECT id,json_extract(doc,'$.text'),json_type(doc,'$.voice') IS NOT NULL
             FROM conversation_inputs WHERE session_id=?1 AND human_id=?2 AND local_turn=?3
               AND phase='accepted' AND json_extract(doc,'$.general_steer')=1 ORDER BY rowid",
        )?;
        statement
            .query_map(params![session, human, local], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, text, voice) in inputs {
        let reply = separate(&id).filter(|_| completed);
        conn.execute(
            "UPDATE conversation_inputs SET phase=?2,
               doc=CASE WHEN ?3 IS NULL THEN doc ELSE json_set(doc,'$.general_steer_reply',?3) END
             WHERE id=?1 AND phase='accepted'",
            params![
                id,
                if completed {
                    "claude_replied"
                } else {
                    "claude_unconfirmed"
                },
                reply
            ],
        )?;
        if completed {
            echoes.push(SteeredEcho {
                source: id,
                author: if voice {
                    "Your voice transcript"
                } else {
                    "You · app"
                }
                .into(),
                input: text,
                reply,
            });
        }
    }
    let deliveries: Vec<(String, String, String, String, u8)> = {
        let mut statement = conn.prepare(
            "SELECT id,input_id,kind,source,attempt FROM general_deliveries
             WHERE session_id=?1 AND human_id=?2 AND local_turn=?3 AND phase='accepted' ORDER BY rowid",
        )?;
        statement
            .query_map(params![session, human, local], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, input_id, kind, source, attempt) in deliveries {
        conn.execute(
            "UPDATE general_deliveries SET phase=?2,updated_at=?3 WHERE id=?1 AND phase='accepted'",
            params![
                id,
                if completed { "delivered" } else { "uncertain" },
                now_string()
            ],
        )?;
        if completed {
            echoes.push(SteeredEcho {
                reply: separate(&input_id),
                source: id,
                author: format!("Gateway · {kind}"),
                input: format!("Return {source} (attempt {attempt})"),
            });
        }
    }
    Ok(echoes)
}

/// Prefix of the binding anchor given to a fresh Claude-served general.
pub(crate) const GENERAL_ANCHOR_PREFIX: &str = "claude-general:";

/// The kind of a Tribu original carried to a Claude-served general.
pub(crate) const TRIBU_KIND: &str = "tribu";

/// The kind of a native goal command a session of the being sends to a
/// Claude-served general (session_goal).
pub(crate) const GOAL_KIND: &str = "goal";

/// The kind of a session_request result returned to a Claude-served general:
/// the carrier instruction's id is its source.
pub(crate) const SESSION_RETURN_KIND: &str = "session_return";

/// What the running Claude turn of the general carries.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GeneralRunningSource {
    /// A portable original of its Claude route (the conversation input id).
    Input(String),
    /// A delivery of its journal.
    Delivery { kind: String, body: String },
}

#[allow(clippy::too_many_arguments)]
fn capture_on(
    tx: &Connection,
    instance: &str,
    human: i64,
    entry: SessionKey,
    kind: &str,
    source: &str,
    attempt: u8,
    harness: Harness,
    body: &str,
) -> Result<(GeneralDeliveryRecord, bool)> {
    let id = general_delivery_id(kind, source, attempt);
    let (session, _) = crate::store::presentation::entry_on(tx, human, entry)?;
    let generation = generation_on(tx, session)?;
    let now = now_string();
    let fresh = tx.execute(
            "INSERT OR IGNORE INTO general_deliveries(id,input_id,human_id,session_id,generation,kind,source,attempt,
               harness,body,phase,instance_id,created_at,updated_at)
             VALUES(?1,?12,?2,?3,?4,?5,?6,?7,?8,?9,'retained',?10,?11,?11)",
            params![id, human, session, generation, kind, source, attempt, harness.name(), body,
                instance, now, Uuid::new_v4().to_string()],
        )? == 1;
    let record = read_on(tx, &id)?.context("Delivery receipt missing")?;
    anyhow::ensure!(
        record.human == human && record.session == session && record.body == body,
        "A delivery identity was reused with different content"
    );
    Ok((record, fresh))
}

impl Store {
    /// Give the entry session a stable binding identity if it has none. Never
    /// replaces an existing (Codex) thread; returns the identity in force.
    pub(crate) fn general_binding_anchor(&self, entry: SessionKey) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE sessions SET codex_thread_id=?3,force_fresh_thread=0,updated_at=?4
             WHERE chat_id=?1 AND thread_id=?2 AND codex_thread_id IS NULL",
            params![
                entry.chat_id,
                entry.thread_id,
                format!("{GENERAL_ANCHOR_PREFIX}{}", Uuid::new_v4()),
                now_string()
            ],
        )?;
        conn.query_row(
            "SELECT codex_thread_id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![entry.chat_id, entry.thread_id],
            |r| r.get(0),
        )
        .context("General conversation session missing")
    }

    pub(super) fn init_general_deliveries(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS general_deliveries(
               id TEXT PRIMARY KEY,input_id TEXT NOT NULL UNIQUE,human_id INTEGER NOT NULL,session_id INTEGER NOT NULL,
               generation TEXT NOT NULL,kind TEXT NOT NULL,source TEXT NOT NULL,
               attempt INTEGER NOT NULL,harness TEXT NOT NULL,body TEXT NOT NULL,
               phase TEXT NOT NULL,local_turn INTEGER,native_session TEXT,
               instance_id TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
               UNIQUE(kind,source,attempt));
             CREATE INDEX IF NOT EXISTS general_deliveries_turn ON general_deliveries(local_turn);",
        )?;
        // Automatic requeues of a known-unsent delivery, and the owner's
        // settlement evidence of an uncertain one.
        super::add_column_if_missing(
            &conn,
            "general_deliveries",
            "requeues",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        super::add_column_if_missing(&conn, "general_deliveries", "settlement", "TEXT")?;
        // A previous writer's queue never ran: it is known unsent. A delivery it
        // may have sent is uncertain and is never replayed.
        let now = now_string();
        conn.execute(
            "UPDATE turns SET status='failed',completed_at=?2 WHERE status='running' AND id IN (
               SELECT local_turn FROM general_deliveries WHERE instance_id<>?1 AND phase IN ('queued','sending'))",
            params![self.instance_id, now],
        )?;
        conn.execute(
            "UPDATE sessions SET busy=0 WHERE id IN (SELECT session_id FROM general_deliveries
              WHERE instance_id<>?1 AND local_turn IS NOT NULL AND phase IN ('queued','sending'))
            AND NOT EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id AND status='running')",
            [&self.instance_id],
        )?;
        conn.execute(
            "UPDATE general_deliveries SET phase='uncertain',updated_at=?2
             WHERE instance_id<>?1 AND phase IN ('sending','steering','accepted')",
            params![self.instance_id, now],
        )?;
        // A previous writer's general steer may have reached the native
        // session; it stays unconfirmed and is never resent.
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_unconfirmed'
             WHERE instance_id<>?1 AND json_extract(doc,'$.general_steer')=1
               AND phase IN ('steering','accepted','uncertain')",
            [&self.instance_id],
        )?;
        conn.execute(
            "UPDATE general_deliveries SET phase='retained_unsent',updated_at=?2
             WHERE instance_id<>?1 AND phase IN ('retained','queued')",
            params![self.instance_id, now],
        )?;
        Ok(())
    }

    /// Retain one delivery before anything is queued. Repeating the same
    /// (kind, source, attempt) returns the retained receipt and `false`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn general_delivery_capture(
        &self,
        human: i64,
        entry: SessionKey,
        kind: &str,
        source: &str,
        attempt: u8,
        harness: Harness,
        body: &str,
    ) -> Result<(GeneralDeliveryRecord, bool)> {
        anyhow::ensure!(
            harness == Harness::Claude,
            "Only a Claude-served general takes attributed deliveries"
        );
        anyhow::ensure!(
            !kind.is_empty()
                && kind.len() <= 64
                && kind.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
                && !source.is_empty()
                && source.len() <= 256
                && !source.chars().any(char::is_control)
                && attempt >= 1
                && !body.trim().is_empty()
                && body.len() <= MAX_GENERAL_DELIVERY_BYTES,
            "Invalid general delivery"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (record, fresh) = capture_on(
            &tx,
            &self.instance_id,
            human,
            entry,
            kind,
            source,
            attempt,
            harness,
            body,
        )?;
        tx.commit()?;
        Ok((record, fresh))
    }

    /// The source of the general's running Claude turn, if one runs now.
    pub(crate) fn general_running_source(
        &self,
        entry: SessionKey,
        human: i64,
    ) -> Result<Option<GeneralRunningSource>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT (SELECT c.id FROM conversation_inputs c WHERE c.local_turn=t.id AND c.session_id=s.id),
                        (SELECT d.kind FROM general_deliveries d WHERE d.local_turn=t.id AND d.session_id=s.id),
                        (SELECT d.body FROM general_deliveries d WHERE d.local_turn=t.id AND d.session_id=s.id)
                 FROM turns t JOIN sessions s ON s.id=t.session_id
                 WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND t.from_user_id=?3
                   AND t.execution_harness='claude' AND t.status='running'
                 ORDER BY t.id DESC LIMIT 1",
                params![entry.chat_id, entry.thread_id, human],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(match row {
            Some((Some(input), _, _)) => Some(GeneralRunningSource::Input(input)),
            Some((None, Some(kind), Some(body))) => {
                Some(GeneralRunningSource::Delivery { kind, body })
            }
            _ => None,
        })
    }

    pub(crate) fn general_delivery(&self, id: &str) -> Result<Option<GeneralDeliveryRecord>> {
        read_on(&self.conn.lock().expect("store mutex poisoned"), id)
    }

    /// Move a retained delivery to the worker queue. A previous writer's or
    /// an already queued/sent delivery is never queued again.
    pub(crate) fn general_delivery_queue(&self, id: &str) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = read_on(&tx, id)?.context("Delivery missing")?;
        if !matches!(record.phase.as_str(), "retained" | "retained_unsent") {
            return Ok(false);
        }
        // Known unsent: this writer adopts it; an earlier unexposed turn is
        // already settled and is not reused.
        tx.execute(
            "UPDATE general_deliveries SET phase='queued',instance_id=?2,local_turn=NULL,updated_at=?3,
               requeues=requeues+(phase='retained_unsent')
             WHERE id=?1 AND phase IN ('retained','retained_unsent')",
            params![id, self.instance_id, now_string()],
        )?;
        if !admitted_on(&tx, &record, &self.instance_id)? {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// Start the local turn that carries a queued delivery.
    pub(crate) fn general_delivery_begin(&self, id: &str, request: &TurnRequest) -> Result<i64> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = read_on(&tx, id)?.context("Delivery missing")?;
        let session: Option<(i64, i64)> = tx
            .query_row(
                "SELECT chat_id,thread_id FROM sessions WHERE id=?1",
                [record.session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        anyhow::ensure!(
            record.phase == "queued"
                && record.local_turn.is_none()
                && session.is_some_and(|(chat, thread)| {
                    request.session_key == SessionKey::new(chat, Some(thread))
                })
                && request.from_user_id == record.human
                && request.prompt == record.body
                && admitted_on(&tx, &record, &self.instance_id)?,
            "General delivery cannot begin"
        );
        let local = record_turn_started_on(&tx, record.session, request, None)?;
        tx.execute(
            "UPDATE turns SET execution_harness=?1 WHERE id=?2",
            params![record.harness.name(), local],
        )?;
        tx.execute(
            "UPDATE general_deliveries SET local_turn=?2,updated_at=?3 WHERE id=?1 AND phase='queued'",
            params![id, local, now_string()],
        )?;
        tx.execute("UPDATE sessions SET busy=1 WHERE id=?1", [record.session])?;
        tx.commit()?;
        Ok(local)
    }

    /// The body Matrix last authenticated for this exact being and
    /// embodiment, as a native exposure retained it on its turn. A foreground
    /// turn uses it only when Matrix does not answer its body status.
    pub(crate) fn last_authenticated_body(
        &self,
        being_ref: &str,
        embodiment_id: &str,
    ) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let raw: Option<String> = conn
            .query_row(
                "SELECT execution_body FROM turns
                  WHERE execution_body IS NOT NULL AND json_valid(execution_body)
                    AND json_extract(execution_body,'$.beingRef')=?1
                    AND json_extract(execution_body,'$.embodimentId')=?2
                  ORDER BY id DESC LIMIT 1",
                params![being_ref, embodiment_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
    }

    /// The general's Claude continuation for a delivery turn.
    pub(crate) fn general_delivery_resume(
        &self,
        id: &str,
        local: i64,
        body: &Value,
    ) -> Result<Option<ClaudeContinuation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let record = read_on(&conn, id)?.context("Delivery missing")?;
        anyhow::ensure!(record.local_turn == Some(local), "Delivery attempt changed");
        general_continuation_on(&conn, record.session, local, record.human, body)
    }

    /// The worker committed this delivery to one native session. From here a
    /// failure is uncertain and never replayed.
    pub(crate) fn general_delivery_expose(
        &self,
        id: &str,
        local: i64,
        body: &Value,
        prepared: &Value,
    ) -> Result<bool> {
        let session = prepared["native_session_id"]
            .as_str()
            .filter(|id| Uuid::parse_str(id).is_ok_and(|x| x.to_string() == *id))
            .context("Native session required")?;
        let scope = prepared["native_session_scope"]
            .as_str()
            .filter(|x| valid_claude_scope(x))
            .context("Native session scope required")?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = read_on(&tx, id)?.context("Delivery missing")?;
        if record.phase != "queued"
            || record.local_turn != Some(local)
            || !admitted_on(&tx, &record, &self.instance_id)?
        {
            return Ok(false);
        }
        let changed = tx.execute("UPDATE turns SET native_thread_id=?1,execution_native_scope=?2,execution_body=?3
            WHERE id=?4 AND status='running' AND native_thread_id IS NULL
             AND execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)",
            params![session, scope, body.to_string(), local])?;
        if changed != 1 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE general_deliveries SET phase='sending',native_session=?2,updated_at=?3 WHERE id=?1",
            params![id, session, now_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Settle the delivery turn. Returns the delivery phase:
    /// `delivered`, `uncertain` (may have reached the session) or
    /// `retained_unsent` (never reached it, also when its worker proved after
    /// the commit that it wrote nothing).
    pub(crate) fn general_delivery_finish(
        &self,
        id: &str,
        local: i64,
        outcome: &Value,
    ) -> Result<String> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = read_on(&tx, id)?.context("Delivery missing")?;
        anyhow::ensure!(
            record.local_turn == Some(local),
            "Delivery result belongs to another attempt"
        );
        let reply = outcome["text"]
            .as_str()
            .filter(|_| outcome["phase"] == "completed");
        let unsent = record.phase == "sending"
            && super::retain_unsubmitted_general_turn_on(&tx, local, outcome)?;
        let (status, phase) = match (record.phase.as_str(), reply) {
            ("sending", Some(_)) => ("completed", "delivered"),
            ("sending", None) if unsent => ("failed", "retained_unsent"),
            ("sending", None) => ("failed", "uncertain"),
            ("queued", None) => ("failed", "retained_unsent"),
            _ => anyhow::bail!("Delivery is already settled or unexposed"),
        };
        if record.phase == "sending" {
            super::retain_claude_session_usage_on(&tx, local, outcome)?;
        }
        let visible = reply.map(crate::interaction::visible_answer);
        anyhow::ensure!(tx.execute("UPDATE turns SET status=?1,assistant_text=?2,completed_at=?3
            WHERE id=?4 AND status='running' AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?5)",
            params![status, visible, now_string(), local, self.instance_id])? == 1, "Delivery result owner changed");
        if reply.is_none() {
            super::turn_failure_guard::retain_failure_reason_on(&tx, local, outcome)?;
            if record.phase == "sending" {
                super::retain_claude_loop_guard_stop_on(&tx, local, outcome)?;
            }
        }
        tx.execute(
            "UPDATE general_deliveries SET phase=?2,updated_at=?3 WHERE id=?1",
            params![id, phase, now_string()],
        )?;
        tx.execute("UPDATE sessions SET busy=0 WHERE id=?1", [record.session])?;
        let steered = settle_general_steers_on(
            &tx,
            record.session,
            record.human,
            local,
            outcome,
            phase == "delivered",
        )?;
        if phase == "delivered" {
            let (chat, thread): (i64, i64) = tx.query_row(
                "SELECT chat_id,thread_id FROM sessions WHERE id=?1",
                [record.session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            // The echo names the duty, never presents its packet as speech.
            // A Tribu original is echoed as the attributed public request.
            let (author, text) = if record.kind == TRIBU_KIND {
                let text: String = tx.query_row(
                    "SELECT json_extract(doc,'$.text') FROM conversation_inputs WHERE id=?1",
                    [&record.source],
                    |r| r.get(0),
                )?;
                ("Tribu · public request".to_owned(), text)
            } else if record.kind == super::QUOTA_KIND {
                // The human's own original, continued after Codex's usage limit.
                let text: String = tx.query_row(
                    "SELECT prompt FROM general_quota_refusals WHERE CAST(local_turn AS TEXT)=?1",
                    [&record.source],
                    |r| r.get(0),
                )?;
                (
                    "You · continued after the Codex usage limit".to_owned(),
                    text,
                )
            } else {
                (
                    format!("Gateway · {}", record.kind),
                    format!("Return {} (attempt {})", record.source, record.attempt),
                )
            };
            super::topic_publications::portable_general_exchange_on(
                &tx,
                record.human,
                SessionKey::new(chat, Some(thread)),
                record.session,
                local,
                &record.id,
                &author,
                &text,
                &steered,
            )?;
        }
        tx.commit()?;
        Ok(phase.into())
    }

    /// A queued delivery whose worker could not take it stays known unsent.
    pub(crate) fn general_delivery_unsent(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE general_deliveries SET phase='retained_unsent',updated_at=?3
             WHERE id=?1 AND instance_id=?2 AND phase IN ('retained','queued') AND local_turn IS NULL",
            params![id, self.instance_id, now_string()],
        )?;
        Ok(())
    }

    /// A Tribu original of a Claude-served general becomes one attributed
    /// delivery, keyed by its conversation input. The input is handed to the
    /// delivery journal in the same commit, so no original route (and no
    /// Codex thread) can take it as well.
    pub(crate) fn general_tribu_capture(
        &self,
        human: i64,
        entry: SessionKey,
        input: &str,
        body: &str,
    ) -> Result<(GeneralDeliveryRecord, bool)> {
        anyhow::ensure!(
            !body.trim().is_empty() && body.len() <= MAX_GENERAL_DELIVERY_BYTES,
            "Invalid general delivery"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, _) = crate::store::presentation::entry_on(&tx, human, entry)?;
        let phase: String = tx
            .query_row(
                "SELECT phase FROM conversation_inputs WHERE id=?1 AND human_id=?2 AND session_id=?3
                   AND json_type(doc,'$.tribu_source')='object' AND retired=0",
                params![input, human, session],
                |r| r.get(0),
            )
            .context("Tribu original unavailable")?;
        anyhow::ensure!(
            matches!(phase.as_str(), "retained" | "general_delivery"),
            "Tribu original already took another route"
        );
        let delivered = capture_on(
            &tx,
            &self.instance_id,
            human,
            entry,
            TRIBU_KIND,
            input,
            1,
            Harness::Claude,
            body,
        )?;
        tx.execute(
            "UPDATE conversation_inputs SET phase='general_delivery' WHERE id=?1 AND phase='retained'",
            [input],
        )?;
        tx.commit()?;
        Ok(delivered)
    }

    /// Known-unsent Tribu deliveries a recovery may queue again: bounded, and
    /// never while an uncertain delivery of the general awaits settlement
    /// (its native session cannot be continued until then).
    pub(crate) fn general_tribu_recoverable(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Vec<String>> {
        self.general_recoverable(human, entry, TRIBU_KIND, 3)
    }

    /// Goal deliveries a previous writer queued and never sent: each is
    /// requeued once; a second loss leaves it retained_unsent for the owner.
    pub(crate) fn general_goal_recoverable(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Vec<String>> {
        self.general_recoverable(human, entry, GOAL_KIND, 1)
    }

    /// The general's latest goal delivery.
    pub(crate) fn general_goal_latest(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Option<GeneralDeliveryRecord>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = crate::store::presentation::entry_on(&conn, human, entry)?;
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM general_deliveries WHERE human_id=?1 AND session_id=?2 AND kind=?3
                 ORDER BY rowid DESC LIMIT 1",
                params![human, session, GOAL_KIND],
                |r| r.get(0),
            )
            .optional()?;
        id.map_or(Ok(None), |id| read_on(&conn, &id))
    }

    /// Goal set deliveries of the general retained since an RFC 3339 instant.
    pub(crate) fn general_goal_sets_since(
        &self,
        human: i64,
        entry: SessionKey,
        since: &str,
    ) -> Result<i64> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = crate::store::presentation::entry_on(&conn, human, entry)?;
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM general_deliveries WHERE human_id=?1 AND session_id=?2 AND kind=?3
               AND created_at>=?4 AND lower(trim(body))<>'/goal' AND lower(trim(body))<>'/goal clear'",
            params![human, session, GOAL_KIND, since],
            |r| r.get(0),
        )?)
    }

    fn general_recoverable(
        &self,
        human: i64,
        entry: SessionKey,
        kind: &str,
        requeues: i64,
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = crate::store::presentation::entry_on(&conn, human, entry)?;
        let mut statement = conn.prepare(
            "SELECT id FROM general_deliveries d WHERE human_id=?1 AND session_id=?2 AND kind=?3
               AND phase='retained_unsent' AND requeues<?4
               AND NOT EXISTS(SELECT 1 FROM general_deliveries u WHERE u.session_id=d.session_id AND u.phase='uncertain')
             ORDER BY rowid LIMIT 4",
        )?;
        let ids = statement
            .query_map(params![human, session, kind, requeues], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// Owner settlement of an uncertain delivery, with the evidence the owner
    /// observed. Its input is never sent again; later deliveries and
    /// originals may continue the same native session after it.
    pub(crate) fn general_delivery_settle(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        evidence: &str,
    ) -> Result<Value> {
        let evidence = evidence.trim();
        anyhow::ensure!(
            !evidence.is_empty()
                && evidence.len() <= 2000
                && !evidence.chars().any(char::is_control),
            "Settlement needs bounded evidence text"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, _) = crate::store::presentation::entry_on(&tx, human, entry)?;
        let record = read_on(&tx, id)?.context("General delivery not found")?;
        anyhow::ensure!(
            record.human == human && record.session == session,
            "General delivery belongs to another conversation"
        );
        anyhow::ensure!(
            record.phase == "uncertain",
            "Only an uncertain general delivery can be settled"
        );
        let native: Option<String> = tx
            .query_row(
                "SELECT native_thread_id FROM turns WHERE id=?1",
                [record
                    .local_turn
                    .context("Uncertain delivery has no local turn")?],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let native = native.context("Uncertain delivery has no native session")?;
        let settlement = json!({"evidence": evidence, "settled_at": now_string(),
            "native_session": native, "replayed": false});
        tx.execute(
            "UPDATE general_deliveries SET phase='settled',settlement=?2,updated_at=?3 WHERE id=?1 AND phase='uncertain'",
            params![id, settlement.to_string(), now_string()],
        )?;
        tx.commit()?;
        Ok(json!({"id": id, "phase": "settled", "settlement": settlement}))
    }

    /// Enter a retained, non-heartbeat delivery into the general's running
    /// turn `local` as a steer.
    pub(crate) fn general_delivery_steer_begin(&self, id: &str, local: i64) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = read_on(&tx, id)?.context("Delivery missing")?;
        if !matches!(record.phase.as_str(), "retained" | "retained_unsent")
            || !general_turn_running_on(&tx, record.session, record.human, local)?
        {
            return Ok(false);
        }
        tx.execute(
            "UPDATE general_deliveries SET phase='steering',instance_id=?2,local_turn=?3,updated_at=?4
             WHERE id=?1 AND phase IN ('retained','retained_unsent')",
            params![id, self.instance_id, local, now_string()],
        )?;
        if !admitted_on(&tx, &record, &self.instance_id)? {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// Admission of a delivery steer at the moment the worker would take it.
    pub(crate) fn general_delivery_steer_validate(&self, id: &str, local: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let record = read_on(&conn, id)?.context("Delivery missing")?;
        anyhow::ensure!(
            record.phase == "steering"
                && record.local_turn == Some(local)
                && admitted_on(&conn, &record, &self.instance_id)?
                && general_turn_running_on(&conn, record.session, record.human, local)?,
            "General delivery admission changed"
        );
        Ok(())
    }

    /// Settle a delivery steer without a native receipt: `unsent` when the
    /// worker proved it never reached the session, otherwise uncertain.
    pub(crate) fn general_delivery_steer_settle(
        &self,
        id: &str,
        local: i64,
        unsent: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE general_deliveries SET phase=?3,
               local_turn=CASE WHEN ?3='retained_unsent' THEN NULL ELSE local_turn END,updated_at=?4
             WHERE id=?1 AND local_turn=?2 AND phase='steering'",
            params![
                id,
                local,
                if unsent {
                    "retained_unsent"
                } else {
                    "uncertain"
                },
                now_string()
            ],
        )?;
        Ok(())
    }

    /// The worker's receipt: each steered ID entered the running turn.
    pub(crate) fn general_steers_accepted(
        &self,
        session: i64,
        human: i64,
        local: i64,
        ids: &[&str],
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let native: Option<String> = tx
            .query_row(
                "SELECT native_thread_id FROM turns WHERE id=?1 AND session_id=?2",
                params![local, session],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        for id in ids {
            let accepted = tx.execute(
                "UPDATE conversation_inputs SET phase='accepted'
                 WHERE id=?1 AND session_id=?2 AND human_id=?3 AND local_turn=?4 AND phase='steering'
                   AND json_extract(doc,'$.general_steer')=1",
                params![id, session, human, local],
            )? + tx.execute(
                "UPDATE general_deliveries SET phase='accepted',native_session=?5,updated_at=?6
                 WHERE input_id=?1 AND session_id=?2 AND human_id=?3 AND local_turn=?4 AND phase='steering'",
                params![id, session, human, local, native, now_string()],
            )?;
            anyhow::ensure!(
                accepted == 1,
                "The native worker acknowledged an unknown general steer"
            );
        }
        tx.commit()?;
        Ok(())
    }

    /// Owner diagnostics: the retained deliveries of the general, newest first.
    pub(crate) fn general_deliveries(
        &self,
        human: i64,
        entry: SessionKey,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = crate::store::presentation::entry_on(&conn, human, entry)?;
        let mut statement = conn.prepare(
            "SELECT id,kind,source,attempt,harness,phase,local_turn,native_session,created_at,updated_at,settlement
             FROM general_deliveries WHERE human_id=?1 AND session_id=?2 ORDER BY rowid DESC LIMIT ?3",
        )?;
        let rows = statement
            .query_map(params![human, session, limit.min(64) as i64], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                    "source": r.get::<_, String>(2)?, "attempt": r.get::<_, u8>(3)?,
                    "harness": r.get::<_, String>(4)?, "phase": r.get::<_, String>(5)?,
                    "local_turn": r.get::<_, Option<i64>>(6)?,
                    "native_session": r.get::<_, Option<String>>(7)?,
                    "created_at": r.get::<_, String>(8)?, "updated_at": r.get::<_, String>(9)?,
                    "settlement": r.get::<_, Option<String>>(10)?
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok()),
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
#[path = "general_unsent_tests.rs"]
mod unsent_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn setup() -> (tempfile::NamedTempFile, Store, SessionKey) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(1));
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        // The retained Codex thread stays the entry's binding anchor.
        store.set_session_codex_thread(key, "entry-native").unwrap();
        (file, store, key)
    }

    pub(super) fn request(key: SessionKey, prompt: &str) -> TurnRequest {
        TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: prompt.into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        }
    }

    pub(super) fn prepared(session: &str) -> Value {
        json!({"native_session_id": session, "native_session_scope": "a".repeat(64)})
    }

    #[test]
    fn portable_general_resumes_after_a_proven_unsent_draft_but_not_an_unknown_write() {
        let (_file, store, key) = setup();
        let binding = store.execution_binding(key, 100).unwrap().unwrap().revision;
        let destination = crate::interaction::MatrixDestination::Body {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: format!("embodiment:{}", Uuid::new_v4()),
        };
        let native = Uuid::new_v4().to_string();
        let body = json!({});
        let begin = || {
            let id = Uuid::new_v4().to_string();
            let (input, fresh) = store
                .capture_portable_turn(
                    100,
                    key,
                    &binding,
                    &id,
                    "Work",
                    &destination,
                    None,
                    Vec::new(),
                    None,
                    None,
                )
                .unwrap();
            assert!(fresh && store.queue_portable_turn(&input).unwrap());
            assert!(
                store
                    .conversation_input_claim_queue_start(100, &id)
                    .unwrap()
            );
            let local = store
                .begin_portable_turn(&input, &request(key, "Work"))
                .unwrap();
            (input, local)
        };
        let exposed = |input, local| {
            assert!(
                store
                    .expose_portable_turn(input, local, &body, &prepared(&native), None)
                    .unwrap()
            );
        };
        let (first, local) = begin();
        exposed(&first, local);
        store
            .finish_portable_turn(
                &first,
                local,
                &json!({"phase":"completed","text":"Done"}),
                false,
            )
            .unwrap();

        let (unsent, local) = begin();
        exposed(&unsent, local);
        store
            .finish_portable_turn(&unsent, local, &json!({
                "phase":"not_submitted", "reason":"console_draft_not_submitted", "sessionId":native
            }), false)
            .unwrap();
        let (unknown, local) = begin();
        assert_eq!(
            store
                .prior_portable_session(&unknown, local, &body)
                .unwrap()
                .unwrap()
                .session_id,
            native
        );
        exposed(&unknown, local);
        store
            .finish_portable_turn(&unknown, local, &json!({
                "phase":"uncertain", "reason":"console_original_write_unconfirmed", "sessionId":native
            }), false)
            .unwrap();
        let (next, local) = begin();
        assert!(
            store
                .prior_portable_session(&next, local, &body)
                .unwrap()
                .is_none()
        );
        store
            .finish_portable_turn(
                &next,
                local,
                &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
                false,
            )
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(98,?1,'handled','fixture',?2)",
                params![
                    json!({"message":{"from":{"id":100},"chat":{"id":100},
                        "message_thread_id":key.thread_id,"message_id":11}})
                    .to_string(),
                    now_string()
                ],
            )
            .unwrap();
        store.general_telegram_origin(&unknown.id, 98).unwrap();

        assert!(
            store
                .general_unconfirmed_original(101, key, &unknown.id)
                .is_err()
        );
        let target = store
            .general_unconfirmed_original(100, key, &unknown.id)
            .unwrap();
        use sha2::{Digest, Sha256};
        let mut proof = json!({
            "state":"original_found", "action":"observe_original", "composer":"empty",
            "inputId":unknown.id, "sessionId":native, "transcriptSha256":"a".repeat(64),
            "originalSha256":format!("{:x}", Sha256::digest(b"Work")),
            "transcriptBytes":512, "nativeRows":4
        });
        assert!(
            store
                .reconcile_general_original_unsent(100, key, &unknown.id, &target, &proof)
                .is_err()
        );
        proof["state"] = json!("original_not_observed");
        proof["composer"] = json!("absent_after_reboot");
        proof["bootUnix"] = json!(target.finished_unix);
        assert!(
            store
                .reconcile_general_original_unsent(100, key, &unknown.id, &target, &proof)
                .is_err()
        );
        proof["bootUnix"] = json!(target.finished_unix + 1);
        let receipt = store
            .reconcile_general_original_unsent(100, key, &unknown.id, &target, &proof)
            .unwrap();
        assert_eq!(receipt["state"], "known_unsent");
        assert_eq!(receipt["replayed"], false);
        assert!(!store.queue_portable_turn(&unknown).unwrap());
        assert!(
            store
                .general_unconfirmed_original(100, key, &unknown.id)
                .is_err()
        );
        let (later, local) = begin();
        assert_eq!(
            store
                .prior_portable_session(&later, local, &body)
                .unwrap()
                .unwrap()
                .session_id,
            native
        );
    }

    /// Incident 2026-12-20 (session 28, turn 18135): a heartbeat the console
    /// loop guard stopped has no root instruction and fails, yet its native
    /// session is at a confirmed interrupt boundary. The next turn resumes it
    /// instead of being fenced with topic_native_session_unavailable.
    #[test]
    fn a_loop_guard_stop_of_a_rootless_heartbeat_keeps_the_general_session() {
        let (_file, store, key) = setup();
        let body = json!({"beingRef":"fixture","embodimentId":"claude","incarnationId":"one"});
        let mut attempt = 0;
        let mut heartbeat = |outcome: &dyn Fn(&str) -> Value| {
            attempt += 1;
            let (record, _) = store
                .general_delivery_capture(
                    100,
                    key,
                    "heartbeat_attention",
                    &format!("heartbeat:{attempt}"),
                    1,
                    Harness::Claude,
                    "Packet",
                )
                .unwrap();
            assert!(store.general_delivery_queue(&record.id).unwrap());
            let local = store
                .general_delivery_begin(&record.id, &request(key, "Packet"))
                .unwrap();
            let native = store
                .general_delivery_resume(&record.id, local, &body)
                .unwrap()
                .map_or_else(|| Uuid::new_v4().to_string(), |resume| resume.session_id);
            assert!(
                store
                    .general_delivery_expose(&record.id, local, &body, &prepared(&native))
                    .unwrap()
            );
            let phase = store
                .general_delivery_finish(&record.id, local, &outcome(&native))
                .unwrap();
            (local, native, phase)
        };
        let (_, native, phase) =
            heartbeat(&|native| json!({"phase":"completed","sessionId":native,"text":"Seen."}));
        assert_eq!(phase, "delivered");
        // The guard's own stop: an interrupt Gateway did not send, with its
        // receipt, the cancelled list and the same session.
        let (stopped, same, phase) = heartbeat(&|native| {
            json!({"phase":"interrupted","sessionId":native,"cancelled":[],
                "reason":"console_loop_guard_stopped"})
        });
        assert_eq!(
            (same.as_str(), phase.as_str()),
            (native.as_str(), "uncertain")
        );
        let (status, root): (String, String) = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT t.status,b.value FROM turns t JOIN bot_state b ON b.key='execution_root:'||t.id
                 WHERE t.id=?1",
                [stopped],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((status.as_str(), root.as_str()), ("failed", "null"));

        let (next, _) = store
            .general_delivery_capture(
                100,
                key,
                "heartbeat_attention",
                "heartbeat:next",
                1,
                Harness::Claude,
                "Packet",
            )
            .unwrap();
        assert!(store.general_delivery_queue(&next.id).unwrap());
        let later = store
            .general_delivery_begin(&next.id, &request(key, "Packet"))
            .unwrap();
        assert_eq!(
            store.topic_native_predecessor(later).unwrap().as_deref(),
            Some(native.as_str())
        );
        assert_eq!(
            store
                .general_delivery_resume(&next.id, later, &body)
                .unwrap()
                .unwrap()
                .session_id,
            native
        );
        // A routed turn of the entry resumes it as well.
        let routed = store
            .routed_claude_continuations(later, &body, false)
            .unwrap();
        assert_eq!(routed.len(), 1);
        assert_eq!(routed[0].session_id, native);
        store
            .general_delivery_finish(&next.id, later, &json!({"phase":"not_submitted"}))
            .unwrap();

        // Any other unconfirmed interruption, or a stop that names another
        // session, still fences the session.
        for outcome in [
            json!({"phase":"interrupted","cancelled":[],"reason":"console_exited"}),
            json!({"phase":"interrupted","reason":"console_loop_guard_stopped"}),
            json!({"phase":"interrupted","cancelled":[],"reason":"console_loop_guard_stopped",
                "sessionId":Uuid::new_v4().to_string()}),
        ] {
            let (fresh, _) = store
                .general_delivery_capture(
                    100,
                    key,
                    "heartbeat_attention",
                    &format!("heartbeat:{}", Uuid::new_v4()),
                    1,
                    Harness::Claude,
                    "Packet",
                )
                .unwrap();
            assert!(store.general_delivery_queue(&fresh.id).unwrap());
            let local = store
                .general_delivery_begin(&fresh.id, &request(key, "Packet"))
                .unwrap();
            assert!(
                store
                    .general_delivery_resume(&fresh.id, local, &body)
                    .unwrap()
                    .is_some()
            );
            assert!(
                store
                    .general_delivery_expose(&fresh.id, local, &body, &prepared(&native))
                    .unwrap()
            );
            let mut outcome = outcome;
            if outcome.get("sessionId").is_none() {
                outcome["sessionId"] = json!(native);
            }
            store
                .general_delivery_finish(&fresh.id, local, &outcome)
                .unwrap();
            let (probe, _) = store
                .general_delivery_capture(
                    100,
                    key,
                    "heartbeat_attention",
                    &format!("heartbeat:{}", Uuid::new_v4()),
                    1,
                    Harness::Claude,
                    "Packet",
                )
                .unwrap();
            assert!(store.general_delivery_queue(&probe.id).unwrap());
            let after = store
                .general_delivery_begin(&probe.id, &request(key, "Packet"))
                .unwrap();
            assert!(
                store
                    .general_delivery_resume(&probe.id, after, &body)
                    .unwrap()
                    .is_none(),
                "{outcome}"
            );
            assert!(
                store
                    .routed_claude_continuations(after, &body, false)
                    .unwrap()
                    .is_empty(),
                "{outcome}"
            );
            store
                .general_delivery_finish(&probe.id, after, &json!({"phase":"not_submitted"}))
                .unwrap();
            // Settle the fenced session again so the next case starts clean.
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO bot_state(key,value) VALUES('claude_loop_guard_stop:'||?1,json_quote(?2))",
                    params![local, native],
                )
                .unwrap();
        }
    }

    #[test]
    fn last_authenticated_body_is_the_latest_for_the_exact_body() {
        let (_file, store, key) = setup();
        let session = store.get_session(key).unwrap().unwrap().id;
        let body = |embodiment: &str, incarnation: &str| {
            json!({"beingRef":"being","embodimentId":embodiment,
                "incarnationId":incarnation,"manifestHash":"b".repeat(64)})
        };
        assert_eq!(
            store.last_authenticated_body("being", "claude").unwrap(),
            None
        );
        for (identity, native) in [
            (Some(body("claude", "earlier")), "one"),
            (Some(body("claude", "current")), "two"),
            (Some(body("codex", "other")), "three"),
            (None, "four"),
        ] {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,
                       native_thread_id,execution_body)
                     VALUES (?1,100,'test','completed','2026-12-10',?2,?3)",
                    params![session, native, identity.map(|value| value.to_string())],
                )
                .unwrap();
        }
        assert_eq!(
            store.last_authenticated_body("being", "claude").unwrap(),
            Some(body("claude", "current"))
        );
        assert_eq!(
            store.last_authenticated_body("other", "claude").unwrap(),
            None
        );
    }

    #[test]
    fn one_attributed_delivery_per_attempt_reaches_the_general_session_once() {
        let (_file, store, key) = setup();
        let capture = |body: &str| {
            store.general_delivery_capture(
                100,
                key,
                "heartbeat_attention",
                "heartbeat:1",
                1,
                Harness::Claude,
                body,
            )
        };
        let (record, fresh) = capture("Packet one").unwrap();
        assert!(fresh);
        assert_eq!(record.id, "heartbeat_attention:heartbeat:1@1");
        assert_eq!(record.phase, "retained");
        // The same attempt is the same receipt; different content is refused.
        let (again, fresh) = capture("Packet one").unwrap();
        assert!(!fresh);
        assert_eq!(again.input_id, record.input_id);
        assert!(capture("Packet two").is_err());
        assert!(
            store
                .general_delivery_capture(100, key, "x", "s", 1, Harness::Codex, "b")
                .is_err()
        );

        assert!(store.general_delivery_queue(&record.id).unwrap());
        assert!(!store.general_delivery_queue(&record.id).unwrap());
        assert!(
            store
                .general_delivery_begin(&record.id, &request(key, "Other"))
                .is_err()
        );
        let local = store
            .general_delivery_begin(&record.id, &request(key, "Packet one"))
            .unwrap();
        assert!(
            store
                .general_delivery_begin(&record.id, &request(key, "Packet one"))
                .is_err()
        );
        assert!(store.controller_execution(local, key, 100).is_err());

        let body = json!({"beingRef": "fixture"});
        let native = Uuid::new_v4().to_string();
        assert!(
            store
                .general_delivery_expose(&record.id, local, &body, &prepared(&native))
                .unwrap()
        );
        assert!(
            !store
                .general_delivery_expose(&record.id, local, &body, &prepared(&native))
                .unwrap()
        );
        let binding = store.controller_execution(local, key, 100).unwrap();
        assert!(binding.matches(Harness::Claude, &native));
        assert!(store.portable_turn_running(key, 100).unwrap());

        let phase = store
            .general_delivery_finish(
                &record.id,
                local,
                &json!({"phase": "completed", "text": "Reviewed."}),
            )
            .unwrap();
        assert_eq!(phase, "delivered");
        assert!(
            store
                .general_delivery_finish(
                    &record.id,
                    local,
                    &json!({"phase": "completed", "text": "x"})
                )
                .is_err()
        );
        assert!(!store.general_delivery_queue(&record.id).unwrap());
        assert!(!store.portable_turn_running(key, 100).unwrap());
        let settled = store.general_delivery(&record.id).unwrap().unwrap();
        assert_eq!(settled.native_session.as_deref(), Some(native.as_str()));

        // The next delivery resumes the same native session.
        let (next, _) = store
            .general_delivery_capture(
                100,
                key,
                "workflow_return",
                "w:1",
                1,
                Harness::Claude,
                "Packet three",
            )
            .unwrap();
        assert!(store.general_delivery_queue(&next.id).unwrap());
        let later = store
            .general_delivery_begin(&next.id, &request(key, "Packet three"))
            .unwrap();
        let resume = store
            .general_delivery_resume(&next.id, later, &body)
            .unwrap()
            .unwrap();
        assert_eq!(resume.session_id, native);
        assert!(
            store
                .general_delivery_resume(&next.id, later, &json!({"beingRef": "other"}))
                .unwrap()
                .is_none()
        );
        // Never exposed: known unsent, and it may be queued again.
        assert_eq!(
            store
                .general_delivery_finish(
                    &next.id,
                    later,
                    &json!({"phase": "not_submitted", "reason": "topic_native_session_unavailable"}),
                )
                .unwrap(),
            "retained_unsent"
        );
        let reason: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT reason FROM turn_failure_reasons WHERE turn_id=?1",
                [later],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reason, "topic_native_session_unavailable");
        assert!(store.general_delivery_queue(&next.id).unwrap());

        let listed = store.general_deliveries(100, key, 8).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|row| row.get("body").is_none()));
    }

    #[test]
    fn a_restart_keeps_unsent_deliveries_and_never_replays_a_sent_one() {
        let (file, store, key) = setup();
        let start = |source: &str, expose: bool| {
            let (record, _) = store
                .general_delivery_capture(
                    100,
                    key,
                    "workflow_return",
                    source,
                    1,
                    Harness::Claude,
                    source,
                )
                .unwrap();
            assert!(store.general_delivery_queue(&record.id).unwrap());
            if expose {
                let local = store
                    .general_delivery_begin(&record.id, &request(key, source))
                    .unwrap();
                let native = Uuid::new_v4().to_string();
                assert!(
                    store
                        .general_delivery_expose(&record.id, local, &json!({}), &prepared(&native))
                        .unwrap()
                );
            }
            record.id
        };
        let queued = start("queued", false);
        let sending = start("sending", true);
        drop(store);
        let conn = rusqlite::Connection::open(file.path()).unwrap();
        conn.execute(
            "UPDATE app_instance_lock SET heartbeat_at='2000-01-01T00:00:00Z' WHERE key='main'",
            [],
        )
        .ok();
        drop(conn);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert_eq!(
            reopened.general_delivery(&queued).unwrap().unwrap().phase,
            "retained_unsent"
        );
        let uncertain = reopened.general_delivery(&sending).unwrap().unwrap();
        assert_eq!(uncertain.phase, "uncertain");
        let status: String = reopened
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM turns WHERE id=?1",
                [uncertain.local_turn.unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "failed");
        assert!(!reopened.general_delivery_queue(&sending).unwrap());
        assert!(reopened.general_delivery_queue(&queued).unwrap());
    }
}
