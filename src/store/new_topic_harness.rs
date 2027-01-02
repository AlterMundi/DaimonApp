//! The owner's default harness for topics Gateway sees for the first time.
//!
//! `interaction.new_topic_harness` selects the harness of every topic of the
//! owner's chat whose session Gateway creates after the selection: a forum
//! topic the human opens in Telegram, `/topic` or a controller
//! creation. A native `/fork` and a `/fork` handoff carry Codex context and
//! clear it. The choice is recorded with the new session, in the same
//! transaction, so it is frozen per topic: a later change of the key moves no
//! existing topic, and a topic created before the key keeps its harness.
//! Explicit choices still win: a configured target or arbiter topic is never
//! defaulted, and a creation's explicit `empty_profile` harness supersedes the
//! record. A default harness whose provider is exhausted when the topic is
//! first seen gives way to another available one (Codex, or Claude through its
//! interaction-direct worker); Codex is never recorded, its choice is the
//! absence of a record. See docs/interaction.md#default-harness-for-new-topics.
use super::*;
use crate::execution::Harness;
use crate::interaction::InteractionConfig;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewTopicPolicy {
    pub chat_id: i64,
    pub entry_topic: i64,
    pub human_id: i64,
    /// The default harness: the selected one, or Codex when none is.
    pub harness: Harness,
    /// The harnesses a new topic can run on, in preference order: Codex and,
    /// with its interaction-direct worker, Claude.
    pub available: Vec<Harness>,
    /// Topics the owner configured explicitly (targets and arbiters).
    pub explicit: Vec<i64>,
}

impl NewTopicPolicy {
    /// The policy of a validated profile; none when new topics can only run
    /// on Codex (no harness selected and no interaction-direct Claude worker).
    pub(crate) fn from_config(cfg: &InteractionConfig) -> Option<Self> {
        let harness = cfg.new_topic_harness().unwrap_or(Harness::Codex);
        let mut available = vec![Harness::Codex];
        if cfg
            .claude_foreground
            .as_ref()
            .is_some_and(|worker| worker.interaction_direct)
        {
            available.push(Harness::Claude);
        }
        if !harness.is_portable() && available.len() == 1 {
            return None;
        }
        Some(Self {
            chat_id: cfg.chat_id,
            entry_topic: cfg.topic_id,
            human_id: cfg.human_id,
            harness,
            available,
            explicit: cfg
                .targets
                .iter()
                .map(|target| target.topic_id)
                .chain(cfg.arbiter_topics.iter().map(|topic| topic.topic_id))
                .collect(),
        })
    }

    pub(crate) fn applies(&self, key: SessionKey, creator: i64) -> bool {
        key.chat_id == self.chat_id
            && key.thread_id > 0
            && key.thread_id != self.entry_topic
            && creator == self.human_id
            && !self.explicit.contains(&key.thread_id)
    }
}

fn parse(value: String) -> rusqlite::Result<Harness> {
    serde_json::from_value(serde_json::Value::String(value)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn exhausted_on(conn: &Connection, harness: Harness) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM provider_exhaustion WHERE harness=?1 AND until>?2)",
        params![harness.name(), Utc::now().timestamp()],
        |r| r.get(0),
    )?)
}

/// The harness of a topic first seen now: the default, unless its provider is
/// exhausted and another available one is not; the default when none is.
fn choose_on(conn: &Connection, policy: &NewTopicPolicy) -> Result<Harness> {
    if !exhausted_on(conn, policy.harness)? {
        return Ok(policy.harness);
    }
    for &harness in &policy.available {
        if harness != policy.harness && !exhausted_on(conn, harness)? {
            return Ok(harness);
        }
    }
    Ok(policy.harness)
}

/// Record the chosen harness for a session just inserted for `key`. Codex
/// is the absence of a record.
pub(super) fn record_on(
    conn: &Connection,
    policy: &NewTopicPolicy,
    key: SessionKey,
    creator: i64,
    session: i64,
) -> Result<()> {
    if !policy.applies(key, creator) {
        return Ok(());
    }
    let harness = choose_on(conn, policy)?;
    if harness.is_portable() {
        conn.execute(
            "INSERT OR IGNORE INTO new_topic_harness(session_id,harness,recorded_at) VALUES(?1,?2,?3)",
            params![session, harness.name(), now_string()],
        )?;
    }
    Ok(())
}

/// The defaulted topics of the owner's chat: (topic, title, harness).
pub(super) fn owned_on(
    conn: &Connection,
    cfg: &InteractionConfig,
) -> Result<Vec<(i64, Option<String>, Harness)>> {
    let mut q = conn.prepare_cached(
        "SELECT s.thread_id,s.session_title,n.harness FROM new_topic_harness n
         JOIN sessions s ON s.id=n.session_id JOIN users u ON u.tg_user_id=s.creator_user_id
         WHERE s.creator_user_id=?1 AND u.allowed=1 AND s.chat_id=?2 AND s.thread_id>0
           AND s.thread_id!=?3 ORDER BY s.thread_id",
    )?;
    let rows = q.query_map(params![cfg.human_id, cfg.chat_id, cfg.topic_id], |r| {
        Ok((r.get(0)?, r.get(1)?, parse(r.get(2)?)?))
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

impl Store {
    pub(super) fn init_new_topic_harness(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS new_topic_harness(
               session_id INTEGER PRIMARY KEY REFERENCES sessions(id),
               harness TEXT NOT NULL,
               recorded_at TEXT NOT NULL);",
        )?;
        Ok(())
    }

    /// Select the owner's policy once, at startup, before any topic is seen.
    pub(crate) fn set_new_topic_policy(&self, policy: NewTopicPolicy) -> Result<()> {
        self.new_topic_policy
            .set(policy)
            .map_err(|_| anyhow!("The new-topic harness policy is already selected"))
    }

    /// Every harness recorded for the owner's topics, for the startup check
    /// that each still has its configured direct worker.
    pub(crate) fn recorded_new_topic_harnesses(
        &self,
        cfg: &InteractionConfig,
    ) -> Result<Vec<Harness>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut found = vec![];
        for (_, _, harness) in owned_on(&conn, cfg)? {
            if !found.contains(&harness) {
                found.push(harness);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(extra: serde_json::Value) -> InteractionConfig {
        let mut value = json!({"human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"name":"Configured","topic_id":9}]});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn claude_worker() -> serde_json::Value {
        json!({"transport":{"command":["/bin/true"],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/bin/true"],"interaction_direct":true})
    }

    #[test]
    fn the_key_is_codex_or_claude_with_its_direct_worker() {
        assert!(config(json!({})).validate().is_ok());
        assert!(
            config(json!({"new_topic_harness":"codex"}))
                .validate()
                .is_ok()
        );
        assert!(
            config(json!({"new_topic_harness":"claude"}))
                .validate()
                .is_err()
        );
        let selected =
            config(json!({"new_topic_harness":"claude","claude_foreground":claude_worker()}));
        selected.validate().unwrap();
        assert_eq!(
            NewTopicPolicy::from_config(&selected).map(|p| p.harness),
            Some(Harness::Claude)
        );
        let mut indirect = claude_worker();
        indirect["interaction_direct"] = json!(false);
        assert!(
            config(json!({"new_topic_harness":"claude","claude_foreground":indirect}))
                .validate()
                .is_err()
        );
        assert!(
            config(json!({"new_topic_harness":"muse"}))
                .validate()
                .is_err()
        );
        assert!(
            serde_json::from_value::<InteractionConfig>(
                json!({"human_id":100,"chat_id":100,"topic_id":1,"new_topic_harness":"gpt"})
            )
            .is_err()
        );
        // Codex selected explicitly is today's default: nothing is recorded.
        assert!(
            NewTopicPolicy::from_config(&config(json!({"new_topic_harness":"codex"}))).is_none()
        );
    }
}
