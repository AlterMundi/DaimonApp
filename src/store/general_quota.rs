//! The Codex-served general conversation and the OpenAI usage limit.
//!
//! When Codex refuses a turn of the general conversation at its usage limit
//! and no native work was observed in that turn (no message, tool, approval
//! or question), Gateway retains the refusal once. It is continued exactly
//! once: on Claude while a provider fallback serves the general, or on Codex
//! after its reset. A refusal with observed work is never continued. See
//! docs/provider-fallback.md#the-general-conversation.

use super::*;
use serde_json::json;

/// The general delivery kind of a continued Codex usage-limit refusal.
pub(crate) const QUOTA_KIND: &str = "quota_continuation";

/// Refusals older than this are not continued automatically.
const RETENTION_SECONDS: i64 = 8 * 86400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GeneralQuotaRefusal {
    pub local_turn: i64,
    pub session: i64,
    pub human: i64,
    pub native_thread: String,
    pub native_turn: String,
    pub prompt: String,
    pub resets_at: i64,
    pub state: String,
    pub continued_via: Option<String>,
    /// The Telegram message of the refused original, for replies and notices.
    pub origin_message: Option<i64>,
}

const COLUMNS: &str = "r.local_turn,r.session_id,r.human,r.native_thread,r.native_turn,r.prompt,r.resets_at,r.state,r.continued_via,r.origin_message";

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<GeneralQuotaRefusal> {
    Ok(GeneralQuotaRefusal {
        local_turn: r.get(0)?,
        session: r.get(1)?,
        human: r.get(2)?,
        native_thread: r.get(3)?,
        native_turn: r.get(4)?,
        prompt: r.get(5)?,
        resets_at: r.get(6)?,
        state: r.get(7)?,
        continued_via: r.get(8)?,
        origin_message: r.get(9)?,
    })
}

/// The human original that a Claude quota continuation of the general
/// carries: the conversation input of the refused Codex turn. It holds only
/// while this exact continuation delivery is being sent by this writer, the
/// refusal was continued on Claude, and the original is still the accepted,
/// unretired input of that refused turn on the same Codex thread. Its entry
/// binding is the Codex thread, where the original was captured.
pub(in crate::store) fn quota_continuation_input_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<Option<super::ConversationInput>> {
    if super::general_deliveries::general_delivery_controller_on(conn, local, key, human, writer)?
        != Some(crate::execution::Harness::Claude)
    {
        return Ok(None);
    }
    let selected: Option<(String, i64, String)> = conn
        .query_row(
            "SELECT c.id,r.local_turn,r.native_thread FROM general_deliveries d
             JOIN general_quota_refusals r ON CAST(r.local_turn AS TEXT)=d.source
               AND r.session_id=d.session_id AND r.human=d.human_id
             JOIN conversation_inputs c ON c.local_turn=r.local_turn AND c.session_id=r.session_id
               AND c.human_id=r.human AND c.native_thread=r.native_thread
             WHERE d.local_turn=?1 AND d.kind=?2 AND d.harness='claude' AND d.phase='sending'
               AND d.human_id=?3 AND d.instance_id=?4
               AND r.state='continued' AND r.continued_via='claude'
               AND c.retired=0 AND c.phase='accepted'",
            params![local, QUOTA_KIND, human, writer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((id, refused, native)) = selected else {
        return Ok(None);
    };
    let input = super::conversation_inputs::read_on(conn, &id, human)?;
    anyhow::ensure!(
        input.entry == key
            && input.portable.is_none()
            && input.private_matrix.is_none()
            && input.local_turn == Some(refused)
            && input.native == native,
        "Quota continuation original changed"
    );
    Ok(Some(input))
}

impl Store {
    pub(super) fn init_general_quota(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS general_quota_refusals(
                    local_turn INTEGER PRIMARY KEY,
                    session_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    native_thread TEXT NOT NULL,
                    native_turn TEXT NOT NULL,
                    prompt TEXT NOT NULL,
                    resets_at INTEGER NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('retained','continued','superseded')),
                    continued_via TEXT,
                    observed_at INTEGER NOT NULL,
                    continued_at TEXT,
                    notice_at TEXT,
                    origin_message INTEGER);",
            )?;
        Ok(())
    }

    /// Retain one Codex usage-limit refusal of a general turn in which no
    /// native work was observed. The prompt is the local turn's own input.
    pub(crate) fn general_quota_refusal_record(
        &self,
        local: i64,
        human: i64,
        native_thread: &str,
        native_turn: &str,
        resets_at: i64,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let fresh = tx.execute(
            "INSERT OR IGNORE INTO general_quota_refusals(local_turn,session_id,human,native_thread,
                native_turn,prompt,resets_at,state,observed_at,origin_message)
             SELECT t.id,t.session_id,?2,?3,?4,t.prompt,?5,'retained',?6,
                (SELECT json_extract(u.payload_json,'$.message.message_id') FROM incoming_updates u
                  WHERE u.turn_id=t.id ORDER BY u.update_id LIMIT 1) FROM turns t
              WHERE t.id=?1 AND t.from_user_id=?2 AND length(trim(t.prompt))>0",
            params![local, human, native_thread, native_turn, resets_at, Utc::now().timestamp()],
        )? == 1;
        if fresh {
            tx.execute(
                "INSERT INTO audit_log(actor_user_id,action,details_json,created_at)
                 VALUES(?1,'general_quota_refused',?2,?3)",
                params![
                    human,
                    json!({"local_turn":local,"native_turn":native_turn,"resets_at":resets_at})
                        .to_string(),
                    now_string()
                ],
            )?;
        }
        tx.commit()?;
        Ok(fresh)
    }

    /// The newest retained refusal of this general conversation, once no
    /// turn of it is running. Older retained refusals are superseded when
    /// this one is claimed.
    pub(crate) fn general_quota_refusal_due(
        &self,
        entry: SessionKey,
        human: i64,
    ) -> Result<Option<GeneralQuotaRefusal>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM general_quota_refusals r JOIN sessions s ON s.id=r.session_id
                      WHERE s.chat_id=?1 AND s.thread_id=?2 AND r.human=?3 AND r.state='retained'
                        AND r.observed_at>=?4 AND s.busy=0
                        AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=r.session_id
                            AND t.status='running')
                      ORDER BY r.local_turn DESC LIMIT 1"
                ),
                params![
                    entry.chat_id,
                    entry.thread_id,
                    human,
                    Utc::now().timestamp() - RETENTION_SECONDS
                ],
                read_row,
            )
            .optional()?)
    }

    /// A refusal already continued on Claude, for a known-unsent requeue.
    pub(crate) fn general_quota_refusal_on_claude(
        &self,
        entry: SessionKey,
        human: i64,
    ) -> Result<Vec<GeneralQuotaRefusal>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut rows = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM general_quota_refusals r JOIN sessions s ON s.id=r.session_id
              JOIN general_deliveries d ON d.kind=?4 AND d.source=CAST(r.local_turn AS TEXT)
              WHERE s.chat_id=?1 AND s.thread_id=?2 AND r.human=?3 AND r.state='continued'
                AND r.continued_via='claude' AND d.phase='retained_unsent' AND d.requeues<3
              ORDER BY r.local_turn"
        ))?;
        let rows = rows
            .query_map(
                params![entry.chat_id, entry.thread_id, human, QUOTA_KIND],
                read_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A refusal the retired provider fallback continued on Claude whose
    /// delivery is still known unsent, on a general now served by Codex: the
    /// delivery is superseded and the refusal is retained again, so it
    /// continues once on its own Codex thread. An uncertain delivery is never
    /// reopened.
    pub(crate) fn general_quota_refusal_reopen_on_codex(
        &self,
        entry: SessionKey,
        human: i64,
    ) -> Result<usize> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let turns: Vec<i64> = tx
            .prepare(
                "SELECT r.local_turn FROM general_quota_refusals r JOIN sessions s ON s.id=r.session_id
                  JOIN general_deliveries d ON d.kind=?4 AND d.source=CAST(r.local_turn AS TEXT)
                  WHERE s.chat_id=?1 AND s.thread_id=?2 AND r.human=?3 AND r.state='continued'
                    AND r.continued_via='claude' AND d.phase IN ('retained','retained_unsent')",
            )?
            .query_map(
                params![entry.chat_id, entry.thread_id, human, QUOTA_KIND],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<_>>()?;
        for local in &turns {
            tx.execute(
                "UPDATE general_deliveries SET phase='superseded',updated_at=?3
                  WHERE kind=?1 AND source=CAST(?2 AS TEXT) AND phase IN ('retained','retained_unsent')",
                params![QUOTA_KIND, local, now_string()],
            )?;
            tx.execute(
                "UPDATE general_quota_refusals SET state='retained',continued_via=NULL,continued_at=NULL
                  WHERE local_turn=?1 AND state='continued' AND continued_via='claude'",
                [local],
            )?;
        }
        tx.commit()?;
        Ok(turns.len())
    }

    /// Claim the one continuation of a retained refusal on `via` (codex or
    /// claude). Older retained refusals of the same session are superseded.
    pub(crate) fn general_quota_refusal_claim(&self, local: i64, via: &str) -> Result<bool> {
        anyhow::ensure!(
            matches!(via, "codex" | "claude"),
            "Unknown continuation route"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let claimed = tx.execute(
            "UPDATE general_quota_refusals SET state='continued',continued_via=?2,continued_at=?3
              WHERE local_turn=?1 AND state='retained'",
            params![local, via, now_string()],
        )? == 1;
        if claimed {
            tx.execute(
                "UPDATE general_quota_refusals SET state='superseded'
                  WHERE state='retained' AND local_turn<?1
                    AND session_id=(SELECT session_id FROM general_quota_refusals WHERE local_turn=?1)",
                [local],
            )?;
            tx.execute(
                "INSERT INTO audit_log(actor_user_id,action,details_json,created_at)
                 VALUES(NULL,'general_quota_continued',?1,?2)",
                params![
                    json!({"local_turn":local,"via":via}).to_string(),
                    now_string()
                ],
            )?;
        }
        tx.commit()?;
        Ok(claimed)
    }

    /// Return a Codex claim whose local queueing failed before any native
    /// submission, so the next pass continues it.
    pub(crate) fn general_quota_refusal_release(&self, local: i64) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE general_quota_refusals SET state='retained',continued_via=NULL,continued_at=NULL
              WHERE local_turn=?1 AND state='continued' AND continued_via='codex'",
            [local],
        )?;
        Ok(())
    }

    /// A general delivery that is known unsent may be queued again (at most
    /// three automatic requeues).
    pub(crate) fn general_delivery_requeue_allowed(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .lock()
            .expect("store mutex poisoned")
            .query_row(
                "SELECT phase IN ('retained','retained_unsent') AND requeues<3
                   FROM general_deliveries WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Claim the one "saved, resumes at the reset" notice of a refusal.
    pub(crate) fn general_quota_notice_once(&self, local: i64) -> Result<bool> {
        Ok(self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE general_quota_refusals SET notice_at=?2 WHERE local_turn=?1 AND notice_at IS NULL",
            params![local, now_string()],
        )? == 1)
    }

    /// One retained refusal (any state).
    #[cfg(test)]
    pub(crate) fn general_quota_refusal(&self, local: i64) -> Result<Option<GeneralQuotaRefusal>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM general_quota_refusals r WHERE r.local_turn=?1"),
                [local],
                read_row,
            )
            .optional()?)
    }

    /// Record that a general Claude turn carries the still-pending
    /// continuity seed (a provider fallback's start block).
    pub(crate) fn continuity_seed_carried(
        &self,
        seed: &super::ContinuitySeed,
        local: i64,
        input: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        super::continuity_seed::record_delivery_on(&conn, seed, local, input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_continued_once_and_supersedes_older_ones() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let key = SessionKey::new(100, Some(1));
        let session = store.ensure_session(key, 100, &defaults)?;
        let turn = |prompt: &str, status: &str| -> Result<i64> {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at) VALUES(?1,100,?2,?3,?4)",
                params![session.id, prompt, status, now_string()],
            )?;
            Ok(conn.last_insert_rowid())
        };
        let older = turn("older question", "failed")?;
        let newer = turn("newer question", "failed")?;
        let reset = Utc::now().timestamp() + 60;
        assert!(store.general_quota_refusal_record(older, 100, "thread", "t1", reset)?);
        assert!(store.general_quota_refusal_record(newer, 100, "thread", "t2", reset)?);
        assert!(
            !store.general_quota_refusal_record(newer, 100, "thread", "t2", reset)?,
            "retained once"
        );
        // Another human's turn is never retained for this one.
        assert!(!store.general_quota_refusal_record(newer + 1, 100, "thread", "t3", reset)?);
        let running = turn("in flight", "running")?;
        assert!(
            store.general_quota_refusal_due(key, 100)?.is_none(),
            "waits for an idle general"
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE turns SET status='completed' WHERE id=?1", [running])?;
        let due = store
            .general_quota_refusal_due(key, 100)?
            .expect("the newest refusal is due");
        assert_eq!(
            (due.local_turn, due.prompt.as_str()),
            (newer, "newer question")
        );
        assert!(store.general_quota_refusal_claim(newer, "codex")?);
        assert!(
            !store.general_quota_refusal_claim(newer, "claude")?,
            "continued once"
        );
        assert!(
            store.general_quota_refusal_due(key, 100)?.is_none(),
            "older ones are superseded"
        );
        assert_eq!(
            store.general_quota_refusal(older)?.unwrap().state,
            "superseded"
        );
        // A Codex claim whose queueing failed is retained again.
        store.general_quota_refusal_release(newer)?;
        assert_eq!(
            store
                .general_quota_refusal_due(key, 100)?
                .unwrap()
                .local_turn,
            newer
        );
        Ok(())
    }
}
