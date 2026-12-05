//! Read-only projection of retained local coordination receipts.
use super::*;
use crate::interaction::session_hold::{HoldPhase, HoldReceipt};
use crate::interaction::{SubscriptionLimit, TransportPhase};
use daimon_a2a::{Action, Coordination, Delivery, Event, FailureReason, Return, TaskState};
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

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProjectionGap {
    MissingTransport,
    FailureReasonUnavailable,
    RejectionReasonUnavailable,
    InconsistentDelivery,
    InconsistentTransition,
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
    subscription_limit: Option<SubscriptionLimit>,
    hold: Option<HoldReceipt>,
    canonical_result: Option<String>,
    result_deferred: bool,
    completed_coverage: bool,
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
    state: Option<TaskState>,
    delivery: Delivery,
    #[serde(rename = "return")]
    terminal_return: Return,
    failure: Option<FailureReason>,
    rejection: Option<daimon_a2a::RejectionReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hold: Option<HoldReceipt>,
    projection_gap: Option<ProjectionGap>,
    admitted_at: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    receipts: Receipts,
    actions: Option<Vec<Action>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<Vec<LoggedEvent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anomalies: Option<Vec<Anomaly>>,
}

#[derive(Serialize)]
struct Receipts {
    instruction: String,
    native_harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subscription_limit: Option<SubscriptionLimit>,
    canonical_result: Option<String>,
    return_instruction: Option<String>,
    return_claim: Option<String>,
    disposition: ReceiptDisposition,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReceiptDisposition {
    Terminal,
    Progress,
    Unclassified,
}

#[derive(Serialize)]
pub(crate) struct GraphPage {
    schema: &'static str,
    observed_at: String,
    coverage: &'static str,
    counters_scope: &'static str,
    task_counts: BTreeMap<String, usize>,
    return_counts: BTreeMap<String, usize>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    next_before: Option<i64>,
}

impl Evidence {
    // A read-time interpretation of legacy receipts. Only the shared reducer
    // advances the snapshot. The applied events are returned so the caller can
    // append the ones it has not observed before to the coordination event log.
    fn fold(
        &self,
        request: &str,
        final_return: bool,
    ) -> (Coordination, Option<ProjectionGap>, Vec<Event>) {
        use TransportPhase as P;

        let mut state = Coordination::admitted();
        let mut applied = Vec::new();
        let mut replay = || -> std::result::Result<(), ProjectionGap> {
            let mut apply = |event| {
                state = state
                    .apply(event)
                    .map_err(|_| ProjectionGap::InconsistentTransition)?;
                applied.push(event);
                Ok(())
            };

            if let Some(hold) = &self.hold {
                apply(Event::Held)?;
                match hold.phase {
                    HoldPhase::Held => return Ok(()),
                    HoldPhase::Released => apply(Event::HoldReleased)?,
                    HoldPhase::Expired | HoldPhase::Canceled => {
                        if hold.phase == HoldPhase::Expired {
                            apply(Event::HoldExpired)?;
                        } else {
                            apply(Event::CancelRequested)?;
                            apply(Event::Canceled)?;
                        }
                        if hold.result_id.is_some() {
                            apply(Event::OutcomeRetained)?;
                            if final_return && self.return_native_confirmed {
                                apply(Event::OutcomeDelivered)?;
                                if self.return_claim.is_some() {
                                    apply(Event::OutcomeIncorporated)?;
                                }
                            }
                        }
                        return Ok(());
                    }
                }
            }
            match self.transport {
                Some(P::Uncertain | P::Submitting | P::Steering) => {
                    apply(Event::DeliveryUncertain)?
                }
                Some(P::RetainedUnsent)
                    if !self.native_input_confirmed && self.canonical_result.is_none() =>
                {
                    apply(Event::DeliveryKnownUnsent)?;
                }
                Some(P::RetainedUnsent) => return Err(ProjectionGap::InconsistentDelivery),
                Some(P::Rejected) if self.subscription_limit.is_none() => {
                    return Err(ProjectionGap::RejectionReasonUnavailable);
                }
                Some(_) => {}
                None => return Err(ProjectionGap::MissingTransport),
            }
            let confirmed = self.native_input_confirmed || self.canonical_result.is_some();
            if confirmed {
                apply(Event::DeliveryConfirmed)?;
            }
            let canceled = request == "withdrawn" || self.transport == Some(P::Cancelled);
            if canceled {
                apply(Event::CancelRequested)?;
                apply(Event::Canceled)?;
                return Ok(());
            }
            if self.transport == Some(P::RetainedUnsent) {
                return Ok(());
            }
            if confirmed
                && (self.completed_coverage
                    || matches!(self.native_status.as_deref(), Some("running" | "completed")))
            {
                apply(Event::Started)?;
            }
            if self.completed_coverage {
                apply(Event::Completed)?;
            } else {
                match self.native_status.as_deref() {
                    Some("running") if confirmed => match self.blocking_requirement.as_deref() {
                        Some("question") => apply(Event::InputRequired)?,
                        Some("approval") => apply(Event::AuthRequired)?,
                        _ => {}
                    },
                    Some("failed") if self.subscription_limit.is_some() => {
                        apply(Event::Failed(FailureReason::Quota))?
                    }
                    Some("failed") => return Err(ProjectionGap::FailureReasonUnavailable),
                    // The destination's turn ended without declaring the request
                    // done (a progress result, a deferral or no result at all).
                    // Nobody is working on it now: the caller has to continue or close it.
                    Some("completed") if confirmed => apply(Event::InputRequired)?,
                    Some("completed") if !confirmed => {
                        return Err(ProjectionGap::InconsistentDelivery);
                    }
                    _ => {}
                }
            }
            if self.completed_coverage && self.canonical_result.is_some() {
                apply(Event::OutcomeRetained)?;
                if final_return && self.return_native_confirmed {
                    apply(Event::OutcomeDelivered)?;
                    if self.return_claim.is_some() {
                        apply(Event::OutcomeIncorporated)?;
                    }
                }
            }
            Ok(())
        };
        let gap = replay().err();
        (state, gap, applied)
    }
}

/// Append newly observed events for one request to the append-only log.
///
/// The derived sequence must extend what was already recorded. If it does not,
/// a receipt moved backwards; the log keeps what it saw and records an anomaly
/// instead of rewriting history. A projection gap is recorded the same way.
fn record_events(
    conn: &Connection,
    request: &str,
    events: &[Event],
    gap: Option<ProjectionGap>,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let stored: Vec<String> = conn
        .prepare_cached("SELECT event FROM coordination_events WHERE request_id=?1 ORDER BY seq")?
        .query_map([request], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let derived = events
        .iter()
        .map(serde_json::to_string)
        .collect::<serde_json::Result<Vec<_>>>()?;
    if derived.len() >= stored.len() && derived[..stored.len()] == stored[..] {
        for (seq, event) in derived.iter().enumerate().skip(stored.len()) {
            conn.execute(
                "INSERT INTO coordination_events(request_id,seq,event,observed_at) VALUES(?1,?2,?3,?4)",
                params![request, seq as i64, event, now],
            )?;
        }
    } else {
        conn.execute(
            "INSERT OR IGNORE INTO coordination_anomalies(request_id,kind,detail,observed_at)
             VALUES(?1,'receipt_regressed',?2,?3)",
            params![request, derived.join(","), now],
        )?;
    }
    if let Some(gap) = gap {
        conn.execute(
            "INSERT OR IGNORE INTO coordination_anomalies(request_id,kind,detail,observed_at)
             VALUES(?1,?2,'',?3)",
            params![request, enum_name(gap)?, now],
        )?;
    }
    Ok(())
}

#[derive(Serialize)]
struct LoggedEvent {
    seq: i64,
    event: serde_json::Value,
    observed_at: String,
}

#[derive(Serialize)]
struct Anomaly {
    kind: String,
    observed_at: String,
}

fn history(conn: &Connection, request: &str) -> Result<(Vec<LoggedEvent>, Vec<Anomaly>)> {
    let events = conn
        .prepare_cached(
            "SELECT seq,event,observed_at FROM coordination_events WHERE request_id=?1 ORDER BY seq",
        )?
        .query_map([request], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get(2)?))
        })?
        .map(|row| {
            let (seq, event, observed_at) = row?;
            Ok(LoggedEvent { seq, event: serde_json::from_str(&event)?, observed_at })
        })
        .collect::<Result<_>>()?;
    let anomalies = conn
        .prepare_cached(
            "SELECT kind,min(observed_at) FROM coordination_anomalies WHERE request_id=?1
             GROUP BY kind ORDER BY 2",
        )?
        .query_map([request], |row| {
            Ok(Anomaly {
                kind: row.get(0)?,
                observed_at: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((events, anomalies))
}

fn enum_name(value: impl Serialize) -> Result<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(name) => Ok(name),
        _ => anyhow::bail!("Coordination status has no serialized name"),
    }
}

impl Store {
    pub(super) fn init_coordination_events(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS coordination_events(
                request_id TEXT NOT NULL, seq INTEGER NOT NULL CHECK(seq>=0),
                event TEXT NOT NULL CHECK(json_valid(event)), observed_at TEXT NOT NULL,
                PRIMARY KEY(request_id,seq));
             CREATE TABLE IF NOT EXISTS coordination_anomalies(
                request_id TEXT NOT NULL, kind TEXT NOT NULL, detail TEXT NOT NULL,
                observed_at TEXT NOT NULL, PRIMARY KEY(request_id,kind,detail));",
            )?;
        Ok(())
    }

    /// Fold every retained request of every owner once, appending newly
    /// observed events. Model-free; reads receipts and writes only the log.
    pub(crate) fn observe_coordination(&self) -> Result<usize> {
        let owners: Vec<(i64, i64)> = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            conn.prepare("SELECT DISTINCT human_id,caller_chat FROM interaction_session_requests")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut seen = 0;
        for (human, chat) in owners {
            let mut before = None;
            loop {
                let page = self.coordination_graph(
                    human,
                    chat,
                    None,
                    GraphQuery {
                        before,
                        limit: Some(MAX_PAGE),
                        request_id: None,
                    },
                )?;
                seen += page.edges.len();
                match page.next_before {
                    Some(next) => before = Some(next),
                    None => break,
                }
            }
        }
        Ok(seen)
    }

    /// Read all of the owner's retained local requests, or the edges incident
    /// to one selected work topic. No prompts, responses or provider text are returned.
    pub(crate) fn coordination_graph(
        &self,
        human: i64,
        chat: i64,
        topic: Option<SessionKey>,
        query: GraphQuery,
    ) -> Result<GraphPage> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Self::coordination_graph_on(&conn, human, chat, topic, query)
    }

    fn coordination_graph_on(
        conn: &Connection,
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
                   json_extract(i.doc,'$.subscription_limit'),src.created_at,t.started_at,
                   coalesce(t.completed_at,
                       CASE WHEN json_extract(p.doc,'$.hold.phase') IN ('expired','canceled')
                       THEN json_extract(p.doc,'$.hold.settled_at') END),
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
                    ORDER BY h.rowid DESC LIMIT 1),
                   json_extract(p.doc,'$.hold')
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
            let result: Option<String> = row.get(16)?;
            let final_return: Option<String> = row.get(17)?;
            let progress = result
                .as_deref()
                .map(|result| super::session_requests::progress_event(&id, result));
            let (return_instruction, return_native_confirmed, return_claim) = return_receipt(
                conn,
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
            let completed_coverage = match &result {
                Some(result) => conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM interaction_deliveries d
                     WHERE d.result_id=?1 AND d.request_id=?2 AND d.human_id=?3
                       AND json_extract(d.doc,'$.current')=1 AND json_extract(d.doc,'$.completed')=1)",
                    params![result, instruction, human],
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
                subscription_limit: row
                    .get::<_, Option<String>>(12)?
                    .and_then(|value| serde_json::from_str(&value).ok()),
                result_deferred,
                completed_coverage,
                blocking_requirement: row.get(18)?,
                hold: row
                    .get::<_, Option<String>>(19)?
                    .map(|doc| serde_json::from_str(&doc))
                    .transpose()?,
                canonical_result: result,
                return_instruction,
                return_native_confirmed,
                return_claim,
            };
            let (coordination, projection_gap, applied) =
                evidence.fold(&row.get::<_, String>(6)?, final_return.is_some());
            record_events(&conn, &id, &applied, projection_gap)?;
            let (history, anomalies) = if query.request_id.is_some() {
                let (events, anomalies) = history(&conn, &id)?;
                (Some(events), Some(anomalies))
            } else {
                (None, None)
            };
            let state = projection_gap.is_none().then_some(coordination.state);
            let actions = projection_gap.is_none().then(|| coordination.actions());
            let key = state
                .map(enum_name)
                .transpose()?
                .unwrap_or_else(|| "unknown".into());
            *task_counts.entry(key).or_insert(0) += 1;
            *return_counts
                .entry(enum_name(coordination.ret)?)
                .or_insert(0) += 1;
            let hold_result = evidence.hold.as_ref().and_then(|hold| hold.result_id);
            let disposition = if evidence.completed_coverage || hold_result.is_some() {
                ReceiptDisposition::Terminal
            } else if evidence.return_instruction.is_some() || evidence.result_deferred {
                ReceiptDisposition::Progress
            } else {
                ReceiptDisposition::Unclassified
            };
            edges.push(Edge {
                request_id: id.clone(),
                from,
                to,
                state,
                delivery: coordination.delivery,
                terminal_return: coordination.ret,
                failure: coordination.failure,
                rejection: coordination.rejection,
                hold: evidence.hold,
                projection_gap,
                admitted_at: row.get(13)?,
                started_at: row.get(14)?,
                finished_at: row.get(15)?,
                receipts: Receipts {
                    instruction: evidence.instruction,
                    native_harness: evidence.native_harness,
                    subscription_limit: evidence.subscription_limit,
                    canonical_result: evidence
                        .canonical_result
                        .or_else(|| hold_result.map(|id| id.to_string())),
                    return_instruction: evidence.return_instruction,
                    return_claim: evidence.return_claim,
                    disposition,
                },
                actions,
                history,
                anomalies,
            });
        }
        Ok(GraphPage {
            schema: "daimon.coordination-graph/v1",
            observed_at: Utc::now().to_rfc3339(),
            coverage: "retained_local_requests; unrecorded refusals are outside coverage; incorporation is declared coverage; event log records first observation, not exact transition time",
            counters_scope: "page",
            task_counts,
            return_counts,
            nodes: nodes.into_values().collect(),
            edges,
            next_before,
        })
    }
}

pub(super) fn dependency_state_on(
    conn: &Connection,
    owner: i64,
    caller: SessionKey,
    id: Uuid,
) -> Result<Option<TaskState>> {
    let page = Store::coordination_graph_on(
        conn,
        owner,
        caller.chat_id,
        Some(caller),
        GraphQuery {
            request_id: Some(id),
            ..Default::default()
        },
    )?;
    Ok(page
        .edges
        .first()
        .filter(|edge| edge.from == caller)
        .and_then(|edge| edge.state))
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
