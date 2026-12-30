//! Attributed, bounded local session dependencies, separate from human speech.
use super::*;
use crate::interaction::session_hold::{
    HoldCondition, HoldPhase, HoldReceipt, HoldSpec, HoldStart,
};
use crate::interaction::{InputReference, Instruction, RequestRelation, SourceInput};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) mod acknowledgements;
pub(super) mod arbiter;
pub(super) mod holds;

pub(crate) const MAX_LOCAL_SESSION_DEPENDENCIES: i64 = 16;

#[derive(Debug)]
pub(crate) struct SessionDependencyLimit;

impl std::fmt::Display for SessionDependencyLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The original reached its limit of {MAX_LOCAL_SESSION_DEPENDENCIES} local dependencies"
        )
    }
}

impl std::error::Error for SessionDependencyLimit {}

impl SessionRequest {
    /// Its obligation. One a conversation of the new engine asked names its
    /// consultation there (#1728), so that its result returns to it.
    pub(crate) fn obligation(
        &self,
        executor: SessionKey,
        instruction: &str,
    ) -> daimon_engine_flag::Obligation {
        let mut o = crate::engine_flag::obligation(
            &self.id,
            self.caller,
            executor,
            instruction,
            &self.epoch,
        );
        if self.caller_native == crate::engine_flag::NEW_ENGINE {
            o.author["consultation"] = self.caller_turn.clone().into();
        }
        o
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRequest {
    pub id: String,
    pub human: i64,
    pub caller: SessionKey,
    pub caller_native: String,
    pub caller_turn: String,
    pub parent_instruction: String,
    pub target_instruction: String,
    pub epoch: String,
    pub return_instruction: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_to_topic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hold: Option<HoldReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) admitted_instruction: Option<String>,
    /// The caller's own saved continuation: what it meant to do with this
    /// dependency's result when it yielded its turn. Session-authored context
    /// returned with the result, never a human instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) continuation: Option<String>,
    /// Gateway's own result after the target turn failed at its provider's
    /// quota without a final answer; the arbiter quota is not charged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) quota_return: Option<QuotaReturn>,
    pub phase: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct QuotaReturn {
    pub result_id: Uuid,
    pub settled_at: chrono::DateTime<Utc>,
    /// The target turn was refused before any native work. Otherwise any
    /// work it did is unconfirmed and it has no final result.
    #[serde(default)]
    pub before_work: bool,
}

/// Bytes of one saved continuation.
pub(crate) const MAX_CONTINUATION_BYTES: usize = 4000;

impl SessionRequest {
    pub(crate) fn held_terminal_result(&self) -> Option<Value> {
        if let Some(quota) = &self.quota_return {
            return Some(json!({
                "kind":"session_result",
                "origin":"gateway_quota",
                "status":"provider_quota",
                "request_id":self.id,
                "result_id":quota.result_id,
                "settled_at":quota.settled_at,
                "before_work":quota.before_work,
                "return_instruction":self.return_instruction,
            }));
        }
        let hold = self.hold.as_ref()?;
        let state = match hold.phase {
            HoldPhase::Canceled => "hold_canceled",
            HoldPhase::Expired => "hold_expired",
            _ => return None,
        };
        Some(json!({
            "kind":"session_result",
            "origin":"gateway_hold",
            "status":state,
            "request_id":self.id,
            "result_id":hold.result_id?,
            "settled_at":hold.settled_at?,
            "return_instruction":self.return_instruction,
            "cancellation_original":hold.cancellation_original,
        }))
    }
}

/// A request a session made to its own topic (only a Claude goal control may),
/// without a saved continuation that would need to come back to it.
fn own_topic_request(call: &SessionRequest, helper: &Instruction) -> bool {
    call.caller == helper.target && call.continuation.is_none()
}

pub(super) fn progress_event(request: &str, result: &str) -> String {
    Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("local-progress:{request}:{result}").as_bytes(),
    )
    .to_string()
}

fn result_status_on(
    conn: &Connection,
    delivery: &crate::interaction::Delivery,
    result: &str,
    helper: &Instruction,
) -> Result<Option<&'static str>> {
    if delivery.internal == Some(true)
        && !delivery.declared
        && helper.phase == crate::interaction::TransportPhase::Accepted
        && helper.native_input_accepted
        && let Some(receipt) = helper.claude_goal_control.as_ref()
            .and_then(|control| control["receipt"].as_str())
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_results
               WHERE id=?1 AND local_turn=?2 AND native_thread=?3 AND native_turn=?4 AND item_id=?5)",
            params![result, helper.local_turn, helper.native_thread, helper.native_turn,
                format!("claude-correction:{}:{receipt}", helper.id)],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(Some("goal_control_confirmed"));
    }
    let (current, correction) = super::routing::delivery_freshness(conn, delivery)?;
    if correction || (delivery.declared && !current) {
        return Ok(None);
    }
    let deferred = delivery.declared
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_results r
             JOIN json_each(r.claim,'$.deferred') f ON f.value=?2 WHERE r.id=?1)",
            params![result, helper.id],
            |row| row.get::<_, bool>(0),
        )?;
    // The rule both engines share (review r9): the new core's emitter
    // classifies its results with the same function.
    use daimon_engine_flag::EventKind;
    match daimon_engine_flag::disposition([
        delivery.declared,
        delivery.covered.contains(&helper.id),
        delivery.completed,
        deferred,
    ]) {
        None => return Ok(None),
        Some(EventKind::Completed) => return Ok(current.then_some("completed")),
        Some(EventKind::Progress) => return Ok(Some("progress")),
        Some(EventKind::FinalUnconfirmed) => {}
    }
    // A native final item can inform its caller without claiming task completion.
    // Without a coverage claim it must match the helper's exact accepted turn.
    let exact = delivery.internal == Some(true)
        && helper.phase == crate::interaction::TransportPhase::Accepted
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_results
             WHERE id=?1 AND local_turn=?2 AND native_thread=?3 AND native_turn=?4
               AND length(trim(body))>0)",
            params![
                result,
                helper.local_turn,
                helper.native_thread,
                helper.native_turn
            ],
            |row| row.get::<_, bool>(0),
        )?;
    Ok(exact.then_some("final_unconfirmed"))
}

// An exact completed pin can qualify the same read without admitting a turn.
pub(super) fn pinned_portable_returns_ready_on(
    conn: &Connection,
    caller: SessionKey,
    human: i64,
    pinned_turn: i64,
    returns: &[String],
) -> Result<bool> {
    for id in returns {
        let Some(call) = session_requests_on(conn, caller, human, Some(id))?.pop() else {
            return Ok(false);
        };
        if portable_result_on(conn, &call, pinned_turn, "completed")?.is_none() {
            return Ok(false);
        }
    }
    Ok(!returns.is_empty())
}

fn portable_result_on(
    conn: &Connection,
    selected: &SessionRequest,
    current_local: i64,
    phase: &str,
) -> Result<Option<Value>> {
    if !matches!(selected.phase.as_str(), "requested" | "returned")
        || current_epoch(conn, selected.human)? != selected.epoch
    {
        return Ok(None);
    }
    let parent = instruction_on(conn, &selected.parent_instruction, selected.human)?;
    if parent.target != selected.caller
        || !(parent.phase == crate::interaction::TransportPhase::Accepted
            || (parent.phase == crate::interaction::TransportPhase::Uncertain
                && parent.native_input_accepted)
            || (parent.phase == crate::interaction::TransportPhase::Submitting
                && phase == "running"
                && parent.local_turn == Some(current_local)))
    {
        return Ok(None);
    }
    let bound: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns old JOIN turns live ON live.id=?1
            JOIN sessions s ON s.id=old.session_id
            JOIN conversation_entry_generations g ON g.session_id=s.id
            JOIN users h ON h.tg_user_id=s.creator_user_id
            JOIN interaction_session_requests request ON request.id=?8 AND request.human_id=h.tg_user_id
              AND request.caller_chat=s.chat_id AND request.caller_topic=s.thread_id
              AND request.parent_instruction=?7 AND request.target_instruction=?9
              AND request.phase IN ('requested','returned')
            WHERE old.id=?2 AND s.chat_id=?3 AND s.thread_id=?4 AND h.tg_user_id=?5
              AND h.allowed=1 AND old.from_user_id=?5 AND live.from_user_id=?5
              AND old.session_id=live.session_id AND old.execution_generation=g.generation
              AND live.execution_generation=g.generation AND live.status=?10
                  AND (?10='running' OR live.native_thread_id=old.native_thread_id)
              AND old.execution_harness='claude' AND live.execution_harness='claude'
              AND json_extract(old.execution_body,'$.beingRef')=json_extract(live.execution_body,'$.beingRef')
              AND json_extract(old.execution_body,'$.embodimentId')=json_extract(live.execution_body,'$.embodimentId')
              AND json_extract(old.execution_body,'$.incarnationId')=json_extract(live.execution_body,'$.incarnationId')
              AND old.native_thread_id=?6
              AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w WHERE w.parent_instruction=?7))",
        params![current_local, parent.local_turn, selected.caller.chat_id, selected.caller.thread_id,
            selected.human, selected.caller_native, selected.parent_instruction, selected.id, selected.target_instruction, phase],
        |row| row.get(0),
    )?;
    if !bound
        || coordination_root_with(conn, selected.human, &parent, current_return_parent_on)?
            .is_none()
    {
        return Ok(None);
    }
    let helper = instruction_on(conn, &selected.target_instruction, selected.human)?;
    let bound = current_bound_turn_on(conn, &helper)?;
    if !bound && !bound_turn_on(conn, &helper, true)? {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT d.doc,r.id,r.native_thread,r.native_turn,r.item_id FROM interaction_deliveries d
            JOIN interaction_results r ON r.id=d.result_id
            WHERE d.request_id=?1 AND d.human_id=?2
            ORDER BY json_extract(d.doc,'$.completed') DESC, d.rowid DESC LIMIT 16",
    )?;
    let mut rows = stmt.query(params![selected.target_instruction, selected.human])?;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let delivery: crate::interaction::Delivery = serde_json::from_str(&raw)?;
        let result: String = row.get(1)?;
        if !bound
            && !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM interaction_session_authors
             WHERE json_extract(doc,'$.kind')='session_result'
               AND json_extract(doc,'$.local_request')=?1
               AND json_extract(doc,'$.canonical_result')=?2)",
                params![selected.id, result],
                |row| row.get::<_, bool>(0),
            )?
        {
            continue;
        }
        if let Some(status) = result_status_on(conn, &delivery, &result, &helper)? {
            let text: String = delivery.body.chars().take(4000).collect();
            return Ok(Some(json!({
                "kind":"session_result",
                "result_id":result,
                "dependency_status":status,
                "topic":delivery.target,
                "native_thread":row.get::<_,String>(2)?,
                "native_turn":row.get::<_,String>(3)?,
                "item_id":row.get::<_,String>(4)?,
                "text_truncated":text.len()<delivery.body.len(),
                "text":text,
            })));
        }
    }
    Ok(None)
}

fn local_portable_route(
    config: Option<&crate::interaction::InteractionConfig>,
    target: SessionKey,
) -> Result<Option<crate::interaction::ForegroundAdmission<'_>>> {
    let route = config.and_then(|cfg| cfg.portable_route(target));
    anyhow::ensure!(
        route.is_none_or(|(engine, worker)| worker.supports_attributed_handoffs(engine)),
        "This portable harness does not support attributed session dependencies"
    );
    Ok(route.map(|(engine, worker)| (engine, &worker.transport.source, worker.agy_cli)))
}

impl Store {
    /// Withdraw every session-authored native goal set for this topic that has
    /// not crossed the native submission fence (queued or retained, never
    /// incorporated). A later complete, clear or pause, or the human's own
    /// /goal, supersedes it: delivering it afterwards would start a goal that
    /// is already over. Returns the withdrawn instructions.
    pub(crate) fn cancel_pending_claude_goal_sets(
        &self,
        target: SessionKey,
        human: i64,
    ) -> Result<Vec<String>> {
        let pending: Vec<String> = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let mut q = conn.prepare(
                "SELECT i.doc FROM interaction_instructions i
                 JOIN interaction_sources s ON s.id=i.input_id
                 WHERE s.human_id=?1 AND i.phase IN ('queued','retained_unsent')
                   AND json_extract(i.doc,'$.target.chat_id')=?2
                   AND COALESCE(json_extract(i.doc,'$.target.thread_id'),0)=?3
                   AND COALESCE(json_extract(i.doc,'$.native_input_accepted'),0)=0",
            )?;
            let docs = q
                .query_map(params![human, target.chat_id, target.thread_id], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut ids = Vec::new();
            for doc in docs {
                let Ok(instruction) = serde_json::from_str::<Instruction>(&doc) else {
                    continue;
                };
                let text = instruction.text.trim();
                let sets_goal = crate::interaction::native_claude_goal(text)
                    && !crate::interaction::native_claude_goal_control(text)
                    && !["/goal pause", "/goal resume", "/goal status"]
                        .iter()
                        .any(|c| text.eq_ignore_ascii_case(c));
                if sets_goal
                    && author_on(&conn, &instruction.input_id)?.is_some_and(|author| {
                        author["kind"] == "session_request" && author["claude_goal"] == true
                    })
                {
                    ids.push(instruction.id);
                }
            }
            ids
        };
        let mut withdrawn = Vec::new();
        for id in pending {
            if self.interaction_cancel_unsent(&id, human)? {
                withdrawn.push(id);
            }
        }
        Ok(withdrawn)
    }
}

pub(super) fn author_on(conn: &Connection, input: &str) -> Result<Option<Value>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT doc FROM interaction_session_authors WHERE input_id=?",
            [input],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}

/// The direct human original a returned dependency answers when its caller
/// yielded with a saved continuation for that original. The handoff promised
/// the result back to that original, so the caller's follow-up answer is the
/// promised delivery to the human, not return-only narration. Progress
/// returns, returns without a continuation and session-authored parents
/// (session-to-session work with no human original) stay internal.
pub(super) fn continuation_parent_on(
    conn: &Connection,
    input: &Instruction,
    human: i64,
) -> Result<Option<String>> {
    let Some(author) = author_on(conn, &input.input_id)? else {
        return Ok(None);
    };
    if author["kind"] != "session_result" || author.get("dependency_status").is_some() {
        return Ok(None);
    }
    let (Some(request), Some(parent)) = (
        author["local_request"].as_str(),
        author["parent_instruction"].as_str(),
    ) else {
        return Ok(None);
    };
    let saved: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_session_requests c
         JOIN interaction_instructions p ON p.id=c.parent_instruction AND p.phase='accepted'
         JOIN interaction_sources s ON s.id=p.input_id AND s.human_id=c.human_id
         WHERE c.id=?1 AND c.human_id=?2 AND c.parent_instruction=?3 AND c.phase='returned'
           AND json_extract(c.doc,'$.return_instruction')=?4
           AND json_type(c.doc,'$.continuation')='text'
           AND json_type(s.doc,'$.tribu_source') IS NOT 'object'
           AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=p.input_id))",
        params![request, human, parent, input.id],
        |row| row.get(0),
    )?;
    Ok(saved.then(|| parent.to_owned()))
}

pub(super) fn interview_target_allowed_on(
    conn: &Connection,
    human: i64,
    caller_session: i64,
    target: SessionKey,
) -> Result<bool> {
    let protected:bool=conn.query_row("SELECT EXISTS(
        SELECT 1 FROM interaction_enrollments e JOIN interaction_creations c ON c.id=e.creation_id
        JOIN json_each(c.doc,'$.context.sources') source
        WHERE e.session_id=?1 AND e.human_id=?2 AND json_extract(c.doc,'$.context.purpose')='interview'
        AND json_extract(source.value,'$.source_session')=(SELECT id FROM sessions WHERE chat_id=?3 AND thread_id=?4))",
        params![caller_session,human,target.chat_id,target.thread_id],|r|r.get(0))?;
    Ok(!protected)
}

pub(super) fn instruction_on(conn: &Connection, id: &str, human: i64) -> Result<Instruction> {
    let (raw,phase):(String,String)=conn.query_row("SELECT i.doc,i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=?1 AND s.human_id=?2",params![id,human],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let mut i: Instruction = serde_json::from_str(&raw)?;
    i.phase = phase.as_str().try_into()?;
    Ok(i)
}

fn current_epoch(conn: &Connection, human: i64) -> Result<String> {
    Ok(conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?",
            [format!("stop_admission_epoch:{human}")],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "initial".into()))
}

pub(super) fn later_result_source_on(
    conn: &Connection,
    human: i64,
    local: i64,
    native: &str,
    request: &str,
    coverage: &crate::interaction::Coverage,
) -> Result<Option<Instruction>> {
    // A declaration selects one still-open dependency. Find the original
    // accepted helper input, never derive authority from the result text alone.
    let original: Option<String> = conn
        .query_row(
            "SELECT i.id FROM interaction_session_requests c
             JOIN interaction_request_links l ON l.instruction_id=c.target_instruction
             JOIN interaction_instructions i ON i.id=l.instruction_id
             JOIN turns later ON later.id=?2 AND later.session_id=i.session_id
             JOIN turns prior ON prior.id=json_extract(i.doc,'$.local_turn')
             JOIN conversation_entry_generations generation ON generation.session_id=later.session_id
             WHERE c.human_id=?1 AND c.phase='requested' AND l.request_id=?4
               AND i.phase='accepted' AND prior.id<later.id AND prior.status='completed'
               AND prior.session_id=later.session_id AND prior.from_user_id=?1
               AND later.from_user_id=?1 AND later.native_thread_id=?3
               AND later.execution_generation=generation.generation
               AND prior.execution_generation=later.execution_generation
               AND prior.execution_harness=later.execution_harness
               AND json_extract(i.doc,'$.native_thread')=?3
               AND (later.execution_harness='codex' OR (
                   prior.execution_native_scope=later.execution_native_scope
                   AND json_extract(prior.execution_body,'$.beingRef')=json_extract(later.execution_body,'$.beingRef')
                   AND json_extract(prior.execution_body,'$.embodimentId')=json_extract(later.execution_body,'$.embodimentId')
                   AND json_extract(prior.execution_body,'$.incarnationId')=json_extract(later.execution_body,'$.incarnationId')
               ))
               AND NOT EXISTS (
                   SELECT 1 FROM interaction_session_withdrawals w
                   WHERE w.parent_instruction=c.parent_instruction
               )",
            params![human, local, native, request],
            |row| row.get(0),
        )
        .optional()?;
    let Some(id) = original else { return Ok(None) };
    let completed = coverage
        .completed
        .iter()
        .any(|completed| completed == request);
    if !coverage.covered.contains(&id) || completed == coverage.deferred.contains(&id) {
        return Ok(None);
    }
    let input = instruction_on(conn, &id, human)?;
    let portable = input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable());
    let (current, correction) = super::routing::freshness(conn, request, &coverage.covered, true)?;
    if !current
        || correction
        || input.admission_epoch.as_deref() != Some(current_epoch(conn, human)?.as_str())
        || !super::interaction::target_execution_matches_on(
            conn,
            &input,
            (!portable).then_some(native),
        )?
        || super::stopping::fenced_on(conn, input.target)?
        || super::maintenance_writer_held_on(conn, input.target)?
    {
        return Ok(None);
    }
    Ok(Some(input))
}

fn save_epoch(conn: &Connection, i: &mut Instruction, epoch: &str) -> Result<()> {
    i.admission_epoch = Some(epoch.to_owned());
    conn.execute(
        "UPDATE interaction_instructions SET doc=?2 WHERE id=?1",
        params![i.id, serde_json::to_string(i)?],
    )?;
    Ok(())
}

pub(super) fn session_input_allowed_on(conn: &Connection, id: &str, human: i64) -> Result<bool> {
    let i = instruction_on(conn, id, human)?;
    let Some(author) = author_on(conn, &i.input_id)? else {
        return Ok(true);
    };
    if author["kind"] == "quota_recovery" {
        return super::routed_portable::quota_continuation_allowed_on(conn, &i, &author);
    }
    if author["kind"] == "workflow_step" {
        return super::workflows::input_allowed_on(conn, &author, &i);
    }
    if author["kind"] == "goal_continuation" {
        return super::gateway_goals::continuation_allowed_on(conn, &i, &author);
    }
    if author["kind"] == super::late_originals::LATE_AUTHOR {
        return super::late_originals::late_packet_allowed_on(conn, &i, &author);
    }
    if author["kind"] == "rollout_continuation" {
        return super::rollout_continuation::continuation_allowed_on(conn, &i, &author);
    }
    // A retained external return (core M4): current while its admission
    // epoch is (a Stop retires it like any input).
    if author["kind"] == "attention_return" {
        let epoch = current_epoch(conn, human)?;
        return Ok(i.admission_epoch.as_deref().is_none_or(|e| e == epoch));
    }
    let call = author["local_request"]
        .as_str()
        .context("Missing local request provenance")?;
    let phase: Option<String> = conn
        .query_row(
            "SELECT phase FROM interaction_session_requests WHERE id=?1 AND human_id=?2",
            params![call, human],
            |r| r.get(0),
        )
        .optional()?;
    if author["kind"] == "session_request" && phase.as_deref() == Some("requested") {
        let (parent, hold, selected): (String, Option<String>, String) = conn.query_row(
            "SELECT parent_instruction,json_extract(doc,'$.hold.phase'),target_instruction
             FROM interaction_session_requests WHERE id=?1 AND human_id=?2",
            params![call, human],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if selected != id || hold.as_deref().is_some_and(|phase| phase != "released") {
            return Ok(false);
        }
        let parent = instruction_on(conn, &parent, human)?;
        return if author["claude_goal"] == true {
            Ok(claude_goal_parent_on(conn, human, &parent, i.target)? || goal_root_on(conn, &i)?)
        } else {
            Ok(coordination_root_on(conn, human, &parent)?.is_some())
        };
    }
    if author["kind"] == "session_result" && author["cross_engine_event"].is_string() {
        // The return of a cross-session event (review r9): its helper ran on
        // the other engine, so only the request and the caller's parent are
        // this store's to check. A progress or an unconfirmed final runs
        // while the request is requested; a completion as its return.
        let raw: String = conn.query_row(
            "SELECT doc FROM interaction_session_requests WHERE id=?1 AND human_id=?2",
            params![call, human],
            |row| row.get(0),
        )?;
        let request: SessionRequest = serde_json::from_str(&raw)?;
        // A return the ledger admitted before the request was withdrawn
        // (cross-check item 5) runs once the stop has released, as on the
        // new core; the request itself stays withdrawn.
        let released = author["ledger_admitted"] == true && phase.as_deref() == Some("withdrawn");
        let current = released
            || if author["dependency_status"] == "progress" {
                phase.as_deref() == Some("requested")
            } else {
                phase.as_deref() == Some("returned")
                    && request.return_instruction.as_deref() == Some(i.id.as_str())
            };
        let parent = instruction_on(conn, &request.parent_instruction, human)?;
        return Ok(current
            && (parent.target_execution.is_none() || current_return_parent_on(conn, &parent)?));
    }
    if author["kind"] == "session_result"
        && matches!(
            author["result_origin"].as_str(),
            Some("gateway_hold" | "gateway_quota")
        )
    {
        let Some(raw): Option<String> = conn
            .query_row(
                "SELECT doc FROM interaction_session_requests
             WHERE id=?1 AND human_id=?2 AND phase='returned'",
                params![call, human],
                |row| row.get(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        let hold: SessionRequest = serde_json::from_str(&raw)?;
        return holds::return_allowed_on(conn, &hold, &i, &author);
    }
    let progress = author["dependency_status"] == "progress";
    if author["kind"] != "session_result"
        || phase.as_deref() != Some(if progress { "requested" } else { "returned" })
    {
        return Ok(false);
    }
    let raw: String = conn.query_row(
        "SELECT doc FROM interaction_session_requests WHERE id=?1 AND human_id=?2",
        params![call, human],
        |row| row.get(0),
    )?;
    let request: SessionRequest = serde_json::from_str(&raw)?;
    if progress {
        let result = author["canonical_result"]
            .as_str()
            .context("Missing progress result")?;
        let event = progress_event(&request.id, result);
        let selected: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_sources x JOIN interaction_deliveries d
              ON d.human_id=x.human_id WHERE x.id=?1 AND x.event_id=?2
              AND x.channel='local-session-result' AND d.request_id=?3 AND d.result_id=?4)",
            params![i.input_id, event, request.target_instruction, result],
            |row| row.get(0),
        )?;
        if !selected {
            return Ok(false);
        }
    } else if request.return_instruction.as_deref() != Some(i.id.as_str()) {
        return Ok(false);
    }
    for id in [&request.parent_instruction, &request.target_instruction] {
        let execution = instruction_on(conn, id, human)?;
        if execution.target_execution.is_some() && !current_return_parent_on(conn, &execution)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A running goal turn carries its paired human's authority to the end. Its
/// chain was verified at admission (a paired `goal` set or a Gateway goal
/// round); later expiry of that chain's turns must not orphan the goal.
/// Nicolás, 2026-11-30: goals without limitations.
pub(super) fn goal_root_on(conn: &Connection, i: &Instruction) -> Result<bool> {
    let Some(author) = author_on(conn, &i.input_id)? else {
        return Ok(false);
    };
    let claude_goal = author["kind"] == "session_request" && author["claude_goal"] == true;
    let continuation = author["kind"] == "goal_continuation";
    if !(claude_goal || continuation)
        || author["authorized_human"].as_i64() != Some(i.human_id)
        || i.phase != crate::interaction::TransportPhase::Submitting
    {
        return Ok(false);
    }
    if continuation && !super::gateway_goals::continuation_allowed_on(conn, i, &author)? {
        return Ok(false);
    }
    if claude_goal {
        let admitted: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_session_requests
             WHERE id=?1 AND human_id=?2 AND target_instruction=?3 AND phase='requested')",
            params![author["local_request"].as_str(), i.human_id, i.id],
            |r| r.get(0),
        )?;
        if !admitted {
            return Ok(false);
        }
    }
    let running: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND status='running')",
        params![i.local_turn, i.target_session],
        |r| r.get(0),
    )?;
    Ok(running && current_bound_turn_on(conn, i)?)
}

pub(super) fn current_bound_turn_on(conn: &Connection, instruction: &Instruction) -> Result<bool> {
    bound_turn_on(conn, instruction, false)
}

/// The original remains selectable after a failed answer only when its direct
/// input receipt has already been verified independently by the owner path.
pub(super) fn bound_accepted_original_turn_on(
    conn: &Connection,
    instruction: &Instruction,
) -> Result<bool> {
    Ok(
        instruction.phase == crate::interaction::TransportPhase::Accepted
            && bound_turn_on(conn, instruction, true)?,
    )
}

fn bound_turn_on(
    conn: &Connection,
    instruction: &Instruction,
    include_failed: bool,
) -> Result<bool> {
    // A portable-only topic may still be marked fresh for Codex. Its actual
    // native receipt and current generation establish the portable binding.
    let portable = instruction
        .target_execution
        .as_ref()
        .filter(|binding| binding.harness.is_portable() && instruction.native_input_accepted)
        .map(|binding| binding.harness.name());
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns t
            JOIN sessions s ON s.id=t.session_id
            JOIN conversation_entry_generations g ON g.session_id=s.id
            WHERE t.id=?1 AND t.session_id=?2 AND t.native_thread_id=?3
              AND t.execution_generation=g.generation
              AND (s.force_fresh_thread=0 OR t.execution_harness=?4)
              AND (t.status IN ('running','completed') OR (?5 AND t.status='failed')))",
        params![
            instruction.local_turn,
            instruction.target_session,
            instruction.native_thread,
            portable,
            include_failed
        ],
        |row| row.get(0),
    )? && super::interaction::target_execution_allowed_on(conn, instruction)?)
}

// A disconnected collector can fail locally after observing both the exact
// original and its final native item. These receipts authorize returning
// existing evidence only. They do not reopen the original for new work.
fn current_return_parent_on(conn: &Connection, instruction: &Instruction) -> Result<bool> {
    if current_bound_turn_on(conn, instruction)?
        || general_claude_bound_parent_on(conn, instruction)?
    {
        return Ok(true);
    }
    if instruction.phase != crate::interaction::TransportPhase::Accepted {
        return Ok(false);
    }
    let retained = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_direct_parents direct
            JOIN interaction_instructions i ON i.id=direct.instruction
            JOIN interaction_sources x ON x.id=i.input_id AND x.channel LIKE 'telegram:%'
            JOIN incoming_updates u ON u.update_id=x.update_id AND u.turn_id=?2
            JOIN native_input_receipts r ON r.update_id=u.update_id
            JOIN turns t ON t.id=u.turn_id AND t.session_id=i.session_id
            JOIN sessions s ON s.id=t.session_id AND s.codex_thread_id=t.native_thread_id
            JOIN conversation_entry_generations g ON g.session_id=s.id
            JOIN users h ON h.tg_user_id=s.creator_user_id
            JOIN interaction_native_messages m ON m.local_turn=t.id
               AND m.native_thread=r.native_thread AND m.native_turn=r.native_turn
               AND m.phase='final_answer' AND length(trim(m.text))>0
            WHERE i.id=?1 AND i.phase='accepted' AND u.status='undetermined'
              AND r.native_thread=?3 AND r.native_turn=?4 AND t.native_thread_id=r.native_thread
              AND t.execution_harness='codex' AND t.status='failed'
              AND t.execution_generation=g.generation AND s.force_fresh_thread=0
              AND s.creator_user_id=?5 AND t.from_user_id=?5 AND x.human_id=?5 AND h.allowed=1
              AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w
                              WHERE w.parent_instruction=i.id))",
        params![
            instruction.id,
            instruction.local_turn,
            instruction.native_thread,
            instruction.native_turn,
            instruction.human_id
        ],
        |row| row.get(0),
    )?;
    Ok(retained && super::interaction::target_execution_allowed_on(conn, instruction)?)
}

/// The Claude-served general's own original: the direct parent its Claude
/// turn accepted (`general_claude_direct_parent`). The instruction keeps the
/// general's retained binding anchor while the turn runs on Claude's native
/// session, so the ordinary bound-turn comparison cannot see it.
fn general_claude_bound_parent_on(conn: &Connection, instruction: &Instruction) -> Result<bool> {
    if instruction.phase != crate::interaction::TransportPhase::Accepted {
        return Ok(false);
    }
    let held: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_direct_parents d
            JOIN turns t ON t.id=?2 AND t.session_id=?3
            JOIN sessions s ON s.id=t.session_id
            JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
            JOIN conversation_entry_generations g ON g.session_id=s.id
            WHERE d.instruction=?1 AND s.codex_thread_id=?4 AND s.force_fresh_thread=0
              AND s.creator_user_id=?5 AND t.from_user_id=?5
              AND t.execution_generation=g.generation AND t.native_thread_id IS NOT NULL
              AND t.execution_harness='claude' AND t.status IN ('running','completed'))",
        params![
            instruction.id,
            instruction.local_turn,
            instruction.target_session,
            instruction.native_thread,
            instruction.human_id
        ],
        |row| row.get(0),
    )?;
    Ok(held && super::interaction::target_execution_allowed_on(conn, instruction)?)
}

type RelayedTelegramOriginal = (SourceInput, crate::telegram::Message, Value);

/// Resolve the exact direct human original behind one pending, accepted first hop.
pub(super) fn relayed_telegram_original_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    expected_origin: Option<SessionKey>,
    reference: &InputReference,
) -> Result<Option<RelayedTelegramOriginal>> {
    let Some(update) = reference.update() else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT r.id,p.id,i.id,x.channel
         FROM interaction_instructions p
         JOIN interaction_sources x ON x.id=p.input_id
         JOIN interaction_session_requests r ON r.parent_instruction=p.id AND r.human_id=x.human_id
         JOIN interaction_instructions i ON i.id=r.target_instruction
         JOIN interaction_session_authors a ON a.input_id=i.input_id
         JOIN sessions e ON e.id=i.session_id
         WHERE x.update_id=?1 AND x.human_id=?2 AND x.channel LIKE 'telegram:%'
           AND x.origin_chat=?3 AND NOT (x.origin_chat=?5 AND x.origin_thread=?6)
           AND (?4 IS NULL OR x.origin_thread=?4)
           AND r.caller_chat=x.origin_chat AND r.caller_topic=x.origin_thread
           AND e.chat_id=?5 AND e.thread_id=?6 AND e.creator_user_id=?2
           AND (
             (EXISTS(SELECT 1 FROM interaction_direct_parents direct WHERE direct.instruction=p.id)
               AND EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=x.update_id
                   AND n.native_thread=json_extract(p.doc,'$.native_thread')
                   AND n.native_turn=json_extract(p.doc,'$.native_turn')))
             OR (json_extract(p.doc,'$.native_input_accepted')=1
               AND json_extract(p.doc,'$.target_execution.harness') IN ('claude','antigravity','qwen','minimax','muse','goose')
               AND NOT EXISTS(SELECT 1 FROM interaction_session_authors actor WHERE actor.input_id=p.input_id))
           )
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
                expected_origin.map_or(entry.chat_id, |origin| origin.chat_id),
                expected_origin.map(|origin| origin.thread_id),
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
    if expected_origin.map_or(original.target.chat_id != entry.chat_id, |origin| {
        original.target != origin
    }) || relay.target != entry
        || original.admission_epoch != relay.admission_epoch
        || super::stopping::fenced_on(conn, original.target)?
        || super::stopping::fenced_on(conn, entry)?
        || super::maintenance_writer_held_on(conn, original.target)?
        || super::maintenance_writer_held_on(conn, entry)?
        || !super::session_requests::current_bound_turn_on(conn, &original)?
        || !super::session_requests::current_bound_turn_on(conn, &relay)?
    {
        return Ok(None);
    }
    let portable = original
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable());
    let (source, message) = if portable {
        let source = super::routing::source_on(conn, &original.id, human)?;
        if source.update_id != Some(update)
            || source.channel != *channel
            || source.origin.chat_id != original.target.chat_id
            || source.origin.thread_id != original.target.thread_id
            || !paired_original_on(conn, &original, &source)?
            || original.admission_epoch.as_deref()
                != Some(super::stopping::admission_epoch_on(conn, original.target)?.as_str())
        {
            return Ok(None);
        }
        let (raw, group): (String, Option<String>) = conn.query_row(
            "SELECT payload_json,media_group_id FROM incoming_updates WHERE update_id=?1",
            [update],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let message = crate::telegram::Update::from_journal(&raw, group)?
            .message
            .context("Relay original is not a Telegram message")?;
        (source, message)
    } else {
        let (source, message) = super::dialogue::original_owned_on(
            conn,
            original.target,
            human,
            original
                .native_thread
                .as_deref()
                .context("Relay original native binding missing")?,
            reference,
            channel,
            false,
        )?;
        (
            source,
            message.context("Relay original is not a Telegram message")?,
        )
    };
    if message
        .from
        .as_ref()
        .is_none_or(|u| u.is_bot || u.id != human)
        || author_on(conn, &relay.input_id)?
            .is_none_or(|author| author["human_parent"]["origin"] != json!(source.origin))
    {
        anyhow::bail!("Actual human input required");
    }
    Ok(Some((
        source,
        message,
        json!({"request":request,"parent":parent,"received":received}),
    )))
}

pub(super) fn controller_parent_eligible_on(
    conn: &Connection,
    human: i64,
    parent: &Instruction,
) -> Result<bool> {
    let Some(author) = author_on(conn, &parent.input_id)? else {
        return Ok(true);
    };
    if goal_root_on(conn, parent)? || general_delivery_root_on(conn, parent, &author)? {
        return Ok(true);
    }
    if author["kind"] == "session_result" {
        return paired_result_parent_on(conn, parent);
    }
    if author["kind"] == "goal_continuation" {
        return super::gateway_goals::continuation_allowed_on(conn, parent, &author);
    }
    if author["kind"] == super::late_originals::LATE_AUTHOR {
        return super::late_originals::late_packet_allowed_on(conn, parent, &author);
    }
    if author["kind"] == "rollout_continuation" {
        return super::rollout_continuation::continuation_allowed_on(conn, parent, &author);
    }
    if author["kind"] == "quota_recovery" {
        // Permit retained-result reads without making a recovery a coordination root.
        return Ok(human == parent.human_id
            && parent.native_thread.is_some()
            && author["pinned_native_session"].as_str() == parent.native_thread.as_deref()
            && super::routed_portable::quota_continuation_allowed_on(conn, parent, &author)?);
    }
    Ok(coordination_root_on(conn, human, parent)?.is_some()
        && paired_request_parent_on(conn, parent)?)
}

/// The source channel of a duty delivery retained as the coordination parent
/// of the Claude-served general's delivery turn.
pub(crate) const GENERAL_DELIVERY_CHANNEL: &str = "local-general-delivery";
/// The author kind of that parent: Gateway delivered it to the general; the
/// paired human did not write it.
const GENERAL_DELIVERY_AUTHOR: &str = "general_delivery";

/// Retain the duty delivery a running Claude turn of the general carries as
/// that turn's accepted coordination parent, once per delivery attempt. A
/// Codex general coordinates from such a turn through the return it holds; a
/// Claude general's turn holds the delivery itself, so a heartbeat batch (or
/// any other duty) can ask another topic with the general's own text, attach
/// context and receive the result, attributed to Gateway and never to the
/// human. Only the exact running delivery turn `local` selects it.
fn general_delivery_parent_on(
    tx: &Connection,
    delivery: &super::general_deliveries::GeneralDeliveryRecord,
    caller: SessionKey,
    local: i64,
    original: &str,
    instance: &str,
) -> Result<Option<Instruction>> {
    use crate::interaction::TransportPhase;

    let human = delivery.human;
    if delivery.local_turn != Some(local)
        || delivery.body.trim().is_empty()
        || super::stopping::fenced_on(tx, caller)?
        || super::maintenance_writer_held_on(tx, caller)?
    {
        return Ok(None);
    }
    let source = SourceInput {
        telegram_files: vec![],
        telegram_album_members: Vec::new(),
        tribu_source: None,
        transcription: None,
        channel: GENERAL_DELIVERY_CHANNEL.into(),
        event_id: delivery.input_id.clone(),
        update_id: None,
        human_id: human,
        target_sessions: vec![],
        origin: crate::interaction::ReturnRoute {
            chat_id: caller.chat_id,
            thread_id: caller.thread_id,
            message_id: None,
        },
        text: delivery.body.clone(),
    };
    let (mut parent, fresh) = crate::store::PORTABLE_ORIGINAL_TURN
        .sync_scope(Some(local), || {
            super::interaction::retain_direct_parent_on(tx, &source, caller, instance)
        })?;
    if fresh {
        let epoch = current_epoch(tx, human)?;
        parent.phase = TransportPhase::Accepted;
        parent.local_turn = Some(local);
        parent.native_turn = Some(original.into());
        save_epoch(tx, &mut parent, &epoch)?;
        tx.execute(
            "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
            [&parent.id],
        )?;
        tx.execute(
            "INSERT INTO interaction_direct_parents VALUES(?1)",
            [&parent.id],
        )?;
        let author = serde_json::json!({"kind":GENERAL_DELIVERY_AUTHOR,"authorized_human":human,
            "delivery":delivery.id,"delivery_kind":delivery.kind,"local_turn":local});
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![parent.input_id, author.to_string()],
        )?;
    } else if parent.local_turn != Some(local) || parent.native_turn.as_deref() != Some(original) {
        return Ok(None);
    }
    Ok(Some(parent))
}

/// A retained delivery parent is a coordination root of the paired human's
/// general, as its direct human original is: it was admitted in the human's
/// current admission generation for the general's own delivery turn.
fn general_delivery_root_on(
    conn: &Connection,
    parent: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != GENERAL_DELIVERY_AUTHOR
        || author["authorized_human"].as_i64() != Some(parent.human_id)
        || author["local_turn"].as_i64().is_none()
        || author["local_turn"].as_i64() != parent.local_turn
    {
        return Ok(false);
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_direct_parents WHERE instruction=?1)",
        [&parent.id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

/// The delivery parent of the exact running delivery turn that retained it.
fn general_delivery_owned_on(
    conn: &Connection,
    parent: &Instruction,
    caller: SessionKey,
    human: i64,
    native: &str,
    instance: &str,
) -> Result<bool> {
    let Some(local) = parent.local_turn else {
        return Ok(false);
    };
    let Some(author) = author_on(conn, &parent.input_id)? else {
        return Ok(false);
    };
    let bound: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
            WHERE s.id=?1 AND s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4
              AND u.allowed=1 AND s.codex_thread_id=?5)",
        params![
            parent.target_session,
            caller.chat_id,
            caller.thread_id,
            human,
            native
        ],
        |row| row.get(0),
    )?;
    Ok(bound
        && general_delivery_root_on(conn, parent, &author)?
        && super::general_deliveries::general_delivery_controller_record_on(
            conn, local, caller, human, instance,
        )?
        .is_some_and(|delivery| author["delivery"] == delivery.id.as_str()))
}

/// The current human original of a Claude-served general's own turn, retained
/// as that turn's accepted direct parent. Its receipts stay on the general's
/// binding identity; only the exact running portable turn that committed this
/// original to its native session owns it. A Codex turn never matches here.
fn general_claude_parent_on(
    conn: &Connection,
    parent: &Instruction,
    caller: SessionKey,
    human: i64,
    native: &str,
    turn: &str,
    instance: &str,
) -> Result<bool> {
    let Some(local) = parent.local_turn else {
        return Ok(false);
    };
    let direct: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_direct_parents d
            JOIN sessions s ON s.id=?2 JOIN users u ON u.tg_user_id=s.creator_user_id
            WHERE d.instruction=?1 AND s.chat_id=?3 AND s.thread_id=?4
              AND s.creator_user_id=?5 AND u.allowed=1 AND s.codex_thread_id=?6)",
        params![
            parent.id,
            parent.target_session,
            caller.chat_id,
            caller.thread_id,
            human,
            native
        ],
        |row| row.get(0),
    )?;
    if !direct
        || super::general_deliveries::general_delivery_controller_on(
            conn, local, caller, human, instance,
        )?
        .is_some()
    {
        return Ok(false);
    }
    Ok(super::conversation_inputs::portable_controller_input_on(
        conn, local, caller, human, instance,
    )
    .is_ok_and(|input| input.id == turn && input.session == parent.target_session))
}

/// The source channel of the parent a request of a conversation of the new
/// engine stands on when no message of the human is behind it.
pub(crate) const NEW_ENGINE_CHANNEL: &str = "new-engine-conversation";
/// The author kind of that parent: the conversation itself asks.
const NEW_ENGINE_AUTHOR: &str = "new_engine_conversation";

/// A parent retained for the requests of a conversation the new engine owns
/// ([`Store::new_engine_parent`]): the human's message its turn serves, or the
/// conversation itself. A request on it lets its target work with the access
/// the target's own topic has, as the handoff of a goal round does, whatever
/// opened the asking turn (as in the core, no human authority is needed
/// to consult). It never makes the request the human's: the request's author
/// stays the asking session. Only this store's own record says so, never
/// anything the request carries.
fn new_engine_parent_on(conn: &Connection, parent: &Instruction) -> Result<bool> {
    let new = Some(crate::engine_flag::NEW_ENGINE);
    if parent.phase != crate::interaction::TransportPhase::Accepted
        || parent.native_thread.as_deref() != new
        || parent.native_turn.as_deref() != new
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_direct_parents WHERE instruction=?1)",
        [&parent.id],
        |row| row.get(0),
    )?)
}

// One local helper may coordinate onward under its original human instruction.
fn coordination_root_on(
    conn: &Connection,
    human: i64,
    parent: &Instruction,
) -> Result<Option<Instruction>> {
    coordination_root_with(conn, human, parent, |conn, root| {
        Ok(current_bound_turn_on(conn, root)? || general_claude_bound_parent_on(conn, root)?)
    })
}

fn coordination_root_with(
    conn: &Connection,
    human: i64,
    parent: &Instruction,
    root_allowed: fn(&Connection, &Instruction) -> Result<bool>,
) -> Result<Option<Instruction>> {
    let Some(author) = author_on(conn, &parent.input_id)? else {
        return Ok(Some(parent.clone()));
    };
    if goal_root_on(conn, parent)?
        || general_delivery_root_on(conn, parent, &author)?
        || new_engine_parent_on(conn, parent)?
    {
        return Ok(Some(parent.clone()));
    }
    if author["kind"] != "session_request" {
        return Ok(None);
    }
    let root: Option<String> = conn
        .query_row(
            "SELECT parent_instruction FROM interaction_session_requests
         WHERE target_instruction=?1 AND human_id=?2 AND phase='requested'
         AND NOT EXISTS (SELECT 1 FROM interaction_session_withdrawals
                         WHERE parent_instruction=interaction_session_requests.parent_instruction)",
            params![parent.id, human],
            |r| r.get(0),
        )
        .optional()?;
    let Some(root) = root else { return Ok(None) };
    let root = instruction_on(conn, &root, human)?;
    Ok((author_on(conn, &root.input_id)?.is_none()
        && root.admission_epoch == parent.admission_epoch
        && root_allowed(conn, &root)?
        && current_bound_turn_on(conn, parent)?)
    .then_some(root))
}

// Paired tools can be inherited only from the retained human source.
pub(super) fn paired_request_parent_on(conn: &Connection, child: &Instruction) -> Result<bool> {
    let human = child.human_id;
    let parent: Option<String> = conn
        .query_row(
            "SELECT parent_instruction FROM interaction_session_requests
         WHERE target_instruction=?1 AND human_id=?2 AND phase='requested'
         AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals
                        WHERE parent_instruction=interaction_session_requests.parent_instruction)",
            params![child.id, human],
            |row| row.get(0),
        )
        .optional()?;
    let Some(parent) = parent else {
        return Ok(false);
    };
    let immediate = instruction_on(conn, &parent, human)?;
    if author_on(conn, &child.input_id)?.is_some_and(|author| author["claude_goal"] == true) {
        return claude_goal_parent_on(conn, human, &immediate, child.target);
    }
    if goal_round_parent_on(conn, &immediate, child)?
        || (new_engine_parent_on(conn, &immediate)?
            && immediate.admission_epoch == child.admission_epoch)
    {
        return Ok(true);
    }
    let Some(parent) = coordination_root_on(conn, human, &immediate)? else {
        return Ok(false);
    };
    paired_source_on(conn, &parent, child)
}

/// A Gateway goal round (a continuation or a native goal re-arm) runs with
/// the paired host access of its own topic. A handoff it requested inherits
/// that access, and nothing more, while the same goal is still the current
/// one for the same paired human in the same admission epoch: clearing,
/// pausing or replacing the goal, or a Stop, revokes it. Creating a request
/// still needs the goal's running turn.
fn goal_round_parent_on(
    conn: &Connection,
    parent: &Instruction,
    child: &Instruction,
) -> Result<bool> {
    let Some(author) = author_on(conn, &parent.input_id)? else {
        return Ok(false);
    };
    Ok(author["kind"] == "goal_continuation"
        && author["authorized_human"].as_i64() == Some(child.human_id)
        && parent.human_id == child.human_id
        && parent.admission_epoch.is_some()
        && parent.admission_epoch == child.admission_epoch
        && super::routing::source_on(conn, &parent.id, parent.human_id)?.channel
            == super::gateway_goals::GOAL_CHANNEL
        && super::gateway_goals::continuation_allowed_on(conn, parent, &author)?)
}

fn claude_goal_parent_on(
    conn: &Connection,
    human: i64,
    parent: &Instruction,
    target: SessionKey,
) -> Result<bool> {
    // A session changes its own goal under its current turn, whatever
    // started that turn: no human needs to type /goal for it.
    if parent.target == target || goal_root_on(conn, parent)? {
        return Ok(true);
    }
    if author_on(conn, &parent.input_id)?.is_some_and(|author| author["kind"] == "session_result") {
        let _ = target;
        return paired_result_parent_on(conn, parent);
    }
    let Some(root) = coordination_root_on(conn, human, parent)? else {
        return Ok(false);
    };
    paired_source_on(conn, &root, parent)
}

pub(super) fn paired_result_parent_on(conn: &Connection, child: &Instruction) -> Result<bool> {
    if !session_input_allowed_on(conn, &child.id, child.human_id)? {
        return Ok(false);
    }
    let author = author_on(conn, &child.input_id)?.context("Missing result provenance")?;
    let parent: Option<String> = conn
        .query_row(
            "SELECT parent_instruction FROM interaction_session_requests WHERE human_id=?1 AND id=?2",
            params![child.human_id, author["local_request"].as_str()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(parent) = parent else {
        return Ok(false);
    };
    let parent = instruction_on(conn, &parent, child.human_id)?;
    if parent.target != child.target
        || !parent.target_execution.as_ref().is_some_and(|selection| {
            use crate::execution::Harness;
            matches!(
                selection.harness,
                Harness::Claude | Harness::Antigravity | Harness::Qwen | Harness::MiniMax
            ) && child.target_execution.as_ref() == Some(selection)
        })
    {
        return Ok(false);
    }
    if goal_round_parent_on(conn, &parent, child)? {
        return Ok(true);
    }
    let Some(root) = coordination_root_on(conn, child.human_id, &parent)? else {
        return Ok(false);
    };
    paired_source_on(conn, &root, child)
}

fn paired_source_on(conn: &Connection, parent: &Instruction, child: &Instruction) -> Result<bool> {
    if parent.admission_epoch != child.admission_epoch {
        return Ok(false);
    }
    let human = child.human_id;
    let source = super::routing::source_on(conn, &parent.id, human)?;
    paired_original_on(conn, parent, &source)
}

fn paired_original_on(
    conn: &Connection,
    parent: &Instruction,
    source: &SourceInput,
) -> Result<bool> {
    if source.channel == "conversation" {
        let original =
            super::conversation_inputs::read_on(conn, &source.event_id, parent.human_id)?;
        return Ok(original.paired_actor
            && original.tribu_source.is_none()
            && source.tribu_source.is_none()
            && super::conversation_inputs::eligible_binding_on(conn, &original).is_ok());
    }
    if source.channel.starts_with("telegram:") {
        return Ok(super::routed_portable::telegram_original_epoch_for_parent(
            conn, source, parent,
        )?
        .is_some_and(|epoch| Some(epoch) == parent.admission_epoch));
    }
    Ok(false)
}

fn session_requests_on(
    conn: &Connection,
    caller: SessionKey,
    human: i64,
    request_id: Option<&str>,
) -> Result<Vec<SessionRequest>> {
    let mut q=conn.prepare("SELECT doc,phase FROM interaction_session_requests WHERE human_id=?1 AND caller_chat=?2 AND caller_topic=?3 AND (?4 IS NULL OR id=?4) ORDER BY rowid DESC LIMIT 16")?;
    q.query_map(
        params![human, caller.chat_id, caller.thread_id, request_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?
    .map(|r| {
        let (raw, phase) = r?;
        let mut call: SessionRequest = serde_json::from_str(&raw)?;
        call.phase = phase;
        Ok(call)
    })
    .collect()
}

pub(super) fn withdraw_local_requests_on(conn: &Connection, caller: SessionKey) -> Result<()> {
    conn.execute("UPDATE interaction_session_requests SET phase='withdrawn' WHERE caller_chat=?1 AND caller_topic=?2 AND (phase='requested' OR (phase='returned' AND EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.id=json_extract(interaction_session_requests.doc,'$.return_instruction') AND i.phase IN ('queued','submitting','steering'))))",params![caller.chat_id,caller.thread_id])?;
    conn.execute("UPDATE interaction_instructions SET phase='retained_unsent' WHERE phase='queued' AND input_id IN (SELECT a.input_id FROM interaction_session_authors a JOIN interaction_session_requests c ON json_extract(a.doc,'$.local_request')=c.id WHERE c.caller_chat=?1 AND c.caller_topic=?2 AND c.phase='withdrawn' AND json_extract(a.doc,'$.kind')='session_result')",params![caller.chat_id,caller.thread_id])?;
    Ok(())
}

impl Store {
    pub(super) fn init_session_requests(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS interaction_session_requests(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,caller_chat INTEGER NOT NULL,caller_topic INTEGER NOT NULL,parent_instruction TEXT NOT NULL,target_instruction TEXT NOT NULL UNIQUE,phase TEXT NOT NULL,doc TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS interaction_session_authors(input_id TEXT PRIMARY KEY REFERENCES interaction_sources(id),doc TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS interaction_session_withdrawals(parent_instruction TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS interaction_direct_parents(instruction TEXT PRIMARY KEY REFERENCES interaction_instructions(id) ON DELETE CASCADE);"
        )?;
        acknowledgements::init_on(&tx)?;
        arbiter::init_on(&tx)?;
        acknowledgements::recover_on(&tx, &self.instance_id)?;
        tx.commit()?;
        Ok(())
    }

    /// The current human original of a Claude-served general's own controller
    /// turn, retained once as that turn's accepted direct parent, as a Codex
    /// general retains it on native acceptance. Only the exact running portable
    /// turn that committed this original selects it; a delivery turn, another
    /// turn or an ineligible original selects nothing. A duty delivery turn
    /// (heartbeat, workflow or routed return, Tribu, quota, alert or goal)
    /// selects its exact delivery instead, attributed to Gateway, never to
    /// the human: see `general_delivery_parent_on`.
    pub(crate) fn general_claude_direct_parent(
        &self,
        caller: SessionKey,
        human: i64,
        local: i64,
        original: &str,
    ) -> Result<Option<Instruction>> {
        use crate::interaction::TransportPhase;

        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(delivery) = super::general_deliveries::general_delivery_controller_record_on(
            &tx,
            local,
            caller,
            human,
            &self.instance_id,
        )? {
            let parent = general_delivery_parent_on(
                &tx,
                &delivery,
                caller,
                local,
                original,
                &self.instance_id,
            )?;
            tx.commit()?;
            return Ok(parent);
        }
        let input = super::conversation_inputs::portable_controller_input_on(
            &tx,
            local,
            caller,
            human,
            &self.instance_id,
        )?;
        if input.id != original
            || !input.paired_actor
            || input.tribu_source.is_some()
            || input.routing.is_some()
            || input.foreground_dialogue.is_some()
            || input.private_matrix.is_some()
            || input.text.trim().is_empty()
            || super::stopping::fenced_on(&tx, caller)?
            || super::maintenance_writer_held_on(&tx, caller)?
        {
            return Ok(None);
        }
        let source = super::dialogue::conversation_source(&input);
        let (mut parent, fresh) = crate::store::PORTABLE_ORIGINAL_TURN
            .sync_scope(Some(local), || {
                super::interaction::retain_direct_parent_on(&tx, &source, caller, &self.instance_id)
            })?;
        if fresh {
            let epoch = current_epoch(&tx, human)?;
            parent.phase = TransportPhase::Accepted;
            parent.local_turn = Some(local);
            parent.native_turn = Some(original.into());
            save_epoch(&tx, &mut parent, &epoch)?;
            tx.execute(
                "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
                [&parent.id],
            )?;
            tx.execute(
                "INSERT INTO interaction_direct_parents VALUES(?1)",
                [&parent.id],
            )?;
        } else if parent.local_turn != Some(local)
            || parent.native_turn.as_deref() != Some(original)
        {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(parent))
    }

    /// Retain the accepted Telegram input and its eligible coordination parent
    /// within the same journal transaction. The ordinary input receipt survives
    /// ineligible provenance and isolated coordination metadata failures.
    pub(crate) fn native_direct_input_receipt(
        &self,
        caller: SessionKey,
        human: i64,
        local: i64,
        physical: &str,
        client: &str,
        bot: i64,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let mut tx = conn.transaction()?;
        super::native_recovery::input_receipt_on(&tx, local, Some(client), physical)?;
        self.retain_direct_parent(&mut tx, caller, human, local, physical, client, bot)?;
        tx.commit()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn retain_direct_parent(
        &self,
        tx: &mut rusqlite::Transaction<'_>,
        caller: SessionKey,
        human: i64,
        local: i64,
        physical: &str,
        client: &str,
        bot: i64,
    ) -> Result<()> {
        let savepoint = tx.savepoint()?;
        match self.record_direct_parent_on(&savepoint, caller, human, local, physical, client, bot)
        {
            Ok(()) => savepoint.commit()?,
            Err(error) => {
                tracing::warn!(%error, local, "Could not retain direct dependency parent");
                savepoint.finish()?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_direct_parent_on(
        &self,
        tx: &Connection,
        caller: SessionKey,
        human: i64,
        local: i64,
        physical: &str,
        client: &str,
        bot: i64,
    ) -> Result<()> {
        use crate::interaction::{ReturnRoute, TransportPhase};

        let binding: Option<(i64, String)> = tx
            .query_row(
                "SELECT s.id,s.codex_thread_id FROM sessions s
                JOIN users u ON u.tg_user_id=s.creator_user_id
                JOIN turns t ON t.session_id=s.id
                WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
                AND u.allowed=1 AND s.force_fresh_thread=0 AND t.id=?4
                AND t.from_user_id=?3 AND t.native_thread_id=s.codex_thread_id
                AND t.status='running' AND t.completed_at IS NULL AND (t.review_json IS NULL OR t.review_json='null')",
                params![caller.chat_id, caller.thread_id, human, local],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((session, native)) = binding else {
            return Ok(());
        };
        if physical.is_empty()
            || super::stopping::fenced_on(tx, caller)?
            || super::maintenance_writer_held_on(tx, caller)?
        {
            return Ok(());
        }
        let epoch = current_epoch(tx, human)?;
        let mut source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "conversation".into(),
            event_id: String::new(),
            update_id: None,
            human_id: human,
            target_sessions: vec![session],
            origin: ReturnRoute {
                chat_id: caller.chat_id,
                thread_id: caller.thread_id,
                message_id: None,
            },
            text: String::new(),
        };
        let telegram_prefix = format!("telegram:{}:{human}:", caller.chat_id);
        if let Some(update) = client
            .strip_prefix(&telegram_prefix)
            .and_then(|id| id.parse::<i64>().ok())
        {
            let raw: Option<String> = tx
                .query_row(
                    "SELECT i.payload_json FROM incoming_updates i
                    JOIN native_input_receipts n ON n.update_id=i.update_id
                    JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
                    WHERE i.update_id=?1 AND i.turn_id=?2 AND n.native_thread=?3
                    AND n.native_turn=?4 AND e.value=?5",
                    params![update, local, native, physical, epoch],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(raw) = raw else { return Ok(()) };
            let Some(found) = telegram_source_on(tx, &raw, caller, human, update, bot)? else {
                return Ok(());
            };
            let target_sessions = std::mem::take(&mut source.target_sessions);
            source = SourceInput {
                target_sessions,
                ..found
            };
        } else if let Some(id) = client.strip_prefix("conversation:") {
            let input = super::conversation_inputs::read_on(tx, id, human)?;
            if input.entry != caller
                || input.session != session
                || input.native != native
                || input.local_turn != Some(local)
                || input.phase != "accepted"
                || input.routing.is_some()
                || input.foreground_dialogue.is_some()
                || input.tribu_source.is_some()
                || !input.paired_actor
            {
                return Ok(());
            }
            super::conversation_inputs::eligible_on(tx, &input)?;
            source.event_id = input.id;
            source.text = input.text;
            source.transcription = input.voice.and_then(|voice| voice.transcription);
        } else {
            return Ok(());
        }
        if source.text.trim().is_empty() {
            return Ok(());
        }
        let (mut parent, fresh) =
            super::interaction::retain_direct_parent_on(tx, &source, caller, &self.instance_id)?;
        if fresh {
            parent.phase = TransportPhase::Accepted;
            parent.local_turn = Some(local);
            parent.native_turn = Some(physical.into());
            save_epoch(tx, &mut parent, &epoch)?;
            tx.execute(
                "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
                [&parent.id],
            )?;
            tx.execute(
                "INSERT INTO interaction_direct_parents VALUES(?1)",
                [&parent.id],
            )?;
        }
        Ok(())
    }

    pub fn interaction_dependency_inputs(
        &self,
        local: i64,
        human: i64,
    ) -> Result<Vec<Instruction>> {
        self.turn_inputs(local, human, true)
    }

    pub fn interaction_author(&self, instruction: &str, human: i64) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let i = instruction_on(&conn, instruction, human)?;
        author_on(&conn, &i.input_id)
    }

    /// The caller's accepted human instruction is the causal grant. One level,
    /// bounded dependencies per original instruction, and no self-addressing.
    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    pub fn interaction_session_request(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        turn: &str,
        parent: &str,
        client: &str,
        target: SessionKey,
        text: &str,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<(SessionRequest, Instruction, bool)> {
        self.interaction_session_request_scoped(
            caller,
            human,
            native,
            turn,
            parent,
            client,
            target,
            text,
            closed,
            None,
            None,
            Some(false),
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interaction_session_request_scoped(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        turn: &str,
        parent: &str,
        client: &str,
        target: SessionKey,
        text: &str,
        closed: &tokio_util::sync::CancellationToken,
        portable_local: Option<i64>,
        config: Option<&crate::interaction::InteractionConfig>,
        report_to_topic: Option<bool>,
        hold: Option<HoldSpec>,
        claude_goal: bool,
    ) -> Result<(SessionRequest, Instruction, bool)> {
        self.session_request_admission(
            caller,
            human,
            native,
            turn,
            parent,
            client,
            target,
            text,
            closed,
            portable_local,
            config,
            report_to_topic,
            hold,
            claude_goal,
            None,
            false,
            None,
        )
    }

    /// A request to a conversation the new engine serves (#1694), admitted
    /// as any other and visible unless the sender says otherwise. Here only
    /// the sender's topic shows it: the new engine writes in the other one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interaction_session_request_across(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        turn: &str,
        parent: &str,
        client: &str,
        target: SessionKey,
        text: &str,
        closed: &tokio_util::sync::CancellationToken,
        portable_local: Option<i64>,
        config: &crate::interaction::InteractionConfig,
        report_to_topic: Option<bool>,
        hold: Option<HoldSpec>,
    ) -> Result<(SessionRequest, Instruction, bool)> {
        self.session_request_admission(
            caller,
            human,
            native,
            turn,
            parent,
            client,
            target,
            text,
            closed,
            portable_local,
            Some(config),
            report_to_topic,
            hold,
            false,
            None,
            true,
            None,
        )
    }

    /// Admit one consultation of a consult-only arbiter topic. Reason, evidence,
    /// quota, token cap, single answer and forced visibility are enforced here,
    /// in the same transaction as the handoff, never by the arbiter's prompt.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interaction_arbiter_request_scoped(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        turn: &str,
        parent: &str,
        client: &str,
        target: SessionKey,
        question: &str,
        closed: &tokio_util::sync::CancellationToken,
        portable_local: Option<i64>,
        config: &crate::interaction::InteractionConfig,
        report_to_topic: Option<bool>,
        hold: Option<HoldSpec>,
        arbiter: &crate::interaction::arbiter::ArbiterRequest,
    ) -> Result<(SessionRequest, Instruction, bool)> {
        anyhow::ensure!(
            !crate::interaction::arbiter::refused_control(question),
            "Goal and loop control are refused on a consult-only arbiter topic"
        );
        self.session_request_admission(
            caller,
            human,
            native,
            turn,
            parent,
            client,
            target,
            &arbiter.compose(question),
            closed,
            portable_local,
            Some(config),
            report_to_topic,
            hold,
            false,
            Some(arbiter),
            false,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn session_request_admission(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        turn: &str,
        parent: &str,
        client: &str,
        target: SessionKey,
        text: &str,
        closed: &tokio_util::sync::CancellationToken,
        portable_local: Option<i64>,
        config: Option<&crate::interaction::InteractionConfig>,
        report_to_topic: Option<bool>,
        hold: Option<HoldSpec>,
        claude_goal: bool,
        arbiter: Option<&crate::interaction::arbiter::ArbiterRequest>,
        across: bool,
        ledger_open: Option<&[String]>,
    ) -> Result<(SessionRequest, Instruction, bool)> {
        // Consult-only arbiter topics: refuse before any durable effect.
        let arbiter_policy = config.and_then(|cfg| cfg.arbiter(target));
        anyhow::ensure!(
            config.is_none_or(|cfg| cfg.arbiter(caller).is_none()),
            "A consult-only arbiter topic answers once and cannot start requests, goals or loops"
        );
        let report_to_topic = match (arbiter_policy, arbiter) {
            (None, None) => report_to_topic,
            (None, Some(_)) => return Err(anyhow!("The selected topic is not an arbiter topic")),
            (Some(_), None) => {
                return Err(anyhow!(
                    "An arbiter consultation requires a reason and evidence; goal or loop control is refused"
                ));
            }
            (Some(policy), Some(_)) => {
                anyhow::ensure!(
                    !claude_goal,
                    "Goal and loop control are refused on a consult-only arbiter topic"
                );
                anyhow::ensure!(
                    hold.is_none(),
                    "Arbiter consultations are scheduled by the Gateway quota; omit hold"
                );
                anyhow::ensure!(
                    report_to_topic != Some(false),
                    "An arbiter consultation is always visible in both topics; report_to_topic cannot be false"
                );
                if let Some(cap) = policy.max_request_tokens {
                    anyhow::ensure!(
                        crate::interaction::arbiter::estimate_tokens(text) <= cap,
                        "The consultation exceeds this arbiter's cap of {cap} request tokens"
                    );
                }
                Some(true)
            }
        };
        if (caller == target && !claude_goal)
            || text.trim().is_empty()
            || text.len() > 16000
            || client.is_empty()
            || client.len() > 64
            || !client
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(anyhow!("Invalid local session request"));
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let p = instruction_on(&tx, parent, human)?;
        let caller_owned = if let Some(local) = portable_local {
            // The parent is the request's own input, a current member of
            // this execution under the rule its turn lists inputs by.
            super::routed_portable::controller_turn_inputs_on(
                &tx,
                caller,
                human,
                native,
                turn,
                local,
                &self.instance_id,
            )?
            .iter()
            .any(|input| input.id == p.id)
        } else if native == crate::engine_flag::NEW_ENGINE {
            // A conversation of the new engine (#1728) has no native turn here:
            // its parent is the human original retained for it.
            p.phase == crate::interaction::TransportPhase::Accepted
                && p.native_turn.as_deref() == Some(native)
        } else {
            p.phase == crate::interaction::TransportPhase::Accepted
                && p.native_turn.as_deref() == Some(turn)
                && (tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id JOIN turns t ON t.session_id=s.id WHERE s.id=?1 AND s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4 AND u.allowed=1 AND s.codex_thread_id=?5 AND t.id=?6 AND t.native_thread_id=?5 AND t.status='running')",params![p.target_session,caller.chat_id,caller.thread_id,human,native,p.local_turn],|r|r.get(0))?
                    || general_claude_parent_on(&tx, &p, caller, human, native, turn, &self.instance_id)?
                    || general_delivery_owned_on(&tx, &p, caller, human, native, &self.instance_id)?)
        };
        let withdrawn:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM interaction_session_withdrawals WHERE parent_instruction=?)",[parent],|r|r.get(0))?;
        if !caller_owned
            || withdrawn
            || p.target != caller
            || p.native_thread.as_deref() != Some(native)
        {
            return Err(anyhow!(
                "Local request has no current accepted human parent"
            ));
        }
        let root = if claude_goal {
            // Any owned caller may send it (a Codex session through
            // session_goal too); the parent was validated as its current turn.
            anyhow::ensure!(
                crate::interaction::native_claude_goal(text)
                    && claude_goal_parent_on(&tx, human, &p, target)?,
                "A Claude goal requires an eligible paired parent and a /goal command"
            );
            coordination_root_on(&tx, human, &p)?.unwrap_or_else(|| p.clone())
        } else {
            coordination_root_on(&tx, human, &p)?
                .context("Local coordination needs a current human original or its first helper")?
        };
        let onward = root.id != p.id;
        anyhow::ensure!(
            claude_goal || !onward || (target != root.target && report_to_topic != Some(true)),
            "An onward handoff cannot target its origin or publish to a topic"
        );
        // An interview receives historical evidence, not authority to resume or
        // steer the work it is explaining. Enforce this at durable admission,
        // independently of the interview model's output or role prompt.
        if !interview_target_allowed_on(&tx, human, p.target_session, target)?
            || (onward && !interview_target_allowed_on(&tx, human, root.target_session, target)?)
        {
            return Err(anyhow!(
                "An interview cannot activate its pinned source work"
            ));
        }
        let epoch = p
            .admission_epoch
            .as_deref()
            .context("Parent admission generation unavailable")?;
        if current_epoch(&tx, human)? != epoch || closed.is_cancelled() {
            return Err(anyhow!("Parent admission retired or closed"));
        }
        let route = local_portable_route(config, target)?;
        anyhow::ensure!(
            !claude_goal
                || route.is_some_and(
                    |(engine, _, _)| engine == crate::interaction::ForegroundEngine::Claude
                ),
            "The selected topic does not use Claude"
        );
        anyhow::ensure!(
            route
                .and_then(|(engine, _, agy_cli)| engine.attributed_handoff_text_limit(agy_cli))
                .is_none_or(|limit| text.len() <= limit),
            "The selected handoff is too large for its receiving adapter"
        );
        let target_id: i64 = tx.query_row(
            "SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
             AND (?4 OR s.codex_thread_id IS NOT NULL
                  OR EXISTS(SELECT 1 FROM bot_state b WHERE b.key='engine_flag_born:'||s.chat_id||':'||s.thread_id))",
            params![
                target.chat_id,
                target.thread_id,
                human,
                route.is_some()
            ],
            |r| r.get(0),
        )?;
        let raw: String = tx.query_row(
            "SELECT doc FROM interaction_sources WHERE id=?",
            [&p.input_id],
            |r| r.get(0),
        )?;
        let original: SourceInput = serde_json::from_str(&raw)?;
        // A running goal of this session is its paired human's authority
        // carried to the end (`goal_root_on`): its turns may coordinate as
        // that human's original would, visibly and attributed to the goal,
        // never as a human-typed input. Live 2026-12-11: a native /goal in
        // Refactor could not consult its arbiter (report forced visible).
        let goal_parent = if root.id == p.id && goal_root_on(&tx, &p)? {
            author_on(&tx, &p.input_id)?
        } else {
            None
        };
        if route.is_some_and(|(engine, _, agy_cli)| {
            agy_cli
                || matches!(
                    engine,
                    crate::interaction::ForegroundEngine::Muse
                        | crate::interaction::ForegroundEngine::Goose
                        | crate::interaction::ForegroundEngine::Qwen
                        | crate::interaction::ForegroundEngine::MiniMax
                )
        }) {
            let root_source = super::routing::source_on(&tx, &root.id, human)?;
            anyhow::ensure!(
                goal_root_on(&tx, &root)?
                    || new_engine_parent_on(&tx, &root)?
                    || paired_original_on(&tx, &root, &root_source)?,
                "The selected portable handoff requires a paired human original"
            );
        }
        let asked_by_new_engine = new_engine_parent_on(&tx, &p)?;
        // A handoff between two topics of the paired human is visible by
        // default when the destination supports it (Codex-served or a portable
        // adapter with selected reports). `report_to_topic: false` remains a
        // private opt-out.
        let requested_report = report_to_topic;
        let report_to_topic = match requested_report {
            Some(false) => false,
            _ if across => true,
            Some(true) => {
                anyhow::ensure!(
                    config.is_some_and(|cfg| cfg.supports_visible_handoff(target))
                        && caller.chat_id == target.chat_id
                        && (goal_parent.is_some()
                            || asked_by_new_engine
                            || paired_original_on(&tx, &p, &original)?),
                    "A selected topic report requires a paired local request and a supported receiving adapter"
                );
                true
            }
            None => {
                !claude_goal
                    && !onward
                    && config.is_some_and(|cfg| cfg.supports_visible_handoff(target))
                    && caller.chat_id == target.chat_id
                    && (goal_parent.is_some()
                        || asked_by_new_engine
                        || paired_original_on(&tx, &p, &original)?)
            }
        };
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!(
                "local-session-request:{}:{parent}:{client}",
                p.target_session
            )
            .as_bytes(),
        )
        .to_string();
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "local-session".into(),
            event_id: id.clone(),
            update_id: None,
            human_id: human,
            target_sessions: vec![target_id],
            origin: original.origin.clone(),
            text: text.to_owned(),
        };
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT doc,phase FROM interaction_session_requests WHERE id=? AND human_id=?",
                params![id, human],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        // A conversation of the new engine stands every request on the human
        // original of its turn, and one original may drive a long goal with
        // many sequential rounds (Ratios, 2026-12-20). The core bounds its own
        // consultations (chain depth, loop brake, budget), so for it the limit
        // is how many are still open on that original, as the ledger says
        // (`ledger_open`), not how many it ever made: a returned or withdrawn
        // one frees its place. This engine's own turns keep the lifetime
        // bound of their original.
        let open = ledger_open.map(serde_json::to_string).transpose()?;
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM interaction_session_requests
             WHERE (parent_instruction=?1 OR parent_instruction IN (
                 SELECT target_instruction FROM interaction_session_requests WHERE parent_instruction=?1))
             AND (?2 IS NULL OR (phase='requested' AND id IN (SELECT value FROM json_each(?2))))",
            params![&root.id, open],
            |r| r.get(0),
        )?;
        if existing.is_none() && count >= MAX_LOCAL_SESSION_DEPENDENCIES {
            return Err(SessionDependencyLimit.into());
        }
        let (mut i, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            target,
            RequestRelation::New,
            &self.instance_id,
            route,
            epoch,
        )?;
        if let Some((raw, phase)) = existing {
            let mut call: SessionRequest = serde_json::from_str(&raw)?;
            call.phase = phase;
            if call.caller_native != native
                || call.caller_turn != turn
                || call
                    .admitted_instruction
                    .as_ref()
                    .unwrap_or(&call.target_instruction)
                    != &i.id
                || requested_report.is_some_and(|report| report != call.report_to_topic)
                || author_on(&tx, &i.input_id)?.is_some_and(|a| a["claude_goal"] == true)
                    != claude_goal
                || call
                    .hold
                    .as_ref()
                    .filter(|receipt| !receipt.automatic)
                    .map(|receipt| &receipt.spec)
                    != hold.as_ref()
            {
                return Err(anyhow!("Local request identity is immutable"));
            }
            let selected = instruction_on(&tx, &call.target_instruction, human)?;
            tx.commit()?;
            return Ok((call, selected, false));
        }
        if !fresh {
            return Err(anyhow!(
                "Unattributed local source cannot become a session request"
            ));
        }
        save_epoch(&tx, &mut i, epoch)?;
        // An arbiter consultation is charged to now or, over quota, held by
        // the Gateway until its first window with room. It is never dropped.
        let quota_hold = match (arbiter_policy, arbiter) {
            (Some(policy), Some(request)) => {
                let now = Utc::now();
                let slot = arbiter::admit_on(
                    &tx,
                    human,
                    caller,
                    target,
                    policy,
                    request,
                    &id,
                    parent,
                    crate::interaction::arbiter::estimate_tokens(text),
                    now,
                )?;
                (slot > now).then(|| HoldSpec {
                    start: HoldStart::Single(HoldCondition::Time { not_before: slot }),
                    expires_at: crate::interaction::arbiter::quota_hold_expiry(now, slot),
                })
            }
            _ => None,
        };
        let automatic = hold.is_none() && quota_hold.is_some();
        let hold = if let Some(spec) = hold.or(quota_hold) {
            let now = Utc::now();
            spec.validate(now)?;
            for condition in spec.conditions() {
                match condition {
                    HoldCondition::Dependency { after_request } => {
                        let reference = after_request.request_id.to_string();
                        anyhow::ensure!(
                            session_requests_on(&tx, caller, human, Some(&reference))?.len() == 1,
                            "The prerequisite must be a retained request from this conversation"
                        );
                    }
                    HoldCondition::Capacity { .. }
                    | HoldCondition::Time { .. }
                    | HoldCondition::Idle { .. } => {}
                }
            }
            i.phase = crate::interaction::TransportPhase::RetainedUnsent;
            tx.execute(
                "UPDATE interaction_instructions SET phase='retained_unsent',doc=?2 WHERE id=?1",
                params![i.id, serde_json::to_string(&i)?],
            )?;
            Some(HoldReceipt {
                spec,
                phase: HoldPhase::Held,
                held_at: now,
                settled_at: None,
                cancellation_original: None,
                result_id: None,
                quota: None,
                automatic,
            })
        } else {
            None
        };
        let call = SessionRequest {
            id: id.clone(),
            human,
            caller,
            caller_native: native.into(),
            caller_turn: turn.into(),
            parent_instruction: parent.into(),
            target_instruction: i.id.clone(),
            epoch: epoch.into(),
            return_instruction: None,
            report_to_topic,
            hold,
            admitted_instruction: None,
            continuation: None,
            quota_return: None,
            phase: "requested".into(),
        };
        let mut author = json!({"kind":"session_request","session":caller,"native_thread":native,"native_turn":turn,"parent_instruction":parent,"local_request":id,"authorized_human":human, "human_parent":{"channel":original.channel,"input_ref":super::dialogue::source_reference(&original),"origin":original.origin}});
        if claude_goal {
            author["claude_goal"] = json!(true);
        }
        if original.channel == NEW_ENGINE_CHANNEL {
            // The conversation asks on its own (a goal round, a heartbeat, a
            // worker's end, another conversation): no human is named, in the
            // one record every surface reads. Whose topics these are is the
            // source's `human_id`, which only this store reads.
            if let Some(author) = author.as_object_mut() {
                author.remove("human_parent");
                author.remove("authorized_human");
            }
            let name = author_on(&tx, &p.input_id)?.map(|a| a["name"].clone());
            author["asked_by"] = json!({
                "conversation": format!("{}:{}", caller.chat_id, caller.thread_id),
                "name": name, "engine": "new core"
            });
            author["on_behalf_of"] = Value::Null;
        }
        if let Some(goal) = &goal_parent {
            // Attribution: the session's goal asked, under the human who set
            // it. `human_parent` stays the goal's local-session input, so
            // nothing presents this request as typed by the human.
            author["goal_parent"] = json!({
                "instruction": p.id,
                "kind": goal["kind"],
                "set_by": goal["session"],
                "human_parent": goal["human_parent"],
            });
        }
        if report_to_topic {
            author["report_to_topic"] = json!(true);
        }
        if let Some(policy) = arbiter_policy {
            // Attribution for the arbiter: one answer, bounded by the Gateway.
            author["arbiter_consultation"] = json!({
                "single_answer": true,
                "max_answer_tokens": policy.max_answer_tokens,
                "max_turn_minutes": policy.max_turn_minutes,
            });
        }
        if route.is_some() {
            crate::interaction::portable_handoff_packet(&i, &author)?;
        }
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![i.input_id, author.to_string()],
        )?;
        tx.execute(
            "INSERT INTO interaction_session_requests VALUES(?1,?2,?3,?4,?5,?6,'requested',?7)",
            params![
                id,
                human,
                caller.chat_id,
                caller.thread_id,
                parent,
                i.id,
                serde_json::to_string(&call)?
            ],
        )?;
        if report_to_topic {
            // A portable destination shows the request through its own report.
            super::topic_publications::handoff_admitted_on(&tx, &call, route.is_none() && !across)?;
        }
        if closed.is_cancelled() {
            return Err(anyhow!("Local request closed before commit"));
        }
        tx.commit()?;
        Ok((call, i, true))
    }

    pub fn interaction_session_requests(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
    ) -> Result<Vec<SessionRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let owned:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1 AND s.codex_thread_id=?4)",params![caller.chat_id,caller.thread_id,human,native],|r|r.get(0))?;
        if !owned {
            return Err(anyhow!("Local caller binding changed"));
        }
        session_requests_on(&conn, caller, human, None)
    }

    /// Save the caller's continuation for one open dependency so it can end
    /// its turn instead of holding its writer while the helper works. Only
    /// the same caller and parent may save it, and only while the dependency
    /// is still requested; the result returns it once with the parent.
    pub(crate) fn session_request_continuation(
        &self,
        human: i64,
        caller: SessionKey,
        parent: &str,
        request: &str,
        text: &str,
    ) -> Result<bool> {
        let text = text.trim();
        anyhow::ensure!(
            !text.is_empty() && text.len() <= MAX_CONTINUATION_BYTES,
            "A continuation has 1-{MAX_CONTINUATION_BYTES} bytes"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE interaction_session_requests SET doc=json_set(doc,'$.continuation',?6)
             WHERE id=?1 AND human_id=?2 AND caller_chat=?3 AND caller_topic=?4
               AND parent_instruction=?5 AND phase='requested'",
            params![
                request,
                human,
                caller.chat_id,
                caller.thread_id,
                parent,
                text
            ],
        )? == 1)
    }

    pub(crate) fn routed_portable_session_requests(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        parent: &str,
        local: i64,
        request_id: Option<&str>,
    ) -> Result<Vec<SessionRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = instruction_on(&conn, parent, human)?;
        anyhow::ensure!(
            super::routed_portable::controller_parent_on(
                &conn,
                &input,
                caller,
                human,
                native,
                parent,
                local,
                &self.instance_id
            )?,
            "Portable caller binding changed"
        );
        session_requests_on(&conn, caller, human, request_id)
    }

    pub(crate) fn interaction_session_parent_eligible(&self, id: &str, human: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let parent = instruction_on(&conn, id, human)?;
        Ok(coordination_root_on(&conn, human, &parent)?.is_some())
    }

    pub fn interaction_session_input_allowed(&self, id: &str, human: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        session_input_allowed_on(&conn, id, human)
    }

    pub(crate) fn retained_portable_preparation_failure(
        &self,
        id: &str,
        human: i64,
    ) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .expect("store mutex poisoned")
            .query_row(
                "SELECT json_extract(i.doc,'$.preparation_failure') FROM interaction_instructions i
             JOIN interaction_sources src ON src.id=i.input_id
             WHERE i.id=?1 AND src.human_id=?2 AND i.phase='retained_unsent'",
                params![id, human],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Requeue an admitted, known-unsent handoff without changing its source,
    /// destination, dependency budget or original admission generation.
    pub(crate) fn interaction_session_recover_unsent(
        &self,
        human: i64,
        id: &str,
    ) -> Result<(Instruction, bool)> {
        use crate::interaction::TransportPhase as Phase;

        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (raw, phase): (String, String) = tx
            .query_row(
                "SELECT doc,phase FROM interaction_session_requests WHERE id=?1 AND human_id=?2",
                params![id, human],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .context("Owned local handoff unavailable")?;
        let call: SessionRequest = serde_json::from_str(&raw)?;
        let mut helper = instruction_on(&tx, &call.target_instruction, human)?;
        if helper.phase != Phase::RetainedUnsent || phase != "requested" {
            return Ok((helper, false));
        }

        let parent = instruction_on(&tx, &call.parent_instruction, human)?;
        let never_submitted = match helper.local_turn {
            None => true,
            Some(_)
                if helper.native_thread.is_some() || helper.native_muse_command_id.is_some() =>
            {
                false
            }
            Some(local) => tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns t
                  JOIN bot_state root ON root.key='execution_root:'||t.id
                  WHERE t.id=?1 AND t.session_id=?2 AND t.from_user_id=?3
                    AND t.status='failed' AND t.completed_at IS NOT NULL
                    AND t.execution_harness=?4 AND t.native_thread_id IS NULL
                    AND t.execution_native_scope IS NULL AND json_extract(root.value,'$')=?5)",
                params![
                    local,
                    helper.target_session,
                    human,
                    helper
                        .target_execution
                        .as_ref()
                        .map(|target| target.harness.name()),
                    helper.id
                ],
                |row| row.get(0),
            )?,
        };
        let physically_bound: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t
                JOIN sessions s ON s.id=t.session_id
                JOIN users u ON u.tg_user_id=s.creator_user_id
                JOIN conversation_entry_generations g ON g.session_id=s.id
                WHERE t.id=?1 AND t.session_id=?2 AND t.native_thread_id=?3
                  AND t.status IN ('running','completed') AND t.execution_generation=g.generation
                  AND u.tg_user_id=?4 AND u.allowed=1 AND s.force_fresh_thread=0)",
            params![
                parent.local_turn,
                parent.target_session,
                call.caller_native,
                human
            ],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            (physically_bound
                || (parent.native_thread.as_deref() == Some(call.caller_native.as_str())
                    && general_claude_bound_parent_on(&tx, &parent)?))
                && parent.phase == Phase::Accepted
                && parent.target == call.caller
                && parent.admission_epoch.as_deref() == Some(&call.epoch)
                && helper.admission_epoch.as_deref() == Some(&call.epoch)
                && current_epoch(&tx, human)? == call.epoch
                && !super::stopping::fenced_on(&tx, call.caller)?
                && !super::stopping::fenced_on(&tx, helper.target)?
                && !super::maintenance_writer_held_on(&tx, helper.target)?
                && super::interaction::target_execution_allowed_on(&tx, &parent)?
                && super::interaction::target_execution_allowed_on(&tx, &helper)?
                && coordination_root_on(&tx, human, &parent)?.is_some()
                && session_input_allowed_on(&tx, &helper.id, human)?
                && never_submitted
                && !helper.native_input_accepted
                && helper.native_turn.is_none(),
            "The original local handoff is no longer eligible for recovery"
        );
        helper.phase = Phase::Queued;
        helper.local_turn = None;
        tx.execute(
            "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3 WHERE id=?1",
            params![helper.id, serde_json::to_string(&helper)?, self.instance_id],
        )?;
        tx.commit()?;
        Ok((helper, true))
    }

    /// Withdraw future dependency continuations synchronously with scoped controls.
    pub fn interaction_withdraw_session_requests(&self, caller: SessionKey) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        super::workflows::withdraw_on(&tx, caller)?;
        tx.execute("INSERT OR IGNORE INTO interaction_session_withdrawals SELECT i.id FROM interaction_instructions i JOIN sessions s ON s.id=i.session_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND i.phase='accepted'",params![caller.chat_id,caller.thread_id])?;
        withdraw_local_requests_on(&tx, caller)?;
        tx.commit()?;
        Ok(())
    }

    pub fn interaction_session_selected(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        id: &str,
    ) -> Result<SessionRequest> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (raw,phase):(String,String)=conn.query_row("SELECT c.doc,c.phase FROM interaction_session_requests c JOIN sessions s ON s.chat_id=c.caller_chat AND s.thread_id=c.caller_topic JOIN users u ON u.tg_user_id=s.creator_user_id WHERE c.id=?1 AND c.human_id=?2 AND s.creator_user_id=?2 AND u.allowed=1 AND s.chat_id=?3 AND s.thread_id=?4 AND s.codex_thread_id=?5",params![id,human,caller.chat_id,caller.thread_id,native],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let mut call: SessionRequest = serde_json::from_str(&raw)?;
        call.phase = phase;
        Ok(call)
    }

    /// Read retained dependency evidence from the authenticated caller's current topic.
    /// The old caller turn need not have completed. This read admits no input.
    pub(crate) fn read_portable_session_result(
        &self,
        selected: &SessionRequest,
        current_local: i64,
    ) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        portable_result_on(&conn, selected, current_local, "running")
    }

    /// Explicit recovery selects retained evidence, never another helper turn.
    pub fn interaction_session_recover(
        &self,
        caller: SessionKey,
        human: i64,
        native: &str,
        id: &str,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<Option<Instruction>> {
        let selected = self.interaction_session_selected(caller, human, native, id)?;
        self.recover_selected_session_result(&selected, closed, None)
    }

    pub(crate) fn recover_selected_session_result(
        &self,
        selected: &SessionRequest,
        closed: &tokio_util::sync::CancellationToken,
        config: Option<&crate::interaction::InteractionConfig>,
    ) -> Result<Option<Instruction>> {
        if closed.is_cancelled() {
            return Err(anyhow!("Explicit local return request closed"));
        }
        let deliveries = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let mut q=conn.prepare("SELECT d.id FROM interaction_session_requests c JOIN interaction_deliveries d ON d.request_id=c.target_instruction WHERE c.id=?1 AND c.human_id=?2 AND c.phase='requested' ORDER BY d.rowid DESC LIMIT 16")?;
            q.query_map(params![selected.id, selected.human], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for delivery in deliveries {
            if let Some(i) = self.session_return(&delivery, selected.human, Some(closed), config)? {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    /// A current worker-declared completed canonical result can become one
    /// attributed context input to the original logical caller, never human speech.
    #[cfg(test)]
    pub fn interaction_session_return(
        &self,
        delivery: &str,
        human: i64,
    ) -> Result<Option<Instruction>> {
        self.session_return(delivery, human, None, None)
    }

    pub(crate) fn interaction_session_return_scoped(
        &self,
        delivery: &str,
        human: i64,
        config: &crate::interaction::InteractionConfig,
    ) -> Result<Option<Instruction>> {
        self.session_return(delivery, human, None, Some(config))
    }

    fn session_return(
        &self,
        delivery: &str,
        human: i64,
        closed: Option<&tokio_util::sync::CancellationToken>,
        config: Option<&crate::interaction::InteractionConfig>,
    ) -> Result<Option<Instruction>> {
        if closed.is_some_and(|c| c.is_cancelled()) {
            return Err(anyhow!("Explicit local return request closed"));
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let found:Option<(String,String,String,String)>=tx.query_row("SELECT c.doc,c.phase,d.doc,d.result_id FROM interaction_session_requests c JOIN interaction_deliveries d ON d.request_id=c.target_instruction WHERE d.id=?1 AND c.human_id=?2 AND d.human_id=?2",params![delivery,human],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let Some((raw, phase, raw_delivery, result_id)) = found else {
            return Ok(None);
        };
        if phase != "requested" {
            return Ok(None);
        }
        let mut call: SessionRequest = serde_json::from_str(&raw)?;
        let d: crate::interaction::Delivery = serde_json::from_str(&raw_delivery)?;
        if current_epoch(&tx, human)? != call.epoch {
            return Ok(None);
        }
        let helper = instruction_on(&tx, &call.target_instruction, human)?;
        let Some(result_status) = result_status_on(&tx, &d, &result_id, &helper)? else {
            return Ok(None);
        };
        let goal_control = result_status == "goal_control_confirmed";
        // A consult-only arbiter returns exactly one answer: its first result
        // closes the request, whatever completion the worker declared.
        let arbiter_policy = config.and_then(|cfg| cfg.arbiter(helper.target));
        let progress = arbiter_policy.is_none() && !goal_control && result_status != "completed";
        if own_topic_request(&call, &helper) {
            // A session's request to its own topic (its own /goal set or
            // clear) ran in the same native conversation, and its answer was
            // already published there. Returning it would hand that answer
            // back to the topic as a new input, which the session then answers
            // again. A final result only closes the request.
            if !progress {
                call.phase = "returned".into();
                tx.execute(
                    "UPDATE interaction_session_requests SET phase='returned',doc=?2 WHERE id=?1",
                    params![call.id, serde_json::to_string(&call)?],
                )?;
                tx.commit()?;
            }
            return Ok(None);
        }
        let event = if progress {
            let event = progress_event(&call.id, &result_id);
            if tx.query_row("SELECT EXISTS(SELECT 1 FROM interaction_sources WHERE channel='local-session-result' AND event_id=?1)",
                [&event], |row| row.get::<_,bool>(0))? { return Ok(None); }
            event
        } else {
            call.id.clone()
        };
        let parent = instruction_on(&tx, &call.parent_instruction, human)?;
        let viable: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND status IN ('running','completed'))",
            [parent.local_turn],
            |r| r.get(0),
        )?;
        let exposes_portable = parent.phase == crate::interaction::TransportPhase::Submitting
            && parent
                .target_execution
                .as_ref()
                .is_some_and(|binding| binding.harness.is_portable());
        if (!viable && !current_return_parent_on(&tx, &parent)?)
            || (parent.phase != crate::interaction::TransportPhase::Accepted && !exposes_portable)
        {
            return Ok(None);
        }
        if coordination_root_with(&tx, human, &parent, current_return_parent_on)?.is_none() {
            return Ok(None);
        }
        if helper.target_execution.is_some() && !current_bound_turn_on(&tx, &helper)? {
            return Ok(None);
        }
        let route = local_portable_route(config, call.caller)?;
        let (body, answer) = match arbiter_policy {
            Some(policy) => {
                let (capped, truncated) = crate::interaction::arbiter::truncate_to_tokens(
                    &d.body,
                    policy.max_answer_tokens,
                );
                let tokens = crate::interaction::arbiter::estimate_tokens(&d.body);
                (capped, Some((tokens, truncated)))
            }
            None => (d.body.clone(), None),
        };
        let continuation = call
            .continuation
            .as_deref()
            .filter(|_| !progress)
            .map(|saved| {
                format!(
                    "\n\nYour saved continuation for original {} (your own note from when you yielded the turn; not a human instruction): {saved}",
                    call.parent_instruction
                )
            })
            .unwrap_or_default();
        let result_text = if let Some(limit) =
            route.and_then(|(engine, _, agy_cli)| engine.attributed_handoff_text_limit(agy_cli))
        {
            let limit = limit.saturating_sub(continuation.len());
            let end = body
                .char_indices()
                .find(|(index, ch)| index + ch.len_utf8() > limit)
                .map_or(body.len(), |(index, _)| index);
            body[..end].to_owned()
        } else {
            body.chars()
                .take(16000usize.saturating_sub(continuation.len()))
                .collect()
        };
        let status = match result_status {
            _ if answer.is_some() => {
                "Arbiter answer: the single answer to this consultation. No follow-up is accepted on this request; ask again with a new request."
            }
            "goal_control_confirmed" => "Gateway verified the exact native goal control receipt.",
            "progress" => "Worker reported progress and left this dependency open.",
            "final_unconfirmed" => {
                "Native final answer retained. Task completion was not declared and the dependency stays open."
            }
            _ => "Worker-declared current completed coverage.",
        };
        let text = format!(
            "Selected local session dependency returned. This is session-authored evidence, not a new human instruction or independent proof of completion. Local request: {}. Helper instruction: {}. Canonical result: {}. {status}{continuation}\n\n{}",
            call.id, helper.id, result_id, result_text
        );
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "local-session-result".into(),
            event_id: event,
            update_id: None,
            human_id: human,
            target_sessions: vec![parent.target_session],
            origin: parent.origin.clone(),
            text,
        };
        let (mut i, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            call.caller,
            RequestRelation::Context(parent.requests),
            &self.instance_id,
            route,
            &call.epoch,
        )?;
        if !fresh {
            return Err(anyhow!("Unattributed local result source"));
        }
        save_epoch(&tx, &mut i, &call.epoch)?;
        let (result_native, result_turn): (String, String) = tx.query_row(
            "SELECT native_thread,native_turn FROM interaction_results WHERE id=?",
            [&result_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut author = json!({"kind":"session_result","session":helper.target,"native_thread":result_native,"native_turn":result_turn,"parent_instruction":call.parent_instruction,"local_request":call.id,"canonical_result":result_id,"authorized_human":human});
        if goal_control {
            author["result_origin"] = json!("native_goal_control");
        }
        if let Some((tokens, truncated)) = answer {
            author["arbiter_answer"] = json!({"answer_tokens": tokens, "truncated": truncated});
            arbiter::record_answer_on(&tx, &call.id, tokens, truncated, Utc::now())?;
        }
        if progress {
            author["dependency_status"] = json!("progress");
            author["result_status"] = json!(result_status);
        }
        if route.is_some() {
            crate::interaction::portable_handoff_packet(&i, &author)?;
        }
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![i.input_id, author.to_string()],
        )?;
        if !progress {
            call.return_instruction = Some(i.id.clone());
            call.phase = "returned".into();
            tx.execute(
                "UPDATE interaction_session_requests SET phase='returned',doc=?2 WHERE id=?1",
                params![call.id, serde_json::to_string(&call)?],
            )?;
            if call.report_to_topic {
                super::topic_publications::handoff_result_on(&tx, &call, &result_id)?;
            }
        }
        if closed.is_some_and(|c| c.is_cancelled()) {
            return Err(anyhow!(
                "Explicit local return request closed before commit"
            ));
        }
        tx.commit()?;
        Ok(Some(i))
    }

    /// Core M4 (review r8): the session request a helper instruction answers
    /// (its id, requesting session and helper target).
    pub fn engine_flag_request_of(
        &self,
        request: &str,
        delivery: &str,
    ) -> Result<Option<SessionRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let raw: Option<String> = conn
            .query_row(
                "SELECT doc FROM interaction_session_requests WHERE target_instruction=?1
                    OR target_instruction=(SELECT request_id FROM interaction_deliveries WHERE id=?2) LIMIT 1",
                [request, delivery],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    }

    /// Core M4 (review r9): the disposition of a helper's result for the
    /// session request it answers, by the native rule (`result_status_on`),
    /// and its logical result id. `None`: the native path returns nothing.
    pub fn engine_flag_result_kind(
        &self,
        delivery: &str,
    ) -> Result<Option<(daimon_engine_flag::EventKind, String)>> {
        use daimon_engine_flag::EventKind;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let found: Option<(String, String, i64, String)> = conn
            .query_row(
                "SELECT d.doc, d.result_id, d.human_id, c.target_instruction FROM interaction_deliveries d
                 JOIN interaction_session_requests c ON c.target_instruction=d.request_id WHERE d.id=?1",
                [delivery],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((raw, result, human, target)) = found else {
            return Ok(None);
        };
        let d: crate::interaction::Delivery = serde_json::from_str(&raw)?;
        let helper = instruction_on(&conn, &target, human)?;
        let kind = match result_status_on(&conn, &d, &result, &helper)? {
            Some("progress") => EventKind::Progress,
            Some("final_unconfirmed") => EventKind::FinalUnconfirmed,
            Some(_) => EventKind::Completed,
            None => return Ok(None),
        };
        Ok(Some((kind, result)))
    }

    /// Core M4 (review r11): `open_requests_on`.
    pub(crate) fn engine_flag_open_requests(
        &self,
        caller: Option<SessionKey>,
    ) -> Result<Vec<daimon_engine_flag::Obligation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        open_requests_on(&conn, caller)
    }

    /// A request that waited here for a topic of the new core to open, which a
    /// restart of this Gateway marked as unsent, waits for its door again. The
    /// door takes each request once. Not a scheduled one, one from before a Stop
    /// of the human, nor what crosses by itself (`moved_requests`).
    pub(crate) fn requeue_for_door(&self, instruction: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE interaction_instructions
             SET phase='queued',doc=json_set(doc,'$.phase','queued'),instance_id=?2
             WHERE id=?1 AND phase='retained_unsent' AND instance_id!=?2
               AND json_extract(doc,'$.local_turn') IS NULL
               AND json_extract(doc,'$.native_turn') IS NULL
               AND json_extract(doc,'$.native_muse_command_id') IS NULL
               AND NOT coalesce(json_extract(doc,'$.native_input_accepted'),0)
               AND json_type(doc,'$.moved') IS NULL
               AND EXISTS(SELECT 1 FROM interaction_session_requests c
                          WHERE c.target_instruction=?1 AND c.phase='requested'
                            AND json_type(c.doc,'$.hold') IS NULL
                            AND json_extract(c.doc,'$.epoch')=coalesce(
                                (SELECT value FROM bot_state
                                 WHERE key='stop_admission_epoch:'||c.human_id),'initial'))
               AND EXISTS(SELECT 1 FROM sessions s JOIN bot_state b
                            ON b.key='engine_flag_born:'||s.chat_id||':'||s.thread_id
                          WHERE s.id=session_id)",
            params![instruction, self.instance_id],
        )? == 1)
    }

    /// The open requests that a Topic left when it moved to the new core by
    /// itself, oldest first: marked by the closing act, of the current
    /// admission epoch (a Stop of the human since then withdrew the others).
    pub(crate) fn moved_requests(&self) -> Result<Vec<MovedRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(
            "SELECT c.doc, i.doc, s.created_at, json_extract(i.doc,'$.moved.as')
             FROM interaction_session_requests c
             JOIN interaction_instructions i ON i.id=c.target_instruction
             JOIN interaction_sources s ON s.id=i.input_id
             WHERE c.phase='requested' AND json_extract(i.doc,'$.moved.as') IS NOT NULL
             ORDER BY s.created_at, i.id",
        )?;
        let rows = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (call, instruction, at, fate) in rows {
            let call: SessionRequest = serde_json::from_str(&call)?;
            if current_epoch(&conn, call.human)? != call.epoch {
                continue;
            }
            out.push(MovedRequest {
                call,
                instruction: serde_json::from_str(&instruction)?,
                at,
                started: fate != "asked",
            });
        }
        Ok(out)
    }

    /// Core M4 (review r11): whether a session request may still be sent
    /// (still `requested` here, or not this store's).
    pub(crate) fn engine_flag_request_open(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let phase: Option<String> = conn
            .query_row(
                "SELECT phase FROM interaction_session_requests WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(phase.is_none_or(|p| p == "requested"))
    }

    /// The human authority a request stands on (#1694), read from this
    /// store's own record, never from what the session wrote: the human
    /// original where its handoffs began, or the goal or general delivery
    /// the human authorized; null for a conversation of the new engine that
    /// asks on its own. None when there is none, or it was withdrawn.
    pub(crate) fn engine_flag_human_parent(&self, request: &str) -> Result<Option<Value>> {
        const PARENT: &str = "SELECT c.parent_instruction, c.human_id
             FROM interaction_session_requests c
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             WHERE c.phase IN ('requested','returned')
             AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w
                            WHERE w.parent_instruction=c.parent_instruction)";
        let conn = self.conn.lock().expect("store mutex poisoned");
        let of = |column: &str, id: &str| -> Result<Option<(String, i64)>> {
            Ok(conn
                .query_row(&format!("{PARENT} AND c.{column}=?1"), [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?)
        };
        let mut next = of("id", request)?;
        // A helper hands on once: the original is at most two steps away.
        for _ in 0..3 {
            let Some((id, human)) = next else {
                return Ok(None);
            };
            let parent = instruction_on(&conn, &id, human)?;
            let authorized = match author_on(&conn, &parent.input_id)? {
                None => true,
                Some(a) if a["kind"] == "session_request" => {
                    next = of("target_instruction", &id)?;
                    continue;
                }
                // A conversation of the new engine asked on its own: known to
                // this store, and on nobody's behalf.
                Some(a) if a["kind"] == NEW_ENGINE_AUTHOR => return Ok(Some(Value::Null)),
                Some(a) => {
                    (a["kind"] == "goal_continuation" || a["kind"] == GENERAL_DELIVERY_AUTHOR)
                        && a["authorized_human"].as_i64() == Some(human)
                }
            };
            let source = super::routing::source_on(&conn, &id, human)?;
            return Ok((authorized && source.tribu_source.is_none()).then(|| {
                json!({"instruction": id, "human": human.to_string(), "channel": source.channel})
            }));
        }
        Ok(None)
    }

    /// Core M4 (review r10): `reconcile_requests_on` in one transaction.
    pub(crate) fn engine_flag_reconcile_requests(
        &self,
        open: &[String],
        withdrawn: &[String],
    ) -> Result<Vec<String>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let stale = reconcile_requests_on(&tx, open, withdrawn)?;
        tx.commit()?;
        Ok(stale)
    }

    /// Core M4 (review r8, r9): an event of a cross-session obligation,
    /// applied to the requesting session once (`cross_return_on`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn engine_flag_cross_return(
        &self,
        request: &str,
        event: &str,
        completed: bool,
        status: &str,
        text: &str,
        executor: SessionKey,
        config: &crate::interaction::InteractionConfig,
        ledger: Option<bool>,
    ) -> Result<CrossReturn> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let applied = cross_return_on(
            &tx,
            &self.instance_id,
            Some(config),
            request,
            event,
            completed,
            status,
            text,
            executor,
            ledger,
        )?;
        tx.commit()?;
        Ok(applied)
    }
}

/// Core M4 (review r10): the requests of the ledger's open obligations
/// that this store says are no longer current (withdrawn here by a stop, or
/// of an earlier admission epoch); and the ledger's withdrawn ones still
/// requested here become withdrawn here. Each side learns the other's
/// withdrawal.
pub(crate) fn reconcile_requests_on(
    tx: &Connection,
    open: &[String],
    withdrawn: &[String],
) -> Result<Vec<String>> {
    for id in withdrawn {
        tx.execute(
            "UPDATE interaction_session_requests SET phase='withdrawn' WHERE id=?1 AND phase='requested'",
            [id],
        )?;
    }
    let mut stale = Vec::new();
    for id in open {
        let row: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT phase, doc, human_id FROM interaction_session_requests WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((phase, raw, human)) = row {
            let call: SessionRequest = serde_json::from_str(&raw)?;
            // A Stop of this engine's topics does not stop a conversation of
            // the new engine: its request is not withdrawn for it, it is told
            // how it ended (`new_engine_standing`).
            if phase == "withdrawn"
                || (phase == "requested"
                    && call.caller_native != crate::engine_flag::NEW_ENGINE
                    && current_epoch(tx, human)? != call.epoch)
            {
                stale.push(id.clone());
            }
        }
    }
    Ok(stale)
}

/// The paired human's own direct message of a Telegram update in `caller`'s
/// topic, as the source of a direct parent; None when it is not one.
/// Attachment-only direct messages have no text authority.
fn telegram_source_on(
    tx: &Connection,
    raw: &str,
    caller: SessionKey,
    human: i64,
    update: i64,
    bot: i64,
) -> Result<Option<SourceInput>> {
    let original: crate::telegram::Update = serde_json::from_str(raw)?;
    let Some(message) = original.message.as_ref() else {
        return Ok(None);
    };
    if message.chat.id != caller.chat_id
        || message.message_thread_id.unwrap_or_default() != caller.thread_id
        || message
            .from
            .as_ref()
            .is_none_or(|user| user.id != human || user.is_bot)
        || !(original.direct_human_text
            || (original.direct_human_attachment && message.voice.is_some()))
    {
        return Ok(None);
    }
    let Ok((text, transcription)) = super::voice::content_on(tx, &original, human) else {
        return Ok(None);
    };
    Ok(Some(SourceInput {
        telegram_files: vec![],
        telegram_album_members: Vec::new(),
        tribu_source: None,
        transcription,
        channel: format!("telegram:{bot}"),
        event_id: update.to_string(),
        update_id: Some(update),
        human_id: human,
        target_sessions: vec![],
        origin: crate::interaction::ReturnRoute {
            chat_id: caller.chat_id,
            thread_id: caller.thread_id,
            message_id: Some(message.message_id),
        },
        text,
    }))
}

impl Store {
    /// The inert session of a topic born on the new engine, bound to `human`
    /// (see [`new_engine_anchor_on`]).
    pub(crate) fn new_engine_anchor(
        &self,
        key: SessionKey,
        human: i64,
        defaults: &SessionDefaults,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        new_engine_anchor_on(&conn, key, human, defaults)
    }

    /// What a request of a conversation the new engine owns stands on here
    /// (#1728), retained as its accepted parent: the paired human's own
    /// Telegram message in that topic when the asking turn serves one
    /// (`update`), else the conversation itself, one parent per admission
    /// epoch, so the limit of open requests counts all it asked on its own.
    /// None when the new engine does not own the caller (`anchor` is none)
    /// and no message of the human is behind the request.
    ///
    /// `anchor`: one born on the new engine (a topic the new core created)
    /// never had a session in this store, and the parent is retained against
    /// one: it gets an inert anchor, with no native thread and a fresh start
    /// forced, which no worker of this engine ever runs (the flag routes the
    /// topic's input to the new engine). A session of another owner is never
    /// taken over.
    pub(crate) fn new_engine_parent(
        &self,
        caller: SessionKey,
        name: Option<&str>,
        human: i64,
        update: Option<i64>,
        bot: i64,
        anchor: Option<&SessionDefaults>,
    ) -> Result<Option<String>> {
        use crate::engine_flag::NEW_ENGINE;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let epoch = current_epoch(&tx, human)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT payload_json FROM incoming_updates WHERE update_id=?1",
                [update],
                |r| r.get(0),
            )
            .optional()?;
        let of_human = raw
            .zip(update)
            .map(|(raw, update)| telegram_source_on(&tx, &raw, caller, human, update, bot))
            .transpose()?
            .flatten();
        let own = of_human.is_none();
        if own && anchor.is_none() {
            return Ok(None);
        }
        let source = of_human.unwrap_or_else(|| SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: NEW_ENGINE_CHANNEL.into(),
            event_id: format!("{}:{}:{epoch}", caller.chat_id, caller.thread_id),
            update_id: None,
            human_id: human,
            target_sessions: vec![],
            origin: crate::interaction::ReturnRoute {
                chat_id: caller.chat_id,
                thread_id: caller.thread_id,
                message_id: None,
            },
            text: "Requests this conversation of the new core asks on its own.".into(),
        });
        if let Some(defaults) = anchor {
            new_engine_anchor_on(&tx, caller, human, defaults)?;
        }
        let (mut parent, fresh) =
            super::interaction::retain_direct_parent_on(&tx, &source, caller, &self.instance_id)?;
        parent.phase = crate::interaction::TransportPhase::Accepted;
        parent.native_thread = Some(NEW_ENGINE.into());
        parent.native_turn = Some(NEW_ENGINE.into());
        save_epoch(&tx, &mut parent, &epoch)?;
        tx.execute(
            "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
            [&parent.id],
        )?;
        if fresh {
            tx.execute(
                "INSERT INTO interaction_direct_parents VALUES(?1)",
                [&parent.id],
            )?;
        }
        if own {
            let author = json!({"kind": NEW_ENGINE_AUTHOR, "session": caller, "name": name});
            tx.execute(
                "INSERT OR IGNORE INTO interaction_session_authors VALUES(?1,?2)",
                params![parent.input_id, author.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(Some(parent.id))
    }

    /// The request already admitted for a consultation of a conversation of
    /// the new engine, with its target's instruction: the target it is bound
    /// to, whatever its selector names now.
    pub(crate) fn new_engine_admitted(
        &self,
        caller: SessionKey,
        consultation: &str,
    ) -> Result<Option<(SessionRequest, Instruction)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let raw: Option<String> = conn
            .query_row(
                "SELECT doc FROM interaction_session_requests
                 WHERE caller_chat=?1 AND caller_topic=?2
                   AND json_extract(doc,'$.caller_native')=?3 AND json_extract(doc,'$.caller_turn')=?4",
                params![
                    caller.chat_id,
                    caller.thread_id,
                    crate::engine_flag::NEW_ENGINE,
                    consultation
                ],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let call: SessionRequest = serde_json::from_str(&raw)?;
        let target = instruction_on(&conn, &call.target_instruction, call.human)?;
        Ok(Some((call, target)))
    }

    /// How a request of a conversation of the new engine stands here: its
    /// helper's results, and why it has none. None once it is no longer
    /// requested. `off`: this engine is switched off, and starts nothing: what
    /// it never started waits for its topic to open on the new one, also after
    /// a restart.
    pub(crate) fn new_engine_standing(
        &self,
        id: &str,
        off: bool,
    ) -> Result<Option<NewEngineStanding>> {
        use crate::interaction::TransportPhase as Phase;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let raw: Option<String> = conn
            .query_row(
                "SELECT doc FROM interaction_session_requests WHERE id=?1 AND phase='requested'",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let call: SessionRequest = serde_json::from_str(&raw)?;
        let target = instruction_on(&conn, &call.target_instruction, call.human)?;
        let results = conn
            .prepare("SELECT doc FROM interaction_deliveries WHERE request_id=?1 ORDER BY rowid")?
            .query_map([&target.id], |r| r.get::<_, String>(0))?
            .map(|raw| Ok(serde_json::from_str(&raw?)?))
            .collect::<Result<Vec<_>>>()?;
        let running = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND status='running')",
            [target.local_turn],
            |r| r.get::<_, bool>(0),
        )?;
        let started = target.local_turn.is_some();
        use NewEngineState as S;
        let state = if let Some((_, _, detail, _)) = holds::gateway_result(&call) {
            S::Decided(detail.into())
        } else if current_epoch(&conn, call.human)? != call.epoch {
            S::Decided(
                if started {
                    "The human's Stop of the old engine's topics cut it after it started. \
                 Check what it did before asking again."
                } else {
                    "The human's Stop of the old engine's topics came before it started: \
                 nothing ran. Ask again once the topic works again."
                }
                .into(),
            )
        } else {
            // It carries no hold: it asks for none, and the hold of a quota
            // refusal needs a parent bound to a turn of this engine, so that
            // refusal decides it (above).
            match target.phase {
                Phase::Queued => S::Queued,
                // Its Topic moved: it waits for its turn to be handed over.
                Phase::Cancelled if target.moved.as_ref().is_some_and(|m| m["as"] == "asked") => {
                    S::Queued
                }
                Phase::Submitting | Phase::Steering | Phase::Accepted if running => S::Working,
                Phase::RetainedUnsent
                    if (off && !started)
                        || super::portable_rollout::deferred_on(&conn, &target.id)? =>
                {
                    S::Queued
                }
                Phase::RetainedUnsent | Phase::Rejected => S::Ended(
                    "It was refused before any work: nothing ran. Ask again, or ask another \
                     topic."
                        .into(),
                ),
                Phase::Cancelled if !started => S::Ended(
                    "It was cancelled before it was sent: nothing ran. Ask again, or ask \
                     another topic."
                        .into(),
                ),
                Phase::Cancelled => S::Ended(
                    "Its turn was interrupted: any work it did is unconfirmed. Check it before \
                     asking again."
                        .into(),
                ),
                Phase::Accepted => S::Ended(
                    "The turn that took it ended without an answer to it. Check what it did \
                     before asking again."
                        .into(),
                ),
                Phase::Submitting | Phase::Steering | Phase::Uncertain => S::Ended(
                    "Its turn was cut and it is not known whether it worked. Check what it did \
                     before asking again."
                        .into(),
                ),
            }
        };
        Ok(Some(NewEngineStanding {
            call,
            target,
            results,
            state,
        }))
    }
}

/// A request whose Topic moved before it was answered.
pub(crate) struct MovedRequest {
    pub(crate) call: SessionRequest,
    pub(crate) instruction: Instruction,
    /// When it was asked.
    pub(crate) at: String,
    /// The old engine took it, and how that ended is not known.
    pub(crate) started: bool,
}

/// What [`Store::new_engine_standing`] reads.
pub(crate) struct NewEngineStanding {
    pub(crate) call: SessionRequest,
    pub(crate) target: Instruction,
    /// Its helper's results, oldest first; one may be an answer the ledger
    /// did not get (a crash, or a failed write, right after it).
    pub(crate) results: Vec<crate::interaction::Delivery>,
    pub(crate) state: NewEngineState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NewEngineState {
    /// Admitted, not started yet.
    Queued,
    Working,
    /// Over with no answer; recovery may still take it up again.
    Ended(String),
    /// Over with no answer, by a decision.
    Decided(String),
}

/// The inert session a conversation born on the new engine stands on here
/// (see [`Store::new_engine_parent`]), made by its first request or its
/// human's first message (#1917), whichever comes first: created once, only
/// when the topic has no session at all, for its human; no native thread, a
/// fresh start forced, no title. Nothing when one exists (of any owner: the
/// parent's own checks then decide).
fn new_engine_anchor_on(
    tx: &Connection,
    key: SessionKey,
    human: i64,
    defaults: &SessionDefaults,
) -> Result<()> {
    let now = now_string();
    let add_dirs = serde_json::to_string(&path_vec_to_strings(&defaults.add_dirs))?;
    tx.execute(
        "INSERT INTO sessions(
            chat_id, thread_id, session_title, codex_thread_id, force_fresh_thread, cwd, model, reasoning_effort,
            session_prompt, sandbox_mode, approval_policy, search_mode, add_dirs_json, creator_user_id, busy,
            last_assistant_text, created_at, updated_at)
         SELECT ?1, ?2, NULL, NULL, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, NULL, ?12, ?12
         WHERE ?2 > 0 AND NOT EXISTS(SELECT 1 FROM sessions WHERE chat_id=?1 AND thread_id=?2)",
        params![
            key.chat_id,
            key.thread_id,
            defaults.cwd.display().to_string(),
            defaults.model,
            defaults.reasoning_effort,
            defaults.session_prompt,
            defaults.sandbox_mode,
            defaults.approval_policy,
            defaults.search_mode.as_codex_value(),
            add_dirs,
            human,
            now
        ],
    )?;
    Ok(())
}

/// Core M4 (review r11): open session requests (`requested`), of one
/// requester or all, as obligations of the ledger, by their ids.
pub(crate) fn open_requests_on(
    conn: &Connection,
    caller: Option<SessionKey>,
) -> Result<Vec<daimon_engine_flag::Obligation>> {
    let mut q = conn.prepare(
        "SELECT c.doc, i.doc FROM interaction_session_requests c
         JOIN interaction_instructions i ON i.id=c.target_instruction
         WHERE c.phase='requested' AND (?1 IS NULL OR (c.caller_chat=?1 AND c.caller_topic=?2))",
    )?;
    let rows = q.query_map(
        params![caller.map(|k| k.chat_id), caller.map(|k| k.thread_id)],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    rows.map(|row| {
        let (call, helper) = row?;
        let call: SessionRequest = serde_json::from_str(&call)?;
        let helper: Instruction = serde_json::from_str(&helper)?;
        Ok(call.obligation(helper.target, &helper.id))
    })
    .collect()
}

/// What applying a cross-session event did (review r9).
#[derive(Debug)]
pub(crate) enum CrossReturn {
    /// The requester's return instruction for the event (new, or the one an
    /// earlier delivery, a retry or R2/R3 left): the receipt.
    Applied(Box<Instruction>, i64),
    /// The native checks refused a return (the request was withdrawn or is
    /// no longer current): the executor's result stays its evidence.
    Suppressed(String),
    /// The request is not this store's.
    Unknown,
}

const CROSS_SHORTENED: &str = "\n\n[Shortened to fit one delivery. Read the whole result with session_receive for the local request named above.]";

/// The requester's return instruction for a cross-session event, if any:
/// admitted under `cross:<event>` by the live receiver or R3's import.
pub(crate) fn cross_instruction_on(tx: &Connection, event: &str) -> Result<Option<Instruction>> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT i.doc FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
             WHERE s.channel='local-session-result' AND s.event_id=?1",
            [format!("cross:{event}")],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}

/// Core M4 (review r8, r9): an event of a cross-session obligation, applied
/// to the requesting session in the caller's transaction, by the live
/// receiver and by R3's import alike. The effect an earlier application left
/// is found first (a redelivery, a retry after a lost receipt, R2/R3 of an
/// applied event: the same instruction, its phase kept). Otherwise the native
/// path's checks apply (`session_return`): a request the ledger says its
/// requester withdrew (on either engine), no longer requested here
/// (withdrawn by a stop, or already returned) or admitted in another epoch
/// takes no return. Else the return is admitted under `cross:<event>`; a
/// completed event returns the request with it, a progress or an
/// unconfirmed final leaves it open.
///
/// `ledger` is the ledger's one decision for the event (cross-check item 5,
/// the same one the new core applies): `Some(false)`, withdrawn first, is
/// suppressed with the same receipt on both engines; `Some(true)`, admitted
/// first, always creates the return, and a later withdrawal or stop only
/// holds its execution (the request keeps its phase, which
/// `session_input_allowed_on` checks). `None`: no decision, the native checks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cross_return_on(
    tx: &Connection,
    instance: &str,
    config: Option<&crate::interaction::InteractionConfig>,
    request: &str,
    event: &str,
    completed: bool,
    status: &str,
    text: &str,
    executor: SessionKey,
    ledger: Option<bool>,
) -> Result<CrossReturn> {
    let found: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT doc, phase, human_id FROM interaction_session_requests WHERE id=?1",
            [request],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((raw, phase, human)) = found else {
        return Ok(CrossReturn::Unknown);
    };
    if let Some(i) = cross_instruction_on(tx, event)? {
        return Ok(CrossReturn::Applied(Box::new(i), human));
    }
    let mut call: SessionRequest = serde_json::from_str(&raw)?;
    // The requester withdrew it on either engine (the ledger says so, review
    // r10): this store's row follows, and no return is admitted.
    if ledger == Some(false) {
        tx.execute(
            "UPDATE interaction_session_requests SET phase='withdrawn' WHERE id=?1 AND phase='requested'",
            [request],
        )?;
        return Ok(CrossReturn::Suppressed("request withdrawn".into()));
    }
    if ledger.is_none() && phase != "requested" {
        return Ok(CrossReturn::Suppressed(format!("request {phase}")));
    }
    if ledger.is_none() && current_epoch(tx, human)? != call.epoch {
        return Ok(CrossReturn::Suppressed("admission epoch changed".into()));
    }
    let parent = instruction_on(tx, &call.parent_instruction, human)?;
    let route = local_portable_route(config, call.caller)?;
    // A longer handoff than the receiving adapter takes would never be
    // dispatched: it carries the start, and where the whole result is.
    let limit = route
        .and_then(|(engine, _, agy_cli)| engine.attributed_handoff_text_limit(agy_cli))
        .filter(|limit| text.len() > *limit);
    let (text, rest) = match limit {
        Some(limit) => {
            let mut end = limit - CROSS_SHORTENED.len();
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            (&text[..end], CROSS_SHORTENED)
        }
        None => (text, ""),
    };
    let source = SourceInput {
        telegram_files: vec![],
        telegram_album_members: Vec::new(),
        tribu_source: None,
        transcription: None,
        channel: "local-session-result".into(),
        event_id: format!("cross:{event}"),
        update_id: None,
        human_id: human,
        target_sessions: vec![parent.target_session],
        origin: parent.origin.clone(),
        text: format!(
            "Selected local session dependency returned from the session's other engine. This is session-authored evidence, not a new human instruction or independent proof of completion. Local request: {}. Helper instruction: {}. Event: {event}. {status}\n\n{text}{rest}",
            call.id, call.target_instruction
        ),
    };
    let (mut i, fresh) = super::interaction::admit_local_session_on(
        tx,
        &source,
        call.caller,
        RequestRelation::Context(parent.requests),
        instance,
        route,
        &call.epoch,
    )?;
    if fresh {
        save_epoch(tx, &mut i, &call.epoch)?;
        let mut author = json!({"kind":"session_result","session":executor,"local_request":call.id,
            "cross_engine_event":event,"authorized_human":human});
        if ledger == Some(true) {
            author["ledger_admitted"] = json!(true);
        }
        if !completed {
            author["dependency_status"] = json!("progress");
        }
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![i.input_id, author.to_string()],
        )?;
        if completed && phase == "requested" {
            call.return_instruction = Some(i.id.clone());
            call.phase = "returned".into();
            // (The column and the document agree from here.)
            tx.execute(
                "UPDATE interaction_session_requests SET phase='returned',doc=?2 WHERE id=?1",
                params![call.id, serde_json::to_string(&call)?],
            )?;
        }
    }
    Ok(CrossReturn::Applied(Box::new(i), human))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{ReturnRoute, TransportPhase as P};
    fn setup(s: &Store, topic: i64) -> SessionRecord {
        let key = SessionKey::new(100, Some(topic));
        s.ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        s.set_session_codex_thread(key, &format!("native-{topic}"))
            .unwrap();
        s.get_session(key).unwrap().unwrap()
    }
    fn accept(s: &Store, target: &SessionRecord, i: &Instruction, turn: &str) -> i64 {
        let local = s
            .record_turn_started(
                target.id,
                &TurnRequest {
                    session_key: target.key,
                    from_user_id: 100,
                    prompt: i.text.clone(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        s.record_turn_native_thread(local, target.codex_thread_id.as_deref().unwrap())
            .unwrap();
        s.interaction_transport(&i.id, 100, local, P::Submitting, None)
            .unwrap();
        s.interaction_transport(&i.id, 100, local, P::Accepted, Some(turn))
            .unwrap();
        local
    }
    fn parent(s: &Store, a: &SessionRecord) -> Instruction {
        let i = s
            .interaction_admit(
                &SourceInput {
                    telegram_files: vec![],
                    telegram_album_members: Vec::new(),
                    tribu_source: None,
                    transcription: None,
                    channel: "fixture".into(),
                    event_id: "human-parent".into(),
                    update_id: None,
                    human_id: 100,
                    target_sessions: vec![a.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: 1,
                        message_id: Some(10),
                    },
                    text: "Human task".into(),
                },
                a.key,
                RequestRelation::New,
            )
            .unwrap()
            .0;
        s.interaction_bind_epoch(&i.id, 100, "initial").unwrap();
        accept(s, a, &i, "parent-turn");
        s.interaction_instruction(&i.id, 100).unwrap().unwrap()
    }
    fn result(s: &Store, b: &SessionRecord, i: &Instruction) -> crate::interaction::Delivery {
        let helper_turn = format!("helper-turn-{}", i.id);
        let local = accept(s, b, i, &helper_turn);
        let text = format!(
            "Selected dependency answer\n<daimon-result>{}</daimon-result>",
            json!({"requests":i.requests,"covered":[i.id],"completed":i.requests})
        );
        s.interaction_record_result(
            &i.id,
            100,
            local,
            b.codex_thread_id.as_deref().unwrap(),
            &helper_turn,
            "answer",
            &text,
            true,
        )
        .unwrap()
        .remove(0)
    }
    #[test]
    fn a_due_local_hold_releases_once_when_two_drivers_race() {
        use crate::interaction::session_hold::HoldStart;
        use chrono::TimeDelta;

        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let admitted = Store::open(file.path(), &[100], &defaults).unwrap();
        let a = setup(&admitted, 7);
        let b = setup(&admitted, 8);
        let parent = parent(&admitted, &a);
        let now = Utc::now();
        let start = now + TimeDelta::minutes(3);
        let hold = HoldSpec {
            start: HoldStart::Single(HoldCondition::Time { not_before: start }),
            expires_at: now + TimeDelta::hours(1),
        };
        let (request, child, fresh) = admitted
            .interaction_session_request_scoped(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "later",
                b.key,
                "One scheduled test request",
                &Default::default(),
                None,
                None,
                Some(false),
                Some(hold),
                false,
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(child.phase, P::RetainedUnsent);
        assert!(
            !admitted
                .interaction_session_input_allowed(&child.id, 100)
                .unwrap()
        );
        assert!(
            admitted
                .release_session_hold(100, &request.id, now, false, false)
                .unwrap()
                .is_none()
        );
        let origin_local = parent.local_turn.unwrap();
        {
            let conn = admitted.conn.lock().unwrap();
            super::super::execution::pin_codex_turn_on(&conn, origin_local).unwrap();
        }
        admitted
            .record_turn_finished(origin_local, "completed", None)
            .unwrap();
        drop(admitted);

        let reopened = Store::open(file.path(), &[100], &defaults).unwrap();
        assert_eq!(
            reopened
                .session_hold(100, &request.id)
                .unwrap()
                .hold
                .unwrap()
                .phase,
            HoldPhase::Held
        );
        let barrier = std::sync::Barrier::new(2);
        let released = std::thread::scope(|scope| {
            let compete = || {
                barrier.wait();
                reopened
                    .release_session_hold(100, &request.id, start, false, false)
                    .unwrap()
            };
            let first = scope.spawn(compete);
            let second = scope.spawn(compete);
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(released.iter().flatten().count(), 1);
        assert_eq!(
            reopened
                .session_hold(100, &request.id)
                .unwrap()
                .hold
                .unwrap()
                .phase,
            HoldPhase::Released
        );
        assert_eq!(
            reopened
                .interaction_instruction(&child.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::Queued
        );
    }

    #[test]
    fn an_idle_target_hold_waits_while_the_target_topic_is_busy() {
        use crate::interaction::session_hold::{HoldIdle, HoldStart};
        use chrono::TimeDelta;

        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let a = setup(&store, 7);
        let b = setup(&store, 8);
        let parent = parent(&store, &a);
        let now = Utc::now();
        let hold = HoldSpec {
            start: HoldStart::Single(HoldCondition::Idle {
                idle: HoldIdle::Target,
            }),
            expires_at: now + TimeDelta::hours(1),
        };
        let (request, child, _) = store
            .interaction_session_request_scoped(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "harvest",
                b.key,
                "What did you learn since the last harvest?",
                &Default::default(),
                None,
                None,
                Some(false),
                Some(hold),
                false,
            )
            .unwrap();
        let origin_local = parent.local_turn.unwrap();
        {
            let conn = store.conn.lock().unwrap();
            super::super::execution::pin_codex_turn_on(&conn, origin_local).unwrap();
        }
        store
            .record_turn_finished(origin_local, "completed", None)
            .unwrap();
        let set_busy = |busy: i64| {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE sessions SET busy=?1 WHERE id=?2",
                rusqlite::params![busy, b.id],
            )
            .unwrap();
        };

        set_busy(1);
        assert!(
            store
                .release_session_hold(100, &request.id, now, false, false)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .session_hold(100, &request.id)
                .unwrap()
                .hold
                .unwrap()
                .phase,
            HoldPhase::Held
        );

        set_busy(0);
        assert!(
            store
                .release_session_hold(100, &request.id, now, false, false)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store
                .interaction_instruction(&child.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::Queued
        );
    }

    #[test]
    fn confirmed_claude_quota_hold_retains_the_failed_attempt_and_waits_for_capacity() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let caller = setup(&store, 7);
        let target = store
            .ensure_session(SessionKey::new(100, Some(8)), 100, &defaults)
            .unwrap();
        let parent = parent(&store, &caller);
        {
            let conn = store.conn.lock().unwrap();
            super::super::execution::pin_codex_turn_on(&conn, parent.local_turn.unwrap()).unwrap();
        }
        let config: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":7,
            "targets":[{"topic_id":8,"name":"Claude","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        let send = || {
            store
                .interaction_session_request_scoped(
                    caller.key,
                    100,
                    "native-7",
                    "parent-turn",
                    &parent.id,
                    "quota-fixture",
                    target.key,
                    "Hold only if the provider proves no work started.",
                    &Default::default(),
                    None,
                    Some(&config),
                    Some(false),
                    None,
                    false,
                )
                .unwrap()
        };
        let (call, original, _) = send();
        let native = "b071d66b-b2a1-4f12-b659-3d20901d863a";
        let body = json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"});
        let request = TurnRequest {
            session_key: target.key,
            from_user_id: 100,
            prompt: original.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store
            .begin_routed_portable(&original, &request)
            .unwrap()
            .unwrap();
        assert!(
            store
                .expose_routed_portable(
                    &original,
                    local,
                    &body,
                    &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
                    false,
                    Default::default(),
                )
                .unwrap()
        );
        let reset = Utc::now().timestamp() + 600;
        let no_work = json!({
            "phase":"subscription_limited", "sessionId":native, "terminalObserved":true,
            "workObserved":false, "quotaResumeBound":true, "steerSubmitted":[],
            "gatewayHandoffQuotaProfile":"selected-profile",
            "limit":{"window":"five_hour","resets_at":reset},
        });
        assert!(
            store
                .finish_routed_portable(&original, local, &no_work, None, None)
                .unwrap()
                .is_empty()
        );
        let failed = store
            .interaction_instruction(&original.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(failed.phase, P::Rejected);
        assert_eq!(failed.local_turn, Some(local));
        assert_eq!(failed.subscription_limit.unwrap().resets_at, Some(reset));
        let selected = store.session_hold(100, &call.id).unwrap();
        assert_ne!(selected.target_instruction, original.id);
        // The retained quota hold keeps waiting; it is not returned early.
        assert!(selected.quota_return.is_none());
        let hold = selected.hold.unwrap();
        assert_eq!(hold.phase, HoldPhase::Held);
        assert_eq!(hold.quota.unwrap().predecessor, original.id);
        let (_, same, fresh) = send();
        assert!(!fresh);
        assert_eq!(same.id, selected.target_instruction);
        let boundary = chrono::DateTime::from_timestamp(reset, 0).unwrap();
        assert!(
            store
                .release_session_hold(100, &call.id, boundary, false, false)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .release_session_hold(
                    100,
                    &call.id,
                    boundary - chrono::TimeDelta::seconds(1),
                    false,
                    true
                )
                .unwrap()
                .is_none()
        );
        let released = store
            .release_session_hold(100, &call.id, boundary, false, true)
            .unwrap()
            .unwrap();
        assert_eq!(released.id, same.id);
        assert!(
            !store
                .interaction_session_input_allowed(&failed.id, 100)
                .unwrap()
        );
        assert!(
            store
                .interaction_session_input_allowed(&released.id, 100)
                .unwrap()
        );
    }

    #[test]
    fn claude_quota_failure_without_a_quota_hold_returns_a_gateway_result() {
        check_claude_quota_return(false);
        check_claude_quota_return(true);
    }

    fn check_claude_quota_return(work_observed: bool) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let caller = setup(&store, 7);
        let target = store
            .ensure_session(SessionKey::new(100, Some(8)), 100, &defaults)
            .unwrap();
        let parent = parent(&store, &caller);
        {
            let conn = store.conn.lock().unwrap();
            super::super::execution::pin_codex_turn_on(&conn, parent.local_turn.unwrap()).unwrap();
        }
        let config: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":7,
            "targets":[{"topic_id":8,"name":"Claude","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        let (call, original, _) = store
            .interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "quota-return",
                target.key,
                "Answer if the provider has capacity.",
                &Default::default(),
                None,
                Some(&config),
                Some(false),
                None,
                false,
            )
            .unwrap();
        let native = "b071d66b-b2a1-4f12-b659-3d20901d863a";
        let body = json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"});
        let request = TurnRequest {
            session_key: target.key,
            from_user_id: 100,
            prompt: original.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store
            .begin_routed_portable(&original, &request)
            .unwrap()
            .unwrap();
        assert!(
            store
                .expose_routed_portable(
                    &original,
                    local,
                    &body,
                    &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
                    false,
                    Default::default(),
                )
                .unwrap()
        );
        // No quota hold retains a new attempt: work was observed, or the
        // refusal is not bound to a quota resume.
        let limited = json!({
            "phase":"subscription_limited", "sessionId":native, "terminalObserved":true,
            "workObserved":work_observed, "quotaResumeBound":false, "steerSubmitted":[],
            "limit":{"window":"five_hour","resets_at":Utc::now().timestamp() + 600},
        });
        store
            .finish_routed_portable(&original, local, &limited, None, None)
            .unwrap();
        let selected = store
            .interaction_session_selected(caller.key, 100, "native-7", &call.id)
            .unwrap();
        assert_eq!(selected.target_instruction, original.id);
        assert_eq!(
            selected
                .quota_return
                .as_ref()
                .map(|quota| quota.before_work),
            Some(!work_observed)
        );
        let returned = store
            .return_settled_session_hold(100, &call.id, &config)
            .unwrap()
            .expect("the caller receives Gateway's result");
        let expected = if work_observed {
            "The target topic stopped at its provider quota. Any work it did is unconfirmed and there is no final result; check before asking again."
        } else {
            "Provider quota reached in the target topic: nothing was answered. Ask again later."
        };
        assert!(returned.text.contains(expected), "{}", returned.text);
        let author = store
            .interaction_author(&returned.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(author["result_origin"], "gateway_quota");
    }

    #[test]
    fn attributed_dependency_can_target_a_portable_topic_without_telegram() {
        for paired in [false, true] {
            check_portable_dependency(paired, false, false, None, false, false);
        }
    }

    #[test]
    fn a_later_claude_turn_must_keep_the_original_native_scope_to_return() {
        check_portable_dependency(false, true, false, None, false, false);
    }

    #[test]
    fn paired_claude_recovers_a_completed_canonical_dependency_once() {
        check_portable_dependency(true, false, true, None, false, false);
    }

    #[test]
    fn selected_report_accepts_an_exact_settled_telegram_parent() {
        check_portable_dependency(true, false, false, Some(41), false, false);
    }

    #[test]
    fn a_known_unsent_early_report_uses_the_completion_format_after_cooldown() {
        check_portable_dependency(true, false, false, None, true, false);
    }

    #[test]
    fn an_onward_handoff_keeps_the_general_claude_parent_anchor() {
        check_portable_dependency(true, false, false, None, false, true);
    }

    fn check_portable_dependency(
        paired: bool,
        later: bool,
        recover_onward: bool,
        update: Option<i64>,
        cooldown: bool,
        general_claude: bool,
    ) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let caller = setup(&store, 7);
        let target = store
            .ensure_session(
                SessionKey::new(100, Some(8)),
                100,
                &super::super::tests::defaults(),
            )
            .unwrap();
        let event = update.map_or_else(|| Uuid::now_v7().to_string(), |id| id.to_string());
        let binding = store
            .interaction_presentation_list(100, caller.key, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        if update.is_none() {
            store
                .conversation_input_capture_files(
                    100,
                    caller.key,
                    &binding,
                    &event,
                    "Human task",
                    None,
                    None,
                    None,
                    vec![],
                    paired,
                )
                .unwrap();
        }
        let (instruction, _) = store
            .interaction_admit(
                &SourceInput {
                    telegram_files: vec![],
                    telegram_album_members: Vec::new(),
                    tribu_source: None,
                    transcription: None,
                    channel: if update.is_some() {
                        "telegram:55"
                    } else {
                        "conversation"
                    }
                    .into(),
                    event_id: event.clone(),
                    update_id: update,
                    human_id: 100,
                    target_sessions: vec![caller.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: 7,
                        message_id: update.map(|_| 10),
                    },
                    text: "Human task".into(),
                },
                caller.key,
                RequestRelation::New,
            )
            .unwrap();
        store
            .interaction_bind_epoch(&instruction.id, 100, "initial")
            .unwrap();
        let parent_local = accept(&store, &caller, &instruction, "parent-turn");
        if let Some(update) = update {
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":10,"message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":"Human task"
            }});
            store
                .save_bot_state("telegram_identity", r#"{"id":55}"#)
                .unwrap();
            store
                .save_bot_state(&format!("stop_input_epoch:{update}"), "initial")
                .unwrap();
            let conn = store.conn.lock().unwrap();
            conn.execute("INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,turn_id,updated_at)
                VALUES(?1,?2,'settled','fixture',?3,'2026-11-28')", params![update,raw.to_string(),parent_local+1]).unwrap();
            conn.execute("INSERT OR IGNORE INTO original_ingress_order(channel,event_id) VALUES('telegram',?1)", [&event]).unwrap();
        }
        let profile: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":7,
            "targets":[{"topic_id":8,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        assert_eq!(
            store.interaction_target_labels(&profile).unwrap()[0]["visible_handoff"],
            true
        );
        let send = |id, text, report_to_topic| {
            store.interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &instruction.id,
                id,
                target.key,
                text,
                &Default::default(),
                None,
                Some(&profile),
                Some(report_to_topic),
                None,
                false,
            )
        };
        let oversized = "任".repeat(
            crate::interaction::ForegroundEngine::Claude
                .attributed_handoff_text_limit(false)
                .unwrap()
                / 3
                + 1,
        );
        assert!(send("oversized", &oversized, false).is_err());
        if !paired {
            assert!(send("companion", "Must stay private", true).is_err());
        }
        if let Some(update) = update {
            assert!(send("wrong-turn", "Must stay private", true).is_err());
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE incoming_updates SET turn_id=?1 WHERE update_id=?2",
                    params![parent_local, update],
                )
                .unwrap();
        }
        let (call, delivered, fresh) = send("context", "A scoped context handoff", paired).unwrap();
        if general_claude {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_direct_parents VALUES(?1)",
                [&instruction.id],
            )
            .unwrap();
            conn.execute(
                "UPDATE turns SET execution_harness='claude', native_thread_id='general-claude-physical',
                   execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?2)
                 WHERE id=?1",
                params![parent_local, caller.id],
            )
            .unwrap();
            drop(conn);
            store
                .record_turn_finished(parent_local, "completed", None)
                .unwrap();
        }
        let authorship = store
            .interaction_author(&delivered.id, 100)
            .unwrap()
            .unwrap();
        let packet = crate::interaction::portable_handoff_packet(&delivered, &authorship).unwrap();
        assert!(packet.contains("A scoped context handoff"));
        assert!(packet.contains("session_request"));
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM interaction_session_requests",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        drop(conn);
        assert!(fresh);
        // A portable destination keeps its own report for the destination
        // side; the selected handoff adds only the caller-topic notice.
        assert_eq!(
            handoff_kinds(&store, caller.id),
            if paired {
                vec!["handoff_request"]
            } else {
                vec![]
            }
        );
        assert!(handoff_kinds(&store, target.id).is_empty());
        let restart_fixture =
            paired && !later && !recover_onward && update.is_none() && !cooldown && !general_claude;
        if restart_fixture {
            store.conn.lock().unwrap().execute(
                "UPDATE interaction_instructions SET instance_id='predecessor-fixture' WHERE id=?1",
                [&delivered.id],
            ).unwrap();
            store.init_interaction(true).unwrap();
            assert_eq!(
                store
                    .interaction_instruction(&delivered.id, 100)
                    .unwrap()
                    .unwrap()
                    .phase,
                crate::interaction::TransportPhase::RetainedUnsent
            );
            let resumed = store.requeue_rollout_originals(100, 16).unwrap();
            assert_eq!(resumed.len(), 1);
            assert_eq!(resumed[0].id, delivered.id);
            assert_eq!(resumed[0].target_execution, delivered.target_execution);
            assert_eq!(resumed[0].admission_epoch, delivered.admission_epoch);
            assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
        }
        assert_eq!(
            delivered.target_execution.as_ref().unwrap().harness,
            crate::execution::Harness::Claude
        );
        assert_eq!(delivered.admission_epoch.as_deref(), Some("initial"));
        assert_eq!(
            store
                .interaction_author(&delivered.id, 100)
                .unwrap()
                .unwrap()["kind"],
            "session_request"
        );
        let begin = |input: &Instruction| {
            store
                .begin_routed_portable(
                    input,
                    &TurnRequest {
                        session_key: target.key,
                        from_user_id: 100,
                        prompt: input.text.clone(),
                        runtime_instructions: None,
                        attachments: vec![],
                        review_mode: None,
                        override_search_mode: None,
                    },
                )
                .unwrap()
                .unwrap()
        };
        if paired && !recover_onward {
            let (failed, _) = begin(&delivered);
            store
                .finish_routed_portable(
                    &delivered,
                    failed,
                    &json!({"phase":"not_submitted","reason":"gateway_submission_not_recorded"}),
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(
                store
                    .retained_portable_preparation_failure(&delivered.id, 100)
                    .unwrap()
                    .as_deref(),
                Some("gateway_submission_not_recorded")
            );
            let (retry, requeued) = store
                .interaction_session_recover_unsent(100, &call.id)
                .unwrap();
            assert!(requeued);
            assert_eq!(retry.id, delivered.id);
            assert!(retry.local_turn.is_none());
            assert_eq!(
                store.turn_status(failed).unwrap().as_deref(),
                Some("failed")
            );
        }
        let (local, host_access) = begin(&delivered);
        assert_eq!(host_access, paired);
        let native = Uuid::now_v7().to_string();
        let mut prepared =
            json!({"native_session_id": native, "native_session_scope": "a".repeat(64)});
        if restart_fixture {
            prepared["residentAttempt"] = json!(Uuid::now_v7());
            prepared["residentOutputCursor"] = json!(1);
        }
        let body = json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"});
        assert!(
            store
                .expose_routed_portable(
                    &delivered,
                    local,
                    &body,
                    &prepared,
                    paired,
                    Default::default()
                )
                .unwrap()
        );
        if restart_fixture {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_session_requests SET phase='withdrawn' WHERE id=?1",
                    [&call.id],
                )
                .unwrap();
            assert!(
                !store
                    .interaction_session_input_allowed(&delivered.id, 100)
                    .unwrap()
            );
            let mut recovery = store.resident_recoveries().unwrap().pop().unwrap();
            assert_eq!(recovery.instruction.id, delivered.id);
            recovery.cursor += 1;
            assert!(!store.adopt_resident_recovery(&recovery, &[], &[]).unwrap());
            recovery.cursor -= 1;
            assert!(store.adopt_resident_recovery(&recovery, &[], &[]).unwrap());
            assert!(
                !store
                    .interaction_session_input_allowed(&delivered.id, 100)
                    .unwrap()
            );
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_session_requests SET phase='requested' WHERE id=?1",
                    [&call.id],
                )
                .unwrap();
        }
        let early_handoff = paired && !recover_onward;
        let visible_early = || {
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM visible_portable_handoff_inputs WHERE source=?",
                    [&delivered.id],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(visible_early(), 0);
        let early_sent = early_handoff && update.is_some();
        let mut early_claim = None;
        if early_handoff {
            assert!(
                !store
                    .record_routed_input_acceptance(
                        &delivered,
                        local,
                        "another-session",
                        None,
                        None
                    )
                    .unwrap()
            );
            assert!(
                store
                    .record_routed_input_acceptance(&delivered, local, &native, None, None)
                    .unwrap()
            );
            let observed = store
                .interaction_instruction(&delivered.id, 100)
                .unwrap()
                .unwrap();
            assert!(observed.native_input_accepted);
            assert_eq!(observed.phase, P::Submitting);
            assert_eq!(visible_early(), 1);
            assert_eq!(
                handoff_kinds(&store, caller.id),
                ["handoff_request", "handoff_running"]
            );
            assert!(handoff_kinds(&store, target.id).is_empty());
            assert!(
                !store
                    .record_routed_input_acceptance(&delivered, local, &native, None, None)
                    .unwrap()
            );
            let handoff = store
                .topic_publication_claim(target.key, 100)
                .unwrap()
                .unwrap();
            assert_eq!(handoff.kind, "portable_handoff_input");
            assert_eq!(handoff.source, delivered.id);
            assert!(handoff.body.starts_with("Handoff from #"));
            assert!(handoff.body.ends_with("A scoped context handoff"));
            store
                .topic_publication_parts(handoff.id, &[handoff.body])
                .unwrap();
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO interaction_session_withdrawals VALUES(?)",
                    [&instruction.id],
                )
                .unwrap();
            assert_eq!(visible_early(), 0);
            assert!(!store.topic_publication_reserve(handoff.id, 0).unwrap());
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "DELETE FROM interaction_session_withdrawals WHERE parent_instruction=?",
                    [&instruction.id],
                )
                .unwrap();
            store
                .save_bot_state("stop_admission_epoch:100", "later")
                .unwrap();
            assert_eq!(visible_early(), 0);
            assert!(!store.topic_publication_reserve(handoff.id, 0).unwrap());
            store
                .save_bot_state("stop_admission_epoch:100", "initial")
                .unwrap();
            assert_eq!(visible_early(), 1);
            if early_sent || cooldown {
                assert!(store.topic_publication_reserve(handoff.id, 0).unwrap());
            }
            if early_sent {
                store
                    .topic_publication_receipt(handoff.id, 0, Some(42), false)
                    .unwrap();
                store.topic_publication_finish(handoff.id).unwrap();
            }
            early_claim = Some(handoff.id);
        }
        assert_eq!(
            store
                .routed_portable_session_requests(
                    target.key,
                    100,
                    &native,
                    &delivered.id,
                    local,
                    None
                )
                .is_ok(),
            paired
        );
        let onward_owner = setup(&store, 9);
        let onward = store.interaction_session_request_scoped(
            target.key,
            100,
            &native,
            &delivered.id,
            &delivered.id,
            "onward",
            onward_owner.key,
            "A second scoped lookup",
            &Default::default(),
            Some(local),
            Some(&profile),
            Some(false),
            None,
            false,
        );
        assert_eq!(onward.is_ok(), paired);
        if general_claude {
            let (request, _, admitted) = onward.unwrap();
            assert!(admitted);
            assert_eq!(request.caller_native, native);
            assert_eq!(request.parent_instruction, delivered.id);
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE turns SET execution_generation='retired-fixture' WHERE id=?1",
                    [parent_local],
                )
                .unwrap();
            assert!(
                store
                    .routed_portable_session_requests(
                        target.key,
                        100,
                        &native,
                        &delivered.id,
                        local,
                        None
                    )
                    .is_err()
            );
            return;
        }
        if !later && !recover_onward && update.is_none() && !cooldown {
            let own_goal_as = |id, text, operation| {
                store.interaction_session_request_scoped(
                    target.key,
                    100,
                    &native,
                    &delivered.id,
                    &delivered.id,
                    id,
                    target.key,
                    text,
                    &Default::default(),
                    Some(local),
                    Some(&profile),
                    Some(false),
                    None,
                    operation,
                )
            };
            let own_goal = |text, operation| own_goal_as("own-goal", text, operation);
            assert!(own_goal("/goal", false).is_err());
            // A paired session may also clear its own goal.
            assert_eq!(
                own_goal_as("own-goal-clear", "/goal clear", true).is_ok(),
                paired
            );
            let selected = own_goal("/goal", true);
            assert_eq!(selected.is_ok(), paired);
            if let Ok((first, child, fresh)) = selected {
                assert!(fresh);
                assert!(
                    store
                        .interaction_session_input_allowed(&child.id, 100)
                        .unwrap()
                );
                assert_eq!(
                    store.interaction_author(&child.id, 100).unwrap().unwrap()["claude_goal"],
                    true
                );
                let (retry, _, fresh) = own_goal("/goal", true).unwrap();
                assert_eq!(retry.id, first.id);
                assert!(!fresh);
            }
        }
        if recover_onward {
            let (call, helper, _) = onward.unwrap();
            assert!(
                store
                    .routed_portable_session_requests(
                        target.key,
                        100,
                        "another-native-session",
                        &delivered.id,
                        local,
                        Some(&call.id),
                    )
                    .is_err()
            );
            let chosen = store
                .routed_portable_session_requests(
                    target.key,
                    100,
                    &native,
                    &delivered.id,
                    local,
                    Some(&call.id),
                )
                .unwrap()
                .pop()
                .unwrap();
            let closed = tokio_util::sync::CancellationToken::new();
            assert!(
                store
                    .recover_selected_session_result(&chosen, &closed, Some(&profile))
                    .unwrap()
                    .is_none()
            );
            assert!(
                store
                    .read_portable_session_result(&chosen, local)
                    .unwrap()
                    .is_none()
            );
            result(&store, &onward_owner, &helper);
            let helper_generation = |new_generation: Option<&str>| {
                let conn = store.conn.lock().unwrap();
                let old: String = conn
                    .query_row(
                        "SELECT generation FROM conversation_entry_generations WHERE session_id=?",
                        [onward_owner.id],
                        |r| r.get(0),
                    )
                    .unwrap();
                if let Some(next) = new_generation {
                    conn.execute("UPDATE conversation_entry_generations SET generation=?1 WHERE session_id=?2",
                        params![next, onward_owner.id]).unwrap();
                }
                old
            };
            let canonical = store
                .read_portable_session_result(&chosen, local)
                .unwrap()
                .unwrap();
            {
                let conn = store.conn.lock().unwrap();
                let requests = [call.id.clone()];
                assert!(
                    !pinned_portable_returns_ready_on(&conn, target.key, 100, local, &requests)
                        .unwrap()
                );
                conn.execute_batch("SAVEPOINT fixture_terminal").unwrap();
                conn.execute(
                    "UPDATE interaction_instructions SET phase='accepted',
                     doc=json_set(doc,'$.native_input_accepted',json('true')) WHERE id=?1",
                    [&delivered.id],
                )
                .unwrap();
                conn.execute(
                    "UPDATE turns SET status='completed', native_thread_id=?2 WHERE id=?1",
                    params![local, native],
                )
                .unwrap();
                assert!(
                    pinned_portable_returns_ready_on(&conn, target.key, 100, local, &requests)
                        .unwrap()
                );
                assert!(
                    !pinned_portable_returns_ready_on(&conn, target.key, 100, -1, &requests)
                        .unwrap()
                );
                conn.execute_batch("ROLLBACK TO fixture_terminal; RELEASE fixture_terminal")
                    .unwrap();
            }
            let original_generation = helper_generation(Some("replacement"));
            assert!(
                store
                    .read_portable_session_result(&chosen, local)
                    .unwrap()
                    .is_none()
            );
            helper_generation(Some(&original_generation));
            assert_eq!(canonical["kind"], "session_result");
            assert!(canonical["result_id"].is_string());
            assert!(
                store
                    .read_portable_session_result(&chosen, -1)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                store.read_portable_session_result(&chosen, local).unwrap(),
                Some(canonical)
            );
            let resumed = store
                .recover_selected_session_result(&chosen, &closed, Some(&profile))
                .unwrap()
                .unwrap();
            assert_eq!(resumed.target, target.key);
            assert_eq!(
                resumed.target_execution.as_ref().unwrap().harness,
                crate::execution::Harness::Claude
            );
            assert_eq!(
                store.interaction_author(&resumed.id, 100).unwrap().unwrap()["kind"],
                "session_result"
            );
            assert!(
                store
                    .recover_selected_session_result(&chosen, &closed, Some(&profile))
                    .unwrap()
                    .is_none()
            );
            return;
        }
        let text = format!(
            "Worked on the rig\n<daimon-result>{}</daimon-result>",
            json!({"requests":delivered.requests, "covered":[delivered.id], "completed":delivered.requests})
        );
        if later {
            let partial = format!(
                "Work remains open\n<daimon-result>{}</daimon-result>",
                json!({"requests":delivered.requests, "covered":[delivered.id], "completed":[]})
            );
            let partial = store
                .finish_routed_portable(
                    &delivered,
                    local,
                    &json!({"phase":"completed","sessionId":native,"text":partial}),
                    None,
                    None,
                )
                .unwrap();
            assert!(!partial[0].completed);
            let evidence = store
                .interaction_session_return(&partial[0].id, 100)
                .unwrap()
                .unwrap();
            assert_eq!(
                store
                    .interaction_author(&evidence.id, 100)
                    .unwrap()
                    .unwrap()["result_status"],
                "final_unconfirmed"
            );
            for (key, scope, allowed) in [("wrong-scope", "b", false), ("same-scope", "a", true)] {
                let (_, next, _) = send(key, "Continue existing work", false).unwrap();
                let (next_local, _) = begin(&next);
                let selected =
                    json!({"native_session_id":native, "native_session_scope":scope.repeat(64)});
                assert!(
                    store
                        .expose_routed_portable(
                            &next,
                            next_local,
                            &body,
                            &selected,
                            false,
                            Default::default()
                        )
                        .unwrap()
                );
                let deliveries = store
                    .finish_routed_portable(
                        &next,
                        next_local,
                        &json!({"phase":"completed","sessionId":native,"text":text}),
                        None,
                        None,
                    )
                    .unwrap();
                assert_eq!(deliveries.len(), usize::from(allowed));
                if let Some(delivery) = deliveries.first() {
                    assert_eq!(delivery.internal, Some(true));
                    assert_eq!(delivery.request_id, delivered.id);
                    assert!(
                        store
                            .interaction_session_return(&delivery.id, 100)
                            .unwrap()
                            .is_some()
                    );
                    assert!(
                        store
                            .interaction_session_return(&delivery.id, 100)
                            .unwrap()
                            .is_none()
                    );
                }
            }
            return;
        }
        let deliveries = store
            .finish_routed_portable(
                &delivered,
                local,
                &json!({"phase":"completed", "sessionId":native, "text":text}),
                None,
                None,
            )
            .unwrap();
        assert_eq!(deliveries[0].internal, Some(true));
        assert_eq!(
            store
                .interaction_instruction(&delivered.id, 100)
                .unwrap()
                .unwrap()
                .native_input_accepted,
            paired
        );
        let handoff: Option<(i64, String)> = store.conn.lock().unwrap().query_row(
            "SELECT id,source FROM topic_publications WHERE local_turn=?1 AND kind='portable_report_request'",
            [local],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().unwrap();
        assert_eq!(handoff.is_some(), paired);
        if let Some((handoff_id, result_source)) = handoff {
            let visible_handoffs = || {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .query_row(
                        "SELECT count(*) FROM visible_portable_report_requests WHERE id=?",
                        [handoff_id],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap()
            };
            assert_eq!(visible_handoffs(), 1);
            if let Some(update) = update {
                let generation: String = store
                    .conn
                    .lock()
                    .unwrap()
                    .query_row(
                        "SELECT generation FROM conversation_entry_generations WHERE session_id=?",
                        [caller.id],
                        |row| row.get(0),
                    )
                    .unwrap();
                for (current, visible) in [("later-generation", 0), (generation.as_str(), 1)] {
                    store.conn.lock().unwrap().execute(
                        "UPDATE conversation_entry_generations SET generation=?1 WHERE session_id=?2",
                        params![current, caller.id],
                    ).unwrap();
                    assert_eq!(visible_handoffs(), visible);
                }
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "UPDATE sessions SET force_fresh_thread=1 WHERE id=?",
                    [caller.id],
                )
                .unwrap();
                drop(conn);
                assert_eq!(visible_handoffs(), 0);
                let conn = store.conn.lock().unwrap();
                conn.execute("UPDATE turns SET execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?1) WHERE id=?2", params![caller.id,parent_local]).unwrap();
                drop(conn);
                assert_eq!(visible_handoffs(), 1);
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "UPDATE sessions SET force_fresh_thread=0 WHERE id=?",
                    [caller.id],
                )
                .unwrap();
                conn.execute(
                    "UPDATE interaction_instructions SET phase='submitting' WHERE id=?",
                    [&instruction.id],
                )
                .unwrap();
                conn.execute(
                    "UPDATE interaction_session_requests SET doc=json_set(doc,'$.caller_turn',?1)
                              WHERE target_instruction=?2",
                    params![instruction.id, delivered.id],
                )
                .unwrap();
                conn.execute(
                    "UPDATE incoming_updates SET status='handled' WHERE update_id=?",
                    [update],
                )
                .unwrap();
                drop(conn);
                assert_eq!(visible_handoffs(), 1);
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "UPDATE interaction_instructions SET phase='accepted' WHERE id=?",
                    [&instruction.id],
                )
                .unwrap();
                conn.execute("UPDATE interaction_session_requests SET doc=json_set(doc,'$.caller_turn','parent-turn')
                              WHERE target_instruction=?", [&delivered.id]).unwrap();
                conn.execute(
                    "UPDATE incoming_updates SET status='settled' WHERE update_id=?",
                    [update],
                )
                .unwrap();
            }
            for (retired, expected) in [(1, 0), (0, 1)] {
                if update.is_some() {
                    store
                        .save_bot_state(
                            "stop_admission_epoch:100",
                            if retired == 1 { "later" } else { "initial" },
                        )
                        .unwrap();
                } else {
                    store
                        .conn
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE conversation_inputs SET retired=?1 WHERE id=?2",
                            params![retired, event],
                        )
                        .unwrap();
                }
                assert_eq!(visible_handoffs(), expected);
            }
            if !early_sent {
                if let Some(early) = early_claim {
                    if cooldown {
                        store.topic_publication_retry(early, 0).unwrap();
                    }
                    assert!(!store.topic_publication_reserve(early, 0).unwrap());
                }
                let handoff = store
                    .topic_publication_claim(target.key, 100)
                    .unwrap()
                    .unwrap();
                assert_eq!(handoff.id, handoff_id);
                assert_eq!(handoff.kind, "portable_report_request");
                assert!(handoff.body.ends_with("A scoped context handoff"));
                store
                    .topic_publication_parts(handoff.id, &[handoff.body])
                    .unwrap();
                assert!(store.topic_publication_reserve(handoff.id, 0).unwrap());
                store
                    .topic_publication_receipt(handoff.id, 0, Some(42), false)
                    .unwrap();
                store.topic_publication_finish(handoff.id).unwrap();
            }
            let report = store
                .topic_publication_claim(target.key, 100)
                .unwrap()
                .unwrap();
            assert_eq!(report.kind, "portable_report");
            assert_eq!(report.source, result_source);
            assert_eq!(report.body, "Worked on the rig");
            store
                .topic_publication_parts(report.id, &[report.body, "Second part".into()])
                .unwrap();
            assert!(store.topic_publication_reserve(report.id, 0).unwrap());
            store
                .topic_publication_receipt(report.id, 0, None, false)
                .unwrap();
            let (_, stale, _) = send("superseded", "Report before correction", true).unwrap();
            let (stale_local, _) = begin(&stale);
            assert!(
                store
                    .expose_routed_portable(
                        &stale,
                        stale_local,
                        &json!({}),
                        &prepared,
                        true,
                        Default::default()
                    )
                    .unwrap()
            );

            let correction = Uuid::now_v7().to_string();
            let binding = store
                .interaction_presentation_list(100, caller.key, 0, 0)
                .unwrap()["binding"]
                .as_str()
                .unwrap()
                .to_owned();
            store
                .conversation_input_capture_files(
                    100,
                    caller.key,
                    &binding,
                    &correction,
                    "New human correction",
                    None,
                    None,
                    None,
                    vec![],
                    true,
                )
                .unwrap();
            let mut source = store.interaction_source(&instruction.id, 100).unwrap();
            source.channel = "conversation".into();
            source.event_id = correction;
            source.update_id = None;
            source.origin.message_id = None;
            source.text = "New human correction".into();
            store
                .interaction_admit(
                    &source,
                    caller.key,
                    RequestRelation::Amends(instruction.requests.clone()),
                )
                .unwrap();
            assert_eq!(visible_handoffs(), 0);

            let stale_text = format!(
                "Superseded work\n<daimon-result>{}</daimon-result>",
                json!({
                    "requests":stale.requests, "covered":[stale.id], "completed":stale.requests,
                })
            );
            let result = store
                .finish_routed_portable(
                    &stale,
                    stale_local,
                    &json!({"phase":"completed","sessionId":native,"text":stale_text}),
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(result[0].internal, Some(true));
            assert!(!store.topic_publication_reserve(report.id, 1).unwrap());
            store.topic_publication_finish(report.id).unwrap();
            assert!(
                store
                    .topic_publication_claim(target.key, 100)
                    .unwrap()
                    .is_none()
            );
        }
        if paired {
            let (_, delivered, _) = send("revoked", "Retire before exposure", true).unwrap();
            let (local, _) = begin(&delivered);
            if let Some(update) = update {
                store
                    .save_bot_state(&format!("stop_input_epoch:{update}"), "revoked")
                    .unwrap();
            } else {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE conversation_inputs SET retired=1 WHERE id=?1",
                        [&event],
                    )
                    .unwrap();
            }
            assert!(!store.expose_routed_portable(
                &delivered,
                local,
                &json!({}),
                &json!({"native_session_id": Uuid::now_v7().to_string(), "native_session_scope": "a".repeat(64)}),
                true,
                Default::default(),
            ).unwrap());
        }
        assert!(
            store
                .interaction_author(&delivered.id, 100)
                .unwrap()
                .is_some()
        );
        let graph = |store: &Store| {
            serde_json::to_value(
                store
                    .coordination_graph(
                        100,
                        100,
                        Some(target.key),
                        serde_json::from_value(json!({"request_id":call.id})).unwrap(),
                    )
                    .unwrap(),
            )
            .unwrap()
        };
        let before = graph(&store);
        assert_eq!(before["edges"][0]["request_id"], call.id);
        assert!(before["edges"][0]["receipts"]["canonical_result"].is_string());
        assert_eq!(before["edges"][0]["receipts"]["native_harness"], "claude");
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let after = graph(&reopened);
        assert_eq!(
            after["edges"][0]["receipts"]["canonical_result"],
            before["edges"][0]["receipts"]["canonical_result"]
        );
    }

    #[test]
    fn what_waits_for_a_topic_of_the_new_core_is_queued_again_after_a_restart() {
        use crate::interaction::TransportPhase as P;
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let caller = setup(&store, 7);
        let [born, other] = [8, 9].map(|topic| setup(&store, topic).key);
        let p = parent(&store, &caller);
        let ask = |key: &str, target, text| {
            store
                .interaction_session_request(
                    caller.key,
                    100,
                    "native-7",
                    "parent-turn",
                    &p.id,
                    key,
                    target,
                    text,
                    &Default::default(),
                )
                .unwrap()
        };
        let (_, waits, _) = ask("waits", born, "Cut the grass");
        let (withdrawn, gone, _) = ask("withdrawn", born, "Water it");
        let (_, elsewhere, _) = ask("elsewhere", other, "Paint it");
        let (_, stopped, _) = ask("stopped", born, "Trim it");
        (store.conn.lock().unwrap())
            .execute(
                "INSERT INTO bot_state(key,value) VALUES('engine_flag_born:100:8','1')",
                [],
            )
            .unwrap();
        assert!(!store.requeue_for_door(&waits.id).unwrap());
        drop(store);

        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        store
            .engine_flag_reconcile_requests(&[], std::slice::from_ref(&withdrawn.id))
            .unwrap();
        let phase = |id: &str| {
            store
                .interaction_instruction(id, 100)
                .unwrap()
                .unwrap()
                .phase
        };
        assert_eq!(phase(&waits.id), P::RetainedUnsent);
        let again =
            [&waits, &waits, &gone, &elsewhere].map(|i| store.requeue_for_door(&i.id).unwrap());
        assert_eq!(again, [true, false, false, false]);
        assert_eq!(phase(&waits.id), P::Queued);
        assert_eq!(phase(&elsewhere.id), P::RetainedUnsent);
        // The human stopped everything since.
        (store.conn.lock().unwrap())
            .execute(
                "INSERT OR REPLACE INTO bot_state(key,value) VALUES('stop_admission_epoch:100','later')",
                [],
            )
            .unwrap();
        assert!(!store.requeue_for_door(&stopped.id).unwrap());
        assert_eq!(phase(&stopped.id), P::RetainedUnsent);
    }

    #[test]
    fn coordination_graph_reads_retained_stages_and_scope_across_restart() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let caller = setup(&store, 7);
        let target = setup(&store, 8);
        let other = setup(&store, 9);
        let p = parent(&store, &caller);
        let send = |key| {
            store
                .interaction_session_request(
                    caller.key,
                    100,
                    "native-7",
                    "parent-turn",
                    &p.id,
                    key,
                    target.key,
                    "Content is outside the projection",
                    &Default::default(),
                )
                .unwrap()
        };
        let (call, helper, _) = send("first");
        let query = |store: &Store, human, topic, args| {
            serde_json::to_value(
                store
                    .coordination_graph(human, 100, topic, serde_json::from_value(args).unwrap())
                    .unwrap(),
            )
            .unwrap()
        };
        let args = json!({"request_id":call.id});
        let edge = |expected: Option<&str>| {
            let page = query(&store, 100, Some(target.key), args.clone());
            assert_eq!(page["edges"][0]["state"], json!(expected));
            assert_eq!(page["task_counts"][expected.unwrap_or("unknown")], 1);
            assert!(!page.to_string().contains("Content is outside"));
        };
        {
            let db = store.conn.lock().unwrap();
            db.execute(
                "UPDATE interaction_instructions SET phase='rejected' WHERE id=?1",
                [&helper.id],
            )
            .unwrap();
        }
        edge(None);
        assert_eq!(
            query(&store, 100, None, args.clone())["edges"][0]["projection_gap"],
            "rejection_reason_unavailable"
        );
        {
            let db = store.conn.lock().unwrap();
            db.execute(
                "UPDATE interaction_instructions SET phase='retained_unsent' WHERE id=?1",
                [&helper.id],
            )
            .unwrap();
        }
        let recoverable = query(&store, 100, None, args.clone());
        assert_eq!(recoverable["edges"][0]["delivery"], "known_unsent");
        assert_eq!(recoverable["edges"][0]["actions"][0], "recover_unsent");
        {
            let db = store.conn.lock().unwrap();
            db.execute(
                "UPDATE interaction_instructions SET phase='queued' WHERE id=?1",
                [&helper.id],
            )
            .unwrap();
        }
        let local = accept(&store, &target, &helper, "work");
        edge(Some("TASK_STATE_WORKING"));
        store.record_turn_finished(local, "failed", None).unwrap();
        {
            let db = store.conn.lock().unwrap();
            db.execute(
                "UPDATE turns SET execution_harness='claude' WHERE id=?1",
                [local],
            )
            .unwrap();
            db.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.subscription_limit',json(?2),'$.native_input_accepted',json('true')) WHERE id=?1",
                params![helper.id, json!({"window":"five_hour","resets_at":1000}).to_string()]).unwrap();
        }
        edge(Some("TASK_STATE_FAILED"));
        store
            .record_turn_finished(local, "completed", None)
            .unwrap();
        edge(Some("TASK_STATE_COMPLETED"));
        let completed = query(&store, 100, None, args.clone());
        assert_eq!(completed["edges"][0]["return"], "none");

        let (with_result, work, _) = send("returns");
        let delivery = result(&store, &target, &work);
        let retained = query(
            &store,
            100,
            Some(caller.key),
            json!({"request_id":with_result.id}),
        );
        assert_eq!(retained["edges"][0]["return"], "retained");
        assert_eq!(retained["edges"][0]["actions"][0], "redeliver_outcome");
        let returned = store
            .interaction_session_return(&delivery.id, 100)
            .unwrap()
            .unwrap();
        accept(&store, &caller, &returned, "return");
        let args = json!({"request_id":with_result.id});
        let latest = query(&store, 100, None, args.clone());
        assert_eq!(latest["edges"][0]["return"], "delivered");
        assert_eq!(latest["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(query(&store, 101, None, args.clone())["edges"], json!([]));
        assert_eq!(
            query(&store, 100, Some(other.key), args.clone())["edges"],
            json!([])
        );
        let page = query(&store, 100, None, json!({"limit":1}));
        let previous = query(&store, 100, None, json!({"before":page["next_before"]}));
        assert_eq!(previous["edges"][0]["request_id"], call.id);
        drop(store);
        let reopened = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let after = query(&reopened, 100, None, args);
        // Restart marks unfinished native work failed but keeps the confirmed return
        // and result identity. The read follows both receipts independently.
        assert_eq!(after["edges"][0]["return"], latest["edges"][0]["return"]);
        assert_eq!(
            after["edges"][0]["receipts"]["canonical_result"],
            latest["edges"][0]["receipts"]["canonical_result"]
        );
        assert_eq!(
            after["edges"][0]["receipts"]["return_instruction"],
            latest["edges"][0]["receipts"]["return_instruction"]
        );
        assert_eq!(after["edges"][0]["state"], "TASK_STATE_COMPLETED");
    }

    #[test]
    fn owner_recovers_only_the_known_unsent_admitted_handoff() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let s = Store::open(file.path(), &[100], &defaults).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let (call, helper, _) = s
            .interaction_session_request(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                "recover-me",
                b.key,
                "A retained handoff",
                &tokio_util::sync::CancellationToken::new(),
            )
            .unwrap();
        // Emulate the existing writer rollover: transport changes, original stays frozen.
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='retained_unsent' WHERE id=?1",
                [&helper.id],
            )
            .unwrap();
        assert!(s.interaction_session_recover_unsent(101, &call.id).is_err());
        let (recovered, changed) = s.interaction_session_recover_unsent(100, &call.id).unwrap();
        assert!(changed);
        assert_eq!(recovered.id, helper.id);
        assert_eq!(recovered.input_id, helper.input_id);
        assert_eq!(recovered.admission_epoch, helper.admission_epoch);
        assert_eq!(recovered.phase, P::Queued);
        assert!(
            !s.interaction_session_recover_unsent(100, &call.id)
                .unwrap()
                .1
        );

        for phase in ["uncertain", "cancelled", "accepted"] {
            s.conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_instructions SET phase=?2 WHERE id=?1",
                    params![helper.id, phase],
                )
                .unwrap();
            assert!(
                !s.interaction_session_recover_unsent(100, &call.id)
                    .unwrap()
                    .1
            );
        }

        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='retained_unsent' WHERE id=?1",
                [&helper.id],
            )
            .unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_admission_epoch:100','later')",
                [],
            )
            .unwrap();
        assert!(s.interaction_session_recover_unsent(100, &call.id).is_err());
        s.conn
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM bot_state WHERE key='stop_admission_epoch:100'",
                [],
            )
            .unwrap();
        s.clear_session_conversation(a.key).unwrap();
        assert!(
            !s.interaction_session_recover_unsent(100, &call.id)
                .unwrap()
                .1
        );
    }

    #[test]
    fn same_owner_coordination_can_continue_once_and_return_through_both_topics() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let c = setup(&s, 9);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let send =
            |caller: &SessionRecord, turn: &str, parent: &Instruction, client: &str, target| {
                s.interaction_session_request(
                    caller.key,
                    100,
                    caller.codex_thread_id.as_deref().unwrap(),
                    turn,
                    &parent.id,
                    client,
                    target,
                    "Attributed coordination",
                    &closed,
                )
            };
        let (_, first, _) = send(&a, "parent-turn", &p, "first", b.key).unwrap();
        accept(&s, &b, &first, "first-turn");
        assert!(send(&b, "first-turn", &first, "cycle", a.key).is_err());
        let (_, second, _) = send(&b, "first-turn", &first, "onward", c.key).unwrap();
        assert_eq!(
            s.interaction_author(&second.id, 100).unwrap().unwrap()["parent_instruction"],
            first.id
        );
        for n in 2..MAX_LOCAL_SESSION_DEPENDENCIES {
            assert!(send(&b, "first-turn", &first, &format!("onward-{n}"), c.key).is_ok());
        }
        assert!(send(&a, "parent-turn", &p, "exhausted", c.key).is_err());

        let delivery = result(&s, &c, &second);
        let second_turn = format!("helper-turn-{}", second.id);
        assert!(send(&c, &second_turn, &second, "too-deep", a.key).is_err());
        let returned = s
            .interaction_session_return(&delivery.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(returned.target, b.key);
        assert_eq!(returned.requests, first.requests);

        let local = accept(&s, &b, &returned, "return-turn");
        let text = format!(
            "Coordinated result\n<daimon-result>{}</daimon-result>",
            json!({"requests":first.requests,"covered":[first.id,returned.id],"completed":first.requests})
        );
        let delivery = s
            .interaction_record_result(
                &returned.id,
                100,
                local,
                "native-8",
                "return-turn",
                "coordinated-result",
                &text,
                false,
            )
            .unwrap()
            .remove(0);
        let final_return = s
            .interaction_session_return(&delivery.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(final_return.target, a.key);
        assert_eq!(final_return.requests, p.requests);
    }

    #[test]
    fn unreported_helper_final_returns_once_without_completing_the_dependency() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let caller = setup(&store, 7);
        let helper = setup(&store, 8);
        let parent = parent(&store, &caller);
        let (request, child, _) = store
            .interaction_session_request(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "unreported",
                helper.key,
                "Inspect the retained work.",
                &Default::default(),
            )
            .unwrap();
        let local = accept(&store, &helper, &child, "helper-turn");
        let delivery = store
            .interaction_record_result(
                &child.id,
                100,
                local,
                "native-8",
                "helper-turn",
                "final",
                "Here are the observed effects.",
                false,
            )
            .unwrap()
            .remove(0);
        assert!(!delivery.declared && !delivery.completed);
        let returned = store
            .interaction_session_return(&delivery.id, 100)
            .unwrap()
            .unwrap();
        let author = store
            .interaction_author(&returned.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(author["local_request"], request.id);
        assert_eq!(author["result_status"], "final_unconfirmed");
        accept(&store, &caller, &returned, "progress-return");
        let graph = serde_json::to_value(
            store
                .coordination_graph(
                    100,
                    100,
                    Some(caller.key),
                    serde_json::from_value(json!({"request_id":request.id})).unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(graph["edges"][0]["return"], "none");
        assert_eq!(graph["edges"][0]["receipts"]["disposition"], "progress");
        assert_eq!(
            graph["edges"][0]["receipts"]["return_instruction"],
            returned.id
        );
        assert!(
            store
                .interaction_session_input_allowed(&returned.id, 100)
                .unwrap()
        );
        assert_eq!(
            store
                .interaction_session_selected(caller.key, 100, "native-7", &request.id)
                .unwrap()
                .phase,
            "requested"
        );
        assert!(
            store
                .interaction_session_return(&delivery.id, 100)
                .unwrap()
                .is_none()
        );
    }

    /// Refactor, 2026-12-10: a session set its own /goal through the
    /// controller. The goal turn's answer was published in the topic and then
    /// returned to the same topic as "Selected local session dependency
    /// returned", which the session answered again. A request to the caller's
    /// own topic never returns its result as a new input.
    #[test]
    fn an_own_topic_request_never_returns_its_result_to_the_topic() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let caller = setup(&store, 7);
        let helper = setup(&store, 8);
        let parent = parent(&store, &caller);
        let send = |client: &str| {
            store
                .interaction_session_request(
                    caller.key,
                    100,
                    "native-7",
                    "parent-turn",
                    &parent.id,
                    client,
                    helper.key,
                    "/goal keep going",
                    &Default::default(),
                )
                .unwrap()
        };
        // Admission takes an own-topic request only as a Claude goal control on
        // a Claude-served topic; the fixture names the topic after admission.
        let own_topic = |request: &SessionRequest| {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_session_requests SET caller_topic=8,
                     doc=json_set(doc,'$.caller.thread_id',8) WHERE id=?1",
                    [&request.id],
                )
                .unwrap();
        };
        let results = |store: &Store| -> i64 {
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM interaction_sources WHERE channel='local-session-result'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let (progress, child, _) = send("own-progress");
        own_topic(&progress);
        let local = accept(&store, &helper, &child, "helper-turn");
        let delivery = store
            .interaction_record_result(
                &child.id,
                100,
                local,
                "native-8",
                "helper-turn",
                "final",
                "Test step 1/6",
                false,
            )
            .unwrap()
            .remove(0);
        assert!(
            store
                .interaction_session_return(&delivery.id, 100)
                .unwrap()
                .is_none()
        );
        // The goal keeps its admission: the request stays open.
        assert_eq!(
            store
                .interaction_session_selected(helper.key, 100, "native-8", &progress.id)
                .unwrap()
                .phase,
            "requested"
        );
        let (completed, child, _) = send("own-completed");
        own_topic(&completed);
        let delivery = result(&store, &helper, &child);
        assert!(
            store
                .interaction_session_return(&delivery.id, 100)
                .unwrap()
                .is_none()
        );
        let closed = store
            .interaction_session_selected(helper.key, 100, "native-8", &completed.id)
            .unwrap();
        assert_eq!(closed.phase, "returned");
        assert!(closed.return_instruction.is_none());
        assert_eq!(results(&store), 0);
    }

    /// A paired Conversation original in the caller topic with the parent
    /// turn accepted, plus a profile where t8 is Codex-served and t10 Claude.
    fn paired_codex_handoff_fixture(
        store: &Store,
    ) -> (
        SessionRecord,
        SessionRecord,
        Instruction,
        crate::interaction::InteractionConfig,
    ) {
        paired_codex_handoff_from(store, 7)
    }

    fn paired_codex_handoff_from(
        store: &Store,
        caller_topic: i64,
    ) -> (
        SessionRecord,
        SessionRecord,
        Instruction,
        crate::interaction::InteractionConfig,
    ) {
        let caller = setup(store, caller_topic);
        let target = setup(store, 8);
        let event = Uuid::now_v7().to_string();
        let binding = store
            .interaction_presentation_list(100, caller.key, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conversation_input_capture_files(
                100,
                caller.key,
                &binding,
                &event,
                "Human task",
                None,
                None,
                None,
                vec![],
                true,
            )
            .unwrap();
        let (instruction, _) = store
            .interaction_admit(
                &SourceInput {
                    telegram_files: vec![],
                    telegram_album_members: Vec::new(),
                    tribu_source: None,
                    transcription: None,
                    channel: "conversation".into(),
                    event_id: event,
                    update_id: None,
                    human_id: 100,
                    target_sessions: vec![caller.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: caller_topic,
                        message_id: None,
                    },
                    text: "Human task".into(),
                },
                caller.key,
                RequestRelation::New,
            )
            .unwrap();
        store
            .interaction_bind_epoch(&instruction.id, 100, "initial")
            .unwrap();
        accept(store, &caller, &instruction, "parent-turn");
        let profile = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"SysOps"},{"topic_id":8,"name":"DMK"},
                {"topic_id":10,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        let instruction = store
            .interaction_instruction(&instruction.id, 100)
            .unwrap()
            .unwrap();
        (caller, target, instruction, profile)
    }

    fn arbiter_limits(
        topic: i64,
        daily: u32,
        weekly: u32,
        request_tokens: u32,
        answer_tokens: u32,
    ) -> crate::interaction::arbiter::ArbiterTopic {
        crate::interaction::arbiter::ArbiterTopic {
            topic_id: topic,
            daily_requests_per_caller: Some(daily),
            weekly_requests_per_caller: Some(weekly),
            max_request_tokens: Some(request_tokens),
            max_answer_tokens: Some(answer_tokens),
            require_reason_and_evidence: true,
            max_turn_minutes: None,
        }
    }

    /// Another directly captured human original in the caller topic, accepted
    /// in its own native turn.
    fn paired_original(store: &Store, caller: &SessionRecord, turn: &str) -> Instruction {
        let event = Uuid::now_v7().to_string();
        let binding = store
            .interaction_presentation_list(100, caller.key, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conversation_input_capture_files(
                100,
                caller.key,
                &binding,
                &event,
                "Another human task",
                None,
                None,
                None,
                vec![],
                true,
            )
            .unwrap();
        let (instruction, _) = store
            .interaction_admit(
                &SourceInput {
                    telegram_files: vec![],
                    telegram_album_members: Vec::new(),
                    tribu_source: None,
                    transcription: None,
                    channel: "conversation".into(),
                    event_id: event,
                    update_id: None,
                    human_id: 100,
                    target_sessions: vec![caller.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: caller.key.thread_id,
                        message_id: None,
                    },
                    text: "Another human task".into(),
                },
                caller.key,
                RequestRelation::New,
            )
            .unwrap();
        store
            .interaction_bind_epoch(&instruction.id, 100, "initial")
            .unwrap();
        accept(store, caller, &instruction, turn);
        store
            .interaction_instruction(&instruction.id, 100)
            .unwrap()
            .unwrap()
    }

    fn arbiter_evidence() -> crate::interaction::arbiter::ArbiterRequest {
        crate::interaction::arbiter::ArbiterRequest::new(
            Some("Two designs disagree"),
            Some(&["benchmark: 41ms vs 55ms".to_owned()]),
        )
        .unwrap()
    }

    fn consultations(store: &Store) -> Vec<Value> {
        store.arbiter_usage_log(100, 50).unwrap()["consultations"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn arbiter_consultation_requires_reason_evidence_cap_and_forced_visibility() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, mut profile) = paired_codex_handoff_fixture(&store);
        profile.arbiter_topics = vec![arbiter_limits(8, 3, 10, 60, 100)];
        let profile = profile;
        let arbiter = arbiter_evidence();
        let consult = |id: &str, question: &str, report: Option<bool>, hold: Option<HoldSpec>| {
            store.interaction_arbiter_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                id,
                target.key,
                question,
                &Default::default(),
                None,
                &profile,
                report,
                hold,
                &arbiter,
            )
        };
        // Without reason and evidence the ordinary path refuses the arbiter.
        let plain = store.interaction_session_request_scoped(
            caller.key,
            100,
            "native-7",
            "parent-turn",
            &parent.id,
            "plain",
            target.key,
            "Which design?",
            &Default::default(),
            None,
            Some(&profile),
            None,
            None,
            false,
        );
        assert!(
            plain
                .unwrap_err()
                .to_string()
                .contains("reason and evidence")
        );
        let private = consult("private", "Which design?", Some(false), None).unwrap_err();
        assert!(
            private
                .to_string()
                .contains("report_to_topic cannot be false")
        );
        let hold = HoldSpec {
            start: HoldStart::Single(HoldCondition::Capacity {
                capacity: crate::interaction::session_hold::HoldCapacity::Target,
            }),
            expires_at: Utc::now() + chrono::TimeDelta::hours(1),
        };
        assert!(consult("held", "Which design?", None, Some(hold)).is_err());
        for control in ["/goal ship it", "/loop 5m check", "  /goal"] {
            let refused = consult("control", control, None, None).unwrap_err();
            assert!(
                refused.to_string().contains("Goal and loop control"),
                "{control}"
            );
        }
        let oversized = consult("oversized", &"long question ".repeat(40), None, None);
        assert!(
            oversized
                .unwrap_err()
                .to_string()
                .contains("60 request tokens")
        );
        // Nothing was retained by any refusal.
        assert!(consultations(&store).is_empty());
        assert!(handoff_notices(&store).is_empty());

        let (call, child, fresh) = consult("visible", "Which design?", None, None).unwrap();
        assert!(fresh && call.report_to_topic && call.hold.is_none());
        assert!(
            child
                .text
                .starts_with("[Arbiter consultation]\nReason: Two designs disagree")
        );
        let notices = handoff_notices(&store);
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().any(|(topic, kind, body)| *topic == 7
            && kind == "handoff_request"
            && body.contains("Evidence:\n- benchmark: 41ms vs 55ms")));
        assert!(notices.iter().any(|(topic, kind, body)| *topic == 8
            && kind == "handoff_request"
            && body.contains("Question:\nWhich design?")));
        // An exact replay keeps its identity and is not charged twice.
        assert!(!consult("visible", "Which design?", None, None).unwrap().2);
        // A second question from the same original is its own consultation,
        // charged and answered separately.
        let (follow_up, _, fresh) = consult("follow-up", "And now?", None, None).unwrap();
        assert!(fresh && follow_up.id != call.id);
        let log = consultations(&store);
        assert_eq!(log.len(), 2);
        assert_eq!(log[1]["request_id"], call.id);
        assert_eq!(log[1]["reason"], "Two designs disagree");
        assert_eq!(log[1]["evidence"], json!(["benchmark: 41ms vs 55ms"]));
        assert_eq!(log[1]["answered_at"], Value::Null);
        // A non-arbiter destination does not accept arbiter fields.
        let mut ordinary = profile.clone();
        ordinary.arbiter_topics.clear();
        let not_arbiter = store.interaction_arbiter_request_scoped(
            caller.key,
            100,
            "native-7",
            "parent-turn",
            &parent.id,
            "not-arbiter",
            target.key,
            "Which design?",
            &Default::default(),
            None,
            &ordinary,
            None,
            None,
            &arbiter,
        );
        assert!(
            not_arbiter
                .unwrap_err()
                .to_string()
                .contains("not an arbiter topic")
        );
    }

    /// #1694: a request to a conversation the new engine serves is shown in
    /// the sender's topic, by this engine, and only there, and its human
    /// parent is this store's own record of the original where its handoffs
    /// began.
    #[test]
    fn a_request_to_the_new_engine_names_its_human_original_from_this_record() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, helper, parent, profile) = paired_codex_handoff_fixture(&store);
        let rewrite = SessionKey::new(100, Some(10));
        store
            .ensure_session(rewrite, 100, &super::super::tests::defaults())
            .unwrap();
        let across = |from: &SessionRecord, native: &str, turn: &str, parent: &str| {
            store.interaction_session_request_across(
                from.key,
                100,
                native,
                turn,
                parent,
                "to-rewrite",
                rewrite,
                "Check the pull request.",
                &Default::default(),
                None,
                &profile,
                None,
                None,
            )
        };
        let (call, sent, fresh) = across(&caller, "native-7", "parent-turn", &parent.id).unwrap();
        assert!(fresh && call.report_to_topic);
        let (again, same, fresh) = across(&caller, "native-7", "parent-turn", &parent.id).unwrap();
        assert!(!fresh);
        assert_eq!((again.id, same.id), (call.id.clone(), sent.id));
        let notices = handoff_notices(&store);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(
            (notices[0].0, notices[0].1.as_str()),
            (7, "handoff_request")
        );
        assert!(notices[0].2.ends_with("Check the pull request."));

        let original = json!({"instruction":parent.id,"human":"100","channel":"conversation"});
        let human_parent = |id: &str| store.engine_flag_human_parent(id).unwrap();
        assert_eq!(human_parent(&call.id), Some(original.clone()));
        assert_eq!(human_parent("invented"), None);

        // Kept private, no topic shows it, and a retry cannot change that.
        let private = |report: Option<bool>| {
            store.interaction_session_request_across(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "private",
                rewrite,
                "Look at this quietly.",
                &Default::default(),
                None,
                &profile,
                report,
                None,
            )
        };
        let (quiet, input, _) = private(Some(false)).unwrap();
        assert!(!quiet.report_to_topic);
        assert_eq!(handoff_notices(&store).len(), 1);
        let author = store.interaction_author(&input.id, 100).unwrap().unwrap();
        assert!(author["report_to_topic"].is_null());
        assert!(private(Some(true)).is_err());

        // A helper hands on: the same human original, not the helper's input.
        let (_, child, _) = store
            .interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "helper",
                helper.key,
                "Ask Rewrite to check it.",
                &Default::default(),
                None,
                Some(&profile),
                None,
                None,
                false,
            )
            .unwrap();
        accept(&store, &helper, &child, "helper-turn");
        let (onward, _, _) = across(&helper, "native-8", "helper-turn", &child.id).unwrap();
        assert_eq!(human_parent(&onward.id), Some(original));
        assert!(
            handoff_notices(&store)
                .iter()
                .any(|(topic, kind, body)| *topic == 8
                    && kind == "handoff_request"
                    && body.ends_with("Check the pull request."))
        );

        // The human withdrew the original: nothing stands on it.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO interaction_session_withdrawals VALUES(?)",
                [&parent.id],
            )
            .unwrap();
        assert_eq!(human_parent(&call.id), None);
        assert_eq!(human_parent(&onward.id), None);
    }

    /// A conversation born on the new engine (a topic the new core created,
    /// BrainStorm, 2026-12-20) has no session in this store. Its request to
    /// a topic of this engine, named by that topic's whole title, stands on
    /// the human's message through an inert anchor, created once; a long
    /// round of requests on that one message is bounded by those still open
    /// in the ledger, not by all it ever made.
    #[test]
    fn a_conversation_born_on_the_new_engine_asks_a_topic_by_its_title() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let (topic, _, _, profile) = paired_codex_handoff_fixture(&store);
        let born = SessionKey::new(100, Some(20));
        let update: crate::telegram::Update = serde_json::from_value(json!({
        "update_id": 900, "direct_human_text": true, "message": {
            "message_id": 900, "message_thread_id": 20,
            "from": {"id": 100, "is_bot": false, "first_name": "Human"},
            "chat": {"id": 100, "type": "supergroup"}, "text": "Send this to Wiggle Stash.",
        }}))
        .unwrap();
        store.admit_update(&update).unwrap();
        let parent = |anchor| store.new_engine_parent(born, None, 100, Some(900), 1, anchor);
        let refused = parent(None).unwrap_err().to_string();
        assert!(refused.contains("not an owned bound session"), "{refused}");
        let first = parent(Some(&defaults)).unwrap().unwrap();
        assert_eq!(parent(Some(&defaults)).unwrap(), Some(first.clone()));
        let anchors = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*), max(codex_thread_id IS NULL AND force_fresh_thread=1)
                 FROM sessions WHERE chat_id=100 AND thread_id=20",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
            )
            .unwrap();
        assert_eq!(anchors, (1, true));

        // Named by its whole title, as the human calls it.
        store
            .set_session_title(topic.key, Some("Wiggle Stash"))
            .unwrap();
        assert_eq!(
            store
                .interaction_select(&profile, "wiggle   STASH")
                .unwrap(),
            vec![topic.key]
        );
        assert_eq!(
            store.interaction_select(&profile, "SysOps").unwrap(),
            vec![topic.key]
        );
        assert!(
            store
                .interaction_select(&profile, "Wiggle")
                .unwrap()
                .is_empty()
        );
        // #1815 review: a selector shaped like a stable one, or the entry
        // alias, that names no target is never read as a title, even one
        // that is exactly that text.
        for shaped in ["t9999", "T9999", " t9999 ", "general", "GENERAL"] {
            store
                .set_session_title(topic.key, Some(shaped.trim()))
                .unwrap();
            assert!(
                store
                    .interaction_select(&profile, shaped)
                    .unwrap()
                    .is_empty(),
                "{shaped:?} was read as a title"
            );
        }
        store
            .set_session_title(topic.key, Some("Wiggle Stash"))
            .unwrap();

        let ask = |n: usize, open: &[String]| {
            store.session_request_admission(
                born,
                100,
                crate::engine_flag::NEW_ENGINE,
                &format!("c-{n}"),
                &first,
                &format!("c-{n}"),
                topic.key,
                "A question of the round.",
                &Default::default(),
                None,
                Some(&profile),
                Some(false),
                None,
                false,
                None,
                false,
                Some(open),
            )
        };
        let mut ids = Vec::new();
        for n in 0..(MAX_LOCAL_SESSION_DEPENDENCIES as usize + 4) {
            // The ledger closed every earlier one.
            let (call, _, fresh) = ask(n, &[]).unwrap();
            assert!(fresh && call.caller == born);
            ids.push(call.id);
        }
        // All still open: the limit holds.
        let over = ask(99, &ids).unwrap_err();
        assert!(
            over.downcast_ref::<SessionDependencyLimit>().is_some(),
            "{over:#}"
        );
    }

    /// A conversation of the new engine asks with no message of the human: the
    /// request is its own, on nobody's behalf, and the topic works on it with
    /// its ordinary access. Only while the flag says the new engine owns it.
    #[test]
    fn a_conversation_of_the_new_engine_asks_on_its_own() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let (topic, _, _, profile) = paired_codex_handoff_fixture(&store);
        let born = SessionKey::new(100, Some(20));
        let parent = |update, anchor| {
            store
                .new_engine_parent(born, Some("Ratios"), 100, update, 1, anchor)
                .unwrap()
        };
        assert_eq!(parent(None, None), None);
        let own = parent(None, Some(&defaults)).unwrap();
        // The same one for all it asks, also when the message it names is
        // not one of the human in its topic.
        assert_eq!(parent(None, Some(&defaults)), Some(own.clone()));
        assert_eq!(parent(Some(4321), Some(&defaults)), Some(own.clone()));

        let ask = |consultation: &str, parent: &str| {
            store
                .session_request_admission(
                    born,
                    100,
                    crate::engine_flag::NEW_ENGINE,
                    consultation,
                    parent,
                    consultation,
                    topic.key,
                    "A question of a goal turn.",
                    &Default::default(),
                    None,
                    Some(&profile),
                    None,
                    None,
                    false,
                    None,
                    false,
                    Some(&[]),
                )
                .unwrap()
        };
        let (call, helper, fresh) = ask("c-1", &own);
        assert!(fresh && call.caller == born);
        assert!(!ask("c-1", &own).2);
        let author = store.interaction_author(&helper.id, 100).unwrap().unwrap();
        assert_eq!(
            author["asked_by"],
            json!({"conversation": "100:20", "name": "Ratios", "engine": "new core"})
        );
        assert_eq!(author["on_behalf_of"], Value::Null);
        assert!(author.get("human_parent").is_none(), "{author}");
        assert!(author.get("authorized_human").is_none(), "{author}");
        // The one a pass that failed after the admission finds again.
        let admitted = |consultation| store.new_engine_admitted(born, consultation).unwrap();
        let (again, input) = admitted("c-1").unwrap();
        assert_eq!((again.id, input.id), (call.id.clone(), helper.id.clone()));
        assert!(admitted("c-2").is_none());
        // Through a door it stands on no human original either.
        assert_eq!(
            store.engine_flag_human_parent(&call.id).unwrap(),
            Some(Value::Null)
        );
        {
            let conn = store.conn.lock().unwrap();
            assert!(paired_request_parent_on(&conn, &helper).unwrap());
        }

        // A message of the human is still the parent when the turn serves one.
        let update: crate::telegram::Update = serde_json::from_value(json!({
        "update_id": 900, "direct_human_text": true, "message": {
            "message_id": 900, "message_thread_id": 20,
            "from": {"id": 100, "is_bot": false, "first_name": "Human"},
            "chat": {"id": 100, "type": "supergroup"}, "text": "Ask them.",
        }}))
        .unwrap();
        store.admit_update(&update).unwrap();
        let of_human = parent(Some(900), Some(&defaults)).unwrap();
        assert_ne!(of_human, own);
        let (_, helper, _) = ask("c-2", &of_human);
        let author = store.interaction_author(&helper.id, 100).unwrap().unwrap();
        assert!(author.get("asked_by").is_none(), "{author}");
        assert_eq!(author["human_parent"]["channel"], "telegram:1");
        assert_eq!(author["session"], json!(born));

        // How it stands, also after a restart, and a Stop of the old engine's
        // topics.
        let kept = |phase: &str| {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_instructions
                 SET phase=?2, doc=json_set(doc,'$.phase',?2) WHERE id=?1",
                [call.target_instruction.as_str(), phase],
            )
            .unwrap();
        };
        kept("retained_unsent");
        let off = |off| (store.new_engine_standing(&call.id, off)).unwrap().unwrap();
        assert!(matches!(off(false).state, NewEngineState::Ended(_)));
        assert_eq!(off(true).state, NewEngineState::Queued);
        kept("queued");
        let state = || {
            store
                .new_engine_standing(&call.id, false)
                .unwrap()
                .unwrap()
                .state
        };
        assert_eq!(state(), NewEngineState::Queued);
        store
            .save_bot_state("stop_admission_epoch:100", "later")
            .unwrap();
        assert!(matches!(state(), NewEngineState::Decided(why) if why.contains("nothing ran")));
        // The next epoch has its own parent.
        assert_ne!(parent(None, Some(&defaults)), Some(own));
    }

    /// The integrating entry is no target, but its topic's own title names it.
    #[test]
    fn the_entrys_own_title_names_it() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (_, _, _, profile) = paired_codex_handoff_fixture(&store);
        store
            .ensure_session(profile.entry(), 100, &super::super::tests::defaults())
            .unwrap();
        let titled = |name: &str| store.interaction_entry_titled(&profile, name).unwrap();
        assert!(!titled("Integration Desk"));
        store
            .set_session_title(profile.entry(), Some("Integration Desk"))
            .unwrap();
        assert!(titled("integration  desk"));
        assert!(!titled("Integration"));
        store
            .set_session_title(profile.entry(), Some("t9"))
            .unwrap();
        assert!(!titled("t9"));
    }

    /// #1694: a result longer than the sender's adapter takes in one handoff
    /// arrives with its start and where the whole is, never as a return that
    /// cannot be dispatched.
    #[test]
    fn a_long_result_of_the_new_engine_fits_the_senders_adapter() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, _, parent, mut profile) = paired_codex_handoff_fixture(&store);
        let rewrite = SessionKey::new(100, Some(10));
        store
            .ensure_session(rewrite, 100, &super::super::tests::defaults())
            .unwrap();
        let (call, _, _) = store
            .interaction_session_request_across(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "to-rewrite",
                rewrite,
                "Check the pull request.",
                &Default::default(),
                None,
                &profile,
                None,
                None,
            )
            .unwrap();
        let long = format!("start {} end", "ñ".repeat(9_000));
        let result = |event: &str, profile: &crate::interaction::InteractionConfig| {
            let applied = store
                .engine_flag_cross_return(
                    &call.id,
                    event,
                    false,
                    "Status.",
                    &long,
                    rewrite,
                    profile,
                    Some(true),
                )
                .unwrap();
            let CrossReturn::Applied(i, _) = applied else {
                panic!("{applied:?}");
            };
            *i
        };
        assert!(result("codex", &profile).text.ends_with(" end"));
        profile.targets[0].harness = Some(crate::execution::Harness::Claude);
        let i = result("claude", &profile);
        assert!(i.text.contains("\n\nstart ñ") && i.text.ends_with(CROSS_SHORTENED));
        let author = json!({"kind":"session_result","local_request":call.id});
        assert!(crate::interaction::portable_handoff_packet(&i, &author).is_ok());
    }

    /// The ledger has the receipt of a return as soon as this store keeps it: one
    /// that waits to be sent when the Gateway is started again is sent then, once,
    /// whatever harness serves whoever asked; one that may have been sent is not.
    #[test]
    fn a_return_that_waits_is_sent_after_a_restart() {
        use crate::execution::Harness::{Claude, Codex};
        for (harness, sent) in [(Codex, false), (Claude, false), (Codex, true)] {
            let file = tempfile::NamedTempFile::new().unwrap();
            let open =
                || Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
            let store = open();
            let (caller, _, parent, mut profile) = paired_codex_handoff_fixture(&store);
            let rewrite = SessionKey::new(100, Some(10));
            store
                .ensure_session(rewrite, 100, &super::super::tests::defaults())
                .unwrap();
            let (call, _, _) = store
                .interaction_session_request_across(
                    caller.key,
                    100,
                    "native-7",
                    "parent-turn",
                    &parent.id,
                    "to-rewrite",
                    rewrite,
                    "Check the pull request.",
                    &Default::default(),
                    None,
                    &profile,
                    None,
                    None,
                )
                .unwrap();
            store
                .record_turn_finished(parent.local_turn.unwrap(), "completed", Some("I asked."))
                .unwrap();
            profile.targets[0].harness = Some(harness);
            let applied = store
                .engine_flag_cross_return(
                    &call.id,
                    "event",
                    false,
                    "Status.",
                    "It was cut.",
                    rewrite,
                    &profile,
                    Some(true),
                )
                .unwrap();
            let CrossReturn::Applied(i, _) = applied else {
                panic!("{applied:?}");
            };
            assert_eq!(i.phase, P::Queued);
            if sent {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE interaction_instructions SET phase='submitting' WHERE id=?1",
                        [&i.id],
                    )
                    .unwrap();
            }
            drop(store);
            let store = open();
            let again = store.requeue_rollout_originals(100, 16).unwrap();
            let again = again.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
            let due: &[&str] = if sent { &[] } else { &[&i.id] };
            assert_eq!(again, due, "{harness:?}");
            assert!(store.requeue_rollout_originals(100, 16).unwrap().is_empty());
        }
    }

    #[test]
    fn arbiter_topic_cannot_start_requests_or_goal_loops() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, mut profile) = paired_codex_handoff_fixture(&store);
        // The caller topic itself is the consult-only arbiter.
        profile.arbiter_topics = vec![arbiter_limits(7, 3, 10, 500, 500)];
        let onward = store.interaction_session_request_scoped(
            caller.key,
            100,
            "native-7",
            "parent-turn",
            &parent.id,
            "onward",
            target.key,
            "Please also check this",
            &Default::default(),
            None,
            Some(&profile),
            None,
            None,
            false,
        );
        assert!(
            onward
                .unwrap_err()
                .to_string()
                .contains("consult-only arbiter")
        );
        let goal = store.interaction_session_request_scoped(
            caller.key,
            100,
            "native-7",
            "parent-turn",
            &parent.id,
            "own-goal",
            caller.key,
            "/goal keep going",
            &Default::default(),
            Some(1),
            Some(&profile),
            None,
            None,
            true,
        );
        assert!(
            goal.unwrap_err()
                .to_string()
                .contains("consult-only arbiter")
        );
        assert!(handoff_notices(&store).is_empty());
    }

    /// Live 2026-12-11 (Refactor): a session's own goal, running in its
    /// Claude topic under the paired human's authority, consults an arbiter
    /// with the goal input as parent. The consultation is visible in both
    /// topics and attributed to the goal and its human origin, never as a
    /// human-typed input; arbiter limits still hold, and a goal that is no
    /// longer running has no authority left to consult.
    #[test]
    fn a_running_goal_consults_its_arbiter_attributed_to_the_goal() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, arbiter_topic, parent, mut profile) = paired_codex_handoff_fixture(&store);
        profile.arbiter_topics = vec![arbiter_limits(8, 3, 10, 500, 500)];
        let goal_topic = SessionKey::new(100, Some(10));
        store
            .ensure_session(goal_topic, 100, &super::super::tests::defaults())
            .unwrap();
        // The paired human's turn sets the goal of the Claude topic.
        let (_, goal, _) = store
            .interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "set-goal",
                goal_topic,
                "/goal Ship the refactor",
                &Default::default(),
                None,
                Some(&profile),
                None,
                None,
                true,
            )
            .unwrap();
        let (local, _) = store
            .begin_routed_portable(
                &goal,
                &TurnRequest {
                    session_key: goal_topic,
                    from_user_id: 100,
                    prompt: goal.text.clone(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap()
            .unwrap();
        let native = Uuid::now_v7().to_string();
        assert!(store.expose_routed_portable(
            &goal, local,
            &json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"}),
            &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
            true, Default::default(),
        ).unwrap());
        assert!(
            store
                .interaction_session_parent_eligible(&goal.id, 100)
                .unwrap()
        );
        let consult = |id: &str, question: &str, report: Option<bool>| {
            store.interaction_arbiter_request_scoped(
                goal_topic,
                100,
                &native,
                &goal.id,
                &goal.id,
                id,
                arbiter_topic.key,
                question,
                &Default::default(),
                Some(local),
                &profile,
                report,
                None,
                &arbiter_evidence(),
            )
        };
        // Arbiter limits are unchanged for a goal.
        assert!(
            consult("private", "Which design?", Some(false))
                .unwrap_err()
                .to_string()
                .contains("report_to_topic cannot be false")
        );
        assert!(
            consult("goal", "/goal keep going", None)
                .unwrap_err()
                .to_string()
                .contains("Goal and loop control")
        );
        let (call, child, fresh) = consult("consult", "Which design?", None).unwrap();
        assert!(fresh && call.report_to_topic);
        assert_eq!(call.parent_instruction, goal.id);
        let author = store.interaction_author(&child.id, 100).unwrap().unwrap();
        assert_eq!(author["arbiter_consultation"]["single_answer"], true);
        // Attributed to the goal under its human origin, never as human input.
        assert_eq!(author["human_parent"]["channel"], "local-session");
        assert_eq!(author["goal_parent"]["instruction"], goal.id);
        assert_eq!(author["goal_parent"]["kind"], "session_request");
        assert_eq!(
            author["goal_parent"]["human_parent"]["channel"],
            "conversation"
        );
        assert_eq!(author["authorized_human"], 100);
        assert!(author.get("claude_goal").is_none());
        let notices = handoff_notices(&store);
        assert!(
            notices
                .iter()
                .any(|(topic, kind, _)| *topic == 10 && kind == "handoff_request")
        );
        assert!(
            notices
                .iter()
                .any(|(topic, kind, _)| *topic == 8 && kind == "handoff_request")
        );
        assert_eq!(consultations(&store).len(), 1);
        // The goal may ask another owned topic visibly as well.
        let (other, _, _) = store
            .interaction_session_request_scoped(
                goal_topic,
                100,
                &native,
                &goal.id,
                &goal.id,
                "ask-caller",
                caller.key,
                "Please review the slice",
                &Default::default(),
                Some(local),
                Some(&profile),
                Some(true),
                None,
                false,
            )
            .unwrap();
        assert!(other.report_to_topic);
        // A goal whose turn ended carries no authority to consult.
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE turns SET status='completed' WHERE id=?1", [local])
            .unwrap();
        assert!(consult("after", "And now?", None).is_err());
        assert_eq!(consultations(&store).len(), 1);
    }

    #[test]
    fn arbiter_returns_exactly_one_answer_capped_at_its_token_limit() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, mut profile) = paired_codex_handoff_fixture(&store);
        profile.arbiter_topics = vec![arbiter_limits(8, 3, 10, 200, 3)];
        let (call, child, _) = store
            .interaction_arbiter_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "capped",
                target.key,
                "Which design?",
                &Default::default(),
                None,
                &profile,
                None,
                None,
                &arbiter_evidence(),
            )
            .unwrap();
        let delivery = result(&store, &target, &child);
        let returned = store
            .interaction_session_return_scoped(&delivery.id, 100, &profile)
            .unwrap()
            .expect("one answer returns");
        assert!(returned.text.contains("Arbiter answer: the single answer"));
        // "Selected dependency answer" keeps three tokens (twelve characters).
        assert!(returned.text.ends_with(&format!(
            "Selected dep{}",
            crate::interaction::arbiter::TRUNCATION_MARKER
        )));
        let author = store
            .interaction_author(&returned.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(author["arbiter_answer"]["truncated"], true);
        assert!(author.get("dependency_status").is_none());
        // The request is closed: the same or any later result returns nothing.
        assert!(
            store
                .interaction_session_return_scoped(&delivery.id, 100, &profile)
                .unwrap()
                .is_none()
        );
        let selected = store
            .interaction_session_selected(caller.key, 100, "native-7", &call.id)
            .unwrap();
        assert_eq!(selected.phase, "returned");
        let log = consultations(&store);
        assert_eq!(log[0]["answer_truncated"], true);
        assert!(log[0]["answered_at"].is_string());
        assert!(log[0]["answer_tokens"].as_i64().unwrap() > 3);
        // Both topics show the visible result.
        let results: Vec<_> = handoff_notices(&store)
            .into_iter()
            .filter(|(_, kind, _)| kind == "handoff_result")
            .map(|(topic, _, _)| topic)
            .collect();
        assert_eq!(results, vec![7, 8]);
    }

    #[test]
    fn open_arbiter_takes_plain_questions_and_returns_whole_answers() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, mut profile) = paired_codex_handoff_fixture(&store);
        profile.arbiter_topics = vec![crate::interaction::arbiter::ArbiterTopic {
            topic_id: 8,
            max_turn_minutes: Some(45),
            ..Default::default()
        }];
        let plain =
            crate::interaction::arbiter::ArbiterRequest::with_policy(None, None, false).unwrap();
        let consult = |id: &str, question: &str| {
            store.interaction_arbiter_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                id,
                target.key,
                question,
                &Default::default(),
                None,
                &profile,
                None,
                None,
                &plain,
            )
        };
        // No quota, no request cap: a long plain question is charged now.
        let long = "Read the deploy log and explain the failure. ".repeat(200);
        let (call, child, fresh) = consult("open", &long).unwrap();
        assert!(fresh && call.report_to_topic && call.hold.is_none());
        assert!(
            child
                .text
                .starts_with("[Arbiter consultation]\n\nQuestion:\nRead the deploy log")
        );
        let author = store.interaction_author(&child.id, 100).unwrap().unwrap();
        assert_eq!(author["arbiter_consultation"]["max_turn_minutes"], 45);
        assert_eq!(author["arbiter_consultation"]["single_answer"], true);
        // Goal and loop control stay refused.
        assert!(consult("loop", "/loop 5m keep checking").is_err());
        // The whole answer returns, once.
        let delivery = result(&store, &target, &child);
        let returned = store
            .interaction_session_return_scoped(&delivery.id, 100, &profile)
            .unwrap()
            .expect("one answer returns");
        assert!(
            !returned
                .text
                .contains(crate::interaction::arbiter::TRUNCATION_MARKER)
        );
        assert!(
            store
                .interaction_session_return_scoped(&delivery.id, 100, &profile)
                .unwrap()
                .is_none()
        );
        // A later question from the same original is another consultation.
        let (second, _, fresh) = consult("open-2", "And the rollback?").unwrap();
        assert!(fresh && second.hold.is_none() && second.id != call.id);
        let log = consultations(&store);
        assert_eq!(log.len(), 2);
        assert_eq!(log[1]["answer_truncated"], false);
        assert_eq!(
            store.arbiter_usage(100, caller.key, &profile).unwrap()[0]["day_used"],
            2
        );
    }

    #[test]
    fn arbiter_quota_holds_excess_until_the_next_window_instead_of_dropping() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, first_parent, mut profile) = paired_codex_handoff_fixture(&store);
        profile.arbiter_topics = vec![arbiter_limits(8, 1, 5, 200, 200)];
        let tomorrow =
            crate::interaction::arbiter::day_start(Utc::now()) + chrono::TimeDelta::days(1);
        let consult = |parent: &Instruction, turn: &str, id: &str| {
            store.interaction_arbiter_request_scoped(
                caller.key,
                100,
                "native-7",
                turn,
                &parent.id,
                id,
                target.key,
                "Which design?",
                &Default::default(),
                None,
                &profile,
                None,
                None,
                &arbiter_evidence(),
            )
        };
        let (first, _, _) = consult(&first_parent, "parent-turn", "first").unwrap();
        assert!(first.hold.is_none());
        let second_parent = paired_original(&store, &caller, "second-turn");
        let (second, held, fresh) = consult(&second_parent, "second-turn", "second").unwrap();
        assert!(fresh);
        let receipt = second
            .hold
            .as_ref()
            .expect("over quota is held, not dropped");
        assert!(receipt.automatic && receipt.phase == HoldPhase::Held);
        assert_eq!(
            receipt.spec.start,
            HoldStart::Single(HoldCondition::Time {
                not_before: tomorrow
            })
        );
        assert_eq!(held.phase, P::RetainedUnsent);
        // The Gateway-created hold does not break exact replay.
        assert!(!consult(&second_parent, "second-turn", "second").unwrap().2);
        let usage = store.arbiter_usage(100, caller.key, &profile).unwrap();
        assert_eq!(usage[0]["day_used"], 1);
        assert_eq!(consultations(&store).len(), 2);
        // Another caller topic has its own quota.
        assert_eq!(
            store
                .arbiter_usage(100, SessionKey::new(100, Some(10)), &profile)
                .unwrap()[0]["day_used"],
            0
        );
        // Canceling the held consultation releases its reserved window.
        store
            .settle_session_hold(100, &second.id, Utc::now(), false, None, &profile)
            .unwrap();
        let third_parent = paired_original(&store, &caller, "third-turn");
        let (third, _, _) = consult(&third_parent, "third-turn", "third").unwrap();
        assert_eq!(
            third.hold.as_ref().unwrap().spec.start,
            HoldStart::Single(HoldCondition::Time {
                not_before: tomorrow
            })
        );
        // The ordinary hold driver releases it once its window opens.
        let early = tomorrow - chrono::TimeDelta::seconds(1);
        assert!(
            store
                .release_session_hold(100, &third.id, early, false, false)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .release_session_hold(100, &third.id, tomorrow, false, false)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn quota_failed_target_returns_a_gateway_result_and_releases_the_arbiter_slot() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, mut profile) = paired_codex_handoff_fixture(&store);
        profile.arbiter_topics = vec![arbiter_limits(8, 1, 5, 200, 200)];
        let (call, child, fresh) = store
            .interaction_arbiter_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "quota",
                target.key,
                "Which design?",
                &Default::default(),
                None,
                &profile,
                None,
                None,
                &arbiter_evidence(),
            )
            .unwrap();
        assert!(fresh && call.hold.is_none());
        let used = |store: &Store| {
            store.arbiter_usage(100, caller.key, &profile).unwrap()[0]["day_used"].clone()
        };
        assert_eq!(used(&store), 1);
        let local = accept(&store, &target, &child, "helper-turn");
        // Another turn's failure selects nothing.
        assert!(
            !store
                .session_request_quota_failed(local + 1000, true)
                .unwrap()
        );
        assert!(store.session_request_quota_failed(local, true).unwrap());
        // Marking is idempotent and the slot is no longer charged.
        assert!(!store.session_request_quota_failed(local, true).unwrap());
        assert_eq!(used(&store), 0);
        let settled = store
            .interaction_session_selected(caller.key, 100, "native-7", &call.id)
            .unwrap();
        assert_eq!(settled.phase, "requested");
        let terminal = settled.held_terminal_result().unwrap();
        assert_eq!(terminal["origin"], "gateway_quota");
        assert_eq!(terminal["status"], "provider_quota");
        assert_eq!(terminal["before_work"], true);

        assert_eq!(
            store.settled_session_holds_to_return(100, 8).unwrap(),
            vec![call.id.clone()]
        );
        let returned = store
            .return_settled_session_hold(100, &call.id, &profile)
            .unwrap()
            .expect("the caller receives Gateway's result");
        assert_eq!(returned.target, caller.key);
        assert!(returned.text.contains(
            "Provider quota reached in the target topic: nothing was answered. Ask again later."
        ));
        let author = store
            .interaction_author(&returned.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(author["result_origin"], "gateway_quota");
        assert_eq!(author["result_status"], "provider_quota");
        assert_eq!(author["canonical_result"], terminal["result_id"]);
        assert!(
            store
                .interaction_session_input_allowed(&returned.id, 100)
                .unwrap()
        );
        let selected = store
            .interaction_session_selected(caller.key, 100, "native-7", &call.id)
            .unwrap();
        assert_eq!(selected.phase, "returned");
        assert_eq!(
            selected.return_instruction.as_deref(),
            Some(returned.id.as_str())
        );
        assert!(
            store
                .settled_session_holds_to_return(100, 8)
                .unwrap()
                .is_empty()
        );
        assert_eq!(used(&store), 0);
        // A consultation with a recorded arbiter answer stays charged.
        {
            let conn = store.conn.lock().unwrap();
            super::arbiter::record_answer_on(&conn, &call.id, 10, false, Utc::now()).unwrap();
        }
        assert_eq!(used(&store), 1);
    }

    fn handoff_kinds(store: &Store, session: i64) -> Vec<String> {
        let conn = store.conn.lock().unwrap();
        let mut query = conn
            .prepare(
                "SELECT kind FROM topic_publications
                 WHERE session_id=?1 AND kind LIKE 'handoff_%' ORDER BY id",
            )
            .unwrap();
        query
            .query_map([session], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn handoff_notices(store: &Store) -> Vec<(i64, String, String)> {
        let conn = store.conn.lock().unwrap();
        let mut query = conn
            .prepare(
                "SELECT s.thread_id,p.kind,p.body FROM topic_publications p
                 JOIN sessions s ON s.id=p.session_id WHERE p.kind LIKE 'handoff_%' ORDER BY p.id",
            )
            .unwrap();
        query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// Claim each ready publication in a topic as the drain would and mark
    /// it sent. Invalid ones are retired by the claim and never returned.
    fn drain_topic(store: &Store, topic: i64) -> Vec<(String, String)> {
        let mut sent = Vec::new();
        while let Some(p) = store
            .topic_publication_claim(SessionKey::new(100, Some(topic)), 100)
            .unwrap()
        {
            let parts = store
                .topic_publication_parts(p.id, std::slice::from_ref(&p.body))
                .unwrap();
            assert_eq!(parts.len(), 1);
            // The per-part send reservation applies the same scope again.
            assert!(store.topic_publication_reserve(p.id, 0).unwrap());
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE topic_publications SET phase='sent' WHERE id=?1",
                    [p.id],
                )
                .unwrap();
            sent.push((p.kind, p.body));
        }
        sent
    }

    #[test]
    fn a_human_original_enters_a_running_turn_whatever_started_it() {
        // Reproduction: an encargo from another topic is running in this
        // topic and the paired human writes to it. The original must enter
        // the running turn, also when a goal round or a return started it.
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, _, parent, profile) = paired_codex_handoff_fixture(&store);
        let target = SessionKey::new(100, Some(10));
        store
            .ensure_session(target, 100, &super::super::tests::defaults())
            .unwrap();
        let (_, root, _) = store
            .interaction_session_request_scoped(
                caller.key,
                100,
                caller.codex_thread_id.as_deref().unwrap(),
                "parent-turn",
                &parent.id,
                "encargo",
                target,
                "Slice the siren",
                &Default::default(),
                None,
                Some(&profile),
                Some(true),
                None,
                false,
            )
            .unwrap();
        let (local, _) = store
            .begin_routed_portable(
                &root,
                &TurnRequest {
                    session_key: target,
                    from_user_id: 100,
                    prompt: root.text.clone(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap()
            .unwrap();
        assert!(store.expose_routed_portable(
            &root, local,
            &json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"}),
            &json!({"native_session_id":Uuid::now_v7(),"native_session_scope":"a".repeat(64)}),
            true, Default::default(),
        ).unwrap());
        let started = std::time::Instant::now();
        assert!(store.human_steer_allowed(local, target, 100, true).unwrap());
        for kind in [
            "goal_continuation",
            "session_result",
            "rollout_continuation",
        ] {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_session_authors SET doc=json_set(doc,'$.kind',?2)
                     WHERE input_id=?1",
                    params![root.input_id, kind],
                )
                .unwrap();
            assert!(
                store.human_steer_allowed(local, target, 100, true).unwrap(),
                "{kind}"
            );
            assert!(
                store
                    .human_steer_allowed(local, target, 100, false)
                    .unwrap(),
                "{kind}"
            );
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // Live 2026-12-10: the live reply to an earlier steer is not the turn's
        // final answer; the next human original still enters the running turn
        // instead of waiting behind a native goal continuation it cannot reach.
        let answer = |item: &str| {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO interaction_native_messages(native_thread,native_turn,item_id,local_turn,phase,text,observed_at)
                     VALUES('fixture-native','fixture-turn',?1,?2,'final_answer','Answer','2026-12-10T15:54:34Z')",
                    params![item, local],
                )
                .unwrap();
        };
        answer(&format!(
            "claude-correction:{}:{}",
            Uuid::now_v7(),
            Uuid::now_v7()
        ));
        assert!(store.human_steer_allowed(local, target, 100, true).unwrap());
        answer("final");
        assert!(!store.human_steer_allowed(local, target, 100, true).unwrap());
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM interaction_native_messages WHERE local_turn=?1 AND item_id='final'",
                [local],
            )
            .unwrap();
        assert!(store.human_steer_allowed(local, target, 100, true).unwrap());
        // Work authorized for another human is never steered by this one.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_session_authors SET doc=json_set(doc,'$.authorized_human',7)
                 WHERE input_id=?1",
                params![root.input_id],
            )
            .unwrap();
        assert!(!store.human_steer_allowed(local, target, 100, true).unwrap());
    }

    #[test]
    fn claude_live_reply_returns_only_its_accepted_handoff() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, _, parent, profile) = paired_codex_handoff_fixture(&store);
        let (second_caller, _, second_parent, _) = paired_codex_handoff_from(&store, 9);
        let target = SessionKey::new(100, Some(10));
        let target_session = store
            .ensure_session(target, 100, &super::super::tests::defaults())
            .unwrap();
        let send = |caller: &SessionRecord, parent: &Instruction, id: &str, visible: bool| {
            store
                .interaction_session_request_scoped(
                    caller.key,
                    100,
                    caller.codex_thread_id.as_deref().unwrap(),
                    "parent-turn",
                    &parent.id,
                    id,
                    target,
                    "Scoped detail",
                    &Default::default(),
                    None,
                    Some(&profile),
                    Some(visible),
                    None,
                    false,
                )
                .unwrap()
        };
        let (_, root, _) = send(&caller, &parent, "long-running", true);
        let (call, detail, _) = send(&caller, &parent, "detail", false);
        let (other_call, other, _) = send(&second_caller, &second_parent, "other-detail", false);
        let (local, _) = store
            .begin_routed_portable(
                &root,
                &TurnRequest {
                    session_key: target,
                    from_user_id: 100,
                    prompt: root.text.clone(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap()
            .unwrap();
        assert!(store.expose_routed_portable(
            &root, local,
            &json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"}),
            &json!({"native_session_id":Uuid::now_v7(),"native_session_scope":"a".repeat(64)}),
            true, Default::default(),
        ).unwrap());
        for input in [&detail, &other] {
            store
                .interaction_transport(&input.id, 100, local, P::Steering, None)
                .unwrap();
            assert!(
                store
                    .routed_worker_steer_allowed(
                        &root,
                        local,
                        &input.id,
                        &target_session.cwd,
                        false,
                    )
                    .unwrap()
            );
        }
        store
            .acknowledge_claude_steer(&root, local, &[&detail.id, &other.id], None, false)
            .unwrap();
        for (selected, request, origin) in [
            (detail, call, caller.key),
            (other, other_call, second_caller.key),
        ] {
            let reply = format!(
                "The detail.\n<daimon-result>{}</daimon-result>",
                json!({"requests":selected.requests,"covered":[selected.id],
                    "completed":selected.requests,"deferred":[]})
            );
            let correction = Uuid::parse_str(&selected.id).unwrap();
            let reply_id = Uuid::now_v7();
            let results = store
                .record_live_claude_correction(&root, local, correction, reply_id, &reply)
                .unwrap();
            assert_eq!(results.len(), 1);
            assert!(results[0].completed);
            assert!(results[0].internal == Some(true));
            assert_eq!(results[0].request_id, request.target_instruction);
            let returned = store
                .interaction_session_return_scoped(&results[0].id, 100, &profile)
                .unwrap()
                .unwrap();
            assert_eq!(returned.target, origin);
            assert!(
                store
                    .record_live_claude_correction(&root, local, correction, reply_id, &reply,)
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(
            store.turn_status(local).unwrap().as_deref(),
            Some("running")
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM interaction_native_messages WHERE local_turn=?1
                 AND item_id LIKE 'claude-correction:%' AND internal_handoff=1",
                    [local],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            2
        );
    }

    #[test]
    fn visible_handoff_explains_wait_to_its_caller_only() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
        let (call, _, _) = store
            .interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "waiting-handoff",
                target.key,
                "Keep this exact request text",
                &Default::default(),
                None,
                Some(&profile),
                None,
                None,
                false,
            )
            .unwrap();
        for _ in 0..2 {
            store
                .describe_queued_handoff(&call, "waiting for the active turn to finish")
                .unwrap();
        }
        let notices = handoff_notices(&store);
        assert_eq!(notices.len(), 2);
        assert!(
            notices
                .iter()
                .all(|(_, _, body)| { body.ends_with("\n\nKeep this exact request text") })
        );
        assert!(notices.iter().any(|(topic, _, body)| {
            *topic == caller.key.thread_id && body.contains("waiting for the active turn to finish")
        }));
        assert!(notices.iter().any(|(topic, _, body)| {
            *topic == target.key.thread_id && body.contains(" · queued\n")
        }));
    }

    #[test]
    fn a_requeued_steer_posts_only_its_final_outcome_drained_early_or_not() {
        for (final_state, notice) in [
            ("failed", "failed without a completed result"),
            ("canceled", "canceled before it started"),
        ] {
            for drain_early in [false, true] {
                let file = tempfile::NamedTempFile::new().unwrap();
                let store =
                    Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
                let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
                let (_, child, _) = store
                    .interaction_session_request_scoped(
                        caller.key,
                        100,
                        "native-7",
                        "parent-turn",
                        &parent.id,
                        "steered",
                        target.key,
                        "Private helper detail",
                        &Default::default(),
                        None,
                        Some(&profile),
                        None,
                        None,
                        false,
                    )
                    .unwrap();
                let turn = || {
                    let local = store
                        .record_turn_started(
                            target.id,
                            &TurnRequest {
                                session_key: target.key,
                                from_user_id: 100,
                                prompt: child.text.clone(),
                                runtime_instructions: None,
                                attachments: vec![],
                                review_mode: None,
                                override_search_mode: None,
                            },
                        )
                        .unwrap();
                    store
                        .record_turn_native_thread(
                            local,
                            target.codex_thread_id.as_deref().unwrap(),
                        )
                        .unwrap();
                    local
                };
                let host = turn();
                store
                    .interaction_transport(&child.id, 100, host, P::Steering, None)
                    .unwrap();
                // The native side refused the steer: it goes back to the queue.
                assert!(
                    store
                        .interaction_requeue_steer(&child.id, 100, host)
                        .unwrap()
                );
                store.record_turn_finished(host, "completed", None).unwrap();
                let mut sent: Vec<(i64, String)> = Vec::new();
                let drain = |sent: &mut Vec<(i64, String)>| {
                    for topic in [7, 8] {
                        sent.extend(
                            drain_topic(&store, topic)
                                .into_iter()
                                .filter(|(kind, _)| kind == "handoff_outcome")
                                .map(|(_, body)| (topic, body)),
                        );
                    }
                };
                if drain_early {
                    drain(&mut sent);
                }
                let next = turn();
                store
                    .interaction_transport(&child.id, 100, next, P::Submitting, None)
                    .unwrap();
                if final_state == "failed" {
                    store
                        .interaction_transport(&child.id, 100, next, P::Accepted, Some("next"))
                        .unwrap();
                    store.record_turn_finished(next, "failed", None).unwrap();
                } else {
                    store
                        .interaction_transport(&child.id, 100, next, P::Cancelled, None)
                        .unwrap();
                }
                drain(&mut sent);
                assert_eq!(
                    sent,
                    vec![
                        (7, format!("✕ Request to #t8 · {notice}")),
                        (8, format!("✕ Request from #t7 · {notice}")),
                    ],
                    "{final_state}, drained early: {drain_early}"
                );
            }
        }
    }

    #[test]
    fn visible_handoff_terminal_outcomes_post_only_their_state_in_both_topics() {
        use crate::interaction::session_hold::HoldStart;
        use chrono::TimeDelta;

        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
        let send = |id: &str, hold: Option<HoldSpec>| {
            store
                .interaction_session_request_scoped(
                    caller.key,
                    100,
                    "native-7",
                    "parent-turn",
                    &parent.id,
                    id,
                    target.key,
                    "Private helper detail",
                    &Default::default(),
                    None,
                    Some(&profile),
                    None,
                    hold,
                    false,
                )
                .unwrap()
        };
        let outcomes = |store: &Store| -> Vec<(i64, String)> {
            handoff_notices(store)
                .into_iter()
                .filter(|(_, kind, _)| kind == "handoff_outcome")
                .map(|(topic, _, body)| (topic, body))
                .collect()
        };
        let started = |child: &Instruction| {
            let local = store
                .record_turn_started(
                    target.id,
                    &TurnRequest {
                        session_key: target.key,
                        from_user_id: 100,
                        prompt: child.text.clone(),
                        runtime_instructions: None,
                        attachments: vec![],
                        review_mode: None,
                        override_search_mode: None,
                    },
                )
                .unwrap();
            store
                .record_turn_native_thread(local, target.codex_thread_id.as_deref().unwrap())
                .unwrap();
            store
                .interaction_transport(&child.id, 100, local, P::Submitting, None)
                .unwrap();
            local
        };

        // Rejected before work: failed.
        let (_, rejected, _) = send("rejected", None);
        let local = started(&rejected);
        store
            .interaction_transport(&rejected.id, 100, local, P::Rejected, None)
            .unwrap();
        store.record_turn_finished(local, "failed", None).unwrap();
        assert_eq!(
            outcomes(&store),
            vec![
                (
                    7,
                    "✕ Request to #t8 · failed without a completed result".into()
                ),
                (
                    8,
                    "✕ Request from #t7 · failed without a completed result".into()
                ),
            ]
        );
        for topic in [7, 8] {
            assert_eq!(
                drain_topic(&store, topic).last().unwrap().0,
                "handoff_outcome"
            );
        }

        // Unknown submission: uncertain.
        let (_, uncertain, _) = send("uncertain", None);
        let local = started(&uncertain);
        store
            .interaction_transport(&uncertain.id, 100, local, P::Uncertain, None)
            .unwrap();
        assert_eq!(
            &outcomes(&store)[2..],
            &[
                (
                    7,
                    "✕ Request to #t8 · I couldn’t confirm it reached the conversation, so I didn’t send it again."
                        .into()
                ),
                (
                    8,
                    "✕ Request from #t7 · I couldn’t confirm it reached the conversation, so I didn’t send it again."
                        .into()
                ),
            ],
        );
        assert_eq!(outcomes(&store).len(), 4);

        // Accepted, then the native turn failed.
        let (_, failed, _) = send("failed", None);
        let local = accept(&store, &target, &failed, "failed-turn");
        assert_eq!(outcomes(&store).len(), 4);
        store.record_turn_finished(local, "failed", None).unwrap();
        assert_eq!(outcomes(&store).len(), 6);

        // A rejected input that is requeued is no longer terminal: its notice
        // is retired at claim time instead of reporting a false failure.
        let (_, requeued, _) = send("requeued", None);
        let local = started(&requeued);
        store
            .interaction_transport(&requeued.id, 100, local, P::Rejected, None)
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='queued' WHERE id=?1",
                [&requeued.id],
            )
            .unwrap();
        assert_eq!(outcomes(&store).len(), 8);

        // Hold cancellation and expiration.
        let now = Utc::now();
        let hold = || HoldSpec {
            start: HoldStart::Single(HoldCondition::Time {
                not_before: now + TimeDelta::minutes(30),
            }),
            expires_at: now + TimeDelta::hours(1),
        };
        send("canceled", Some(hold()));
        send("expired", Some(hold()));
        assert!(
            handoff_notices(&store)
                .iter()
                .any(|(_, _, body)| body.contains("held until its start condition"))
        );
        let by_client = |client: &str| {
            Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("local-session-request:{}:{}:{client}", caller.id, parent.id).as_bytes(),
            )
            .to_string()
        };
        store
            .settle_session_hold(100, &by_client("canceled"), now, false, None, &profile)
            .unwrap();
        store
            .settle_session_hold(
                100,
                &by_client("expired"),
                now + TimeDelta::hours(2),
                true,
                None,
                &profile,
            )
            .unwrap();
        let bodies: Vec<String> = outcomes(&store).into_iter().map(|(_, body)| body).collect();
        assert_eq!(bodies.len(), 12);
        assert!(bodies[8].ends_with("canceled before it started"));
        assert!(bodies[10].ends_with("expired before it started"));
        assert!(bodies.iter().all(|body| !body.contains("helper detail")));

        let sent7: Vec<_> = drain_topic(&store, 7)
            .into_iter()
            .filter(|(kind, _)| kind == "handoff_outcome")
            .collect();
        // uncertain, failed, canceled and expired; the requeued one is retired.
        assert_eq!(sent7.len(), 4);
        let sent8: Vec<_> = drain_topic(&store, 8)
            .into_iter()
            .filter(|(kind, _)| kind == "handoff_outcome")
            .collect();
        assert_eq!(sent8.len(), 4);

        // Its worker took it, then a Gateway restart interrupted it: it had
        // started, so it was never canceled before it started.
        let (_, interrupted, _) = send("interrupted", None);
        let local = started(&interrupted);
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions
                 SET doc=json_set(doc,'$.native_input_accepted',json('true')) WHERE id=?1",
                [&interrupted.id],
            )
            .unwrap();
        store
            .interaction_transport(&interrupted.id, 100, local, P::Cancelled, None)
            .unwrap();
        assert_eq!(
            &outcomes(&store)[12..],
            &[
                (
                    7,
                    "✕ Request to #t8 · stopped after it started, without a result".into()
                ),
                (
                    8,
                    "✕ Request from #t7 · stopped after it started, without a result".into()
                ),
            ]
        );
    }

    #[test]
    fn a_hold_settles_once_its_prerequisite_ended_for_good() {
        use crate::interaction::session_hold::{AfterOutcome, AfterRequest, HoldStart};
        use chrono::TimeDelta;

        #[derive(Clone, Copy, Debug, PartialEq)]
        enum End {
            AcceptedFailed,
            RejectedFailed,
            Completed,
            Canceled,
            // A rejected steer goes back to the queue; its host turn ended
            // before (true) or after (false) the rejection.
            SteerRequeued(bool),
        }
        #[derive(Debug, PartialEq)]
        enum Hold {
            Waits,
            Starts,
            Expires,
        }

        let now = Utc::now();
        let soon = now + TimeDelta::minutes(30);
        // What the request ended as, what the hold waits for (with a time
        // still to come under "all"), and what the hold then does; each in
        // its own store, as an original has at most 16 local dependencies.
        for (i, (end, outcome, later, expected)) in [
            (
                End::AcceptedFailed,
                AfterOutcome::Completed,
                false,
                Hold::Expires,
            ),
            (
                End::RejectedFailed,
                AfterOutcome::Completed,
                false,
                Hold::Expires,
            ),
            (End::AcceptedFailed, AfterOutcome::Any, false, Hold::Starts),
            (End::Completed, AfterOutcome::Completed, false, Hold::Starts),
            (End::Canceled, AfterOutcome::Any, false, Hold::Starts),
            (End::Canceled, AfterOutcome::Any, true, Hold::Waits),
            (
                End::SteerRequeued(true),
                AfterOutcome::Completed,
                false,
                Hold::Waits,
            ),
            (
                End::SteerRequeued(true),
                AfterOutcome::Any,
                false,
                Hold::Waits,
            ),
            (
                End::SteerRequeued(false),
                AfterOutcome::Completed,
                false,
                Hold::Waits,
            ),
            (
                End::SteerRequeued(false),
                AfterOutcome::Any,
                false,
                Hold::Waits,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let file = tempfile::NamedTempFile::new().unwrap();
            let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
            let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
            let send = |id: &str, hold: Option<HoldSpec>| {
                store
                    .interaction_session_request_scoped(
                        caller.key,
                        100,
                        "native-7",
                        "parent-turn",
                        &parent.id,
                        id,
                        target.key,
                        "Private helper detail",
                        &Default::default(),
                        None,
                        Some(&profile),
                        None,
                        hold,
                        false,
                    )
                    .unwrap()
            };
            let started = |child: &Instruction, phase: P| {
                let local = store
                    .record_turn_started(
                        target.id,
                        &TurnRequest {
                            session_key: target.key,
                            from_user_id: 100,
                            prompt: child.text.clone(),
                            runtime_instructions: None,
                            attachments: vec![],
                            review_mode: None,
                            override_search_mode: None,
                        },
                    )
                    .unwrap();
                store
                    .record_turn_native_thread(local, target.codex_thread_id.as_deref().unwrap())
                    .unwrap();
                store
                    .interaction_transport(&child.id, 100, local, phase, None)
                    .unwrap();
                local
            };
            let (first, child, _) = send(&format!("first-{i}"), None);
            let after = HoldCondition::Dependency {
                after_request: AfterRequest {
                    request_id: first.id.parse().unwrap(),
                    outcome,
                },
            };
            let start = if later {
                HoldStart::All {
                    all: vec![after, HoldCondition::Time { not_before: soon }],
                }
            } else {
                HoldStart::Single(after)
            };
            let (second, _, _) = send(
                &format!("second-{i}"),
                Some(HoldSpec {
                    start,
                    expires_at: now + TimeDelta::hours(10),
                }),
            );
            let held = || {
                store
                    .session_hold_inventory(100)
                    .unwrap()
                    .into_iter()
                    .find(|request| request.id == second.id)
            };
            let state = || -> Hold {
                let Some(hold) = held() else {
                    return Hold::Expires;
                };
                if store.session_hold_unreachable(&hold).unwrap() {
                    store
                        .settle_session_hold(100, &second.id, now, true, None, &profile)
                        .unwrap();
                    assert!(held().is_none(), "{end:?}: an unreachable hold stays");
                    return Hold::Expires;
                }
                if store
                    .release_session_hold(100, &second.id, now, false, false)
                    .unwrap()
                    .is_some()
                {
                    return Hold::Starts;
                }
                assert!(
                    store
                        .settle_session_hold(100, &second.id, now, true, None, &profile)
                        .unwrap()
                        .is_none()
                );
                Hold::Waits
            };
            assert_eq!(state(), Hold::Waits, "{end:?} before it ended");
            match end {
                End::AcceptedFailed | End::Completed => {
                    let local = accept(&store, &target, &child, &format!("turn-{i}"));
                    let status = if end == End::Completed {
                        "completed"
                    } else {
                        "failed"
                    };
                    store.record_turn_finished(local, status, None).unwrap();
                }
                End::RejectedFailed => {
                    let local = started(&child, P::Submitting);
                    store
                        .interaction_transport(&child.id, 100, local, P::Rejected, None)
                        .unwrap();
                    // While its turn runs, a rejected input may still be requeued.
                    assert_eq!(state(), Hold::Waits, "a rejection with its turn running");
                    store.record_turn_finished(local, "failed", None).unwrap();
                }
                End::Canceled => {
                    let local = started(&child, P::Submitting);
                    store
                        .interaction_transport(&child.id, 100, local, P::Cancelled, None)
                        .unwrap();
                    store
                        .record_turn_finished(local, "interrupted", None)
                        .unwrap();
                }
                End::SteerRequeued(turn_first) => {
                    let local = started(&child, P::Steering);
                    if turn_first {
                        store
                            .record_turn_finished(local, "completed", None)
                            .unwrap();
                        assert_eq!(state(), Hold::Waits, "a steer whose host turn ended");
                    }
                    assert!(
                        store
                            .interaction_requeue_steer(&child.id, 100, local)
                            .unwrap()
                    );
                    if !turn_first {
                        store.record_turn_finished(local, "failed", None).unwrap();
                    }
                    let input = store.interaction_instruction(&child.id, 100).unwrap();
                    assert_eq!(input.unwrap().phase, P::Queued);
                }
            }
            assert_eq!(state(), expected, "{end:?} for {outcome:?}, later {later}");
        }
    }

    #[test]
    fn routed_claude_work_carries_the_continuity_seed_until_a_carrying_turn_completes() -> Result<()>
    {
        use sha2::Digest as _;
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let (caller, _, parent, profile) = paired_codex_handoff_fixture(&store);
        let target = setup(&store, 10);
        let admission = |name, text| -> Result<(Instruction, TurnRequest)> {
            let (_, input, _) = store.interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                name,
                target.key,
                text,
                &Default::default(),
                None,
                Some(&profile),
                Some(false),
                None,
                false,
            )?;
            let request = TurnRequest {
                session_key: target.key,
                from_user_id: 100,
                prompt: input.text.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            Ok((input, request))
        };
        let text = "Observer summary of the Codex history.";
        let sha = format!("{:x}", sha2::Sha256::digest(text.as_bytes()));
        let id = "018f0c7e-0000-7000-8000-00000000c0e1";
        store.stage_continuity_seed(target.key, 100, target.id, id, &sha, text)?;
        let seed = store
            .pending_continuity_seed(target.key, target.id)?
            .unwrap();
        let prepared = |native: &str| json!({"native_session_id":native,"native_session_scope":"a".repeat(64)});

        let (first, request) = admission("first-claude-work", "Continue the project.")?;
        let (local, _) = store.begin_routed_portable(&first, &request)?.unwrap();
        let native = Uuid::new_v4().to_string();
        assert!(store.expose_routed_portable(
            &first,
            local,
            &json!({}),
            &prepared(&native),
            true,
            crate::store::RoutedStartupEvidence {
                continuity: Some(&seed),
                ..Default::default()
            }
        )?);
        let read = store
            .continuity_seed_status(target.key, 100, target.id, id)?
            .unwrap();
        assert_eq!(read["state"], "pending");
        assert_eq!(read["deliveries"][0]["local_turn"], local);
        assert_eq!(read["deliveries"][0]["input_id"], first.id);
        assert!(
            store
                .withdraw_continuity_seed(target.key, 100, target.id, id)
                .is_err()
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE turns SET status='completed' WHERE id=?1", [local])?;
        assert!(
            store
                .pending_continuity_seed(target.key, target.id)?
                .is_none()
        );
        assert_eq!(
            store
                .continuity_seed_status(target.key, 100, target.id, id)?
                .unwrap()["consumed_turn"],
            local
        );

        // A turn that selected the seed before it was consumed is not exposed.
        let (later, request) = admission("later-claude-work", "Next step.")?;
        let (local, _) = store.begin_routed_portable(&later, &request)?.unwrap();
        assert!(!store.expose_routed_portable(
            &later,
            local,
            &json!({}),
            &prepared(&native),
            true,
            crate::store::RoutedStartupEvidence {
                continuity: Some(&seed),
                ..Default::default()
            }
        )?);
        assert!(store.expose_routed_portable(
            &later,
            local,
            &json!({}),
            &prepared(&native),
            true,
            Default::default()
        )?);
        Ok(())
    }

    #[test]
    fn handoff_acknowledgement_keeps_the_original_unsent_and_fences_work() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let (caller, _, parent, profile) = paired_codex_handoff_fixture(&store);
        let target = setup(&store, 10);
        let admission = |name, text, visible| -> Result<(Instruction, TurnRequest)> {
            let (_, input, _) = store.interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                name,
                target.key,
                text,
                &Default::default(),
                None,
                Some(&profile),
                Some(visible),
                None,
                false,
            )?;
            let request = TurnRequest {
                session_key: target.key,
                from_user_id: 100,
                prompt: input.text.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            Ok((input, request))
        };
        let (first, request) = admission("ask-before-work", "Summarize the project.", true)?;
        let (local, paired) = store
            .begin_routed_portable_mode(&first, &request, true)?
            .unwrap();
        assert!(paired);
        let native = Uuid::new_v4().to_string();
        let prepared = json!({"native_session_id":native,"native_session_scope":"a".repeat(64)});
        assert!(store.expose_routed_portable(
            &first,
            local,
            &json!({}),
            &prepared,
            true,
            crate::store::RoutedStartupEvidence {
                handoff_acknowledgement: true,
                ..Default::default()
            }
        )?);
        assert_eq!(
            store
                .interaction_instruction(&first.id, 100)?
                .unwrap()
                .phase,
            P::Queued
        );
        let outcome = json!({"phase":"completed","sessionId":native,"text":"I will read the project.",
            "handoffAcknowledgement":{"question":"Which workspace?"}});
        store.finish_routed_handoff_acknowledgement(&first, local, &outcome, true)?;
        let observed =
            serde_json::to_value(store.handoff_acknowledgement(&first.id, 100)?.unwrap())?;
        assert_eq!(observed["phase"], "answered");
        assert_eq!(observed["native_session"], native);
        // A worker question is ordinary acknowledgement text; it does not gate work.
        assert!(observed["question"].is_null());
        assert_eq!(
            store
                .interaction_instruction(&first.id, 100)?
                .unwrap()
                .phase,
            P::RetainedUnsent
        );
        assert!(store.handoff_acknowledgement(&first.id, 101)?.is_none());
        assert!(
            store
                .finish_routed_handoff_acknowledgement(&first, local, &outcome, true)
                .is_err()
        );

        let send = |topic| -> Result<Vec<(String, bool)>> {
            let mut seen = vec![];
            let key = SessionKey::new(100, Some(topic));
            while let Some(p) = store.topic_publication_claim(key, 100)? {
                let parts = store.topic_publication_parts(p.id, std::slice::from_ref(&p.body))?;
                assert_eq!(parts.len(), 1);
                assert!(store.topic_publication_reserve(p.id, 0)?);
                store.topic_publication_receipt(p.id, 0, Some(1000 + p.id), false)?;
                store.topic_publication_finish(p.id)?;
                if p.kind == "handoff_acknowledgement" {
                    seen.push((p.body, p.direct));
                }
            }
            Ok(seen)
        };
        let destination = send(target.key.thread_id)?;
        assert_eq!(destination.len(), 1);
        assert!(destination[0].0.starts_with("← Response to request from #"));
        assert!(destination[0].0.ends_with("I will read the project."));
        let origin = send(caller.key.thread_id)?;
        assert_eq!(origin.len(), 1);
        assert!(origin[0].0.starts_with("→ Response from #"));
        assert!(send(target.key.thread_id)?.is_empty());
        assert!(send(caller.key.thread_id)?.is_empty());

        // Both publications are confirmed, so the original is admitted once.
        let released = store.requeue_acknowledged_handoffs(100, &[])?;
        assert_eq!(
            released.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            [first.id.as_str()]
        );
        assert!(store.requeue_acknowledged_handoffs(100, &[])?.is_empty());

        let (ready, work_request) = admission("ready-to-work", "Read the project.", true)?;
        let (ready_ack, _) = store
            .begin_routed_portable_mode(&ready, &work_request, true)?
            .unwrap();
        assert!(store.expose_routed_portable(
            &ready,
            ready_ack,
            &json!({}),
            &prepared,
            true,
            crate::store::RoutedStartupEvidence {
                handoff_acknowledgement: true,
                ..Default::default()
            }
        )?);
        let mut no_question = outcome.clone();
        no_question["handoffAcknowledgement"]["question"] = Value::Null;
        store.finish_routed_handoff_acknowledgement(&ready, ready_ack, &no_question, true)?;
        assert!(store.requeue_acknowledged_handoffs(100, &[])?.is_empty());
        assert_eq!(send(target.key.thread_id)?.len(), 1);
        assert!(store.requeue_acknowledged_handoffs(100, &[])?.is_empty());
        assert_eq!(send(caller.key.thread_id)?.len(), 1);

        let (private, request) = admission("private-ack", "Read only the draft.", false)?;
        let (local, _) = store
            .begin_routed_portable_mode(&private, &request, true)?
            .unwrap();
        assert!(store.expose_routed_portable(
            &private,
            local,
            &json!({}),
            &prepared,
            true,
            crate::store::RoutedStartupEvidence {
                handoff_acknowledgement: true,
                ..Default::default()
            }
        )?);
        store.finish_routed_handoff_acknowledgement(&private, local, &no_question, true)?;
        // Leave the destination's private acknowledgement exposed but without
        // a Telegram receipt. The other topic must never get a copy.
        let attempted = store.topic_publication_claim(target.key, 100)?.unwrap();
        assert_eq!(attempted.kind, "handoff_acknowledgement");
        assert_eq!(
            store
                .topic_publication_parts(attempted.id, std::slice::from_ref(&attempted.body))?
                .len(),
            1,
        );
        assert!(store.topic_publication_reserve(attempted.id, 0)?);
        assert!(send(caller.key.thread_id)?.is_empty());

        let (_, app, _) = store.interaction_session_request_scoped(
            caller.key,
            100,
            "native-7",
            "parent-turn",
            &parent.id,
            "no-telegram-work",
            target.key,
            "Read without Telegram.",
            &Default::default(),
            None,
            Some(&profile),
            Some(true),
            None,
            false,
        )?;
        let (app_ack, _) = store
            .begin_routed_portable_mode(&app, &work_request, true)?
            .unwrap();
        assert!(store.expose_routed_portable(
            &app,
            app_ack,
            &json!({}),
            &prepared,
            true,
            crate::store::RoutedStartupEvidence {
                handoff_acknowledgement: true,
                ..Default::default()
            },
        )?);
        let mut app_outcome = no_question.clone();
        app_outcome["text"] = json!("I can read this from the app.");
        store.finish_routed_handoff_acknowledgement(&app, app_ack, &app_outcome, false)?;
        {
            let conn = store.conn.lock().unwrap();
            let published: i64 = conn.query_row(
                "SELECT count(*) FROM visible_handoff_acknowledgements
                 WHERE body LIKE '%I can read this from the app.%' AND phase='ready'
                 AND wait_for_telegram=0",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(published, 2);
        }
        let (second, request) = admission("wait-for-native-proof", "Read the notes.", false)?;
        let (local, _) = store
            .begin_routed_portable_mode(&second, &request, true)?
            .unwrap();
        assert!(store.expose_routed_portable(
            &second,
            local,
            &json!({}),
            &prepared,
            true,
            crate::store::RoutedStartupEvidence {
                handoff_acknowledgement: true,
                ..Default::default()
            }
        )?);
        // The next writer may inspect the durable record, but cannot claim the
        // submitted acknowledgement again or convert it into work.
        let path = file.path();
        drop(store);
        let store = Store::open(path, &[100], &defaults)?;
        let conn = store.conn.lock().unwrap();
        assert!(acknowledgements::exists_on(&conn, &second.id)?);
        assert!(!acknowledgements::submit_on(
            &conn,
            &second.id,
            local,
            &store.instance_id,
            &native
        )?);
        assert_eq!(
            conn.query_row(
                "SELECT phase FROM topic_publications WHERE id=?1",
                [attempted.id],
                |row| row.get::<_, String>(0)
            )?,
            "uncertain"
        );
        let app_publications: i64 = conn.query_row(
            "SELECT count(*) FROM visible_handoff_acknowledgements
             WHERE wait_for_telegram=0 AND phase='ready'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(app_publications, 2);
        drop(conn);
        let observed =
            serde_json::to_value(store.handoff_acknowledgement(&second.id, 100)?.unwrap())?;
        assert_eq!(observed["phase"], "uncertain");

        let entry_page = store.interaction_presentation_list(100, caller.key, 0, 0)?;
        let ack = entry_page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| {
                source["kind"] == "integrator_handoff_acknowledgement"
                    && source["preview"]
                        .as_str()
                        .unwrap()
                        .contains("I can read this from the app.")
            })
            .unwrap();
        assert_eq!(ack["completed"], Value::Null);
        let inputs = store.requeue_acknowledged_handoffs(100, &[])?;
        assert_eq!(
            inputs.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            [ready.id.as_str(), app.id.as_str()]
        );
        // The earlier release belonged to the replaced writer; use one admitted now.
        let work = &inputs[0];
        assert_eq!(work.text, ready.text);
        assert!(work.local_turn.is_none());
        assert!(store.requeue_acknowledged_handoffs(100, &[])?.is_empty());
        assert!(
            store
                .begin_routed_portable_mode(work, &work_request, true)?
                .is_none()
        );
        let (local, _) = store.begin_routed_portable(work, &work_request)?.unwrap();
        assert_ne!(local, ready_ack);
        let wrong_scope = json!({"native_session_id":native,"native_session_scope":"b".repeat(64)});
        assert!(!store.expose_routed_portable(
            work,
            local,
            &json!({}),
            &wrong_scope,
            true,
            Default::default(),
        )?);
        assert!(store.expose_routed_portable(
            work,
            local,
            &json!({}),
            &prepared,
            true,
            Default::default(),
        )?);
        let submitted = store.interaction_instruction(&work.id, 100)?.unwrap();
        assert_eq!(submitted.phase, P::Submitting);
        assert_eq!(submitted.native_thread.as_deref(), Some(native.as_str()));
        assert!(store.requeue_acknowledged_handoffs(100, &[])?.is_empty());
        Ok(())
    }

    #[test]
    fn portable_handoff_result_is_announced_only_in_the_caller_topic() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
        let (call, child, _) = store
            .interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "result",
                target.key,
                "Scoped request",
                &Default::default(),
                None,
                Some(&profile),
                None,
                None,
                false,
            )
            .unwrap();
        assert!(call.report_to_topic);
        // Stand in for a portable worker turn: its report owns the destination.
        let delivery = {
            let helper_turn = format!("helper-turn-{}", child.id);
            let local = accept(&store, &target, &child, &helper_turn);
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE turns SET execution_harness='claude' WHERE id=?1",
                    [local],
                )
                .unwrap();
            let text = format!(
                "Portable answer\n<daimon-result>{}</daimon-result>",
                json!({"requests":child.requests,"covered":[child.id],"completed":child.requests})
            );
            store
                .interaction_record_result(
                    &child.id,
                    100,
                    local,
                    target.codex_thread_id.as_deref().unwrap(),
                    &helper_turn,
                    "answer",
                    &text,
                    true,
                )
                .unwrap()
                .remove(0)
        };
        assert!(
            store
                .interaction_session_return_scoped(&delivery.id, 100, &profile)
                .unwrap()
                .is_some()
        );
        let results: Vec<_> = handoff_notices(&store)
            .into_iter()
            .filter(|(_, kind, _)| kind == "handoff_result")
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, 7);
        assert!(
            results[0]
                .2
                .starts_with("← Result from #t8\n\nPortable answer")
        );
    }

    #[test]
    fn codex_target_handoff_is_visible_in_both_topics_by_default() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
        assert!(profile.supports_visible_handoff(target.key));
        assert!(profile.codex_visible_handoff(target.key));
        assert!(!profile.codex_visible_handoff(SessionKey::new(100, Some(10))));
        assert!(!profile.codex_visible_handoff(SessionKey::new(200, Some(8))));
        let labels = store.interaction_target_labels(&profile).unwrap();
        assert_eq!(labels[1]["visible_handoff"], true);
        let send = |id: &str, report: Option<bool>| {
            store.interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                id,
                target.key,
                "Check the DMK index",
                &Default::default(),
                None,
                Some(&profile),
                report,
                None,
                false,
            )
        };
        // An explicit opt-out stays private and queues no notice.
        let (private, _, _) = send("private", Some(false)).unwrap();
        assert!(!private.report_to_topic);
        assert!(handoff_notices(&store).is_empty());

        let (call, child, fresh) = send("visible", None).unwrap();
        assert!(fresh && call.report_to_topic);
        // Reusing the same request without the flag keeps its identity.
        assert!(!send("visible", None).unwrap().2);
        assert!(send("visible", Some(false)).is_err());
        assert_eq!(
            handoff_notices(&store),
            vec![
                (
                    7,
                    "handoff_request".into(),
                    "→ Request to #t8 · queued\n\nCheck the DMK index".into()
                ),
                (
                    8,
                    "handoff_request".into(),
                    "← Request from #t7 · queued\n\nCheck the DMK index".into()
                ),
            ]
        );
        assert_eq!(drain_topic(&store, 7).len(), 1);
        assert_eq!(drain_topic(&store, 8).len(), 1);

        let delivery = result(&store, &target, &child);
        let running: Vec<_> = handoff_notices(&store)
            .into_iter()
            .filter(|(_, kind, _)| kind == "handoff_running")
            .collect();
        assert_eq!(running.len(), 2);
        assert!(running[0].2.contains("#t8 started the request · running"));
        assert!(running[1].2.contains("request from #t7 · running"));
        // The result is published only after the canonical completed return.
        assert_eq!(drain_topic(&store, 7)[0].0, "handoff_running");
        assert!(
            store
                .interaction_session_return_scoped(&delivery.id, 100, &profile)
                .unwrap()
                .is_some()
        );
        let caller_sent = drain_topic(&store, 7);
        assert_eq!(caller_sent.len(), 1);
        assert_eq!(caller_sent[0].0, "handoff_result");
        assert!(
            caller_sent[0]
                .1
                .starts_with("← Result from #t8\n\nSelected dependency answer")
        );
        let target_sent = drain_topic(&store, 8);
        assert_eq!(
            target_sent
                .iter()
                .map(|(kind, _)| kind.as_str())
                .collect::<Vec<_>>(),
            ["handoff_running", "handoff_result"]
        );
        assert!(target_sent[1].1.starts_with("→ Result for #t7\n\n"));
        // The internal return keeps its private audience: no native or input
        // projection of the helper turn reaches either topic.
        let conn = store.conn.lock().unwrap();
        let other: i64 = conn
            .query_row(
                "SELECT count(*) FROM topic_publications WHERE kind NOT LIKE 'handoff_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(other, 0);
    }

    #[test]
    fn handoff_notices_stay_private_to_the_owner_and_portable_targets_announce_only_the_caller() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        let (caller, target, parent, profile) = paired_codex_handoff_fixture(&store);
        // A topic owned by another participant cannot receive a request at all.
        let foreign = SessionKey::new(100, Some(9));
        store
            .ensure_session(foreign, 101, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(foreign, "native-9").unwrap();
        let send = |id: &str, to: SessionKey, report: Option<bool>| {
            store.interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                id,
                to,
                "Scoped request",
                &Default::default(),
                None,
                Some(&profile),
                report,
                None,
                false,
            )
        };
        assert!(send("foreign", foreign, None).is_err());
        assert!(send("foreign-visible", foreign, Some(true)).is_err());
        assert!(handoff_notices(&store).is_empty());
        // A portable destination is also visible by default, but its own
        // report owns the destination side: only the caller is announced.
        let portable = store
            .ensure_session(
                SessionKey::new(100, Some(10)),
                100,
                &super::super::tests::defaults(),
            )
            .unwrap();
        let (call, _, _) = send("portable", portable.key, None).unwrap();
        assert!(call.report_to_topic);
        assert_eq!(handoff_kinds(&store, caller.id), ["handoff_request"]);
        assert!(handoff_kinds(&store, portable.id).is_empty());
        let (call, _, _) = send("portable-private", portable.key, Some(false)).unwrap();
        assert!(!call.report_to_topic);
        assert_eq!(handoff_kinds(&store, caller.id).len(), 1);
        assert!(drain_topic(&store, 7).len() == 1);
        // The owned Codex destination becomes visible by default.
        let (call, _, _) = send("visible", target.key, None).unwrap();
        assert!(call.report_to_topic);
        assert_eq!(handoff_notices(&store).len(), 3);
        // If the target topic changes owner before delivery, its notice is
        // retired at claim time and never reaches the other participant.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET creator_user_id=101 WHERE id=?1",
                [target.id],
            )
            .unwrap();
        assert!(drain_topic(&store, 8).is_empty());
        assert!(
            store
                .topic_publication_claim(SessionKey::new(100, Some(8)), 101)
                .unwrap()
                .is_none()
        );
        let phase: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT p.phase FROM topic_publications p WHERE p.session_id=?1",
                [target.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(phase, "retired");
        // The request no longer has an owned destination, so its caller
        // notice is fenced as well instead of announcing a foreign topic.
        assert!(drain_topic(&store, 7).is_empty());
    }

    #[test]
    fn a_goal_round_handoff_and_its_result_keep_host_access_while_its_goal_is_current() {
        // ITACA, 2026-12-13: a native goal re-arm round asked the Antigravity
        // topic for a review; the ACP topic refused it at preparation because
        // the handoff inherited no paired host access from the goal round.
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(10));
        let target = SessionKey::new(100, Some(11));
        for topic in [key, target] {
            store
                .ensure_session(topic, 100, &super::super::tests::defaults())
                .unwrap();
        }
        store.set_session_codex_thread(target, "native-11").unwrap();
        let cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":10,"name":"Refactor","harness":"claude"},
                {"topic_id":11,"name":"Codex"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        let round = store
            .claim_native_goal_rearm(&cfg, key, "ship it", None)
            .unwrap()
            .unwrap();
        store.gateway_goal_dispatched(&round.id).unwrap();
        let (local, host) = store
            .begin_routed_portable(
                &round,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: round.text.clone(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap()
            .unwrap();
        assert!(host, "the goal round itself has its topic's host access");
        let native = Uuid::now_v7().to_string();
        assert!(store.expose_routed_portable(
            &round, local,
            &json!({"beingRef":"fixture","embodimentId":"fixture","incarnationId":"fixture"}),
            &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
            true, Default::default(),
        ).unwrap());
        let (_, child, fresh) = store
            .interaction_session_request_scoped(
                key,
                100,
                &native,
                &round.id,
                &round.id,
                "review",
                target,
                "Please review the slice",
                &Default::default(),
                Some(local),
                Some(&cfg),
                None,
                None,
                false,
            )
            .unwrap();
        assert!(fresh);
        let (_, pending, _) = store
            .interaction_session_request_scoped(
                key,
                100,
                &native,
                &round.id,
                &round.id,
                "pending",
                target,
                "Please check the docs",
                &Default::default(),
                Some(local),
                Some(&cfg),
                None,
                None,
                false,
            )
            .unwrap();
        let inherits = |store: &Store, id: &str| {
            let conn = store.conn.lock().unwrap();
            let child = instruction_on(&conn, id, 100).unwrap();
            paired_request_parent_on(&conn, &child).unwrap()
        };
        assert!(inherits(&store, &child.id) && inherits(&store, &pending.id));
        // Its result returns to the goal topic with the same access.
        let helper = store.get_session(target).unwrap().unwrap();
        let reply = result(&store, &helper, &child);
        let returned = store
            .interaction_session_return_scoped(&reply.id, 100, &cfg)
            .unwrap()
            .unwrap();
        assert_eq!(returned.target, key);
        let result_inherits = |store: &Store| {
            let conn = store.conn.lock().unwrap();
            let returned = instruction_on(&conn, &returned.id, 100).unwrap();
            paired_result_parent_on(&conn, &returned).unwrap()
        };
        assert!(result_inherits(&store));
        // The round's turn ending does not revoke a handoff or result it already made.
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE turns SET status='completed' WHERE id=?1", [local])
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='accepted' WHERE id=?1",
                [&round.id],
            )
            .unwrap();
        assert!(inherits(&store, &pending.id));
        assert!(result_inherits(&store));
        // Clearing the goal revokes both.
        store
            .gateway_goal_status(key, 100, "cleared", None)
            .unwrap();
        assert!(!inherits(&store, &pending.id));
        assert!(!result_inherits(&store));
    }

    #[test]
    fn unpaired_parent_keeps_a_codex_handoff_private() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let caller = setup(&store, 7);
        let helper = setup(&store, 8);
        let parent = parent(&store, &caller);
        let profile = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":8,"name":"DMK"}]
        }))
        .unwrap();
        let send = |id: &str, report: Option<bool>| {
            store.interaction_session_request_scoped(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                id,
                helper.key,
                "Scoped request",
                &Default::default(),
                None,
                Some(&profile),
                report,
                None,
                false,
            )
        };
        assert!(send("explicit", Some(true)).is_err());
        let (call, _, _) = send("default", None).unwrap();
        assert!(!call.report_to_topic);
        assert!(handoff_notices(&store).is_empty());
    }

    #[test]
    fn codex_dependency_return_does_not_inherit_a_paired_claude_controller() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let caller = setup(&store, 7);
        let helper = setup(&store, 8);
        let parent = parent(&store, &caller);
        let (_, child, _) = store
            .interaction_session_request(
                caller.key,
                100,
                "native-7",
                "parent-turn",
                &parent.id,
                "question",
                helper.key,
                "Check this result.",
                &Default::default(),
            )
            .unwrap();
        let reply = result(&store, &helper, &child);
        let profile = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":"fixture","embodiment_id":"fixture"}}}
        }))
        .unwrap();
        let returned = store
            .interaction_session_return_scoped(&reply.id, 100, &profile)
            .unwrap()
            .unwrap();
        assert_eq!(
            returned.target_execution.as_ref().unwrap().harness,
            crate::execution::Harness::Claude,
        );
        let conn = store.conn.lock().unwrap();
        assert!(session_input_allowed_on(&conn, &returned.id, 100).unwrap());
        assert!(!paired_result_parent_on(&conn, &returned).unwrap());
        assert!(!controller_parent_eligible_on(&conn, 100, &returned).unwrap());
    }

    #[test]
    fn local_dependency_is_attributed_idempotent_bounded_and_returns_to_logical_caller() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let send = |client: &str, text: &str| {
            s.interaction_session_request(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                client,
                b.key,
                text,
                &closed,
            )
        };
        let (call, i, fresh) =
            send("selected-question", "A bounded session-authored question").unwrap();
        assert!(fresh);
        assert_eq!(
            s.interaction_author(&i.id, 100).unwrap().unwrap()["kind"],
            "session_request"
        );
        assert!(
            !send("selected-question", "A bounded session-authored question")
                .unwrap()
                .2
        );
        assert!(send("selected-question", "Changed question").is_err());
        assert!(
            s.interaction_session_request(
                a.key,
                100,
                "native-7",
                "foreign-turn",
                &p.id,
                "foreign",
                b.key,
                "Text",
                &closed
            )
            .is_err()
        );
        assert!(
            s.interaction_session_request(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                "self",
                a.key,
                "Text",
                &closed
            )
            .is_err()
        );
        for n in 1..MAX_LOCAL_SESSION_DEPENDENCIES {
            send(&format!("dependency-{n}"), "Another selected dependency").unwrap();
        }
        assert!(
            send("exhausted", "No unbounded fanout")
                .unwrap_err()
                .is::<SessionDependencyLimit>()
        );
        let d = result(&s, &b, &i);
        assert!(
            s.interaction_session_request(
                b.key,
                100,
                "native-8",
                &format!("helper-turn-{}", i.id),
                &i.id,
                "recursive",
                a.key,
                "Must not recurse",
                &closed
            )
            .is_err()
        );
        s.record_turn_finished(p.local_turn.unwrap(), "completed", None)
            .unwrap();
        s.set_session_codex_thread(a.key, "renewed-native-7")
            .unwrap();
        let returned = s.interaction_session_return(&d.id, 100).unwrap().unwrap();
        assert_eq!(returned.target, a.key);
        assert_eq!(returned.native_thread.as_deref(), Some("renewed-native-7"));
        assert_eq!(returned.requests, p.requests);
        assert_eq!(returned.origin, p.origin);
        assert_eq!(returned.admission_epoch.as_deref(), Some("initial"));
        let author = s.interaction_author(&returned.id, 100).unwrap().unwrap();
        assert_eq!(author["kind"], "session_result");
        assert_eq!(author["native_turn"], format!("helper-turn-{}", i.id));
        assert_eq!(author["local_request"], call.id);
        assert!(s.interaction_session_return(&d.id, 100).unwrap().is_none());
        s.interaction_withdraw_session_requests(a.key).unwrap();
        assert_eq!(
            s.interaction_instruction(&returned.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::RetainedUnsent
        );
        assert!(
            s.interaction_session_requests(a.key, 101, "renewed-native-7")
                .is_err()
        );
    }
    /// P1 "free the integrator" (2026-12-07 stability plan), store half: the
    /// integrator delegates, saves its continuation and yields its turn; two
    /// later human originals are served in the same topic while the helper
    /// still works; the late result returns exactly once, to the original
    /// that delegated it, carrying the saved continuation.
    #[test]
    fn yielded_integrator_takes_late_result_once_with_its_continuation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let integrator = setup(&s, 7);
        let helper = setup(&s, 8);
        let p = parent(&s, &integrator);
        let closed = tokio_util::sync::CancellationToken::new();
        let (call, i, fresh) = s
            .interaction_session_request(
                integrator.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                "ten-minute-helper",
                helper.key,
                "Run the long check and report",
                &closed,
            )
            .unwrap();
        assert!(fresh);
        let note = "When the check returns, compare it with the plan and answer the human.";
        // Only the delegating caller and parent may save it.
        assert!(
            !s.session_request_continuation(100, helper.key, &p.id, &call.id, note)
                .unwrap()
        );
        assert!(
            !s.session_request_continuation(100, integrator.key, "other", &call.id, note)
                .unwrap()
        );
        assert!(
            s.session_request_continuation(100, integrator.key, "", "", &"x".repeat(5000))
                .is_err()
        );
        assert!(
            s.session_request_continuation(100, integrator.key, &p.id, &call.id, note)
                .unwrap()
        );
        // The integrator yields: its turn ends while the helper keeps working.
        s.record_turn_finished(p.local_turn.unwrap(), "completed", None)
            .unwrap();
        // Two later human originals are served before the helper finishes.
        for n in 1..=2 {
            let later = s
                .interaction_admit(
                    &SourceInput {
                        telegram_files: vec![],
                        telegram_album_members: Vec::new(),
                        tribu_source: None,
                        transcription: None,
                        channel: "fixture".into(),
                        event_id: format!("human-later-{n}"),
                        update_id: None,
                        human_id: 100,
                        target_sessions: vec![integrator.id],
                        origin: ReturnRoute {
                            chat_id: 100,
                            thread_id: 1,
                            message_id: Some(10 + n),
                        },
                        text: format!("Later human message {n}"),
                    },
                    integrator.key,
                    RequestRelation::New,
                )
                .unwrap()
                .0;
            s.interaction_bind_epoch(&later.id, 100, "initial").unwrap();
            let local = accept(&s, &integrator, &later, &format!("later-turn-{n}"));
            s.record_turn_finished(local, "completed", None).unwrap();
            assert_eq!(
                s.interaction_instruction(&later.id, 100)
                    .unwrap()
                    .unwrap()
                    .phase,
                P::Accepted
            );
        }
        // The helper is still open; the late result returns once.
        assert_eq!(
            s.interaction_session_requests(integrator.key, 100, "native-7")
                .unwrap()
                .iter()
                .find(|r| r.id == call.id)
                .unwrap()
                .phase,
            "requested"
        );
        let late = result(&s, &helper, &i);
        let returned = s
            .interaction_session_return(&late.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(returned.target, integrator.key);
        assert_eq!(returned.requests, p.requests);
        assert_eq!(returned.origin, p.origin);
        let author = s.interaction_author(&returned.id, 100).unwrap().unwrap();
        assert_eq!(author["kind"], "session_result");
        assert_eq!(author["parent_instruction"], p.id);
        assert_eq!(author["local_request"], call.id);
        assert!(
            returned
                .text
                .contains(&format!("Your saved continuation for original {}", p.id))
        );
        assert!(returned.text.contains(note));
        assert!(
            s.interaction_session_return(&late.id, 100)
                .unwrap()
                .is_none()
        );
        // A returned dependency takes no new continuation.
        assert!(
            !s.session_request_continuation(100, integrator.key, &p.id, &call.id, "late")
                .unwrap()
        );
    }

    /// Yield, return and answer: the caller delegates, optionally saves a
    /// continuation and ends its turn; the returned answer wakes it in a new
    /// turn, optionally with a direct human message steered into that turn.
    /// Returns the deliveries the follow-up answer reserves.
    fn continuation_follow_up(
        saved: bool,
        steered: bool,
        claim: impl Fn(&Instruction, &Instruction, Option<&Instruction>) -> Value,
    ) -> (
        Instruction,
        Option<Instruction>,
        Vec<crate::interaction::Delivery>,
    ) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let integrator = setup(&s, 7);
        let helper = setup(&s, 8);
        let p = parent(&s, &integrator);
        let closed = tokio_util::sync::CancellationToken::new();
        let (call, i, _) = s
            .interaction_session_request(
                integrator.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                "yielded-helper",
                helper.key,
                "Take the package and report",
                &closed,
            )
            .unwrap();
        if saved {
            assert!(
                s.session_request_continuation(
                    100,
                    integrator.key,
                    &p.id,
                    &call.id,
                    "When the helper answers, tell the human what it takes and leaves."
                )
                .unwrap()
            );
        }
        s.record_turn_finished(p.local_turn.unwrap(), "completed", None)
            .unwrap();
        let late = result(&s, &helper, &i);
        let returned = s
            .interaction_session_return(&late.id, 100)
            .unwrap()
            .unwrap();
        let wake = "follow-up-turn";
        let local = accept(&s, &integrator, &returned, wake);
        let human = steered.then(|| {
            let h = s
                .interaction_admit(
                    &SourceInput {
                        telegram_files: vec![],
                        telegram_album_members: Vec::new(),
                        tribu_source: None,
                        transcription: None,
                        channel: "fixture".into(),
                        event_id: "human-steered".into(),
                        update_id: None,
                        human_id: 100,
                        target_sessions: vec![integrator.id],
                        origin: ReturnRoute {
                            chat_id: 100,
                            thread_id: 1,
                            message_id: Some(20),
                        },
                        text: "Also try it with a sung voice".into(),
                    },
                    integrator.key,
                    RequestRelation::New,
                )
                .unwrap()
                .0;
            s.interaction_bind_epoch(&h.id, 100, "initial").unwrap();
            s.interaction_transport(&h.id, 100, local, P::Submitting, None)
                .unwrap();
            s.interaction_transport(&h.id, 100, local, P::Accepted, Some(wake))
                .unwrap();
            s.interaction_instruction(&h.id, 100).unwrap().unwrap()
        });
        let returned = s
            .interaction_instruction(&returned.id, 100)
            .unwrap()
            .unwrap();
        let text = format!(
            "What the helper takes and leaves.\n<daimon-result>{}</daimon-result>",
            claim(&p, &returned, human.as_ref())
        );
        let deliveries = s
            .interaction_record_result(
                &returned.id,
                100,
                local,
                integrator.codex_thread_id.as_deref().unwrap(),
                wake,
                "answer",
                &text,
                false,
            )
            .unwrap();
        (p, human, deliveries)
    }

    /// Row shape b3d9e836: the follow-up covers only the returned answer and
    /// completes the parent request. With a saved continuation it is the
    /// promised answer to the human original; without one it stays internal.
    #[test]
    fn continuation_return_answers_the_human_original_it_was_promised_to() {
        let claim = |p: &Instruction, r: &Instruction, _: Option<&Instruction>| json!({"requests":p.requests,"covered":[r.id],"completed":p.requests,"deferred":[]});
        let (p, _, deliveries) = continuation_follow_up(true, false, claim);
        assert_eq!(deliveries.len(), 1);
        let d = &deliveries[0];
        assert_eq!(d.internal, Some(false));
        assert_eq!(d.request_id, p.id);
        assert_eq!(d.origin, p.origin); // replies to (quotes) the human original
        assert!(d.covered.contains(&p.id));
        assert!(d.current && d.completed);
        assert!(!d.body.contains("daimon-result"));

        let (_, _, deliveries) = continuation_follow_up(false, false, claim);
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].internal, Some(true));
    }

    /// Row shape 348df075: a human message steered into the wakeup is
    /// covered, but the declaration lists only the parent request (deferred).
    /// Both originals are answered by one public reply.
    #[test]
    fn covered_human_message_is_answered_even_when_its_request_is_not_listed() {
        let claim = |p: &Instruction, r: &Instruction, h: Option<&Instruction>| json!({"requests":p.requests,"covered":[r.id, h.unwrap().id],"completed":[],"deferred":p.requests});
        let (p, human, deliveries) = continuation_follow_up(true, true, claim);
        let human = human.unwrap();
        assert_eq!(deliveries.len(), 1);
        let d = &deliveries[0];
        assert_eq!(d.internal, Some(false));
        assert!(d.requests().contains(&p.id) && d.requests().contains(&human.id));
        assert!(d.covered.contains(&p.id) && d.covered.contains(&human.id));
        assert!(!d.completed);

        // Without a continuation the return stays internal, but the steered
        // human message still gets its own public answer.
        let (p, human, deliveries) = continuation_follow_up(false, true, claim);
        let human = human.unwrap();
        let public: Vec<_> = deliveries
            .iter()
            .filter(|d| d.internal == Some(false))
            .collect();
        assert_eq!(public.len(), 1);
        assert_eq!(public[0].requests(), std::slice::from_ref(&human.id));
        assert_eq!(public[0].origin.message_id, Some(20));
        assert!(
            deliveries
                .iter()
                .any(|d| d.internal == Some(true) && d.request_id == p.id)
        );
    }

    #[test]
    fn dependency_author_and_admission_commit_atomically_and_retired_or_withdrawn_calls_do_not_return()
     {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let send = |client: &str| {
            s.interaction_session_request(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                client,
                b.key,
                "Selected question",
                &closed,
            )
        };
        s.conn.lock().unwrap().execute_batch("CREATE TRIGGER fail_author BEFORE INSERT ON interaction_session_authors BEGIN SELECT RAISE(ABORT,'synthetic author write failure'); END;").unwrap();
        assert!(send("atomic").is_err());
        assert_eq!(s.interaction_recent(100, b.key).unwrap().len(), 0);
        s.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_author;")
            .unwrap();
        let (_, i, _) = send("withdraw").unwrap();
        let d = result(&s, &b, &i);
        s.interaction_withdraw_session_requests(a.key).unwrap();
        assert!(s.interaction_session_return(&d.id, 100).unwrap().is_none());
        assert!(send("new-id-after-withdrawal").is_err());
    }
    #[test]
    fn retired_dependency_cannot_return_or_create_a_new_grant() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let send = |client: &str| {
            s.interaction_session_request(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                client,
                b.key,
                "Selected question",
                &closed,
            )
        };
        let (_, i, _) = send("retire").unwrap();
        let d = result(&s, &b, &i);
        s.save_bot_state("stop_admission_epoch:100", "synthetic-retired-generation")
            .unwrap();
        assert!(s.interaction_session_return(&d.id, 100).unwrap().is_none());
        assert!(send("new-after-retire").is_err());
    }
    #[test]
    fn onward_result_survives_loss_of_the_original_collector() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let c = setup(&s, 9);
        let original: crate::telegram::Update = serde_json::from_value(json!({
            "update_id": 10, "direct_human_text": true,
            "message": {"message_id":10, "message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"private"}, "text":"Coordinate the current task."}
        }))
        .unwrap();
        s.admit_update(&original).unwrap();
        let local = s
            .record_turn_started(
                a.id,
                &TurnRequest {
                    session_key: a.key,
                    from_user_id: 100,
                    prompt: "Coordinate the current task.".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        s.record_turn_native_thread(local, "native-7").unwrap();
        s.begin_update(10).unwrap();
        s.begin_update_steer(10, local).unwrap();
        s.native_direct_input_receipt(a.key, 100, local, "paired-turn", "telegram:100:100:10", 55)
            .unwrap();
        s.accept_update_steer(10).unwrap();
        let parent_id: String = s
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT instruction FROM interaction_direct_parents",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let open = tokio_util::sync::CancellationToken::new();
        let (_, hop, _) = s
            .interaction_session_request(
                a.key,
                100,
                "native-7",
                "paired-turn",
                &parent_id,
                "first-hop",
                b.key,
                "Coordinate the task.",
                &open,
            )
            .unwrap();
        accept(&s, &b, &hop, "first-hop-turn");
        let (call, helper, _) = s
            .interaction_session_request(
                b.key,
                100,
                "native-8",
                "first-hop-turn",
                &hop.id,
                "onward-hop",
                c.key,
                "Check the result.",
                &open,
            )
            .unwrap();
        let delivery = result(&s, &c, &helper);
        s.record_turn_finished(local, "failed", None).unwrap();
        s.finish_update_turn(10, false).unwrap();
        s.record_native_message(
            local,
            "native-7",
            "other-turn",
            "unrelated-final",
            Some("final_answer"),
            "Different native turn.",
        )
        .unwrap();
        assert!(
            s.interaction_session_return(&delivery.id, 100)
                .unwrap()
                .is_none()
        );
        s.record_native_message(
            local,
            "native-7",
            "paired-turn",
            "paired-final",
            Some("final_answer"),
            "The accepted original reached a final answer.",
        )
        .unwrap();
        let returned = s
            .interaction_session_return(&delivery.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(returned.target, b.key);
        assert_eq!(
            s.interaction_session_selected(b.key, 100, "native-8", &call.id)
                .unwrap()
                .phase,
            "returned"
        );
        assert!(
            s.interaction_session_input_allowed(&returned.id, 100)
                .unwrap()
        );
        assert!(
            s.interaction_session_return(&delivery.id, 100)
                .unwrap()
                .is_none()
        );
        assert!(
            s.interaction_session_request(
                b.key,
                100,
                "native-8",
                "first-hop-turn",
                &hop.id,
                "new-hop",
                c.key,
                "Do new work.",
                &open,
            )
            .is_err()
        );
    }

    #[test]
    fn completed_canonical_dependency_recovers_after_restart_without_replaying_helper() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let s = Store::open(file.path(), &[100], &defaults).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let (call, i, _) = s
            .interaction_session_request(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                "recover",
                b.key,
                "Selected question",
                &closed,
            )
            .unwrap();
        let _d = result(&s, &b, &i);
        let helper = s.interaction_instruction(&i.id, 100).unwrap().unwrap();
        s.record_turn_finished(p.local_turn.unwrap(), "completed", None)
            .unwrap();
        s.record_turn_finished(helper.local_turn.unwrap(), "completed", None)
            .unwrap();
        drop(s);
        // Canonical item+delivery committed, return admission had not run.
        let s = Store::open(file.path(), &[100], &defaults).unwrap();
        assert_eq!(
            s.interaction_session_requests(a.key, 100, "native-7")
                .unwrap()[0]
                .phase,
            "requested"
        );
        {
            let conn = s.conn.lock().unwrap();
            for n in 0..17 {
                let mut later = call.clone();
                later.id = format!("retained-later-{n}");
                later.target_instruction = format!("historical-helper-{n}");
                conn.execute("INSERT INTO interaction_session_requests VALUES(?1,100,100,7,?2,?3,'withdrawn',?4)",params![later.id,p.id,later.target_instruction,serde_json::to_string(&later).unwrap()]).unwrap();
            }
        }
        assert!(
            !s.interaction_session_requests(a.key, 100, "native-7")
                .unwrap()
                .iter()
                .any(|c| c.id == call.id)
        );
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        assert!(
            s.interaction_session_recover(a.key, 100, "native-7", &call.id, &cancelled)
                .is_err()
        );
        assert_eq!(
            s.interaction_session_selected(a.key, 100, "native-7", &call.id)
                .unwrap()
                .phase,
            "requested"
        );
        let returned = s
            .interaction_session_recover(a.key, 100, "native-7", &call.id, &closed)
            .unwrap()
            .unwrap();
        assert_eq!(returned.requests, p.requests);
        assert!(
            s.interaction_session_recover(a.key, 100, "native-7", &call.id, &closed)
                .unwrap()
                .is_none()
        );
        let conn = s.conn.lock().unwrap();
        let count: i64 = conn
            .query_row("SELECT count(*) FROM interaction_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let turns: i64 = conn
            .query_row("SELECT count(*) FROM turns", [], |r| r.get(0))
            .unwrap();
        assert_eq!(turns, 2);
    }
}
