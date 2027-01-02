//! Human-scoped, durable Stop operations. A native fence is not host quiescence.
use super::*;
use serde::{Deserialize, Serialize};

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
impl Store {
    pub(super) fn init_stopping(&self) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute_batch("CREATE TABLE IF NOT EXISTS stop_operations(id TEXT PRIMARY KEY,human INTEGER NOT NULL,nonce TEXT NOT NULL,phase TEXT NOT NULL,document TEXT NOT NULL,UNIQUE(human,nonce));")?;
        // Retain fences on restart. Never replay a native mutation or continuation.
        self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE stop_operations SET phase='unconfirmed' WHERE phase IN ('stopping','resuming')",
            [],
        )?;
        Ok(())
    }
    /// A Stop of every topic of its human, as an earlier release wrote them. No
    /// route writes one any more; one that is retained goes on fencing.
    #[cfg(test)]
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
    /// Admission epochs survive release and restart: old queue entries never revive.
    pub fn stop_admission_epoch(&self, key: SessionKey) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        admission_epoch_on(&conn, key)
    }
    pub fn stop_fenced(&self, key: SessionKey) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        fenced_on(&conn, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::defaults;

    #[test]
    fn the_deliveries_of_a_request_are_read_by_their_index() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("plan.sqlite"), &[100], &defaults()).unwrap();
        let step: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "EXPLAIN QUERY PLAN SELECT doc FROM interaction_deliveries WHERE request_id='x'",
                [],
                |r| r.get(3),
            )
            .unwrap();
        assert!(
            step.starts_with("SEARCH") && step.contains("interaction_deliveries_by_request"),
            "{step}"
        );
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
}
