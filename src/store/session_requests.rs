//! Attributed, bounded local session dependencies, separate from human speech.
use super::*;
use crate::interaction::session_hold::{HoldPhase, HoldReceipt};
use crate::interaction::{Instruction, RequestRelation, SourceInput};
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
    /// Its obligation. One a conversation of the new core asked names its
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
    // One rule (review r9): the new core's emitter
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
        // the new core, so only the request and the caller's parent are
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
pub(crate) const NEW_ENGINE_CHANNEL: &str = "new-core-conversation";
/// The author kind of that parent: the conversation itself asks.
const NEW_ENGINE_AUTHOR: &str = "new_engine_conversation";

/// A parent retained for the requests of a conversation the new core owns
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
        across: bool,
        ledger_open: Option<&[String]>,
    ) -> Result<(SessionRequest, Instruction, bool)> {
        // Consult-only arbiter topics: refuse before any durable effect.
        anyhow::ensure!(
            config.is_none_or(|cfg| cfg.arbiter(caller).is_none()),
            "A consult-only arbiter topic answers once and cannot start requests"
        );
        anyhow::ensure!(
            config.is_none_or(|cfg| cfg.arbiter(target).is_none()),
            "An arbiter topic takes no request of the Gateway"
        );
        if caller == target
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
            // A conversation of the new core (#1728) has no native turn here:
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
        let root = coordination_root_on(&tx, human, &p)?
            .context("Local coordination needs a current human original or its first helper")?;
        let onward = root.id != p.id;
        anyhow::ensure!(
            !onward || (target != root.target && report_to_topic != Some(true)),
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
                !onward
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
        // A conversation of the new core stands every request on the human
        // original of its turn, and one original may drive a long goal with
        // many sequential rounds (Ratios, 2026-12-20). The core bounds its own
        // consultations (chain depth, loop brake, budget), so for it the limit
        // is how many are still open on that original, as the ledger says
        // (`ledger_open`), not how many it ever made: a returned or withdrawn
        // one frees its place. This Gateway's own turns keep the lifetime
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
            hold: None,
            admitted_instruction: None,
            continuation: None,
            quota_return: None,
            phase: "requested".into(),
        };
        let mut author = json!({"kind":"session_request","session":caller,"native_thread":native,"native_turn":turn,"parent_instruction":parent,"local_request":id,"authorized_human":human, "human_parent":{"channel":original.channel,"input_ref":super::dialogue::source_reference(&original),"origin":original.origin}});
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
    /// of the human, nor what a move closed.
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
    /// the human authorized; null for a conversation of the new core that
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
                // A conversation of the new core asked on its own: known to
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
            // A Stop of this Gateway's topics does not stop a conversation of
            // the new core: its request is not withdrawn for it, it is told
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
    /// The inert session of a topic born on the new core, bound to `human`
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

    /// What a request of a conversation the new core owns stands on here
    /// (#1728), retained as its accepted parent: the paired human's own
    /// Telegram message in that topic when the asking turn serves one
    /// (`update`), else the conversation itself, one parent per admission
    /// epoch, so the limit of open requests counts all it asked on its own.
    /// None when the new core does not own the caller (`anchor` is none)
    /// and no message of the human is behind the request.
    ///
    /// `anchor`: one born on the new core (a topic the new core created)
    /// never had a session in this store, and the parent is retained against
    /// one: it gets an inert anchor, with no native thread and a fresh start
    /// forced, which no worker of this Gateway ever runs (the flag routes the
    /// topic's input to the new core). A session of another owner is never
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
    /// the new core, with its target's instruction: the target it is bound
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

    /// How a request of a conversation of the new core stands here: its
    /// helper's results, and why it has none. None once it is no longer
    /// requested. `off`: this Gateway is switched off, and starts nothing: what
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
                    "The human's Stop of the Gateway's topics cut it after it started. \
                 Check what it did before asking again."
                } else {
                    "The human's Stop of the Gateway's topics came before it started: \
                 nothing ran. Ask again once the topic works again."
                }
                .into(),
            )
        } else {
            // It carries no hold: it asks for none, and the hold of a quota
            // refusal needs a parent bound to a turn of this Gateway, so that
            // refusal decides it (above).
            match target.phase {
                Phase::Queued => S::Queued,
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

/// The inert session a conversation born on the new core stands on here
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
                    review_mode: None,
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

    /// A conversation born on the new core (a topic the new core created,
    /// BrainStorm, 2026-12-20) has no session in this store. Its request to
    /// a topic of this Gateway, named by that topic's whole title, stands on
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

    /// A conversation of the new core asks with no message of the human: the
    /// request is its own, on nobody's behalf, and the topic works on it with
    /// its ordinary access. Only while the flag says the new core owns it.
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

        // How it stands, also after a restart, and a Stop of the Gateway's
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

    #[test]
    fn arbiter_topic_cannot_start_requests() {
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
        );
        assert!(
            onward
                .unwrap_err()
                .to_string()
                .contains("consult-only arbiter")
        );
        assert!(handoff_notices(&store).is_empty());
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
        // The result is published only after the canonical completed return.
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
            ["handoff_result"]
        );
        assert!(target_sent[0].1.starts_with("→ Result for #t7\n\n"));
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
    fn a_request_to_the_new_engine_names_its_human_original_from_this_record() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (caller, helper, parent, profile) = paired_codex_handoff_fixture(&store);
        let rewrite = SessionKey::new(100, Some(10));
        store
            .ensure_session(rewrite, 100, &super::super::tests::defaults())
            .unwrap();
        let across = |from: &SessionRecord, native: &str, turn: &str, parent: &str| {
            store.session_request_admission(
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
                Some(&profile),
                None,
                true,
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
            store.session_request_admission(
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
                Some(&profile),
                report,
                true,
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

    #[test]
    fn local_dependency_is_attributed_idempotent_bounded_and_returns_to_logical_caller() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let send = |client: &str, text: &str| {
            s.interaction_session_request_scoped(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                client,
                b.key,
                text,
                &closed,
                None,
                None,
                None,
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
            s.interaction_session_request_scoped(
                a.key,
                100,
                "native-7",
                "foreign-turn",
                &p.id,
                "foreign",
                b.key,
                "Text",
                &closed,
                None,
                None,
                None,
            )
            .is_err()
        );
        assert!(
            s.interaction_session_request_scoped(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                "self",
                a.key,
                "Text",
                &closed,
                None,
                None,
                None,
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
            s.interaction_session_request_scoped(
                b.key,
                100,
                "native-8",
                &format!("helper-turn-{}", i.id),
                &i.id,
                "recursive",
                a.key,
                "Must not recurse",
                &closed,
                None,
                None,
                None,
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
    }

    #[test]
    fn the_author_and_the_admission_of_a_dependency_commit_together() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let a = setup(&s, 7);
        let b = setup(&s, 8);
        let p = parent(&s, &a);
        let closed = tokio_util::sync::CancellationToken::new();
        let send = |client: &str| {
            s.interaction_session_request_scoped(
                a.key,
                100,
                "native-7",
                "parent-turn",
                &p.id,
                client,
                b.key,
                "Selected question",
                &closed,
                None,
                None,
                None,
            )
        };
        s.conn.lock().unwrap().execute_batch("CREATE TRIGGER fail_author BEFORE INSERT ON interaction_session_authors BEGIN SELECT RAISE(ABORT,'synthetic author write failure'); END;").unwrap();
        assert!(send("atomic").is_err());
        let admitted = || -> i64 {
            s.conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM interaction_instructions WHERE session_id=?1",
                    [b.id],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(admitted(), 0);
        s.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_author;")
            .unwrap();
        // The same call goes through afterwards, once.
        assert!(send("atomic").unwrap().2);
        assert_eq!(admitted(), 1);
    }
}
