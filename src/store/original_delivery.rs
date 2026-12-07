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

fn attempt_on(conn: &Connection, id: &str) -> Result<Option<Value>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [format!("{ATTEMPT_PREFIX}{id}")],
            |row| row.get(0),
        )
        .optional()?;
    raw.map(|raw| Ok(serde_json::from_str(&raw)?)).transpose()
}

pub(crate) fn retry_delay(attempts: i64) -> i64 {
    let exponent = attempts.saturating_sub(1).clamp(0, 16) as u32;
    FIRST_DELAY_SECONDS
        .saturating_mul(1_i64 << exponent)
        .min(MAX_DELAY_SECONDS)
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
               -- An open topic circuit withholds automatic redelivery; the
               -- original stays retained and returns after the circuit closes.
               AND NOT EXISTS(SELECT 1 FROM turn_circuit_incidents c WHERE c.chat_id=t.chat_id
                   AND c.thread_id=t.thread_id AND c.resolved_at IS NULL)
               AND NOT EXISTS(SELECT 1 FROM native_input_receipts r WHERE r.update_id=s.update_id)
               AND (b.value IS NULL OR julianday(json_extract(b.value,'$.next_at'))<=julianday(?3))
               -- An armed rollout fence deferred this original; the successor's
               -- rollout requeue delivers it. Requeueing now would admit new work
               -- into the Gateway replacement window the fence protects.
               AND NOT (EXISTS(SELECT 1 FROM bot_state d WHERE d.key='portable_rollout_deferred:'||i.id)
                    AND EXISTS(SELECT 1 FROM bot_state f WHERE f.key='portable_rollout'
                        AND json_extract(f.value,'$.expires_at')>CAST(strftime('%s','now') AS INTEGER)))
             ORDER BY i.session_id,i.sequence LIMIT ?4",
            sources = super::routing::PAIRED_ORIGINAL_SOURCES,
            paired = super::routing::PAIRED_ORIGINAL,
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

    /// Record one Gateway recovery attempt and schedule the next one. The
    /// receipt is advisory: the instruction phase remains authoritative.
    pub(crate) fn original_delivery_attempt(&self, id: &str, outcome: &str) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let previous = attempt_on(&conn, id)?;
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
            params![format!("{ATTEMPT_PREFIX}{id}"), receipt.to_string()],
        )?;
        Ok(receipt)
    }

    /// Reception, incorporation and publication receipts of one original.
    pub(crate) fn original_delivery_status(&self, id: &str, human: i64) -> Result<Value> {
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
        let mut publications = Vec::new();
        if let Some(local) = local {
            let mut stmt = conn.prepare(
                "SELECT d.phase,d.message_id FROM interaction_deliveries d
                 JOIN interaction_results r ON r.id=d.result_id
                 WHERE r.local_turn=?1 ORDER BY d.rowid",
            )?;
            for row in stmt.query_map([local], |row| {
                Ok(json!({"surface":"reply","phase":row.get::<_, String>(0)?,
                    "message_id":row.get::<_, Option<i64>>(1)?}))
            })? {
                publications.push(row?);
            }
            let mut stmt = conn.prepare(
                "SELECT p.kind,p.phase,(SELECT count(*) FROM topic_publication_parts x
                    WHERE x.publication=p.id AND x.phase='sent')
                 FROM topic_publications p WHERE p.local_turn=?1 ORDER BY p.id",
            )?;
            for row in stmt.query_map([local], |row| {
                Ok(json!({"surface":"topic","kind":row.get::<_, String>(0)?,
                    "phase":row.get::<_, String>(1)?,"sent_parts":row.get::<_, i64>(2)?}))
            })? {
                publications.push(row?);
            }
        }
        let published = publications.iter().any(|p| {
            matches!(
                p["phase"].as_str(),
                Some("delivered" | "sent" | "published")
            ) || p["message_id"].is_i64()
                || p["sent_parts"].as_i64().is_some_and(|n| n > 0)
        });
        let mut status = json!({
            "instruction": id,
            "reception": {"retained": true, "captured_at": captured, "channel": channel},
            "incorporation": {"state": incorporation, "phase": phase, "local_turn": local,
                "native_session": instruction["native_thread"], "native_turn": instruction["native_turn"]},
            "publication": {"state": if published {"published"} else if accepted {"pending"} else {"not_started"},
                "receipts": publications},
            "gateway_recovery": attempt_on(&conn, id)?,
        });
        drop(conn);
        if let Some((kind, at)) = self.original_status(id)? {
            status["supervision"] = json!({"status": kind, "shown_at": at});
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
        let status = store.original_delivery_status(&first.id, 100)?;
        assert_eq!(status["reception"]["retained"], true);
        assert_eq!(status["incorporation"]["state"], "pending");
        assert_eq!(status["publication"]["state"], "not_started");
        assert_eq!(status["gateway_recovery"]["attempts"], 2);
        assert!(store.original_delivery_status(&first.id, 101).is_err());

        // A conversation requeue never selects a Telegram original.
        assert!(!store.original_delivery_requeue_conversation(&first.id, 100)?);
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
