//! Shared team board: durable coordination tasks that the sessions of one
//! paired human create, claim and settle. Claim semantics follow the extracted
//! Claude agent-teams task list (atomic claim, dependencies, never-reused ids,
//! release of an owner's open tasks) but the board is harness-neutral and lives
//! in the Gateway. A board entry is coordination state written by a session; it
//! is never a human instruction, approval or proof that work was done.
use super::*;
use serde_json::{Value, json};

pub(crate) const MAX_OPEN_TASKS: i64 = 64;
const MAX_SUBJECT: usize = 200;
const MAX_TEXT: usize = 4000;
const MAX_BLOCKERS: usize = 8;

fn bounded(text: &str, max: usize, what: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty()
        || text.len() > max
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(anyhow!("Invalid {what}"));
    }
    Ok(text.to_owned())
}

fn row_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let blocked: String = row.get(4)?;
    let owner: Option<i64> = row.get(3)?;
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "subject": row.get::<_, String>(1)?,
        "description": row.get::<_, String>(2)?,
        "owner": owner.map(|t| format!("t{t}")),
        "blocked_by": serde_json::from_str::<Value>(&blocked).unwrap_or(json!([])),
        "status": row.get::<_, String>(5)?,
        "result": row.get::<_, Option<String>>(6)?,
        "created_by": format!("t{}", row.get::<_, i64>(7)?),
        "revision": row.get::<_, i64>(8)?,
        "updated_at": row.get::<_, String>(9)?,
    }))
}

const COLUMNS: &str = "id,subject,description,owner_topic,blocked_by,status,result,created_by_topic,revision,updated_at";

fn read_on(conn: &Connection, human: i64, chat: i64, id: i64) -> Result<Option<Value>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM team_tasks WHERE human_id=?1 AND chat_id=?2 AND id=?3"),
            params![human, chat, id],
            row_json,
        )
        .optional()?)
}

fn open_blockers(conn: &Connection, human: i64, chat: i64, task: &Value) -> Result<Vec<i64>> {
    let mut open = Vec::new();
    for id in task["blocked_by"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
    {
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM team_tasks WHERE human_id=?1 AND chat_id=?2 AND id=?3",
                params![human, chat, id],
                |r| r.get(0),
            )
            .optional()?;
        if status.as_deref() != Some("completed") && status.is_some() {
            open.push(id);
        }
    }
    Ok(open)
}

impl Store {
    pub(super) fn init_team_board(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS team_tasks(human_id INTEGER NOT NULL,chat_id INTEGER NOT NULL,id INTEGER NOT NULL,
               subject TEXT NOT NULL,description TEXT NOT NULL,owner_topic INTEGER,blocked_by TEXT NOT NULL,
               status TEXT NOT NULL CHECK(status IN ('pending','in_progress','completed','failed')),
               result TEXT,created_by_topic INTEGER NOT NULL,revision INTEGER NOT NULL,updated_at TEXT NOT NULL,
               PRIMARY KEY(human_id,chat_id,id));
             CREATE TABLE IF NOT EXISTS team_task_marks(human_id INTEGER NOT NULL,chat_id INTEGER NOT NULL,
               high INTEGER NOT NULL,PRIMARY KEY(human_id,chat_id));",
        )?;
        Ok(())
    }

    /// Create one task. Ids increase monotonically per board and are never reused.
    pub(crate) fn team_task_create(
        &self,
        human: i64,
        caller: SessionKey,
        subject: &str,
        description: &str,
        blocked_by: &[i64],
    ) -> Result<Value> {
        let subject = bounded(subject, MAX_SUBJECT, "subject")?;
        let description = bounded(description, MAX_TEXT, "description")?;
        if blocked_by.len() > MAX_BLOCKERS {
            return Err(anyhow!("At most {MAX_BLOCKERS} blockers"));
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let open: i64 = tx.query_row("SELECT count(*) FROM team_tasks WHERE human_id=?1 AND chat_id=?2 AND status IN ('pending','in_progress')",
            params![human, caller.chat_id], |r| r.get(0))?;
        if open >= MAX_OPEN_TASKS {
            return Ok(
                json!({"kind":"team_task_rejected","reason":"board_full","limit":MAX_OPEN_TASKS}),
            );
        }
        for id in blocked_by {
            if read_on(&tx, human, caller.chat_id, *id)?.is_none() {
                return Ok(
                    json!({"kind":"team_task_rejected","reason":"unknown_blocker","blocker":id}),
                );
            }
        }
        let high: i64 = tx
            .query_row(
                "SELECT high FROM team_task_marks WHERE human_id=?1 AND chat_id=?2",
                params![human, caller.chat_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let id = high + 1;
        tx.execute(
            "INSERT INTO team_task_marks(human_id,chat_id,high) VALUES(?1,?2,?3)
            ON CONFLICT(human_id,chat_id) DO UPDATE SET high=excluded.high",
            params![human, caller.chat_id, id],
        )?;
        let mut blockers = blocked_by.to_vec();
        blockers.sort_unstable();
        blockers.dedup();
        tx.execute("INSERT INTO team_tasks(human_id,chat_id,id,subject,description,owner_topic,blocked_by,status,result,created_by_topic,revision,updated_at)
            VALUES(?1,?2,?3,?4,?5,NULL,?6,'pending',NULL,?7,1,?8)",
            params![human, caller.chat_id, id, subject, description, json!(blockers).to_string(), caller.thread_id, Utc::now().to_rfc3339()])?;
        let task = read_on(&tx, human, caller.chat_id, id)?;
        tx.commit()?;
        Ok(json!({"kind":"team_task_created","task":task}))
    }

    pub(crate) fn team_tasks(&self, human: i64, chat: i64, status: Option<&str>) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM team_tasks WHERE human_id=?1 AND chat_id=?2
            AND (?3 IS NULL OR status=?3) ORDER BY id DESC LIMIT 64"
        ))?;
        let mut tasks = stmt
            .query_map(params![human, chat, status], row_json)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tasks.reverse();
        for task in &mut tasks {
            let open = open_blockers(&conn, human, chat, task)?;
            task["claimable"] =
                json!(task["status"] == "pending" && task["owner"].is_null() && open.is_empty());
        }
        Ok(json!({"tasks":tasks,"bounded":64}))
    }

    pub(crate) fn team_task(&self, human: i64, chat: i64, id: i64) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(json!({"task":read_on(&conn, human, chat, id)?}))
    }

    /// Atomically claim a pending task for the calling session.
    pub(crate) fn team_task_claim(
        &self,
        human: i64,
        caller: SessionKey,
        id: i64,
        busy_check: bool,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(task) = read_on(&tx, human, caller.chat_id, id)? else {
            return Ok(json!({"kind":"team_task_claim","claimed":false,"reason":"task_not_found"}));
        };
        let me = format!("t{}", caller.thread_id);
        let refuse = |reason: &str| json!({"kind":"team_task_claim","claimed":false,"reason":reason,"task":task});
        if !task["owner"].is_null() && task["owner"] != json!(me) {
            return Ok(refuse("already_claimed"));
        }
        if matches!(task["status"].as_str(), Some("completed" | "failed")) {
            return Ok(refuse("already_resolved"));
        }
        if !open_blockers(&tx, human, caller.chat_id, &task)?.is_empty() {
            return Ok(refuse("blocked"));
        }
        if busy_check {
            let busy: i64 = tx.query_row("SELECT count(*) FROM team_tasks WHERE human_id=?1 AND chat_id=?2 AND owner_topic=?3
                AND status IN ('pending','in_progress') AND id<>?4", params![human, caller.chat_id, caller.thread_id, id], |r| r.get(0))?;
            if busy > 0 {
                return Ok(refuse("agent_busy"));
            }
        }
        tx.execute("UPDATE team_tasks SET owner_topic=?4,status='in_progress',revision=revision+1,updated_at=?5
            WHERE human_id=?1 AND chat_id=?2 AND id=?3", params![human, caller.chat_id, id, caller.thread_id, Utc::now().to_rfc3339()])?;
        let task = read_on(&tx, human, caller.chat_id, id)?;
        tx.commit()?;
        Ok(json!({"kind":"team_task_claim","claimed":true,"task":task}))
    }

    /// Settle or release a task. Only its owner may settle it; the owner or the
    /// integrating entry may release it back to pending. The exact revision is
    /// required so a stale view never overwrites newer state.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn team_task_update(
        &self,
        human: i64,
        caller: SessionKey,
        integrating: bool,
        id: i64,
        revision: i64,
        status: &str,
        result: Option<&str>,
    ) -> Result<Value> {
        let result = result.map(|r| bounded(r, MAX_TEXT, "result")).transpose()?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(task) = read_on(&tx, human, caller.chat_id, id)? else {
            return Ok(
                json!({"kind":"team_task_update","updated":false,"reason":"task_not_found"}),
            );
        };
        let refuse = |reason: &str| json!({"kind":"team_task_update","updated":false,"reason":reason,"task":task});
        if task["revision"].as_i64() != Some(revision) {
            return Ok(refuse("revision_changed"));
        }
        let owner = task["owner"] == json!(format!("t{}", caller.thread_id));
        match status {
            "completed" | "failed" if owner => {
                if result.is_none() {
                    return Ok(refuse("result_required"));
                }
            }
            "pending" if owner || integrating => {}
            "completed" | "failed" | "pending" => return Ok(refuse("not_owner")),
            _ => return Ok(refuse("invalid_status")),
        }
        if matches!(task["status"].as_str(), Some("completed" | "failed")) {
            return Ok(refuse("already_resolved"));
        }
        let owner_topic: Option<i64> = if status == "pending" {
            None
        } else {
            Some(caller.thread_id)
        };
        tx.execute("UPDATE team_tasks SET status=?4,owner_topic=?5,result=COALESCE(?6,result),revision=revision+1,updated_at=?7
            WHERE human_id=?1 AND chat_id=?2 AND id=?3",
            params![human, caller.chat_id, id, status, owner_topic, result, Utc::now().to_rfc3339()])?;
        let task = read_on(&tx, human, caller.chat_id, id)?;
        tx.commit()?;
        Ok(json!({"kind":"team_task_update","updated":true,"task":task,
            "evidence":"Board state written by a session; not a human approval or proof the work happened."}))
    }

    /// Return every open task owned by a session to pending (worker retired,
    /// stopped or reassigned). Returns the released tasks for the coordinator.
    pub(crate) fn team_tasks_release_owner(
        &self,
        human: i64,
        owner: SessionKey,
    ) -> Result<Vec<Value>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids: Vec<i64> = tx.prepare("SELECT id FROM team_tasks WHERE human_id=?1 AND chat_id=?2 AND owner_topic=?3 AND status IN ('pending','in_progress')")?
            .query_map(params![human, owner.chat_id, owner.thread_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        tx.execute("UPDATE team_tasks SET owner_topic=NULL,status='pending',revision=revision+1,updated_at=?4
            WHERE human_id=?1 AND chat_id=?2 AND owner_topic=?3 AND status IN ('pending','in_progress')",
            params![human, owner.chat_id, owner.thread_id, Utc::now().to_rfc3339()])?;
        let released = ids
            .iter()
            .map(|id| read_on(&tx, human, owner.chat_id, *id))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        tx.commit()?;
        Ok(released)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("state.sqlite"),
            &[1],
            &crate::store::tests::defaults(),
        )
        .unwrap();
        (dir, store)
    }

    #[test]
    fn claim_respects_owner_dependencies_and_monotonic_ids() {
        let (_dir, s) = store();
        let a = SessionKey::new(-10, Some(7));
        let b = SessionKey::new(-10, Some(8));
        let first = s
            .team_task_create(1, a, "Research", "Map the parser", &[])
            .unwrap();
        assert_eq!(first["task"]["id"], 1);
        let second = s
            .team_task_create(1, a, "Implement", "Change the parser", &[1])
            .unwrap();
        assert_eq!(second["task"]["id"], 2);
        assert_eq!(
            s.team_task_claim(1, b, 2, false).unwrap()["reason"],
            "blocked"
        );
        assert_eq!(s.team_task_claim(1, a, 1, false).unwrap()["claimed"], true);
        assert_eq!(
            s.team_task_claim(1, b, 1, false).unwrap()["reason"],
            "already_claimed"
        );
        // Only the owner settles, with the exact revision and a result.
        let rev = s.team_task(1, -10, 1).unwrap()["task"]["revision"]
            .as_i64()
            .unwrap();
        assert_eq!(
            s.team_task_update(1, b, false, 1, rev, "completed", Some("x"))
                .unwrap()["reason"],
            "not_owner"
        );
        assert_eq!(
            s.team_task_update(1, a, false, 1, rev, "completed", None)
                .unwrap()["reason"],
            "result_required"
        );
        assert_eq!(
            s.team_task_update(1, a, false, 1, rev - 1, "completed", Some("x"))
                .unwrap()["reason"],
            "revision_changed"
        );
        assert_eq!(
            s.team_task_update(1, a, false, 1, rev, "completed", Some("Parser mapped"))
                .unwrap()["updated"],
            true
        );
        assert_eq!(
            s.team_task_claim(1, a, 1, false).unwrap()["reason"],
            "already_resolved"
        );
        // The dependency is now satisfied; busy check refuses a second open task.
        s.team_task_create(1, a, "Docs", "Write docs", &[]).unwrap();
        assert_eq!(s.team_task_claim(1, b, 3, false).unwrap()["claimed"], true);
        assert_eq!(
            s.team_task_claim(1, b, 2, true).unwrap()["reason"],
            "agent_busy"
        );
        // Releasing an owner returns its open tasks to the board.
        let released = s.team_tasks_release_owner(1, b).unwrap();
        assert_eq!(released.len(), 1);
        assert_eq!(s.team_task_claim(1, b, 2, true).unwrap()["claimed"], true);
        // Boards are per paired human and chat.
        assert!(s.team_task(2, -10, 1).unwrap()["task"].is_null());
        let listed = s.team_tasks(1, -10, None).unwrap();
        assert_eq!(listed["tasks"].as_array().unwrap().len(), 3);
        assert_eq!(
            s.team_task_create(1, a, "Bad", "x", &[99]).unwrap()["reason"],
            "unknown_blocker"
        );
    }
}
