//! Provider quota evidence.
//!
//! A worker refusal before native submission because the provider has no
//! room (every Claude pool slot limited, or an adapter's
//! `provider_quota_exhausted`) is recorded on the retained original and in
//! `provider_exhaustion`. Gateway never moves such an original to another
//! provider (docs/provider-quota.md): it stays with its own topic and
//! provider, the human hears once with the reset, and the ordinary delivery
//! schedule delivers it there once the provider has room. The retired
//! `provider_fallbacks` table is kept read-only as history.

use super::*;
use crate::execution::Harness;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Worker refusals that mean the provider cannot take any input now.
pub(crate) fn exhaustion_reason(reason: &str) -> bool {
    matches!(
        reason,
        "claude_account_limited" | "provider_quota_exhausted"
    )
}

const SEED_EXCHANGES: i64 = 6;
const SEED_TEXT: usize = 1200;
const LEAN_SEED_MAX: usize = 24 * 1024 - 64;
const LEAN_CHECKPOINT_MAX: usize = 8 * 1024;

fn clip(text: &str, limit: usize) -> String {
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
fn neutral(text: &str) -> String {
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

pub(crate) fn display_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Codex => "Codex",
        Harness::Claude => "Claude",
        Harness::Antigravity => "Antigravity",
        Harness::Goose => "Goose",
        Harness::Muse => "Muse",
        Harness::Qwen => "Qwen",
        Harness::MiniMax => "MiniMax",
    }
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

    pub(super) fn init_provider_fallbacks(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS provider_fallbacks(
                    id TEXT PRIMARY KEY,
                    session_id INTEGER NOT NULL,
                    chat_id INTEGER NOT NULL,
                    thread_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    native TEXT NOT NULL,
                    fallback TEXT NOT NULL,
                    cause TEXT NOT NULL,
                    resets_at INTEGER NOT NULL,
                    reset_known INTEGER NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('active','returned')),
                    prior_codex_thread TEXT,
                    prior_force_fresh INTEGER,
                    fallback_codex_thread TEXT,
                    codex_seed TEXT,
                    codex_seed_turn INTEGER,
                    notice_at TEXT,
                    started_at TEXT NOT NULL,
                    ended_at TEXT);
                 CREATE UNIQUE INDEX IF NOT EXISTS provider_fallbacks_active
                    ON provider_fallbacks(session_id) WHERE state='active';
                 CREATE TABLE IF NOT EXISTS provider_exhaustion(
                    harness TEXT PRIMARY KEY,
                    until INTEGER NOT NULL,
                    reason TEXT NOT NULL,
                    observed_at TEXT NOT NULL);",
            )?;
        Ok(())
    }

    /// Remember that a provider cannot take input until the given instant.
    pub(crate) fn provider_exhaustion_record(
        &self,
        harness: Harness,
        until: i64,
        reason: &str,
    ) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "INSERT INTO provider_exhaustion(harness,until,reason,observed_at) VALUES(?1,?2,?3,?4)
             ON CONFLICT(harness) DO UPDATE SET until=excluded.until,reason=excluded.reason,
                observed_at=excluded.observed_at",
            params![harness.name(), until, reason, now_string()],
        )?;
        Ok(())
    }

    /// The instant until which the provider is known to be exhausted.
    pub(crate) fn provider_exhausted_until(&self, harness: Harness) -> Result<Option<i64>> {
        Ok(self
            .conn
            .lock()
            .expect("store mutex poisoned")
            .query_row(
                "SELECT until FROM provider_exhaustion WHERE harness=?1 AND until>?2",
                params![harness.name(), Utc::now().timestamp()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The provider exhaustion recorded on a retained original, if any:
    /// the refusing harness and its reset (seconds), when the worker named one.
    pub(crate) fn provider_exhaustion_of(
        &self,
        id: &str,
        human: i64,
    ) -> Result<Option<(Harness, Option<i64>)>> {
        let doc: Option<String> = self
            .conn
            .lock()
            .expect("store mutex poisoned")
            .query_row(
                "SELECT json_extract(i.doc,'$.provider_exhausted') FROM interaction_instructions i
                 JOIN interaction_sources x ON x.id=i.input_id WHERE i.id=?1 AND x.human_id=?2",
                params![id, human],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(doc) = doc else {
            return Ok(None);
        };
        let value: Value = serde_json::from_str(&doc)?;
        let Some(harness) = value["harness"]
            .as_str()
            .and_then(|name| serde_json::from_value::<Harness>(Value::from(name)).ok())
        else {
            return Ok(None);
        };
        Ok(Some((harness, value["resets_at"].as_i64())))
    }
}
