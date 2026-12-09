//! Continuity text for a fresh native session of a topic whose retained
//! session grew past the owner's context threshold.

use super::*;
use sha2::{Digest, Sha256};

pub(super) const SEED_EXCHANGES: i64 = 6;
pub(super) const SEED_TEXT: usize = 1200;
const LEAN_SEED_MAX: usize = 24 * 1024 - 64;
const LEAN_CHECKPOINT_MAX: usize = 8 * 1024;

pub(super) fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Quoted source text that cannot forge a worker marker.
pub(super) fn neutral(text: &str) -> String {
    [
        "[Gateway original ",
        "[Gateway continuity block",
        "[end Gateway continuity block]",
    ]
    .iter()
    .fold(text.to_owned(), |text, marker| {
        text.replace(marker, &format!("[quoted {}", &marker[1..]))
    })
}

impl Store {
    /// Continuity text for a fresh native session of a topic whose retained
    /// session grew past the owner's context threshold: the topic checkpoint
    /// (CONTINUITY.md), its Gateway goal and the latest completed exchanges.
    /// Returns the bounded marker-free text and its SHA-256.
    pub(crate) fn lean_resume_seed(
        &self,
        key: SessionKey,
        session: i64,
        human: i64,
        checkpoint: Option<&str>,
    ) -> Result<(String, String)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut text = String::from(
            "Fresh native session for this same topic and workspace. The previous native session \
             grew past the owner's context threshold; it is preserved as history and was not \
             deleted. Continue from the checkpoint and the most recent exchanges below. Effects \
             whose outcome is uncertain stay uncertain.\n",
        );
        if let Some(checkpoint) = checkpoint.filter(|text| !text.trim().is_empty()) {
            text.push_str(&format!(
                "\nTopic checkpoint (CONTINUITY.md):\n{}\n",
                clip(checkpoint, LEAN_CHECKPOINT_MAX)
            ));
        }
        if let Some((objective, status)) = conn
            .query_row(
                "SELECT objective,status FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2 AND human_id=?3",
                params![key.chat_id, key.thread_id, human],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            text.push_str(&format!(
                "\nTopic goal ({status}):\n{}\n",
                clip(&objective, 2000)
            ));
        }
        let mut rows = conn.prepare(
            "SELECT prompt,assistant_text,execution_harness,started_at FROM turns
             WHERE session_id=?1 AND from_user_id=?2 AND status='completed'
               AND assistant_text IS NOT NULL
             ORDER BY id DESC LIMIT ?3",
        )?;
        let mut exchanges = rows
            .query_map(params![session, human, SEED_EXCHANGES], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        exchanges.reverse();
        if exchanges.is_empty() {
            text.push_str("\nNo completed exchange is retained for this topic.\n");
        } else {
            text.push_str("\nMost recent completed exchanges, oldest first:\n");
        }
        for (prompt, reply, harness, started) in exchanges {
            text.push_str(&format!(
                "\n[{started} · {}]\nHuman: {}\nDaimon: {}\n",
                harness.as_deref().unwrap_or("codex"),
                clip(&prompt, 2 * SEED_TEXT),
                clip(&reply, 2 * SEED_TEXT)
            ));
        }
        let text = clip(&neutral(&text), LEAN_SEED_MAX);
        let sha = format!("{:x}", Sha256::digest(text.as_bytes()));
        Ok((text, sha))
    }
}
