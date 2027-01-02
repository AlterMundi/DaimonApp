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
mod tests {
    use super::*;
    use crate::interaction::{RequestRelation, ReturnRoute, SourceInput, TransportPhase};
    use crate::models::TurnRequest;

    fn fixture_store() -> Result<(tempfile::NamedTempFile, Store, SessionKey, i64)> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?.id;
        store.set_session_codex_thread(key, "native-1")?;
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        Ok((file, store, key, session))
    }

    /// A Telegram original whose turn began, as the store of before left it.
    fn routed_original(
        store: &Store,
        key: SessionKey,
        session: i64,
        update: i64,
    ) -> Result<(crate::interaction::Instruction, i64)> {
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
            .interaction_admit(&source, key, RequestRelation::New)?
            .0;
        let local = store.record_turn_started(
            session,
            &TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: input.text.clone(),
                review_mode: None,
            },
        )?;
        store.interaction_transport(&input.id, 100, local, TransportPhase::Submitting, None)?;
        let input = store.interaction_instruction(&input.id, 100)?.unwrap();
        Ok((input, local))
    }

    /// The turn of an original ended without its harness accepting it.
    fn ended(store: &Store, id: &str, local: i64, phase: &str, more: Value) -> Result<()> {
        store.record_turn_finished(local, "failed", None)?;
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE interaction_instructions SET phase=?2,
               doc=json_patch(json_set(doc,'$.phase',?2),?3) WHERE id=?1",
            params![id, phase, more.to_string()],
        )?;
        Ok(())
    }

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

    #[test]
    fn owner_retires_only_a_never_exposed_original() -> Result<()> {
        let (_file, store, key, session) = fixture_store()?;
        let phase = |id: &str| -> Result<String> {
            Ok(store.conn.lock().unwrap().query_row(
                "SELECT phase FROM interaction_instructions WHERE id=?1",
                [id],
                |row| row.get(0),
            )?)
        };

        // A routed original the worker reported unsent with its context unavailable.
        let (held, local) = routed_original(&store, key, session, 71)?;
        ended(
            &store,
            &held.id,
            local,
            "retained_unsent",
            json!({"context_unavailable": true}),
        )?;
        let current = store.interaction_instruction(&held.id, 100)?.unwrap();
        assert_eq!(current.phase, TransportPhase::RetainedUnsent);
        assert!(current.context_unavailable);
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
        ended(&store, &lost.id, local, "uncertain", json!({}))?;
        assert_eq!(phase(&lost.id)?, "uncertain");
        assert!(store.original_owner_retire_unsent(&lost.id, 100).is_err());
        assert_eq!(phase(&lost.id)?, "uncertain");

        // Retained but carrying acceptance evidence: refused.
        let (marked, local) = routed_original(&store, key, session, 74)?;
        ended(&store, &marked.id, local, "retained_unsent", json!({}))?;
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
}
