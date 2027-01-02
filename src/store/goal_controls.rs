//! Attributed goal-control intents. Retention is not native execution or approval.
use super::*;
use crate::interaction::InputReference;
use anyhow::bail;
use serde_json::{Value, json};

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
}
