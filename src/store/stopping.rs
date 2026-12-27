//! Human-scoped, durable Stop operations. A native fence is not host quiescence.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// By a range of the key, which its index serves: a `LIKE` reads the whole
/// table. `;` is the character after `:`.
const HELD_CARRIES: &str = "SELECT substr(key,17),value FROM bot_state
     WHERE key >= 'stop_held_carry:' AND key < 'stop_held_carry;' ORDER BY rowid";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StopTarget {
    pub key: SessionKey,
    pub native: Option<String>,
    pub was_busy: bool,
    #[serde(default)]
    pub resume_goal: bool,
    pub before: Option<crate::codex::NativeGoal>,
    pub paused: Option<crate::codex::NativeGoal>,
    pub phase: String,
    pub reason: String,
    pub resume_turn: Option<i64>,
    pub physical: Option<String>,
    #[serde(default)]
    pub children: Vec<String>,
    #[serde(default)]
    pub child_goals: std::collections::HashMap<String, crate::codex::NativeGoal>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StopOperation {
    pub id: String,
    pub human: i64,
    pub phase: String,
    pub targets: Vec<StopTarget>,
    /// `topic`: it holds its targets alone (crosscheck 7a); otherwise every
    /// topic of its human.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

pub(super) fn admission_epoch_on(conn: &Connection, key: SessionKey) -> Result<String> {
    Ok(conn.query_row("SELECT COALESCE(b.value,'initial') FROM sessions s LEFT JOIN bot_state b ON b.key='stop_admission_epoch:'||s.creator_user_id WHERE s.chat_id=? AND s.thread_id=?",params![key.chat_id,key.thread_id],|r|r.get(0))?)
}

/// A Stop that holds the session `s`: one of its human's every topic, or
/// one of this topic alone (`scope: topic`, written when a stopped
/// conversation comes back from the new core, crosscheck 7a).
pub(super) const FENCED: &str = "EXISTS(SELECT 1 FROM stop_operations o WHERE o.human=s.creator_user_id
    AND o.phase NOT IN ('resumed','resumed_with_failures','released','superseded')
    AND (json_extract(o.document,'$.scope') IS NOT 'topic' OR EXISTS(SELECT 1 FROM json_each(o.document,'$.targets') x
      WHERE json_extract(x.value,'$.key.chat_id')=s.chat_id AND json_extract(x.value,'$.key.thread_id')=s.thread_id)))";

pub(super) fn fenced_on(conn: &Connection, key: SessionKey) -> Result<bool> {
    Ok(conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.chat_id=? AND s.thread_id=? AND {FENCED})"),params![key.chat_id,key.thread_id],|r|r.get(0))?)
}
/// The same, for the continuity commands, which open no [`Store`].
pub(crate) fn stop_fences(conn: &Connection, chat: i64, thread: i64) -> Result<bool> {
    fenced_on(conn, SessionKey::new(chat, Some(thread)))
}
impl Store {
    /// The newest Stop that still fences this conversation, if any.
    pub fn stop_holding(&self, key: SessionKey) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row("SELECT o.id FROM sessions s JOIN stop_operations o ON o.human=s.creator_user_id WHERE s.chat_id=? AND s.thread_id=? AND o.phase NOT IN ('resumed','resumed_with_failures','released','superseded')
            AND (json_extract(o.document,'$.scope') IS NOT 'topic' OR EXISTS(SELECT 1 FROM json_each(o.document,'$.targets') x WHERE json_extract(x.value,'$.key.chat_id')=s.chat_id AND json_extract(x.value,'$.key.thread_id')=s.thread_id)) ORDER BY o.rowid DESC LIMIT 1",params![key.chat_id,key.thread_id],|r|r.get(0)).optional()?)
    }
    pub(super) fn init_stopping(&self) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute_batch("CREATE TABLE IF NOT EXISTS stop_operations(id TEXT PRIMARY KEY,human INTEGER NOT NULL,nonce TEXT NOT NULL,phase TEXT NOT NULL,document TEXT NOT NULL,UNIQUE(human,nonce));")?;
        // Retain fences on restart. Never replay a native mutation or continuation.
        self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE stop_operations SET phase='unconfirmed' WHERE phase IN ('stopping','resuming')",
            [],
        )?;
        Ok(())
    }
    pub fn stop_begin(&self, human: i64, nonce: &str) -> Result<(StopOperation, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let allowed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE tg_user_id=? AND allowed=1)",
            [human],
            |r| r.get(0),
        )?;
        if !allowed {
            anyhow::bail!("Stop owner is not allowed");
        }
        let existing:Option<(String,String,String)>=tx.query_row("SELECT document,phase,nonce FROM stop_operations WHERE human=? AND (nonce=? OR (phase NOT IN ('resumed','resumed_with_failures','released','superseded') AND json_extract(document,'$.scope') IS NOT 'topic')) ORDER BY CASE WHEN nonce=? THEN 0 ELSE 1 END,rowid DESC LIMIT 1",params![human,nonce,nonce],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((doc, phase, prior_nonce)) = existing {
            let mut old: StopOperation = serde_json::from_str(&doc)?;
            old.phase = phase;
            if prior_nonce == nonce || !old.targets.iter().any(|t| t.phase.starts_with("resume_")) {
                return Ok((old, false));
            }
            tx.execute(
                "UPDATE stop_operations SET phase='superseded' WHERE id=?",
                [old.id],
            )?;
        }
        let targets = {
            let mut q=tx.prepare("SELECT chat_id,thread_id,codex_thread_id,busy FROM sessions WHERE creator_user_id=? ORDER BY id")?;
            q.query_map([human], |r| {
                Ok(StopTarget {
                    key: SessionKey::new(r.get(0)?, Some(r.get(1)?)),
                    native: r.get(2)?,
                    was_busy: r.get(3)?,
                    resume_goal: false,
                    before: None,
                    paused: None,
                    phase: "requested".into(),
                    reason: String::new(),
                    resume_turn: None,
                    physical: None,
                    children: vec![],
                    child_goals: std::collections::HashMap::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if targets.is_empty() {
            anyhow::bail!("Stop requires an owned session");
        }
        let op = StopOperation {
            id: Uuid::now_v7().to_string(),
            human,
            phase: "stopping".into(),
            targets,
            scope: None,
        };
        tx.execute(
            "INSERT INTO stop_operations VALUES(?,?,?,?,?)",
            params![op.id, human, nonce, op.phase, serde_json::to_string(&op)?],
        )?;
        tx.execute("INSERT INTO bot_state(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![format!("stop_admission_epoch:{human}"),op.id])?;
        for t in &op.targets {
            let intent = format!("goal_intent:{}:{}", t.key.chat_id, t.key.thread_id);
            tx.execute("INSERT INTO bot_state(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![intent,format!("stop:{}",op.id)])?;
        }
        tx.execute("INSERT INTO bot_state(key,value) SELECT 'stopped_turn:'||t.id,? FROM turns t JOIN sessions s ON s.id=t.session_id WHERE s.creator_user_id=? AND t.status='running' ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![op.id,human])?;
        tx.commit()?;
        Ok((op, true))
    }
    /// An explicit maintenance request survives one restart, never retries effects.
    pub fn stop_arm_restart(&self, human: i64, id: &str) -> Result<bool> {
        let op = self.stop_read(human, id)?;
        if op.phase != "stopped" {
            anyhow::bail!("Restart requires an observed stopped operation");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute("INSERT INTO bot_state(key,value) SELECT ?,? WHERE EXISTS(SELECT 1 FROM stop_operations WHERE id=? AND human=? AND phase='stopped') ON CONFLICT(key) DO NOTHING",params![format!("stop_restart:{id}"),format!("armed:{}",self.instance_id),id,human])? == 1)
    }
    pub fn stop_claim_restarts(&self) -> Result<Vec<(i64, String)>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let rows = {
            let mut q=tx.prepare("SELECT o.human,o.id FROM stop_operations o JOIN bot_state b ON b.key='stop_restart:'||o.id JOIN users u ON u.tg_user_id=o.human WHERE b.value LIKE 'armed:%' AND b.value!=? AND u.allowed=1")?;
            q.query_map([format!("armed:{}", self.instance_id)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<(i64, String)>>>()?
        };
        for (_, id) in &rows {
            tx.execute(
                "UPDATE bot_state SET value='claimed' WHERE key=? AND value LIKE 'armed:%'",
                [format!("stop_restart:{id}")],
            )?;
        }
        tx.commit()?;
        Ok(rows)
    }
    #[cfg(test)]
    pub(crate) fn test_query_i64(&self, sql: &str) -> i64 {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    /// Global Stop transactions not yet verified or reverted, as retained.
    pub(crate) fn stop_transactions_open(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(
            "SELECT value FROM bot_state WHERE key LIKE 'stop_transaction:%'
             AND json_valid(value)
             AND json_extract(value,'$.phase') NOT IN ('verified','reverted')",
        )?;
        let rows = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }
    /// A reverted global Stop, for the owner's alerts service: the existing
    /// immutable outbox delivers it.
    pub(crate) fn stop_transaction_alert(
        &self,
        settings: &crate::config::GoalRecoveryAlerts,
        operation: &str,
        detail: &str,
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        let incident = format!("global-stop-{operation}");
        let summary: String =
            format!("A global Stop could not resume by itself and was reverted. {detail}")
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(280)
                .collect();
        let payload = json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
            "incident_id":incident,"operation_id":operation,"revision":1,
            "receiving_scope":settings.receiving_scope,"phase":"global_stop",
            "resource_ref":settings.resource_ref,"severity":"error","problem_code":"dispatch_unresolved",
            "summary":summary,
            "action":"Inspect /stop status for the operation and the heartbeat status. The fence was released and nothing was replayed; work that did not continue is retained in its topic.",
            "source_at":now,"updated_at":now,"processing_state":"open","work_preserved":true});
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,1,?3,NULL)",
            params![settings.producer_id, incident, payload.to_string()],
        )?;
        Ok(())
    }
    pub fn stop_latest(&self, human: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row("SELECT id FROM stop_operations WHERE human=? AND phase!='superseded' ORDER BY rowid DESC LIMIT 1",[human],|r|r.get(0)).optional()?)
    }
    pub fn stop_read(&self, human: i64, id: &str) -> Result<StopOperation> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let doc:String=conn.query_row("SELECT document FROM stop_operations WHERE id=? AND human=? AND EXISTS(SELECT 1 FROM users WHERE tg_user_id=? AND allowed=1)",params![id,human,human],|r|r.get(0)).context("No authorized Stop operation with that ID")?;
        let mut op: StopOperation = serde_json::from_str(&doc)?;
        op.phase = conn.query_row("SELECT phase FROM stop_operations WHERE id=?", [id], |r| {
            r.get(0)
        })?;
        Ok(op)
    }
    pub fn stop_save(&self, op: &StopOperation, expected: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if conn.execute(
            "UPDATE stop_operations SET phase=?,document=? WHERE id=? AND human=? AND phase=?",
            params![
                op.phase,
                serde_json::to_string(op)?,
                op.id,
                op.human,
                expected
            ],
        )? != 1
        {
            anyhow::bail!("Stop operation changed; inspect status");
        }
        Ok(())
    }
    pub fn stop_binding(&self, human: i64, target: &StopTarget) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let valid:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=? AND s.thread_id=? AND s.creator_user_id=? AND u.allowed=1 AND s.codex_thread_id IS ?)",params![target.key.chat_id,target.key.thread_id,human,target.native],|r|r.get(0))?;
        if !valid {
            anyhow::bail!("Stop destination binding or owner changed");
        }
        Ok(())
    }
    /// Admission epochs survive release and restart: old queue entries never revive.
    pub fn stop_admission_epoch(&self, key: SessionKey) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        admission_epoch_on(&conn, key)
    }
    pub fn stop_fenced(&self, key: SessionKey) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        fenced_on(&conn, key)
    }
    pub fn stop_validate_resume(&self, id: &str, key: SessionKey, human: i64) -> Result<()> {
        let op = self.stop_read(human, id)?;
        if op.phase != "resuming" {
            anyhow::bail!("Resume operation no longer admits native work");
        }
        let target = op
            .targets
            .iter()
            .find(|t| t.key == key)
            .context("Resume is outside this Stop scope")?;
        if !matches!(
            target.phase.as_str(),
            "resume_intent" | "resume_queued" | "resume_submitting"
        ) {
            anyhow::bail!("Resume input already transmitted or unconfirmed");
        }
        self.stop_binding(human, target)?;
        if self
            .bot_state_value(&format!(
                "native_writer_hold:{}:{}",
                key.chat_id, key.thread_id
            ))?
            .is_some()
        {
            anyhow::bail!("Independent maintenance hold remains");
        }
        Ok(())
    }
    pub fn stop_retain_input(&self, id: i64) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute("UPDATE incoming_updates SET status='stop_held',updated_at=? WHERE update_id=? AND turn_id IS NULL AND status IN ('processing','queued')",params![now_string(),id])?;
        Ok(())
    }
    pub fn stop_resume_event(
        &self,
        id: &str,
        key: SessionKey,
        phase: &str,
        local: Option<i64>,
        native: Option<&str>,
    ) -> Result<Vec<SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let doc: String = conn.query_row(
            "SELECT document FROM stop_operations WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        let mut op: StopOperation = serde_json::from_str(&doc)?;
        let t = op
            .targets
            .iter_mut()
            .find(|t| t.key == key)
            .context("Resume target missing")?;
        if phase == "resume_queued" && t.phase != "resume_intent" {
            return Ok(vec![]);
        }
        if phase == "resume_accepted" && t.phase.starts_with("resume_turn_") {
            return Ok(vec![]);
        }
        if let Some(local) = local {
            if t.resume_turn.is_some_and(|old| old != local) {
                anyhow::bail!("Resume physical execution changed");
            }
        }
        t.phase = phase.to_string();
        if local.is_some() {
            t.resume_turn = local;
        }
        if let Some(native) = native {
            t.physical = Some(native.into());
        }
        let current: String =
            conn.query_row("SELECT phase FROM stop_operations WHERE id=?", [id], |r| {
                r.get(0)
            })?;
        if matches!(
            current.as_str(),
            "resuming" | "resumed" | "resumed_with_failures"
        ) && op.targets.iter().all(|t| {
            matches!(
                t.phase.as_str(),
                "resume_accepted"
                    | "resume_turn_completed"
                    | "resume_turn_failed"
                    | "resume_turn_interrupted"
                    | "resume_unchanged"
            )
        }) {
            op.phase = if op.targets.iter().any(|t| {
                matches!(
                    t.phase.as_str(),
                    "resume_turn_failed" | "resume_turn_interrupted"
                )
            }) {
                "resumed_with_failures"
            } else {
                "resumed"
            }
            .into();
        } else {
            op.phase = current.clone();
        }
        conn.execute(
            "UPDATE stop_operations SET phase=?,document=? WHERE id=?",
            params![op.phase, serde_json::to_string(&op)?, id],
        )?;
        Ok(
            if current == "resuming"
                && matches!(op.phase.as_str(), "resumed" | "resumed_with_failures")
            {
                op.targets.into_iter().map(|target| target.key).collect()
            } else {
                vec![]
            },
        )
    }
    /// Crosscheck 7d: an instruction R3 carried back while its topic's Stop
    /// holds it waits here, unsent (`retained_unsent`), until the human lifts
    /// that stop; it then runs once (`stop_held_carries`).
    pub fn stop_hold_carry(&self, instruction: &str, key: SessionKey) -> Result<()> {
        self.save_bot_state(
            &format!("stop_held_carry:{instruction}"),
            &format!("{}:{}", key.chat_id, key.thread_id),
        )
    }
    pub fn stop_held_carries(&self) -> Result<Vec<(String, SessionKey)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(HELD_CARRIES)?;
        let rows = q
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(i, k)| {
                let (c, t) = k.split_once(':')?;
                Some((i, SessionKey::new(c.parse().ok()?, Some(t.parse().ok()?))))
            })
            .collect())
    }
    /// True while a held carried instruction has still not left waiting
    /// (its dispatch was deferred): it stays held and is tried again.
    pub fn stop_carry_waiting(&self, instruction: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT phase IN ('queued','retained_unsent') FROM interaction_instructions WHERE id=?1",
                [instruction],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }
    pub fn stop_carry_released(&self, instruction: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "DELETE FROM bot_state WHERE key=?",
            [format!("stop_held_carry:{instruction}")],
        )?;
        Ok(())
    }
    pub fn stop_metadata(&self, human: i64) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q=conn.prepare("SELECT id,phase FROM stop_operations WHERE human=? AND phase NOT IN ('resumed','resumed_with_failures','released','superseded') ORDER BY rowid DESC")?;
        let rows = q
            .query_map([human], |r| {
                Ok(json!({"id":r.get::<_,String>(0)?,"state":r.get::<_,String>(1)?}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!(rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::defaults;

    /// Asked every moment by the ingress: only the held ones, in the order they
    /// came, and never by reading the whole table.
    #[test]
    fn the_held_carries_are_read_by_their_key() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("carry.sqlite"), &[100], &defaults()).unwrap();
        // Families that nothing writes, next to the one that is read.
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER temp.unclassified_bot_state")
            .unwrap();
        for near in ["stop_held_carry", "stop_held_carry;x", "stop_held_carrz:x"] {
            store.save_bot_state(near, "100:9").unwrap();
        }
        let key = SessionKey::new(100, Some(7));
        for instruction in ["b", "a"] {
            store.stop_hold_carry(instruction, key).unwrap();
        }
        let held = store.stop_held_carries().unwrap();
        assert_eq!(held, [("b".to_owned(), key), ("a".to_owned(), key)]);
        let conn = store.conn.lock().unwrap();
        for (sql, index) in [
            (HELD_CARRIES, "sqlite_autoindex_bot_state_1"),
            (
                "SELECT doc FROM interaction_deliveries WHERE request_id='x'",
                "interaction_deliveries_by_request",
            ),
        ] {
            let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let steps: Vec<String> = plan
                .query_map([], |r| r.get(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert!(
                steps[0].starts_with("SEARCH") && steps[0].contains(index),
                "{steps:?}"
            );
        }
    }

    #[test]
    fn stop_scope_new_topics_restart_and_nonce_are_durable() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("stop.sqlite");
        let store = Store::open(&db, &[100, 101], &defaults()).unwrap();
        let owned = SessionKey::new(100, Some(7));
        let other = SessionKey::new(101, Some(8));
        store.ensure_session(owned, 100, &defaults()).unwrap();
        store.ensure_session(other, 101, &defaults()).unwrap();
        let (op, fresh) = store.stop_begin(100, "human-request").unwrap();
        assert!(fresh);
        assert_eq!(op.targets.len(), 1);
        assert!(store.stop_fenced(owned).unwrap());
        assert!(!store.stop_fenced(other).unwrap());
        let new = SessionKey::new(100, Some(9));
        store.ensure_session(new, 100, &defaults()).unwrap();
        assert!(store.stop_fenced(new).unwrap());
        assert!(store.stop_read(101, &op.id).is_err());
        assert_eq!(store.stop_begin(100, "again").unwrap().0.id, op.id);
        drop(store);
        let store = Store::open(&db, &[100, 101], &defaults()).unwrap();
        assert_eq!(store.stop_read(100, &op.id).unwrap().phase, "unconfirmed");
        assert!(store.stop_fenced(owned).unwrap());
        assert_eq!(store.stop_begin(100, "human-request").unwrap().0.id, op.id);
    }
    /// A human's Stop and their list of conversations cover all of them,
    /// however many there are.
    #[test]
    fn stop_and_the_list_cover_more_than_128_conversations() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("many.sqlite"), &[100], &defaults()).unwrap();
        for topic in 1..=200 {
            let key = SessionKey::new(100, Some(topic));
            store.ensure_session(key, 100, &defaults()).unwrap();
            store
                .set_session_codex_thread(key, &format!("native-{topic}"))
                .unwrap();
        }
        let entry = SessionKey::new(100, Some(1));
        let list = store.conversation_workspace_destinations(100, entry);
        let list = list.unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 199);
        let (op, _) = store.stop_begin(100, "all").unwrap();
        assert_eq!(op.targets.len(), 200);
        assert!(store.stop_fenced(SessionKey::new(100, Some(200))).unwrap());
    }
    #[test]
    fn retired_admission_and_explicit_restart_request_survive_reboot_once() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("stop.sqlite");
        let store = Store::open(&db, &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        store.ensure_session(key, 100, &defaults()).unwrap();
        let before = store.stop_admission_epoch(key).unwrap();
        let update:crate::telegram::Update=serde_json::from_value(serde_json::json!({"update_id":10,"message":{"message_id":1,"date":1,"chat":{"id":100,"type":"private"},"from":{"id":100,"is_bot":false,"first_name":"Synthetic"},"message_thread_id":7,"text":"slow attachment"}})).unwrap();
        store.admit_update(&update).unwrap();

        let (mut op, _) = store.stop_begin(100, "stop").unwrap();
        assert_ne!(before, store.stop_admission_epoch(key).unwrap());
        assert_eq!(
            store.bot_state_value("stop_input_epoch:10").unwrap(),
            Some(before.clone())
        );

        op.phase = "stopped".into();
        store.stop_save(&op, "stopping").unwrap();
        assert!(store.stop_arm_restart(100, &op.id).unwrap());
        assert!(!store.stop_arm_restart(100, &op.id).unwrap());
        assert!(store.stop_claim_restarts().unwrap().is_empty()); // Not the same boot.
        drop(store);
        let store = Store::open(&db, &[100], &defaults()).unwrap();
        assert_eq!(
            store.stop_claim_restarts().unwrap(),
            vec![(100, op.id.clone())]
        );
        assert!(store.stop_claim_restarts().unwrap().is_empty());
        op.phase = "released".into();
        store.stop_save(&op, "stopped").unwrap();
        assert!(!store.stop_fenced(key).unwrap());
        assert_ne!(before, store.stop_admission_epoch(key).unwrap());
    }
    #[test]
    fn resume_does_not_open_admission_or_claim_delivery_from_queue_attempts() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("stop.sqlite");
        let store = Store::open(&db, &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        store.ensure_session(key, 100, &defaults()).unwrap();
        let (mut op, _) = store.stop_begin(100, "stop").unwrap();
        op.phase = "stopped".into();
        op.targets[0].phase = "native_stopped".into();
        store.stop_save(&op, "stopping").unwrap();
        op.phase = "resuming".into();
        op.targets[0].phase = "resume_intent".into();
        store.stop_save(&op, "stopped").unwrap();
        assert!(store.stop_fenced(key).unwrap());
        store.stop_validate_resume(&op.id, key, 100).unwrap();
        assert!(
            store
                .stop_resume_event(&op.id, key, "resume_queued", None, None)
                .unwrap()
                .is_empty()
        );
        assert!(store.stop_fenced(key).unwrap());
        assert_eq!(store.stop_read(100, &op.id).unwrap().phase, "resuming");
        assert_eq!(
            store
                .stop_resume_event(&op.id, key, "resume_accepted", Some(99), Some("physical"))
                .unwrap(),
            vec![key]
        );
        assert!(!store.stop_fenced(key).unwrap());
        assert_eq!(store.stop_read(100, &op.id).unwrap().phase, "resumed");
        store
            .stop_resume_event(&op.id, key, "resume_queued", None, None)
            .unwrap();
        assert_eq!(
            store.stop_read(100, &op.id).unwrap().targets[0].phase,
            "resume_accepted"
        );
        assert!(store.stop_validate_resume(&op.id, key, 100).is_err());
        store
            .stop_resume_event(
                &op.id,
                key,
                "resume_turn_failed",
                Some(99),
                Some("physical"),
            )
            .unwrap();
        assert_eq!(
            store.stop_read(100, &op.id).unwrap().phase,
            "resumed_with_failures"
        );
        assert!(!store.stop_fenced(key).unwrap()); // An accepted failed turn is never replayed.
    }
    /// Crosscheck 7a and 7c: a stop R3 writes for one topic (a stop of the
    /// new engine) holds that topic alone, survives a restart, never stands in
    /// for a new stop of every topic, keeps its scope through the
    /// coordinator's own writes, and holds the topic's retained returns
    /// until it is lifted; then each is selected and handed once.
    #[test]
    fn a_stop_of_one_topic_holds_that_topic_alone_and_its_retained_returns() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("stop.sqlite");
        let store = Store::open(&db, &[100], &defaults()).unwrap();
        let (stopped, other) = (SessionKey::new(100, Some(7)), SessionKey::new(100, Some(8)));
        store.ensure_session(stopped, 100, &defaults()).unwrap();
        store.ensure_session(other, 100, &defaults()).unwrap();
        let id = "core-stop-100-7-5";
        let doc = json!({"id": id, "human": 100, "phase": "stopped", "scope": "topic", "targets": [{
            "key": {"chat_id": 100, "thread_id": 7}, "native": null, "was_busy": false, "before": null,
            "paused": null, "phase": "native_stopped", "reason": "stopped on the new engine",
            "resume_turn": null, "physical": null}]});
        store.conn.lock().unwrap().execute(
            "INSERT INTO stop_operations(id,human,nonce,phase,document) VALUES(?1,100,?1,'stopped',?2)",
            params![id, doc.to_string()],
        ).unwrap();
        store
            .engine_flag_return_retain(stopped, 100, "ret:a", "for the stopped topic")
            .unwrap();
        store
            .engine_flag_return_retain(other, 100, "ret:b", "for the other topic")
            .unwrap();
        let due = |s: &Store| -> Vec<String> {
            s.engine_flag_returns_due(0, false)
                .unwrap()
                .into_iter()
                .map(|r| r.1)
                .collect()
        };
        assert!(store.stop_fenced(stopped).unwrap());
        assert!(!store.stop_fenced(other).unwrap());
        assert_eq!(store.stop_holding(stopped).unwrap().as_deref(), Some(id));
        assert_eq!(due(&store), vec!["ret:b".to_string()]);
        drop(store);
        let store = Store::open(&db, &[100], &defaults()).unwrap();
        assert!(store.stop_fenced(stopped).unwrap() && !store.stop_fenced(other).unwrap());
        assert_eq!(due(&store), vec!["ret:b".to_string()]);
        // A stop of every topic is a new operation, not this one.
        let (mut all, fresh) = store.stop_begin(100, "every-topic").unwrap();
        assert!(fresh && all.id != id && store.stop_fenced(other).unwrap());
        all.phase = "released".into();
        store.stop_save(&all, "stopping").unwrap();
        // Lifted by the human: its scope kept through the coordinator's write.
        let mut op = store.stop_read(100, id).unwrap();
        assert_eq!(op.scope.as_deref(), Some("topic"));
        op.phase = "resuming".into();
        store.stop_save(&op, "stopped").unwrap();
        assert!(
            !store.stop_fenced(other).unwrap(),
            "a resuming topic stop holds its topic alone"
        );
        op.phase = "released".into();
        store.stop_save(&op, "resuming").unwrap();
        assert!(!store.stop_fenced(stopped).unwrap());
        assert_eq!(due(&store), vec!["ret:a".to_string(), "ret:b".to_string()]);
        assert!(
            store
                .engine_flag_return_move("ret:a", ",retained,", "handing")
                .unwrap()
        );
        assert!(
            !store
                .engine_flag_return_move("ret:a", ",retained,", "handing")
                .unwrap()
        );
        assert_eq!(due(&store), vec!["ret:b".to_string()]);
    }
}
