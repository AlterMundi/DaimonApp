//! The owner's default harness for topics Gateway sees for the first time.
//!
//! `interaction.new_topic_harness` selects the harness of every topic of the
//! owner's chat whose session Gateway creates after the selection: a forum
//! topic the human opens in Telegram, `/topic` or a controller
//! creation. A native `/fork`, a `/fork` handoff and `/merge --new` carry Codex
//! context and clear it. The choice is recorded with the new session, in the same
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
use crate::interaction::{ForegroundConfig, ForegroundEngine, InteractionConfig};

fn recorded_on(conn: &Connection, key: SessionKey, human: i64) -> Result<Option<Harness>> {
    conn.query_row(
        "SELECT n.harness FROM new_topic_harness n JOIN sessions s ON s.id=n.session_id
         JOIN users u ON u.tg_user_id=s.creator_user_id
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1",
        params![key.chat_id, key.thread_id, human],
        |r| parse(r.get(0)?),
    )
    .optional()
    .map_err(Into::into)
}

/// The harness other than Codex that serves the next turn of this topic, with
/// its worker; `None` is Codex. Its creation's worker first, then its
/// configured target, then what was recorded when it was first seen. Neither
/// the harness of its last turn nor its model selection take part.
pub(crate) fn portable_topic_on<'a>(
    conn: &Connection,
    profile: &'a InteractionConfig,
    key: SessionKey,
) -> Result<Option<(ForegroundEngine, &'a ForegroundConfig)>> {
    let direct = |harness| {
        let engine = ForegroundEngine::for_harness(harness)?;
        let worker = profile
            .foreground(engine)
            .filter(|worker| worker.interaction_direct)?;
        Some((engine, worker))
    };
    let mut explicit = None;
    if profile.chat_id == key.chat_id {
        explicit = super::creation::empty_topic_profile_on(conn, key, profile.human_id)?;
        if let Some(selected) = explicit
            .as_ref()
            .filter(|selected| selected.harness.is_portable())
        {
            return Ok(direct(selected.harness));
        }
    }
    if let Some(route) = profile.portable_route(key) {
        return Ok(Some(route));
    }
    // A topic first seen after the owner selected a new-topic harness, with no
    // explicit creation worker and no configured target of its own.
    if explicit.is_some()
        || profile.chat_id != key.chat_id
        || key == profile.entry()
        || profile.target(key.thread_id).is_some()
    {
        return Ok(None);
    }
    Ok(recorded_on(conn, key, profile.human_id)?.and_then(direct))
}

/// The harness of the next turn of any conversation, the general too, and its
/// worker when it is not Codex.
pub(crate) fn next_harness_on<'a>(
    conn: &Connection,
    profile: &'a InteractionConfig,
    key: SessionKey,
) -> Result<(Harness, Option<(ForegroundEngine, &'a ForegroundConfig)>)> {
    if let Some(worker) = profile.general_claude(key) {
        return Ok((Harness::Claude, Some((ForegroundEngine::Claude, worker))));
    }
    if let Some((engine, worker)) = portable_topic_on(conn, profile, key)? {
        return Ok((engine.harness(), Some((engine, worker))));
    }
    // The Gateway refuses its turns too: it never falls through to Codex.
    if let Some(retained) = super::creation::empty_topic_profile_on(conn, key, profile.human_id)?
        .filter(|retained| retained.harness.is_portable())
    {
        anyhow::bail!(
            "This topic was created for {}, which has no worker in this Gateway",
            retained.harness.name()
        );
    }
    Ok((Harness::Codex, None))
}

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

    /// The owner selected a harness other than Codex for this new topic.
    pub(crate) fn new_topic_policy_applies(&self, key: SessionKey, creator: i64) -> bool {
        self.new_topic_policy
            .get()
            .is_some_and(|policy| policy.harness.is_portable() && policy.applies(key, creator))
    }

    /// A harness may be recorded for this topic when its session starts,
    /// including a quota-aware choice away from an exhausted Codex default.
    pub(crate) fn new_topic_record_applies(&self, key: SessionKey, creator: i64) -> bool {
        self.new_topic_policy
            .get()
            .is_some_and(|policy| policy.applies(key, creator))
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

    /// The harness recorded for this owned topic when Gateway first saw it.
    pub(crate) fn new_topic_harness(&self, key: SessionKey, human: i64) -> Result<Option<Harness>> {
        recorded_on(&self.conn.lock().expect("store mutex poisoned"), key, human)
    }

    /// See [`portable_topic_on`].
    pub(crate) fn portable_topic<'a>(
        &self,
        profile: &'a InteractionConfig,
        key: SessionKey,
    ) -> Result<Option<(ForegroundEngine, &'a ForegroundConfig)>> {
        portable_topic_on(
            &self.conn.lock().expect("store mutex poisoned"),
            profile,
            key,
        )
    }

    /// An operation that carries Codex native context into a new topic (a
    /// native `/fork`, a `/fork` handoff) keeps that topic on Codex.
    pub(crate) fn clear_new_topic_harness(&self, key: SessionKey, human: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "DELETE FROM new_topic_harness WHERE session_id=(
               SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3)",
            params![key.chat_id, key.thread_id, human],
        )? == 1)
    }

    /// An owned topic that has not started any work and does not run in its
    /// own conversation folder yet, whatever harness it was first seen with.
    pub(crate) fn new_topic_folder_pending(&self, key: SessionKey, human: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s
               JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
               AND s.busy=0 AND s.codex_thread_id IS NULL
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id)
               AND (s.topic_folder IS NULL OR s.topic_folder_owner!=?3
                    OR substr(s.cwd,1,length(s.topic_folder))!=s.topic_folder))",
            params![key.chat_id, key.thread_id, human],
            |r| r.get(0),
        )?)
    }

    /// Start a pristine topic in the folder reserved for it.
    pub(crate) fn adopt_new_topic_folder(
        &self,
        key: SessionKey,
        human: i64,
        folder: &Path,
        cwd: &Path,
    ) -> Result<()> {
        anyhow::ensure!(
            cwd.starts_with(folder),
            "Destination directory must be inside its topic workspace"
        );
        let folder = folder.to_str().context("Topic folder is not UTF-8")?;
        let cwd = cwd.to_str().context("Topic directory is not UTF-8")?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        ensure_cwd_unshared_on(&conn, key, Path::new(cwd))?;
        let changed = conn.execute(
            "UPDATE sessions SET cwd=?5,updated_at=?6
             WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3
               AND topic_folder=?4 AND topic_folder_owner=?3
               AND busy=0 AND codex_thread_id IS NULL
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=sessions.id)",
            params![key.chat_id, key.thread_id, human, folder, cwd, now_string()],
        )?;
        anyhow::ensure!(changed == 1, "The new topic started work or changed owner");
        Ok(())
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

    #[test]
    fn only_topics_first_seen_after_the_selection_are_recorded_and_routed() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = |chat, topic| SessionKey::new(chat, Some(topic));
        // Seen before the owner selected the key: stays on Codex.
        store.ensure_session(key(100, 5), 100, &defaults).unwrap();
        let cfg = config(json!({"new_topic_harness":"claude","claude_foreground":claude_worker()}));
        store
            .set_new_topic_policy(NewTopicPolicy::from_config(&cfg).unwrap())
            .unwrap();
        assert!(
            store
                .set_new_topic_policy(NewTopicPolicy::from_config(&cfg).unwrap())
                .is_err()
        );
        for (chat, topic, owner) in [
            (100, 5, 100),  // existing session
            (100, 1, 100),  // the general conversation
            (100, 9, 100),  // a configured target
            (100, 11, 101), // another human's topic
            (101, 12, 100), // another chat
            (100, 13, 100), // new: recorded
            (100, 14, 100), // new: recorded, then a creation chose Codex
            (100, 15, 100), // new: recorded, then a native fork kept Codex
        ] {
            store
                .ensure_session(key(chat, topic), owner, &defaults)
                .unwrap();
        }
        store
            .set_session_title(key(100, 13), Some("Fresh"))
            .unwrap();
        let recorded =
            |chat, topic, owner| store.new_topic_harness(key(chat, topic), owner).unwrap();
        assert_eq!(recorded(100, 13, 100), Some(Harness::Claude));
        for (chat, topic, owner) in [
            (100, 5, 100),
            (100, 1, 100),
            (100, 9, 100),
            (100, 11, 101),
            (101, 12, 100),
        ] {
            assert_eq!(recorded(chat, topic, owner), None, "{chat}/{topic}");
        }
        // Ensuring an existing session again records nothing new.
        assert!(store.clear_new_topic_harness(key(100, 15), 100).unwrap());
        store.ensure_session(key(100, 15), 100, &defaults).unwrap();
        assert_eq!(recorded(100, 15, 100), None);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_creations(id,human_id,entry_chat,entry_topic,input_update,phase,doc,topic,instance_id)
                 VALUES('creation-14',100,100,1,1,'committed',?1,14,'test')",
                [json!({"context":{"empty_profile":{"harness":"codex"}}}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_enrollments(human_id,entry_chat,entry_topic,target_topic,session_id,name,creation_id)
                 VALUES(100,100,1,14,(SELECT id FROM sessions WHERE chat_id=100 AND thread_id=14),'t14','creation-14')",
                [],
            )
            .unwrap();
        }
        let merged = store.interaction_profile(&cfg).unwrap();
        let harness = |topic| {
            merged
                .targets
                .iter()
                .find(|t| t.topic_id == topic)
                .map(|t| (t.name.clone(), t.harness))
        };
        assert_eq!(harness(13), Some(("Fresh".into(), Some(Harness::Claude))));
        assert_eq!(harness(14), Some(("t14".into(), Some(Harness::Codex))));
        assert_eq!(harness(9), Some(("Configured".into(), None)));
        assert_eq!(harness(5), None);
        assert_eq!(harness(15), None);
        let route = |topic| {
            merged
                .portable_route(key(100, topic))
                .map(|(engine, _)| engine)
        };
        assert!(route(13) == Some(crate::interaction::ForegroundEngine::Claude));
        assert!(route(14).is_none());
        // Removing the key later moves no recorded topic.
        let mut without = cfg.clone();
        without.new_topic_harness = None;
        assert_eq!(
            store
                .interaction_profile(&without)
                .unwrap()
                .native_harness(key(100, 13)),
            Some(Harness::Claude)
        );
    }

    /// Every way in which this Gateway gives a conversation its harness, for a
    /// next turn; the one of its last turn is none of them.
    #[test]
    fn the_next_harness_is_the_one_that_the_gateway_routes_to() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = |topic| SessionKey::new(100, Some(topic));
        let open = |topic| store.ensure_session(key(topic), 100, &defaults).unwrap();
        let next = |cfg: &InteractionConfig, topic| {
            let conn = store.conn.lock().unwrap();
            next_harness_on(&conn, cfg, key(topic)).map(|(harness, _)| harness)
        };
        let targets = json!([{"name":"Configured","topic_id":9},{"name":"Moved","topic_id":10,"harness":"claude"}]);
        let cfg = config(
            json!({"claude_foreground":claude_worker(),"targets":targets,"general_harness":"claude"}),
        );
        cfg.validate().unwrap();
        for topic in [1, 5, 9, 10, 14] {
            open(topic);
        }
        store
            .set_new_topic_policy(
                NewTopicPolicy::from_config(&config(
                    json!({"new_topic_harness":"claude","claude_foreground":claude_worker()}),
                ))
                .unwrap(),
            )
            .unwrap();
        open(13);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_creations(id,human_id,entry_chat,entry_topic,input_update,phase,doc,topic,instance_id)
                 VALUES('creation-14',100,100,1,1,'committed',?1,14,'test')",
                [json!({"context":{"empty_profile":{"harness":"claude"}}}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_enrollments(human_id,entry_chat,entry_topic,target_topic,session_id,name,creation_id)
                 VALUES(100,100,1,14,(SELECT id FROM sessions WHERE thread_id=14),'t14','creation-14')",
                [],
            )
            .unwrap();
            // The last turn of each was in the other one.
            for (topic, last) in [
                (1, "codex"),
                (5, "claude"),
                (9, "claude"),
                (10, "codex"),
                (13, "codex"),
                (14, "codex"),
            ] {
                conn.execute(
                    "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,execution_harness)
                     VALUES((SELECT id FROM sessions WHERE thread_id=?1),100,'x','completed','2026-01-01T00:00:00Z',?2)",
                    params![topic, last],
                )
                .unwrap();
            }
        }
        for (topic, harness) in [
            (1, Harness::Claude),
            (5, Harness::Codex),
            (9, Harness::Codex),
            (10, Harness::Claude),
            (13, Harness::Claude),
            (14, Harness::Claude),
        ] {
            assert_eq!(next(&cfg, topic).unwrap(), harness, "{topic}");
            if topic != 1 {
                let routed = store.portable_topic(&cfg, key(topic)).unwrap();
                assert_eq!(
                    routed.map_or(Harness::Codex, |(engine, _)| engine.harness()),
                    harness,
                    "{topic}"
                );
            }
        }
        // The general goes back to Codex; a worker that is gone gives its topics
        // to nobody.
        let without = config(json!({}));
        assert_eq!(next(&without, 1).unwrap(), Harness::Codex);
        assert!(next(&without, 14).is_err());
    }

    #[test]
    fn a_new_topic_avoids_an_exhausted_default_harness() {
        let defaults = super::super::tests::defaults();
        let key = |topic| SessionKey::new(100, Some(topic));
        let open = |cfg: &InteractionConfig| {
            let file = tempfile::NamedTempFile::new().unwrap();
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            if let Some(policy) = NewTopicPolicy::from_config(cfg) {
                store.set_new_topic_policy(policy).unwrap();
            }
            (file, store)
        };
        let now = Utc::now().timestamp();
        let no_key = config(json!({"claude_foreground":claude_worker()}));
        let claude_key =
            config(json!({"new_topic_harness":"claude","claude_foreground":claude_worker()}));

        // No key, Codex exhausted, Claude's direct worker configured: Claude.
        let (_f, store) = open(&no_key);
        store.ensure_session(key(20), 100, &defaults).unwrap();
        store
            .provider_exhaustion_record(Harness::Codex, now + 3600, "usageLimitExceeded")
            .unwrap();
        store.ensure_session(key(21), 100, &defaults).unwrap();
        store.ensure_session(key(20), 100, &defaults).unwrap();
        assert_eq!(store.new_topic_harness(key(20), 100).unwrap(), None);
        assert_eq!(
            store.new_topic_harness(key(21), 100).unwrap(),
            Some(Harness::Claude)
        );
        // A configured target keeps its explicit choice.
        store.ensure_session(key(9), 100, &defaults).unwrap();
        assert_eq!(store.new_topic_harness(key(9), 100).unwrap(), None);
        // Codex regains room: the next topic stays on Codex, 21 stays frozen.
        store
            .provider_exhaustion_record(Harness::Codex, now - 1, "usageLimitExceeded")
            .unwrap();
        store.ensure_session(key(22), 100, &defaults).unwrap();
        assert_eq!(store.new_topic_harness(key(22), 100).unwrap(), None);
        assert_eq!(
            store.new_topic_harness(key(21), 100).unwrap(),
            Some(Harness::Claude)
        );
        assert_eq!(
            store.recorded_new_topic_harnesses(&no_key).unwrap(),
            vec![Harness::Claude]
        );

        // The selected Claude is exhausted: Codex, which is no record.
        let (_f, store) = open(&claude_key);
        store
            .provider_exhaustion_record(Harness::Claude, now + 3600, "claude_account_limited")
            .unwrap();
        store.ensure_session(key(30), 100, &defaults).unwrap();
        assert_eq!(store.new_topic_harness(key(30), 100).unwrap(), None);

        // Both exhausted: the default stands.
        store
            .provider_exhaustion_record(Harness::Codex, now + 3600, "usageLimitExceeded")
            .unwrap();
        store.ensure_session(key(31), 100, &defaults).unwrap();
        assert_eq!(
            store.new_topic_harness(key(31), 100).unwrap(),
            Some(Harness::Claude)
        );

        // Codex exhausted without a Claude direct worker: nothing to choose.
        let plain = config(json!({}));
        assert!(NewTopicPolicy::from_config(&plain).is_none());
        let (_f, store) = open(&plain);
        store
            .provider_exhaustion_record(Harness::Codex, now + 3600, "usageLimitExceeded")
            .unwrap();
        store.ensure_session(key(40), 100, &defaults).unwrap();
        assert_eq!(store.new_topic_harness(key(40), 100).unwrap(), None);
    }

    #[test]
    fn a_pristine_defaulted_topic_moves_into_its_reserved_folder_only_before_work() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let cfg = config(json!({"new_topic_harness":"claude","claude_foreground":claude_worker()}));
        store
            .set_new_topic_policy(NewTopicPolicy::from_config(&cfg).unwrap())
            .unwrap();
        let key = SessionKey::new(100, Some(20));
        store.ensure_session(key, 100, &defaults).unwrap();
        assert!(store.new_topic_folder_pending(key, 100).unwrap());
        let path = folder.path().join("Fresh--100-20");
        store.reserve_topic_folder(key, 100, &path, None).unwrap();
        assert!(store.new_topic_folder_pending(key, 100).unwrap());
        assert!(
            store
                .adopt_new_topic_folder(key, 100, &path, folder.path())
                .is_err()
        );
        store
            .adopt_new_topic_folder(key, 100, &path, &path)
            .unwrap();
        assert_eq!(store.get_session(key).unwrap().unwrap().cwd, path);
        assert!(!store.new_topic_folder_pending(key, 100).unwrap());
        // A topic that already started Codex work is never moved.
        let worked = SessionKey::new(100, Some(21));
        store.ensure_session(worked, 100, &defaults).unwrap();
        store.set_session_codex_thread(worked, "native-21").unwrap();
        assert!(!store.new_topic_folder_pending(worked, 100).unwrap());
    }

    #[test]
    fn a_pristine_topic_without_the_policy_also_moves_into_its_own_folder() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(30));
        store.ensure_session(key, 100, &defaults).unwrap();
        assert!(store.new_topic_harness(key, 100).unwrap().is_none());
        assert!(store.new_topic_folder_pending(key, 100).unwrap());
        let path = folder.path().join("Plain--100-30");
        store.reserve_topic_folder(key, 100, &path, None).unwrap();
        store
            .adopt_new_topic_folder(key, 100, &path, &path)
            .unwrap();
        assert_eq!(store.get_session(key).unwrap().unwrap().cwd, path);
        assert!(!store.new_topic_folder_pending(key, 100).unwrap());
    }
}
