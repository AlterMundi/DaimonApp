//! Continue a portable turn that a Gateway replacement cut.
//!
//! A turn is cut by a rollout when its original was submitted to an
//! established native session and the writer that was collecting it was replaced before a native
//! outcome: the predecessor's submission is found at startup, or the successor
//! finds the resident worker exited without a terminal frame. The original stays
//! `uncertain` and is never resent. Gateway admits exactly one attributed
//! continuation into the same topic. It resumes the same native session, which
//! already holds the original and the work done before the cut, and asks it to
//! verify uncertain effects before repeating anything. A newer paired human
//! original in the same topic supersedes the continuation. Stop fences and
//! maintenance holds defer it.
use super::*;
use crate::interaction::{Instruction, SourceInput};
use serde_json::{Value, json};

pub(crate) const ROLLOUT_CHANNEL: &str = "local-rollout-continuation";
const KIND: &str = "rollout_continuation";

/// Mark predecessor submissions to an established native session. Runs in
/// the startup transaction, before those submissions become `uncertain`.
pub(super) fn mark_restart_cuts_on(
    conn: &Connection,
    writer: &str,
    recover_resident: bool,
) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE interaction_instructions
         SET doc=json_set(doc,'$.rollout_cut',json_object('at',?3,'cause','writer_replaced'))
         WHERE instance_id!=?1 AND phase='submitting'
           AND json_extract(doc,'$.rollout_cut') IS NULL
           AND json_extract(doc,'$.native_thread') IS NOT NULL
           AND json_extract(doc,'$.local_turn') IS NOT NULL
           AND coalesce(json_extract(doc,'$.target_execution.harness'),'codex')<>'codex'
           AND (NOT ?2 OR NOT EXISTS(SELECT 1 FROM turns t
                WHERE t.id=json_extract(interaction_instructions.doc,'$.local_turn')
                  AND t.status='running' AND t.resident_attempt IS NOT NULL))",
        params![writer, recover_resident, Utc::now().timestamp()],
    )?)
}

/// A newer paired human original in the same topic supersedes the continuation.
fn superseded_on(conn: &Connection, prior: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_instructions prior
           JOIN interaction_instructions newer ON newer.session_id=prior.session_id
             AND newer.sequence>prior.sequence
           JOIN interaction_sources x ON x.id=newer.input_id
          WHERE prior.id=?1 AND (x.channel='conversation' OR x.channel LIKE 'telegram:%'))",
        [prior],
        |r| r.get(0),
    )?)
}

/// The continuation stays allowed while it is the one claimed for its cut and,
/// before it is exposed to the worker, no newer human original exists.
pub(super) fn continuation_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != KIND || author["authorized_human"].as_i64() != Some(input.human_id) {
        return Ok(false);
    }
    let Some(prior) = author["original_instruction"].as_str() else {
        return Ok(false);
    };
    let exposed = input.phase == crate::interaction::TransportPhase::Submitting;
    if !exposed && superseded_on(conn, prior)? {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_instructions prior
          WHERE prior.id=?1 AND prior.session_id=?2 AND prior.phase='uncertain'
            AND json_extract(prior.doc,'$.rollout_cut.claim')=?3
            AND json_extract(prior.doc,'$.native_thread')=?4)",
        params![
            prior,
            input.target_session,
            input.id,
            author["native_session"].as_str()
        ],
        |r| r.get(0),
    )?)
}

impl Store {
    /// The successor found the resident worker exited without a native outcome.
    pub(crate) fn mark_rollout_cut(&self, id: &str, cause: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE interaction_instructions
             SET doc=json_set(doc,'$.rollout_cut',json_object('at',?2,'cause',?3))
             WHERE id=?1 AND phase IN ('submitting','uncertain')
               AND json_extract(doc,'$.rollout_cut') IS NULL
                   AND json_extract(doc,'$.native_thread') IS NOT NULL",
            params![id, Utc::now().timestamp(), cause],
        )? == 1)
    }

    /// Unclaimed cuts whose turn is settled and whose topic is idle.
    pub(crate) fn rollout_cuts_due(&self, human: i64) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN sessions s ON s.id=i.session_id
             JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=s.id
             WHERE i.phase='uncertain' AND s.creator_user_id=?1 AND s.busy=0
               AND json_type(i.doc,'$.rollout_cut')='object'
               AND json_extract(i.doc,'$.rollout_cut.claim') IS NULL
               AND t.status<>'running'
               AND NOT EXISTS(SELECT 1 FROM turns r WHERE r.session_id=s.id AND r.status='running')
             ORDER BY i.sequence LIMIT 16",
        )?;
        let rows = q
            .query_map([human], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// The session's paired-route identity, for an optional writer repair.
    pub(crate) fn rollout_cut_session(
        &self,
        id: &str,
        human: i64,
    ) -> Result<Option<(SessionKey, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(super::interaction::instruction_on(&conn, id, human)?
            .map(|i| (i.target, i.target_session)))
    }

    /// Admit the one continuation for a cut. Returns `None` while it must wait
    /// (fence, hold, route) and records `superseded` when a newer human
    /// original took over the topic.
    pub(crate) fn claim_rollout_continuation(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        id: &str,
    ) -> Result<Option<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(prior) = super::interaction::instruction_on(&tx, id, cfg.human_id)? else {
            return Ok(None);
        };
        let key = prior.target;
        if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)? {
            return Ok(None);
        }
        let cut: Option<String> = tx
            .query_row(
                "SELECT json_extract(doc,'$.rollout_cut') FROM interaction_instructions
             WHERE id=?1 AND phase='uncertain' AND json_extract(doc,'$.rollout_cut.claim') IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(cut) = cut else {
            return Ok(None);
        };
        let cut: Value = serde_json::from_str(&cut)?;
        if superseded_on(&tx, id)? {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.rollout_cut.claim','superseded') WHERE id=?1",
                [id],
            )?;
            tx.commit()?;
            return Ok(None);
        }
        let (Some(native), Some(epoch)) =
            (prior.native_thread.clone(), prior.admission_epoch.clone())
        else {
            return Ok(None);
        };
        let Some((engine, worker)) = cfg.portable_route(key) else {
            return Ok(None);
        };
        let origin = super::routing::source_on(&tx, &prior.id, cfg.human_id)?.origin;
        let at = cut["at"]
            .as_i64()
            .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
            .map(|at| at.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_else(|| "an unrecorded time".into());
        let text = format!(
            "[Gateway recovery, not written by the paired human] A Gateway update at {at} interrupted your previous turn in this session before it finished. Its original request and everything you did before the interruption should already be in this native session; the request is not being sent again. If the interrupted request is not in your history, do not guess it: say that it did not reach you and stop. Actions that were in flight at the interruption have an uncertain outcome: check their actual state before repeating any of them, and do not repeat one whose effect you cannot verify. Then continue the same task from where it stopped and give the answer that the original request expects."
        );
        let source = SourceInput {
            channel: ROLLOUT_CHANNEL.into(),
            event_id: Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("rollout-cut:{id}").as_bytes())
                .to_string(),
            update_id: None,
            human_id: cfg.human_id,
            target_sessions: vec![prior.target_session],
            origin,
            text,
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        // Claude resumes only sessions it can prove; pin the cut turn's scope.
        let scope: Option<String> = tx
            .query_row(
                "SELECT execution_native_scope FROM turns WHERE id=?1 AND session_id=?2",
                params![prior.local_turn, prior.target_session],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let author = json!({"kind":KIND,"authorized_human":cfg.human_id,
            "original_instruction":prior.id,"native_session":native,"native_scope":scope,
            "cut_at":cut["at"],"cause":cut["cause"]});
        let (next, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::Context(prior.requests.clone()),
            &self.instance_id,
            Some((engine, &worker.transport.source, worker.agy_cli)),
            &epoch,
        )?;
        if !fresh {
            return Ok(None);
        }
        crate::interaction::portable_handoff_packet(&next, &author)?;
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![next.input_id, author.to_string()],
        )?;
        tx.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.rollout_cut.claim',?2) WHERE id=?1",
            params![id, next.id],
        )?;
        tx.commit()?;
        Ok(Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,input_id TEXT,session_id INTEGER,sequence INTEGER,phase TEXT,doc TEXT,instance_id TEXT);
             CREATE TABLE interaction_sources(id TEXT PRIMARY KEY,channel TEXT);
             CREATE TABLE turns(id INTEGER PRIMARY KEY,status TEXT,resident_attempt TEXT);",
        )?;
        Ok(db)
    }

    #[test]
    fn restart_marks_only_native_portable_submissions_of_the_predecessor() -> Result<()> {
        let db = setup()?;
        for (id, writer, phase, accepted, harness, turn, resident_running) in [
            ("cut", "old", "submitting", true, "claude", 1, false),
            ("no-session", "old", "submitting", false, "claude", 2, false),
            ("codex", "old", "submitting", true, "codex", 3, false),
            ("live-resident", "old", "submitting", true, "qwen", 4, true),
            ("mine", "next", "submitting", true, "muse", 5, false),
            ("queued", "old", "queued", false, "minimax", 6, false),
        ] {
            db.execute(
                "INSERT INTO interaction_instructions VALUES(?1,?1,1,?2,?3,json_object('native_thread',CASE WHEN ?1='no-session' THEN NULL ELSE 'n' END,'native_input_accepted',?4,'local_turn',?2,'target_execution',json_object('harness',?5)),?6)",
                params![id, turn, phase, accepted, harness, writer],
            )?;
            db.execute(
                "INSERT INTO turns VALUES(?1,?2,?3)",
                params![
                    turn,
                    if resident_running {
                        "running"
                    } else {
                        "failed"
                    },
                    resident_running.then_some("attempt")
                ],
            )?;
        }
        assert_eq!(mark_restart_cuts_on(&db, "next", true)?, 1);
        assert_eq!(mark_restart_cuts_on(&db, "next", true)?, 0);
        let marked: String = db.query_row(
            "SELECT group_concat(id) FROM interaction_instructions WHERE json_type(doc,'$.rollout_cut')='object'",
            [], |r| r.get(0))?;
        assert_eq!(marked, "cut");
        Ok(())
    }

    #[test]
    fn a_newer_human_original_supersedes_the_continuation() -> Result<()> {
        let db = setup()?;
        db.execute_batch(
            "INSERT INTO interaction_sources VALUES('a','telegram:1'),('b','local-session'),('c','telegram:1');
             INSERT INTO interaction_instructions VALUES('cut','a',1,1,'uncertain','{}','old');
             INSERT INTO interaction_instructions VALUES('attributed','b',1,2,'queued','{}','next');",
        )?;
        assert!(!superseded_on(&db, "cut")?);
        db.execute(
            "INSERT INTO interaction_instructions VALUES('human','c',1,3,'queued','{}','next')",
            [],
        )?;
        assert!(superseded_on(&db, "cut")?);
        Ok(())
    }
}
