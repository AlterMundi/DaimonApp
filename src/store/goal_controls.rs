//! Attributed goal-control intents. Retention is not native execution or approval.
use super::*;
use crate::{codex::NativeGoalSnapshot, interaction::InputReference};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalAction {
    Start,
    Edit,
    Pause,
    Resume,
    Clear,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalPlan {
    pub action: GoalAction,
    pub expected: NativeGoalSnapshot,
    pub objective: Option<String>,
    pub token_budget: Option<i64>,
    /// Exact selected clause from the retained human input, not rewritten speech.
    pub followup: Option<String>,
}
impl GoalPlan {
    pub(crate) fn delegatable(&self) -> bool {
        matches!(
            self.action,
            GoalAction::Edit | GoalAction::Pause | GoalAction::Resume
        ) && self.token_budget.is_none()
            && self.followup.is_none()
    }
    pub fn validate(&self) -> Result<()> {
        use GoalAction::*;
        if self
            .objective
            .as_ref()
            .is_some_and(|v| v.chars().count() > 4000)
        {
            bail!(
                "Goal objective must be at most 4000 characters; retain full task context separately"
            );
        }
        if self.expected.revision.is_empty()
            || self.expected.revision.len() > 512
            || !self
                .expected
                .revision
                .bytes()
                .all(|v| (33..=126).contains(&v))
            || self.token_budget.is_some_and(|v| v <= 0)
            || self.objective.as_ref().is_some_and(|v| v.trim().is_empty())
            || self
                .followup
                .as_ref()
                .is_some_and(|v| v.trim().is_empty() || v.len() > 12000)
        {
            bail!("Invalid bounded goal-control plan");
        }
        match self.action {
            Start if self.expected.goal.is_some() || self.objective.is_none() => {
                bail!("Start requires an absent goal and objective")
            }
            Replace if self.expected.goal.is_none() || self.objective.is_none() => {
                bail!("Replace requires an existing goal and new objective")
            }
            Edit if self.expected.goal.is_none()
                || (self.objective.is_none() && self.token_budget.is_none()) =>
            {
                bail!("Edit requires a goal and changed objective or budget")
            }
            Pause | Resume | Clear
                if self.expected.goal.is_none()
                    || self.objective.is_some()
                    || self.token_budget.is_some() =>
            {
                bail!("Status/clear controls require an existing goal and no replacement payload")
            }
            _ => (),
        }
        if matches!(self.action, Resume) {
            self.expected
                .goal
                .as_ref()
                .expect("validated goal")
                .ensure_resumable()?;
        }
        Ok(())
    }
}

// One bounded compatibility repair for legacy oversized start intents. Other
// native rejections, partial effects and missing/uncertain receipts stay immutable.
fn repairable_objective_rejection(value: &Value, next: &Value) -> bool {
    let d = &value["intent"];
    let old = &d["plan"];
    let r = &value["result"];
    value["phase"] == "rejected"
        && d["proposal"] == false
        && d["delegation"].is_null()
        && d["recovery"].is_null()
        && d["objective_validation_repair"].is_null()
        && r["native_error_code"] == -32600
        && r["error"] == "goal objective must be at most 4000 characters | code -32600"
        && r["native_receipt"].is_null()
        && r["replacement_clear"].is_null()
        && old["action"] == "start"
        && old["expected"]["goal"].is_null()
        && old["objective"]
            .as_str()
            .is_some_and(|s| s.chars().count() > 4000)
        && next["objective"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 4000)
        && ["action", "expected", "token_budget", "followup"]
            .iter()
            .all(|k| old[*k] == next[*k])
}

pub(super) fn unclaimed_on(conn: &Connection, human: i64, kind: &str, event: &str) -> Result<()> {
    let held:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_goal_inputs WHERE human_id=?1 AND source_kind=?2 AND source_event=?3)",params![human,kind,event],|r|r.get(0))?;
    if held {
        bail!("Original input has a retained goal-control selection");
    }
    Ok(())
}

pub(super) fn binding_on(conn: &Connection, human: i64, key: SessionKey) -> Result<Value> {
    let (session, native) = super::presentation::entry_on(conn, human, key)?;
    Ok(json!([
        super::presentation::entry_binding(conn, human, key, session)?,
        session,
        native,
        super::stopping::admission_epoch_on(conn, key)?
    ]))
}
pub(super) fn read_on(conn: &Connection, human: i64, entry: SessionKey, id: &str) -> Result<Value> {
    super::presentation::entry_on(conn, human, entry)?;
    let (raw,phase,result):(String,String,Option<String>)=conn.query_row(
        "SELECT doc,phase,result FROM interaction_goal_controls WHERE id=?1 AND human_id=?2 AND entry_chat=?3 AND entry_topic=?4",
        params![id,human,entry.chat_id,entry.thread_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).context("Selected goal control is outside this owned entry")?;
    Ok(
        json!({"id":id,"phase":phase,"retryable_outcome":matches!(phase.as_str(),"known_unsent"|"retained_unsent"),"intent":serde_json::from_str::<Value>(&raw)?,
        "result":result.map(|s|serde_json::from_str::<Value>(&s)).transpose()?}),
    )
}
fn control_view_on(conn: &Connection, human: i64, entry: SessionKey, id: &str) -> Result<Value> {
    let value = read_on(conn, human, entry, id)?;
    let doc = &value["intent"];
    let (session, native) = super::presentation::entry_on(conn, human, entry)?;
    let current = eligible_on(conn, human, entry, &value).is_ok();
    let target: SessionKey = serde_json::from_value(doc["target"].clone())?;
    let label:Option<String>=conn.query_row("SELECT session_title FROM sessions WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3",params![target.chat_id,target.thread_id,human],|r|r.get(0)).optional()?.flatten();
    Ok(json!({"schema":"telecodex.goal-control-view/v1","id":id,
        "binding":super::presentation::entry_binding(conn,human,entry,session)?,"entry_binding":[human,entry,session,native],
        "phase":value["phase"],"current":current,"can_confirm":current && value["phase"]=="awaiting_confirmation",
        "label":label.unwrap_or_else(||format!("Topic {}",target.thread_id)),"action":doc["plan"]["action"],
        "proposal":doc["proposal"],"plan":doc["plan"],"reason":doc["reason"],"result":value["result"]}))
}

pub(super) fn command_generation_on(
    conn: &Connection,
    target: SessionKey,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM bot_state WHERE key=?",
        [format!(
            "goal_intent:{}:{}",
            target.chat_id, target.thread_id
        )],
        |r| r.get(0),
    )
    .optional()
    .map_err(Into::into)
}
fn eligible_on(conn: &Connection, human: i64, entry: SessionKey, value: &Value) -> Result<()> {
    let d = &value["intent"];
    let target: SessionKey = serde_json::from_value(d["target"].clone())?;
    if d["delegation"].is_object() {
        super::goal_delegations::validate_on(conn, human, target, &d["delegation"])?;
    }
    if d["recovery"].is_object() {
        super::goal_retries::validate_control_on(conn, human, target, d)?;
    }
    let generation = serde_json::to_value(command_generation_on(conn, target)?)?;
    let expected_generation = if d["ever_claimed"] == true
        || matches!(value["phase"].as_str(), Some("claimed" | "submitted"))
    {
        &value["id"]
    } else {
        &d["goal_command_generation"]
    };
    if &generation != expected_generation {
        bail!("A later explicit goal command replaced this selected control generation");
    }
    if binding_on(conn, human, entry)? != d["entry_binding"]
        || binding_on(conn, human, target)? != d["target_binding"]
        || (!d["recovery"].is_object()
            && d["expires_at"]
                .as_i64()
                .is_none_or(|t| t <= Utc::now().timestamp()))
        || super::stopping::fenced_on(conn, entry)?
        || super::stopping::fenced_on(conn, target)?
        || super::maintenance_writer_held_on(conn, entry)?
        || super::maintenance_writer_held_on(conn, target)?
    {
        bail!("Goal-control binding, permission, deadline or writer availability changed");
    }
    let original = &d["original"];
    if original["relay"].is_object() {
        let reference = serde_json::from_value(original["input_ref"].clone())?;
        let (source, relay) = relayed_source_on(conn, human, entry, target, &reference)?
            .context("Exact goal relay authority changed")?;
        if relay != original["relay"]
            || serde_json::to_value(&source)? != original["source"]
            || serde_json::to_value(super::dialogue::original_order_on(conn, &source)?)?
                != original["capture_order"]
        {
            bail!("Exact goal relay authority changed");
        }
    }
    Ok(())
}
/// An integrator may interpret the original accepted in this selected work
/// topic only through its exact, still-pending first-hop dependency receipt.
fn relayed_source_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    target: SessionKey,
    reference: &InputReference,
) -> Result<Option<(crate::interaction::SourceInput, Value)>> {
    let Some(update) = reference.update().filter(|_| entry != target) else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT r.id,p.id,i.id,x.channel
         FROM interaction_direct_parents direct
         JOIN interaction_instructions p ON p.id=direct.instruction
         JOIN interaction_sources x ON x.id=p.input_id
         JOIN interaction_session_requests r ON r.parent_instruction=p.id AND r.human_id=x.human_id
         JOIN interaction_instructions i ON i.id=r.target_instruction
         JOIN interaction_session_authors a ON a.input_id=i.input_id
         JOIN sessions e ON e.id=i.session_id
         JOIN native_input_receipts n ON n.update_id=x.update_id
           AND n.native_thread=json_extract(p.doc,'$.native_thread')
           AND n.native_turn=json_extract(p.doc,'$.native_turn')
         WHERE x.update_id=?1 AND x.human_id=?2 AND x.channel LIKE 'telegram:%'
           AND x.origin_chat=?3 AND x.origin_thread=?4
           AND r.caller_chat=?3 AND r.caller_topic=?4
           AND e.chat_id=?5 AND e.thread_id=?6 AND e.creator_user_id=?2
           AND p.phase='accepted' AND i.phase='accepted' AND r.phase='requested'
           AND json_extract(a.doc,'$.kind')='session_request'
           AND json_extract(a.doc,'$.local_request')=r.id
           AND json_extract(a.doc,'$.parent_instruction')=p.id
           AND json_extract(a.doc,'$.authorized_human')=?2
           AND json_extract(a.doc,'$.human_parent.input_ref')=?1
           AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w WHERE w.parent_instruction=p.id)
         ORDER BY r.id LIMIT 2",
    )?;
    let candidates = stmt
        .query_map(
            params![
                update,
                human,
                target.chat_id,
                target.thread_id,
                entry.chat_id,
                entry.thread_id
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [(request, parent, received, channel)] = candidates.as_slice() else {
        return Ok(None);
    };
    let original = super::session_requests::instruction_on(conn, parent, human)?;
    let relay = super::session_requests::instruction_on(conn, received, human)?;
    if original.target != target
        || relay.target != entry
        || !super::session_requests::current_bound_turn_on(conn, &original)?
        || !super::session_requests::current_bound_turn_on(conn, &relay)?
    {
        return Ok(None);
    }
    let (source, message) = super::dialogue::original_owned_on(
        conn,
        target,
        human,
        original
            .native_thread
            .as_deref()
            .context("Relay original native binding missing")?,
        reference,
        channel,
        false,
    )?;
    if message
        .as_ref()
        .and_then(|m| m.from.as_ref())
        .is_none_or(|u| u.is_bot)
    {
        bail!("Actual human input required");
    }
    Ok(Some((
        source,
        json!({"request":request,"parent":parent,"received":received}),
    )))
}

fn source_on(
    conn: &Connection,
    actor: &LiveTaskActor<'_>,
    reference: &InputReference,
    target: Option<SessionKey>,
) -> Result<Value> {
    let relay = match target.filter(|_| actor.integrator) {
        Some(target) => relayed_source_on(conn, actor.human, actor.key, target, reference)?,
        None => None,
    };
    let (source, message, scope) = if let Some((source, scope)) = relay {
        super::matrix::unclaimed_on(
            conn,
            actor.human,
            &source.channel,
            &source.event_id,
            source.update_id,
        )?;
        (source, None, Some(scope))
    } else {
        let (source, message) = super::dialogue::original_on(
            conn,
            actor.key,
            actor.human,
            actor.native,
            reference,
            "",
            false,
        )?;
        (source, message, None)
    };
    if message
        .as_ref()
        .is_some_and(|m| m.from.as_ref().is_none_or(|u| u.is_bot))
    {
        bail!("Actual human input required");
    }
    if source.text.trim().is_empty() {
        bail!("Original input is empty");
    }
    let order = super::dialogue::original_order_on(conn, &source)?
        .context("Original capture chronology unavailable")?;
    // Journaling a direct native original also records an instruction. It
    // does not select an alternate route for the same human's goal control.
    let routed: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM interaction_sources x
            WHERE x.human_id=?1 AND ((x.update_id=?2 AND ?2 IS NOT NULL)
                OR (x.channel='conversation' AND x.event_id=?3 AND ?2 IS NULL))
              AND (json_array_length(x.doc,'$.target_sessions')>0 OR EXISTS(
                    SELECT 1 FROM interaction_instructions i WHERE i.input_id=x.id))
              AND NOT EXISTS(
                    SELECT 1 FROM interaction_direct_parents d
                    JOIN interaction_instructions i ON i.id=d.instruction
                    JOIN sessions owner ON owner.id=i.session_id
                    WHERE i.input_id=x.id AND (i.id=?5 OR (
                        ?5 IS NULL AND i.phase='accepted' AND owner.creator_user_id=?1
                        AND owner.chat_id=?6 AND owner.thread_id=?7
                        AND json_extract(i.doc,'$.native_thread')=?8))
                      AND NOT EXISTS(SELECT 1 FROM interaction_instructions competing
                                     WHERE competing.input_id=x.id AND competing.id<>i.id))
         ) OR EXISTS(SELECT 1 FROM interaction_creations WHERE human_id=?1 AND input_update=?4)
           OR EXISTS(SELECT 1 FROM conversation_decisions
                     WHERE human_id=?1 AND json_extract(doc,'$.source_input')=?3)",
        params![
            actor.human,
            reference.update(),
            reference.event(),
            reference,
            scope.as_ref().and_then(|v| v["parent"].as_str()),
            actor.key.chat_id,
            actor.key.thread_id,
            actor.native
        ],
        |r| r.get(0),
    )?;
    if routed {
        bail!("Original input already has a selected route, creation or answer");
    }
    let mut value = json!({"input_ref":reference,"capture_order":order,"source":source});
    if let Some(scope) = scope {
        value["relay"] = scope;
    }
    Ok(value)
}
fn claim_source_on(conn: &Connection, human: i64, source: &Value, id: &str) -> Result<()> {
    let reference: InputReference = serde_json::from_value(source["input_ref"].clone())?;
    conn.execute("INSERT INTO interaction_goal_inputs(human_id,source_kind,source_event,control_id) VALUES(?1,?2,?3,?4)",
        params![human,if reference.update().is_some(){"telegram"}else{"conversation"},reference.event(),id])?;
    Ok(())
}

fn validate_claimed_on(
    conn: &Connection,
    instance: &str,
    human: i64,
    entry: SessionKey,
    id: &str,
    attempt: &str,
) -> Result<()> {
    let value = read_on(conn, human, entry, id)?;
    if value["intent"]["attempt"] != attempt {
        bail!("Goal submission attempt was replaced");
    }
    let owned:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_goal_controls WHERE id=?1 AND phase IN ('claimed','submitted') AND instance_id=?2)",params![id,instance],|r|r.get(0))?;
    if !owned {
        bail!("Goal attempt is no longer owned by this submission");
    }
    let d = &value["intent"];
    let newer:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_goal_controls WHERE human_id=?1 AND target_chat=?2 AND target_topic=?3 AND id!=?4 AND json_extract(doc,'$.authorization_order')>?5)",params![human,d["target"]["chat_id"].as_i64(),d["target"]["thread_id"].as_i64(),id,d["authorization_order"].as_i64()],|r|r.get(0))?;
    if newer {
        bail!("Later captured human goal direction superseded this submission");
    }
    eligible_on(conn, human, entry, &value)
}

pub(super) fn record_attempt_on(
    conn: &Connection,
    id: &str,
    outcome: &Value,
    actor: &Value,
) -> Result<()> {
    let (Some(attempt), Some(phase)) = (outcome["attempt"].as_str(), outcome["phase"].as_str())
    else {
        return Ok(());
    };
    let result = outcome["result"].to_string();
    conn.execute("INSERT OR IGNORE INTO goal_control_attempt_receipts(control_id,attempt,phase,result,actor,recorded_at) VALUES(?1,?2,?3,?4,?5,?6)",params![id,attempt,phase,result,actor.to_string(),now_string()])?;
    let retained:String=conn.query_row("SELECT result FROM goal_control_attempt_receipts WHERE control_id=?1 AND attempt=?2 AND phase=?3",params![id,attempt,phase],|r|r.get(0))?;
    if serde_json::from_str::<Value>(&retained)? != outcome["result"] {
        bail!("Retained goal attempt receipt is immutable");
    }
    Ok(())
}

// The native CAS checks the new control's current precondition. A prior
// partial edit can be passed only with a retained receipt for its exact
// attempt proving the metadata committed and the activation never started.
fn partial_edit_allows_fresh_human_control(
    next: &Value,
    old: &Value,
    result: &Value,
    retained: &Value,
) -> bool {
    let expected = &next["plan"]["expected"]["goal"];
    let edit = &old["plan"];
    let receipt = &result["native_receipt"];
    let Some(thread) = next["target_binding"][2].as_str() else {
        return false;
    };
    let Ok(snapshot) = serde_json::from_value::<NativeGoalSnapshot>(receipt.clone()) else {
        return false;
    };
    let (Some(next_order), Some(old_order)) = (
        next["authorization_order"].as_i64(),
        old["authorization_order"].as_i64(),
    ) else {
        return false;
    };
    matches!(next["plan"]["action"].as_str(), Some("clear" | "replace"))
        && next["proposal"] == false
        && next["delegation"].is_null()
        && next["original"].is_object()
        && next_order > old_order
        && next["target_binding"] == old["target_binding"]
        && expected["threadId"] == thread
        && expected["createdAt"] == receipt["goal"]["createdAt"]
        && expected["objective"] == receipt["goal"]["objective"]
        && edit["action"] == "edit"
        && edit["followup"].is_null()
        && edit["expected"]["goal"]["threadId"] == thread
        && result == retained
        && result["automatic_retry"] == false
        && result["replacement_clear"].is_null()
        && receipt["activation"]
            == json!({
                "kind": "notStarted",
                "reason": "Native activation not submitted: NotIdle"
            })
        && !snapshot.revision.is_empty()
        && receipt["revision"] != edit["expected"]["revision"]
        && snapshot.goal.is_some_and(|goal| goal.thread_id == thread)
}

pub(super) fn claim_on(
    conn: &Connection,
    instance: &str,
    human: i64,
    entry: SessionKey,
    id: &str,
    execution_actor: Value,
) -> Result<(Value, bool)> {
    let value = read_on(conn, human, entry, id)?;
    if !matches!(
        value["phase"].as_str(),
        Some("prepared" | "known_unsent" | "retained_unsent")
    ) {
        return Ok((value, false));
    }
    eligible_on(conn, human, entry, &value)?;
    let d = &value["intent"];
    let newer:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_goal_controls WHERE human_id=?1 AND target_chat=?2 AND target_topic=?3 AND id!=?4 AND json_extract(doc,'$.authorization_order')>?5)",params![human,d["target"]["chat_id"].as_i64(),d["target"]["thread_id"].as_i64(),id,d["authorization_order"].as_i64()],|r|r.get(0))?;
    if newer {
        conn.execute(
            "UPDATE interaction_goal_controls SET phase='superseded' WHERE id=?1",
            [id],
        )?;
        let value = read_on(conn, human, entry, id)?;
        return Ok((value, false));
    }
    let mut conflicts = conn.prepare(
        "SELECT c.phase, c.doc, c.result, r.result, c.id
         FROM interaction_goal_controls c LEFT JOIN goal_control_attempt_receipts r
           ON r.control_id=c.id AND r.attempt=json_extract(c.doc,'$.attempt') AND r.phase=c.phase
         WHERE c.human_id=?1 AND c.target_chat=?2 AND c.target_topic=?3
           AND c.phase IN ('submitted','uncertain','partial')
           AND json_extract(c.doc,'$.reconciled_by') IS NULL",
    )?;
    let mut rows = conflicts.query(params![
        human,
        d["target"]["chat_id"].as_i64(),
        d["target"]["thread_id"].as_i64()
    ])?;
    let mut reconciles = Vec::<String>::new();
    while let Some(row) = rows.next()? {
        let phase: String = row.get(0)?;
        let result: Option<String> = row.get(2)?;
        let retained: Option<String> = row.get(3)?;
        if let ("partial", Some(result), Some(retained)) = (phase.as_str(), result, retained) {
            let old: String = row.get(1)?;
            if partial_edit_allows_fresh_human_control(
                d,
                &serde_json::from_str(&old)?,
                &serde_json::from_str(&result)?,
                &serde_json::from_str(&retained)?,
            ) {
                reconciles.push(row.get(4)?);
                continue;
            }
        }
        bail!("Target has an unconfirmed goal-control outcome; inspect it before another mutation");
    }
    let mut claimed = d.clone();
    claimed["reconciles_partial_controls"] = json!(reconciles);
    if value["result"].is_object() {
        let previous = json!({"attempt":d["attempt"],"phase":value["phase"],"result":value["result"],"worker_execution":d["worker_execution"]});
        if !claimed["previous_outcomes"].is_array() {
            claimed["previous_outcomes"] = json!([]);
        }
        claimed["previous_outcomes"]
            .as_array_mut()
            .expect("array")
            .push(previous);
        let retained = claimed["previous_outcomes"].as_array_mut().expect("array");
        for outcome in retained.iter() {
            record_attempt_on(
                conn,
                id,
                outcome,
                &json!({"source":"retained_previous_outcome","worker_execution":outcome["worker_execution"]}),
            )?;
        }
        if retained.len() > 16 {
            retained.drain(..retained.len() - 16);
        }
        claimed["previous_outcomes_count"] = json!(
            d["previous_outcomes_count"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(1)
        );
    }
    claimed["worker_execution"] = Value::Null;
    claimed["execution_actor"] = execution_actor;
    claimed["ever_claimed"] = json!(true);
    claimed["attempt"] = json!(Uuid::now_v7().to_string());
    let target: SessionKey = serde_json::from_value(d["target"].clone())?;
    conn.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![format!("goal_intent:{}:{}",target.chat_id,target.thread_id),id])?;
    conn.execute(
            "UPDATE interaction_goal_controls SET phase='claimed',instance_id=?2,doc=?3,result=NULL WHERE id=?1",
            params![id, instance,claimed.to_string()],
        )?;
    Ok((read_on(conn, human, entry, id)?, true))
}

impl Store {
    pub(super) fn init_goal_controls(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_goal_controls(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,entry_chat INTEGER NOT NULL,entry_topic INTEGER NOT NULL,target_chat INTEGER NOT NULL,target_topic INTEGER NOT NULL,phase TEXT NOT NULL,doc TEXT NOT NULL,result TEXT,instance_id TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS goal_control_attempt_receipts(control_id TEXT NOT NULL REFERENCES interaction_goal_controls(id),attempt TEXT NOT NULL,phase TEXT NOT NULL,result TEXT NOT NULL,actor TEXT NOT NULL,recorded_at TEXT NOT NULL,PRIMARY KEY(control_id,attempt,phase));
        CREATE TABLE IF NOT EXISTS interaction_goal_inputs(human_id INTEGER NOT NULL,source_kind TEXT NOT NULL,source_event TEXT NOT NULL,control_id TEXT NOT NULL REFERENCES interaction_goal_controls(id),PRIMARY KEY(human_id,source_kind,source_event));")?;
        let tx = conn.transaction()?;
        let interrupted = {
            let mut query=tx.prepare("SELECT id,CASE WHEN phase='submitted' THEN 'uncertain' ELSE 'retained_unsent' END FROM interaction_goal_controls WHERE instance_id!=?1 AND phase IN ('claimed','submitted') AND json_extract(doc,'$.attempt') IS NOT NULL")?;
            query
                .query_map([&self.instance_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        // Retain the actual prior attempt/actor before another claim replaces
        // them. A restart before the durable write marker is known unsent;
        // after that marker the effect stays uncertain, never replayable.
        tx.execute("UPDATE interaction_goal_controls SET result=json_object('restart_reconciliation',json('true'),'native_write_started',json(CASE WHEN phase='submitted' THEN 'true' ELSE 'false' END),'outcome',CASE WHEN phase='submitted' THEN 'uncertain' ELSE 'known_unsent' END) WHERE instance_id!=?1 AND phase IN ('claimed','submitted') AND json_extract(doc,'$.attempt') IS NOT NULL AND result IS NULL",[&self.instance_id])?;
        tx.execute("UPDATE interaction_goal_controls SET phase=CASE WHEN phase='submitted' THEN 'uncertain' ELSE 'retained_unsent' END WHERE instance_id!=?1 AND phase IN ('prepared','claimed','submitted')",[&self.instance_id])?;
        for (id, phase) in interrupted {
            super::topic_publications::goal_control_on(&tx, &id, &phase)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn goal_control_read(&self, human: i64, entry: SessionKey, id: &str) -> Result<Value> {
        read_on(
            &self.conn.lock().expect("store mutex poisoned"),
            human,
            entry,
            id,
        )
    }
    /// Human-readable views of this entry's retained controls, without native I/O
    /// or new decision authority. Actual execution still checks native revision.
    pub fn goal_control_view(&self, human: i64, entry: SessionKey, id: &str) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        control_view_on(&conn, human, entry, id)
    }
    pub fn goal_control_views(&self, human: i64, entry: SessionKey, before: i64) -> Result<Value> {
        if before < 0 {
            bail!("Invalid goal-control cursor");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, entry)?;
        let mut query=conn.prepare("SELECT rowid,id FROM interaction_goal_controls WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND phase NOT IN ('acknowledged','cancelled','superseded','rejected') AND (?4=0 OR rowid<?4) ORDER BY rowid DESC LIMIT 33")?;
        let rows = query
            .query_map(
                params![human, entry.chat_id, entry.thread_id, before],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let items = rows
            .iter()
            .take(32)
            .map(|(_, id)| {
                let mut view = control_view_on(&conn, human, entry, id)?;
                // Full objective/reason/follow-up are fetched only when reviewed.
                view.as_object_mut().expect("control view").remove("plan");
                view.as_object_mut().expect("control view").remove("reason");
                view.as_object_mut().expect("control view").remove("result");
                Ok(view)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(
            json!({"schema":"telecodex.goal-control-list/v1","binding":super::presentation::entry_binding(&conn,human,entry,session)?,
            "entry_binding":[human,entry,session,native],"items":items,"more":rows.len()>32,"cursor":rows.iter().take(32).next_back().map(|r|r.0).unwrap_or(before)}),
        )
    }
    /// A missing original is an assistant proposal, never an implicit human command.
    #[allow(clippy::too_many_arguments)]
    pub fn goal_control_prepare(
        &self,
        actor: &LiveTaskActor<'_>,
        target: SessionKey,
        target_binding: &Value,
        reference: Option<&InputReference>,
        plan: &GoalPlan,
        reason: &str,
        closed: &CancellationToken,
    ) -> Result<(Value, bool)> {
        plan.validate()?;
        if reason.trim().is_empty() || reason.len() > 2000 {
            bail!("Bounded goal-control reason required");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        super::live_tasks::actor_on(&tx, actor, closed)?;
        let entry_binding = binding_on(&tx, actor.human, actor.key)?;
        let actual_binding = binding_on(&tx, actor.human, target)?;
        let delegation = if reference.is_none() && plan.delegatable() {
            super::goal_delegations::grant_on(&tx, actor.human, target, false)
                .ok()
                .map(|mut grant| {
                    grant["principal"] = json!("daimon");
                    grant
                })
        } else {
            None
        };
        if !actor.integrator && (delegation.is_none() || reference.is_some()) {
            bail!(
                "This execution requires an effective goal delegation for the selected operation"
            );
        }
        // Match the inspected public binding format, including incarnation.
        if json!({"binding":actual_binding[0],"entry_binding":[actor.human,target,actual_binding[1],actual_binding[2]]})
            != *target_binding
        {
            bail!("Selected target binding changed after inspection");
        }
        let native = actual_binding[2]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("A selected existing native context is required")?;
        if plan
            .expected
            .goal
            .as_ref()
            .is_some_and(|g| g.thread_id != native)
        {
            bail!("Goal snapshot belongs to another target");
        }
        let identity = if let Some(reference) = reference {
            json!([actor.human, actor.key, reference])
        } else {
            json!([
                actor.human,
                actor.key,
                actor.local,
                actor.physical,
                target,
                plan,
                reason
            ])
        };
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("goal-control:{identity}").as_bytes(),
        )
        .to_string();
        let existing: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_goal_controls WHERE id=?1)",
            [&id],
            |r| r.get(0),
        )?;
        if existing {
            let value = read_on(&tx, actor.human, actor.key, &id)?;
            let d = &value["intent"];
            let next_plan = serde_json::to_value(plan)?;
            if let Some(reference) = reference
                && repairable_objective_rejection(&value, &next_plan)
                && d["target"] == serde_json::to_value(target)?
                && d["entry_binding"] == entry_binding
                && d["target_binding"] == actual_binding
            {
                // The native peer definitively rejected validation before any
                // effect. Preserve the original authority, key, deadline and
                // complete failed plan. Fresh interpretation has one bounded
                // submission window; expired payloads cannot execute unchanged.
                let mut checked = value.clone();
                checked["intent"]["expires_at"] = json!(Utc::now().timestamp() + 900);
                eligible_on(&tx, actor.human, actor.key, &checked)?;
                let held: String = tx.query_row(
                    "SELECT control_id FROM interaction_goal_inputs WHERE human_id=?1 AND source_kind=?2 AND source_event=?3",
                    params![actor.human, if reference.update().is_some() { "telegram" } else { "conversation" }, reference.event()],
                    |r| r.get(0),
                )?;
                if held != id || d["original"]["input_ref"] != serde_json::to_value(reference)? {
                    bail!("Original goal authority changed");
                }
                if !d["original"]["relay"].is_object() {
                    let (source, _) = super::dialogue::original_owned_on(
                        &tx,
                        actor.key,
                        actor.human,
                        actor.native,
                        reference,
                        "",
                        false,
                    )?;
                    let order = super::dialogue::original_order_on(&tx, &source)?;
                    if d["original"]["source"] != serde_json::to_value(source)?
                        || d["original"]["capture_order"] != serde_json::to_value(order)?
                    {
                        bail!("Original goal authority changed");
                    }
                }
                let mut revised = d.clone();
                revised["objective_validation_repair"] = json!({
                    "plan":d["plan"], "reason":d["reason"], "result":value["result"],
                    "attempt":d["attempt"], "actor":d["actor"], "expires_at":d["expires_at"], "at":now_string()
                });
                revised["expires_at"] = checked["intent"]["expires_at"].clone();
                revised["plan"] = next_plan;
                revised["reason"] = json!(reason);
                revised["repair_actor"] =
                    json!({"native":actor.native,"physical":actor.physical,"local":actor.local});
                if closed.is_cancelled() {
                    bail!("Goal controller expired before validation repair");
                }
                tx.execute("UPDATE interaction_goal_controls SET phase='known_unsent',doc=?2,instance_id=?3 WHERE id=?1 AND phase='rejected'", params![id,revised.to_string(),self.instance_id])?;
                let repaired = read_on(&tx, actor.human, actor.key, &id)?;
                tx.commit()?;
                return Ok((repaired, false));
            }
            if d["plan"] != next_plan
                || d["target"] != serde_json::to_value(target)?
                || d["reason"] != reason
                || d["entry_binding"] != entry_binding
                || d["target_binding"] != actual_binding
            {
                bail!("Goal intent is immutable");
            }
            if let Some(reference) = reference
                && actor.integrator
                && matches!(
                    value["phase"].as_str(),
                    Some("prepared" | "retained_unsent")
                )
                && value["result"].is_null()
                && d["original"].is_object()
                && d["proposal"] == false
                && d["attempt"].is_null()
                && d["ever_claimed"].is_null()
                && d["submission_window_renewal"].is_null()
                && d["expires_at"]
                    .as_i64()
                    .is_some_and(|deadline| deadline <= Utc::now().timestamp())
            {
                // The controller already verified the same expected native snapshot.
                // Only re-arm the expired, never-submitted exact interpretation.
                let mut renewed = value.clone();
                let window = &mut renewed["intent"];
                window["submission_window_renewal"] = json!({
                    "previous_expires_at": d["expires_at"], "at": now_string(),
                    "actor": {"native":actor.native,"physical":actor.physical,"local":actor.local}
                });
                window["expires_at"] = json!(Utc::now().timestamp() + 900);
                eligible_on(&tx, actor.human, actor.key, &renewed)?;
                let newer: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM interaction_goal_controls
                     WHERE human_id=?1 AND target_chat=?2 AND target_topic=?3 AND id!=?4
                       AND json_extract(doc,'$.authorization_order')>?5)",
                    params![
                        actor.human,
                        target.chat_id,
                        target.thread_id,
                        id,
                        d["authorization_order"].as_i64()
                    ],
                    |r| r.get(0),
                )?;
                let held: String = tx.query_row(
                    "SELECT control_id FROM interaction_goal_inputs
                     WHERE human_id=?1 AND source_kind=?2 AND source_event=?3",
                    params![
                        actor.human,
                        if reference.update().is_some() {
                            "telegram"
                        } else {
                            "conversation"
                        },
                        reference.event()
                    ],
                    |r| r.get(0),
                )?;
                anyhow::ensure!(
                    !newer
                        && held == id
                        && d["original"]["input_ref"] == serde_json::to_value(reference)?,
                    "Original goal authority changed"
                );
                if !d["original"]["relay"].is_object() {
                    let (source, _) = super::dialogue::original_owned_on(
                        &tx,
                        actor.key,
                        actor.human,
                        actor.native,
                        reference,
                        "",
                        false,
                    )?;
                    anyhow::ensure!(
                        d["original"]["source"] == serde_json::to_value(&source)?
                            && d["original"]["capture_order"]
                                == serde_json::to_value(super::dialogue::original_order_on(
                                    &tx, &source
                                )?)?,
                        "Original goal authority changed"
                    );
                }
                anyhow::ensure!(
                    !closed.is_cancelled(),
                    "Goal controller expired before renewal"
                );
                tx.execute(
                    "UPDATE interaction_goal_controls SET doc=?2,instance_id=?3 WHERE id=?1 AND phase IN ('prepared','retained_unsent')",
                    params![id,renewed["intent"].to_string(),self.instance_id],
                )?;
                tx.commit()?;
                return Ok((renewed, false));
            }
            return Ok((value, false));
        }
        let source = reference
            .map(|r| source_on(&tx, actor, r, Some(target)))
            .transpose()?;
        if let (Some(followup), Some(source)) = (&plan.followup, &source) {
            if !source["source"]["text"]
                .as_str()
                .is_some_and(|s| s.contains(followup))
            {
                bail!("Follow-up must be an exact selected clause of this human input");
            }
        }
        let barrier: i64 = tx.query_row(
            "SELECT COALESCE(MAX(id),0) FROM original_ingress_order",
            [],
            |r| r.get(0),
        )?;
        let phase = if source.is_some() || delegation.is_some() {
            "prepared"
        } else {
            "awaiting_confirmation"
        };
        let doc = json!({"entry":actor.key,"entry_binding":entry_binding,"target":target,"target_binding":actual_binding,
            "goal_command_generation":command_generation_on(&tx,target)?,"plan":plan,"reason":reason,"original":source,"proposal":source.is_none() && delegation.is_none(),"confirmation":null,
            "proposal_capture_barrier":barrier,"authorization_order":source.as_ref().map(|s|s["capture_order"].clone()).or_else(||delegation.as_ref().map(|_|json!(barrier))),"expires_at":Utc::now().timestamp()+900,
            "delegation":delegation,
            "actor":{"kind":if delegation.is_some(){"daimon"}else{"human_instruction_interpreter"},"native":actor.native,"physical":actor.physical,"local":actor.local},"created_at":now_string()});
        let value = json!({"id":id,"phase":phase,"intent":doc});
        eligible_on(&tx, actor.human, actor.key, &value)?;
        tx.execute("INSERT INTO interaction_goal_controls(id,human_id,entry_chat,entry_topic,target_chat,target_topic,phase,doc,instance_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![id,actor.human,actor.key.chat_id,actor.key.thread_id,target.chat_id,target.thread_id,phase,doc.to_string(),self.instance_id])?;
        if let Some(source) = source {
            claim_source_on(&tx, actor.human, &source, &id)?;
        }
        if closed.is_cancelled() {
            bail!("Goal intent controller expired before retention");
        }
        let value = read_on(&tx, actor.human, actor.key, &id)?;
        tx.commit()?;
        Ok((value, true))
    }
    /// Later captured human speech confirms or cancels exactly this proposal once.
    pub fn goal_control_decide(
        &self,
        actor: &LiveTaskActor<'_>,
        id: &str,
        reference: &InputReference,
        execute: bool,
        closed: &CancellationToken,
    ) -> Result<(Value, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        super::live_tasks::actor_on(&tx, actor, closed)?;
        let value = read_on(&tx, actor.human, actor.key, id)?;
        let mut d = value["intent"].clone();
        if d["confirmation"]["input_ref"] == serde_json::to_value(reference)?
            && d["confirmation"]["execute"] == execute
        {
            return Ok((value, false));
        }
        if value["phase"] != "awaiting_confirmation" || d["proposal"] != true {
            bail!("Proposal is no longer awaiting a decision");
        }
        eligible_on(&tx, actor.human, actor.key, &value)?;
        let source = source_on(&tx, actor, reference, None)?;
        if source["capture_order"].as_i64() <= d["proposal_capture_barrier"].as_i64() {
            bail!("Confirmation was captured before this proposal existed");
        }
        if execute
            && let Some(followup) = d["plan"]["followup"].as_str()
            && !source["source"]["text"]
                .as_str()
                .is_some_and(|s| s.contains(followup))
        {
            bail!("Proposed follow-up must be expressly present in the confirming human input");
        }
        if execute {
            d["authorization_order"] = source["capture_order"].clone();
        }
        d["confirmation"] =
            json!({"input_ref":reference,"execute":execute,"original":source,"at":now_string()});
        claim_source_on(&tx, actor.human, &source, id)?;
        tx.execute(
            "UPDATE interaction_goal_controls SET phase=?2,doc=?3,instance_id=?4 WHERE id=?1",
            params![
                id,
                if execute { "prepared" } else { "cancelled" },
                d.to_string(),
                self.instance_id
            ],
        )?;
        if closed.is_cancelled() {
            bail!("Confirmation controller expired before retention");
        }
        let value = read_on(&tx, actor.human, actor.key, id)?;
        tx.commit()?;
        Ok((value, true))
    }
    /// One active attempt. A proven unsent outcome can retry the same frozen intent;
    /// crash/lost acknowledgment remains uncertain and is never replayable.
    pub fn goal_control_claim(
        &self,
        actor: &LiveTaskActor<'_>,
        id: &str,
        closed: &CancellationToken,
    ) -> Result<(Value, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        super::live_tasks::actor_on(&tx, actor, closed)?;
        if read_on(&tx, actor.human, actor.key, id)?["intent"]["recovery"].is_object() {
            bail!(
                "Recovery attempts belong to the backend scheduler; prepare a separately attributed delegated action instead"
            );
        }
        let result = claim_on(
            &tx,
            &self.instance_id,
            actor.human,
            actor.key,
            id,
            json!({"native":actor.native,"physical":actor.physical,"local":actor.local}),
        )?;
        if closed.is_cancelled() {
            bail!("Goal controller expired before submission claim");
        }
        tx.commit()?;
        Ok(result)
    }
    /// Revalidate the already claimed attempt immediately before the native write.
    pub fn goal_control_validate_submission(
        &self,
        actor: &LiveTaskActor<'_>,
        id: &str,
        attempt: &str,
        closed: &CancellationToken,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        super::live_tasks::actor_on(&conn, actor, closed)?;
        drop(conn);
        self.goal_control_begin_native_submission(actor.human, actor.key, id, attempt)
    }
    /// A claimed human command survives its interpreting model turn. Ownership,
    /// generation, holds and newer human direction still constrain the one attempt.
    pub(crate) fn goal_control_validate_retained_submission(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        attempt: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        validate_claimed_on(&conn, &self.instance_id, human, entry, id, attempt)
    }
    /// Mark the write boundary atomically, separately from a queued/claimed job.
    pub(crate) fn goal_control_begin_native_submission(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        attempt: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        validate_claimed_on(&tx, &self.instance_id, human, entry, id, attempt)?;
        let value = read_on(&tx, human, entry, id)?;
        let doc = &value["intent"];
        if doc["recovery"].is_object() {
            let target: SessionKey = serde_json::from_value(doc["target"].clone())?;
            super::goal_retries::pending_on(
                &tx,
                target,
                doc["target_binding"][1]
                    .as_i64()
                    .context("Recovery target missing")?,
                doc["worker_execution"]["local"].as_i64(),
            )?;
        }
        tx.execute("UPDATE interaction_goal_controls SET phase='submitted' WHERE id=?1 AND phase='claimed' AND instance_id=?2",params![id,self.instance_id])?;
        if doc["recovery"].is_object() {
            tx.execute(
                "UPDATE goal_retries SET phase='submitted' WHERE control_id=?1 AND phase='claimed'",
                [id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Link the actual selected collector, without making another human ingress.
    pub(crate) fn goal_control_link_execution(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        attempt: &str,
        local: i64,
        native: &str,
    ) -> Result<()> {
        self.goal_control_validate_retained_submission(human, entry, id, attempt)?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let value = read_on(&tx, human, entry, id)?;
        eligible_on(&tx, human, entry, &value)?;
        let mut doc = value["intent"].clone();
        let matched: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3)",
            params![local, doc["target_binding"][1].as_i64(), human],
            |r| r.get(0),
        )?;
        if !matched || doc["target_binding"][2] != native {
            bail!("Goal collector does not match the retained target");
        }
        let execution = json!({"local":local,"native":native});
        if !doc["worker_execution"].is_null() && doc["worker_execution"] != execution {
            bail!("Goal control already belongs to another collector");
        }
        doc["worker_execution"] = execution;
        let selected = if doc["confirmation"].is_null() {
            &doc["original"]
        } else {
            &doc["confirmation"]["original"]
        };
        if doc["delegation"].is_null() {
            let reference: InputReference = serde_json::from_value(selected["input_ref"].clone())?;
            let source = match reference {
                InputReference::Conversation(id) => id,
                InputReference::Telegram(update) => format!("telegram:{update}"),
            };
            super::conversation_inputs::select_return_on(&tx, human, native, &source)?;
        }
        // Delegated control is an application action. It preserves the latest
        // actual human-selected return, without inventing another ingress.
        let changed=tx.execute("UPDATE interaction_goal_controls SET doc=?2 WHERE id=?1 AND phase IN ('claimed','submitted') AND instance_id=?3",params![id,doc.to_string(),self.instance_id])?;
        if changed != 1 {
            bail!("Goal submission no longer owned");
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn goal_control_retire_execution(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        attempt: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed = tx.execute("UPDATE interaction_goal_controls SET phase=CASE WHEN phase='claimed' THEN 'known_unsent' ELSE 'uncertain' END,result=json_patch(COALESCE(result,'{}'),?5) WHERE id=?1 AND human_id=?2 AND entry_chat=?3 AND entry_topic=?4 AND phase IN ('claimed','submitted') AND instance_id=?6 AND json_extract(doc,'$.attempt')=?7",params![id,human,entry.chat_id,entry.thread_id,json!({"error":"Selected collector ended before retaining a goal-control receipt","automatic_retry":false}).to_string(),self.instance_id,attempt])?;
        if changed == 1 {
            let phase: String = tx.query_row(
                "SELECT phase FROM interaction_goal_controls WHERE id=?",
                [id],
                |r| r.get(0),
            )?;
            super::topic_publications::goal_control_on(&tx, id, &phase)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn goal_control_finish(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        attempt: &str,
        phase: &str,
        result: &Value,
    ) -> Result<bool> {
        if !matches!(
            phase,
            "submitted" | "acknowledged" | "rejected" | "uncertain" | "known_unsent" | "partial"
        ) || result.to_string().len() > 32000
        {
            bail!("Invalid goal-control receipt");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let current_attempt:Option<String>=tx.query_row("SELECT json_extract(doc,'$.attempt') FROM interaction_goal_controls WHERE id=?1 AND human_id=?2 AND entry_chat=?3 AND entry_topic=?4",params![id,human,entry.chat_id,entry.thread_id],|r|r.get(0))?;
        if current_attempt.as_deref() != Some(attempt) {
            return Ok(false);
        }
        // Preserve receipts after a binding/grant changes in flight; do not restore permission or resubmit.
        let changed=tx.execute("UPDATE interaction_goal_controls SET phase=?5,result=?6 WHERE id=?1 AND human_id=?2 AND entry_chat=?3 AND entry_topic=?4 AND phase IN ('claimed','submitted') AND instance_id=?7",params![id,human,entry.chat_id,entry.thread_id,phase,result.to_string(),self.instance_id])?;
        if changed == 0 {
            let retained:(String,Option<String>)=tx.query_row("SELECT phase,result FROM interaction_goal_controls WHERE id=?1 AND human_id=?2 AND entry_chat=?3 AND entry_topic=?4",params![id,human,entry.chat_id,entry.thread_id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            if retained != (phase.to_owned(), Some(result.to_string())) {
                bail!("Goal receipt is immutable or belongs to another instance");
            }
        }
        if changed == 1 && phase == "acknowledged" {
            tx.execute(
                "UPDATE interaction_goal_controls
                 SET doc=json_set(doc,'$.reconciled_by',?1)
                 WHERE phase='partial' AND id IN (
                     SELECT value FROM interaction_goal_controls newer
                     JOIN json_each(newer.doc,'$.reconciles_partial_controls')
                     WHERE newer.id=?1)",
                [id],
            )?;
        }
        super::topic_publications::goal_control_on(&tx, id, phase)?;
        tx.commit()?;
        Ok(changed == 1)
    }
}

#[cfg(test)]
mod objective_repair_tests {
    use super::*;

    #[test]
    fn only_confirmed_unstarted_edit_allows_explicit_clear_or_replace() {
        let goal = json!({"threadId":"native-thread","objective":"Existing goal","status":"active",
            "tokenBudget":100,"tokensUsed":0,"timeUsedSeconds":0,"createdAt":1,"updatedAt":1});
        let binding = json!(["entry", 28, "native-thread", "epoch"]);
        let edit = json!({"authorization_order":1,"target_binding":binding,"plan":{"action":"edit","followup":null,
            "expected":{"goal":goal,"revision":"before"}}});
        let clear = json!({"authorization_order":2,"original":{"input_ref":123},"target_binding":binding,"proposal":false,"delegation":null,
            "plan":{"action":"clear","expected":{"goal":goal,"revision":"current"}}});
        let result = json!({"automatic_retry":false,"replacement_clear":null,"native_receipt":{
            "goal":goal,"revision":"committed","activation":{"kind":"notStarted",
                "reason":"Native activation not submitted: NotIdle"}}});
        assert!(partial_edit_allows_fresh_human_control(
            &clear, &edit, &result, &result
        ));
        let mut replacement = clear.clone();
        replacement["plan"]["action"] = json!("replace");
        assert!(partial_edit_allows_fresh_human_control(
            &replacement,
            &edit,
            &result,
            &result
        ));
        replacement["plan"]["expected"]["goal"]["createdAt"] = json!(2);
        assert!(!partial_edit_allows_fresh_human_control(
            &replacement,
            &edit,
            &result,
            &result
        ));
        let mut other = clear.clone();
        other["plan"]["action"] = json!("edit");
        assert!(!partial_edit_allows_fresh_human_control(
            &other, &edit, &result, &result
        ));
        other = clear.clone();
        other["target_binding"][3] = json!("wrong epoch");
        assert!(!partial_edit_allows_fresh_human_control(
            &other, &edit, &result, &result
        ));
        let mut unknown = result.clone();
        unknown["native_receipt"]["activation"]["kind"] = json!("unknown");
        assert!(!partial_edit_allows_fresh_human_control(
            &clear, &edit, &unknown, &unknown
        ));
        assert!(!partial_edit_allows_fresh_human_control(
            &clear, &edit, &result, &unknown
        ));
        unknown = result.clone();
        unknown["native_receipt"]["revision"] = json!("before");
        assert!(!partial_edit_allows_fresh_human_control(
            &clear, &edit, &unknown, &unknown
        ));
        assert!(!partial_edit_allows_fresh_human_control(
            &clear,
            &edit,
            &result,
            &Value::Null
        ));
    }

    #[test]
    fn unicode_limit_and_exact_effect_free_legacy_rejection() {
        let mut plan = GoalPlan {
            action: GoalAction::Start,
            expected: NativeGoalSnapshot {
                goal: None,
                revision: "original:0".into(),
            },
            objective: Some("😀".repeat(4000)),
            token_budget: None,
            followup: None,
        };
        assert!(plan.validate().is_ok());
        plan.objective = Some("x".repeat(4001));
        assert!(plan.validate().is_err());
        let old = serde_json::to_value(&plan).unwrap();
        plan.objective = Some("Compact complete task; preserve its retained context".into());
        let next = serde_json::to_value(&plan).unwrap();
        let v = json!({"phase":"rejected","intent":{"proposal":false,"plan":old},
            "result":{"native_error_code":-32600,"error":"goal objective must be at most 4000 characters | code -32600","native_receipt":null,"replacement_clear":null}});
        assert!(repairable_objective_rejection(&v, &next));
        for phase in [
            "submitted",
            "uncertain",
            "partial",
            "acknowledged",
            "known_unsent",
        ] {
            let mut changed = v.clone();
            changed["phase"] = json!(phase);
            assert!(!repairable_objective_rejection(&changed, &next));
        }
        for field in ["native_receipt", "replacement_clear"] {
            let mut changed = v.clone();
            changed["result"][field] = json!({"effect":true});
            assert!(!repairable_objective_rejection(&changed, &next));
        }
        for field in ["expected", "token_budget", "followup", "action"] {
            let mut changed = next.clone();
            changed[field] = json!("changed");
            assert!(!repairable_objective_rejection(&v, &changed));
        }
        let mut changed = v.clone();
        changed["intent"]["objective_validation_repair"] = json!({});
        assert!(!repairable_objective_rejection(&changed, &next));
        let mut changed = v.clone();
        changed["result"]["error"] = json!("another validation failure");
        assert!(!repairable_objective_rejection(&changed, &next));
    }
}
