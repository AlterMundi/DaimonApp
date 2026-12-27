//! Atomically decide retained handoffs without starting a model to evaluate them.
use super::*;
use crate::interaction::TransportPhase;
use crate::interaction::session_hold::{AfterOutcome, AfterRequest};
use chrono::{DateTime, Utc};
use rusqlite::TransactionBehavior;

impl Store {
    /// Whether this held request can no longer start (see `unreachable_on`).
    pub(crate) fn session_hold_unreachable(&self, hold: &SessionRequest) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        unreachable_on(&conn, hold)
    }

    pub(crate) fn session_hold_inventory(&self, human: i64) -> Result<Vec<SessionRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT c.doc,c.phase FROM interaction_session_requests c
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             WHERE c.human_id=?1 AND json_extract(c.doc,'$.hold.phase')='held'
               AND c.phase='requested'
             ORDER BY c.rowid",
        )?;
        query
            .query_map([human], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?
            .map(|row| {
                let (doc, phase) = row?;
                let mut request: SessionRequest = serde_json::from_str(&doc)?;
                request.phase = phase;
                Ok(request)
            })
            .collect()
    }

    pub(crate) fn topic_session_holds(
        &self,
        human: i64,
        topic: SessionKey,
        before: Option<i64>,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT c.rowid,c.id,c.caller_topic,s.thread_id,
                    json_extract(c.doc,'$.hold.spec'),substr(json_extract(i.doc,'$.text'),1,600),
                    length(json_extract(i.doc,'$.text'))>600
             FROM interaction_session_requests c
             JOIN interaction_instructions i ON i.id=c.target_instruction
             JOIN sessions s ON s.id=i.session_id AND s.creator_user_id=c.human_id
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             WHERE c.human_id=?1 AND c.caller_chat=?2 AND s.chat_id=?2
               AND (c.caller_topic=?3 OR s.thread_id=?3)
               AND c.phase='requested' AND json_extract(c.doc,'$.hold.phase')='held'
               AND c.rowid<?4
             ORDER BY c.rowid DESC LIMIT 13",
        )?;
        let mut rows = query.query(params![
            human,
            topic.chat_id,
            topic.thread_id,
            before.unwrap_or(i64::MAX)
        ])?;
        let mut holds = Vec::new();
        let mut last = None;
        let mut next = None;
        while let Some(row) = rows.next()? {
            if holds.len() == 12 {
                next = last;
                break;
            }
            last = Some(row.get::<_, i64>(0)?);
            let spec_raw: String = row.get(4)?;
            let spec: HoldSpec = serde_json::from_str(&spec_raw)?;
            holds.push(json!({
                "request_id":row.get::<_,String>(1)?,
                "caller_topic":row.get::<_,i64>(2)?,
                "target_topic":row.get::<_,i64>(3)?,
                "condition":spec,
                "text":row.get::<_,String>(5)?,
                "excerpt_bounded":row.get::<_,bool>(6)?,
            }));
        }
        Ok(json!({"holds":holds,"next_before":next}))
    }

    pub(crate) fn session_hold(&self, human: i64, id: &str) -> Result<SessionRequest> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (doc, phase): (String, String) = conn
            .query_row(
                "SELECT c.doc,c.phase FROM interaction_session_requests c
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             WHERE c.human_id=?1 AND c.id=?2 AND json_type(c.doc,'$.hold')='object'",
                params![human, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .context("Owned local hold unavailable")?;
        let mut request: SessionRequest = serde_json::from_str(&doc)?;
        request.phase = phase;
        Ok(request)
    }

    pub(crate) fn is_released_hold_instruction(&self, human: i64, id: &str) -> Result<bool> {
        Ok(self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_session_requests
             WHERE human_id=?1 AND target_instruction=?2 AND phase='requested'
               AND json_extract(doc,'$.hold.phase')='released')",
            params![human, id],
            |row| row.get(0),
        )?)
    }

    /// A crash can occur after committing release and before posting the first
    /// queue entry. Only a previous instance's exact unsubmitted instruction
    /// with no native coordinate is selectable here.
    pub(crate) fn released_session_holds_to_queue(
        &self,
        human: i64,
        limit: usize,
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT c.id FROM interaction_session_requests c
             JOIN interaction_instructions i ON i.id=c.target_instruction
             WHERE c.human_id=?1 AND c.phase='requested'
               AND json_extract(c.doc,'$.hold.phase')='released'
               AND i.phase='retained_unsent' AND i.instance_id!=?2
               AND json_extract(i.doc,'$.local_turn') IS NULL
               AND json_extract(i.doc,'$.native_turn') IS NULL
               AND json_extract(i.doc,'$.native_muse_command_id') IS NULL
               AND NOT coalesce(json_extract(i.doc,'$.native_input_accepted'),0)
             ORDER BY c.rowid LIMIT ?3",
        )?;
        Ok(query
            .query_map(params![human, self.instance_id, limit], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The single release transition and transport exposure share one write.
    pub(crate) fn release_session_hold(
        &self,
        human: i64,
        request_id: &str,
        now: DateTime<Utc>,
        owner_release: bool,
        observed_capacity: bool,
    ) -> Result<Option<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let selected: Option<String> = tx
            .query_row(
                "SELECT c.doc FROM interaction_session_requests c
                 JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
                 WHERE c.human_id=?1 AND c.id=?2 AND c.phase='requested'
                   AND json_extract(c.doc,'$.hold.phase')='held'",
                params![human, request_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = selected else { return Ok(None) };
        let mut request: SessionRequest = serde_json::from_str(&raw)?;
        let hold = request.hold.as_mut().context("Missing selected hold")?;
        if hold.spec.expires_at <= now
            || hold
                .quota
                .as_ref()
                .is_some_and(|quota| now < quota.reset || !observed_capacity)
            || !owner_release && !conditions_ready(&tx, &request, now, observed_capacity)?
        {
            return Ok(None);
        }
        let parent = instruction_on(&tx, &request.parent_instruction, human)?;
        let mut child = instruction_on(&tx, &request.target_instruction, human)?;
        if current_epoch(&tx, human)? != request.epoch
            || parent.admission_epoch.as_deref() != Some(request.epoch.as_str())
            || child.admission_epoch.as_deref() != Some(request.epoch.as_str())
            || parent.target != request.caller
            || parent.native_thread.as_deref() != Some(request.caller_native.as_str())
            || !bound_accepted_original_turn_on(&tx, &parent)?
            || !super::super::interaction::target_execution_allowed_on(&tx, &child)?
            || coordination_root_on(&tx, human, &parent)?.is_none()
            || super::super::stopping::fenced_on(&tx, request.caller)?
            || super::super::stopping::fenced_on(&tx, child.target)?
            || super::super::maintenance_writer_held_on(&tx, request.caller)?
            || super::super::maintenance_writer_held_on(&tx, child.target)?
            || child.phase != TransportPhase::RetainedUnsent
            || child.local_turn.is_some()
            || child.native_input_accepted
            || child.native_turn.is_some()
            || child.native_muse_command_id.is_some()
        {
            return Ok(None);
        }
        let withdrawn: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_session_withdrawals WHERE parent_instruction=?1)",
            [&request.parent_instruction], |row| row.get(0),
        )?;
        if withdrawn {
            return Ok(None);
        }

        let hold = request.hold.as_mut().context("Missing selected hold")?;
        hold.phase = HoldPhase::Released;
        hold.settled_at = Some(now);
        let changed = tx.execute(
            "UPDATE interaction_session_requests SET doc=?3 WHERE id=?1 AND human_id=?2
              AND phase='requested' AND json_extract(doc,'$.hold.phase')='held'",
            params![request_id, human, serde_json::to_string(&request)?],
        )?;
        anyhow::ensure!(changed == 1, "Local hold changed during release");
        child.phase = TransportPhase::Queued;
        let changed = tx.execute(
            "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3
              WHERE id=?1 AND phase='retained_unsent' AND json_extract(doc,'$.local_turn') IS NULL",
            params![child.id, serde_json::to_string(&child)?, self.instance_id],
        )?;
        anyhow::ensure!(changed == 1, "Local hold no longer has an unsent original");
        tx.commit()?;
        Ok(Some(child))
    }
}

/// Retain a new attempt only after the native Claude result explicitly
/// establishes a quota rejection before any work or steering. The original
/// instruction keeps its own settled turn, acceptance evidence and quota.
pub(in crate::store) fn rehold_quota_refusal_on(
    tx: &Connection,
    instance: &str,
    original: &Instruction,
    outcome: &Value,
    limit: &crate::interaction::SubscriptionLimit,
) -> Result<()> {
    use crate::interaction::session_hold::{HeldQuotaBoundary, HoldCapacity, HoldStart};

    let (Some(mut author), Some(profile), Some(window), Some(reset), Some(binding)) = (
        author_on(tx, &original.input_id)?,
        outcome["gatewayHandoffQuotaProfile"].as_str(),
        limit.window.as_deref(),
        limit
            .resets_at
            .and_then(|timestamp| DateTime::from_timestamp(timestamp, 0)),
        original.target_execution.as_ref(),
    ) else {
        return Ok(());
    };
    let now = Utc::now();
    if author["kind"] != "session_request"
        || binding.harness != crate::execution::Harness::Claude
        || original.native_input_accepted
        || reset <= now
        || !matches!(window, "five_hour" | "seven_day")
        || !crate::interaction::SubscriptionLimit::refused_before_work(outcome)
        || outcome["quotaResumeBound"] != true
        || !outcome["steerSubmitted"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return Ok(());
    }
    let Some(id) = author["local_request"].as_str() else {
        return Ok(());
    };
    let raw: Option<String> = tx
        .query_row(
            "SELECT doc FROM interaction_session_requests
         WHERE id=?1 AND human_id=?2 AND target_instruction=?3 AND phase='requested'",
            params![id, original.human_id, original.id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(()) };
    let mut request: SessionRequest = serde_json::from_str(&raw)?;
    let expires = request
        .hold
        .as_ref()
        .map(|hold| hold.spec.expires_at)
        .unwrap_or_else(|| now + chrono::TimeDelta::days(7));
    if reset >= expires || current_epoch(tx, request.human)? != request.epoch {
        return Ok(());
    }
    let parent = instruction_on(tx, &request.parent_instruction, request.human)?;
    if !bound_accepted_original_turn_on(tx, &parent)?
        || coordination_root_on(tx, request.human, &parent)?.is_none()
        || !super::super::interaction::target_execution_allowed_on(tx, original)?
        || super::super::stopping::fenced_on(tx, original.target)?
        || super::super::maintenance_writer_held_on(tx, original.target)?
    {
        return Ok(());
    }
    let Some(body) = binding.body.as_ref() else {
        return Ok(());
    };
    let Some(pinned_native) = original.native_thread.as_deref() else {
        return Ok(());
    };
    let scope: Option<String> = tx
        .query_row(
            "SELECT execution_native_scope FROM turns
         WHERE id=?1 AND session_id=?2 AND native_thread_id=?3 AND execution_harness='claude'",
            params![original.local_turn, original.target_session, pinned_native],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(scope) = scope.filter(|scope| super::super::valid_claude_scope(scope)) else {
        return Ok(());
    };
    let mut source = super::super::routing::source_on(tx, &original.id, request.human)?;
    source.event_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("quota-hold:{id}:{}", original.id).as_bytes(),
    )
    .to_string();
    author["handoff_quota_pin"] = json!({
        "profile": profile, "pinned_native_session": pinned_native, "pinned_native_scope": scope,
        "previous_instruction": original.id,
    });
    let (mut successor, fresh) = super::super::interaction::admit_local_session_on(
        tx,
        &source,
        original.target,
        original.relation.clone(),
        instance,
        Some((crate::interaction::ForegroundEngine::Claude, body, false)),
        &request.epoch,
    )?;
    anyhow::ensure!(fresh, "Quota hold attempt already has an admission");
    successor.admission_epoch = Some(request.epoch.clone());
    successor.phase = TransportPhase::RetainedUnsent;
    tx.execute(
        "UPDATE interaction_instructions SET phase='retained_unsent',doc=?2 WHERE id=?1",
        params![successor.id, serde_json::to_string(&successor)?],
    )?;
    tx.execute(
        "INSERT INTO interaction_session_authors VALUES(?1,?2)",
        params![successor.input_id, author.to_string()],
    )?;
    let hold = request.hold.get_or_insert(HoldReceipt {
        spec: HoldSpec {
            start: HoldStart::Single(HoldCondition::Capacity {
                capacity: HoldCapacity::Target,
            }),
            expires_at: expires,
        },
        phase: HoldPhase::Held,
        held_at: now,
        settled_at: None,
        cancellation_original: None,
        result_id: None,
        quota: None,
        automatic: true,
    });
    hold.phase = HoldPhase::Held;
    hold.held_at = now;
    hold.settled_at = None;
    hold.quota = Some(HeldQuotaBoundary {
        predecessor: original.id.clone(),
        profile: profile.to_owned(),
        window: window.to_owned(),
        reset,
    });
    request
        .admitted_instruction
        .get_or_insert_with(|| request.target_instruction.clone());
    request.target_instruction = successor.id;
    tx.execute(
        "UPDATE interaction_session_requests SET target_instruction=?2,doc=?3 WHERE id=?1",
        params![
            request.id,
            request.target_instruction,
            serde_json::to_string(&request)?
        ],
    )?;
    Ok(())
}

fn conditions_ready(
    conn: &Connection,
    hold: &SessionRequest,
    now: DateTime<Utc>,
    observed_capacity: bool,
) -> Result<bool> {
    let spec = &hold.hold.as_ref().context("Missing selected hold")?.spec;
    for condition in spec.conditions() {
        match condition {
            HoldCondition::Time { not_before } if now < *not_before => return Ok(false),
            HoldCondition::Time { .. } => {}
            HoldCondition::Dependency { after_request } => {
                if prerequisite_on(conn, hold, after_request)? != Prerequisite::Satisfied {
                    return Ok(false);
                }
            }
            HoldCondition::Capacity { .. } if !observed_capacity => return Ok(false),
            HoldCondition::Capacity { .. } => {}
            HoldCondition::Idle { .. } => {
                let child = instruction_on(conn, &hold.target_instruction, hold.human)?;
                if target_turn_running_on(conn, child.target)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

#[derive(PartialEq)]
enum Prerequisite {
    Waiting,
    Satisfied,
    Impossible,
}

/// What the request a hold waits for means for it: still waiting, done, or
/// ended in a way that can never satisfy it.
fn prerequisite_on(
    conn: &Connection,
    hold: &SessionRequest,
    after: &AfterRequest,
) -> Result<Prerequisite> {
    use daimon_a2a::TaskState;
    let state = super::super::coordination_graph::dependency_state_on(
        conn,
        hold.human,
        hold.caller,
        after.request_id,
    )?;
    Ok(match state {
        Some(TaskState::Completed) => Prerequisite::Satisfied,
        Some(state) if state.is_terminal() && after.outcome == AfterOutcome::Any => {
            Prerequisite::Satisfied
        }
        Some(state) if state.is_terminal() => Prerequisite::Impossible,
        _ => Prerequisite::Waiting,
    })
}

/// A hold that waits for a request which can no longer satisfy it can never
/// start: it expires at once instead of at its deadline.
fn unreachable_on(conn: &Connection, hold: &SessionRequest) -> Result<bool> {
    let spec = &hold.hold.as_ref().context("Missing selected hold")?.spec;
    for condition in spec.conditions() {
        if let HoldCondition::Dependency { after_request } = condition
            && prerequisite_on(conn, hold, after_request)? == Prerequisite::Impossible
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A topic is busy while Gateway marks it busy or holds a running turn for it.
fn target_turn_running_on(conn: &Connection, target: SessionKey) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.chat_id=?1 AND s.thread_id=?2
           AND (s.busy!=0 OR EXISTS(SELECT 1 FROM turns t
                WHERE t.session_id=s.id AND t.status='running')))",
        params![target.chat_id, target.thread_id],
        |row| row.get(0),
    )?)
}

/// Gateway's own result for a request that ended without a helper answer:
/// origin, status, detail and canonical result id.
pub(super) fn gateway_result(
    request: &SessionRequest,
) -> Option<(&'static str, &'static str, &'static str, Option<Uuid>)> {
    if let Some(quota) = &request.quota_return {
        return Some((
            "gateway_quota",
            "provider_quota",
            if quota.before_work {
                "Provider quota reached in the target topic: nothing was answered. Ask again later."
            } else {
                "The target topic stopped at its provider quota. Any work it did is unconfirmed and there is no final result; check before asking again."
            },
            Some(quota.result_id),
        ));
    }
    let hold = request.hold.as_ref()?;
    match hold.phase {
        HoldPhase::Expired => Some((
            "gateway_hold",
            "hold_expired",
            "The start condition was still pending when the hold expired.",
            hold.result_id,
        )),
        HoldPhase::Canceled => Some((
            "gateway_hold",
            "hold_canceled",
            "The hold was canceled before native submission.",
            hold.result_id,
        )),
        _ => None,
    }
}

/// The target turn of a requested local session failed at its provider's
/// quota. Record Gateway's own result so the caller is not left waiting and
/// the arbiter quota is released; the ordinary settled-return pass admits the
/// result for the caller. A request the quota hold already retained keeps
/// waiting for its reset instead, because its target moved to the new attempt.
/// `before_work` states that the target turn was refused before any work.
pub(in crate::store) fn mark_quota_return_on(
    tx: &Connection,
    target: &str,
    before_work: bool,
) -> Result<bool> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT doc FROM interaction_session_requests
             WHERE target_instruction=?1 AND phase='requested'
               AND json_type(doc,'$.quota_return') IS NOT 'object'
               AND coalesce(json_extract(doc,'$.hold.phase'),'released')='released'",
            [target],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(false) };
    let mut request: SessionRequest = serde_json::from_str(&raw)?;
    request.quota_return = Some(QuotaReturn {
        result_id: Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("gateway-quota:{}:{target}", request.id).as_bytes(),
        ),
        settled_at: Utc::now(),
        before_work,
    });
    let changed = tx.execute(
        "UPDATE interaction_session_requests SET doc=?2 WHERE id=?1 AND phase='requested'",
        params![request.id, serde_json::to_string(&request)?],
    )?;
    Ok(changed == 1)
}

/// An operator decision is structured Gateway evidence. It does not impersonate
/// an adapter or invent a native turn/result.
pub(super) fn return_allowed_on(
    conn: &Connection,
    request: &SessionRequest,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    let Some((origin, status, _, result)) = gateway_result(request) else {
        return Ok(false);
    };
    if author["result_origin"] != origin
        || author["result_status"] != status
        || author["canonical_result"] != json!(result)
        || request.return_instruction.as_deref() != Some(input.id.as_str())
        || request.caller != input.target
        || input.admission_epoch.as_deref() != Some(request.epoch.as_str())
        || current_epoch(conn, request.human)? != request.epoch
    {
        return Ok(false);
    }
    let parent = instruction_on(conn, &request.parent_instruction, request.human)?;
    Ok(bound_accepted_original_turn_on(conn, &parent)?
        && !super::super::stopping::fenced_on(conn, parent.target)?
        && !super::super::maintenance_writer_held_on(conn, parent.target)?)
}

impl Store {
    pub(crate) fn settle_session_hold(
        &self,
        human: i64,
        id: &str,
        now: DateTime<Utc>,
        expiration: bool,
        cancellation: Option<&str>,
        config: &crate::interaction::InteractionConfig,
    ) -> Result<Option<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT c.doc FROM interaction_session_requests c
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             WHERE c.human_id=?1 AND c.id=?2 AND c.phase='requested'
               AND json_extract(c.doc,'$.hold.phase')='held'",
                params![human, id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let mut request: SessionRequest = serde_json::from_str(&raw)?;
        let child = instruction_on(&tx, &request.target_instruction, human)?;
        let unreachable = expiration && unreachable_on(&tx, &request)?;
        let hold = request.hold.as_mut().context("Missing selected hold")?;
        if expiration && hold.spec.expires_at > now && !unreachable {
            return Ok(None);
        }
        if let Some(cancellation) = cancellation {
            let original = instruction_on(&tx, cancellation, human)?;
            anyhow::ensure!(
                (original.target == request.caller || original.target == child.target)
                    && original.admission_epoch.as_deref() == Some(request.epoch.as_str())
                    && bound_accepted_original_turn_on(&tx, &original)?
                    && author_on(&tx, &original.input_id)?.is_none(),
                "Cancellation requires the selected topic's authenticated human original"
            );
        }
        let (hold_phase, status) = if expiration {
            (HoldPhase::Expired, "hold_expired")
        } else {
            (HoldPhase::Canceled, "hold_canceled")
        };
        let result_id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("gateway-hold:{id}:{status}").as_bytes(),
        );
        hold.phase = hold_phase;
        hold.settled_at = Some(now);
        hold.cancellation_original = cancellation.map(str::to_owned);
        hold.result_id = Some(result_id);
        let canceled = tx.execute(
            "UPDATE interaction_instructions SET phase='cancelled'
             WHERE id=?1 AND phase='retained_unsent' AND json_extract(doc,'$.local_turn') IS NULL",
            [&child.id],
        )?;
        anyhow::ensure!(canceled == 1, "Hold no longer has an unsent original");

        tx.execute(
            "UPDATE interaction_session_requests SET doc=?2 WHERE id=?1 AND phase='requested'",
            params![id, serde_json::to_string(&request)?],
        )?;
        let returned = persist_hold_return_on(&tx, &mut request, &self.instance_id, config)?;
        super::super::topic_publications::handoff_outcome_on(
            &tx,
            &child,
            if expiration { "expired" } else { "canceled" },
        )?;
        tx.commit()?;
        Ok(returned)
    }

    pub(crate) fn requeue_unsubmitted_hold_returns(
        &self,
        human: i64,
        limit: usize,
    ) -> Result<Vec<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let matches: Vec<(String, String, Value)> = {
            let mut query = tx.prepare(
                "SELECT c.doc,i.id,a.doc FROM interaction_session_requests c
                 JOIN interaction_instructions i ON i.id=json_extract(c.doc,'$.return_instruction')
                 JOIN interaction_session_authors a ON a.input_id=i.input_id
                 WHERE c.human_id=?1 AND c.phase='returned'
                   AND json_extract(a.doc,'$.result_origin') IN ('gateway_hold','gateway_quota')
                   AND i.phase='retained_unsent' AND i.instance_id!=?2
                   AND json_extract(i.doc,'$.local_turn') IS NULL
                   AND json_extract(i.doc,'$.native_turn') IS NULL
                   AND json_extract(i.doc,'$.native_muse_command_id') IS NULL
                   AND NOT coalesce(json_extract(i.doc,'$.native_input_accepted'),0)
                 ORDER BY c.rowid LIMIT ?3",
            )?;
            query
                .query_map(params![human, self.instance_id, limit], |row| {
                    let author: String = row.get(2)?;
                    Ok((row.get(0)?, row.get(1)?, author))
                })?
                .map(|row| {
                    let (request, id, author) = row?;
                    Ok((request, id, serde_json::from_str(&author)?))
                })
                .collect::<Result<_>>()?
        };
        let mut ready = Vec::new();
        for (raw, id, author) in matches {
            let request: SessionRequest = serde_json::from_str(&raw)?;
            let mut input = instruction_on(&tx, &id, human)?;
            if return_allowed_on(&tx, &request, &input, &author)?
                && super::super::interaction::target_execution_allowed_on(&tx, &input)?
            {
                input.phase = TransportPhase::Queued;
                tx.execute(
                    "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3 WHERE id=?1",
                    params![id, serde_json::to_string(&input)?, self.instance_id],
                )?;
                ready.push(input);
            }
        }
        tx.commit()?;
        Ok(ready)
    }

    /// A Codex turn failed at the provider's usage limit: settle every
    /// requested local session it was answering with Gateway's own result.
    /// `before_work` states that no native work of the turn was observed.
    pub(crate) fn session_request_quota_failed(
        &self,
        local_turn: i64,
        before_work: bool,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let targets: Vec<String> = {
            let mut query = tx.prepare(
                "SELECT i.id FROM interaction_instructions i
                 JOIN interaction_session_requests c ON c.target_instruction=i.id
                 WHERE json_extract(i.doc,'$.local_turn')=?1 AND c.phase='requested'",
            )?;
            query
                .query_map([local_turn], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut marked = false;
        for target in targets {
            marked |= mark_quota_return_on(&tx, &target, before_work)?;
        }
        tx.commit()?;
        Ok(marked)
    }

    pub(crate) fn settled_session_holds_to_return(
        &self,
        human: i64,
        limit: usize,
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT id FROM interaction_session_requests
             WHERE human_id=?1 AND phase='requested'
               AND (json_extract(doc,'$.hold.phase') IN ('expired','canceled')
                 OR json_type(doc,'$.quota_return')='object')
               AND json_extract(doc,'$.return_instruction') IS NULL
             ORDER BY rowid LIMIT ?2",
        )?;
        Ok(query
            .query_map(params![human, limit], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn return_settled_session_hold(
        &self,
        human: i64,
        id: &str,
        config: &crate::interaction::InteractionConfig,
    ) -> Result<Option<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<String> = tx
            .query_row(
                "SELECT doc FROM interaction_session_requests
             WHERE human_id=?1 AND id=?2 AND phase='requested'
               AND (json_extract(doc,'$.hold.phase') IN ('expired','canceled')
                 OR json_type(doc,'$.quota_return')='object')
               AND json_extract(doc,'$.return_instruction') IS NULL",
                params![human, id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = found else { return Ok(None) };
        let mut request: SessionRequest = serde_json::from_str(&raw)?;
        let result = persist_hold_return_on(&tx, &mut request, &self.instance_id, config)?;
        tx.commit()?;
        Ok(result)
    }
}

fn persist_hold_return_on(
    tx: &Connection,
    request: &mut SessionRequest,
    instance: &str,
    config: &crate::interaction::InteractionConfig,
) -> Result<Option<Instruction>> {
    let human = request.human;
    let parent = instruction_on(tx, &request.parent_instruction, human)?;
    if current_epoch(tx, human)? != request.epoch
        || !bound_accepted_original_turn_on(tx, &parent)?
        || super::super::stopping::fenced_on(tx, parent.target)?
        || super::super::maintenance_writer_held_on(tx, parent.target)?
    {
        return Ok(None);
    }
    let Some((origin, status, detail, result)) = gateway_result(request) else {
        anyhow::ensure!(request.hold.is_some(), "Missing terminal hold");
        return Ok(None);
    };
    let result = result.context("Missing terminal hold result")?;
    let cancellation = request
        .hold
        .as_ref()
        .and_then(|hold| hold.cancellation_original.clone());
    let child = instruction_on(tx, &request.target_instruction, human)?;
    let route = local_portable_route(Some(config), request.caller)?;
    let source = SourceInput {
        telegram_files: vec![],
        telegram_album_members: vec![],
        tribu_source: None,
        transcription: None,
        channel: "local-session-result".into(),
        event_id: result.to_string(),
        update_id: None,
        human_id: human,
        target_sessions: vec![parent.target_session],
        origin: parent.origin.clone(),
        text: format!(
            "Gateway recorded the result of local request {}. {detail}",
            request.id
        ),
    };
    let (mut input, fresh) = super::super::interaction::admit_local_session_on(
        tx,
        &source,
        request.caller,
        RequestRelation::Context(parent.requests),
        instance,
        route,
        &request.epoch,
    )?;
    anyhow::ensure!(fresh, "Gateway result source already exists");
    save_epoch(tx, &mut input, &request.epoch)?;
    let author = json!({
        "kind":"session_result","result_origin":origin,"result_status":status,
        "session":child.target,"parent_instruction":request.parent_instruction,
        "local_request":request.id,"canonical_result":result,"authorized_human":human,
        "cancellation_original":cancellation
    });
    if route.is_some() {
        crate::interaction::portable_handoff_packet(&input, &author)?;
    }
    tx.execute(
        "INSERT INTO interaction_session_authors VALUES(?1,?2)",
        params![input.input_id, author.to_string()],
    )?;
    request.return_instruction = Some(input.id.clone());
    request.phase = "returned".into();
    tx.execute(
        "UPDATE interaction_session_requests SET phase='returned',doc=?2 WHERE id=?1",
        params![request.id, serde_json::to_string(&request)?],
    )?;
    Ok(Some(input))
}
