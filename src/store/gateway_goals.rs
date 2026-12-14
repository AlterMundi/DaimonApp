//! Gateway-run goals for portable harnesses without a native goal loop.
//! The objective is durable per topic. After each completed turn Gateway
//! admits one attributed continuation in the same topic until the session
//! marks the goal complete, the paired human or a session pauses or clears
//! it, or a Stop fence holds the topic. A continuation is new attributed
//! work, never a replay of an earlier input.
use super::*;
use crate::interaction::{Instruction, SourceInput};
use serde_json::{Value, json};

pub(crate) const GOAL_CHANNEL: &str = "local-goal-continuation";

impl Store {
    pub(super) fn init_gateway_goals(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS gateway_goals(
                chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL, human_id INTEGER NOT NULL,
                id TEXT NOT NULL, objective TEXT NOT NULL, status TEXT NOT NULL,
                parent_instruction TEXT NOT NULL, rounds INTEGER NOT NULL DEFAULT 0,
                last_instruction TEXT, pending_dispatch INTEGER NOT NULL DEFAULT 0, detail TEXT, updated_at TEXT NOT NULL,
                PRIMARY KEY(chat_id, thread_id));",
        )?;
        Ok(())
    }

    pub(crate) fn gateway_goal(&self, key: SessionKey, human: i64) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        goal_on(&conn, key, human)
    }

    /// Set or replace the objective. Returns the stored goal.
    pub(crate) fn gateway_goal_set(
        &self,
        key: SessionKey,
        human: i64,
        objective: &str,
        parent: &str,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO gateway_goals(chat_id,thread_id,human_id,id,objective,status,parent_instruction,rounds,updated_at)
             VALUES(?1,?2,?3,?4,?5,'active',?6,0,?7)
             ON CONFLICT(chat_id,thread_id) DO UPDATE SET human_id=?3,id=?4,objective=?5,status='active',
               parent_instruction=?6,rounds=0,last_instruction=NULL,detail=NULL,updated_at=?7",
            params![key.chat_id, key.thread_id, human, Uuid::now_v7().to_string(), objective, parent, Utc::now().to_rfc3339()],
        )?;
        goal_on(&conn, key, human)?.context("Goal not stored")
    }

    /// Change status: active (resume), paused, complete or cleared.
    pub(crate) fn gateway_goal_status(
        &self,
        key: SessionKey,
        human: i64,
        status: &str,
        detail: Option<&str>,
    ) -> Result<Option<Value>> {
        anyhow::ensure!(
            matches!(status, "active" | "paused" | "complete" | "cleared"),
            "Unknown goal status"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        if status == "cleared" {
            conn.execute(
                "DELETE FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2 AND human_id=?3",
                params![key.chat_id, key.thread_id, human],
            )?;
            return Ok(None);
        }
        conn.execute(
            "UPDATE gateway_goals SET status=?4,detail=?5,updated_at=?6 WHERE chat_id=?1 AND thread_id=?2 AND human_id=?3",
            params![key.chat_id, key.thread_id, human, status, detail, Utc::now().to_rfc3339()],
        )?;
        goal_on(&conn, key, human)
    }

    /// Admit one continuation after `prior` in the same topic while the goal
    /// is active. `prior` supplies origin and admission epoch. Idempotent per
    /// goal round.
    pub(crate) fn claim_gateway_goal_continuation(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        prior: &str,
    ) -> Result<Option<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(goal) = goal_on(&tx, key, cfg.human_id)? else {
            return Ok(None);
        };
        if goal["status"] != "active"
            || super::stopping::fenced_on(&tx, key)?
            || super::maintenance_writer_held_on(&tx, key)?
        {
            return Ok(None);
        }
        let Some((engine, worker)) = cfg
            .portable_route(key)
            .filter(|(engine, _)| *engine != crate::interaction::ForegroundEngine::Claude)
        else {
            return Ok(None);
        };
        let Some(prior) = super::interaction::instruction_on(&tx, prior, cfg.human_id)? else {
            return Ok(None);
        };
        let Some(epoch) = prior.admission_epoch.clone() else {
            return Ok(None);
        };
        let round = goal["rounds"].as_i64().unwrap_or(0) + 1;
        let id = goal["id"].as_str().unwrap_or_default().to_owned();
        let origin = super::routing::source_on(&tx, &prior.id, cfg.human_id)?.origin;
        let mut text = format!(
            "[Gateway goal, round {round}] A goal set in the paired human's chain is active for this topic. Objective:\n\n{}\n\nContinue working toward it from where you are, using your history and files. When the objective is fully met, call interaction_controller operation goal with action complete. If only Nicolás can decide something, call goal with action pause and say why. Do not repeat effects that are uncertain.",
            goal["objective"].as_str().unwrap_or_default()
        );
        // After two automatic rounds in a row, the round sees its own recent replies.
        if let Some(context) = super::repetition_guard::continuation_context_on(&tx, key)? {
            text.push_str("\n\n");
            text.push_str(&context);
        }
        let source = SourceInput {
            channel: GOAL_CHANNEL.into(),
            event_id: Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("gateway-goal:{id}:{round}").as_bytes(),
            )
            .to_string(),
            update_id: None,
            human_id: cfg.human_id,
            target_sessions: vec![prior.target_session],
            origin,
            text,
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let author = json!({"kind":"goal_continuation","authorized_human":cfg.human_id,
            "goal":id,"round":round,"goal_parent":goal["parent_instruction"],"prior_instruction":prior.id});
        let (next, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::Context(prior.requests.clone()),
            &self.instance_id,
            Some((engine, &worker.transport.source, worker.agy_cli)),
            &epoch,
        )?;
        if !fresh {
            return Ok(None);
        }
        crate::interaction::portable_handoff_packet(&next, &author)?;
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![next.input_id, author.to_string()],
        )?;
        tx.execute(
            "UPDATE gateway_goals SET rounds=?3,last_instruction=?4,pending_dispatch=1,updated_at=?5 WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id, round, next.id, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(Some(next))
    }

    /// Re-arm a Claude topic's native goal under a Gateway turn. The console
    /// reports that its native goal needs a Gateway operation while no Gateway
    /// turn is open (native continuations hold no controller); Gateway admits
    /// one attributed `/goal CONDITION` round so the goal continues inside a
    /// Gateway goal turn, whose controller carries the goal's authority. The
    /// row is kept with status `native`: Gateway never runs its own rounds for
    /// it, and the repetition guard or a Stop removes the authority as for
    /// Gateway goals. Idempotent while a previous re-arm is still on its way.
    pub(crate) fn claim_native_goal_rearm(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        condition: &str,
        expected: Option<(Uuid, u64)>,
    ) -> Result<Option<Instruction>> {
        let text = format!("/goal {}", condition.trim());
        anyhow::ensure!(
            crate::interaction::native_claude_goal(&text)
                && !crate::interaction::native_claude_goal_control(&text)
                && !["pause", "resume"]
                    .iter()
                    .any(|op| condition.trim().eq_ignore_ascii_case(op)),
            "Expected the native goal's condition"
        );
        anyhow::ensure!(cfg.arbiter(key).is_none(), "An arbiter topic has no goal");
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)? {
            return Ok(None);
        }
        let Some((engine, worker)) = cfg
            .portable_route(key)
            .filter(|(engine, _)| *engine == crate::interaction::ForegroundEngine::Claude)
        else {
            anyhow::bail!("Expected a Claude-served topic");
        };
        let session: i64 = tx.query_row(
            "SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1",
            params![key.chat_id, key.thread_id, cfg.human_id],
            |r| r.get(0),
        )?;
        let existing = goal_on(&tx, key, cfg.human_id)?;
        if let Some(goal) = existing.as_ref().filter(|goal| goal["status"] == "native")
            && let Some(last) = goal["last_instruction"].as_str()
        {
            let pending: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM interaction_instructions WHERE id=?1
                 AND phase IN ('queued','submitting','steering'))",
                [last],
                |r| r.get(0),
            )?;
            if pending {
                return Ok(None);
            }
        }
        let same = existing
            .as_ref()
            .filter(|goal| goal["status"] == "native" && goal["objective"] == condition.trim());
        let (id, round) = match same {
            Some(goal) => (
                goal["id"].as_str().unwrap_or_default().to_owned(),
                goal["rounds"].as_i64().unwrap_or(0) + 1,
            ),
            None => (Uuid::now_v7().to_string(), 1),
        };
        let epoch = super::stopping::admission_epoch_on(&tx, key)?;
        let source = SourceInput {
            channel: GOAL_CHANNEL.into(),
            event_id: Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("native-goal-rearm:{id}:{round}").as_bytes(),
            )
            .to_string(),
            update_id: None,
            human_id: cfg.human_id,
            target_sessions: vec![session],
            origin: crate::interaction::ReturnRoute {
                chat_id: key.chat_id,
                thread_id: key.thread_id,
                message_id: None,
            },
            text: text.clone(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let (next, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::New,
            &self.instance_id,
            Some((engine, &worker.transport.source, worker.agy_cli)),
            &epoch,
        )?;
        if !fresh {
            return Ok(None);
        }
        let mut author = json!({"kind":"goal_continuation","authorized_human":cfg.human_id,
            "goal":id,"round":round,"goal_parent":"native-goal-rearm","native_goal_rearm":true});
        if let Some((goal, offset)) = expected {
            author["expected_native_goal"] = json!({"goalId":goal,"offset":offset});
        }
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![next.input_id, author.to_string()],
        )?;
        tx.execute(
            "INSERT INTO gateway_goals(chat_id,thread_id,human_id,id,objective,status,parent_instruction,rounds,last_instruction,pending_dispatch,updated_at)
             VALUES(?1,?2,?3,?4,?5,'native','native-goal-rearm',?6,?7,1,?8)
             ON CONFLICT(chat_id,thread_id) DO UPDATE SET human_id=?3,id=?4,objective=?5,status='native',
               parent_instruction='native-goal-rearm',rounds=?6,last_instruction=?7,pending_dispatch=1,detail=NULL,updated_at=?8",
            params![key.chat_id, key.thread_id, cfg.human_id, id, condition.trim(), round, next.id, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(Some(next))
    }
}

impl Store {
    /// Continuations admitted but not yet handed to the writer.
    pub(crate) fn gateway_goals_pending(&self) -> Result<Vec<(String, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut statement = conn.prepare(
            "SELECT last_instruction,human_id FROM gateway_goals
             WHERE pending_dispatch=1 AND status IN ('active','native') AND last_instruction IS NOT NULL",
        )?;
        let rows = statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub(crate) fn gateway_goal_dispatched(&self, instruction: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE gateway_goals SET pending_dispatch=0 WHERE last_instruction=?1",
            [instruction],
        )?;
        Ok(())
    }
}

fn goal_on(conn: &Connection, key: SessionKey, human: i64) -> Result<Option<Value>> {
    Ok(conn
        .query_row(
            "SELECT id,objective,status,parent_instruction,rounds,last_instruction,detail,updated_at
             FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2 AND human_id=?3",
            params![key.chat_id, key.thread_id, human],
            |r| {
                Ok(json!({"id":r.get::<_,String>(0)?,"objective":r.get::<_,String>(1)?,
                    "status":r.get::<_,String>(2)?,"parent_instruction":r.get::<_,String>(3)?,
                    "rounds":r.get::<_,i64>(4)?,"last_instruction":r.get::<_,Option<String>>(5)?,
                    "detail":r.get::<_,Option<String>>(6)?,"updated_at":r.get::<_,String>(7)?}))
            },
        )
        .optional()?)
}

/// A continuation stays allowed only while its goal is the current active one.
pub(super) fn continuation_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != "goal_continuation"
        || author["authorized_human"].as_i64() != Some(input.human_id)
    {
        return Ok(false);
    }
    // A native goal re-arm stays allowed while its row is the current one; a
    // Gateway round only while its goal is active.
    let native = author["native_goal_rearm"] == true;
    Ok(
        goal_on(conn, input.target, input.human_id)?.is_some_and(|goal| {
            goal["status"] == if native { "native" } else { "active" }
                && goal["id"] == author["goal"]
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_goal_lifecycle_is_per_topic_and_human() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(-1, Some(7));
        assert!(store.gateway_goal(key, 100).unwrap().is_none());
        let goal = store
            .gateway_goal_set(key, 100, "Ship it", "parent-1")
            .unwrap();
        assert_eq!(goal["status"], "active");
        assert_eq!(goal["rounds"], 0);
        assert!(store.gateway_goal(key, 101).unwrap().is_none());
        let paused = store
            .gateway_goal_status(key, 100, "paused", None)
            .unwrap()
            .unwrap();
        assert_eq!(paused["status"], "paused");
        let replaced = store
            .gateway_goal_set(key, 100, "Ship more", "parent-2")
            .unwrap();
        assert_eq!(replaced["status"], "active");
        assert_ne!(replaced["id"], goal["id"]);
        assert!(store.gateway_goal_status(key, 100, "bogus", None).is_err());
        assert!(store.gateway_goals_pending().unwrap().is_empty());
        assert!(
            store
                .gateway_goal_status(key, 100, "cleared", None)
                .unwrap()
                .is_none()
        );
        assert!(store.gateway_goal(key, 100).unwrap().is_none());
    }

    /// A native Claude goal blocked outside a Gateway turn is re-armed as one
    /// attributed `/goal` round: never a control command, never twice while
    /// one is on its way, never under a Stop, and its authority ends when the
    /// row goes (repetition guard, clear) or another goal replaces it.
    #[test]
    fn a_native_goal_rearm_is_one_attributed_goal_round() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(10));
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        let cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":10,"name":"Refactor","harness":"claude"},
                {"topic_id":11,"name":"Codex"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        for control in ["clear", "pause", "resume", "  "] {
            assert!(
                store
                    .claim_native_goal_rearm(&cfg, key, control, None)
                    .is_err(),
                "{control}"
            );
        }
        let codex = SessionKey::new(100, Some(11));
        store
            .ensure_session(codex, 100, &super::super::tests::defaults())
            .unwrap();
        assert!(
            store
                .claim_native_goal_rearm(&cfg, codex, "ship it", None)
                .is_err()
        );

        let first = store
            .claim_native_goal_rearm(&cfg, key, " ship it ", Some((Uuid::nil(), 42)))
            .unwrap()
            .unwrap();
        assert_eq!(first.text, "/goal ship it");
        assert_eq!(first.target, key);
        let author = store.interaction_author(&first.id, 100).unwrap().unwrap();
        assert_eq!(author["kind"], "goal_continuation");
        assert_eq!(author["native_goal_rearm"], true);
        assert_eq!(
            author["expected_native_goal"],
            json!({"goalId":Uuid::nil(),"offset":42})
        );
        assert_eq!(author["authorized_human"], 100);
        assert!(
            store
                .interaction_session_input_allowed(&first.id, 100)
                .unwrap()
        );
        // It is handed to the writer once; Gateway never runs its own rounds for it.
        assert_eq!(
            store.gateway_goals_pending().unwrap(),
            vec![(first.id.clone(), 100)]
        );
        store.gateway_goal_dispatched(&first.id).unwrap();
        assert!(store.gateway_goals_pending().unwrap().is_empty());
        assert!(
            store
                .claim_gateway_goal_continuation(&cfg, key, &first.id)
                .unwrap()
                .is_none()
        );
        // One re-arm at a time.
        assert!(
            store
                .claim_native_goal_rearm(&cfg, key, "ship it", None)
                .unwrap()
                .is_none()
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
                [&first.id],
            )
            .unwrap();
        let second = store
            .claim_native_goal_rearm(&cfg, key, "ship it", None)
            .unwrap()
            .unwrap();
        assert_ne!(second.id, first.id);
        let goal = store.gateway_goal(key, 100).unwrap().unwrap();
        assert_eq!(
            (goal["status"].as_str(), goal["rounds"].as_i64()),
            (Some("native"), Some(2))
        );
        // The earlier round's goal row is the same; a different goal replaces it.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
                [&second.id],
            )
            .unwrap();
        let other = store
            .claim_native_goal_rearm(&cfg, key, "another goal", None)
            .unwrap()
            .unwrap();
        assert!(
            !store
                .interaction_session_input_allowed(&second.id, 100)
                .unwrap()
        );
        assert!(
            store
                .interaction_session_input_allowed(&other.id, 100)
                .unwrap()
        );
        // The repetition guard or a clear removes the authority.
        store
            .gateway_goal_status(key, 100, "cleared", None)
            .unwrap();
        assert!(
            !store
                .interaction_session_input_allowed(&other.id, 100)
                .unwrap()
        );
    }
}
