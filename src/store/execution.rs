//! Read current execution authority from the existing conversation journal.
use super::*;
use crate::execution::{ExecutionBinding, Harness};

pub(super) struct BindingRead {
    pub execution: ExecutionBinding,
}

/// The Codex adapter's compatibility reader. The native value is meaningful
/// only in the selected harness. No new binding or conversation is created.
pub(super) fn binding_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
) -> Result<Option<BindingRead>> {
    let selected: Option<(i64, Option<String>, bool)> = conn
        .query_row(
            "SELECT s.id,s.codex_thread_id,s.force_fresh_thread
             FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1",
            params![key.chat_id, key.thread_id, human],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    selected
        .map(|(conversation_id, native_session, reset)| {
            let revision = super::presentation::entry_binding(conn, human, key, conversation_id)?;
            let execution = ExecutionBinding {
                conversation_id,
                revision,
                harness: Harness::Codex,
                native_session: if reset { None } else { native_session.clone() },
                body: None,
            };
            // Existing Observer history may still contain an old Codex ID
            // after reset. It is evidence, never current execution authority.
            Ok(BindingRead { execution })
        })
        .transpose()
}

impl Store {
    pub(crate) fn execution_binding(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<ExecutionBinding>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let binding = binding_on(&tx, key, human)?.map(|read| read.execution);
        tx.commit()?;
        Ok(binding)
    }
}
