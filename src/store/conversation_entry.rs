//! Logical conversation identity also exists before its first native context.
use super::*;
use anyhow::bail;
use serde_json::{Value, json};

const MAX_VOICE_INITIALIZATION_RECEIPTS: usize = 64;
const MAX_VOICE_INITIALIZATION_BYTES: usize = 64 * 1024;

// The marker is inserted and sealed by the owning transaction. Ordinary
// replacements, explicit clears and owner revocation retain their fences. What
// stood for the thread of a general that had none (`GENERAL_ANCHOR_PREFIX`) is
// not replaced by its first one: it is the same conversation.
pub(super) const CODEX_PROJECT_CONTINUATION: &str = "
    OLD.creator_user_id=NEW.creator_user_id
    AND OLD.force_fresh_thread=0 AND NEW.force_fresh_thread=0
    AND (EXISTS(SELECT 1 FROM codex_project_lineage p
      JOIN conversation_entry_generations g ON g.session_id=p.session_id AND g.generation=p.generation
      WHERE p.session_id=OLD.id AND p.previous_native=OLD.codex_thread_id
        AND p.successor_native=NEW.codex_thread_id AND p.sealed=0)
      OR OLD.codex_thread_id LIKE 'claude-general:%' AND NEW.codex_thread_id IS NOT NULL)";

/// Whether this is no native thread: there is none, or only what stands for it.
pub(crate) fn no_thread(native: &str) -> bool {
    native.is_empty() || native.starts_with(super::general_deliveries::GENERAL_ANCHOR_PREFIX)
}

impl Store {
    pub(super) fn init_conversation_entry(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(&format!("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS conversation_entry_generations(
            session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
            generation TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS claude_native_renewals(
                session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                generation TEXT NOT NULL, predecessor_turn INTEGER NOT NULL REFERENCES turns(id),
                original TEXT NOT NULL UNIQUE, PRIMARY KEY(session_id,generation,predecessor_turn));
            INSERT OR IGNORE INTO conversation_entry_generations(session_id,generation)
            SELECT id,lower(hex(randomblob(16))) FROM sessions;
            CREATE TRIGGER IF NOT EXISTS conversation_entry_created AFTER INSERT ON sessions BEGIN
            INSERT INTO conversation_entry_generations(session_id,generation) VALUES(NEW.id,lower(hex(randomblob(16)))); END;
            DROP TRIGGER IF EXISTS conversation_entry_replaced;
            CREATE TRIGGER conversation_entry_replaced AFTER UPDATE OF codex_thread_id,force_fresh_thread,creator_user_id ON sessions
            WHEN (OLD.creator_user_id!=NEW.creator_user_id OR NEW.force_fresh_thread=1 OR
                (OLD.codex_thread_id IS NOT NULL AND OLD.codex_thread_id IS NOT NEW.codex_thread_id))
              AND NOT ({CODEX_PROJECT_CONTINUATION}) BEGIN
            UPDATE conversation_entry_generations SET generation=lower(hex(randomblob(16))) WHERE session_id=NEW.id; END;
            CREATE TRIGGER IF NOT EXISTS conversation_entry_grant_revoked AFTER UPDATE OF allowed ON users WHEN NEW.allowed=0 BEGIN
            UPDATE conversation_entry_generations SET generation=lower(hex(randomblob(16))) WHERE session_id IN
                (SELECT id FROM sessions WHERE creator_user_id=NEW.tg_user_id); END; COMMIT;"))?;
        add_column_if_missing(
            &conn,
            "conversation_entry_generations",
            "native_initialization",
            "TEXT",
        )?;
        Ok(())
    }

    /// Reserve at most one metadata creation for this logical entry. A lost
    /// response stays retained across restart; another request cannot recreate it.
    pub fn conversation_voice_initialize_claim(
        &self,
        human: i64,
        entry: SessionKey,
        expected: &str,
        token: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, native) = super::presentation::entry_on(&tx, human, entry)?;
        let busy: bool = tx.query_row(
            "SELECT busy OR EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id AND status IN ('queued','running')) OR EXISTS(SELECT 1 FROM conversation_inputs WHERE session_id=sessions.id AND retired=0 AND phase IN ('queued','sending','steering')) FROM sessions WHERE id=?1",
            [session],
            |r| r.get(0),
        )?;
        if !no_thread(&native)
            || busy
            || super::presentation::entry_binding(&tx, human, entry, session)? != expected
            || super::stopping::fenced_on(&tx, entry)?
            || super::maintenance_writer_held_on(&tx, entry)?
        {
            bail!("Voice entry is unavailable or changed before initialization");
        }
        let old: Option<String> = tx.query_row(
            "SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )?;
        let mut previous = Vec::new();
        if let Some(raw) = old {
            anyhow::ensure!(
                raw.len() <= MAX_VOICE_INITIALIZATION_BYTES,
                "Native initialization metadata is unavailable"
            );
            let mut prior: Value = serde_json::from_str(&raw)?;
            // Only a different logical generation may make a fresh creation.
            // An unknown in-flight outcome remains retained even after Reset.
            anyhow::ensure!(
                prior["binding"]
                    .as_str()
                    .is_some_and(|value| value != expected)
                    && matches!(prior["phase"].as_str(), Some("bound" | "observed_unbound"))
                    && prior["native_thread"]
                        .as_str()
                        .is_some_and(|value| !value.is_empty()),
                "Native initialization is retained; do not create another thread"
            );
            if let Some(history) = prior.as_object_mut().and_then(|doc| doc.remove("previous")) {
                previous = history
                    .as_array()
                    .context("Native initialization history is unavailable")?
                    .clone();
                anyhow::ensure!(
                    previous
                        .iter()
                        .all(|doc| doc.is_object() && doc.get("previous").is_none()),
                    "Native initialization history is not flat"
                );
            }
            previous.push(prior);
        }
        anyhow::ensure!(
            previous.len() < MAX_VOICE_INITIALIZATION_RECEIPTS,
            "Native initialization retention is full; existing receipts are preserved"
        );
        let mut doc = json!({"schema":"telecodex.native-voice-initialization/v1","token":token,"human":human,"binding":expected,"phase":"creating","epoch":super::stopping::admission_epoch_on(&tx,entry)?});
        if !previous.is_empty() {
            doc["previous"] = json!(previous);
        }
        let raw = doc.to_string();
        // Reserve the bounded native ID/phase fields before thread/start so an
        // observed result always fits the same receipt, even if binding loses.
        anyhow::ensure!(
            raw.len() + 256 <= MAX_VOICE_INITIALIZATION_BYTES,
            "Native initialization retention is full; existing receipts are preserved"
        );
        tx.execute("UPDATE conversation_entry_generations SET native_initialization=?1 WHERE session_id=?2",params![raw,session])?;
        tx.commit()?;
        Ok(())
    }

    /// Keep the observed native ID even if Stop, a new owner or later work wins
    /// the binding race. This never creates a turn, goal, prompt or input receipt.
    pub fn conversation_voice_initialize_observe(
        &self,
        human: i64,
        entry: SessionKey,
        session: i64,
        token: &str,
        native: &str,
    ) -> Result<bool> {
        if native.is_empty()
            || native.len() > 128
            || !native
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            bail!("Invalid observed native initialization");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let raw: String = tx.query_row(
            "SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )?;
        let mut doc: Value = serde_json::from_str(&raw)?;
        if doc["token"] != token || doc["human"] != human || doc["phase"] != "creating" {
            bail!("Native initialization receipt changed");
        }
        doc["native_thread"] = json!(native);
        doc["phase"] = json!("observed_unbound");
        let eligible = super::presentation::entry_on(&tx, human, entry)
            .ok()
            .is_some_and(|(id, current)| id == session && no_thread(&current))
            && super::presentation::entry_binding(&tx, human, entry, session)? == doc["binding"]
            && !super::stopping::fenced_on(&tx, entry)?
            && !super::maintenance_writer_held_on(&tx, entry)?
            && super::stopping::admission_epoch_on(&tx, entry)? == doc["epoch"]
            && tx.query_row(
                "SELECT NOT (busy OR EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id AND status IN ('queued','running')) OR EXISTS(SELECT 1 FROM conversation_inputs WHERE session_id=sessions.id AND retired=0 AND phase IN ('queued','sending','steering'))) FROM sessions WHERE id=?1",
                [session],
                |r| r.get::<_, bool>(0),
            )?;
        if eligible {
            let epoch = super::stopping::admission_epoch_on(&tx, entry)?;
            bind_initial_context_on(&tx, session, human, native, &epoch, &self.instance_id)?;
            doc["phase"] = json!("bound");
        }
        tx.execute("UPDATE conversation_entry_generations SET native_initialization=?1 WHERE session_id=?2",params![doc.to_string(),session])?;
        tx.commit()?;
        Ok(eligible)
    }
}

fn bind_initial_context_on(
    conn: &Connection,
    session: i64,
    human: i64,
    native: &str,
    epoch: &str,
    instance_id: &str,
) -> Result<()> {
    // What is under the anchor of a general is of its first thread from here on.
    let anchor: Option<String> = conn.query_row(
        "SELECT codex_thread_id FROM sessions WHERE id=?1",
        [session],
        |r| r.get(0),
    )?;
    if let Some(anchor) = anchor {
        for (table, thread) in [
            ("turns", "native_thread_id"),
            ("interaction_native_messages", "native_thread"),
            ("conversation_inputs", "native_thread"),
            ("interaction_voice_inputs", "native"),
            ("conversation_returns", "native_thread"),
        ] {
            conn.execute(
                &format!("UPDATE {table} SET {thread}=?1 WHERE {thread}=?2"),
                [native, &anchor],
            )?;
        }
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.native',?1)
             WHERE session_id=?2 AND json_extract(doc,'$.native')=?3",
            params![native, session, anchor],
        )?;
    }
    // Carry derived context references before the native-binding retirement
    // triggers run. Phase and process ownership stay unchanged: old listeners
    // cannot replay their work, while retained history stays readable.
    conn.execute("UPDATE conversation_inputs SET native_thread=?1,doc=json_set(doc,'$.native',?1)
            WHERE session_id=?2 AND human_id=?3 AND native_thread='' AND retired=0 AND json_extract(doc,'$.epoch')=?4",
            params![native,session,human,epoch])?;
    conn.execute("UPDATE interaction_voice_inputs SET native=?1 WHERE session_id=?2 AND human_id=?3 AND native IS NULL AND instance_id=?4 AND phase IN ('preparing','committed') AND update_id IN
            (SELECT update_id FROM incoming_updates i JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id WHERE e.value=?5)",
            params![native,session,human,instance_id,epoch])?;
    conn.execute(
        "UPDATE sessions SET codex_thread_id=?1,force_fresh_thread=0,updated_at=?2 WHERE id=?3",
        params![native, now_string(), session],
    )?;
    conn.execute("INSERT OR IGNORE INTO conversation_returns(human_id,native_thread,source_input,selected_at)
            SELECT human_id,?1,id,?2 FROM conversation_inputs WHERE session_id=?3 AND human_id=?4 AND native_thread=?1 AND retired=0
            AND phase IN ('queued','sending','steering','routed','accepted','uncertain') ORDER BY created_at LIMIT 1",
            params![native,now_string(),session,human])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ConversationInputEvent as E;
    fn fresh_voice_entry() -> (tempfile::NamedTempFile, Store, SessionKey, String) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(1));
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        let binding = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        (file, store, key, binding)
    }
    #[test]
    fn voice_metadata_initialization_keeps_logical_binding_without_input_or_turn() {
        let (_file, store, key, binding) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "one-attempt")
            .unwrap();
        assert!(
            store
                .conversation_voice_initialize_observe(
                    100,
                    key,
                    id,
                    "one-attempt",
                    "native-first-voice"
                )
                .unwrap()
        );
        assert_eq!(
            store.conversation_request_binding(100, key).unwrap()["binding"],
            binding
        );
        assert_eq!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native-first-voice")
        );
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, &binding, "second-attempt")
                .is_err()
        );
        let conn = store.conn.lock().unwrap();
        for table in ["turns", "conversation_inputs"] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    /// A general that began on the new core has an anchor for a thread, and its
    /// answers under it: the first voice opens its thread all the same, and they
    /// and the page of the app go on with it.
    #[test]
    fn the_first_voice_of_a_general_with_an_anchor_opens_its_thread() {
        let (_file, store, key, _) = fresh_voice_entry();
        let anchor = store.general_binding_anchor(key).unwrap();
        assert!(no_thread(&anchor) && !no_thread("native-first-voice"));
        let id = store.get_session(key).unwrap().unwrap().id;
        let shown = store
            .new_core_answer_show(100, key, "one", "100:1", "Hello", None, None, true)
            .unwrap();
        let of = |at: &str| -> (String, String) {
            let conn = store.conn.lock().unwrap();
            conn.query_row(
                "SELECT m.native_thread,t.native_thread_id FROM interaction_native_messages m
                 JOIN turns t ON t.id=m.local_turn WHERE m.rowid=?1",
                [at.strip_prefix("native:").unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(of(&shown), (anchor.clone(), anchor));
        let binding = || store.conversation_request_binding(100, key).unwrap()["binding"].clone();
        let page = binding();
        let expected = page.as_str().unwrap();
        store
            .conversation_voice_initialize_claim(100, key, expected, "one-attempt")
            .unwrap();
        let first = "native-first-voice";
        assert!(
            store
                .conversation_voice_initialize_observe(100, key, id, "one-attempt", first)
                .unwrap()
        );
        assert_eq!(of(&shown), (first.into(), first.into()));
        assert_eq!(binding(), page);
        // Another thread in its place is another one, as ever.
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, expected, "second-attempt")
                .is_err()
        );
    }

    #[test]
    fn voice_initialization_after_explicit_reset_preserves_prior_receipt() {
        let (_file, store, key, binding) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "first")
            .unwrap();
        assert!(
            store
                .conversation_voice_initialize_observe(100, key, id, "first", "native-first")
                .unwrap()
        );
        store.clear_session_conversation(key).unwrap();
        let next = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(next, binding);
        store
            .conversation_voice_initialize_claim(100, key, &next, "after-reset")
            .unwrap();
        assert!(
            store
                .conversation_voice_initialize_observe(
                    100,
                    key,
                    id,
                    "after-reset",
                    "native-after-reset"
                )
                .unwrap()
        );
        let raw: String = store.conn.lock().unwrap().query_row(
            "SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",
            [id], |r| r.get(0)).unwrap();
        let doc: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["native_thread"], "native-after-reset");
        assert_eq!(doc["previous"][0]["token"], "first");
        assert_eq!(doc["previous"][0]["binding"], binding);
        assert_eq!(doc["previous"][0]["native_thread"], "native-first");
        assert_eq!(doc["previous"][0]["phase"], "bound");
        assert!(doc["previous"][0].get("previous").is_none());
        for table in ["turns", "conversation_inputs"] {
            assert_eq!(
                store
                    .conn
                    .lock()
                    .unwrap()
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    fn explicit_reset_can_start_after_retaining_a_known_unbound_creation() {
        let (_file, store, key, binding) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "old")
            .unwrap();
        store.clear_session_conversation(key).unwrap();
        assert!(
            !store
                .conversation_voice_initialize_observe(100, key, id, "old", "known-unbound")
                .unwrap()
        );
        let next = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conversation_voice_initialize_claim(100, key, &next, "new")
            .unwrap();
        assert!(
            store
                .conversation_voice_initialize_observe(100, key, id, "new", "known-new")
                .unwrap()
        );
        let raw: String = store.conn.lock().unwrap().query_row(
            "SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",
            [id], |r| r.get(0)).unwrap();
        let doc: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["previous"][0]["native_thread"], "known-unbound");
        assert_eq!(doc["previous"][0]["phase"], "observed_unbound");
        assert_eq!(doc["previous"][0]["binding"], binding);
    }

    #[test]
    fn reset_does_not_replay_an_unknown_voice_initialization() {
        let (_file, store, key, binding) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "unknown")
            .unwrap();
        let read = || -> String {
            store.conn.lock().unwrap().query_row(
            "SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",
            [id], |r| r.get(0)).unwrap()
        };
        let original = read();
        store.clear_session_conversation(key).unwrap();
        let next = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(next, binding);
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, &next, "not-a-retry")
                .is_err()
        );
        assert_eq!(read(), original);
    }

    #[test]
    fn voice_initialization_history_is_flat_bounded_and_refuses_without_discarding() {
        let (_file, store, key, _) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        for n in 0..MAX_VOICE_INITIALIZATION_RECEIPTS {
            let binding = store.conversation_request_binding(100, key).unwrap()["binding"]
                .as_str()
                .unwrap()
                .to_owned();
            let token = format!("attempt-{n}");
            store
                .conversation_voice_initialize_claim(100, key, &binding, &token)
                .unwrap();
            assert!(
                store
                    .conversation_voice_initialize_observe(
                        100,
                        key,
                        id,
                        &token,
                        &format!("native-{n}")
                    )
                    .unwrap()
            );
            store.clear_session_conversation(key).unwrap();
        }
        let read = || -> String {
            store.conn.lock().unwrap().query_row(
            "SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",
            [id], |r| r.get(0)).unwrap()
        };
        let original = read();
        let doc: Value = serde_json::from_str(&original).unwrap();
        let previous = doc["previous"].as_array().unwrap();
        assert_eq!(previous.len(), MAX_VOICE_INITIALIZATION_RECEIPTS - 1);
        assert_eq!(previous[0]["native_thread"], "native-0");
        assert!(previous.iter().all(|doc| doc.get("previous").is_none()));
        let binding = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, &binding, "capacity")
                .is_err()
        );
        assert_eq!(read(), original);
    }

    #[test]
    fn uncertain_voice_initialization_survives_restart_without_another_creation() {
        let (file, store, key, binding) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "original-attempt")
            .unwrap();
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, &binding, "replacement-attempt")
                .is_err()
        );
        assert!(
            store
                .conversation_voice_initialize_observe(
                    100,
                    key,
                    id,
                    "wrong-attempt",
                    "other-native"
                )
                .is_err()
        );
        assert!(
            store
                .conversation_voice_initialize_observe(
                    100,
                    key,
                    id,
                    "original-attempt",
                    "original-native"
                )
                .unwrap()
        );
        assert_eq!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("original-native")
        );
    }

    #[test]
    fn stop_during_voice_initialization_preserves_observed_thread_without_binding() {
        let (_file, store, key, binding) = fresh_voice_entry();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "attempt")
            .unwrap();
        store.stop_begin(100, "stop-during-metadata").unwrap();
        assert!(
            !store
                .conversation_voice_initialize_observe(100, key, id, "attempt", "observed-native")
                .unwrap()
        );
        assert!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .is_none()
        );
        let raw:String=store.conn.lock().unwrap().query_row("SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",[id],|r|r.get(0)).unwrap();
        let doc: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["native_thread"], "observed-native");
        assert_eq!(doc["phase"], "observed_unbound");
    }

    #[test]
    fn changed_owner_or_revoked_grant_cannot_bind_an_observed_voice_thread() {
        for change in [
            "UPDATE sessions SET creator_user_id=101",
            "UPDATE users SET allowed=0 WHERE tg_user_id=100",
        ] {
            let (_file, store, key, binding) = fresh_voice_entry();
            let id = store.get_session(key).unwrap().unwrap().id;
            store
                .conversation_voice_initialize_claim(100, key, &binding, "attempt")
                .unwrap();
            store.conn.lock().unwrap().execute(change, []).unwrap();
            assert!(
                !store
                    .conversation_voice_initialize_observe(
                        100,
                        key,
                        id,
                        "attempt",
                        "old-owner-native"
                    )
                    .unwrap()
            );
            assert!(
                store
                    .get_session(key)
                    .unwrap()
                    .unwrap()
                    .codex_thread_id
                    .is_none()
            );
            let raw:String=store.conn.lock().unwrap().query_row("SELECT native_initialization FROM conversation_entry_generations WHERE session_id=?1",[id],|r|r.get(0)).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&raw).unwrap()["phase"],
                "observed_unbound"
            );
        }
    }

    #[test]
    fn later_work_keeps_observed_metadata_unbound_and_retains_its_original() {
        let (_file, store, key, binding) = fresh_voice_entry();
        let session = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "before-work")
            .unwrap();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &id, "Actual later original")
            .unwrap();
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        assert!(
            !store
                .conversation_voice_initialize_observe(
                    100,
                    key,
                    session,
                    "before-work",
                    "observed-native"
                )
                .unwrap()
        );
        assert!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .is_none()
        );
        assert_eq!(
            store.conversation_input_read(100, key, &id).unwrap().text,
            "Actual later original"
        );
    }

    #[test]
    fn explicit_clear_before_voice_starts_a_new_context_but_clear_during_creation_cannot_bind() {
        let (_file, store, key, _) = fresh_voice_entry();
        store.clear_session_conversation(key).unwrap();
        let binding = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        let id = store.get_session(key).unwrap().unwrap().id;
        store
            .conversation_voice_initialize_claim(100, key, &binding, "after-clear")
            .unwrap();
        store.clear_session_conversation(key).unwrap();
        assert!(
            !store
                .conversation_voice_initialize_observe(
                    100,
                    key,
                    id,
                    "after-clear",
                    "observed-before-later-clear"
                )
                .unwrap()
        );
        assert!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .is_none()
        );
    }

    #[test]
    fn busy_or_stopped_entry_refuses_voice_creation_before_claim() {
        let (_file, store, key, binding) = fresh_voice_entry();
        store.set_session_busy(key, true).unwrap();
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, &binding, "busy-attempt")
                .is_err()
        );
        store.set_session_busy(key, false).unwrap();
        store.stop_begin(100, "existing-stop").unwrap();
        assert!(
            store
                .conversation_voice_initialize_claim(100, key, &binding, "stopped-attempt")
                .is_err()
        );
    }
}
