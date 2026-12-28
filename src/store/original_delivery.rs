//! Gateway-owned delivery of paired human originals.
//!
//! A human original has three stages with separate durable receipts:
//! reception (the retained instruction), incorporation (the native session's
//! acceptance) and publication (the projected reply). This module reads those
//! receipts and keeps the bounded recovery receipts Gateway writes while it
//! restores a receiver for a known-unsent original. It never selects an
//! original whose native exposure is accepted or uncertain.

use super::*;
use serde_json::{Value, json};

/// Recovery receipts live beside other small Gateway state.
const ATTEMPT_PREFIX: &str = "original_delivery:";
const ACTIVATED_KEY: &str = "original_delivery_activated_at";
/// First retry after 15 s, doubling to at most 10 minutes. Never abandoned.
const FIRST_DELAY_SECONDS: i64 = 15;
const MAX_DELAY_SECONDS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginalDeliveryCandidate {
    pub id: String,
    pub session: i64,
    pub target: SessionKey,
    pub telegram: bool,
    pub claude: bool,
    pub attempts: i64,
}

/// Collector reattachment receipts for accepted originals whose turn
/// Gateway lost: read-only reconciliation, never a resubmission.
const REATTACH_PREFIX: &str = "original_reattach:";

fn receipt_on(conn: &Connection, key: &str) -> Result<Option<Value>> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [key], |row| {
            row.get(0)
        })
        .optional()?;
    raw.map(|raw| Ok(serde_json::from_str(&raw)?)).transpose()
}

fn attempt_on(conn: &Connection, id: &str) -> Result<Option<Value>> {
    receipt_on(conn, &format!("{ATTEMPT_PREFIX}{id}"))
}

fn reattach_on(conn: &Connection, id: &str) -> Result<Option<Value>> {
    receipt_on(conn, &format!("{REATTACH_PREFIX}{id}"))
}

fn schedule_on(conn: &Connection, key: &str, outcome: &str) -> Result<Value> {
    let previous = receipt_on(conn, key)?;
    let attempts = previous
        .as_ref()
        .and_then(|value| value["attempts"].as_i64())
        .unwrap_or(0)
        + 1;
    let now = Utc::now();
    let receipt = json!({
        "attempts": attempts,
        "first_at": previous.as_ref().and_then(|value| value["first_at"].as_str())
            .map(str::to_owned).unwrap_or_else(|| now.to_rfc3339()),
        "last_at": now.to_rfc3339(),
        "outcome": outcome,
        "next_at": (now + Duration::seconds(retry_delay(attempts))).to_rfc3339(),
    });
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, receipt.to_string()],
    )?;
    Ok(receipt)
}

/// Over an instruction `i`: its workers ended before writing it six times,
/// with no completed turn of its session since. The automatic delivery stops,
/// and the human is told; a turn that completes shows that the session takes
/// messages again, and starts the count anew.
///
/// It is asked over every retained original while the store is locked, so it
/// reads the few such refusals once, not the turns of the session for each
/// original. `CROSS JOIN` keeps SQLite in that order.
pub(super) const DELIVERY_STOPPED: &str = "((json_quote(i.id),i.session_id) IN (
    SELECT root.value,refused.session_id FROM turn_failure_reasons why
    CROSS JOIN turns refused ON refused.id=why.turn_id
    CROSS JOIN bot_state root ON root.key='execution_root:'||refused.id
    WHERE why.reason IN ('gateway_submission_not_recorded','console_draft_not_submitted')
      AND NOT EXISTS(SELECT 1 FROM turns done WHERE done.id>=refused.id
        AND +done.session_id=refused.session_id AND done.status='completed')
    GROUP BY root.value,refused.session_id HAVING count(*)>=6))";

pub(crate) fn retry_delay(attempts: i64) -> i64 {
    let exponent = attempts.saturating_sub(1).clamp(0, 16) as u32;
    FIRST_DELAY_SECONDS
        .saturating_mul(1_i64 << exponent)
        .min(MAX_DELAY_SECONDS)
}

/// Answer kinds that can prove a reply. Echoes of the input, notices, quota
/// and control messages are receipts too, but never an answer.
const ANSWER_KINDS: &[&str] = &[
    "native",
    "portable_topic_exchange",
    "portable_entry_exchange",
    "portable_general_exchange",
    "portable_report",
];

/// Reason recorded on an original the owner retired before any native exposure.
pub(crate) const OWNER_RETIRED_UNSENT: &str = "owner_retired_unsent";

/// Instruction fields that are bindings or Gateway bookkeeping, never
/// evidence that the native session saw the original.
const RETIRE_NEUTRAL_FIELDS: &[&str] = &["native_thread", "console_unreleased_attempt"];

/// Any native or console receipt on the original blocks retirement.
fn exposure_evidence(instruction: &Value) -> Option<String> {
    let doc = instruction.as_object()?;
    let present = |value: &Value| !(value.is_null() || *value == Value::Bool(false));
    for (key, value) in doc {
        if (key.starts_with("native_") || key.starts_with("console_"))
            && !RETIRE_NEUTRAL_FIELDS.contains(&key.as_str())
            && present(value)
        {
            return Some(key.clone());
        }
    }
    if present(&instruction["late_context"]) {
        return Some("late_context".into());
    }
    match instruction["gateway_failure"]["certainty"].as_str() {
        None | Some("not_submitted") => None,
        Some(other) => Some(format!("gateway_failure.certainty={other}")),
    }
}

fn delivery_stopped_on(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM interaction_instructions i
             WHERE i.id=?1 AND i.phase='retained_unsent' AND {DELIVERY_STOPPED})"
        ),
        [id],
        |row| row.get(0),
    )?)
}

/// The only writer of an instruction's failure record. It decides from the
/// receipts of the row as it is now; the record already there for the same
/// turn is never lowered.
///
/// A rejected input counts as never exposed only when no resident attempt
/// could have written it and no receipt, native turn, fence or correction of
/// its turn speaks of exposure, whatever the worker said.
pub(super) fn record_failure_on(
    conn: &Connection,
    id: &str,
    human: i64,
    stage: &str,
    cause: Option<&str>,
    detail: &str,
) -> Result<Option<Value>> {
    type Row = (String, bool, Option<i64>, bool, Option<String>);
    let row: Option<Row> = conn
        .query_row(
            "SELECT i.phase,coalesce(json_extract(i.doc,'$.native_input_accepted'),0),
                    json_extract(i.doc,'$.local_turn'),
                    json_extract(i.doc,'$.native_turn') IS NULL
                      AND coalesce(json_extract(i.doc,'$.native_claude_resume_fenced'),0)=0
                      AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.id=json_extract(i.doc,'$.local_turn')
                                     AND t.resident_attempt IS NOT NULL)
                      AND NOT EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=s.update_id)
                      AND NOT EXISTS(SELECT 1 FROM interaction_instructions steer
                                     WHERE steer.session_id=i.session_id AND steer.id<>i.id
                                       AND json_extract(steer.doc,'$.local_turn')=json_extract(i.doc,'$.local_turn')),
                    json_extract(i.doc,'$.gateway_failure')
             FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2 WHERE i.id=?1",
            params![id, human],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((phase, accepted, local, never_exposed, settled)) = row else {
        return Ok(None);
    };
    let settled: Option<Value> = settled.map(|raw| serde_json::from_str(&raw)).transpose()?;
    let record = crate::interaction::delivery_failure::record(
        stage,
        cause,
        detail,
        &crate::interaction::delivery_failure::Exposure {
            phase: serde_json::from_value(Value::String(phase))?,
            accepted,
            never_exposed,
            settled: settled.as_ref(),
        },
        local,
    );
    conn.execute(
        "UPDATE interaction_instructions SET doc=json_set(doc,'$.gateway_failure',json(?2)) WHERE id=?1",
        params![id, record.to_string()],
    )?;
    Ok(Some(record))
}

fn retirement_result(id: &str, receipt: &Value) -> Value {
    json!({
        "instruction": id,
        "previous_phase": receipt["previous_phase"],
        "phase": "cancelled",
        "reason": receipt["reason"],
        "retired_at": receipt["retired_at"],
    })
}

fn self_late_marker(instruction: &Value) -> bool {
    instruction
        .get("late_context")
        .is_some_and(|late| !late.is_null())
}

/// Publication receipts that belong to this original. A reply counts only
/// through a request this original carries (and, when the result names what
/// it covered, only if it names this original); a topic answer counts only
/// for this original's native turn. Every row says whether all its parts
/// were acknowledged.
fn publication_receipts_on(
    conn: &Connection,
    id: &str,
    local: Option<i64>,
    instruction: &Value,
) -> Result<Vec<Value>> {
    const REQUESTS: &str = "WITH req(id) AS (
            SELECT request_id FROM interaction_request_links WHERE instruction_id=?1
            UNION SELECT j.value FROM interaction_instructions i, json_each(i.doc,'$.requests') j WHERE i.id=?1
            UNION SELECT q.id FROM interaction_requests q WHERE q.id=?1)";
    let mut receipts = Vec::new();
    let mut stmt = conn.prepare(&format!(
        "{REQUESTS}
         SELECT d.id,d.phase,d.message_id,r.local_turn,
           (SELECT count(*) FROM interaction_delivery_parts p WHERE p.delivery_id=d.id),
           (SELECT count(*) FROM interaction_delivery_parts p WHERE p.delivery_id=d.id AND p.message_id IS NOT NULL)
         FROM interaction_deliveries d JOIN interaction_results r ON r.id=d.result_id
         WHERE (d.request_id IN (SELECT id FROM req)
                OR EXISTS(SELECT 1 FROM interaction_delivery_requests m
                          WHERE m.delivery_id=d.id AND m.request_id IN (SELECT id FROM req)))
           AND (?2 IS NULL OR r.local_turn>=?2)
           AND (r.claim IS NULL OR json_type(r.claim,'$.covered') IS NULL
                OR EXISTS(SELECT 1 FROM json_each(r.claim,'$.covered') c WHERE c.value=?1))
         ORDER BY d.rowid"
    ))?;
    for row in stmt.query_map(params![id, local], |row| {
        let phase: String = row.get(1)?;
        let parts: i64 = row.get(4)?;
        let acknowledged: i64 = row.get(5)?;
        Ok(
            json!({"surface":"reply","delivery":row.get::<_, String>(0)?,"phase":phase,
            "message_id":row.get::<_, Option<i64>>(2)?,"local_turn":row.get::<_, i64>(3)?,
            "parts":parts,"acknowledged_parts":acknowledged,"answer":true,
            "complete":phase == "delivered",
            "uncertain":phase == "uncertain"}),
        )
    })? {
        receipts.push(row?);
    }
    let Some(local) = local else {
        return Ok(receipts);
    };
    let native_turn = instruction["native_turn"].as_str();
    let mut stmt = conn.prepare(&format!(
        "{REQUESTS}
         SELECT p.id,p.kind,p.phase,
           (SELECT count(*) FROM topic_publication_parts x WHERE x.publication=p.id),
           (SELECT count(*) FROM topic_publication_parts x WHERE x.publication=p.id AND x.phase='sent'),
           (SELECT count(*) FROM topic_publication_parts x WHERE x.publication=p.id AND x.phase IN ('sending','uncertain')),
           CASE
             WHEN p.kind='native' THEN (?3 IS NULL OR (json_valid(p.source) AND json_extract(p.source,'$[1]')=?3))
             WHEN p.kind IN ('portable_topic_exchange','portable_entry_exchange','portable_report') THEN
               EXISTS(SELECT 1 FROM interaction_deliveries d WHERE d.result_id=p.source
                 AND (d.request_id IN (SELECT id FROM req) OR EXISTS(SELECT 1 FROM interaction_delivery_requests m
                      WHERE m.delivery_id=d.id AND m.request_id IN (SELECT id FROM req))))
             WHEN p.kind='portable_general_exchange' THEN 1
             ELSE 0 END
         FROM topic_publications p WHERE p.local_turn=?2 ORDER BY p.id"
    ))?;
    for row in stmt.query_map(params![id, local, native_turn], |row| {
        let kind: String = row.get(1)?;
        let phase: String = row.get(2)?;
        let parts: i64 = row.get(3)?;
        let sent: i64 = row.get(4)?;
        let unsure: i64 = row.get(5)?;
        let bound: bool = row.get(6)?;
        let answer = bound && ANSWER_KINDS.contains(&kind.as_str());
        Ok(
            json!({"surface":"topic","publication":row.get::<_, i64>(0)?,"kind":kind,
            "phase":phase,"parts":parts,"sent_parts":sent,"answer":answer,
            "complete":phase == "sent" && parts > 0 && sent == parts,
            "uncertain":phase == "uncertain" || unsure > 0}),
        )
    })? {
        receipts.push(row?);
    }
    Ok(receipts)
}

/// `published` only when an answer to this original has every part
/// acknowledged at its destination. A partial or uncertain answer stays open.
fn publication_state(receipts: &[Value], accepted: bool) -> &'static str {
    let answers = || receipts.iter().filter(|r| r["answer"] == true);
    let acknowledged = |r: &Value| {
        r["acknowledged_parts"]
            .as_i64()
            .or(r["sent_parts"].as_i64())
            .unwrap_or(0)
            > 0
    };
    if answers().any(|r| r["complete"] == true) {
        "published"
    } else if answers().any(|r| r["uncertain"] == true) {
        "uncertain"
    } else if answers().any(|r| r["phase"] == "withheld") {
        "withheld"
    } else if answers().any(acknowledged) {
        "partial"
    } else if accepted {
        "pending"
    } else {
        "not_started"
    }
}

impl Store {
    /// The first activation bounds automatic recovery to originals captured
    /// afterwards; an explicit owner-selected instant can include earlier ones.
    pub(crate) fn original_delivery_cutoff(&self, backfill_since: Option<&str>) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO NOTHING",
            params![ACTIVATED_KEY, now_string()],
        )?;
        let activated: String = conn.query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [ACTIVATED_KEY],
            |row| row.get(0),
        )?;
        let Some(since) = backfill_since else {
            return Ok(activated);
        };
        let since = chrono::DateTime::parse_from_rfc3339(since)
            .context("original_delivery.backfill_since must be RFC 3339")?
            .with_timezone(&Utc);
        let activated = chrono::DateTime::parse_from_rfc3339(&activated)?.with_timezone(&Utc);
        Ok(since.min(activated).to_rfc3339())
    }

    /// Known-unsent paired originals that are due for another delivery
    /// attempt, oldest capture first within each conversation.
    pub(crate) fn original_delivery_candidates(
        &self,
        human: i64,
        captured_since: &str,
        late_before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<OriginalDeliveryCandidate>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(&format!(
            "SELECT i.id,i.session_id,t.chat_id,t.thread_id,s.update_id IS NOT NULL,
                    json_extract(i.doc,'$.target_execution.harness')='claude',
                    coalesce(json_extract(b.value,'$.attempts'),0)
             FROM interaction_instructions i
             JOIN sessions t ON t.id=i.session_id AND t.creator_user_id=?2
             {sources}
             LEFT JOIN bot_state b ON b.key='{ATTEMPT_PREFIX}'||i.id
             WHERE i.phase='retained_unsent' AND {paired}
               AND (s.channel LIKE 'telegram:%' OR s.channel='conversation')
               AND julianday(s.created_at)>=julianday(?1)
               -- Originals retained past the late threshold go in a late packet.
               AND (?5 IS NULL OR julianday(s.created_at)>julianday(?5))
               AND json_type(i.doc,'$.late_context') IS NULL
               AND json_extract(i.doc,'$.native_turn') IS NULL
               -- A missing native transcript cannot be restored with its context;
               -- the human selects /new and the original is not moved silently.
               AND coalesce(json_extract(i.doc,'$.preparation_failure'),'')<>'claude_resume_session_missing'
               AND coalesce(json_extract(i.doc,'$.native_input_accepted'),0)=0
               AND json_type(i.doc,'$.native_muse_command_id') IS NULL
               -- An open topic circuit withholds automatic redelivery until it
               -- is half open (no failure for a while); the original then
               -- probes it, and stays retained while failures are recent.
               AND NOT EXISTS(SELECT 1 FROM turn_circuit_incidents c WHERE c.chat_id=t.chat_id
                   AND c.thread_id=t.thread_id AND c.resolved_at IS NULL
                   AND c.last_failure_at>CAST(strftime('%s','now') AS INTEGER)-({probe}))
               AND NOT EXISTS(SELECT 1 FROM native_input_receipts r WHERE r.update_id=s.update_id)
               AND (b.value IS NULL OR julianday(json_extract(b.value,'$.next_at'))<=julianday(?3))
               AND NOT ({DELIVERY_STOPPED})
               -- An armed rollout fence deferred this original; the successor's
               -- rollout requeue delivers it. Requeueing now would admit new work
               -- into the Gateway replacement window the fence protects.
               AND NOT (EXISTS(SELECT 1 FROM bot_state d WHERE d.key='portable_rollout_deferred:'||i.id)
                    AND EXISTS(SELECT 1 FROM bot_state f WHERE f.key='portable_rollout'
                        AND json_extract(f.value,'$.expires_at')>CAST(strftime('%s','now') AS INTEGER)))
             ORDER BY i.session_id,i.sequence LIMIT ?4",
            sources = super::routing::PAIRED_ORIGINAL_SOURCES,
            paired = super::routing::PAIRED_ORIGINAL,
            probe = super::silence::CIRCUIT_PROBE_AFTER_SQL,
        ))?;
        let rows = stmt.query_map(
            params![
                captured_since,
                human,
                now_string(),
                limit as i64,
                late_before
            ],
            |row| {
                Ok(OriginalDeliveryCandidate {
                    id: row.get(0)?,
                    session: row.get(1)?,
                    target: SessionKey::new(row.get(2)?, Some(row.get(3)?)),
                    telegram: row.get(4)?,
                    claude: row.get::<_, Option<bool>>(5)?.unwrap_or(false),
                    attempts: row.get(6)?,
                })
            },
        )?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Requeue a known-unsent web or voice original from the paired human
    /// through the ordinary recovery checks.
    pub(crate) fn original_delivery_requeue_conversation(
        &self,
        id: &str,
        human: i64,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let channel: Option<String> = tx
            .query_row(
                "SELECT s.channel FROM interaction_instructions i
                 JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
                 WHERE i.id=?1 AND i.phase='retained_unsent' AND s.update_id IS NULL",
                params![id, human],
                |row| row.get(0),
            )
            .optional()?;
        if channel.as_deref() != Some("conversation") {
            return Ok(false);
        }
        let changed =
            super::interaction::recover_on(&tx, id, human, &self.instance_id, true, None)?;
        tx.commit()?;
        Ok(changed)
    }

    /// Owner control: retire one paired-human original that never reached its
    /// native session, so no delivery path (live loop, owner recovery, late
    /// packet) selects it again. The original, its source and the conversation
    /// input stay retained; only the instruction becomes terminal
    /// (`cancelled`) with an `owner_retirement` receipt. Anything with native
    /// exposure evidence, an uncertain or in-flight phase, another human's
    /// original or an unknown id is refused without change. Repeating the
    /// control returns the same receipt.
    pub(crate) fn original_owner_retire_unsent(&self, id: &str, human: i64) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row: Option<(String, String, bool, Option<i64>)> = tx
            .query_row(
                "SELECT i.phase,i.doc,
                   a.input_id IS NULL AND json_type(s.doc,'$.tribu_source') IS NOT 'object'
                   AND ((s.channel='conversation' AND json_extract(web.doc,'$.paired_actor')=1)
                     OR (s.channel LIKE 'telegram:%'
                         AND json_extract(tg.payload_json,'$.message.from.id')=s.human_id
                         AND coalesce(json_extract(tg.payload_json,'$.message.from.is_bot'),0)=0)),
                   s.update_id
                 FROM interaction_instructions i
                 JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
                 JOIN sessions t ON t.id=i.session_id AND t.creator_user_id=?2
                 LEFT JOIN interaction_session_authors a ON a.input_id=s.id
                 LEFT JOIN incoming_updates tg ON tg.update_id=s.update_id AND s.channel LIKE 'telegram:%'
                 LEFT JOIN conversation_inputs web ON web.id=s.event_id AND s.channel='conversation'
                    AND web.human_id=s.human_id
                 WHERE i.id=?1",
                params![id, human],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let (phase, doc, paired, update) =
            row.context("No original with this id is retained for the paired human")?;
        let mut instruction: Value = serde_json::from_str(&doc)?;
        if let Some(receipt) = instruction
            .get("owner_retirement")
            .filter(|r| r.is_object())
        {
            anyhow::ensure!(
                phase == "cancelled" && receipt["reason"] == OWNER_RETIRED_UNSENT,
                "Original carries an inconsistent owner retirement receipt"
            );
            return Ok(retirement_result(id, receipt));
        }
        anyhow::ensure!(
            paired,
            "Only a direct paired-human original can be retired by the owner"
        );
        let local = instruction["local_turn"].as_i64();
        let unsent = match phase.as_str() {
            "retained_unsent" => true,
            // A queued original that no execution ever claimed.
            "queued" => local.is_none(),
            _ => false,
        };
        anyhow::ensure!(
            unsent,
            "Original is {phase}; only a known-unsent original can be retired"
        );
        anyhow::ensure!(
            instruction["native_turn"].is_null(),
            "Original has a native turn; it was exposed and cannot be retired"
        );
        if let Some(evidence) = exposure_evidence(&instruction) {
            anyhow::bail!("Original carries exposure evidence ({evidence}); it cannot be retired");
        }
        let receipt: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM native_input_receipts WHERE update_id=?1)",
            [update],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            !receipt,
            "Original has a native input receipt; it cannot be retired"
        );
        let running: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND status='running')",
            [local],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            !running,
            "Original's execution is still running; it cannot be retired"
        );
        let record = json!({
            "reason": OWNER_RETIRED_UNSENT,
            "previous_phase": phase,
            "retired_at": now_string(),
        });
        instruction["phase"] = json!("cancelled");
        instruction["owner_retirement"] = record.clone();
        // Re-check the phase in the write: a concurrent claim leaves no change.
        let changed = tx.execute(
            "UPDATE interaction_instructions SET phase='cancelled',doc=?3
             WHERE id=?1 AND phase=?2",
            params![id, phase, instruction.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "Original changed while it was being retired");
        tx.commit()?;
        Ok(retirement_result(id, &record))
    }

    /// Record one Gateway recovery attempt and schedule the next one. The
    /// receipt is advisory: the instruction phase remains authoritative.
    pub(crate) fn original_delivery_attempt(&self, id: &str, outcome: &str) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        schedule_on(&conn, &format!("{ATTEMPT_PREFIX}{id}"), outcome)
    }

    /// Accepted paired originals whose turn Gateway lost (its own failure
    /// record says the session took the original) and whose reply is not
    /// settled. Reattaching the collector reads the native receipt; it never
    /// submits the original again.
    pub(crate) fn original_reattach_candidates(
        &self,
        human: i64,
        captured_since: &str,
        limit: usize,
    ) -> Result<Vec<(String, SessionKey)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(&format!(
            "SELECT i.id,t.chat_id,t.thread_id
             FROM interaction_instructions i
             JOIN sessions t ON t.id=i.session_id AND t.creator_user_id=?2
             {sources}
             LEFT JOIN bot_state b ON b.key='{REATTACH_PREFIX}'||i.id
             WHERE i.phase='uncertain' AND {paired}
               AND (s.channel LIKE 'telegram:%' OR s.channel='conversation')
               AND julianday(s.created_at)>=julianday(?1)
               AND json_extract(i.doc,'$.target_execution.harness')='claude'
               AND coalesce(json_extract(i.doc,'$.native_input_accepted'),0)=1
               AND json_extract(i.doc,'$.gateway_failure.certainty')='accepted'
               AND json_extract(i.doc,'$.gateway_failure.local_turn')=json_extract(i.doc,'$.local_turn')
               AND NOT EXISTS(SELECT 1 FROM turns r WHERE r.session_id=i.session_id AND r.status='running')
               AND (b.value IS NULL OR julianday(json_extract(b.value,'$.next_at'))<=julianday(?3))
             ORDER BY i.session_id,i.sequence LIMIT ?4",
            sources = super::routing::PAIRED_ORIGINAL_SOURCES,
            paired = super::routing::PAIRED_ORIGINAL,
        ))?;
        let rows = stmt.query_map(
            params![captured_since, human, now_string(), limit as i64],
            |row| Ok((row.get(0)?, SessionKey::new(row.get(1)?, Some(row.get(2)?)))),
        )?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    pub(crate) fn original_reattach_attempt(&self, id: &str, outcome: &str) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        schedule_on(&conn, &format!("{REATTACH_PREFIX}{id}"), outcome)
    }

    /// The automatic delivery of this unsent input stopped (`DELIVERY_STOPPED`).
    pub(crate) fn original_delivery_stopped(&self, id: &str) -> Result<bool> {
        delivery_stopped_on(&self.conn.lock().expect("store mutex poisoned"), id)
    }

    /// When the human wrote an original that is delivered again after a later
    /// message of theirs already ran in the same session; None for any other.
    pub(crate) fn original_overtaken(&self, id: &str, human: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT s.created_at FROM interaction_instructions i
                 JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
                 WHERE i.id=?1 AND (s.channel LIKE 'telegram:%' OR s.channel='conversation')
                   AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=s.id)
                   AND EXISTS(SELECT 1 FROM turns t JOIN bot_state root
                       ON root.key='execution_root:'||t.id AND root.value=json_quote(i.id)
                     WHERE t.session_id=i.session_id AND t.status='failed')
                   AND EXISTS(SELECT 1 FROM interaction_instructions later
                     JOIN interaction_sources x ON x.id=later.input_id
                     WHERE later.session_id=i.session_id AND later.sequence>i.sequence
                       AND later.phase IN ('submitting','steering','accepted','uncertain')
                       AND (x.channel LIKE 'telegram:%' OR x.channel='conversation'))",
                params![id, human],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Gateway's retained account of the last failure of this original.
    pub(crate) fn original_delivery_failure(&self, id: &str, human: i64) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let raw: Option<String> = conn
            .query_row(
                "SELECT json_extract(i.doc,'$.gateway_failure') FROM interaction_instructions i
                 JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
                 WHERE i.id=?1 AND json_type(i.doc,'$.gateway_failure')='object'",
                params![id, human],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|raw| Ok(serde_json::from_str(&raw)?)).transpose()
    }

    /// Record a failure Gateway observed outside a worker outcome (dispatch,
    /// queue or continuation). Certainty comes from the receipts read here.
    pub(crate) fn original_delivery_record_failure(
        &self,
        id: &str,
        human: i64,
        stage: &str,
        detail: &str,
    ) -> Result<Option<Value>> {
        record_failure_on(
            &self.conn.lock().expect("store mutex poisoned"),
            id,
            human,
            stage,
            crate::interaction::delivery_failure::classify(detail),
            detail,
        )
    }

    /// Reception, incorporation and publication receipts of one original.
    /// `next_action` is what Gateway will do; the notice is written from it.
    pub(crate) fn original_delivery_status(
        &self,
        id: &str,
        human: i64,
        cfg: Option<&crate::interaction::InteractionConfig>,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (doc, phase, captured, channel): (String, String, String, String) = conn
            .query_row(
                "SELECT i.doc,i.phase,s.created_at,s.channel FROM interaction_instructions i
                 JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
                 WHERE i.id=?1",
                params![id, human],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?
            .context("Original is not retained for this human")?;
        let instruction: Value = serde_json::from_str(&doc)?;
        let local = instruction["local_turn"].as_i64();
        let accepted = phase == "accepted" || instruction["native_input_accepted"] == true;
        let incorporation = if accepted {
            "verified"
        } else {
            match phase.as_str() {
                "uncertain" => "uncertain",
                "submitting" => "submitting",
                "rejected" => "rejected",
                "cancelled" => "cancelled",
                _ => "pending",
            }
        };
        let publications = publication_receipts_on(&conn, id, local, &instruction)?;
        let publication = publication_state(&publications, accepted);
        let late = self_late_marker(&instruction);
        let next = crate::interaction::delivery_failure::next_action(
            &phase,
            accepted,
            instruction["preparation_failure"].as_str(),
            late,
            publication,
        );
        let paired = conn
            .query_row(
                &format!(
                    "SELECT CASE WHEN {} THEN 1 ELSE 0 END FROM interaction_instructions i {}
                     WHERE i.id=?1",
                    super::routing::PAIRED_ORIGINAL,
                    super::routing::PAIRED_ORIGINAL_SOURCES,
                ),
                params![id, human],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false);
        let next = match next {
            // The loops redeliver paired Telegram and web originals and the
            // late packets, never an input its session already received.
            "gateway_redelivers_automatically" => {
                let received: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM interaction_instructions i
                     JOIN interaction_sources s ON s.id=i.input_id
                     JOIN native_input_receipts r ON r.update_id=s.update_id WHERE i.id=?1)",
                    [id],
                    |row| row.get(0),
                )?;
                if received {
                    "kept_uncertain_never_replayed"
                } else if !(paired || channel == super::late_originals::LATE_CHANNEL) {
                    "retained_without_automatic_delivery"
                } else if cfg.is_some_and(|cfg| !cfg.original_delivery.enabled) {
                    "automatic_delivery_disabled"
                } else if delivery_stopped_on(&conn, id)? {
                    "waits_until_the_session_takes_another_message"
                } else {
                    next
                }
            }
            "held_until_provider_capacity"
            | "kept_uncertain_never_replayed"
            | "recover_native_reply_without_replay" => {
                use super::routed_portable::{QuotaContinuation, quota_continuation_on};
                let continuation = match cfg {
                    Some(cfg) => quota_continuation_on(&conn, cfg, id, human, &self.instance_id)?,
                    None => QuotaContinuation::None,
                };
                let certainty = instruction["gateway_failure"]["certainty"].as_str();
                match continuation {
                    QuotaContinuation::Pending => "continues_after_quota_reset",
                    QuotaContinuation::Done => "continued_after_quota_reset",
                    _ if next != "held_until_provider_capacity" => next,
                    // The action the notice of a rejected input names.
                    _ => match certainty {
                        Some("refused_before_work") => "human_sends_it_again",
                        Some("possibly_submitted") => "kept_uncertain_never_replayed",
                        // Told by its quota notice: nothing continues it.
                        _ if paired && !instruction["subscription_limit"].is_null() => {
                            "human_writes_again_after_quota_reset"
                        }
                        _ => next,
                    },
                }
            }
            next => next,
        };
        let mut status = json!({
            "instruction": id,
            "reception": {"retained": true, "captured_at": captured, "channel": channel},
            "incorporation": {"state": incorporation, "phase": phase, "local_turn": local,
                "native_session": instruction["native_thread"], "native_turn": instruction["native_turn"]},
            "publication": {"state": publication, "receipts": publications},
            "failure": instruction.get("gateway_failure").cloned().unwrap_or(Value::Null),
            "next_action": next,
            "gateway_recovery": attempt_on(&conn, id)?,
            "owner_retirement": instruction.get("owner_retirement").cloned().unwrap_or(Value::Null),
            "collector_recovery": reattach_on(&conn, id)?,
        });
        drop(conn);
        if let Some((kind, at)) = self.original_status(id)? {
            status["supervision"] = json!({"status": kind, "shown_at": at});
        }
        if let Some((reason, at)) = self.silent_settled(human, id)? {
            status["silence_settled"] = json!({"reason": reason, "at": at});
        }
        // An original delivered in a late packet reports that receipt.
        if let Some(late) = self.late_context_status(id)? {
            status["late_context"] = late;
        }
        Ok(status)
    }
}

#[cfg(test)]
#[path = "original_delivery_stopped_tests.rs"]
mod stopped_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{
        ForegroundEngine, InteractionConfig, ReturnRoute, SourceInput, TransportPhase,
    };
    use crate::models::TurnRequest;

    #[test]
    fn retry_delay_doubles_to_ten_minutes_and_never_stops() {
        assert_eq!(retry_delay(1), 15);
        assert_eq!(retry_delay(2), 30);
        assert_eq!(retry_delay(6), 480);
        assert_eq!(retry_delay(7), 600);
        assert_eq!(retry_delay(500), 600);
    }

    #[test]
    fn known_unsent_paired_originals_are_scheduled_in_capture_order() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        assert!(cfg.original_delivery.enabled);
        let (_, worker) = cfg.portable_route(key).unwrap();
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        let before = store.original_delivery_cutoff(None)?;
        // Activation is recorded once; later passes keep the same cutoff.
        assert_eq!(store.original_delivery_cutoff(None)?, before);
        let admit = |update: i64, from: i64| -> Result<crate::interaction::Instruction> {
            let source = SourceInput {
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
                text: format!("Source {update}"),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update,"message_thread_id":7,"from":{"id":from,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":source.text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                [format!("stop_input_epoch:{update}")],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )?;
            drop(conn);
            Ok(store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Claude, &worker.transport.source, false),
                    None,
                )?
                .0)
        };
        let request = |prompt: &str| TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: prompt.into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let retain = |input: &crate::interaction::Instruction, reason: &str| -> Result<()> {
            let (local, _) = store
                .begin_routed_portable(input, &request(&input.text))?
                .unwrap();
            store.finish_routed_portable(
                input,
                local,
                &json!({"phase":"not_submitted","reason":reason}),
                None,
                None,
            )?;
            Ok(())
        };
        let first = admit(41, 100)?;
        retain(&first, "topic_native_session_unavailable")?;
        let second = admit(42, 100)?;
        retain(&second, "console_unit_start_failed")?;
        let missing = admit(43, 100)?;
        retain(&missing, "claude_resume_session_missing")?;
        for input in [&first, &second, &missing] {
            assert_eq!(
                store
                    .interaction_instruction(&input.id, 100)?
                    .unwrap()
                    .phase,
                TransportPhase::RetainedUnsent
            );
        }

        let due = store.original_delivery_candidates(100, &before, None, 16)?;
        let ids: Vec<_> = due.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, [first.id.as_str(), second.id.as_str()]);
        assert!(
            due.iter()
                .all(|c| c.telegram && c.claude && c.target == key && c.attempts == 0)
        );
        // Originals captured before the cutoff are left to explicit recovery.
        let later = (Utc::now() + Duration::hours(1)).to_rfc3339();
        assert!(
            store
                .original_delivery_candidates(100, &later, None, 16)?
                .is_empty()
        );
        assert!(
            store
                .original_delivery_candidates(101, &before, None, 16)?
                .is_empty()
        );

        // A failed attempt schedules the next one instead of spinning.
        let receipt =
            store.original_delivery_attempt(&first.id, "waiting_for_receiver:retained_unsent")?;
        assert_eq!(receipt["attempts"], 1);
        let due = store.original_delivery_candidates(100, &before, None, 16)?;
        assert_eq!(
            due.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            [second.id.as_str()]
        );
        let receipt = store.original_delivery_attempt(&first.id, "receiver_unavailable")?;
        assert_eq!(receipt["attempts"], 2);
        assert_eq!(
            receipt["first_at"],
            json!(receipt["first_at"].as_str().unwrap())
        );
        store.conn.lock().unwrap().execute(
            "UPDATE bot_state SET value=json_set(value,'$.next_at',?2) WHERE key=?1",
            params![
                format!("{ATTEMPT_PREFIX}{}", first.id),
                (Utc::now() - Duration::seconds(1)).to_rfc3339()
            ],
        )?;
        let due = store.original_delivery_candidates(100, &before, None, 16)?;
        assert_eq!(due[0].id, first.id);
        assert_eq!(due[0].attempts, 2);

        // An original whose native exposure was observed is never selected.
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id=?1",
            [&second.id],
        )?;
        assert!(
            store
                .original_delivery_candidates(100, &before, None, 16)?
                .iter()
                .all(|c| c.id != second.id)
        );

        // Three stages remain separately visible.
        let status = store.original_delivery_status(&first.id, 100, None)?;
        assert_eq!(status["reception"]["retained"], true);
        assert_eq!(status["incorporation"]["state"], "pending");
        assert_eq!(status["publication"]["state"], "not_started");
        assert_eq!(status["gateway_recovery"]["attempts"], 2);
        assert!(
            store
                .original_delivery_status(&first.id, 101, None)
                .is_err()
        );

        // A conversation requeue never selects a Telegram original.
        assert!(!store.original_delivery_requeue_conversation(&first.id, 100)?);
        Ok(())
    }

    pub(super) fn fixture_store() -> Result<(tempfile::NamedTempFile, Store, SessionKey, i64)> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?.id;
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        Ok((file, store, key, session))
    }

    /// `count` copies of the row `o` that `from` selects, with every column the
    /// schema has today; `set` gives a column its SQL, over `o` and `k` (1..).
    pub(super) fn copies(
        conn: &Connection,
        table: &str,
        from: &str,
        count: i64,
        set: &[(&str, &str)],
    ) -> Result<()> {
        let columns = conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let values = columns
            .iter()
            .map(|name| {
                set.iter()
                    .find(|(column, _)| column == name)
                    .map_or(format!("o.\"{name}\""), |(_, value)| value.to_string())
            })
            .collect::<Vec<_>>();
        let copied = conn.execute(
            &format!(
                "WITH RECURSIVE n(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM n WHERE k<{count})
                 INSERT INTO {table}(\"{}\") SELECT {} FROM n JOIN {table} o ON {from}",
                columns.join("\",\""),
                values.join(",")
            ),
            [],
        )?;
        anyhow::ensure!(copied as i64 == count, "{table}: {copied}");
        Ok(())
    }

    /// Admit a paired Telegram original and open its routed attempt.
    pub(super) fn routed_original(
        store: &Store,
        key: SessionKey,
        session: i64,
        update: i64,
    ) -> Result<(crate::interaction::Instruction, i64)> {
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        let (_, worker) = cfg.portable_route(key).unwrap();
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: update.to_string(),
            update_id: Some(update),
            human_id: 100,
            target_sessions: vec![session],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(update),
            },
            text: format!("Source {update}"),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let raw = json!({"update_id":update,"direct_human_text":true,"message":{
            "date":0,"message_id":update,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":source.text}});
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                [format!("stop_input_epoch:{update}")],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )?;
        }
        let input = store
            .interaction_admit_portable_topic(
                &source,
                key,
                (ForegroundEngine::Claude, &worker.transport.source, false),
                None,
            )?
            .0;
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: input.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store.begin_routed_portable(&input, &request)?.unwrap();
        let input = store.interaction_instruction(&input.id, 100)?.unwrap();
        Ok((input, local))
    }

    /// Fault injection at the native write: Gateway fails before the write,
    /// after a possible write with its acknowledgement lost, and after an
    /// observed acceptance. Each keeps the original, never replays an
    /// exposed one, and only the repairable cases enter automatic recovery.
    #[test]
    fn gateway_failure_before_and_after_the_native_write_keeps_certainty_and_recovery() -> Result<()>
    {
        use crate::interaction::delivery_failure;
        let (_file, store, key, session) = fixture_store()?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let failed = |input: &crate::interaction::Instruction, local: i64| -> Result<()> {
            let error = anyhow!("Claude worker process exited before its outcome");
            store.finish_routed_portable(
                input,
                local,
                &delivery_failure::outcome("routed_turn", &error),
                None,
                None,
            )?;
            Ok(())
        };
        let expose = |id: &str, accepted: bool| -> Result<()> {
            store.conn.lock().unwrap().execute(
                "UPDATE interaction_instructions SET phase='submitting',
                   doc=json_set(doc,'$.native_input_accepted',json(?2),'$.native_thread','native-1')
                 WHERE id=?1",
                params![id, if accepted { "true" } else { "false" }],
            )?;
            Ok(())
        };

        // Before the native write: known unsent, redelivered automatically.
        let (before, local) = routed_original(&store, key, session, 51)?;
        failed(&before, local)?;
        let status = store.original_delivery_status(&before.id, 100, None)?;
        assert_eq!(status["incorporation"]["phase"], "retained_unsent");
        assert_eq!(status["failure"]["stage"], "preparation");
        assert_eq!(status["failure"]["certainty"], "not_submitted");
        assert_eq!(status["failure"]["cause"], "worker_process");
        assert_eq!(status["failure"]["local_turn"], local);
        assert_eq!(status["next_action"], "gateway_redelivers_automatically");
        assert!(
            store
                .original_delivery_candidates(100, &cutoff, None, 16)?
                .iter()
                .any(|c| c.id == before.id)
        );

        // After a possible write whose acknowledgement was lost: uncertain,
        // never selected for redelivery or for collector reattachment.
        let (lost, local) = routed_original(&store, key, session, 52)?;
        expose(&lost.id, false)?;
        let lost = store.interaction_instruction(&lost.id, 100)?.unwrap();
        failed(&lost, local)?;
        let status = store.original_delivery_status(&lost.id, 100, None)?;
        assert_eq!(status["incorporation"]["phase"], "uncertain");
        assert_eq!(status["failure"]["stage"], "native_submission");
        assert_eq!(status["failure"]["certainty"], "possibly_submitted");
        assert_eq!(status["next_action"], "kept_uncertain_never_replayed");
        assert_eq!(status["publication"]["state"], "not_started");

        // After an observed acceptance: the collector is reattached by
        // reading the native receipt, on its own retry schedule.
        let (taken, local) = routed_original(&store, key, session, 53)?;
        expose(&taken.id, true)?;
        let taken = store.interaction_instruction(&taken.id, 100)?.unwrap();
        failed(&taken, local)?;
        let status = store.original_delivery_status(&taken.id, 100, None)?;
        assert_eq!(status["failure"]["stage"], "native_turn");
        assert_eq!(status["failure"]["certainty"], "accepted");
        assert_eq!(status["next_action"], "recover_native_reply_without_replay");
        assert_eq!(status["publication"]["state"], "pending");

        let due = store.original_delivery_candidates(100, &cutoff, None, 16)?;
        assert!(due.iter().all(|c| c.id != lost.id && c.id != taken.id));
        let reattach = store.original_reattach_candidates(100, &cutoff, 16)?;
        assert_eq!(
            reattach
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            [taken.id.as_str()]
        );
        let receipt = store.original_reattach_attempt(&taken.id, "no_terminal_receipt")?;
        assert_eq!(receipt["attempts"], 1);
        assert!(
            store
                .original_reattach_candidates(100, &cutoff, 16)?
                .is_empty()
        );
        assert_eq!(
            store.original_delivery_status(&taken.id, 100, None)?["collector_recovery"]["outcome"],
            "no_terminal_receipt"
        );

        // A failure observed outside a worker outcome reads the same receipts.
        let record = store
            .original_delivery_record_failure(
                &lost.id,
                100,
                "dispatch",
                "continuation unavailable",
            )?
            .unwrap();
        assert_eq!(record["certainty"], "possibly_submitted");
        assert_eq!(record["stage"], "dispatch");

        // A known-unsent session result is not on the automatic path; its
        // status says so instead of promising a redelivery.
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_sources SET channel='local-session-result'
             WHERE id=(SELECT input_id FROM interaction_instructions WHERE id=?1)",
            [&before.id],
        )?;
        assert_eq!(
            store.original_delivery_status(&before.id, 100, None)?["next_action"],
            "retained_without_automatic_delivery"
        );
        Ok(())
    }

    /// A worker that ended after the commit and before the write (#1921): the
    /// original is unsent, is redelivered in the session it had, and starts
    /// again. Where something speaks of exposure it never is.
    #[test]
    fn a_committed_original_its_worker_never_wrote_is_delivered_again() -> Result<()> {
        for reason in [
            "gateway_submission_not_recorded",
            "console_draft_not_submitted",
        ] {
            for (earlier, exposure, resident, phase, certainty, action) in [
                (
                    true,
                    "",
                    true,
                    "retained_unsent",
                    "not_submitted",
                    "gateway_redelivers_automatically",
                ),
                // The first turn of its session.
                (
                    false,
                    "",
                    true,
                    "retained_unsent",
                    "not_submitted",
                    "gateway_redelivers_automatically",
                ),
                (
                    true,
                    "receipt",
                    true,
                    "rejected",
                    "possibly_submitted",
                    "kept_uncertain_never_replayed",
                ),
                (
                    true,
                    "receipt",
                    false,
                    "rejected",
                    "possibly_submitted",
                    "kept_uncertain_never_replayed",
                ),
                (
                    true,
                    "correction",
                    true,
                    "rejected",
                    "possibly_submitted",
                    "kept_uncertain_never_replayed",
                ),
                (
                    true,
                    "correction",
                    false,
                    "rejected",
                    "possibly_submitted",
                    "kept_uncertain_never_replayed",
                ),
                (
                    true,
                    "accepted",
                    true,
                    "uncertain",
                    "accepted",
                    "recover_native_reply_without_replay",
                ),
                // No attempt and no exposure: only the person can send it again.
                (
                    true,
                    "",
                    false,
                    "rejected",
                    "refused_before_work",
                    "human_sends_it_again",
                ),
            ] {
                let case = format!("{reason} {earlier} {exposure:?} {resident}");
                let (_file, store, key, session) = fixture_store()?;
                let cutoff = store.original_delivery_cutoff(None)?;
                let run = |id: &str, local: i64, resident: bool, accepted: bool| -> Result<()> {
                    let conn = store.conn.lock().unwrap();
                    conn.execute(
                        "UPDATE turns SET native_thread_id='native-1',execution_native_scope='scope',resident_attempt=?2 WHERE id=?1",
                        params![local, resident.then(|| format!("attempt-{local}"))],
                    )?;
                    conn.execute(
                        "UPDATE interaction_instructions SET phase='submitting',
                           doc=json_set(doc,'$.phase','submitting','$.native_input_accepted',json(?2),'$.native_thread','native-1')
                         WHERE id=?1",
                        params![id, if accepted { "true" } else { "false" }],
                    )?;
                    Ok(())
                };
                if earlier {
                    let (first, local) = routed_original(&store, key, session, 61)?;
                    run(&first.id, local, true, true)?;
                    let conn = store.conn.lock().unwrap();
                    conn.execute(
                        "UPDATE turns SET status='completed',completed_at=?2 WHERE id=?1",
                        params![local, now_string()],
                    )?;
                    conn.execute("UPDATE sessions SET busy=0 WHERE id=?1", [session])?;
                    conn.execute(
                        "UPDATE interaction_instructions SET phase='accepted',
                           doc=json_set(doc,'$.phase','accepted','$.native_turn','n-1') WHERE id=?1",
                        [&first.id],
                    )?;
                }
                let (input, local) = routed_original(&store, key, session, 62)?;
                run(&input.id, local, resident, exposure == "accepted")?;
                if exposure == "receipt" {
                    store.conn.lock().unwrap().execute(
                        "INSERT INTO native_input_receipts(update_id,native_thread,native_turn,observed_at) VALUES(62,'native-1','n-2',?1)",
                        [now_string()],
                    )?;
                }
                if exposure == "correction" {
                    let conn = store.conn.lock().unwrap();
                    conn.execute(
                        "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                         VALUES('steer',100,'telegram:123','63',100,7,'{}',?1)",
                        [now_string()],
                    )?;
                    conn.execute(
                        "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                         SELECT 'steer','steer',session_id,sequence+1000,'accepted',
                                json_object('local_turn',?2),instance_id
                         FROM interaction_instructions WHERE id=?1",
                        params![input.id, local],
                    )?;
                }
                let input = store.interaction_instruction(&input.id, 100)?.unwrap();
                store.finish_routed_portable(
                    &input,
                    local,
                    &json!({"phase":"not_submitted","reason":reason,"sessionId":"native-1"}),
                    None,
                    None,
                )?;
                for later in [false, true] {
                    let case = format!("{case} later={later}");
                    // A later failure of the same turn (a read after the commit)
                    // is recorded over the worker's: it knows nothing new.
                    let returned = later.then(|| {
                        store.original_delivery_record_failure(
                            &input.id,
                            100,
                            "dispatch",
                            "disk I/O error",
                        )
                    });
                    let status = store.original_delivery_status(&input.id, 100, None)?;
                    if let Some(returned) = returned {
                        assert_eq!(returned?.unwrap(), status["failure"], "{case}");
                        assert_eq!(status["failure"]["stage"], "dispatch", "{case}");
                    }
                    assert_eq!(status["incorporation"]["phase"], phase, "{case}");
                    assert_eq!(status["failure"]["certainty"], certainty, "{case}");
                    assert_eq!(status["failure"]["local_turn"], local, "{case}");
                    assert_eq!(status["next_action"], action, "{case}");
                    // The notice written from this record. Whoever may have been
                    // heard is never asked to send the message again.
                    let told = |spanish: bool| {
                        crate::interaction::delivery_failure::human_text(
                            spanish,
                            "Design",
                            crate::interaction::delivery_failure::notice_kind(
                                status["next_action"].as_str().unwrap(),
                                status["failure"]["certainty"].as_str().unwrap(),
                            ),
                            status["failure"]["cause"].as_str(),
                            None,
                        )
                    };
                    let (es, en) = (told(true), told(false));
                    let again = action == "human_sends_it_again";
                    assert_eq!(es.contains("que lo envíes de nuevo"), again, "{case}: {es}");
                    assert_eq!(en.contains("Please send it again"), again, "{case}: {en}");
                    let exposed = matches!(certainty, "possibly_submitted" | "accepted");
                    assert_eq!(
                        es.contains("no llegó a la sesión"),
                        !exposed,
                        "{case}: {es}"
                    );
                    assert_eq!(
                        es.contains("No lo reenvío para no duplicar"),
                        exposed,
                        "{case}: {es}"
                    );
                    assert_eq!(
                        en.contains("not resent, to avoid duplicate"),
                        exposed,
                        "{case}: {en}"
                    );
                }
                let due = store.original_delivery_candidates(100, &cutoff, None, 16)?;
                assert_eq!(
                    due.iter().any(|c| c.id == input.id),
                    phase == "retained_unsent",
                    "{case}"
                );
                assert_eq!(
                    store.interaction_recover_telegram_owner(&input.id, 100)?,
                    phase == "retained_unsent",
                    "{case}"
                );
                if phase == "retained_unsent" {
                    let again = store.interaction_instruction(&input.id, 100)?.unwrap();
                    assert_eq!(again.phase, TransportPhase::Queued);
                    assert_eq!(
                        again.recovered_claude_session.as_deref(),
                        earlier.then_some("native-1"),
                        "{case}"
                    );
                    let request = TurnRequest {
                        session_key: key,
                        from_user_id: 100,
                        prompt: again.text.clone(),
                        runtime_instructions: None,
                        attachments: vec![],
                        review_mode: None,
                        override_search_mode: None,
                    };
                    let (next, _) = store.begin_routed_portable(&again, &request)?.unwrap();
                    assert!(next > local, "{case}");
                }
            }
        }
        Ok(())
    }

    /// The refusal repeats: after six in a row no path tries again, live or
    /// late, and the status says so. A turn that completes frees it, and the
    /// original then says when it was written, as a later message ran before it.
    #[test]
    fn repeated_refusals_end_and_a_later_message_brings_the_original_back() -> Result<()> {
        let (_file, store, key, session) = fixture_store()?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let write = |id: &str, local: i64, accepted: bool| -> Result<()> {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET native_thread_id='native-1',execution_native_scope='scope',resident_attempt=?2 WHERE id=?1",
                params![local, format!("attempt-{local}")],
            )?;
            conn.execute(
                "UPDATE interaction_instructions SET phase='submitting',
                   doc=json_set(doc,'$.phase','submitting','$.native_input_accepted',json(?2),'$.native_thread','native-1')
                 WHERE id=?1",
                params![id, if accepted { "true" } else { "false" }],
            )?;
            Ok(())
        };
        let candidate = |id: &str| -> Result<bool> {
            Ok(store
                .original_delivery_candidates(100, &cutoff, None, 16)?
                .iter()
                .any(|c| c.id == id))
        };
        let later = "2100-01-01T00:00:00+00:00";
        let window = super::super::LateWindow {
            since: None,
            before: later,
        };
        let (first, mut local) = routed_original(&store, key, session, 71)?;
        for attempt in 1..=6 {
            write(&first.id, local, false)?;
            let input = store.interaction_instruction(&first.id, 100)?.unwrap();
            store.finish_routed_portable(
                &input,
                local,
                &json!({"phase":"not_submitted","reason":"gateway_submission_not_recorded"}),
                None,
                None,
            )?;
            let stopped = attempt == 6;
            assert_eq!(
                store.original_delivery_stopped(&first.id)?,
                stopped,
                "{attempt}"
            );
            assert_eq!(candidate(&first.id)?, !stopped, "{attempt}");
            assert_eq!(
                store.late_original_sessions(100, window)?.is_empty(),
                stopped,
                "{attempt}"
            );
            assert_eq!(store.original_overtaken(&first.id, 100)?, None);
            if !stopped {
                assert!(store.interaction_recover_telegram_owner(&first.id, 100)?);
                let again = store.interaction_instruction(&first.id, 100)?.unwrap();
                let request = TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: again.text.clone(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                };
                local = store.begin_routed_portable(&again, &request)?.unwrap().0;
            }
        }
        let status = store.original_delivery_status(&first.id, 100, None)?;
        assert_eq!(
            status["next_action"],
            "waits_until_the_session_takes_another_message"
        );

        let (second, local) = routed_original(&store, key, session, 72)?;
        assert_eq!(store.original_overtaken(&second.id, 100)?, None);
        write(&second.id, local, true)?;
        assert!(store.original_overtaken(&first.id, 100)?.is_some());
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET status='completed',completed_at=?2 WHERE id=?1",
                params![local, now_string()],
            )?;
            conn.execute(
                "UPDATE interaction_instructions SET phase='accepted',
                   doc=json_set(doc,'$.phase','accepted','$.native_turn','n-1') WHERE id=?1",
                [&second.id],
            )?;
            conn.execute("UPDATE sessions SET busy=0 WHERE id=?1", [session])?;
        }
        assert!(!store.original_delivery_stopped(&first.id)?);
        assert!(candidate(&first.id)?);
        assert_eq!(store.late_original_sessions(100, window)?.len(), 1);
        assert_eq!(store.original_overtaken(&second.id, 100)?, None);
        assert!(store.interaction_recover_telegram_owner(&first.id, 100)?);
        Ok(())
    }

    /// The delivery loop asks for every retained original with the store
    /// locked, and nothing else of the Gateway runs meanwhile. This store has
    /// the size of a lived-in one: a session of 8000 turns, 440 retained
    /// originals and 36000 state rows. A query that reads the turns of the
    /// session for each original takes minutes here; it is cut and fails.
    #[test]
    fn the_delivery_queries_stay_fast_in_a_store_of_real_size() -> Result<()> {
        const RETAINED: i64 = 440;
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
        let (_file, store, key, session) = fixture_store()?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let (seed, local) = routed_original(&store, key, session, 91)?;
        store.finish_routed_portable(
            &seed,
            local,
            &json!({"phase":"not_submitted","reason":"gateway_submission_not_recorded"}),
            None,
            None,
        )?;
        let interrupt = {
            let mut conn = store.conn.lock().unwrap();
            let tx = conn.transaction()?;
            copies(
                &tx,
                "turns",
                &format!("o.id={local}"),
                8000,
                &[
                    ("id", "o.id+k"),
                    ("status", "'completed'"),
                    ("resident_attempt", "NULL"),
                ],
            )?;
            copies(
                &tx,
                "incoming_updates",
                "o.update_id=91",
                RETAINED - 1,
                &[("update_id", "1000+k")],
            )?;
            copies(
                &tx,
                "interaction_sources",
                &format!(
                    "o.id=(SELECT input_id FROM interaction_instructions WHERE id='{}')",
                    seed.id
                ),
                RETAINED - 1,
                &[
                    ("id", "'source-'||k"),
                    ("event_id", "CAST(1000+k AS TEXT)"),
                    ("update_id", "1000+k"),
                ],
            )?;
            copies(
                &tx,
                "interaction_instructions",
                &format!("o.id='{}'", seed.id),
                RETAINED - 1,
                &[
                    ("id", "'instruction-'||k"),
                    ("input_id", "'source-'||k"),
                    ("sequence", "o.sequence+k"),
                ],
            )?;
            // One original was refused six times after the last completed turn,
            // another one before it; the other failures have other reasons.
            tx.execute_batch(&format!(
                "WITH RECURSIVE n(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM n WHERE k<36000)
                 INSERT OR IGNORE INTO bot_state(key,value)
                 SELECT 'execution_root:'||(200000+k),json_quote('other-'||k) FROM n;
                 INSERT OR REPLACE INTO turn_failure_reasons(turn_id,reason)
                 SELECT id,'native_failure_receipt_missing' FROM turns WHERE id>{local} AND id<={local}+600;
                 UPDATE turns SET status='failed' WHERE id>{local}+7994 OR id BETWEEN {local}+1 AND {local}+6;
                 INSERT OR REPLACE INTO turn_failure_reasons(turn_id,reason)
                 SELECT id,'gateway_submission_not_recorded' FROM turns WHERE status='failed' AND id>{local};
                 INSERT OR REPLACE INTO bot_state(key,value)
                 SELECT 'execution_root:'||id,json_quote(CASE WHEN id>{local}+6 THEN 'instruction-1' ELSE 'instruction-2' END)
                 FROM turns WHERE status='failed' AND id>{local};"
            ))?;
            tx.commit()?;
            conn.get_interrupt_handle()
        };
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let watch = std::thread::spawn(move || {
            // Every query after the limit is cut as well.
            let mut left = LIMIT;
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(left) {
                interrupt.interrupt();
                left = std::time::Duration::from_millis(50);
            }
        });
        let window = super::super::LateWindow {
            since: None,
            before: "2100-01-01T00:00:00+00:00",
        };
        let asked = (|| -> Result<_> {
            Ok((
                store.original_delivery_candidates(100, &cutoff, None, 1000)?,
                store.late_original_sessions(100, window)?,
                store.late_originals(100, session, window)?.len(),
                store.late_packets_unsent(100)?.len(),
                store.original_delivery_stopped("instruction-1")?,
                store.original_delivery_stopped("instruction-2")?,
            ))
        })();
        drop(done);
        watch.join().unwrap();
        let (due, sessions, late, packets, stopped, freed) =
            asked.map_err(|error| error.context(format!("not finished in {LIMIT:?}")))?;
        assert_eq!(due.len() as i64, RETAINED - 1);
        assert!(due.iter().all(|c| c.id != "instruction-1"));
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].originals, RETAINED - 1);
        assert_eq!(late as i64, RETAINED - 1);
        assert_eq!(packets, 0);
        assert!(stopped && !freed);
        Ok(())
    }

    /// Publication proof belongs to one original and needs every part: an
    /// echo, a notice, another original's reply, a different native turn, a
    /// partial answer or a lost acknowledgement never close the delivery.
    #[test]
    fn publication_proof_is_per_original_and_needs_every_acknowledged_part() -> Result<()> {
        let (_file, store, key, session) = fixture_store()?;
        let (first, local) = routed_original(&store, key, session, 61)?;
        let (other, _) = routed_original(&store, key, session, 62)?;
        let conn = || store.conn.lock().unwrap();
        conn().execute(
            "UPDATE interaction_instructions SET phase='accepted',
               doc=json_set(doc,'$.native_input_accepted',json('true'),'$.native_thread','native-1','$.native_turn','turn-1')
             WHERE id=?1",
            [&first.id],
        )?;
        let state = || -> Result<String> {
            Ok(
                store.original_delivery_status(&first.id, 100, None)?["publication"]["state"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        };
        assert_eq!(state()?, "pending");
        let publication = |kind: &str, source: &str, phase: &str, parts: &[&str]| -> Result<i64> {
            let conn = conn();
            conn.execute(
                "INSERT INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
                 VALUES(?1,?2,100,?3,?4,'body',?5,'')",
                params![local, session, kind, source, phase],
            )?;
            let id = conn.last_insert_rowid();
            for (part, phase) in parts.iter().enumerate() {
                conn.execute(
                    "INSERT INTO topic_publication_parts VALUES(?1,?2,'part',?3,?4)",
                    params![
                        id,
                        part as i64,
                        phase,
                        (*phase == "sent").then_some(900 + part as i64)
                    ],
                )?;
            }
            Ok(id)
        };
        // The echoed input and a notice are receipts, not an answer.
        publication("input", &first.id, "sent", &["sent"])?;
        publication("notice", "collector:1", "sent", &["sent"])?;
        // Another original's reply in the same local turn.
        conn().execute(
            "INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body,claim)
             VALUES('result-other',?1,'native-1','turn-1','item-other','other answer',NULL)",
            [local],
        )?;
        conn().execute(
            "INSERT INTO interaction_deliveries(id,result_id,request_id,human_id,phase,doc,message_id,instance_id)
             VALUES('delivery-other','result-other',?1,100,'delivered','{}',700,'')",
            [&other.id],
        )?;
        assert_eq!(state()?, "pending");

        // A multipart answer with only its first part acknowledged.
        let native = json!(["native-1", "turn-1", "item-1"]).to_string();
        let answer = publication("native", &native, "ready", &["sent", "ready"])?;
        assert_eq!(state()?, "partial");
        // The second part's acknowledgement is lost.
        conn().execute(
            "UPDATE topic_publication_parts SET phase='uncertain' WHERE publication=?1 AND part=1",
            [answer],
        )?;
        conn().execute(
            "UPDATE topic_publications SET phase='uncertain' WHERE id=?1",
            [answer],
        )?;
        let status = store.original_delivery_status(&first.id, 100, None)?;
        assert_eq!(status["publication"]["state"], "uncertain");
        assert_eq!(status["next_action"], "publication_uncertain_not_repeated");
        // A complete answer of another native turn proves nothing here.
        let elsewhere = json!(["native-1", "turn-2", "item-9"]).to_string();
        publication("native", &elsewhere, "sent", &["sent", "sent"])?;
        assert_eq!(state()?, "uncertain");

        // This original's own reply with every part acknowledged.
        conn().execute(
            "INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body,claim)
             VALUES('result-first',?1,'native-1','turn-1','item-first','answer',NULL)",
            [local],
        )?;
        conn().execute(
            "INSERT INTO interaction_deliveries(id,result_id,request_id,human_id,phase,doc,message_id,instance_id)
             VALUES('delivery-first','result-first',?1,100,'uncertain','{}',NULL,'')",
            [&first.id],
        )?;
        conn().execute(
            "INSERT INTO interaction_delivery_parts VALUES('delivery-first',0,'a',801),('delivery-first',1,'b',NULL)",
            [],
        )?;
        assert_eq!(state()?, "uncertain");
        conn().execute(
            "UPDATE interaction_delivery_parts SET message_id=802 WHERE delivery_id='delivery-first' AND part=1",
            [],
        )?;
        conn().execute(
            "UPDATE interaction_deliveries SET phase='delivered',message_id=802 WHERE id='delivery-first'",
            [],
        )?;
        let status = store.original_delivery_status(&first.id, 100, None)?;
        assert_eq!(status["publication"]["state"], "published", "{status}");
        assert_eq!(status["next_action"], "none");
        let reply = status["publication"]["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["surface"] == "reply")
            .unwrap()
            .clone();
        assert_eq!(reply["delivery"], "delivery-first");
        assert_eq!(
            (
                reply["parts"].as_i64(),
                reply["acknowledged_parts"].as_i64()
            ),
            (Some(2), Some(2))
        );
        // The other original is not proven by the first one's reply either.
        assert_ne!(
            store.original_delivery_status(&other.id, 100, None)?["publication"]["state"],
            "published"
        );
        Ok(())
    }

    /// The owner retires a held, never-exposed original: it leaves every
    /// delivery path, keeps its source and history, and a repeat returns the
    /// same receipt. Exposed, uncertain, foreign or unknown originals are
    /// refused without change.
    #[test]
    fn owner_retires_only_a_never_exposed_original_and_no_path_delivers_it() -> Result<()> {
        use super::super::late_originals::LateWindow;
        use crate::interaction::delivery_failure;
        let (_file, store, key, session) = fixture_store()?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let later = (Utc::now() + Duration::hours(1)).to_rfc3339();
        let late = LateWindow {
            since: None,
            before: &later,
        };
        let phase = |id: &str| -> Result<String> {
            Ok(store.conn.lock().unwrap().query_row(
                "SELECT phase FROM interaction_instructions WHERE id=?1",
                [id],
                |row| row.get(0),
            )?)
        };

        // A routed original the worker reported unsent with its context unavailable.
        let (held, local) = routed_original(&store, key, session, 71)?;
        store.finish_routed_portable(
            &held,
            local,
            &json!({"phase":"not_submitted","contextUnavailable":true}),
            None,
            None,
        )?;
        let current = store.interaction_instruction(&held.id, 100)?.unwrap();
        assert_eq!(current.phase, TransportPhase::RetainedUnsent);
        assert!(current.context_unavailable);
        assert!(
            store
                .original_delivery_candidates(100, &cutoff, None, 16)?
                .iter()
                .any(|c| c.id == held.id)
        );
        assert!(
            store
                .late_originals(100, session, late)?
                .iter()
                .any(|o| o.id == held.id)
        );

        // Another human and an unknown id are refused without change.
        assert!(store.original_owner_retire_unsent(&held.id, 101).is_err());
        let unknown = uuid::Uuid::now_v7().to_string();
        assert!(store.original_owner_retire_unsent(&unknown, 100).is_err());
        assert_eq!(phase(&held.id)?, "retained_unsent");

        let retired = store.original_owner_retire_unsent(&held.id, 100)?;
        assert_eq!(retired["instruction"], held.id);
        assert_eq!(retired["previous_phase"], "retained_unsent");
        assert_eq!(retired["phase"], "cancelled");
        assert_eq!(retired["reason"], OWNER_RETIRED_UNSENT);
        assert_eq!(phase(&held.id)?, "cancelled");
        // Idempotent: the same receipt, no further change.
        assert_eq!(store.original_owner_retire_unsent(&held.id, 100)?, retired);

        // No delivery path selects it afterwards.
        assert!(
            store
                .original_delivery_candidates(100, &cutoff, None, 16)?
                .iter()
                .all(|c| c.id != held.id)
        );
        assert!(store.late_original_sessions(100, late)?.is_empty());
        assert!(store.late_originals(100, session, late)?.is_empty());
        assert!(!store.original_delivery_requeue_conversation(&held.id, 100)?);
        assert!(!store.interaction_recover(&held.id, 100, None)?);
        // Its retained text, source and receipt stay readable.
        let kept = store.interaction_instruction(&held.id, 100)?.unwrap();
        assert_eq!(kept.text, held.text);
        assert_eq!(
            kept.owner_retirement.as_ref().unwrap()["reason"],
            OWNER_RETIRED_UNSENT
        );
        let status = store.original_delivery_status(&held.id, 100, None)?;
        assert_eq!(status["reception"]["retained"], true);
        assert_eq!(status["incorporation"]["state"], "cancelled");
        assert_eq!(status["next_action"], "none");
        assert_eq!(
            status["owner_retirement"]["previous_phase"],
            "retained_unsent"
        );

        // Accepted: refused.
        let (accepted, _) = routed_original(&store, key, session, 72)?;
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET phase='accepted',
               doc=json_set(doc,'$.native_input_accepted',json('true'),'$.native_thread','native-1','$.native_turn','turn-1')
             WHERE id=?1",
            [&accepted.id],
        )?;
        assert!(
            store
                .original_owner_retire_unsent(&accepted.id, 100)
                .is_err()
        );
        assert_eq!(phase(&accepted.id)?, "accepted");

        // Possibly submitted (uncertain after a lost acknowledgement): refused.
        let (lost, local) = routed_original(&store, key, session, 73)?;
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET phase='submitting',
               doc=json_set(doc,'$.native_thread','native-1') WHERE id=?1",
            [&lost.id],
        )?;
        let lost = store.interaction_instruction(&lost.id, 100)?.unwrap();
        store.finish_routed_portable(
            &lost,
            local,
            &delivery_failure::outcome("routed_turn", &anyhow!("worker exited")),
            None,
            None,
        )?;
        assert_eq!(phase(&lost.id)?, "uncertain");
        assert!(store.original_owner_retire_unsent(&lost.id, 100).is_err());
        assert_eq!(phase(&lost.id)?, "uncertain");

        // Retained but carrying acceptance evidence: refused.
        let (marked, local) = routed_original(&store, key, session, 74)?;
        store.finish_routed_portable(
            &marked,
            local,
            &json!({"phase":"not_submitted","reason":"console_unit_start_failed"}),
            None,
            None,
        )?;
        assert_eq!(phase(&marked.id)?, "retained_unsent");
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id=?1",
            [&marked.id],
        )?;
        assert!(store.original_owner_retire_unsent(&marked.id, 100).is_err());
        assert_eq!(phase(&marked.id)?, "retained_unsent");
        Ok(())
    }

    /// The move's closing act (scripts/continuity_close.py, #1883) writes the
    /// owner retirement form on a kept-unsent original. This engine's own
    /// reader and every path of it treat the closed row as finished, unsent
    /// and not retried, also after the store is opened again (a restart), and
    /// a reader listing the topic's instructions reads it. The act is run as
    /// the operator runs it, on this store file, under a flag store whose
    /// handover is at `writer_yielded`.
    #[test]
    fn the_moves_closing_act_leaves_a_row_this_engine_reads_and_never_runs() -> Result<()> {
        use super::super::late_originals::LateWindow;
        use sha2::{Digest, Sha256};
        let (file, store, key, session) = fixture_store()?;
        let cutoff = store.original_delivery_cutoff(None)?;
        let later = (Utc::now() + Duration::hours(1)).to_rfc3339();
        let late = || LateWindow {
            since: None,
            before: &later,
        };
        let (held, local) = routed_original(&store, key, session, 81)?;
        store.finish_routed_portable(
            &held,
            local,
            &json!({"phase":"not_submitted","contextUnavailable":true}),
            None,
            None,
        )?;
        // Also the carrier of a late packet (as Wiggle's packet is): due for
        // redelivery until the act closes it.
        store.conn.lock().unwrap().execute(
            "INSERT INTO late_original_packets(id,human_id,session_id,instruction,originals,mode,created_at)
             VALUES('p1',100,?1,?2,'[]','m','t')",
            params![session, held.id],
        )?;
        assert!(
            store
                .late_packets_unsent(100)?
                .iter()
                .any(|(id, _)| *id == held.id)
        );
        let (doc, phase): (String, String) = store.conn.lock().unwrap().query_row(
            "SELECT doc, phase FROM interaction_instructions WHERE id=?1",
            [&held.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(phase, "retained_unsent");
        assert!(
            store
                .original_delivery_candidates(100, &cutoff, None, 16)?
                .iter()
                .any(|c| c.id == held.id)
        );

        let dir = tempfile::tempdir()?;
        let flag = dir.path().join("flag.sqlite");
        drop(daimon_engine_flag::FlagStore::open(&flag)?);
        rusqlite::Connection::open(&flag)?.execute(
            "INSERT INTO handovers(id,conversation,from_engine,to_engine,expected_revision,step,lease_until,started_at)
             VALUES('h1','100:7','old','new',0,'writer_yielded',?1,0)",
            [i64::MAX],
        )?;
        let pending = dir.path().join("pending.json");
        std::fs::write(
            &pending,
            json!({"key":"100:7","chat":100,"thread":7,"pending":[{
                "table":"interaction_instructions","key_column":"id","key":held.id,"column":"phase",
                "state":"retained_unsent","session":session,
                "doc_sha256":format!("{:x}", Sha256::digest(doc.as_bytes()))}]})
            .to_string(),
        )?;
        let record = dir.path().join("closed.json");
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/continuity_close.py");
        let out = std::process::Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg("close")
            .arg(file.path())
            .arg(&pending)
            .arg(&record)
            .arg(&flag)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );

        let check = |store: &Store| -> Result<()> {
            // The deserializer reads it: terminal, with the move's receipt.
            let kept = store.interaction_instruction(&held.id, 100)?.unwrap();
            assert_eq!(kept.phase, TransportPhase::Cancelled);
            assert_eq!(kept.text, held.text);
            let receipt = kept.owner_retirement.as_ref().unwrap();
            assert_eq!(receipt["kind"], "closed_by_move");
            assert_eq!(receipt["previous_phase"], "retained_unsent");
            // A reader of the topic's instructions reads every row.
            assert!(
                store
                    .interaction_recent(100, key)?
                    .iter()
                    .any(|i| i.id == held.id)
            );
            assert!(store.interaction_for_update(81, key, 100)?.is_some());
            // No delivery, recovery or late-packet path selects it.
            assert!(
                store
                    .original_delivery_candidates(100, &cutoff, None, 16)?
                    .iter()
                    .all(|c| c.id != held.id)
            );
            assert!(store.late_original_sessions(100, late())?.is_empty());
            assert!(store.late_originals(100, session, late())?.is_empty());
            assert!(!store.original_delivery_requeue_conversation(&held.id, 100)?);
            assert!(store.late_packets_unsent(100)?.is_empty());
            assert!(!store.late_packet_requeue(&held.id, 100)?);
            assert!(!store.interaction_recover(&held.id, 100, None)?);
            assert!(!store.interaction_recover_telegram_owner(&held.id, 100)?);
            assert!(!store.interaction_cancel_unsent(&held.id, 100)?);
            let status = store.original_delivery_status(&held.id, 100, None)?;
            assert_eq!(status["incorporation"]["state"], "cancelled");
            assert_eq!(status["next_action"], "none");
            // The owner's own retirement does not take it over.
            assert!(store.original_owner_retire_unsent(&held.id, 100).is_err());
            Ok(())
        };
        check(&store)?;
        // A restart: the store opened again by the next instance.
        drop(store);
        let again = Store::open(file.path(), &[100, 101], &super::super::tests::defaults())?;
        check(&again)?;
        Ok(())
    }

    #[test]
    fn backfill_selects_the_earlier_of_activation_and_the_owner_instant() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let activated = store.original_delivery_cutoff(None)?;
        let earlier = store.original_delivery_cutoff(Some("2026-12-05T00:00:00Z"))?;
        assert_eq!(earlier, "2026-12-05T00:00:00+00:00");
        let later = (Utc::now() + Duration::days(1)).to_rfc3339();
        assert_eq!(store.original_delivery_cutoff(Some(&later))?, activated);
        assert!(store.original_delivery_cutoff(Some("yesterday")).is_err());
        Ok(())
    }
}
