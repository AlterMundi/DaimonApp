//! Durable boundary between a request's read-only turn and its work turn.
use super::*;

#[derive(Debug, Serialize)]
pub(crate) struct HandoffAcknowledgement {
    phase: String,
    local_turn: i64,
    native_session: Option<String>,
    message: Option<String>,
    question: Option<String>,
}

pub(super) fn init_on(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS interaction_handoff_acknowledgements (
            instruction TEXT PRIMARY KEY REFERENCES interaction_session_requests(target_instruction) ON DELETE CASCADE,
            local_turn INTEGER NOT NULL UNIQUE REFERENCES turns(id) ON DELETE CASCADE,
            phase TEXT NOT NULL CHECK(phase IN ('preparing','submitted','answered','uncertain','not_submitted')),
            instance_id TEXT NOT NULL,
            native_session TEXT,
            message TEXT,
            question TEXT
        );",
    )?;
    Ok(())
}

/// Acknowledgement has its own attempt. It does not advance the original
/// request or mark native work as accepted.
pub(crate) fn prepare_on(
    conn: &Connection,
    input: &Instruction,
    local_turn: i64,
    writer: &str,
) -> Result<bool> {
    Ok(conn.execute(
        "INSERT INTO interaction_handoff_acknowledgements(instruction,local_turn,phase,instance_id)
         SELECT i.id,t.id,'preparing',?3
         FROM interaction_instructions i
         JOIN interaction_session_requests r ON r.target_instruction=i.id
         JOIN turns t ON t.id=?2 AND t.session_id=i.session_id AND t.from_user_id=r.human_id
         JOIN conversation_entry_generations g ON g.session_id=t.session_id
         WHERE i.id=?1 AND i.phase='queued' AND r.human_id=?4 AND r.phase='requested'
           AND t.status='running' AND t.execution_generation=g.generation
           AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?3)
         ON CONFLICT(instruction) DO NOTHING",
        params![input.id, local_turn, writer, input.human_id],
    )? == 1)
}

/// Commit the exact native candidate before the read-only packet can be sent.
pub(crate) fn submit_on(
    conn: &Connection,
    instruction: &str,
    local_turn: i64,
    writer: &str,
    native_session: &str,
) -> Result<bool> {
    anyhow::ensure!(
        !native_session.is_empty() && native_session.len() <= 256,
        "Invalid acknowledgement session"
    );
    Ok(conn.execute(
        "UPDATE interaction_handoff_acknowledgements SET phase='submitted',native_session=?4
         WHERE instruction=?1 AND local_turn=?2 AND instance_id=?3 AND phase='preparing'
           AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?3)",
        params![instruction, local_turn, writer, native_session],
    )? == 1)
}

/// A valid final answer remains separate from authority to start the work.
/// Publication and a human clarification, if needed, are later boundaries.
pub(crate) fn answer_on(
    conn: &Connection,
    instruction: &str,
    local_turn: i64,
    writer: &str,
    native_session: &str,
    message: &str,
    question: Option<&str>,
) -> Result<bool> {
    let bounded = |text: &str, bytes: usize| !text.trim().is_empty() && text.len() <= bytes;
    anyhow::ensure!(
        bounded(message, 4000) && question.is_none_or(|question| bounded(question, 1000)),
        "Invalid handoff acknowledgement result"
    );
    Ok(conn.execute(
        "UPDATE interaction_handoff_acknowledgements SET phase='answered',message=?5,question=?6
         WHERE instruction=?1 AND local_turn=?2 AND instance_id=?3
           AND native_session=?4 AND phase='submitted'
           AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?3)",
        params![
            instruction,
            local_turn,
            writer,
            native_session,
            message,
            question
        ],
    )? == 1)
}

/// Unknown effects can never be claimed again as fresh acknowledgements.
pub(super) fn recover_on(conn: &Connection, writer: &str) -> Result<()> {
    conn.execute(
        "UPDATE interaction_handoff_acknowledgements SET phase='uncertain'
         WHERE instance_id<>?1 AND phase='submitted'",
        [writer],
    )?;
    // Preparing had no provider approval. Its original remains subject to
    // the ordinary request admission and exact epoch checks.
    conn.execute(
        "DELETE FROM interaction_handoff_acknowledgements
         WHERE instance_id<>?1 AND phase='preparing'",
        [writer],
    )?;
    Ok(())
}

pub(crate) fn exists_on(conn: &Connection, instruction: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_handoff_acknowledgements WHERE instruction=?1)",
        [instruction],
        |row| row.get(0),
    )?)
}

const READY: &str = "
    FROM interaction_handoff_acknowledgements a
    JOIN interaction_session_requests call ON call.target_instruction=a.instruction
    JOIN interaction_instructions i ON i.id=a.instruction
    JOIN turns t ON t.id=a.local_turn AND t.session_id=i.session_id
    JOIN conversation_entry_generations g ON g.session_id=t.session_id
    JOIN sessions caller ON caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
      AND caller.creator_user_id=call.human_id
    WHERE a.phase='answered' AND a.question IS NULL AND call.phase='requested'
      AND t.native_thread_id=a.native_session AND t.status='completed'
      AND t.execution_generation=g.generation AND t.execution_native_scope IS NOT NULL
      AND EXISTS(
          SELECT 1 FROM topic_publications p WHERE p.kind='handoff_acknowledgement'
            AND p.source=call.id AND p.local_turn=a.local_turn AND p.human_id=call.human_id
            AND p.session_id=i.session_id AND p.phase='sent')
      AND (json_extract(call.doc,'$.report_to_topic') IS NOT 1 OR EXISTS(
          SELECT 1 FROM topic_publications p WHERE p.kind='handoff_acknowledgement'
            AND p.source=call.id AND p.local_turn=a.local_turn AND p.human_id=call.human_id
            AND p.session_id=caller.id AND p.phase='sent'))";

pub(crate) fn work_pin_on(
    conn: &Connection,
    instruction: &str,
    human: i64,
) -> Result<Option<(String, String)>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT a.native_session,t.execution_native_scope {READY}
                  AND a.instruction=?1 AND call.human_id=?2"
            ),
            params![instruction, human],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn finish_attempt_on(
    conn: &Connection,
    instruction: &str,
    local_turn: i64,
    writer: &str,
) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE interaction_handoff_acknowledgements
         SET phase=CASE phase WHEN 'preparing' THEN 'not_submitted' ELSE 'uncertain' END
         WHERE instruction=?1 AND local_turn=?2 AND instance_id=?3
           AND phase IN ('preparing','submitted')
           AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?3)",
        params![instruction, local_turn, writer],
    )? == 1)
}

fn observation_on(
    conn: &Connection,
    instruction: &str,
    human: i64,
) -> Result<Option<HandoffAcknowledgement>> {
    Ok(conn
        .query_row(
            "SELECT a.phase,a.local_turn,a.native_session,a.message,a.question
         FROM interaction_handoff_acknowledgements a
         JOIN interaction_session_requests r ON r.target_instruction=a.instruction
         WHERE a.instruction=?1 AND r.human_id=?2",
            params![instruction, human],
            |row| {
                Ok(HandoffAcknowledgement {
                    phase: row.get(0)?,
                    local_turn: row.get(1)?,
                    native_session: row.get(2)?,
                    message: row.get(3)?,
                    question: row.get(4)?,
                })
            },
        )
        .optional()?)
}

impl Store {
    pub(crate) fn handoff_acknowledgement_work_pin(
        &self,
        instruction: &str,
        human: i64,
    ) -> Result<Option<(String, String)>> {
        work_pin_on(
            &self.conn.lock().expect("store mutex poisoned"),
            instruction,
            human,
        )
    }

    pub(crate) fn requeue_acknowledged_handoffs(
        &self,
        human: i64,
        busy_topics: &[i64],
    ) -> Result<Vec<Instruction>> {
        use crate::interaction::TransportPhase;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ready = {
            let mut query = tx.prepare(&format!(
                "SELECT a.instruction,a.local_turn,a.native_session,call.caller_chat,call.caller_topic
                 {READY}
                 AND call.human_id=?1 AND i.phase='retained_unsent'
                 AND json_extract(i.doc,'$.local_turn')=a.local_turn
                 AND NOT EXISTS(SELECT 1 FROM sessions target
                    JOIN json_each(?2) busy ON busy.value=target.thread_id
                    WHERE target.id=i.session_id)
                 AND NOT EXISTS(SELECT 1 FROM turns active WHERE active.session_id=i.session_id
                    AND active.status='running')
                 ORDER BY a.local_turn LIMIT 16"))?;
            query
                .query_map(params![human, serde_json::to_string(busy_topics)?], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut admitted = Vec::new();
        for (id, acknowledgement, native, chat, topic) in ready {
            let caller = crate::models::SessionKey::new(chat, Some(topic));
            let Some(mut input) = super::super::interaction::instruction_on(&tx, &id, human)?
            else {
                continue;
            };
            if input.phase != TransportPhase::RetainedUnsent
                || input.local_turn != Some(acknowledgement)
                || input.native_thread.as_deref() != Some(native.as_str())
                || input.native_turn.is_some()
                || super::super::stopping::fenced_on(&tx, caller)?
                || super::super::maintenance_writer_held_on(&tx, caller)?
                || !super::super::routed_portable::current_on(&tx, &input, &self.instance_id)?
            {
                continue;
            }
            input.phase = TransportPhase::Queued;
            input.local_turn = None;
            input.native_thread = None;
            let changed = tx.execute(
                "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3
                 WHERE id=?1 AND phase='retained_unsent' AND json_extract(doc,'$.local_turn')=?4",
                params![
                    id,
                    serde_json::to_string(&input)?,
                    self.instance_id,
                    acknowledgement
                ],
            )?;
            if changed == 1 {
                admitted.push(input);
            }
        }
        tx.commit()?;
        Ok(admitted)
    }

    pub(crate) fn handoff_acknowledgement(
        &self,
        instruction: &str,
        human: i64,
    ) -> Result<Option<HandoffAcknowledgement>> {
        observation_on(
            &self.conn.lock().expect("store mutex poisoned"),
            instruction,
            human,
        )
    }
}
