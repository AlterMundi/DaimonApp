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
use crate::interaction::Instruction;
use serde_json::Value;

pub(crate) const ROLLOUT_CHANNEL: &str = "local-rollout-continuation";
const KIND: &str = "rollout_continuation";

/// Mark predecessor submissions to an established native session. Runs in
/// the startup transaction, before those submissions become `uncertain`.
pub(super) fn mark_restart_cuts_on(conn: &Connection, writer: &str) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE interaction_instructions
         SET doc=json_set(doc,'$.rollout_cut',json_object('at',?2,'cause','writer_replaced'))
         WHERE instance_id!=?1 AND phase='submitting'
           AND json_extract(doc,'$.rollout_cut') IS NULL
           AND json_extract(doc,'$.native_thread') IS NOT NULL
           AND json_extract(doc,'$.local_turn') IS NOT NULL
           AND coalesce(json_extract(doc,'$.target_execution.harness'),'codex')<>'codex'",
        params![writer, Utc::now().timestamp()],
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

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,input_id TEXT,session_id INTEGER,sequence INTEGER,phase TEXT,doc TEXT,instance_id TEXT);
             CREATE TABLE interaction_sources(id TEXT PRIMARY KEY,channel TEXT);",
        )?;
        Ok(db)
    }

    #[test]
    fn restart_marks_only_native_portable_submissions_of_the_predecessor() -> Result<()> {
        let db = setup()?;
        for (id, writer, phase, accepted, harness, turn) in [
            ("cut", "old", "submitting", true, "claude", 1),
            ("no-session", "old", "submitting", false, "claude", 2),
            ("codex", "old", "submitting", true, "codex", 3),
            ("mine", "next", "submitting", true, "muse", 5),
            ("queued", "old", "queued", false, "minimax", 6),
        ] {
            db.execute(
                "INSERT INTO interaction_instructions VALUES(?1,?1,1,?2,?3,json_object('native_thread',CASE WHEN ?1='no-session' THEN NULL ELSE 'n' END,'native_input_accepted',?4,'local_turn',?2,'target_execution',json_object('harness',?5)),?6)",
                params![id, turn, phase, accepted, harness, writer],
            )?;
        }
        assert_eq!(mark_restart_cuts_on(&db, "next")?, 1);
        assert_eq!(mark_restart_cuts_on(&db, "next")?, 0);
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
