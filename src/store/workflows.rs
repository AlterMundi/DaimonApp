//! Bounded human-selected workflows extend the existing instruction/result journal.
//! This module never runs a scheduler, publishes an answer or creates human speech.
use super::*;
use crate::interaction::{Delivery, InputReference, Instruction, RequestRelation, SourceInput};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod native_returns;
pub(crate) use native_returns::{ReturnDispatch, WorkflowReturn};
pub(super) use native_returns::{
    only_on as native_only_on, publication_on as native_publication_on,
    return_sources_on as native_return_sources_on, source_current_on as native_source_current_on,
    visible_on as native_visible_on,
};

#[cfg(test)]
const MAX_RETAINED_WORKFLOWS: i64 = 256;
const MAX_WORKFLOW_DOCUMENT_BYTES: usize = 256 * 1024;

/// Only bounded, non-sensitive admission diagnostics cross the tool boundary.
#[derive(Debug)]
struct WorkflowRejection {
    code: &'static str,
}
impl std::fmt::Display for WorkflowRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.code)
    }
}
impl std::error::Error for WorkflowRejection {}
fn refusal(code: &'static str) -> anyhow::Error {
    WorkflowRejection { code }.into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowStep {
    pub id: String,
    pub owner: SessionKey,
    pub after: Option<String>,
    pub scope: String,
    pub checkpoint: String,
    pub milestone: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowPlan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_instruction: Option<String>,
    pub request_id: String,
    pub input_ref: InputReference,
    pub expires_at: String,
    pub steps: Vec<WorkflowStep>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PrimaryRouting {
    instruction: String,
    input_id: String,
    target_session: i64,
    target: SessionKey,
    native: String,
    binding: String,
    requests: Vec<String>,
    source_hash: String,
    epoch: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Admission {
    instruction: String,
    predecessor: Option<Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Workflow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    primary: Option<PrimaryRouting>,
    id: String,
    human: i64,
    entry: SessionKey,
    native: String,
    binding: String,
    epoch: String,
    source: SourceInput,
    plan: WorkflowPlan,
    phase: String,
    admissions: Vec<Option<Admission>>,
    // One current acknowledgment per step/source kind, never an event history.
    reported: Vec<Option<String>>,
    final_checkpoint: Option<String>,
    supersession: Option<Value>,
    #[serde(default)]
    native_returns: Vec<WorkflowReturn>,
    #[serde(default)]
    attention: Option<super::heartbeat::AttentionOwner>,
}
fn digest(v: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(v)?)))
}
#[cfg(test)]
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn load_on(conn: &Connection, human: i64, entry: SessionKey, id: &str) -> Result<Workflow> {
    let raw:String=conn.query_row("SELECT doc FROM interaction_workflows WHERE id=?1 AND human_id=?2 AND entry_chat=?3 AND entry_topic=?4",params![id,human,entry.chat_id,entry.thread_id],|r|r.get(0))?;
    Ok(serde_json::from_str(&raw)?)
}
fn document(w: &Workflow) -> Result<String> {
    let raw = serde_json::to_string(w)?;
    if raw.len() > MAX_WORKFLOW_DOCUMENT_BYTES {
        bail!("Workflow document bound exceeded; no state was changed");
    }
    Ok(raw)
}
fn save_on(conn: &Connection, w: &Workflow) -> Result<()> {
    let raw = document(w)?;
    conn.execute(
        "UPDATE interaction_workflows SET phase=?2,doc=?3 WHERE id=?1",
        params![w.id, w.phase, raw],
    )?;
    Ok(())
}
fn live_on(conn: &Connection, w: &Workflow) -> Result<bool> {
    let (session, native) = super::presentation::entry_on(conn, w.human, w.entry)?;
    if w.phase != "active"
        || native != w.native
        || super::presentation::entry_binding(conn, w.human, w.entry, session)? != w.binding
        || super::stopping::admission_epoch_on(conn, w.entry)? != w.epoch
        || super::stopping::fenced_on(conn, w.entry)?
        || super::maintenance_writer_held_on(conn, w.entry)?
        || chrono::DateTime::parse_from_rfc3339(&w.plan.expires_at)? <= Utc::now()
    {
        return Ok(false);
    }
    // Re-read the retained original instead of promoting a callback to authority.
    let (original, _) = super::dialogue::original_owned_on(
        conn,
        w.entry,
        w.human,
        &w.native,
        &w.plan.input_ref,
        &w.source.channel,
        false,
    )?;
    if original != w.source {
        return Ok(false);
    }
    if let Some(primary) = &w.primary {
        if primary_on(conn, w.human, &w.source, &primary.instruction)
            .ok()
            .as_ref()
            != Some(primary)
        {
            return Ok(false);
        }
        for step in &w.plan.steps {
            if !primary_target_allowed(conn, w.human, primary, step.owner)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
fn owner_on(conn: &Connection, human: i64, key: SessionKey) -> Result<(i64, String)> {
    Ok(conn.query_row("SELECT s.id,s.codex_thread_id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1 AND s.force_fresh_thread=0 AND s.codex_thread_id IS NOT NULL",params![key.chat_id,key.thread_id,human],|r|Ok((r.get(0)?,r.get(1)?)))?)
}
fn instruction_on(conn: &Connection, human: i64, id: &str) -> Result<Instruction> {
    let (raw,phase):(String,String)=conn.query_row("SELECT i.doc,i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=?1 AND s.human_id=?2",params![id,human],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let mut i: Instruction = serde_json::from_str(&raw)?;
    i.phase = phase.as_str().try_into()?;
    Ok(i)
}
fn primary_on(
    conn: &Connection,
    human: i64,
    source: &SourceInput,
    id: &str,
) -> Result<PrimaryRouting> {
    anyhow::ensure!(
        Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id),
        "Exact primary instruction UUID required"
    );
    let i = instruction_on(conn, human, id)?;
    let (session, native) = owner_on(conn, human, i.target)?;
    let epoch = super::stopping::admission_epoch_on(conn, i.target)?;
    let withdrawn:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_session_withdrawals WHERE parent_instruction=?1) OR EXISTS(SELECT 1 FROM interaction_session_authors WHERE input_id=?2)",params![id,i.input_id],|r|r.get(0))?;
    anyhow::ensure!(
        !withdrawn
            && i.human_id == human
            && i.target_session == session
            && i.phase == crate::interaction::TransportPhase::Accepted
            && i.native_thread.as_deref() == Some(native.as_str())
            && i.admission_epoch.as_deref() == Some(epoch.as_str())
            && !super::stopping::fenced_on(conn, i.target)?
            && !super::maintenance_writer_held_on(conn, i.target)?,
        "Primary routing is not a current accepted human instruction"
    );
    let raw: String = conn.query_row(
        "SELECT doc FROM interaction_sources WHERE id=?1 AND human_id=?2",
        params![i.input_id, human],
        |r| r.get(0),
    )?;
    let original: SourceInput = serde_json::from_str(&raw)?;
    let mut normalized = original.clone();
    normalized.target_sessions.clear();
    let mut expected = source.clone();
    expected.target_sessions.clear();
    anyhow::ensure!(
        normalized == expected,
        "Primary belongs to another human original"
    );
    Ok(PrimaryRouting {
        instruction: id.into(),
        input_id: i.input_id,
        target_session: session,
        target: i.target,
        native,
        binding: super::presentation::entry_binding(conn, human, i.target, session)?,
        requests: i.requests,
        source_hash: digest(&original)?,
        epoch,
    })
}
fn primary_target_allowed(
    conn: &Connection,
    human: i64,
    primary: &PrimaryRouting,
    target: SessionKey,
) -> Result<bool> {
    super::session_requests::interview_target_allowed_on(
        conn,
        human,
        primary.target_session,
        target,
    )
}
fn primary_view(primary: &PrimaryRouting) -> Value {
    json!({"instruction":primary.instruction,"target":primary.target,"requests":primary.requests,"meaning":"Existing primary owner and original request coverage are retained. This workflow is an additional scoped subtask, not a replay, replacement or completion of that original."})
}
pub(in crate::store) fn purpose_parents_on(
    conn: &Connection,
    human: i64,
    source: &SourceInput,
) -> Result<Value> {
    let mut q=conn.prepare("SELECT i.id FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id WHERE x.human_id=?1 AND x.channel=?2 AND x.event_id=?3 ORDER BY i.sequence LIMIT 6")?;
    let ids = q
        .query_map(params![human, source.channel, source.event_id], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    anyhow::ensure!(
        ids.len() <= 5,
        "Original primary routing exceeds bounded selection"
    );
    Ok(json!(ids.iter().map(|id|match primary_on(conn,human,source,id){Ok(p)=>primary_view(&p),Err(_)=>json!({"instruction":id,"state":"unavailable","meaning":"Not a current accepted human primary; do not replay it"})}).collect::<Vec<_>>()))
}
fn result_on(conn: &Connection, w: &Workflow, index: usize) -> Result<Option<(Value, Delivery)>> {
    let Some(a) = &w.admissions[index] else {
        return Ok(None);
    };
    let i = instruction_on(conn, w.human, &a.instruction)?;
    // Join every covered request, not only the representative delivery request.
    // Delivery membership determines return transport, not cumulative evidence.
    // A later same-owner result can explicitly cover this accepted instruction
    // without republishing its old request. Keep that distinction read-only.
    let found: Option<(String, String, String, String, String, String, bool)> = conn.query_row(
        "SELECT d.doc,d.result_id,z.native_thread,z.native_turn,z.item_id,COALESCE(z.claim,'null'),
         EXISTS(SELECT 1 FROM interaction_delivery_requests m JOIN interaction_request_links l ON l.request_id=m.request_id WHERE m.delivery_id=d.id AND l.instruction_id=?1)
         FROM interaction_deliveries d JOIN interaction_results z ON z.id=d.result_id
         WHERE d.human_id=?2 AND (
           EXISTS(SELECT 1 FROM interaction_delivery_requests m JOIN interaction_request_links l ON l.request_id=m.request_id WHERE m.delivery_id=d.id AND l.instruction_id=?1)
           OR (z.native_thread=?3 AND json_extract(d.doc,'$.target.chat_id')=?4
             AND json_extract(d.doc,'$.target.thread_id') IS ?5
             AND EXISTS(SELECT 1 FROM json_each(z.claim,'$.covered') c WHERE c.value=?1)))
         ORDER BY d.rowid DESC LIMIT 1",
        params![i.id,w.human,i.native_thread,i.target.chat_id,i.target.thread_id],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?;
    let Some((raw, result, native, turn, item, claim, linked)) = found else {
        return Ok(None);
    };
    let d: Delivery = serde_json::from_str(&raw)?;
    let (current, correction, done) = if linked {
        let (current, correction) = super::routing::delivery_freshness(conn, &d)?;
        (current, correction, d.completed)
    } else {
        let claim: Value = serde_json::from_str(&claim)?;
        let mut current = i.phase == crate::interaction::TransportPhase::Accepted;
        let mut correction = false;
        for request in &i.requests {
            let (fresh, pending) =
                super::routing::freshness(conn, request, &d.covered, d.declared)?;
            current &= fresh;
            correction |= pending;
        }
        let done = !i.requests.is_empty()
            && i.requests.iter().all(|request| {
                claim["completed"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(request)))
            });
        (current, correction, done)
    };
    let owner_current =
        owner_on(conn, w.human, w.plan.steps[index].owner).is_ok_and(|(_, n)| n == native);
    let mut source = json!({"id":result,"delivery":d.id,"native_thread":native,"native_turn":turn,"item":item,"source_session":i.target_session,"instruction":i.id,"completed":done,"current":current && owner_current,"correction_pending":correction});
    // The revision fences the immutable canonical body and current source/coverage.
    source["revision"] = json!(digest(&json!([source, d.covered, d.body]))?);
    Ok(Some((source, d)))
}
fn completed(source: &Value) -> bool {
    source["completed"] == true
        && source["current"] == true
        && source["correction_pending"] == false
}
fn view_on(conn: &Connection, w: &Workflow) -> Result<Value> {
    let live = live_on(conn, w).unwrap_or(false);
    let mut steps = vec![];
    let mut previous: Option<Value> = None;
    let mut all_completed = true;
    for (index, step) in w.plan.steps.iter().enumerate() {
        let result = result_on(conn, w, index)?.map(|(source, _)| source);
        let predecessor_current = index == 0 || previous.as_ref().is_some_and(completed);
        let mut phase = if predecessor_current {
            "ready"
        } else {
            "waiting"
        }
        .to_owned();
        let mut instruction = None;
        if let Some(a) = &w.admissions[index] {
            let i = instruction_on(conn, w.human, &a.instruction)?;
            phase = i.phase.as_str().to_owned();
            // An already started successor cannot be replayed after a correction.
            // Retain it and expose the mismatch for integrator reconciliation.
            if a.predecessor != previous {
                phase = "predecessor_changed".into();
            } else if result.as_ref().is_some_and(completed) {
                phase = "completed".into();
            } else if result
                .as_ref()
                .is_some_and(|r| r["correction_pending"] == true || r["current"] == false)
            {
                phase = "correction_pending".into();
            }
            instruction = Some(i.id);
        } else if !live {
            phase = "withdrawn".into();
        }
        all_completed &= phase == "completed";
        steps.push(json!({"id":step.id,"owner":step.owner,"after":step.after,"checkpoint":step.checkpoint,"milestone":step.milestone,"phase":phase,"instruction":instruction,"result":result}));
        // Successor readiness requires the whole prefix, including the source
        // revision actually consumed by every earlier step.
        previous = if phase == "completed" { result } else { None };
    }
    let phase = if w.phase != "active" {
        w.phase.as_str()
    } else if !live {
        "retired"
    } else if all_completed {
        "awaiting_integration"
    } else {
        "active"
    };
    let mut view = json!({"schema":"telecodex.workflow/v1","id":w.id,"input_ref":w.plan.input_ref,"request_id":w.plan.request_id,"entry":w.entry,"expires_at":w.plan.expires_at,"phase":phase,"steps":steps,"final_checkpoint":w.final_checkpoint,"supersession":w.supersession,"authority":"retained original human input; worker results are internal evidence","publication_grant":false});
    if let Some(primary) = &w.primary {
        view["primary_routing"] = primary_view(primary);
    }
    view["revision"] = json!(digest(&view)?);
    let mut returns = Vec::new();
    for r in &w.native_returns {
        let observation = if let Some(local) = r.collection_local {
            conn.query_row(
                "SELECT phase,detail FROM native_collections WHERE local_turn=?1",
                [local],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .map(|(phase, detail)| json!({"phase":phase,"detail":detail}))
        } else {
            None
        };
        returns.push(json!({"id":r.id,"source_revision":r.envelope["revision"],"phase":r.phase,"local_turn":r.local,"collection_local_turn":r.collection_local,"native_turn":r.native_turn,"attempts":r.attempts,"max_attempts":3,"retry_after":r.retry_after,"observation":observation}));
    }
    view["native_returns"] = json!({"limit":16,"retained":returns});
    Ok(view)
}
fn attention_on(conn: &Connection, w: &Workflow) -> Result<Vec<Value>> {
    let view = view_on(conn, w)?;
    if !matches!(
        view["phase"].as_str(),
        Some("active" | "awaiting_integration")
    ) {
        return Ok(vec![]);
    }
    let mut envelopes = vec![];
    for (index, step) in w.plan.steps.iter().enumerate() {
        let source = &view["steps"][index]["result"];
        let bounded_source = if source.is_object() {
            json!({"kind":"canonical_result","id":source["id"],"delivery":source["delivery"],"revision":source["revision"],"source_session":source["source_session"],"instruction":source["instruction"],"completed":source["completed"],"current":source["current"],"correction_pending":source["correction_pending"]})
        } else {
            Value::Null
        };
        let phase = view["steps"][index]["phase"].as_str().unwrap_or("");
        let reason = if matches!(phase, "correction_pending" | "predecessor_changed") {
            Some("reconciliation_required")
        } else if phase == "completed" && index + 1 == w.plan.steps.len() {
            Some("integration_required")
        } else if phase == "completed"
            && (step.milestone.is_some()
                || w.admissions.get(index + 1).is_some_and(Option::is_none))
        {
            Some(if step.milestone.is_some() {
                "reporting_milestone"
            } else {
                "successor_ready"
            })
        } else if matches!(phase, "retained_unsent" | "uncertain" | "rejected") {
            Some("admission_attention_required")
        } else {
            None
        };
        if let Some(reason) = reason {
            let mut envelope = json!({"workflow":w.id,"step":step.id,"source":bounded_source,"reason":reason,"milestone":step.milestone,"workflow_revision":view["revision"],"expires_at":w.plan.expires_at,"internal_evidence":true,"publication_grant":false});
            envelope
                .as_object_mut()
                .unwrap()
                .remove("workflow_revision");
            envelope["slot"] = json!(index * 3);
            let revision = digest(&envelope)?;
            envelope["revision"] = json!(revision);
            envelope["workflow_revision"] = view["revision"].clone();
            if w.reported[index * 3].as_deref() != Some(&revision) {
                envelopes.push(envelope);
            }
        }
        // Only pending native questions from this exact admitted step execution.
        // These source versions are not approval/answer revisions or responders.
        if let Some(admission) = &w.admissions[index] {
            let instruction = instruction_on(conn, w.human, &admission.instruction)?;
            let mut q=conn.prepare("SELECT h.id FROM human_interactions h JOIN turns t ON t.id=h.local_turn WHERE h.requester=?1 AND h.kind='native' AND h.state='pending' AND h.local_turn=?2 AND t.status='running' AND h.native_thread=?3 AND json_extract(h.payload_json,'$.source.kind')='question' ORDER BY h.rowid LIMIT 2")?;
            let ids = q
                .query_map(
                    params![w.human, instruction.local_turn, instruction.native_thread],
                    |r| r.get::<_, String>(0),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (position, id) in ids.into_iter().enumerate() {
                let question = super::conversation_requests::read_scoped_on(
                    conn, w.human, w.entry, &id, true,
                )?;
                let source = json!({"kind":"native_question","id":id,"revision":question.capture_version,"revision_kind":"capture_version","source_session":instruction.target_session,"native_thread":question.item.native_thread,"local_turn":question.item.local_turn,"current":true});
                let slot = index * 3 + position + 1;
                let mut envelope = json!({"workflow":w.id,"step":step.id,"source":source,"reason":"human_decision_required","slot":slot,"expires_at":w.plan.expires_at,"internal_evidence":true,"publication_grant":false});
                let revision = digest(&envelope)?;
                envelope["revision"] = json!(revision);
                envelope["workflow_revision"] = view["revision"].clone();
                if w.reported[slot].as_deref() != Some(&revision) {
                    envelopes.push(envelope);
                }
            }
        }
    }
    Ok(envelopes)
}

pub(in crate::store) fn heartbeat_offers_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    after: i64,
) -> Result<(i64, Vec<super::heartbeat::producer::Offer>)> {
    let rows = |after| -> Result<Vec<(i64, String)>> {
        let mut q=conn.prepare("SELECT rowid,doc FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND rowid>?4 AND phase='active' AND julianday(json_extract(doc,'$.plan.expires_at'))>julianday('now') ORDER BY rowid LIMIT 4")?;
        Ok(
            q.query_map(params![human, entry.chat_id, entry.thread_id, after], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?,
        )
    };
    let mut selected = rows(after)?;
    if selected.is_empty() && after > 0 {
        selected = rows(0)?;
    }
    let next = selected.last().map_or(0, |r| r.0);
    let mut offers = vec![];
    for (_, raw) in selected {
        let w: Workflow = serde_json::from_str(&raw)?;
        for mut evidence in attention_on(conn, &w)? {
            let revision = evidence["revision"]
                .as_str()
                .context("Workflow offer revision missing")?
                .to_owned();
            let slot = evidence["slot"]
                .as_u64()
                .context("Workflow offer slot missing")?;
            evidence["original_input_ref"] = json!(w.plan.input_ref);
            evidence["reader"] = if evidence["source"]["kind"] == "native_question" {
                json!({"operation":"workflow_question","arguments":{"question":evidence["source"]["id"],"revision":evidence["source"]["revision"],"offset":0}})
            } else if evidence["source"].is_object() {
                json!({"operation":"workflow_result","arguments":{"workflow":w.id,"step":evidence["step"],"revision":evidence["source"]["revision"],"offset":0}})
            } else {
                json!({"operation":"workflow_status","arguments":{"workflow":w.id}})
            };
            evidence["after_incorporation"] = json!({"operation":"workflow_reported","arguments":{"workflow":w.id,"revision":revision}});
            offers.push(super::heartbeat::producer::Offer {
                key: format!("workflow:{}:{slot}", w.id),
                revision,
                evidence,
            });
        }
    }
    Ok((next, offers))
}
pub(in crate::store) fn heartbeat_offer_current_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    key: &str,
    revision: &str,
    admission: bool,
) -> Result<bool> {
    let Some(id) = key
        .strip_prefix("workflow:")
        .and_then(|s| s.rsplit_once(':'))
        .map(|(id, _)| id)
    else {
        return Ok(false);
    };
    let mut w = load_on(conn, human, entry, id)?;
    if !admission {
        if !matches!(w.phase.as_str(), "active" | "completed") {
            return Ok(false);
        }
        w.phase = "active".into();
        w.reported.fill(None);
    }
    Ok(attention_on(conn, &w)?
        .iter()
        .any(|e| e["revision"] == revision))
}

/// Explicit owner Resume advances only retained workflow authority and returns
/// that have never crossed a native submission boundary. It creates no input,
/// allocation or retry, and preserves all accepted/uncertain execution evidence.
pub(in crate::store) fn resume_attention_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    native: &str,
    generation: u64,
) -> Result<()> {
    let mut q = conn.prepare("SELECT doc FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND phase='active' AND json_extract(doc,'$.attention') IS NOT NULL ORDER BY rowid LIMIT 257")?;
    let rows = q
        .query_map(params![human, entry.chat_id, entry.thread_id], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    anyhow::ensure!(
        rows.len() <= 256,
        "Retained attention workflow capacity exceeded"
    );
    for raw in rows {
        let mut w: Workflow = serde_json::from_str(&raw)?;
        let Some(owner) = w.attention.as_ref() else {
            continue;
        };
        if owner.entry != entry
            || owner.native != native
            || owner.generation > generation
            || !live_on(conn, &w)?
        {
            continue;
        }
        let Some(activation) = owner.activation.as_ref() else {
            continue;
        };
        let Some(activation) = super::heartbeat::lanes::refreshed(conn, human, entry, activation)?
        else {
            continue;
        };
        w.attention.as_mut().unwrap().generation = generation;
        w.attention.as_mut().unwrap().activation = Some(activation.clone());
        for r in &mut w.native_returns {
            if r.attention_generation.is_some()
                && matches!(r.phase.as_str(), "reserved" | "retained_unsent")
                && r.local.is_none()
                && r.native_turn.is_none()
                && r.collection_local.is_none()
            {
                r.attention_generation = Some(generation);
                r.attention_activation = Some(activation.clone());
            }
        }
        save_on(conn, &w)?;
    }
    Ok(())
}

impl Store {
    pub(super) fn init_workflows(&self) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute_batch(
            "CREATE TABLE IF NOT EXISTS interaction_workflows(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,entry_chat INTEGER NOT NULL,entry_topic INTEGER NOT NULL,source_key TEXT NOT NULL,phase TEXT NOT NULL,doc TEXT NOT NULL,UNIQUE(human_id,entry_chat,entry_topic,source_key));")?;
        Ok(())
    }
    /// A workflow as the turns of before declared them: the ones that are kept
    /// are read and ended until their table goes.
    #[cfg(test)]
    pub(crate) fn interaction_workflow_declare(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        channel: &str,
        plan: WorkflowPlan,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<Value> {
        if !token(&plan.request_id) || plan.steps.is_empty() || plan.steps.len() > 4 {
            bail!("A workflow requires one to four predeclared steps");
        }
        let mut ids = std::collections::HashSet::new();
        for (index, step) in plan.steps.iter().enumerate() {
            if !token(&step.id)
                || !ids.insert(&step.id)
                || step.owner == entry
                || step.scope.trim().is_empty()
                || step.scope.len() > 4000
                || step.checkpoint.trim().is_empty()
                || step.checkpoint.len() > 512
                || step
                    .milestone
                    .as_ref()
                    .is_some_and(|m| m.trim().is_empty() || m.len() > 80)
                || step.after.as_ref() != index.checked_sub(1).map(|i| &plan.steps[i].id)
            {
                bail!("Invalid ordered workflow step");
            }
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, current) = super::presentation::entry_on(&tx, human, entry)?;
        if current != native {
            bail!("Workflow entry binding changed");
        }
        let (source, _) = super::dialogue::original_owned_on(
            &tx,
            entry,
            human,
            native,
            &plan.input_ref,
            channel,
            false,
        )?;
        // Preserve old per-original workflow IDs. New plans use the actual
        // caller-selected subtask identity; changing an ID never retries work.
        let mut q = tx.prepare("SELECT doc FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND json_extract(doc,'$.source.channel')=?4 AND json_extract(doc,'$.source.event_id')=?5")?;
        let existing = q
            .query_map(
                params![
                    human,
                    entry.chat_id,
                    entry.thread_id,
                    source.channel,
                    source.event_id
                ],
                |r| r.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        let siblings = existing
            .iter()
            .map(|raw| serde_json::from_str::<Workflow>(raw))
            .collect::<serde_json::Result<Vec<_>>>()?;
        if let Some(w) = siblings
            .iter()
            .find(|w| w.plan.request_id == plan.request_id)
        {
            if w.plan != plan || w.source != source || w.native != native {
                return Err(refusal("workflow_plan_conflict"));
            }
            return view_on(&tx, w);
        }
        for w in &siblings {
            if matches!(w.phase.as_str(), "superseded" | "withdrawn") {
                return Err(refusal("workflow_original_retired"));
            }
            if w.plan.steps.iter().any(|old| {
                plan.steps
                    .iter()
                    .any(|new| old.owner == new.owner && old.scope.trim() == new.scope.trim())
            }) {
                return Err(refusal("workflow_scope_already_selected"));
            }
        }
        super::matrix::non_workflow_unclaimed_on(
            &tx,
            human,
            &source.channel,
            &source.event_id,
            source.update_id,
        )?;
        let source_key = digest(&json!([source.channel, source.event_id, plan.request_id]))?;
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("telecodex:workflow:{human}:{session}:{source_key}").as_bytes(),
        )
        .to_string();
        let selected = super::interaction::selected_local_dispatch_on(
            &tx,
            human,
            &source.channel,
            &source.event_id,
            source.update_id,
        )?;
        let creation: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_creations WHERE human_id=?1 AND input_update=?2)",
            params![human, plan.input_ref],
            |r| r.get(0),
        )?;
        if (creation || selected) && plan.parent_instruction.is_none() {
            bail!("Original already has a dispatch or creation plan");
        }
        let primary = plan
            .parent_instruction
            .as_deref()
            .map(|id| primary_on(&tx, human, &source, id))
            .transpose()?;
        if creation {
            super::creation::workflow_continuation_on(
                &tx,
                human,
                entry,
                native,
                &plan.input_ref,
                &primary
                    .as_ref()
                    .context("Creation requires its accepted primary")?
                    .instruction,
            )?;
        }
        for step in &plan.steps {
            if let Some(primary) = &primary {
                anyhow::ensure!(
                    primary_target_allowed(&tx, human, primary, step.owner)?,
                    "An interview cannot activate its pinned source work"
                );
            }
        }
        let retained: i64 =
            tx.query_row("SELECT count(*) FROM interaction_workflows", [], |r| {
                r.get(0)
            })?;
        if retained >= MAX_RETAINED_WORKFLOWS {
            bail!("Workflow journal capacity reached");
        }
        let expiry = chrono::DateTime::parse_from_rfc3339(&plan.expires_at)?;
        if expiry <= Utc::now() || expiry > Utc::now() + Duration::days(7) {
            bail!("Workflow lifetime must be finite and at most seven days");
        }
        let count:i64=tx.query_row("SELECT count(*) FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND phase='active' AND julianday(json_extract(doc,'$.plan.expires_at'))>julianday('now')",params![human,entry.chat_id,entry.thread_id],|r|r.get(0))?;
        if count >= 16 {
            bail!("Active workflow bound reached");
        }
        for step in &plan.steps {
            owner_on(&tx, human, step.owner)?;
        }
        let w = Workflow {
            primary,
            id: id.clone(),
            human,
            entry,
            native: native.into(),
            binding: super::presentation::entry_binding(&tx, human, entry, session)?,
            epoch: super::stopping::admission_epoch_on(&tx, entry)?,
            source,
            admissions: vec![None; plan.steps.len()],
            reported: vec![None; plan.steps.len() * 3],
            plan,
            phase: "active".into(),
            final_checkpoint: None,
            supersession: None,
            native_returns: vec![],
            attention: None,
        };
        if !live_on(&tx, &w)? || closed.is_cancelled() {
            bail!("Workflow authority is not current");
        }
        let raw = document(&w)?;
        // Reserve room for the four bounded admission references, offer slots,
        // later-original supersession reference and final integration checkpoint.
        if raw.len() > MAX_WORKFLOW_DOCUMENT_BYTES - 32 * 1024 {
            bail!("Workflow original exceeds the reserved journal document bound");
        }
        tx.execute(
            "INSERT INTO interaction_workflows VALUES(?1,?2,?3,?4,?5,'active',?6)",
            params![id, human, entry.chat_id, entry.thread_id, source_key, raw],
        )?;
        let view = view_on(&tx, &w)?;
        tx.commit()?;
        Ok(view)
    }
    pub fn interaction_workflow_status(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if super::presentation::entry_on(&conn, human, entry)?.1 != native {
            bail!("Entry binding changed");
        }
        view_on(&conn, &load_on(&conn, human, entry, id)?)
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interaction_workflow_advance_at_turn(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        physical: Option<&str>,
        id: &str,
        revision: &str,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<Option<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut w = load_on(&tx, human, entry, id)?;
        if native != w.native || !live_on(&tx, &w)? || closed.is_cancelled() {
            bail!("Workflow grant retired");
        }
        let view = view_on(&tx, &w)?;
        if view["revision"].as_str() != Some(revision) {
            bail!("Workflow revision changed; inspect without replay");
        }
        let Some(index) = view["steps"].as_array().unwrap().iter().position(|s| {
            s["phase"] == "ready" || (w.attention.is_some() && s["phase"] == "retained_unsent")
        }) else {
            return Ok(None);
        };
        if let Some(physical) = physical {
            if let Some(owner) =
                super::heartbeat::owner_for_turn_on(&tx, human, entry, native, physical)?
            {
                anyhow::ensure!(
                    w.attention.as_ref().is_none_or(|prior| prior == &owner),
                    "Workflow attention owner changed"
                );
                w.attention = Some(owner);
            }
        }
        if let Some(owner) = &w.attention {
            super::heartbeat::owner_current_on(&tx, human, owner)?;
        }
        let step = &w.plan.steps[index];
        let (session, _) = owner_on(&tx, human, step.owner)?;
        if super::stopping::fenced_on(&tx, step.owner)?
            || super::maintenance_writer_held_on(&tx, step.owner)?
        {
            bail!("Workflow owner admission held");
        }
        if view["steps"][index]["phase"] == "retained_unsent" {
            let admission = w.admissions[index]
                .as_ref()
                .context("Missing retained workflow instruction")?;
            // A retained label alone cannot prove the native never received it.
            // Keep source, actor and exact local execution tied to the original
            // terminal not_submitted observation; no UUID replacement or replay.
            let proven: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id JOIN bot_state b ON b.key='heartbeat_execution:'||json_extract(i.doc,'$.local_turn') WHERE i.id=?1 AND s.human_id=?2 AND i.phase='retained_unsent' AND json_extract(i.doc,'$.native_turn') IS NULL AND json_extract(b.value,'$.source')=i.id AND json_extract(b.value,'$.owner') IS NOT NULL AND json_extract(b.value,'$.physical') IS NULL AND json_extract(b.value,'$.phase')='terminal' AND json_extract(b.value,'$.terminal_status')='not_submitted')",
                params![admission.instruction, human], |row| row.get(0),
            )?;
            // Startup changes only the SQL phase of an old queued instruction.
            // Its immutable queued document and missing execution identities prove
            // it never crossed the native submission fence. Do not require a
            // heartbeat execution receipt for work that never obtained one.
            let restart_queued: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id JOIN sessions target ON target.id=i.session_id WHERE i.id=?1 AND s.human_id=?2 AND i.phase='retained_unsent' AND i.instance_id!=?3 AND json_extract(i.doc,'$.phase')='queued' AND json_extract(i.doc,'$.local_turn') IS NULL AND json_extract(i.doc,'$.native_turn') IS NULL AND json_extract(i.doc,'$.native_thread')=target.codex_thread_id AND target.creator_user_id=?2)",
                params![admission.instruction, human, self.instance_id], |row| row.get(0),
            )?;
            if !proven && !restart_queued {
                return Err(refusal("workflow_recovery_proof_missing"));
            }
            anyhow::ensure!(
                super::interaction::recover_on(
                    &tx,
                    &admission.instruction,
                    human,
                    &self.instance_id,
                    false,
                )?,
                "Retained workflow recovery changed"
            );
            let recovered = instruction_on(&tx, human, &admission.instruction)?;
            anyhow::ensure!(
                !closed.is_cancelled(),
                "Workflow recovery closed before commitment"
            );
            tx.commit()?;
            return Ok(Some(recovered));
        }
        let predecessor = index
            .checked_sub(1)
            .map(|i| view["steps"][i]["result"].clone());
        // Reader arguments are transport guidance, not part of the canonical
        // source descriptor/revision retained by existing admissions.
        let predecessor_reader = index.checked_sub(1).map(|i| {
            json!({"operation":"workflow_result","arguments":{
                "workflow":w.id,"step":w.plan.steps[i].id,
                "revision":view["steps"][i]["result"]["revision"],"offset":0}})
        });
        let mut text = format!(
            "Preauthorized workflow step, authored by the integrating session. This is internal session context under the retained human task, never a new human instruction or permission to transfer ownership/create helpers. Workflow: {}. Step: {}. Original input: {}. Required checkpoint: {}. Scope:\n{}\nPredecessor source (read its exact revision with workflow_result before relying on it): {}",
            w.id,
            step.id,
            w.plan.input_ref,
            step.checkpoint,
            step.scope,
            serde_json::to_string(&predecessor)?
        );
        if let Some(reader) = &predecessor_reader {
            text.push_str(&format!(
                "\nPredecessor reader (use these exact arguments): {}",
                serde_json::to_string(reader)?
            ));
        }
        if let Some(primary) = &w.primary {
            text.push_str(&format!("\nExisting primary routing, whose owner and original request coverage remain unchanged: {}",primary_view(primary)));
        }
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "local-session".into(),
            event_id: format!("workflow:{}:{}", w.id, step.id),
            update_id: None,
            human_id: human,
            target_sessions: vec![session],
            origin: w.source.origin.clone(),
            text,
        };
        let (mut i, fresh) = super::interaction::admit_on(
            &tx,
            &source,
            step.owner,
            RequestRelation::New,
            &self.instance_id,
        )?;
        if !fresh {
            bail!("Unattributed workflow instruction exists");
        }
        i.admission_epoch = Some(w.epoch.clone());
        tx.execute(
            "UPDATE interaction_instructions SET doc=?2 WHERE id=?1",
            params![i.id, serde_json::to_string(&i)?],
        )?;
        let mut author = json!({"kind":"workflow_step","session":entry,"native_thread":native,"workflow":w.id,"step":step.id,"input_ref":w.plan.input_ref,"authorized_human":human,"predecessor":predecessor});
        if let Some(reader) = predecessor_reader {
            author["predecessor_reader"] = reader;
        }
        if let Some(primary) = &w.primary {
            author["primary_routing"] = primary_view(primary);
        }
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![i.input_id, author.to_string()],
        )?;
        w.admissions[index] = Some(Admission {
            instruction: i.id.clone(),
            predecessor,
        });
        save_on(&tx, &w)?;
        if closed.is_cancelled() {
            bail!("Workflow advance closed before commitment");
        }
        tx.commit()?;
        Ok(Some(i))
    }

    pub fn interaction_workflow_attention(&self, human: i64, entry: SessionKey) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        super::presentation::entry_on(&conn, human, entry)?;
        let mut q=conn.prepare("SELECT doc FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND phase='active' AND julianday(json_extract(doc,'$.plan.expires_at'))>julianday('now') ORDER BY rowid LIMIT 16")?;
        let mut envelopes = vec![];
        for row in q.query_map(params![human, entry.chat_id, entry.thread_id], |r| {
            r.get::<_, String>(0)
        })? {
            let workflow: Workflow = serde_json::from_str(&row?)?;
            for mut envelope in attention_on(&conn, &workflow)? {
                // Delivery metadata never changes the source revision, reserves
                // another return, or converts an ACK into human incorporation.
                if let Some(receipt) = workflow
                    .native_returns
                    .iter()
                    .rev()
                    .find(|r| r.envelope["revision"] == envelope["revision"])
                {
                    envelope["native_return"] = json!({"id":receipt.id,"phase":receipt.phase,"native_turn":receipt.native_turn,"attempts":receipt.attempts,"max_attempts":3,"retry_after":receipt.retry_after});
                }
                envelopes.push(envelope);
            }
        }
        let matrix = super::matrix::attention_on(&conn, human, entry)?;
        Ok(
            json!({"schema":"telecodex.workflow-attention/v1","matrix":matrix,"envelopes":envelopes,"bounded":true,"max_workflows":16,"max_steps":4,"max_envelopes":192,"automatic_native_return":false,"publication_grant":false}),
        )
    }
    /// An exact offer acknowledgment is not a hearing or completion receipt.
    pub fn interaction_workflow_reported(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
        revision: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut w = load_on(&tx, human, entry, id)?;
        if native != w.native || !live_on(&tx, &w)? {
            bail!("Workflow grant retired");
        }
        if w.reported.iter().any(|r| r.as_deref() == Some(revision)) {
            return Ok(());
        }
        let envelope = attention_on(&tx, &w)?
            .into_iter()
            .find(|e| e["revision"].as_str() == Some(revision))
            .context("Attention source changed or expired")?;
        let slot = envelope["slot"].as_u64().context("Missing offer slot")? as usize;
        w.reported[slot] = Some(revision.into());
        save_on(&tx, &w)?;
        tx.commit()?;
        Ok(())
    }
    pub fn interaction_workflow_finish(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
        revision: &str,
        checkpoint: &str,
    ) -> Result<Value> {
        if checkpoint.trim().is_empty() || checkpoint.len() > 2000 {
            bail!("Integration checkpoint required");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut w = load_on(&tx, human, entry, id)?;
        if native != w.native || super::presentation::entry_on(&tx, human, entry)?.1 != native {
            bail!("Workflow entry binding changed");
        }
        if w.phase == "completed" {
            if w.final_checkpoint.as_deref() != Some(checkpoint) {
                bail!("Final integration checkpoint is immutable");
            }
            return view_on(&tx, &w);
        }
        if !live_on(&tx, &w)? {
            bail!("Workflow grant retired");
        }
        let view = view_on(&tx, &w)?;
        if view["revision"].as_str() != Some(revision) || view["phase"] != "awaiting_integration" {
            bail!("Required workflow steps remain unfinished or changed");
        }
        w.phase = "completed".into();
        w.final_checkpoint = Some(checkpoint.into());
        save_on(&tx, &w)?;
        let view = view_on(&tx, &w)?;
        tx.commit()?;
        Ok(view)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn interaction_workflow_supersede(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        channel: &str,
        id: &str,
        revision: &str,
        input_ref: InputReference,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut w = load_on(&tx, human, entry, id)?;
        if native != w.native || super::presentation::entry_on(&tx, human, entry)?.1 != native {
            bail!("Entry binding changed");
        }
        if w.phase == "superseded"
            && w.supersession
                .as_ref()
                .is_some_and(|s| s["input_ref"] == json!(input_ref))
        {
            return view_on(&tx, &w);
        }
        if w.phase != "active" || view_on(&tx, &w)?["revision"].as_str() != Some(revision) {
            bail!("Workflow changed before supersession");
        }
        if input_ref == w.plan.input_ref {
            bail!("Supersession requires a later human original");
        }
        let (source, _) =
            super::dialogue::original_on(&tx, entry, human, native, &input_ref, channel, false)?;
        let old_order = super::dialogue::original_order_on(&tx, &w.source)?;
        let new_order = super::dialogue::original_order_on(&tx, &source)?;
        if old_order.zip(new_order).is_none_or(|(a, b)| b <= a) {
            bail!("Supersession requires observed later human input");
        }
        w.phase = "superseded".into();
        w.supersession = Some(
            json!({"input_ref":input_ref,"source_revision":digest(&source)?,"source_channel":source.channel,"source_event":source.event_id}),
        );
        save_on(&tx, &w)?;
        // Only queued, definitely unsent inputs are held. Native accepted and
        // uncertain operations remain untouched and visible in the same journal.
        tx.execute("UPDATE interaction_instructions SET phase='retained_unsent' WHERE phase='queued' AND input_id IN (SELECT input_id FROM interaction_session_authors WHERE json_extract(doc,'$.workflow')=?1)",[id])?;
        let view = view_on(&tx, &w)?;
        tx.commit()?;
        Ok(view)
    }

    pub fn interaction_workflow_question(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
        revision: &str,
        offset: usize,
    ) -> Result<Value> {
        if offset > 1_000_000 {
            bail!("Question offset outside bound");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        if super::presentation::entry_on(&conn, human, entry)?.1 != native {
            bail!("Entry binding changed");
        }
        let mut q=conn.prepare("SELECT doc FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND phase='active' AND julianday(json_extract(doc,'$.plan.expires_at'))>julianday('now') ORDER BY rowid DESC LIMIT 16")?;
        let mut selected = None;
        for raw in q.query_map(params![human, entry.chat_id, entry.thread_id], |r| {
            r.get::<_, String>(0)
        })? {
            let mut w: Workflow = serde_json::from_str(&raw?)?;
            w.reported.fill(None);
            for envelope in attention_on(&conn, &w)? {
                if envelope["source"]["kind"] == "native_question"
                    && envelope["source"]["id"] == id
                    && envelope["source"]["revision"] == revision
                {
                    selected = Some(envelope["source"].clone());
                }
            }
        }
        let source =
            selected.context("Question version expired, reported or outside selected workflow")?;
        let question = super::conversation_requests::read_scoped_on(&conn, human, entry, id, true)?;
        if question.item.state != "pending" || question.capture_version != revision {
            bail!("Question version changed");
        }
        let index = question.item.source["conversationIndex"]
            .as_u64()
            .unwrap_or(0) as usize;
        let text = serde_json::to_string(&question.item.source["request"]["questions"][index])?;
        let length = text.chars().count();
        if offset > length {
            bail!("Question offset beyond source");
        }
        let text: String = text.chars().skip(offset).take(4000).collect();
        let end = offset + text.chars().count();
        Ok(
            json!({"schema":"telecodex.workflow-question-part/v1","source":source,"text":text,"offset":offset,"next_offset":if end<length{Some(end)}else{None},"answer_allowed":false,"meaning":"Current native question evidence. Use the existing human-selected question controls; this operation cannot answer or approve."}),
        )
    }

    /// Inspect predecessor source text on demand; helper content stays internal.
    #[allow(clippy::too_many_arguments)]
    pub fn interaction_workflow_result(
        &self,
        human: i64,
        actor: SessionKey,
        native: &str,
        id: &str,
        step: &str,
        revision: &str,
        offset: usize,
    ) -> Result<Value> {
        if offset > 1_000_000 {
            bail!("Result offset outside bound");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        if super::presentation::entry_on(&conn, human, actor)?.1 != native {
            bail!("Actor binding changed");
        }
        let raw: String = conn.query_row(
            "SELECT doc FROM interaction_workflows WHERE id=?1 AND human_id=?2",
            params![id, human],
            |r| r.get(0),
        )?;
        let w: Workflow = serde_json::from_str(&raw)?;
        let eligible = |index: usize| {
            actor == w.entry
                || w.plan
                    .steps
                    .get(index + 1)
                    .is_some_and(|s| s.owner == actor && w.admissions[index + 1].is_some())
        };
        let index = if let Some(index) = w.plan.steps.iter().position(|s| s.id == step) {
            index
        } else {
            // Older handoffs exposed only the canonical result ID. Resolve that
            // exact ID/revision inside already-authorized dependencies; never
            // search unrelated results or expand the worker's reader scope.
            let mut selected = None;
            for index in 0..w.plan.steps.len() {
                if eligible(index)
                    && let Some((source, _)) = result_on(&conn, &w, index)?
                    && source["id"].as_str() == Some(step)
                    && source["revision"].as_str() == Some(revision)
                {
                    anyhow::ensure!(selected.is_none(), "Ambiguous canonical result dependency");
                    selected = Some(index);
                }
            }
            selected.context("Unknown workflow step or canonical result dependency")?
        };
        if !eligible(index) {
            bail!("Result outside this step's selected dependency");
        }
        let (source, d) = result_on(&conn, &w, index)?.context("Canonical result unavailable")?;
        // The owning entry may inspect current partial evidence. A successor
        // still requires a completed predecessor; reading never advances it.
        let readable = completed(&source)
            || (actor == w.entry
                && source["current"] == true
                && source["correction_pending"] == false);
        if source["revision"].as_str() != Some(revision) || !readable {
            bail!("Canonical result changed or incomplete");
        }
        let length = d.body.chars().count();
        if offset > length {
            bail!("Result offset beyond source");
        }
        let text: String = d.body.chars().skip(offset).take(4000).collect();
        let end = offset + text.chars().count();
        Ok(
            json!({"schema":"telecodex.workflow-result-part/v1","source":source,"covered":d.covered,"text":text,"offset":offset,"next_offset":if end<length{Some(end)}else{None},"internal_evidence":true,"publication_grant":false}),
        )
    }
}

pub(super) fn input_allowed_on(conn: &Connection, author: &Value, i: &Instruction) -> Result<bool> {
    let id = author["workflow"]
        .as_str()
        .context("Missing workflow provenance")?;
    let raw: String = conn.query_row(
        "SELECT doc FROM interaction_workflows WHERE id=?1 AND human_id=?2",
        params![id, i.human_id],
        |r| r.get(0),
    )?;
    let w: Workflow = serde_json::from_str(&raw)?;
    if !live_on(conn, &w)? {
        return Ok(false);
    }
    let view = view_on(conn, &w)?;
    Ok(w.admissions.iter().enumerate().any(|(index, a)| {
        a.as_ref().is_some_and(|a| a.instruction == i.id)
            && !matches!(
                view["steps"][index]["phase"].as_str(),
                Some("predecessor_changed" | "correction_pending" | "withdrawn")
            )
    }))
}

// Share the existing original-selection exclusion with dispatch/creation/Matrix.
pub(super) fn unclaimed_on(
    conn: &Connection,
    human: i64,
    channel: &str,
    event: &str,
    update: Option<i64>,
) -> Result<()> {
    let held:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_workflows WHERE human_id=?1 AND (json_extract(doc,'$.source.update_id')=?4 OR (json_extract(doc,'$.source.channel')=?2 AND json_extract(doc,'$.source.event_id')=?3)))",params![human,channel,event,update],|r|r.get(0))?;
    if held {
        return Err(refusal("workflow_selected"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ConversationInputEvent as E;
    use tokio_util::sync::CancellationToken;

    fn session(s: &Store, topic: i64) -> SessionRecord {
        let key = SessionKey::new(100, Some(topic));
        s.ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        s.set_session_codex_thread(key, &format!("native-{topic}"))
            .unwrap();
        s.get_session(key).unwrap().unwrap()
    }
    fn turn(s: &Store, session: &SessionRecord, text: &str) -> i64 {
        let local = s
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: session.key,
                    from_user_id: 100,
                    prompt: text.into(),
                    review_mode: None,
                },
            )
            .unwrap();
        s.record_turn_native_thread(local, session.codex_thread_id.as_deref().unwrap())
            .unwrap();
        local
    }
    fn original(s: &Store, entry: &SessionRecord, text: &str) -> InputReference {
        let id = Uuid::now_v7().to_string();
        let binding = s.conversation_request_binding(100, entry.key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        s.conversation_input_capture(100, entry.key, &binding, &id, text)
            .unwrap();
        s.conversation_input_event(100, &id, E::Queue).unwrap();
        let local = turn(s, entry, text);
        s.conversation_input_event(
            100,
            &id,
            E::Begin {
                local_turn: local,
                steer: false,
            },
        )
        .unwrap();
        s.conversation_input_event(100, &id, E::Accepted { local_turn: local })
            .unwrap();
        InputReference::Conversation(id)
    }
    fn setup() -> (tempfile::NamedTempFile, Store, SessionRecord, WorkflowPlan) {
        let f = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(f.path(), &[100], &super::super::tests::defaults()).unwrap();
        let entry = session(&s, 1);
        let a = session(&s, 7);
        let b = session(&s, 8);
        let plan = WorkflowPlan {
            parent_instruction: None,
            request_id: "selected-work".into(),
            input_ref: original(
                &s,
                &entry,
                "A produces a checkpoint, B consumes it; return here after verification and report the first checkpoint.",
            ),
            expires_at: (Utc::now() + Duration::hours(2)).to_rfc3339(),
            steps: vec![
                WorkflowStep {
                    id: "produce".into(),
                    owner: a.key,
                    after: None,
                    scope: "Produce the selected checkpoint".into(),
                    checkpoint: "Current canonical checkpoint".into(),
                    milestone: Some("Checkpoint ready".into()),
                },
                WorkflowStep {
                    id: "consume".into(),
                    owner: b.key,
                    after: Some("produce".into()),
                    scope: "Consume the exact first checkpoint and verify the selected outcome"
                        .into(),
                    checkpoint: "Receiving verification".into(),
                    milestone: None,
                },
            ],
        };
        super::heartbeat::enable_test_lanes(&s, 100, entry.key);
        (f, s, entry, plan)
    }
    fn declare(s: &Store, e: &SessionRecord, p: WorkflowPlan) -> Value {
        s.interaction_workflow_declare(
            100,
            e.key,
            "native-1",
            "conversation",
            p,
            &CancellationToken::new(),
        )
        .unwrap()
    }

    fn producer_configure(s: &Store, entry: &SessionRecord, max_checks: u32) {
        producer_configure_reports(s, entry, max_checks, vec![]);
    }
    fn producer_configure_reports(
        s: &Store,
        entry: &SessionRecord,
        max_checks: u32,
        reports: Vec<crate::store::HeartbeatReportSource>,
    ) {
        use crate::store::{HeartbeatCommand as H, HeartbeatProducerContract};
        let selected_lane = if reports.is_empty() {
            super::heartbeat::HeartbeatLane::WorkflowReturns
        } else {
            super::heartbeat::HeartbeatLane::Reports
        };
        for lane in super::heartbeat::HeartbeatLane::ALL {
            if lane != selected_lane {
                s.heartbeat_control(100, entry.key, H::PauseLane { lane })
                    .unwrap();
            }
        }
        s.heartbeat_control(100, entry.key, H::Pause).unwrap();
        let resources = crate::store::heartbeat::test_contract();
        let expiry = resources.expires_at_unix_ms;
        s.heartbeat_control(
            100,
            entry.key,
            H::ConfigureResources {
                generation: 1,
                contract: resources,
            },
        )
        .unwrap();
        s.heartbeat_control(
            100,
            entry.key,
            H::ConfigureProducer {
                generation: 1,
                contract: HeartbeatProducerContract {
                    purpose: None,
                    matrix_inbox: None,
                    interval_seconds: 30,
                    max_checks,
                    expires_at_unix_ms: expiry,
                    matrix_replies: true,
                    workflows: true,
                    session_progress: false,
                    reports,
                },
            },
        )
        .unwrap();
        s.heartbeat_control(100, entry.key, H::Resume { generation: 1 })
            .unwrap();
    }
    fn producer_edit(s: &Store, entry: &SessionRecord, edit: impl FnOnce(&mut Value)) {
        let conn = s.conn.lock().unwrap();
        let key = format!("heartbeat_producer:100:{}", entry.id);
        let raw: String = conn
            .query_row("SELECT value FROM bot_state WHERE key=?1", [&key], |r| {
                r.get(0)
            })
            .unwrap();
        let mut value: Value = serde_json::from_str(&raw).unwrap();
        edit(&mut value);
        conn.execute(
            "UPDATE bot_state SET value=?2 WHERE key=?1",
            params![key, value.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn heartbeat_owned_report_selective_read_pause_and_changed_source() {
        use crate::store::{HeartbeatCommand as H, HeartbeatReportSource};
        let (_file, s, entry, _) = setup();
        let mut file = tempfile::NamedTempFile::new().unwrap();
        use std::io::Write;
        file.write_all(
            br#"{"clock":1,"offers":[{"publisher":"Eko","revision":"r1"}],"private":"excluded"}"#,
        )
        .unwrap();
        producer_configure_reports(
            &s,
            &entry,
            8,
            vec![HeartbeatReportSource {
                id: "learning".into(),
                path: file.path().to_path_buf(),
                pointers: vec!["/offers".into()],
            }],
        );
        let selected = s.heartbeat_produce(100, entry.key).unwrap().unwrap();
        let packet: Value = serde_json::from_str(&selected.output).unwrap();
        let source_revision = packet["evidence"]["offers"][0]["revision"]
            .as_str()
            .unwrap();
        assert!(!selected.output.contains(file.path().to_str().unwrap()));
        assert!(!selected.output.contains("Eko")); // only metadata in the offered batch
        let read = s
            .heartbeat_source(
                100,
                entry.key,
                "native-1",
                &selected.id,
                "learning",
                source_revision,
                0,
            )
            .unwrap();
        assert!(read["text"].as_str().unwrap().contains("Eko"));
        assert!(!read["text"].as_str().unwrap().contains("private"));
        assert!(
            s.heartbeat_source(
                101,
                entry.key,
                "native-1",
                &selected.id,
                "learning",
                source_revision,
                0
            )
            .is_err()
        );
        assert!(
            s.heartbeat_source(
                100,
                entry.key,
                "wrong-native",
                &selected.id,
                "learning",
                source_revision,
                0
            )
            .is_err()
        );
        assert!(
            s.heartbeat_source(
                100,
                entry.key,
                "native-1",
                &selected.id,
                "other-report",
                source_revision,
                0
            )
            .is_err()
        );
        let paused = s.heartbeat_control(100, entry.key, H::Pause).unwrap();
        let before = paused["producer"]["checks"].clone();
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        assert_eq!(
            s.heartbeat_control(100, entry.key, H::Status).unwrap()["producer"]["checks"],
            before
        );
        // Reading an exact retained report remains possible during pause.
        std::fs::write(
            file.path(),
            br#"{"clock":2,"offers":[{"publisher":"Eko","revision":"r1"}]}"#,
        )
        .unwrap();
        s.heartbeat_source(
            100,
            entry.key,
            "native-1",
            &selected.id,
            "learning",
            source_revision,
            0,
        )
        .unwrap();
        std::fs::write(
            file.path(),
            br#"{"offers":[{"publisher":"Eko","revision":"r2"}]}"#,
        )
        .unwrap();
        assert!(
            s.heartbeat_source(
                100,
                entry.key,
                "native-1",
                &selected.id,
                "learning",
                source_revision,
                0
            )
            .is_err()
        );
        s.heartbeat_control(
            100,
            entry.key,
            H::Resume {
                generation: paused["generation"].as_u64().unwrap(),
            },
        )
        .unwrap();
        producer_edit(&s, &entry, |v| v["next_check_ms"] = json!(0));
        let next = s.heartbeat_produce(100, entry.key).unwrap().unwrap();
        assert_ne!(next.id, selected.id);
        let conn = s.conn.lock().unwrap();
        let (parent, index) = crate::store::heartbeat::producer::load_return(&conn, &selected.id)
            .unwrap()
            .unwrap();
        assert_eq!(parent.native_returns[index].phase, "retired_unsent");
    }

    #[test]
    fn heartbeat_producer_no_news_is_model_free_durable_and_finite() {
        use crate::store::HeartbeatCommand as H;
        let (file, s, entry, _) = setup();
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        producer_configure(&s, &entry, 2);
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        let status = s.heartbeat_control(100, entry.key, H::Status).unwrap();
        assert_eq!(status["producer"]["checks"], 1);
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
        s.heartbeat_control(100, entry.key, H::Pause).unwrap();
        producer_edit(&s, &entry, |v| v["next_check_ms"] = json!(0));
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        assert_eq!(
            s.heartbeat_control(100, entry.key, H::Status).unwrap()["producer"]["checks"],
            1
        );
        drop(s);
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        s.heartbeat_control(100, entry.key, H::Resume { generation: 3 })
            .unwrap();
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        producer_edit(&s, &entry, |v| v["next_check_ms"] = json!(0));
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        let status = s.heartbeat_control(100, entry.key, H::Status).unwrap();
        // An exhausting finite observation contract renews itself (model-free)
        // instead of silently stopping; inference resources are untouched.
        assert_eq!(status["producer"]["state"], "configured");
        assert_eq!(
            status["producer"]["observation_window_renewal"]["automatic"],
            true
        );
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
    }

    fn release_stop_for(s: &Store, nonce: &str) -> String {
        let (op, _) = s.stop_begin(100, nonce).unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE stop_operations SET phase='released' WHERE id=?1",
                [&op.id],
            )
            .unwrap();
        op.id
    }

    fn producer_with(s: &Store, e: &SessionRecord, purpose: crate::store::HeartbeatPurpose) {
        use crate::store::{HeartbeatCommand as H, HeartbeatProducerContract};
        s.heartbeat_control(100, e.key, H::Pause).unwrap();
        let resources = crate::store::heartbeat::test_contract();
        let expiry = resources.expires_at_unix_ms;
        s.heartbeat_control(
            100,
            e.key,
            H::ConfigureResources {
                generation: 1,
                contract: resources,
            },
        )
        .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::ConfigureProducer {
                generation: 1,
                contract: HeartbeatProducerContract {
                    purpose: Some(purpose),
                    interval_seconds: 30,
                    max_checks: 4,
                    expires_at_unix_ms: expiry,
                    matrix_replies: false,
                    matrix_inbox: None,
                    workflows: true,
                    session_progress: false,
                    reports: vec![],
                },
            },
        )
        .unwrap();
        s.heartbeat_control(100, e.key, H::Resume { generation: 1 })
            .unwrap();
    }

    /// A Telegram original retained for this entry and native thread, captured
    /// in the admission epoch current when it arrived.
    fn telegram_original(
        s: &Store,
        e: &SessionRecord,
        update_id: i64,
        text: &str,
    ) -> InputReference {
        let update: crate::telegram::Update = serde_json::from_value(json!({"update_id":update_id,"message":{"message_id":update_id,"date":1,"message_thread_id":e.key.thread_id,"from":{"id":100,"is_bot":false,"first_name":"Human"},"chat":{"id":e.key.chat_id,"type":"private"},"text":text}})).unwrap();
        s.admit_update(&update).unwrap();
        s.begin_update(update_id).unwrap();
        s.mark_update_queued(update_id).unwrap();
        let local = turn(s, e, text);
        s.link_update_turn(update_id, local).unwrap();
        InputReference::Telegram(update_id)
    }

    #[test]
    fn a_released_stop_carries_a_selected_telegram_purpose_only_from_its_own_epoch() {
        use crate::store::{HeartbeatCommand as H, HeartbeatPurpose};
        let (_file, s, e, _) = setup();
        let input_ref = telegram_original(&s, &e, 900, "Keep the selected intake reconciled.");
        producer_with(
            &s,
            &e,
            HeartbeatPurpose {
                input_ref,
                channel: "telegram:123".into(),
            },
        );
        let producer =
            |s: &Store| s.heartbeat_control(100, e.key, H::Status).unwrap()["producer"].clone();
        assert_eq!(producer(&s)["state"], "configured");
        let first = release_stop_for(&s, "telegram-first");
        assert_ne!(producer(&s)["state"], "configured");
        // The first check after release re-arms; the Telegram purpose follows
        // through the stop_input_epoch join with the exact carried epoch.
        assert!(s.heartbeat_begin_check(100, e.key).unwrap().is_none());
        let rearmed = producer(&s);
        assert_eq!(rearmed["rearmed_after_stop"]["to_epoch"], first);
        assert_eq!(rearmed["state"], "configured", "{rearmed}");
        assert!(rearmed["purpose_error"].is_null(), "{rearmed}");
        // Only the carried epoch is accepted: an original captured in any
        // other epoch is never revived.
        s.save_bot_state("stop_input_epoch:900", "unrelated-epoch")
            .unwrap();
        let unrelated = producer(&s);
        assert_eq!(unrelated["state"], "purpose_retired");
        assert!(unrelated["purpose_error"].is_string());
        s.save_bot_state("stop_input_epoch:900", "initial").unwrap();
        assert_eq!(producer(&s)["state"], "configured");
        // A legacy parent (audit only) carries the same epoch.
        producer_edit(&s, &e, |v| {
            v.as_object_mut().unwrap().remove("carried_epochs");
        });
        assert_eq!(producer(&s)["state"], "configured");
        // A newer Stop that still holds carries nothing.
        s.stop_begin(100, "telegram-second").unwrap();
        assert!(s.heartbeat_begin_check(100, e.key).unwrap().is_none());
        let held = producer(&s);
        assert_ne!(held["state"], "configured");
        assert!(held["purpose_error"].is_string(), "{held}");
        assert_eq!(held["checks"], 0);
    }

    #[test]
    fn a_released_stop_resumes_the_review_and_periodic_task_purposes() {
        use crate::store::{
            HeartbeatCommand as H, HeartbeatPurpose, HeartbeatReviewContract, HeartbeatReviewTask,
        };
        let (_file, s, e, plan) = setup();
        producer_configure(&s, &e, 4);
        let paused = s.heartbeat_control(100, e.key, H::Pause).unwrap();
        let generation = paused["generation"].as_u64().unwrap();
        s.heartbeat_enable_continuous(100, e.key, generation, 576)
            .unwrap();
        s.heartbeat_production_defaults(100, e.key, generation, "existing owner direction")
            .unwrap();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(report.path(), b"{\"state\":\"pending\"}").unwrap();
        let purpose = HeartbeatPurpose {
            input_ref: plan.input_ref,
            channel: "conversation".into(),
        };
        s.heartbeat_select_review(
            100,
            e.key,
            generation,
            HeartbeatReviewContract {
                purpose: purpose.clone(),
                reports: vec![crate::store::HeartbeatReportSource {
                    id: "work".into(),
                    path: report.path().into(),
                    pointers: vec!["/state".into()],
                }],
                interval_seconds: 900,
                max_checks: None,
                expires_at_unix_ms: None,
                production: true,
            },
        )
        .unwrap();
        s.heartbeat_select_review_task(
            100,
            e.key,
            generation,
            HeartbeatReviewTask {
                cadence: None,
                change_source: None,
                id: "intake".into(),
                purpose,
                purpose_revision: String::new(),
                instructions: "Reconcile selected intake.".into(),
            },
        )
        .unwrap();
        let state = s.heartbeat_control(100, e.key, H::Status).unwrap();
        s.heartbeat_control(100, e.key, H::Resume { generation })
            .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::ResumeLane {
                lane: super::heartbeat::HeartbeatLane::Reports,
                generation: state["lanes"]["reports"]["generation"].as_u64().unwrap(),
            },
        )
        .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::PauseLane {
                lane: super::heartbeat::HeartbeatLane::WorkflowReturns,
            },
        )
        .unwrap();
        let (op, _) = s.stop_begin(100, "review-rearm").unwrap();
        let held = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(
            held["producer"]["finite_review"]["state"],
            "purpose_retired"
        );
        assert_eq!(
            held["producer"]["finite_review"]["periodic_tasks"][0]["state"],
            "purpose_retired"
        );
        assert!(held["producer"]["finite_review"]["purpose_error"].is_string());
        assert!(s.heartbeat_begin_check(100, e.key).unwrap().is_none());
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE stop_operations SET phase='released' WHERE id=?1",
                [&op.id],
            )
            .unwrap();
        assert!(s.heartbeat_begin_check(100, e.key).unwrap().is_none());
        let rearmed = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(rearmed["producer"]["state"], "configured");
        assert_eq!(rearmed["producer"]["finite_review"]["state"], "configured");
        assert_eq!(
            rearmed["producer"]["finite_review"]["periodic_tasks"][0]["state"],
            "selected"
        );
        assert!(rearmed["producer"]["finite_review"]["purpose_error"].is_null());
        // End to end: the review check runs and offers the periodic task.
        producer_edit(&s, &e, |p| p["review"]["next_check_ms"] = json!(0));
        let check = s.heartbeat_begin_check(100, e.key).unwrap().unwrap();
        s.heartbeat_finish_observation(&check, None, false).unwrap();
        let conn = s.conn.lock().unwrap();
        let parent = super::heartbeat::producer::load(&conn, 100, e.id)
            .unwrap()
            .unwrap();
        let r = parent.native_returns.last().unwrap();
        assert!(
            r.envelope["offers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["key"] == "review-task:intake")
        );
        assert!(r.envelope["operating_purpose"]["revision"].is_string());
    }

    #[test]
    fn heartbeat_producer_failed_source_read_keeps_cadence_and_expiry() {
        use crate::store::HeartbeatCommand as H;
        let (_file, s, entry, plan) = setup();
        let view = declare(&s, &entry, plan);
        producer_configure(&s, &entry, 8);
        {
            let conn = s.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_workflows SET doc='{' WHERE id=?1",
                [view["id"].as_str().unwrap()],
            )
            .unwrap();
        }
        assert!(s.heartbeat_produce(100, entry.key).is_err());
        assert_eq!(
            s.heartbeat_control(100, entry.key, H::Status).unwrap()["producer"]["checks"],
            1
        );
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
        producer_edit(&s, &entry, |v| {
            v["contract"]["expires_at_unix_ms"] = json!(0);
            v["next_check_ms"] = json!(0)
        });
        // The renewed window checks again and meets the same failing source;
        // the failure stays a failed check, never a silent stop.
        assert!(s.heartbeat_produce(100, entry.key).is_err());
        let status = s.heartbeat_control(100, entry.key, H::Status).unwrap();
        // An expired finite observation contract renews itself; it never
        // stops silently and never renews inference resources.
        assert_eq!(status["producer"]["state"], "configured");
        assert_eq!(
            status["producer"]["observation_window_renewal"]["automatic"],
            true
        );
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
    }

    /// The Reports lane has offered the review task `intake` in a batch that is
    /// retained unsent. The report it reads stays while the caller holds it.
    #[cfg(target_os = "linux")]
    fn offered_intake(
        s: &Store,
        e: &SessionRecord,
        input_ref: InputReference,
    ) -> tempfile::NamedTempFile {
        use crate::store::{
            HeartbeatCommand as H, HeartbeatPurpose, HeartbeatReviewContract, HeartbeatReviewTask,
        };
        producer_configure(s, e, 4);
        let paused = s.heartbeat_control(100, e.key, H::Pause).unwrap();
        let generation = paused["generation"].as_u64().unwrap();
        s.heartbeat_enable_continuous(100, e.key, generation, 576)
            .unwrap();
        s.heartbeat_production_defaults(100, e.key, generation, "existing owner direction")
            .unwrap();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(report.path(), b"{\"state\":\"pending\"}").unwrap();
        let purpose = HeartbeatPurpose {
            input_ref,
            channel: "conversation".into(),
        };
        s.heartbeat_select_review(
            100,
            e.key,
            generation,
            HeartbeatReviewContract {
                purpose: purpose.clone(),
                reports: vec![crate::store::HeartbeatReportSource {
                    id: "work".into(),
                    path: report.path().into(),
                    pointers: vec!["/state".into()],
                }],
                interval_seconds: 900,
                max_checks: None,
                expires_at_unix_ms: None,
                production: true,
            },
        )
        .unwrap();
        s.heartbeat_select_review_task(
            100,
            e.key,
            generation,
            HeartbeatReviewTask {
                cadence: None,
                change_source: None,
                id: "intake".into(),
                purpose,
                purpose_revision: String::new(),
                instructions: "Reconcile selected intake and refresh the same private view.".into(),
            },
        )
        .unwrap();
        let state = s.heartbeat_control(100, e.key, H::Status).unwrap();
        s.heartbeat_control(100, e.key, H::Resume { generation })
            .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::ResumeLane {
                lane: super::heartbeat::HeartbeatLane::Reports,
                generation: state["lanes"]["reports"]["generation"].as_u64().unwrap(),
            },
        )
        .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::PauseLane {
                lane: super::heartbeat::HeartbeatLane::WorkflowReturns,
            },
        )
        .unwrap();
        producer_edit(s, e, |p| p["review"]["next_check_ms"] = json!(0));
        let check = s.heartbeat_begin_check(100, e.key).unwrap().unwrap();
        s.heartbeat_finish_observation(&check, None, false).unwrap();
        report
    }

    /// A batch the new core holds (#1785): its physical turn is the flag
    /// journal, and what the caller read there stands for a running execution.
    #[cfg(target_os = "linux")]
    #[test]
    fn private_projection_claim_accepts_a_batch_the_new_core_holds_once() {
        use crate::interaction::OwnerActionPurpose::{AlertsRepair, Projection};
        let input = r#"{"observed_at":"snapshot"}"#;
        let hash = format!("{:x}", Sha256::digest(input.as_bytes()));
        for purpose in [Projection, AlertsRepair] {
            let (_file, s, e, plan) = setup();
            let _report = offered_intake(&s, &e, plan.input_ref);
            let (id, attempt, batch, task) = {
                let conn = s.conn.lock().unwrap();
                let p = super::heartbeat::producer::load(&conn, 100, e.id)
                    .unwrap()
                    .unwrap();
                let r = p.native_returns.last().unwrap();
                let offers = r.envelope["offers"].as_array().unwrap();
                let task = offers.iter().find(|o| o["key"] == "review-task:intake");
                (
                    r.id.clone(),
                    r.attempts,
                    r.envelope["revision"].as_str().unwrap().to_owned(),
                    task.unwrap()["revision"].as_str().unwrap().to_owned(),
                )
            };
            let soon = Utc::now().timestamp_millis() + 30_000;
            let claim = |physical: &str, held: Option<i64>, batch: &str, task: &str| {
                s.private_projection_claim(
                    purpose, 100, e.key, "native-1", physical, 0, held, &id, batch, "intake", task,
                    &hash, &hash, &hash, input,
                )
            };
            // Not journaled yet: nothing the new core holds.
            assert!(claim("flag-journal", Some(soon), &batch, &task).is_err());
            s.heartbeat_journaled(&id, attempt).unwrap();
            for (physical, held, batch, task) in [
                ("another-turn", Some(soon), batch.as_str(), task.as_str()),
                ("flag-journal", None, &batch, &task),
                ("flag-journal", Some(soon - 60_000), &batch, &task),
                ("flag-journal", Some(soon), "another-batch", &task),
                ("flag-journal", Some(soon), &batch, "another-task"),
            ] {
                assert!(claim(physical, held, batch, task).is_err());
            }
            let first = claim("flag-journal", Some(soon), &batch, &task).unwrap();
            assert_eq!(first["claimed"], true);
            let again = claim("flag-journal", Some(soon), &batch, &task).unwrap();
            assert_eq!(again["claimed"], false, "one run for a batch");
            // Reviewed: the conversation holds it no more.
            s.heartbeat_journal_reported(&id, &batch).unwrap();
            assert!(claim("flag-journal", Some(soon), &batch, &task).is_err());
        }
    }

    #[test]
    fn private_projection_supersession_keeps_expired_exact_evidence() {
        use crate::interaction::OwnerActionPurpose;
        let (_file, store, entry, _) = setup();
        let purpose = OwnerActionPurpose::Projection;
        let native = entry.codex_thread_id.as_deref().unwrap();
        let key = |slot: &str| format!("{slot}:100:{}", entry.id);
        let saved = json!({
            "current": {
                "invocation": "original", "phase": "unconfirmed",
                "deadline_unix_ms": 1, "snapshot": "a".repeat(64),
                "outcome": {"phase": "unconfirmed", "automatic_retry": false}
            },
            "previous": {"outcome": {"version_ref": "earlier-version"}}
        });
        {
            let conn = store.conn.lock().unwrap();
            for (slot, value) in [
                ("private_projection", saved.to_string()),
                ("private_projection_input", "exact original bytes".into()),
                (
                    "private_projection_adapter",
                    "exact original adapter".into(),
                ),
            ] {
                conn.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
                    params![key(slot), value],
                )
                .unwrap();
            }
        }
        let mut proof = json!({
            "state": "existing_projection_verified", "verification_only": true,
            "checkpoint_matches": true, "source_sha256": "b".repeat(64),
            "artifact_ref": "private-desk", "version_ref": "earlier-version"
        });
        let settle = |invocation, proof: Value| {
            store.private_projection_supersede(100, entry.key, native, invocation, proof)
        };
        assert!(settle("original", proof.clone()).is_err());
        proof["version_ref"] = json!("current-version");
        assert!(settle("wrong-invocation", proof.clone()).is_err());
        settle("original", proof.clone()).unwrap();
        let status = store
            .private_projection_status(purpose, 100, entry.key, native)
            .unwrap();
        assert_eq!(status["current"]["phase"], "superseded_unconfirmed");
        assert_eq!(status["superseded"]["outcome"], saved["current"]["outcome"]);
        assert_eq!(status["current"]["supersession"], proof);
        assert_eq!(status["input_retained"], false);
        assert!(!status.to_string().contains("exact original bytes"));
        assert!(settle("original", proof).is_err());
        let conn = store.conn.lock().unwrap();
        for (slot, original) in [
            (
                "private_projection_superseded_input",
                "exact original bytes",
            ),
            (
                "private_projection_superseded_adapter",
                "exact original adapter",
            ),
        ] {
            let retained: String = conn
                .query_row(
                    "SELECT value FROM bot_state WHERE key=?1",
                    [key(slot)],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(retained, original);
        }
    }

    #[test]
    fn production_review_sources_evolve_without_refunding_or_retiming() {
        use crate::store::{HeartbeatCommand as H, HeartbeatPurpose, HeartbeatReviewContract};
        let (_file, s, e, plan) = setup();
        producer_configure(&s, &e, 4);
        let paused = s.heartbeat_control(100, e.key, H::Pause).unwrap();
        let generation = paused["generation"].as_u64().unwrap();
        s.heartbeat_enable_continuous(100, e.key, generation, 576)
            .unwrap();
        s.heartbeat_production_defaults(100, e.key, generation, "owner production direction")
            .unwrap();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            report.path(),
            r#"{"status":"pending","blocker":"native admission"}"#,
        )
        .unwrap();
        let mut contract = HeartbeatReviewContract {
            purpose: HeartbeatPurpose {
                input_ref: plan.input_ref,
                channel: "conversation".into(),
            },
            reports: vec![crate::store::HeartbeatReportSource {
                id: "children".into(),
                path: report.path().into(),
                pointers: vec!["/status".into()],
            }],
            interval_seconds: 900,
            max_checks: None,
            expires_at_unix_ms: None,
            production: true,
        };
        s.heartbeat_select_review(100, e.key, generation, contract.clone())
            .unwrap();
        let task=crate::store::HeartbeatReviewTask {
            cadence: None,
            change_source: None,
            id:"bitacora".into(), purpose:contract.purpose.clone(), purpose_revision:String::new(),
            instructions:"Reconcile selected institutional intake; preserve selected originals before cache cleanup; no publication.".into(),
        };
        let before_task = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert!(
            s.heartbeat_select_review_task(101, e.key, generation, task.clone())
                .is_err()
        );
        assert!(
            s.heartbeat_select_review_task(100, e.key, generation + 1, task.clone())
                .is_err()
        );
        s.heartbeat_select_review_task(100, e.key, generation, task.clone())
            .unwrap();
        s.heartbeat_select_review_task(100, e.key, generation, task.clone())
            .unwrap();
        let after_task = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(before_task["resources"], after_task["resources"]);
        assert_eq!(
            before_task["producer"]["finite_review"]["checks"],
            after_task["producer"]["finite_review"]["checks"]
        );
        assert_eq!(
            before_task["producer"]["finite_review"]["next_check_ms"],
            after_task["producer"]["finite_review"]["next_check_ms"]
        );
        assert_eq!(
            after_task["producer"]["finite_review"]["periodic_tasks"][0]["state"],
            "selected"
        );
        let mut changed_task = task.clone();
        changed_task.instructions = "Different work".into();
        assert!(
            s.heartbeat_select_review_task(100, e.key, generation, changed_task)
                .is_err()
        );
        let task_revision =
            after_task["producer"]["finite_review"]["periodic_tasks"][0]["revision"]
                .as_str()
                .unwrap();
        let mut replacement = task.clone();
        replacement
            .instructions
            .push_str(" Refresh the same private viewer after meaningful changes.");
        assert!(
            s.heartbeat_replace_review_task(
                101,
                e.key,
                generation,
                task_revision,
                replacement.clone()
            )
            .is_err()
        );
        assert!(
            s.heartbeat_replace_review_task(
                100,
                e.key,
                generation + 1,
                task_revision,
                replacement.clone()
            )
            .is_err()
        );
        assert!(
            s.heartbeat_replace_review_task(100, e.key, generation, "stale", replacement.clone())
                .is_err()
        );
        let mut wrong_purpose = replacement.clone();
        wrong_purpose.purpose.channel = "foreign".into();
        assert!(
            s.heartbeat_replace_review_task(100, e.key, generation, task_revision, wrong_purpose)
                .is_err()
        );
        s.heartbeat_replace_review_task(100, e.key, generation, task_revision, replacement.clone())
            .unwrap();
        let replaced = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(after_task["resources"], replaced["resources"]);
        for field in ["checks", "next_check_ms", "contract"] {
            assert_eq!(
                after_task["producer"]["finite_review"][field],
                replaced["producer"]["finite_review"][field]
            );
        }
        assert_ne!(
            json!(task_revision),
            replaced["producer"]["finite_review"]["periodic_tasks"][0]["revision"]
        );
        assert!(
            s.heartbeat_replace_review_task(
                100,
                e.key,
                generation,
                task_revision,
                replacement.clone()
            )
            .is_err()
        );
        {
            let conn = s.conn.lock().unwrap();
            let parent = super::heartbeat::producer::load(&conn, 100, e.id)
                .unwrap()
                .unwrap();
            let first = super::heartbeat::review::task_offers(&conn, &parent).unwrap();
            assert_eq!(first.len(), 1);
            assert!(super::heartbeat::review::task_current(&conn, &parent, &first[0]).unwrap());
            let mut next = parent.clone();
            next.review.as_mut().unwrap().checks += 1;
            let second = super::heartbeat::review::task_offers(&conn, &next).unwrap();
            assert_ne!(
                first[0].revision, second[0].revision,
                "Unchanged intake still receives the next periodic reconciliation"
            );
            assert!(
                super::heartbeat::review::task_current(&conn, &next, &first[0]).unwrap(),
                "Pending old work remains valid across observations"
            );
        }
        producer_edit(&s, &e, |p| {
            p["review"]["checks"] = json!(7);
            p["review"]["next_check_ms"] = json!(Utc::now().timestamp_millis() + 900_000);
        });
        let before = s.heartbeat_control(100, e.key, H::Status).unwrap();
        contract.reports[0].pointers.push("/blocker".into());
        assert!(
            s.heartbeat_select_review(101, e.key, generation, contract.clone())
                .is_err()
        );
        assert!(
            s.heartbeat_select_review(100, e.key, generation + 1, contract.clone())
                .is_err()
        );
        let mut changed = contract.clone();
        changed.interval_seconds = 1800;
        assert!(
            s.heartbeat_select_review(100, e.key, generation, changed)
                .is_err()
        );
        let mut changed = contract.clone();
        changed.purpose.channel = "another-original-channel".into();
        assert!(
            s.heartbeat_select_review(100, e.key, generation, changed)
                .is_err()
        );
        s.heartbeat_select_review(100, e.key, generation, contract.clone())
            .unwrap();
        let after = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(before["resources"], after["resources"]);
        assert_eq!(before["lanes"], after["lanes"]);
        for field in [
            "checks",
            "next_check_ms",
            "cursor_entries",
            "retained_returns",
        ] {
            assert_eq!(before["producer"][field], after["producer"][field]);
        }
        for field in ["checks", "next_check_ms"] {
            assert_eq!(
                before["producer"]["finite_review"][field],
                after["producer"]["finite_review"][field]
            );
        }
        assert_eq!(
            after["producer"]["finite_review"]["contract"]["reports"][0]["pointers"],
            json!(["/status", "/blocker"])
        );
        s.heartbeat_control(100, e.key, H::Resume { generation })
            .unwrap();
        assert!(
            s.heartbeat_select_review(100, e.key, generation, contract.clone())
                .is_err()
        );
        s.heartbeat_control(
            100,
            e.key,
            H::ResumeLane {
                lane: crate::store::heartbeat::lanes::HeartbeatLane::Reports,
                generation: after["lanes"]["reports"]["generation"].as_u64().unwrap(),
            },
        )
        .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::PauseLane {
                lane: crate::store::heartbeat::lanes::HeartbeatLane::WorkflowReturns,
            },
        )
        .unwrap();
        producer_edit(&s, &e, |p| p["review"]["next_check_ms"] = json!(0));
        let check = s.heartbeat_begin_check(100, e.key).unwrap().unwrap();
        s.heartbeat_finish_observation(&check, None, false).unwrap();
        {
            let conn = s.conn.lock().unwrap();
            let parent = super::heartbeat::producer::load(&conn, 100, e.id)
                .unwrap()
                .unwrap();
            let returned = parent.native_returns.last().unwrap();
            let offers: Vec<super::heartbeat::producer::Offer> =
                serde_json::from_value(returned.envelope["offers"].clone()).unwrap();
            let task_offer = offers
                .iter()
                .find(|o| o.key == "review-task:bitacora")
                .unwrap();
            let id = returned.id.clone();
            let revision = task_offer.revision.clone();
            drop(conn);
            let source = s
                .heartbeat_source(
                    100,
                    e.key,
                    "native-1",
                    &id,
                    "periodic:bitacora",
                    &revision,
                    0,
                )
                .unwrap();
            assert!(
                source["text"]
                    .as_str()
                    .unwrap()
                    .contains("Reconcile selected institutional intake")
            );
            assert!(
                source["text"]
                    .as_str()
                    .unwrap()
                    .contains("A produces a checkpoint")
            );
            assert_eq!(source["next_offset"], Value::Null);
            assert!(
                s.heartbeat_source(
                    101,
                    e.key,
                    "native-1",
                    &id,
                    "periodic:bitacora",
                    &revision,
                    0
                )
                .is_err()
            );
            assert!(
                s.heartbeat_source(
                    100,
                    e.key,
                    "native-1",
                    &id,
                    "periodic:bitacora",
                    "changed",
                    0
                )
                .is_err()
            );
        }
        // Model a lost native ACK: pausing must retain this original, unlike
        // a proved unsubmitted offer which pause can safely retire.
        producer_edit(&s, &e, |p| {
            let returns = p["native_returns"].as_array_mut().unwrap();
            assert_eq!(returns.len(), 1);
            returns[0]["phase"] = json!("uncertain");
        });
        let paused = s.heartbeat_control(100, e.key, H::Pause).unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::PauseLane {
                lane: crate::store::heartbeat::lanes::HeartbeatLane::Reports,
            },
        )
        .unwrap();
        let pending = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(pending["producer"]["pending"], true);
        contract.reports[0].pointers = vec!["/blocker".into()];
        assert!(
            s.heartbeat_select_review(100, e.key, paused["generation"].as_u64().unwrap(), contract)
                .is_err()
        );
        let current_revision =
            pending["producer"]["finite_review"]["periodic_tasks"][0]["revision"]
                .as_str()
                .unwrap();
        assert!(
            s.heartbeat_replace_review_task(
                100,
                e.key,
                paused["generation"].as_u64().unwrap(),
                current_revision,
                replacement
            )
            .is_err()
        );
        let retained = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(pending["producer"], retained["producer"]);
        assert_eq!(pending["resources"], retained["resources"]);
    }
    #[test]
    fn finite_review_selection_keeps_parent_counters_and_exact_human_purpose() {
        use crate::store::{
            HeartbeatCommand as H, HeartbeatProducerContract, HeartbeatPurpose,
            HeartbeatReviewContract,
        };
        let (file, s, e, plan) = setup();
        s.heartbeat_control(100, e.key, H::Pause).unwrap();
        let resources = crate::store::heartbeat::test_contract();
        s.heartbeat_control(
            100,
            e.key,
            H::ConfigureResources {
                generation: 1,
                contract: resources.clone(),
            },
        )
        .unwrap();
        s.heartbeat_control(
            100,
            e.key,
            H::ConfigureProducer {
                generation: 1,
                contract: HeartbeatProducerContract {
                    purpose: None,
                    interval_seconds: 30,
                    max_checks: 4,
                    expires_at_unix_ms: resources.expires_at_unix_ms,
                    matrix_replies: true,
                    matrix_inbox: None,
                    workflows: false,
                    session_progress: false,
                    reports: vec![],
                },
            },
        )
        .unwrap();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            report.path(),
            r#"{"milestone":"fixture checkpoint","clock":1}"#,
        )
        .unwrap();
        let contract = HeartbeatReviewContract {
            purpose: HeartbeatPurpose {
                input_ref: plan.input_ref,
                channel: "conversation".into(),
            },
            interval_seconds: 900,
            max_checks: Some(96),
            expires_at_unix_ms: Some(resources.expires_at_unix_ms),
            production: false,
            reports: vec![crate::store::HeartbeatReportSource {
                id: "children".into(),
                path: report.path().to_owned(),
                pointers: vec!["/milestone".into()],
            }],
        };
        s.heartbeat_control(
            100,
            e.key,
            H::PauseLane {
                lane: crate::store::heartbeat::lanes::HeartbeatLane::Reports,
            },
        )
        .unwrap();
        for lane in [
            crate::store::heartbeat::lanes::HeartbeatLane::Messaging,
            crate::store::heartbeat::lanes::HeartbeatLane::WorkflowReturns,
            crate::store::heartbeat::lanes::HeartbeatLane::SessionProgress,
        ] {
            s.heartbeat_control(100, e.key, H::PauseLane { lane })
                .unwrap();
        }
        let before = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert!(
            s.heartbeat_select_review(100, e.key, 2, contract.clone())
                .is_err()
        );
        s.heartbeat_select_review(100, e.key, 1, contract.clone())
            .unwrap();
        let after = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(before["resources"], after["resources"]);
        for key in [
            "checks",
            "next_check_ms",
            "cursor_entries",
            "retained_returns",
        ] {
            assert_eq!(before["producer"][key], after["producer"][key]);
        }
        assert_eq!(before["lanes"], after["lanes"]);
        assert!(s.heartbeat_select_review(100, e.key, 1, contract).is_err());
        s.heartbeat_control(
            100,
            e.key,
            H::ResumeLane {
                lane: crate::store::heartbeat::lanes::HeartbeatLane::Reports,
                generation: after["lanes"]["reports"]["generation"].as_u64().unwrap(),
            },
        )
        .unwrap();
        s.heartbeat_control(100, e.key, H::Resume { generation: 1 })
            .unwrap();
        let check = s.heartbeat_begin_check(100, e.key).unwrap().unwrap();
        assert!(
            s.heartbeat_finish_observation(&check, None, false)
                .unwrap()
                .is_none()
        );
        let waiting = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(waiting["producer"]["pending"], true);
        assert_eq!(waiting["resources"]["reserved_provider_attempts"], 0);
        let mut retained = s.heartbeat_returns_recover_unsent(100, e.key).unwrap();
        assert_eq!(retained.len(), 1);
        let r = retained.remove(0);
        assert_eq!(
            r.attempts, 2,
            "Existing finite known-unsent recovery accounting is preserved"
        );
        let packet: Value = serde_json::from_str(&r.output).unwrap();
        let revision = packet["evidence"]["operating_purpose"]["revision"]
            .as_str()
            .unwrap();
        let purpose = s
            .heartbeat_source(100, e.key, "native-1", &r.id, "purpose:human", revision, 0)
            .unwrap();
        assert!(purpose["retained_human_original"].as_bool().unwrap());
        assert!(
            purpose["text"]
                .as_str()
                .unwrap()
                .contains("A produces a checkpoint")
        );
        assert!(s.heartbeat_produce(100, e.key).unwrap().is_none());
        let after = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(after["producer"]["finite_review"]["checks"], 1);
        assert_eq!(after["resources"]["reserved_provider_attempts"], 0);
        assert_eq!(after["producer"]["pending"], true);
        {
            let conn = s.conn.lock().unwrap();
            conn.execute("UPDATE bot_state SET value=json_set(value,'$.review.contract.expires_at_unix_ms',?2) WHERE key=?1",
                params![format!("heartbeat_producer:100:{}", e.id), Utc::now().timestamp_millis()-1]).unwrap();
        }
        let expired = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(expired["producer"]["finite_review"]["state"], "expired");
        // The producer's own observation window renews itself; an expired
        // finite review keeps its own deadline and is not renewed.
        assert!(
            expired["producer"]["contract"]["expires_at_unix_ms"]
                .as_i64()
                .unwrap()
                >= resources.expires_at_unix_ms
        );
        drop(s);
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let restarted = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(restarted["producer"]["finite_review"]["state"], "expired");
        assert_eq!(restarted["resources"], expired["resources"]);
        assert_eq!(
            restarted["producer"]["retained_returns"],
            expired["producer"]["retained_returns"]
        );
    }

    /// The new core took this batch and its turn reviewed it.
    fn reviewed(s: &Store, batch: &super::ReturnDispatch) {
        let revision = (s.heartbeat_bridge_batch(&batch.id).unwrap().unwrap())["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        s.heartbeat_journaled(&batch.id, batch.attempts).unwrap();
        s.heartbeat_journal_reported(&batch.id, &revision).unwrap();
    }

    #[test]
    fn a_released_stop_never_carries_a_purpose_it_should_not() {
        use crate::store::{HeartbeatCommand as H, HeartbeatPurpose};
        for case in ["held", "rebound", "newer_original", "second_stop_held"] {
            let (_file, s, e, plan) = setup();
            producer_with(
                &s,
                &e,
                HeartbeatPurpose {
                    input_ref: plan.input_ref.clone(),
                    channel: "conversation".into(),
                },
            );
            match case {
                "held" => {
                    s.stop_begin(100, "held-stop").unwrap();
                }
                "rebound" => {
                    release_stop_for(&s, "rebound-stop");
                    s.set_session_codex_thread(e.key, "replacement-native")
                        .unwrap();
                }
                "newer_original" => {
                    release_stop_for(&s, "newer-stop");
                    assert!(s.heartbeat_begin_check(100, e.key).unwrap().is_none());
                    // A newer original in the current epoch is not the
                    // selected purpose: the pinned revision rejects it.
                    let newer = original(&s, &e, "Unrelated newer request");
                    producer_edit(&s, &e, |v| {
                        v["contract"]["purpose"]["input_ref"] =
                            serde_json::to_value(&newer).unwrap()
                    });
                }
                _ => {
                    release_stop_for(&s, "first-stop");
                    assert!(s.heartbeat_begin_check(100, e.key).unwrap().is_none());
                    assert_eq!(
                        s.heartbeat_control(100, e.key, H::Status).unwrap()["producer"]["state"],
                        "configured"
                    );
                    s.stop_begin(100, "second-stop").unwrap();
                }
            }
            assert!(
                s.heartbeat_begin_check(100, e.key).unwrap().is_none(),
                "{case}"
            );
            assert!(
                s.heartbeat_begin_check(100, e.key).unwrap().is_none(),
                "{case}"
            );
            let status = s.heartbeat_control(100, e.key, H::Status).unwrap();
            assert_ne!(status["producer"]["state"], "configured", "{case}");
            assert!(status["producer"]["purpose_error"].is_string(), "{case}");
            assert!(
                status["producer"]["inactive"]["reason"].is_string(),
                "{case}"
            );
            assert_eq!(status["producer"]["checks"], 0, "{case}");
        }
    }

    #[test]
    fn heartbeat_operating_purpose_is_actual_human_original_and_hash_fenced() {
        use crate::store::{HeartbeatCommand as H, HeartbeatProducerContract, HeartbeatPurpose};
        let (_file, s, e, plan) = setup();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(report.path(), br#"{"state":"pending"}"#).unwrap();
        for lane in super::heartbeat::HeartbeatLane::ALL {
            if lane != super::heartbeat::HeartbeatLane::Reports {
                s.heartbeat_control(100, e.key, H::PauseLane { lane })
                    .unwrap();
            }
        }
        s.heartbeat_control(100, e.key, H::Pause).unwrap();
        let resources = crate::store::heartbeat::test_contract();
        let expiry = resources.expires_at_unix_ms;
        s.heartbeat_control(
            100,
            e.key,
            H::ConfigureResources {
                generation: 1,
                contract: resources,
            },
        )
        .unwrap();
        let mut contract = HeartbeatProducerContract {
            purpose: Some(HeartbeatPurpose {
                input_ref: InputReference::Conversation(Uuid::now_v7().to_string()),
                channel: "conversation".into(),
            }),
            interval_seconds: 30,
            max_checks: 4,
            expires_at_unix_ms: expiry,
            matrix_replies: false,
            matrix_inbox: None,
            workflows: true,
            session_progress: false,
            reports: vec![crate::store::HeartbeatReportSource {
                id: "memory".into(),
                path: report.path().to_path_buf(),
                pointers: vec!["/state".into()],
            }],
        };
        assert!(
            s.heartbeat_control(
                100,
                e.key,
                H::ConfigureProducer {
                    generation: 1,
                    contract: contract.clone()
                }
            )
            .is_err()
        );
        contract.purpose.as_mut().unwrap().input_ref = plan.input_ref.clone();
        s.heartbeat_control(
            100,
            e.key,
            H::ConfigureProducer {
                generation: 1,
                contract,
            },
        )
        .unwrap();
        s.heartbeat_control(100, e.key, H::Resume { generation: 1 })
            .unwrap();
        let r = s.heartbeat_produce(100, e.key).unwrap().unwrap();
        let output: Value = serde_json::from_str(&r.output).unwrap();
        let purpose = &output["evidence"]["operating_purpose"];
        assert_eq!(
            purpose["input_ref"],
            serde_json::to_value(&plan.input_ref).unwrap()
        );
        let revision = purpose["revision"].as_str().unwrap();
        let exact = s
            .heartbeat_source(100, e.key, "native-1", &r.id, "purpose:human", revision, 0)
            .unwrap();
        assert_eq!(exact["retained_human_original"], true);
        assert_eq!(exact["new_human_input"], false);
        assert!(
            exact["text"]
                .as_str()
                .unwrap()
                .contains("A produces a checkpoint")
        );
        assert!(
            s.heartbeat_source(
                100,
                e.key,
                "native-1",
                &r.id,
                "purpose:human",
                "changed-revision",
                0
            )
            .is_err()
        );
        assert!(
            s.heartbeat_source(101, e.key, "native-1", &r.id, "purpose:human", revision, 0)
                .is_err()
        );
        s.heartbeat_control(100, e.key, H::Pause).unwrap();
        assert!(
            s.heartbeat_source(100, e.key, "native-1", &r.id, "purpose:human", revision, 0)
                .is_ok()
        );
        // Deliberate fixture corruption must not silently rebind the purpose.
        s.conn.lock().unwrap().execute("UPDATE conversation_inputs SET doc=json_set(doc,'$.text','Changed source bytes') WHERE id=?1",[plan.input_ref.event()]).unwrap();
        let status = s.heartbeat_control(100, e.key, H::Status).unwrap();
        assert_eq!(status["producer"]["state"], "purpose_retired");
        assert_eq!(status["producer"]["checks"], 1);
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
        assert!(
            s.heartbeat_source(100, e.key, "native-1", &r.id, "purpose:human", revision, 0)
                .is_err()
        );
    }

    #[test]
    fn heartbeat_reviewed_report_unchanged_is_quiet_after_restart() {
        use crate::store::HeartbeatReportSource;
        let (db, s, entry, _) = setup();
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), br#"{"state":"pending","steps":9}"#).unwrap();
        producer_configure_reports(
            &s,
            &entry,
            8,
            vec![HeartbeatReportSource {
                id: "memory".into(),
                path: file.path().to_path_buf(),
                pointers: vec!["/state".into(), "/steps".into()],
            }],
        );
        let selected = s.heartbeat_produce(100, entry.key).unwrap().unwrap();
        reviewed(&s, &selected);
        producer_edit(&s, &entry, |v| v["next_check_ms"] = json!(0));
        drop(s);
        let s = Store::open(db.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert!(s.heartbeat_produce(100, entry.key).unwrap().is_none());
    }

    #[test]
    fn heartbeat_incident_set_already_reviewed_is_not_offered_again() {
        use crate::store::HeartbeatReportSource;
        let (_db, s, entry, _) = setup();
        let file = tempfile::NamedTempFile::new().unwrap();
        let incident = |id: &str, summary: &str| json!({"producer_id":"services","incident_id":id,"severity":"error","summary":summary});
        let open = |incidents: Vec<Value>| {
            std::fs::write(
                file.path(),
                serde_json::to_vec(&json!({"incidents":incidents})).unwrap(),
            )
            .unwrap();
        };
        let steady = || incident("dmk-review", "waiting for confirmation");
        open(vec![steady()]);
        producer_configure_reports(
            &s,
            &entry,
            16,
            vec![HeartbeatReportSource {
                id: "incidents".into(),
                path: file.path().to_path_buf(),
                pointers: vec!["/incidents".into()],
            }],
        );
        let review = |label: &str| -> String {
            let selected = s
                .heartbeat_produce(100, entry.key)
                .unwrap()
                .unwrap_or_else(|| panic!("{label}: a batch is offered"));
            let packet: Value = serde_json::from_str(&selected.output).unwrap();
            let offered = packet["evidence"]["offers"][0]["revision"]
                .as_str()
                .unwrap()
                .to_owned();
            reviewed(&s, &selected);
            producer_edit(&s, &entry, |v| v["next_check_ms"] = json!(0));
            offered
        };
        let quiet = |label: &str| {
            assert!(
                s.heartbeat_produce(100, entry.key).unwrap().is_none(),
                "{label}: nothing new is offered"
            );
            producer_edit(&s, &entry, |v| v["next_check_ms"] = json!(0));
        };
        let first = review("steady");
        // A transient incident opens: a new set, reviewed once.
        open(vec![steady(), incident("public-access", "probe failed")]);
        let flapped = review("flap");
        assert_ne!(first, flapped);
        // It closes again: the set equals the one already reviewed.
        open(vec![steady()]);
        quiet("back to the reviewed set");
        // It reopens with other text, and the open incident is reworded.
        open(vec![
            incident("dmk-review", "could not be verified"),
            incident("public-access", "probe timed out"),
        ]);
        quiet("the flapped set again, reworded");
        open(vec![steady()]);
        quiet("the steady set again");
        // A genuinely new incident is offered.
        open(vec![steady(), incident("mailbox", "dispatch unresolved")]);
        review("new incident");
        // A reviewed set seen again after the review window is offered again.
        open(vec![steady()]);
        producer_edit(&s, &entry, |v| {
            for history in v["reviewed_reports"].as_object_mut().unwrap().values_mut() {
                for item in history.as_array_mut().unwrap() {
                    item[1] = json!(0);
                }
            }
        });
        assert_eq!(review("after the window"), first);
    }

    #[test]
    fn heartbeat_producer_pause_resume_preserves_pending_identity_and_account() {
        use crate::store::HeartbeatCommand as H;
        let (_file, s, entry, _) = setup();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(report.path(), br#"{"state":"pending"}"#).unwrap();
        producer_configure_reports(
            &s,
            &entry,
            8,
            vec![crate::store::HeartbeatReportSource {
                id: "memory".into(),
                path: report.path().to_path_buf(),
                pointers: vec!["/state".into()],
            }],
        );
        let selected = s.heartbeat_produce(100, entry.key).unwrap().unwrap();
        s.workflow_native_outcome_attempt(&selected.id, selected.attempts, "retained_unsent", None)
            .unwrap();
        s.heartbeat_control(100, entry.key, H::Pause).unwrap();
        producer_edit(&s, &entry, |v| {
            v["native_returns"][0]["retry_after"] = json!(0)
        });
        // Nothing is tried again while it is paused.
        assert!(
            s.heartbeat_returns_recover_unsent(100, entry.key)
                .unwrap()
                .is_empty()
        );
        s.heartbeat_control(100, entry.key, H::Resume { generation: 3 })
            .unwrap();
        assert!(
            s.native_returns_recover_unsent(100, entry.key, false, false)
                .unwrap()
                .is_empty()
        );
        let retry = s.heartbeat_returns_recover_unsent(100, entry.key).unwrap();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].id, selected.id);
        assert_eq!(retry[0].attention_generation, Some(4));
        assert_eq!(retry[0].attempts, 2);
        assert_eq!(
            s.heartbeat_control(100, entry.key, H::Status).unwrap()["producer"]["checks"],
            1
        );
    }
}
