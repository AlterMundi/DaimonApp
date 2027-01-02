//! Selected native workers use the existing original and turn journal.
use super::*;
use crate::{execution::Harness, interaction::MatrixDestination};
use serde_json::{Value, json};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Selection {
    pub harness: Harness,
    pub body: MatrixDestination,
    binding: String,
}

impl Selection {
    /// The Claude route of an authenticated body for this exact binding.
    pub(super) fn claude(body: &MatrixDestination, binding: &str) -> Result<Self> {
        body.validate()?;
        anyhow::ensure!(
            matches!(body, MatrixDestination::Body { .. }),
            "Invalid selected portable destination"
        );
        Ok(Self {
            harness: Harness::Claude,
            body: body.clone(),
            binding: binding.into(),
        })
    }
}

impl ConversationInput {
    pub(crate) fn targets_claude(&self) -> bool {
        self.private_matrix.is_some()
            || self
                .portable
                .as_ref()
                .is_some_and(|target| target.harness == Harness::Claude)
    }

    pub(super) fn same_selected_route(
        &self,
        signed: Option<&PrivateMatrixSelection>,
        host: bool,
        portable: Option<&Selection>,
    ) -> bool {
        self.private_matrix.as_ref() == signed
            && self.private_matrix_host_access == host
            && self.portable.as_ref() == portable
            || portable.is_some_and(|target| {
                self.private_matrix_host_access
                    && self
                        .private_matrix
                        .as_ref()
                        .is_some_and(|prior| prior.recipient == target.body)
            })
    }

    pub(super) fn portable_reply(&self, conn: &Connection) -> Result<Option<String>> {
        if self.phase != "claude_replied" {
            return Ok(None);
        }
        let (Some(target), Some(local)) = (&self.portable, self.local_turn) else {
            return Ok(None);
        };
        // A steer the worker answered separately keeps its own reply.
        let separate: Option<String> = conn
            .query_row(
                "SELECT json_extract(doc,'$.general_steer_reply') FROM conversation_inputs
                 WHERE id=?1 AND human_id=?2 AND local_turn=?3",
                params![self.id, self.human, local],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if separate.is_some() {
            return Ok(separate);
        }
        Ok(conn
            .query_row(
                "SELECT assistant_text FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3
               AND execution_harness=?4 AND status='completed' AND assistant_text IS NOT NULL",
                params![local, self.session, self.human, target.harness.name()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(super) fn reply_view(&self, conn: &Connection) -> Result<Option<Value>> {
        if let Some(reply) = self.portable_reply(conn)? {
            let text: String = reply.chars().take(2048).collect();
            let next = (text.len() < reply.len()).then_some(2048);
            return Ok(Some(
                json!({"text":text,"message_id":self.id,"next_offset":next}),
            ));
        }
        Ok(self
            .private_matrix_reply
            .as_ref()
            .map(|reply| json!({"text":reply.text,"message_id":reply.event_id})))
    }
}

pub(super) fn current_on(conn: &Connection, input: &ConversationInput) -> Result<bool> {
    let Some(target) = &input.portable else {
        return Ok(false);
    };
    let Ok((session, _)) = crate::store::presentation::entry_on(conn, input.human, input.entry)
    else {
        return Ok(false);
    };
    Ok(session == input.session
        && crate::store::presentation::entry_binding(conn, input.human, input.entry, session)?
            == target.binding)
}

pub(in crate::store) fn admitted_on(
    conn: &Connection,
    input: &ConversationInput,
    writer: &str,
) -> Result<bool> {
    Ok(!input.retired
        && current_on(conn, input)?
        && crate::store::stopping::admission_epoch_on(conn, input.entry)? == input.epoch
        && !crate::store::stopping::fenced_on(conn, input.entry)?
        && !crate::store::maintenance_writer_held_on(conn, input.entry)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?)
}

pub(in crate::store) fn portable_controller_input_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<ConversationInput> {
    let id: String = conn
        .query_row(
            "SELECT c.id FROM conversation_inputs c
             JOIN turns t ON t.id=c.local_turn AND t.session_id=c.session_id AND t.from_user_id=c.human_id
             JOIN conversation_entry_generations g ON g.session_id=t.session_id
             WHERE t.id=?1 AND c.human_id=?2 AND c.instance_id=?3
               AND c.phase='sending' AND c.retired=0 AND t.status='running'
               AND t.completed_at IS NULL AND t.execution_generation=g.generation
               AND t.native_thread_id IS NOT NULL
               AND t.execution_harness=json_extract(c.doc,'$.portable.harness')",
            params![local, human, writer],
            |row| row.get(0),
        )
        .optional()?
        .context("Controller original is unavailable for this attempt")?;
    let input = read_on(conn, &id, human)?;
    anyhow::ensure!(
        input.entry == key && admitted_on(conn, &input, writer)?,
        "Controller original or admission changed"
    );
    Ok(input)
}

pub(super) fn recover_retired_writer(conn: &Connection, writer: &str) -> Result<()> {
    conn.execute(
        "UPDATE turns SET status='failed',completed_at=?2
        WHERE status='running' AND execution_harness<>'codex' AND id IN (
            SELECT local_turn FROM conversation_inputs WHERE instance_id<>?1
             AND phase IN ('queued','sending') AND json_type(doc,'$.portable')='object')",
        params![writer, now_string()],
    )?;
    conn.execute("UPDATE sessions SET busy=0 WHERE id IN (
        SELECT session_id FROM conversation_inputs WHERE instance_id<>?1
          AND local_turn IS NOT NULL AND phase IN ('queued','sending') AND json_type(doc,'$.portable')='object')
        AND NOT EXISTS (SELECT 1 FROM turns WHERE session_id=sessions.id AND status='running')",[writer])?;
    Ok(())
}

impl Store {
    pub(crate) fn conversation_claude_reply(
        &self,
        input: &ConversationInput,
    ) -> Result<Option<Value>> {
        input.reply_view(&self.conn.lock().expect("store mutex poisoned"))
    }
}
