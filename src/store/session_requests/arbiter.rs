//! Durable usage log and quota accounting for consult-only arbiter topics.
use super::*;
use crate::interaction::arbiter::{ArbiterRequest, ArbiterTopic};
use chrono::{DateTime, TimeDelta, TimeZone, Utc};

pub(super) fn init_on(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS arbiter_consultations(
            request_id TEXT PRIMARY KEY,
            human_id INTEGER NOT NULL,
            arbiter_chat INTEGER NOT NULL,
            arbiter_topic INTEGER NOT NULL,
            caller_chat INTEGER NOT NULL,
            caller_topic INTEGER NOT NULL,
            parent_instruction TEXT NOT NULL,
            reason TEXT NOT NULL,
            evidence TEXT NOT NULL,
            request_tokens INTEGER NOT NULL,
            requested_at INTEGER NOT NULL,
            charged_at INTEGER NOT NULL,
            answered_at INTEGER,
            answer_tokens INTEGER,
            answer_truncated INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS arbiter_consultations_window ON arbiter_consultations(
            human_id, arbiter_chat, arbiter_topic, caller_chat, caller_topic, charged_at);",
    )?;
    // Earlier releases allowed one consultation per original and arbiter.
    // Each request is now its own bounded consultation: drop that constraint
    // and keep every retained row.
    let legacy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table'
         AND name='arbiter_consultations' AND sql LIKE '%UNIQUE(parent_instruction%')",
        [],
        |row| row.get(0),
    )?;
    if legacy {
        conn.execute_batch(
            "ALTER TABLE arbiter_consultations RENAME TO arbiter_consultations_v1;
             DROP INDEX IF EXISTS arbiter_consultations_window;
             CREATE TABLE arbiter_consultations(
                request_id TEXT PRIMARY KEY,
                human_id INTEGER NOT NULL,
                arbiter_chat INTEGER NOT NULL,
                arbiter_topic INTEGER NOT NULL,
                caller_chat INTEGER NOT NULL,
                caller_topic INTEGER NOT NULL,
                parent_instruction TEXT NOT NULL,
                reason TEXT NOT NULL,
                evidence TEXT NOT NULL,
                request_tokens INTEGER NOT NULL,
                requested_at INTEGER NOT NULL,
                charged_at INTEGER NOT NULL,
                answered_at INTEGER,
                answer_tokens INTEGER,
                answer_truncated INTEGER NOT NULL DEFAULT 0);
             INSERT INTO arbiter_consultations SELECT * FROM arbiter_consultations_v1;
             DROP TABLE arbiter_consultations_v1;
             CREATE INDEX IF NOT EXISTS arbiter_consultations_window ON arbiter_consultations(
                human_id, arbiter_chat, arbiter_topic, caller_chat, caller_topic, charged_at);",
        )?;
    }
    Ok(())
}

fn timestamp(value: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(value, 0).single()
}

/// Charged consultations in [from, until). A held consultation that was
/// canceled or expired before it ran, or whose turn failed at the provider's
/// quota with no arbiter answer recorded, releases its reserved slot.
fn charged_on(
    conn: &Connection,
    human: i64,
    arbiter: SessionKey,
    caller: SessionKey,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<u32> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM arbiter_consultations a
         LEFT JOIN interaction_session_requests r ON r.id=a.request_id
         WHERE a.human_id=?1 AND a.arbiter_chat=?2 AND a.arbiter_topic=?3
           AND a.caller_chat=?4 AND a.caller_topic=?5
           AND a.charged_at>=?6 AND a.charged_at<?7
           AND coalesce(json_extract(r.doc,'$.hold.phase'),'') NOT IN ('canceled','expired')
           AND (json_type(r.doc,'$.quota_return') IS NOT 'object'
             OR a.answered_at IS NOT NULL)",
        params![
            human,
            arbiter.chat_id,
            arbiter.thread_id,
            caller.chat_id,
            caller.thread_id,
            from.timestamp(),
            until.timestamp()
        ],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Reserve the consultation in the usage log inside the admission transaction
/// and return the time it is charged to: now, or the first window with room.
#[allow(clippy::too_many_arguments)]
pub(super) fn admit_on(
    tx: &Connection,
    human: i64,
    caller: SessionKey,
    arbiter: SessionKey,
    policy: &ArbiterTopic,
    request: &ArbiterRequest,
    request_id: &str,
    parent: &str,
    request_tokens: u32,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>> {
    let slot = crate::interaction::arbiter::quota_slot(now, policy, |from, until| {
        charged_on(tx, human, arbiter, caller, from, until)
    })?
    .context("The caller's arbiter quota has no free window within the seven-day hold limit; retry after the reserved consultations run")?;
    tx.execute(
        "INSERT INTO arbiter_consultations(request_id,human_id,arbiter_chat,arbiter_topic,
            caller_chat,caller_topic,parent_instruction,reason,evidence,request_tokens,
            requested_at,charged_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            request_id,
            human,
            arbiter.chat_id,
            arbiter.thread_id,
            caller.chat_id,
            caller.thread_id,
            parent,
            request.reason,
            serde_json::to_string(&request.evidence)?,
            request_tokens,
            now.timestamp(),
            slot.timestamp()
        ],
    )?;
    Ok(slot)
}

/// Record the single answer; a second answer for the same request is refused.
pub(super) fn record_answer_on(
    tx: &Connection,
    request_id: &str,
    tokens: u32,
    truncated: bool,
    now: DateTime<Utc>,
) -> Result<()> {
    let changed = tx.execute(
        "UPDATE arbiter_consultations SET answered_at=?2,answer_tokens=?3,answer_truncated=?4
         WHERE request_id=?1 AND answered_at IS NULL",
        params![request_id, now.timestamp(), tokens, truncated],
    )?;
    anyhow::ensure!(
        changed == 1,
        "The arbiter consultation already has its answer"
    );
    Ok(())
}

fn usage_on(
    conn: &Connection,
    human: i64,
    caller: SessionKey,
    arbiter: SessionKey,
    policy: &ArbiterTopic,
    now: DateTime<Utc>,
) -> Result<Value> {
    use crate::interaction::arbiter::{day_start, week_start};
    let day = day_start(now);
    let week = week_start(now);
    Ok(json!({
        "arbiter": arbiter,
        "caller": caller,
        "limits": policy,
        "day_used": charged_on(conn, human, arbiter, caller, day, day + TimeDelta::days(1))?,
        "day_resets_at": day + TimeDelta::days(1),
        "week_used": charged_on(conn, human, arbiter, caller, week, week + TimeDelta::days(7))?,
        "week_resets_at": week + TimeDelta::days(7),
    }))
}

impl Store {
    /// The caller's current quota use for every configured arbiter topic.
    pub(crate) fn arbiter_usage(
        &self,
        human: i64,
        caller: SessionKey,
        config: &crate::interaction::InteractionConfig,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let now = Utc::now();
        config
            .arbiter_topics
            .iter()
            .map(|policy| {
                let arbiter = SessionKey::new(config.chat_id, Some(policy.topic_id));
                usage_on(&conn, human, caller, arbiter, policy, now)
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::from)
    }

    /// Owner-read usage log, newest first, bounded to at most 200 rows.
    pub(crate) fn arbiter_usage_log(&self, human: i64, limit: usize) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT a.request_id,a.arbiter_chat,a.arbiter_topic,a.caller_chat,a.caller_topic,
                    a.parent_instruction,a.reason,a.evidence,a.request_tokens,a.requested_at,
                    a.charged_at,a.answered_at,a.answer_tokens,a.answer_truncated,
                    r.phase,json_extract(r.doc,'$.hold.phase')
             FROM arbiter_consultations a
             LEFT JOIN interaction_session_requests r ON r.id=a.request_id
             WHERE a.human_id=?1 ORDER BY a.requested_at DESC, a.rowid DESC LIMIT ?2",
        )?;
        let rows = query
            .query_map(params![human, limit.clamp(1, 200)], |row| {
                Ok(json!({
                    "request_id": row.get::<_, String>(0)?,
                    "arbiter": SessionKey::new(row.get(1)?, Some(row.get(2)?)),
                    "caller": SessionKey::new(row.get(3)?, Some(row.get(4)?)),
                    "parent_instruction": row.get::<_, String>(5)?,
                    "reason": row.get::<_, String>(6)?,
                    "evidence": serde_json::from_str::<Value>(&row.get::<_, String>(7)?)
                        .unwrap_or(Value::Null),
                    "request_tokens": row.get::<_, i64>(8)?,
                    "requested_at": timestamp(row.get(9)?),
                    "charged_at": timestamp(row.get(10)?),
                    "answered_at": row.get::<_, Option<i64>>(11)?.and_then(timestamp),
                    "answer_tokens": row.get::<_, Option<i64>>(12)?,
                    "answer_truncated": row.get::<_, bool>(13)?,
                    "request_phase": row.get::<_, Option<String>>(14)?,
                    "hold_phase": row.get::<_, Option<String>>(15)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"consultations": rows}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_one_per_original_constraint_is_dropped_keeping_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE arbiter_consultations(
                request_id TEXT PRIMARY KEY, human_id INTEGER NOT NULL,
                arbiter_chat INTEGER NOT NULL, arbiter_topic INTEGER NOT NULL,
                caller_chat INTEGER NOT NULL, caller_topic INTEGER NOT NULL,
                parent_instruction TEXT NOT NULL, reason TEXT NOT NULL, evidence TEXT NOT NULL,
                request_tokens INTEGER NOT NULL, requested_at INTEGER NOT NULL,
                charged_at INTEGER NOT NULL, answered_at INTEGER, answer_tokens INTEGER,
                answer_truncated INTEGER NOT NULL DEFAULT 0,
                UNIQUE(parent_instruction, arbiter_chat, arbiter_topic));
             INSERT INTO arbiter_consultations VALUES('a',1,2,3,2,4,'p','r','[]',5,6,6,7,8,1);",
        )
        .unwrap();
        init_on(&conn).unwrap();
        init_on(&conn).unwrap();
        conn.execute(
            "INSERT INTO arbiter_consultations(request_id,human_id,arbiter_chat,arbiter_topic,
                caller_chat,caller_topic,parent_instruction,reason,evidence,request_tokens,
                requested_at,charged_at) VALUES('b',1,2,3,2,4,'p','','[]',5,9,9)",
            [],
        )
        .unwrap();
        let rows: Vec<(String, Option<i64>, bool)> = conn
            .prepare("SELECT request_id,answer_tokens,answer_truncated FROM arbiter_consultations ORDER BY request_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![("a".into(), Some(8), true), ("b".into(), None, false)]
        );
    }
}
