//! The order of one person's originals in a Codex conversation, whatever the
//! surface: that of `original_ingress_order`.
use super::*;

/// Where an original is that has not reached its execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OriginalState {
    /// Received and still being dispatched.
    Arriving,
    /// Offered to this turn, without a receipt yet.
    Offered(i64),
    /// For the worker's queue.
    Queued,
}

/// An app original by its id, a Telegram one by its update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OriginalId {
    App(String),
    Telegram(i64),
}

impl Store {
    /// The place of an app original received now and captured later.
    pub(crate) fn reserve_app_place(&self, id: &str) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "INSERT OR IGNORE INTO original_ingress_order(channel,event_id) VALUES('conversation',?1)",
            [id],
        )?;
        Ok(())
    }

    /// Its place among the originals. None for what has none here: a control
    /// of the app, or an original of a Claude-served general.
    pub(crate) fn original_place(&self, id: &OriginalId) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(match id {
            OriginalId::App(id) => conn.query_row(
                "SELECT o.id FROM original_ingress_order o JOIN conversation_inputs c ON c.id=o.event_id
                 WHERE o.channel='conversation' AND o.event_id=?1
                   AND json_type(c.doc,'$.portable') IS NOT 'object'",
                [id],
                |r| r.get(0),
            ),
            OriginalId::Telegram(update) => conn.query_row(
                "SELECT id FROM original_ingress_order WHERE channel='telegram' AND event_id=?1",
                [update.to_string()],
                |r| r.get(0),
            ),
        }
        .optional()?)
    }

    /// Steers offered to `turn` that it never read, by their client message ids.
    /// One whose receipt timed out has a known outcome now: it was not sent, so
    /// it waits for its place in the queue as any refused one.
    pub(crate) fn steers_never_sent(&self, turn: i64, ids: &[&str]) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        for id in ids {
            if let Some(id) = id.strip_prefix("conversation:") {
                conn.execute(
                    "UPDATE conversation_inputs SET phase='steering'
                     WHERE id=?1 AND local_turn=?2 AND instance_id=?3 AND phase='uncertain'",
                    params![id, turn, self.instance_id],
                )?;
            } else if let Some(update) = id
                .strip_prefix("telegram:")
                .and_then(|id| id.rsplit(':').next())
            {
                conn.execute(
                    "UPDATE incoming_updates SET status='steering',updated_at=?4
                     WHERE update_id=?1 AND turn_id=?2 AND instance_id=?3 AND status='undetermined'",
                    params![update, turn, self.instance_id, now_string()],
                )?;
            }
        }
        Ok(())
    }

    /// The originals of this person in this conversation that came before
    /// `place` and have not reached their execution, in order. Not counted:
    /// Telegram files and voice, which take longer to prepare and do not hold
    /// back the text sent meanwhile (the person is told), and commands while
    /// they are dispatched. Uncertain ones are not waiting for anything.
    pub(crate) fn originals_waiting(
        &self,
        key: SessionKey,
        human: i64,
        place: i64,
    ) -> Result<Vec<(i64, OriginalId, OriginalState)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare_cached(
            "SELECT o.id,c.id,NULL,c.phase,c.local_turn FROM conversation_inputs c
             JOIN sessions s ON s.id=c.session_id
             JOIN original_ingress_order o ON o.channel='conversation' AND o.event_id=c.id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND c.human_id=?3 AND c.instance_id=?4
               AND c.retired=0 AND o.id<?5 AND json_type(c.doc,'$.portable') IS NOT 'object'
               AND (c.phase='steering' OR (c.phase='queued'
                 AND json_extract(c.doc,'$.queue_start_claimed') IS NULL))
             UNION ALL
             SELECT o.id,NULL,u.update_id,u.status,u.turn_id FROM incoming_updates u
             JOIN original_ingress_order o ON o.channel='telegram' AND o.event_id=CAST(u.update_id AS TEXT)
             WHERE u.status IN ('received','processing','steering','queued') AND u.instance_id=?4
               AND o.id<?5
               AND json_extract(u.payload_json,'$.message.chat.id')=?1
               AND COALESCE(json_extract(u.payload_json,'$.message.message_thread_id'),0)=?2
               AND json_extract(u.payload_json,'$.message.from.id')=?3
               AND json_type(u.payload_json,'$.message.text')='text'
               AND (u.status IN ('steering','queued')
                 OR json_extract(u.payload_json,'$.message.text') NOT LIKE '/%')
             ORDER BY 1",
        )?;
        query
            .query_map(
                params![key.chat_id, key.thread_id, human, self.instance_id, place],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                    ))
                },
            )?
            .map(|row| {
                let (place, app, update, state, turn) = row?;
                let id = match (app, update) {
                    (Some(id), _) => OriginalId::App(id),
                    (None, Some(update)) => OriginalId::Telegram(update),
                    (None, None) => anyhow::bail!("Waiting original without its identity"),
                };
                let state = match (state.as_str(), turn) {
                    ("steering", Some(turn)) => OriginalState::Offered(turn),
                    ("queued", _) => OriginalState::Queued,
                    _ => OriginalState::Arriving,
                };
                Ok((place, id, state))
            })
            .collect()
    }
}
