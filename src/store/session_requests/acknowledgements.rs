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

pub(crate) fn blocks_work_on(conn: &Connection, instruction: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_handoff_acknowledgements WHERE instruction=?1)",
        [instruction],
        |row| row.get(0),
    )?)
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
