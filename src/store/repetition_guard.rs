//! Repetition breaker state: the recent model-authored outputs of each topic
//! since its last genuine human input, and at most one open incident per
//! topic. An incident withholds automatic rounds and duplicate forwarding in
//! that topic until the paired human writes there again (or the owner closes
//! it). It never replays, discards or reorders an input. The comparison
//! itself lives in `crate::repetition`.
use super::*;
use crate::config::GoalRecoveryAlerts;
use crate::repetition::{RepetitionPolicy, next_streak, normalize};
use serde_json::{Value, json};

/// Observed outputs older than this are pruned.
const RETAIN_MS: i64 = 2 * 86_400_000;
/// Completed turns are observed while their completion is this recent.
const TURN_SCAN_WINDOW_SECONDS: i64 = 900;
const TURN_FLOOR_KEY: &str = "repetition_guard:turn_floor";
/// Only this many of the newest turns are candidates (far more than complete
/// within the scan window).
const SCAN_TURNS: i64 = 2000;
/// Human ingress rows inspected per topic lookup.
const HUMAN_ROWS: i64 = 4096;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct RepetitionIncident {
    pub id: String,
    pub chat_id: i64,
    pub thread_id: i64,
    pub human_id: i64,
    pub producer: String,
    pub opened_at: i64,
    pub repeats: i64,
    pub suppressed: i64,
    pub stops: Value,
    pub notice_at: Option<i64>,
    pub resolved_at: Option<i64>,
    pub resolution: Option<String>,
}

impl RepetitionIncident {
    pub(crate) fn key(&self) -> SessionKey {
        SessionKey::new(self.chat_id, Some(self.thread_id))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RepetitionVerdict {
    /// Forward it; `streak` near-duplicates in a row so far (1 = fresh).
    Pass { streak: i64 },
    /// This output completed the streak: a new incident is open.
    Tripped(RepetitionIncident),
    /// A further duplicate while the incident is open: do not forward it.
    Suppressed(RepetitionIncident),
}

/// One completed turn the scan observed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObservedTurn {
    pub key: SessionKey,
    pub turn: i64,
    pub harness: String,
    pub verdict: RepetitionVerdict,
}

const INCIDENT_COLUMNS: &str = "id,chat_id,thread_id,human_id,producer,opened_at,repeats,suppressed,stops,notice_at,resolved_at,resolution";

fn incident_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RepetitionIncident> {
    let stops: String = r.get(8)?;
    Ok(RepetitionIncident {
        id: r.get(0)?,
        chat_id: r.get(1)?,
        thread_id: r.get(2)?,
        human_id: r.get(3)?,
        producer: r.get(4)?,
        opened_at: r.get(5)?,
        repeats: r.get(6)?,
        suppressed: r.get(7)?,
        stops: serde_json::from_str(&stops).unwrap_or_else(|_| json!({})),
        notice_at: r.get(9)?,
        resolved_at: r.get(10)?,
        resolution: r.get(11)?,
    })
}

fn incident_on(conn: &Connection, id: &str) -> Result<Option<RepetitionIncident>> {
    Ok(conn
        .query_row(
            &format!("SELECT {INCIDENT_COLUMNS} FROM repetition_incidents WHERE id=?1"),
            [id],
            incident_row,
        )
        .optional()?)
}

fn open_on(conn: &Connection, key: SessionKey) -> Result<Option<RepetitionIncident>> {
    Ok(conn
        .query_row(
            &format!("SELECT {INCIDENT_COLUMNS} FROM repetition_incidents WHERE chat_id=?1 AND thread_id=?2 AND resolved_at IS NULL"),
            params![key.chat_id, key.thread_id],
            incident_row,
        )
        .optional()?)
}

/// The paired human's latest input into this topic, in Unix milliseconds:
/// an original routed to it (Telegram or Conversation, also when written in
/// the general conversation) or a Telegram message written in it.
fn human_input_at_on(conn: &Connection, key: SessionKey, human: i64) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MAX(at) FROM (
           SELECT CAST(ROUND((julianday(s.created_at)-2440587.5)*86400000) AS INTEGER) AS at
           FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id
           WHERE s.rowid>(SELECT COALESCE(MAX(rowid),0) FROM interaction_sources)-?4
             AND s.human_id=?3 AND (s.channel IN ('conversation','telegram') OR s.channel LIKE 'telegram:%')
             AND json_extract(i.doc,'$.target.chat_id')=?1 AND json_extract(i.doc,'$.target.thread_id')=?2
           UNION ALL
           SELECT json_extract(u.payload_json,'$.message.date')*1000 AS at FROM incoming_updates u
           WHERE u.update_id IN (SELECT update_id FROM incoming_updates ORDER BY update_id DESC LIMIT ?4)
             AND json_extract(u.payload_json,'$.message.chat.id')=?1
             AND COALESCE(json_extract(u.payload_json,'$.message.message_thread_id'),0)=?2
             AND json_extract(u.payload_json,'$.message.from.id')=?3
             AND COALESCE(json_extract(u.payload_json,'$.message.from.is_bot'),0)=0)",
        params![key.chat_id, key.thread_id, human, HUMAN_ROWS],
        |r| r.get(0),
    )?)
}

/// Whether a turn answered a genuine human input (not a goal round, a relay,
/// a continuation or another automatic producer).
fn human_turn_on(conn: &Connection, turn: i64, human: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM incoming_updates u WHERE u.turn_id=?1
              AND json_extract(u.payload_json,'$.message.from.id')=?2
              AND COALESCE(json_extract(u.payload_json,'$.message.from.is_bot'),0)=0)
          OR EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
              WHERE json_extract(i.doc,'$.local_turn')=?1 AND s.human_id=?2
                AND (s.channel IN ('conversation','telegram') OR s.channel LIKE 'telegram:%'))",
        params![turn, human],
        |r| r.get(0),
    )?)
}

/// Why a completed turn ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnOrigin {
    /// It answered a genuine human input: a fresh streak starts with it.
    Human,
    /// The session continued by itself: a goal round, a quota or rollout
    /// continuation, or a native turn no admitted input started.
    SelfContinuation,
    /// It answered distinct work from elsewhere (another topic's request or
    /// result, a relay, a deploy probe). Neutral: neither counts nor resets.
    External,
}

/// Inputs that continue the session's own work rather than bring new work.
const SELF_CHANNELS: [&str; 3] = [
    super::gateway_goals::GOAL_CHANNEL,
    "local-quota-recovery",
    super::rollout_continuation::ROLLOUT_CHANNEL,
];

pub(crate) fn turn_origin_on(conn: &Connection, turn: i64, human: i64) -> Result<TurnOrigin> {
    if human_turn_on(conn, turn, human)? {
        return Ok(TurnOrigin::Human);
    }
    let channel: Option<String> = conn
        .query_row(
            "SELECT s.channel FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
             WHERE json_extract(i.doc,'$.local_turn')=?1 ORDER BY i.rowid LIMIT 1",
            [turn],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match channel.as_deref() {
        None => TurnOrigin::SelfContinuation,
        Some(channel) if channel == super::late_originals::LATE_CHANNEL => TurnOrigin::Human,
        Some(channel) if SELF_CHANNELS.contains(&channel) => TurnOrigin::SelfContinuation,
        Some(_) => TurnOrigin::External,
    })
}

/// Resolve the topic's open incident when the human wrote after it opened.
fn settle_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    human_at: Option<i64>,
    now: i64,
) -> Result<Option<RepetitionIncident>> {
    let Some(open) = open_on(conn, key)? else {
        return Ok(None);
    };
    let human_at = match human_at {
        Some(at) => Some(at),
        None => human_input_at_on(conn, key, human)?,
    };
    if human_at.is_some_and(|at| at > open.opened_at) {
        conn.execute(
            "UPDATE repetition_incidents SET resolved_at=?2,resolution='human_input' WHERE id=?1 AND resolved_at IS NULL",
            params![open.id, now],
        )?;
        return Ok(None);
    }
    Ok(Some(open))
}

/// Outputs after the last human input and after the last closed incident,
/// newest first: (normalized text, streak).
fn recent_on(
    conn: &Connection,
    key: SessionKey,
    since: i64,
    before: i64,
    limit: usize,
) -> Result<Vec<(String, i64)>> {
    let mut q = conn.prepare(
        "SELECT normalized,streak FROM repetition_outputs
         WHERE chat_id=?1 AND thread_id=?2 AND at>?3 AND at<=?4 AND verdict NOT IN ('private','external')
           AND at>COALESCE((SELECT MAX(resolved_at) FROM repetition_incidents
               WHERE chat_id=?1 AND thread_id=?2 AND resolution<>'human_input'),-1)
         ORDER BY at DESC,id DESC LIMIT ?5",
    )?;
    let rows = q
        .query_map(
            params![key.chat_id, key.thread_id, since, before, limit as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn excerpt(text: &str) -> String {
    text.chars().take(160).collect()
}

impl Store {
    pub(super) fn init_repetition_guard(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS repetition_outputs(
                    id INTEGER PRIMARY KEY,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                    source TEXT NOT NULL,producer TEXT NOT NULL,normalized TEXT NOT NULL,
                    streak INTEGER NOT NULL,verdict TEXT NOT NULL,incident TEXT,at INTEGER NOT NULL,
                    UNIQUE(chat_id,thread_id,source));
                 CREATE INDEX IF NOT EXISTS repetition_outputs_recent
                    ON repetition_outputs(chat_id,thread_id,at);
                 CREATE TABLE IF NOT EXISTS repetition_incidents(
                    id TEXT PRIMARY KEY,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                    human_id INTEGER NOT NULL,producer TEXT NOT NULL,opened_at INTEGER NOT NULL,
                    repeats INTEGER NOT NULL,suppressed INTEGER NOT NULL DEFAULT 0,
                    sample TEXT NOT NULL,stops TEXT NOT NULL DEFAULT '{}',notice_at INTEGER,
                    alert_revision INTEGER NOT NULL DEFAULT 0,resolved_at INTEGER,resolution TEXT);
                 CREATE UNIQUE INDEX IF NOT EXISTS repetition_one_open
                    ON repetition_incidents(chat_id,thread_id) WHERE resolved_at IS NULL;",
            )?;
        Ok(())
    }

    /// Observe one model-authored output about to be (or just) projected to
    /// a topic. `source` identifies it so a retried observation returns the
    /// same verdict. `human_rooted` marks an output answering a genuine human
    /// input: that input sits between it and every earlier output.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn repetition_observe(
        &self,
        key: SessionKey,
        human: i64,
        source: &str,
        producer: &str,
        text: &str,
        at: i64,
        human_rooted: bool,
        policy: &RepetitionPolicy,
    ) -> Result<RepetitionVerdict> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seen: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT streak,verdict,incident FROM repetition_outputs WHERE chat_id=?1 AND thread_id=?2 AND source=?3",
                params![key.chat_id, key.thread_id, source],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((streak, verdict, incident)) = seen {
            let incident = match incident {
                Some(id) => incident_on(&tx, &id)?,
                None => None,
            };
            tx.commit()?;
            return Ok(match (verdict.as_str(), incident) {
                ("pass", _) | (_, None) => RepetitionVerdict::Pass { streak },
                (_, Some(incident)) => RepetitionVerdict::Suppressed(incident),
            });
        }
        let mut human_at = human_input_at_on(&tx, key, human)?;
        if human_rooted {
            human_at = Some(human_at.unwrap_or(i64::MIN).max(at - 1));
        }
        let open = settle_on(&tx, key, human, human_at, at)?;
        let normalized = normalize(text);
        let since = human_at.unwrap_or(-1).max(at - policy.window_ms);
        let previous = recent_on(&tx, key, since, at, policy.lookback)?;
        let (streak, similar) = next_streak(&previous, &normalized, policy);
        let (verdict, incident) = match open {
            Some(mut open) if similar => {
                tx.execute(
                    "UPDATE repetition_incidents SET suppressed=suppressed+1 WHERE id=?1",
                    [&open.id],
                )?;
                open.suppressed += 1;
                ("suppressed", RepetitionVerdict::Suppressed(open))
            }
            None if streak >= policy.consecutive => {
                let incident = RepetitionIncident {
                    id: Uuid::now_v7().to_string(),
                    chat_id: key.chat_id,
                    thread_id: key.thread_id,
                    human_id: human,
                    producer: producer.to_owned(),
                    opened_at: at,
                    repeats: streak,
                    suppressed: 0,
                    stops: json!({}),
                    notice_at: None,
                    resolved_at: None,
                    resolution: None,
                };
                tx.execute(
                    "INSERT INTO repetition_incidents(id,chat_id,thread_id,human_id,producer,opened_at,repeats,sample)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![incident.id, key.chat_id, key.thread_id, human, producer, at, streak, excerpt(&normalized)],
                )?;
                ("tripped", RepetitionVerdict::Tripped(incident))
            }
            _ => ("pass", RepetitionVerdict::Pass { streak }),
        };
        let incident_id = match &incident {
            RepetitionVerdict::Tripped(i) | RepetitionVerdict::Suppressed(i) => Some(i.id.clone()),
            RepetitionVerdict::Pass { .. } => None,
        };
        tx.execute(
            "INSERT INTO repetition_outputs(chat_id,thread_id,source,producer,normalized,streak,verdict,incident,at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![key.chat_id, key.thread_id, source, producer, normalized, streak, verdict, incident_id, at],
        )?;
        tx.execute(
            "DELETE FROM repetition_outputs WHERE at<?1",
            [at - RETAIN_MS],
        )?;
        tx.commit()?;
        Ok(incident)
    }

    /// The topic's open incident, resolved first when the human has written
    /// there since it opened.
    pub(crate) fn repetition_open(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<RepetitionIncident>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        // Hot path (every automatic dispatch): a plain read when nothing is open.
        if open_on(&conn, key)?.is_none() {
            return Ok(None);
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let open = settle_on(&tx, key, human, None, Utc::now().timestamp_millis())?;
        tx.commit()?;
        Ok(open)
    }

    /// Whether `text` near-duplicates the outputs that built the topic's open
    /// incident. Read-only: the forwarding path checks, it does not count.
    pub(crate) fn repetition_duplicate(
        &self,
        key: SessionKey,
        human: i64,
        text: &str,
        policy: &RepetitionPolicy,
    ) -> Result<Option<RepetitionIncident>> {
        let Some(open) = self.repetition_open(key, human)? else {
            return Ok(None);
        };
        let conn = self.conn.lock().expect("store mutex poisoned");
        let now = Utc::now().timestamp_millis();
        let since = human_input_at_on(&conn, key, human)?
            .unwrap_or(-1)
            .max(now - policy.window_ms);
        let previous = recent_on(&conn, key, since, now + 60_000, policy.lookback)?;
        let normalized = normalize(text);
        Ok(previous
            .iter()
            .any(|(text, _)| {
                crate::repetition::near_duplicate(text, &normalized, policy.similarity)
            })
            .then_some(open))
    }

    /// Observe the human's newly completed turns in every topic, oldest
    /// completion first. Turns completed before the guard first ran are history.
    pub(crate) fn repetition_scan_turns(
        &self,
        human: i64,
        policy: &RepetitionPolicy,
        limit: usize,
    ) -> Result<Vec<ObservedTurn>> {
        let candidates: Vec<(i64, i64, i64, String, String, String)> = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) SELECT ?1,CAST(COALESCE(MAX(id),0) AS TEXT) FROM turns",
                [TURN_FLOOR_KEY],
            )?;
            let floor: i64 = conn
                .query_row(
                    "SELECT value FROM bot_state WHERE key=?1",
                    [TURN_FLOOR_KEY],
                    |r| r.get::<_, String>(0),
                )?
                .parse()
                .unwrap_or(i64::MAX);
            let since =
                (Utc::now() - chrono::Duration::seconds(TURN_SCAN_WINDOW_SECONDS)).to_rfc3339();
            let mut q = conn.prepare(
                "SELECT t.id,s.chat_id,s.thread_id,t.assistant_text,t.completed_at,COALESCE(t.execution_harness,'codex')
                 FROM turns t JOIN sessions s ON s.id=t.session_id
                 WHERE t.id>MAX(?1,(SELECT COALESCE(MAX(id),0) FROM turns)-?5)
                   AND t.status='completed' AND t.private_handoff=0
                   AND t.from_user_id=?2 AND s.creator_user_id=?2
                   AND t.assistant_text IS NOT NULL AND length(trim(t.assistant_text))>0
                   AND NOT EXISTS(SELECT 1 FROM bot_state b WHERE b.key='foreground_context_local:'||t.id)
                   AND julianday(t.completed_at)>=julianday(?3)
                   AND NOT EXISTS(SELECT 1 FROM repetition_outputs o WHERE o.chat_id=s.chat_id
                       AND o.thread_id=s.thread_id AND o.source='turn:'||t.id)
                 ORDER BY julianday(t.completed_at),t.id LIMIT ?4",
            )?;
            q.query_map(
                params![floor, human, since, limit as i64, SCAN_TURNS],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut observed = Vec::with_capacity(candidates.len());
        for (turn, chat, thread, text, completed, harness) in candidates {
            let key = SessionKey::new(chat, Some(thread));
            let at = chrono::DateTime::parse_from_rfc3339(&completed)
                .map(|t| t.timestamp_millis())
                .unwrap_or_else(|_| Utc::now().timestamp_millis());
            // Internal rounds (context checkpoints, workflow bookkeeping)
            // never reach the topic: they are not the session speaking to it.
            // Answers to distinct work from elsewhere are not repetition either.
            let skip = if !self.workflow_native_visible(turn)? {
                Some("private")
            } else {
                let conn = self.conn.lock().expect("store mutex poisoned");
                (turn_origin_on(&conn, turn, human)? == TurnOrigin::External).then_some("external")
            };
            if let Some(verdict) = skip {
                let conn = self.conn.lock().expect("store mutex poisoned");
                conn.execute(
                    "INSERT OR IGNORE INTO repetition_outputs(chat_id,thread_id,source,producer,normalized,streak,verdict,at)
                     VALUES(?1,?2,?3,?4,'',0,?5,?6)",
                    params![chat, thread, format!("turn:{turn}"), harness, verdict, at],
                )?;
                continue;
            }
            let human_rooted = {
                let conn = self.conn.lock().expect("store mutex poisoned");
                turn_origin_on(&conn, turn, human)? == TurnOrigin::Human
            };
            let verdict = self.repetition_observe(
                key,
                human,
                &format!("turn:{turn}"),
                &harness,
                &text,
                at,
                human_rooted,
                policy,
            )?;
            observed.push(ObservedTurn {
                key,
                turn,
                harness,
                verdict,
            });
        }
        Ok(observed)
    }

    /// Retain one stop control's outcome on the incident.
    pub(crate) fn repetition_record_stop(
        &self,
        incident: &str,
        control: &str,
        outcome: &str,
        failed: bool,
    ) -> Result<Option<RepetitionIncident>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let path = format!("$.{control}");
        conn.execute(
            "UPDATE repetition_incidents SET stops=json_set(stops,?2,json(?3)) WHERE id=?1",
            params![
                incident,
                path,
                json!({"outcome":outcome,"failed":failed,"at":Utc::now().timestamp()}).to_string()
            ],
        )?;
        incident_on(&conn, incident)
    }

    /// Claim the incident's one human notice. True exactly once.
    pub(crate) fn repetition_notice_claim(&self, incident: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE repetition_incidents SET notice_at=?2 WHERE id=?1 AND notice_at IS NULL",
            params![incident, Utc::now().timestamp()],
        )? == 1)
    }

    /// Queue one Alerts revision for the incident through the existing
    /// goal-recovery outbox. Text-free: no model output leaves the store.
    pub(crate) fn repetition_alert(
        &self,
        incident: &RepetitionIncident,
        settings: &GoalRecoveryAlerts,
        stop_failed: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let revision: i64 = conn.query_row(
            "UPDATE repetition_incidents SET alert_revision=alert_revision+1 WHERE id=?1 RETURNING alert_revision",
            [&incident.id],
            |r| r.get(0),
        )?;
        let summary = if stop_failed {
            "A session in one Gateway topic kept sending the same message with no human input between. Gateway withholds its duplicates and automatic rounds, but at least one stop control failed: the session may still be looping."
        } else {
            "A session in one Gateway topic kept sending the same message with no human input between. Gateway stopped its loop, withholds duplicates and automatic rounds, and told the paired human in that topic."
        };
        let payload = json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
            "incident_id":format!("repetition-{}",incident.id),"operation_id":incident.id,"revision":revision,
            "receiving_scope":settings.receiving_scope,"phase":"topic_repetition",
            "resource_ref":settings.resource_ref,"severity":if stop_failed {"error"} else {"warning"},
            "problem_code":"worker_stalled","summary":summary,
            "action":if stop_failed {"Interrupt the topic's session and clear or pause its goal. The next human message in that topic resumes it normally."} else {"No action is needed. The next human message in that topic resumes it normally."},
            "source_at":incident.opened_at / 1000,"updated_at":Utc::now().timestamp(),
            "processing_state":"open","work_preserved":true});
        conn.execute(
            "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,?3,?4,NULL)",
            params![
                settings.producer_id,
                format!("repetition-{}", incident.id),
                revision,
                payload.to_string()
            ],
        )?;
        Ok(())
    }

    pub(crate) fn repetition_incidents(
        &self,
        include_resolved: bool,
    ) -> Result<Vec<RepetitionIncident>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM repetition_incidents WHERE resolved_at IS NULL OR ?1 ORDER BY opened_at DESC LIMIT 64"
        ))?;
        let rows = q
            .query_map([include_resolved], incident_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Owner close after an explicit check; later outputs start a new streak.
    pub(crate) fn repetition_close(
        &self,
        key: SessionKey,
        resolution: &str,
    ) -> Result<Option<RepetitionIncident>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(open) = open_on(&conn, key)? else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE repetition_incidents SET resolved_at=?2,resolution=?3 WHERE id=?1",
            params![open.id, Utc::now().timestamp_millis(), resolution],
        )?;
        incident_on(&conn, &open.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TurnRequest;

    const HUMAN: i64 = 100;
    const POLICY: RepetitionPolicy = RepetitionPolicy {
        consecutive: 3,
        similarity: 0.85,
        lookback: 4,
        window_ms: 900_000,
    };

    /// Paraphrased from the 2026-12-08 loop (no private text): a blocked
    /// goal kept answering with rotating phrasings of the same wait.
    pub(crate) const WAITING: [&str; 5] = [
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or the freeze being lifted.",
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or you lifting the freeze.",
        "Still waiting for your message. Nothing is running and what is left depends on a message from you, other people or the freeze being lifted.",
        "Still waiting for your message.",
        "Still waiting for your message.",
    ];

    fn fixture() -> (tempfile::NamedTempFile, Store, i64) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[HUMAN], &defaults).unwrap();
        let session = store
            .ensure_session(SessionKey::new(HUMAN, Some(7)), HUMAN, &defaults)
            .unwrap();
        (file, store, session.id)
    }

    fn key() -> SessionKey {
        SessionKey::new(HUMAN, Some(7))
    }

    fn observe(store: &Store, source: &str, text: &str, at: i64) -> RepetitionVerdict {
        store
            .repetition_observe(key(), HUMAN, source, "console", text, at, false, &POLICY)
            .unwrap()
    }

    /// A Telegram message the paired human wrote in the topic at `at` ms.
    fn human_writes(store: &Store, update: i64, at: i64) {
        let payload = json!({"update_id":update,"message":{"date":at / 1000,"message_id":update,
            "message_thread_id":7,"from":{"id":HUMAN,"is_bot":false,"first_name":"Human"},
            "chat":{"id":HUMAN,"type":"supergroup"},"text":"next"}});
        store.conn.lock().unwrap().execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) VALUES(?1,?2,'handled',?3,?4)",
            params![update, payload.to_string(), store.instance_id, now_string()],
        ).unwrap();
    }

    #[test]
    fn the_third_near_duplicate_trips_later_ones_are_suppressed_and_a_human_message_resets() {
        let (_file, store, _) = fixture();
        let base = Utc::now().timestamp_millis() - 60_000;
        assert_eq!(
            observe(&store, "a", WAITING[0], base),
            RepetitionVerdict::Pass { streak: 1 }
        );
        assert_eq!(
            observe(&store, "b", WAITING[1], base + 4_000),
            RepetitionVerdict::Pass { streak: 2 }
        );
        let RepetitionVerdict::Tripped(incident) = observe(&store, "c", WAITING[2], base + 8_000)
        else {
            panic!("the third near-duplicate trips");
        };
        assert_eq!(
            (incident.repeats, incident.producer.as_str()),
            (3, "console")
        );
        // A retried observation of the same output keeps its verdict.
        assert!(
            matches!(observe(&store, "c", WAITING[2], base + 8_000), RepetitionVerdict::Suppressed(ref i) if i.id == incident.id)
        );
        let RepetitionVerdict::Suppressed(held) = observe(&store, "d", WAITING[0], base + 12_000)
        else {
            panic!("a further duplicate is suppressed");
        };
        assert_eq!(
            (held.id.as_str(), held.suppressed),
            (incident.id.as_str(), 1)
        );
        // Different text is not a duplicate: it passes while the incident stays open.
        assert_eq!(
            observe(
                &store,
                "e",
                "Here is the migration plan with the five steps we agreed.",
                base + 13_000
            ),
            RepetitionVerdict::Pass { streak: 1 }
        );
        assert!(store.repetition_open(key(), HUMAN).unwrap().is_some());
        assert!(
            store
                .repetition_duplicate(key(), HUMAN, WAITING[1], &POLICY)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .repetition_duplicate(key(), HUMAN, "An unrelated report.", &POLICY)
                .unwrap()
                .is_none()
        );
        // Another topic is untouched.
        assert!(
            store
                .repetition_open(SessionKey::new(HUMAN, Some(8)), HUMAN)
                .unwrap()
                .is_none()
        );
        // The human writes: the incident resolves and the streak starts over.
        human_writes(&store, 900, base + 20_000);
        assert!(store.repetition_open(key(), HUMAN).unwrap().is_none());
        assert_eq!(
            observe(&store, "f", WAITING[4], base + 24_000),
            RepetitionVerdict::Pass { streak: 1 }
        );
        assert_eq!(
            observe(&store, "g", WAITING[4], base + 28_000),
            RepetitionVerdict::Pass { streak: 2 }
        );
        assert!(matches!(
            observe(&store, "h", WAITING[4], base + 32_000),
            RepetitionVerdict::Tripped(_)
        ));
        let all = store.repetition_incidents(true).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].resolution.as_deref(), Some("human_input"));
        // An owner close also starts a new streak.
        store
            .repetition_close(key(), "owner_closed")
            .unwrap()
            .unwrap();
        assert_eq!(
            observe(
                &store,
                "i",
                WAITING[4],
                Utc::now().timestamp_millis() + 1_000
            ),
            RepetitionVerdict::Pass { streak: 1 }
        );
    }

    #[test]
    fn the_incident_has_one_notice_and_text_free_alert_revisions() {
        let (_file, store, _) = fixture();
        let base = Utc::now().timestamp_millis();
        for (n, source) in ["a", "b"].iter().enumerate() {
            observe(&store, source, WAITING[3], base + n as i64);
        }
        let RepetitionVerdict::Tripped(incident) = observe(&store, "c", WAITING[3], base + 2)
        else {
            panic!("trip");
        };
        assert!(store.repetition_notice_claim(&incident.id).unwrap());
        assert!(!store.repetition_notice_claim(&incident.id).unwrap());
        let alerts = GoalRecoveryAlerts {
            command: vec!["synthetic-adapter".into()],
            human_id: HUMAN,
            producer_id: "test-gateway".into(),
            receiving_scope: "fictional-human".into(),
            resource_ref: "fictional-topics".into(),
            after_seconds: 600,
        };
        store.repetition_alert(&incident, &alerts, false).unwrap();
        let failed = store
            .repetition_record_stop(&incident.id, "claude_console", "tmux_unavailable", true)
            .unwrap()
            .unwrap();
        assert_eq!(failed.stops["claude_console"]["failed"], true);
        store.repetition_alert(&failed, &alerts, true).unwrap();
        let rows: Vec<(i64, String)> = store
            .conn
            .lock()
            .unwrap()
            .prepare("SELECT revision,payload FROM goal_recovery_alert_outbox ORDER BY revision")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), vec![1, 2]);
        let last: Value = serde_json::from_str(&rows[1].1).unwrap();
        assert_eq!(
            (last["severity"].as_str(), last["problem_code"].as_str()),
            (Some("error"), Some("worker_stalled"))
        );
        for (_, payload) in rows {
            assert!(
                !payload.to_lowercase().contains("still waiting"),
                "{payload}"
            );
        }
    }

    fn turn(store: &Store, session: i64, text: &str) -> i64 {
        let request = TurnRequest {
            session_key: key(),
            from_user_id: HUMAN,
            prompt: "[Gateway goal, round] continue".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let id = store.record_turn_started(session, &request).unwrap();
        store
            .record_turn_finished(id, "completed", Some(text))
            .unwrap();
        id
    }

    #[test]
    fn completed_automatic_turns_trip_but_answers_to_queued_human_messages_do_not() {
        let (_file, store, session) = fixture();
        // The first pass sets the floor: earlier turns are history.
        let old = turn(&store, session, WAITING[3]);
        assert!(
            store
                .repetition_scan_turns(HUMAN, &POLICY, 64)
                .unwrap()
                .is_empty()
        );
        // A burst of queued human files, each acknowledged with a counter
        // (2026-12-04): every answer follows its own human input.
        for n in 0..5 {
            let id = turn(&store, session, &format!("Received {} of 18.", n + 2));
            human_writes(&store, 1_000 + n, 0);
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE incoming_updates SET turn_id=?1 WHERE update_id=?2",
                    params![id, 1_000 + n],
                )
                .unwrap();
        }
        let observed = store.repetition_scan_turns(HUMAN, &POLICY, 64).unwrap();
        assert_eq!(observed.len(), 5);
        assert!(
            observed
                .iter()
                .all(|o| matches!(o.verdict, RepetitionVerdict::Pass { streak: 1 }))
        );
        assert!(observed.iter().all(|o| o.turn != old));
        // Goal rounds without human input repeating themselves trip at the third.
        let rounds: Vec<i64> = (0..3).map(|n| turn(&store, session, WAITING[n])).collect();
        let observed = store.repetition_scan_turns(HUMAN, &POLICY, 64).unwrap();
        assert_eq!(observed.iter().map(|o| o.turn).collect::<Vec<_>>(), rounds);
        assert!(matches!(observed[2].verdict, RepetitionVerdict::Tripped(_)));
        assert_eq!(observed[2].key, key());
        // Each turn is observed once.
        assert!(
            store
                .repetition_scan_turns(HUMAN, &POLICY, 64)
                .unwrap()
                .is_empty()
        );
    }

    /// Link a turn to an admitted input of `channel`, as routing does.
    fn admitted(store: &Store, session: i64, turn: i64, channel: &str) {
        let source = Uuid::new_v4().to_string();
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
             VALUES(?1,?2,?3,?1,?2,7,'{}',?4)",
            params![source, HUMAN, channel, Utc::now().to_rfc3339()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
             VALUES(?1,?2,?3,?4,'accepted',?5,'fixture')",
            params![Uuid::new_v4().to_string(), source, session, turn, json!({"local_turn":turn}).to_string()],
        )
        .unwrap();
    }

    #[test]
    fn answers_to_distinct_relayed_work_are_neutral_and_goal_rounds_count() {
        let (_file, store, session) = fixture();
        assert!(
            store
                .repetition_scan_turns(HUMAN, &POLICY, 64)
                .unwrap()
                .is_empty()
        );
        // Three relayed requests from other topics, answered alike: not a loop.
        for _ in 0..3 {
            let id = turn(&store, session, "Done.");
            admitted(&store, session, id, "local-session");
        }
        // Three Gateway goal rounds answering alike: a loop.
        for _ in 0..3 {
            let id = turn(&store, session, WAITING[3]);
            admitted(
                &store,
                session,
                id,
                super::super::gateway_goals::GOAL_CHANNEL,
            );
        }
        let observed = store.repetition_scan_turns(HUMAN, &POLICY, 64).unwrap();
        assert_eq!(
            observed.len(),
            3,
            "relayed answers are not observed as repeats"
        );
        assert!(matches!(observed[2].verdict, RepetitionVerdict::Tripped(_)));
        for (channel, origin) in [
            ("local-session-result", TurnOrigin::External),
            ("local-quota-recovery", TurnOrigin::SelfContinuation),
            ("local-late-originals", TurnOrigin::Human),
            ("telegram:1", TurnOrigin::Human),
            ("conversation", TurnOrigin::Human),
        ] {
            let id = turn(&store, session, "Any answer.");
            admitted(&store, session, id, channel);
            let conn = store.conn.lock().unwrap();
            assert_eq!(
                turn_origin_on(&conn, id, HUMAN).unwrap(),
                origin,
                "{channel}"
            );
        }
        // A native turn no admitted input started continues the session itself.
        let id = turn(&store, session, "Any answer.");
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            turn_origin_on(&conn, id, HUMAN).unwrap(),
            TurnOrigin::SelfContinuation
        );
    }

    #[test]
    fn outputs_far_apart_never_build_a_streak() {
        let (_file, store, _) = fixture();
        let base = Utc::now().timestamp_millis() - 3 * 3_600_000;
        // An hourly scheduled check that answers the same each time.
        for hour in 0..3 {
            assert_eq!(
                observe(
                    &store,
                    &format!("h{hour}"),
                    WAITING[3],
                    base + hour * 3_600_000
                ),
                RepetitionVerdict::Pass { streak: 1 }
            );
        }
    }
}
