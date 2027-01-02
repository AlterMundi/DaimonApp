//! Durable boundary between a request's acknowledgement and its work turn.
use super::*;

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
        );
        CREATE TABLE IF NOT EXISTS interaction_handoff_clarifications (
            instruction TEXT PRIMARY KEY REFERENCES interaction_handoff_acknowledgements(instruction) ON DELETE CASCADE,
            human_id INTEGER NOT NULL,
            channel TEXT NOT NULL,
            original TEXT NOT NULL,
            text TEXT NOT NULL,
            UNIQUE(channel,original)
        );",
    )?;
    Ok(())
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ClarificationReceipt {
    Saved,
    Closed,
}

#[derive(Debug)]
pub(in crate::store) struct ClarificationBinding {
    pub instruction: String,
    pub session: i64,
    pub target: crate::models::SessionKey,
    pub native: String,
}

pub(in crate::store) fn clarification_binding_on(
    conn: &Connection,
    human: i64,
    publication: i64,
    revision: Option<&str>,
) -> Result<Option<ClarificationBinding>> {
    use sha2::{Digest, Sha256};
    let selected: Option<(ClarificationBinding, String)> = conn
        .query_row(
            "SELECT a.instruction,p.session_id,s.chat_id,s.thread_id,a.native_session,p.generation
         FROM visible_handoff_acknowledgements p
         JOIN interaction_session_requests call ON call.id=p.source
         JOIN interaction_handoff_acknowledgements a ON a.instruction=call.target_instruction
         JOIN interaction_instructions i ON i.id=a.instruction AND i.session_id=p.session_id
         JOIN sessions s ON s.id=p.session_id
         WHERE p.id=?1 AND p.human_id=?2 AND a.question IS NOT NULL",
            params![publication, human],
            |row| {
                Ok((
                    ClarificationBinding {
                        instruction: row.get(0)?,
                        session: row.get(1)?,
                        target: crate::models::SessionKey::new(row.get(2)?, Some(row.get(3)?)),
                        native: row.get(4)?,
                    },
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    Ok(selected.and_then(|(binding, generation)| {
        let material = format!("handoff-ack:{publication}:{generation}");
        revision
            .is_none_or(|expected| format!("{:x}", Sha256::digest(material)) == expected)
            .then_some(binding)
    }))
}

pub(in crate::store) fn record_clarification_on(
    conn: &Connection,
    binding: &ClarificationBinding,
    human: i64,
    channel: &str,
    original: &str,
    text: &str,
    writer: &str,
) -> Result<ClarificationReceipt> {
    let Some(input) = super::super::interaction::instruction_on(conn, &binding.instruction, human)?
    else {
        return Ok(ClarificationReceipt::Closed);
    };
    if input.target != binding.target || input.target_session != binding.session {
        return Ok(ClarificationReceipt::Closed);
    }
    let existing: Option<(String, String)> = conn.query_row(
        "SELECT channel,original FROM interaction_handoff_clarifications WHERE instruction=?1 AND human_id=?2",
        params![input.id,human], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    if let Some((previous_channel, previous_original)) = existing {
        return Ok(
            if previous_channel == channel && previous_original == original {
                ClarificationReceipt::Saved
            } else {
                ClarificationReceipt::Closed
            },
        );
    }
    if input.phase != crate::interaction::TransportPhase::RetainedUnsent
        || input.native_thread.as_deref() != Some(binding.native.as_str())
        || input.native_turn.is_some()
        || !super::super::routed_portable::handoff_current_on(conn, &input, writer)?
    {
        return Ok(ClarificationReceipt::Closed);
    }
    anyhow::ensure!(
        !text.trim().is_empty(),
        "Clarification must include your answer"
    );
    let mut author = super::author_on(conn, &input.input_id)?.context("Missing handoff author")?;
    author["paired_human_clarification"] =
        json!({"channel":channel,"original":original,"text":text});
    crate::interaction::portable_handoff_packet(&input, &author)?;
    let changed = conn.execute(
        "INSERT INTO interaction_handoff_clarifications(instruction,human_id,channel,original,text)
         VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
        params![input.id, human, channel, original, text],
    )?;
    Ok(if changed == 1 {
        ClarificationReceipt::Saved
    } else {
        ClarificationReceipt::Closed
    })
}
