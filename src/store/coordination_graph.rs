//! Read-only projection of retained local coordination receipts.
use super::*;
use crate::interaction::{SubscriptionLimit, TransportPhase};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const OPERATION: &str = "coordination_graph";
const MAX_PAGE: usize = 24;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct GraphQuery {
    before: Option<i64>,
    limit: Option<usize>,
    request_id: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
enum TaskState {
    Submitted,
    Working,
    InputRequired,
    AuthRequired,
    Completed,
    Failed,
    Canceled,
    Rejected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum ReturnLeg {
    None,
    Retained,
    Delivered,
    Incorporated,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum FailureReason {
    Quota,
    Unknown,
}

#[derive(Serialize)]
struct Action {
    control: &'static str,
    request_id: String,
}

#[derive(Serialize)]
struct Node {
    topic: SessionKey,
    label: Option<String>,
}

struct Evidence {
    instruction: String,
    transport: Option<TransportPhase>,
    native_harness: Option<String>,
    native_status: Option<String>,
    native_input_confirmed: bool,
    preparation_failure_recorded: bool,
    subscription_limit: Option<SubscriptionLimit>,
    canonical_result: Option<String>,
    result_deferred: bool,
    blocking_requirement: Option<String>,
    return_instruction: Option<String>,
    return_native_confirmed: bool,
    return_claim: Option<String>,
}

#[derive(Serialize)]
struct Edge {
    request_id: String,
    from: SessionKey,
    to: Option<SessionKey>,
    task: TaskState,
    failure_reason: Option<FailureReason>,
    return_leg: ReturnLeg,
    admitted_at: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    receipts: Receipts,
    available_actions: Vec<Action>,
}

#[derive(Serialize)]
struct Receipts {
    instruction: String,
    native_harness: Option<String>,
    canonical_result: Option<String>,
    return_instruction: Option<String>,
    return_claim: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct GraphPage {
    schema: &'static str,
    observed_at: String,
    coverage: &'static str,
    counters_scope: &'static str,
    task_counts: BTreeMap<TaskState, usize>,
    return_counts: BTreeMap<ReturnLeg, usize>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    next_before: Option<i64>,
}

impl Evidence {
    fn task_state(&self, request: &str) -> (TaskState, Option<FailureReason>) {
        use TransportPhase as P;
        let state = if request == "withdrawn" || self.transport == Some(P::Cancelled) {
            TaskState::Canceled
        } else {
            match (self.transport, self.native_status.as_deref()) {
                (Some(P::Uncertain), _) => TaskState::Unknown,
                (_, Some("failed")) if self.subscription_limit.is_some() => {
                    return (TaskState::Failed, Some(FailureReason::Quota));
                }
                (Some(P::Rejected), _) => TaskState::Rejected,
                (_, Some("completed")) if self.result_deferred => TaskState::Working,
                (_, Some("completed"))
                    if self.native_input_confirmed || self.canonical_result.is_some() =>
                {
                    TaskState::Completed
                }
                (Some(P::RetainedUnsent), _) if self.preparation_failure_recorded => {
                    return (TaskState::Failed, Some(FailureReason::Unknown));
                }
                (_, Some("failed")) => return (TaskState::Failed, Some(FailureReason::Unknown)),
                (Some(P::Accepted), Some("running"))
                    if self.blocking_requirement.as_deref() == Some("question") =>
                {
                    TaskState::InputRequired
                }
                (Some(P::Accepted), Some("running"))
                    if self.blocking_requirement.as_deref() == Some("approval") =>
                {
                    TaskState::AuthRequired
                }
                (Some(P::Queued | P::RetainedUnsent), _) => TaskState::Submitted,
                (Some(P::Submitting | P::Steering | P::Accepted), Some("running") | None) => {
                    TaskState::Working
                }
                _ => TaskState::Unknown,
            }
        };
        (state, None)
    }

    fn return_leg(&self) -> ReturnLeg {
        if self.return_claim.is_some() && self.return_native_confirmed {
            ReturnLeg::Incorporated
        } else if self.return_native_confirmed {
            ReturnLeg::Delivered
        } else if self.canonical_result.is_some() {
            ReturnLeg::Retained
        } else {
            ReturnLeg::None
        }
    }
}

impl Store {
    /// Read all of the owner's retained local requests, or the edges incident
    /// to one selected work topic. No prompts, responses or provider text are returned.
    pub(crate) fn coordination_graph(
        &self,
        human: i64,
        chat: i64,
        topic: Option<SessionKey>,
        query: GraphQuery,
    ) -> Result<GraphPage> {
        let limit = query.limit.unwrap_or(16);
        anyhow::ensure!(
            (1..=MAX_PAGE).contains(&limit)
                && query.before.is_none_or(|before| before > 0)
                && (query.request_id.is_none() || query.before.is_none())
                && topic.is_none_or(|key| key.chat_id == chat),
            "Invalid coordination graph selection"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut select = conn.prepare(
            "WITH page AS (
                SELECT c.rowid AS cursor, c.*, caller.session_title AS caller_title,
                       receiver.session_title AS receiver_title, receiver.thread_id AS receiver_topic
                FROM interaction_session_requests c
                JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
                JOIN sessions caller ON caller.chat_id=c.caller_chat
                     AND caller.thread_id=c.caller_topic AND caller.creator_user_id=c.human_id
                LEFT JOIN interaction_instructions target ON target.id=c.target_instruction
                LEFT JOIN sessions receiver ON receiver.id=target.session_id
                     AND receiver.creator_user_id=c.human_id AND receiver.chat_id=c.caller_chat
                WHERE c.human_id=?1 AND c.caller_chat=?2 AND c.rowid<?3
                  AND (?4 IS NULL OR c.id=?4)
                  AND (?5 IS NULL OR caller.thread_id=?5 OR receiver.thread_id=?5)
                ORDER BY c.rowid DESC LIMIT ?6
            )
            SELECT p.cursor,p.id,p.caller_topic,p.caller_title,p.receiver_topic,p.receiver_title,p.phase,
                   p.target_instruction,i.phase,t.execution_harness,t.status,
                   coalesce(json_extract(i.doc,'$.native_input_accepted'),0)
                       OR coalesce(t.execution_harness='codex' AND i.phase='accepted'
                           AND json_type(i.doc,'$.native_turn')='text'
                           AND t.native_thread_id=json_extract(i.doc,'$.native_thread'),0),
                   json_type(i.doc,'$.preparation_failure')='text',
                   json_extract(i.doc,'$.subscription_limit'),src.created_at,t.started_at,t.completed_at,
                   (SELECT r.id FROM interaction_deliveries d JOIN interaction_results r ON r.id=d.result_id
                    WHERE d.request_id=i.id AND d.human_id=p.human_id
                      AND r.local_turn=t.id AND r.native_thread=json_extract(i.doc,'$.native_thread')
                      AND r.native_turn=json_extract(i.doc,'$.native_turn') ORDER BY d.rowid DESC LIMIT 1),
                   json_extract(p.doc,'$.return_instruction'),
                   (SELECT json_extract(h.payload_json,'$.source.kind')
                    FROM human_interactions h WHERE h.local_turn=t.id AND h.session_id=t.session_id
                      AND h.requester=p.human_id AND h.native_thread=t.native_thread_id
                      AND h.kind='native' AND h.state='pending'
                      AND json_extract(h.payload_json,'$.blocking')=1
                      AND json_extract(h.payload_json,'$.source.turnId')=json_extract(i.doc,'$.native_turn')
                      AND json_extract(h.payload_json,'$.source.kind') IN ('question','approval')
                    ORDER BY h.rowid DESC LIMIT 1)
            FROM page p
            LEFT JOIN interaction_instructions i ON i.id=p.target_instruction AND p.receiver_topic IS NOT NULL
            LEFT JOIN interaction_sources src ON src.id=i.input_id AND src.human_id=p.human_id
            LEFT JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
                 AND t.session_id=i.session_id AND t.from_user_id=p.human_id
            ORDER BY p.cursor DESC",
        )?;
        let request_id = query.request_id.map(|id| id.to_string());
        let mut rows = select.query(params![
            human,
            chat,
            query.before.unwrap_or(i64::MAX),
            request_id,
            topic.map(|key| key.thread_id),
            limit + 1
        ])?;
        let mut nodes = BTreeMap::new();
        let mut edges = Vec::new();
        let mut task_counts = BTreeMap::new();
        let mut return_counts = BTreeMap::new();
        let mut last = None;
        let mut next_before = None;
        while let Some(row) = rows.next()? {
            if edges.len() == limit {
                next_before = last;
                break;
            }
            last = Some(row.get(0)?);
            let id: String = row.get(1)?;
            let from = SessionKey::new(chat, Some(row.get(2)?));
            let to = row
                .get::<_, Option<i64>>(4)?
                .map(|topic| SessionKey::new(chat, Some(topic)));
            nodes.entry(from.thread_id).or_insert(Node {
                topic: from,
                label: row.get(3)?,
            });
            if let Some(to) = to {
                nodes.entry(to.thread_id).or_insert(Node {
                    topic: to,
                    label: row.get(5)?,
                });
            }
            let phase = |index| -> Result<Option<TransportPhase>> {
                Ok(row
                    .get::<_, Option<String>>(index)?
                    .and_then(|value| value.as_str().try_into().ok()))
            };
            let result: Option<String> = row.get(17)?;
            let final_return: Option<String> = row.get(18)?;
            let progress = result
                .as_deref()
                .map(|result| super::session_requests::progress_event(&id, result));
            let (return_instruction, return_native_confirmed, return_claim) = return_receipt(
                &conn,
                human,
                from,
                final_return.as_deref(),
                progress.as_deref(),
            )?;
            let instruction: String = row.get(7)?;
            let result_deferred = match &result {
                Some(result) => conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM interaction_results r
                      JOIN json_each(r.claim,'$.deferred') d ON d.value=?2 WHERE r.id=?1)",
                    params![result, instruction],
                    |row| row.get(0),
                )?,
                None => false,
            };
            let evidence = Evidence {
                instruction,
                transport: phase(8)?,
                native_harness: row.get(9)?,
                native_status: row.get(10)?,
                native_input_confirmed: row.get(11)?,
                preparation_failure_recorded: row.get::<_, Option<bool>>(12)?.unwrap_or(false),
                subscription_limit: row
                    .get::<_, Option<String>>(13)?
                    .and_then(|value| serde_json::from_str(&value).ok()),
                result_deferred,
                blocking_requirement: row.get(19)?,
                canonical_result: result,
                return_instruction,
                return_native_confirmed,
                return_claim,
            };
            let (task, failure_reason) = evidence.task_state(&row.get::<_, String>(6)?);
            let return_leg = evidence.return_leg();
            let action = if evidence.transport == Some(TransportPhase::RetainedUnsent)
                && !evidence.native_input_confirmed
                && topic.is_none()
                && task != TaskState::Canceled
            {
                Some("input handoff-recover")
            } else if return_leg == ReturnLeg::Retained
                && topic == Some(from)
                && evidence.return_instruction.is_none()
                && task != TaskState::Canceled
            {
                Some("session_receive")
            } else if matches!(task, TaskState::Rejected | TaskState::Unknown) {
                Some(OPERATION)
            } else {
                None
            };
            *task_counts.entry(task).or_insert(0) += 1;
            *return_counts.entry(return_leg).or_insert(0) += 1;
            edges.push(Edge {
                request_id: id.clone(),
                from,
                to,
                task,
                failure_reason,
                return_leg,
                admitted_at: row.get(14)?,
                started_at: row.get(15)?,
                finished_at: row.get(16)?,
                receipts: Receipts {
                    instruction: evidence.instruction,
                    native_harness: evidence.native_harness,
                    canonical_result: evidence.canonical_result,
                    return_instruction: evidence.return_instruction,
                    return_claim: evidence.return_claim,
                },
                available_actions: action
                    .into_iter()
                    .map(|control| Action {
                        control,
                        request_id: id.clone(),
                    })
                    .collect(),
            });
        }
        Ok(GraphPage {
            schema: "daimon.coordination-graph/v1",
            observed_at: Utc::now().to_rfc3339(),
            coverage: "retained_local_requests; unrecorded refusals are outside coverage; incorporation is declared coverage",
            counters_scope: "page",
            task_counts,
            return_counts,
            nodes: nodes.into_values().collect(),
            edges,
            next_before,
        })
    }
}

/// Join either the reserved final instruction or the retained progress event
/// for this exact result. Progress does not populate the final-return field.
fn return_receipt(
    conn: &Connection,
    human: i64,
    caller: SessionKey,
    final_instruction: Option<&str>,
    progress_event: Option<&str>,
) -> Result<(Option<String>, bool, Option<String>)> {
    if final_instruction.is_none() && progress_event.is_none() {
        return Ok((None, false, None));
    }
    let receipt = conn.query_row(
        "SELECT ret.id,
                coalesce(ret.phase='accepted' AND t.native_thread_id=json_extract(ret.doc,'$.native_thread')
                  AND json_type(ret.doc,'$.native_turn')='text'
                  AND (t.status='completed' OR t.execution_harness='codex'
                       OR json_extract(ret.doc,'$.native_input_accepted')=1),0),
                (SELECT r.id FROM interaction_results r
                 WHERE ret.phase='accepted' AND r.local_turn=t.id
                    AND r.native_thread=t.native_thread_id
                    AND r.native_turn=json_extract(ret.doc,'$.native_turn')
                    AND json_valid(r.claim) AND EXISTS(
                      SELECT 1 FROM json_each(r.claim,'$.covered') d WHERE d.value=ret.id)
                 ORDER BY r.rowid DESC LIMIT 1)
         FROM interaction_instructions ret
         JOIN interaction_sources src ON src.id=ret.input_id AND src.human_id=?1
            AND src.channel='local-session-result'
         JOIN sessions caller ON caller.id=ret.session_id AND caller.creator_user_id=?1
            AND caller.chat_id=?2 AND caller.thread_id=?3
         LEFT JOIN turns t ON t.id=json_extract(ret.doc,'$.local_turn')
            AND t.session_id=caller.id AND t.from_user_id=?1
         WHERE ret.id=coalesce(?4, (SELECT i.id FROM interaction_sources x
             JOIN interaction_instructions i ON i.input_id=x.id AND i.session_id=caller.id
             WHERE x.channel='local-session-result' AND x.event_id=?5 AND x.human_id=?1))",
        params![human, caller.chat_id, caller.thread_id, final_instruction, progress_event],
        |row| Ok((Some(row.get(0)?), row.get(1)?, row.get(2)?)),
    ).optional()?;
    Ok(receipt.unwrap_or((None, false, None)))
}
