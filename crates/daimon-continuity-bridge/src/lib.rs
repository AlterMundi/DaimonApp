//! # daimon-continuity-bridge
//!
//! The translation of one conversation between the two engines (core-spec
//! §5.1 R2/R3, M4), with M1's continuity bundle (`daimon-continuity/1`) as
//! the interchange:
//!
//! - [`old_to_core`]: the old engine's bundle becomes the new core's
//!   conversation bundle. Originals keep their text, surface, return
//!   address, dedup key and outcome; the goal keeps objective and status; the
//!   old native session is archived read-only and the new session starts
//!   from a continuity seed built from the conversation's history (C3).
//! - [`core_to_old`]: the new core's documents complete the bundle the old
//!   engine exported at the earlier move: every original the new engine
//!   accepted is added with its outcome, every answer it gave becomes a turn
//!   of the conversation's history (C2), the goal is updated. Originals
//!   still queued are returned separately: the driver journals them for the
//!   old engine, which runs them once it owns the conversation again.
//!
//! The bundle the old engine imports is stamped with M1's digests, so its
//! `continuity import` checks it like any bundle it exported itself.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use daimon_core::engine::ConversationBundle;
use daimon_core::ids::{
    ConsultationId, ConversationId, DeliveryId, HarnessName, HumanId, OriginalId, SessionId,
    Timestamp, TurnId,
};
use daimon_core::model::{
    Attachment, Audience, Author, ConsultScope, Consultation, ConsultationState, Conversation,
    Delivery, DeliveryKind, DeliveryState, Embodiment, Goal, GoalStatus, InputKind, Obligation,
    ObligationState, Original, Phase, Receipts, RefusalReason, ReturnAddress, Session,
    SessionState, Spend, StopRecord, Surface, SurfaceEnvelope, Visibility,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

mod closing;
mod inventory;
pub use closing::{Closing, Left, closing_message, left_behind};
use inventory::recorded_human;
pub use inventory::{CLOSED_BY_MOVE, Entry, Inventory, Label, Row, inventory};

/// The M1 bundle format.
pub const M1_FORMAT: &str = "daimon-continuity/1";

/// A typed error of the translation.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// The input is not a bundle of the expected format.
    #[error("not a {0} bundle")]
    Format(&'static str),
    /// A value could not be encoded or decoded.
    #[error("encoding")]
    Encoding(#[from] serde_json::Error),
    /// An item the contract names has no representation on the other side:
    /// the translation stops instead of guessing.
    #[error("no representation for {0}")]
    Unrepresented(String),
    /// The bundle lacks something the translation needs.
    #[error("bundle lacks {0}")]
    Missing(String),
    /// The old engine was caught mid-way (retryable: export again).
    #[error("caught mid-way, export again: {0}")]
    Unsettled(String),
    /// Originals the other engine could not get back whole (crosscheck 7f):
    /// each with the fields that would be lost or differ. Reported before
    /// anything is imported, so before the owner changes.
    #[error("the move would lose {0:?}")]
    Lost(Vec<(String, Vec<&'static str>)>),
}

/// Where the conversation goes in the new core: decided by the driver, never
/// taken from a default (the harness in particular).
#[derive(Debug, Clone)]
pub struct Target {
    /// The conversation id (the engine flag's key, `CHAT:THREAD`).
    pub conversation: String,
    /// The harness that serves it in the new core.
    pub harness: String,
    /// The identity it is served as.
    pub embodiment: Embodiment,
}

fn table_rows(bundle: &Value, name: &str) -> Vec<Map<String, Value>> {
    let table = &bundle["tables"][name];
    let columns: Vec<String> = table["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c.as_str().map(str::to_owned))
        .collect();
    table["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .map(|row| columns.iter().cloned().zip(row.iter().cloned()).collect())
        .collect()
}

fn parsed(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

fn text(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or_default().to_string()
}

/// The engine-neutral outcome of an old-engine state. Every state the old
/// engine writes is named here; one that is not stops the translation (a
/// contractual item without a representation is never guessed).
fn outcome(state: &str) -> &'static str {
    match state {
        "handled" | "settled" | "accepted" | "routed" | "claude_replied" | "matrix_replied"
        | "foreground" | "completed" | "delivered" | "answered" => "settled",
        // Accepted here and not yet handed to a native session.
        "received" | "queued" | "retained" | "pending" => "queued",
        // Possibly exposed: uncertain, never replayed (C4).
        "processing"
        | "steering"
        | "answering"
        | "started"
        | "sending"
        | "preparing"
        | "undetermined"
        | "uncertain"
        | "preparation_unconfirmed"
        | "awaiting_target"
        | "foreground_captured"
        | "matrix_received"
        | "matrix_requested"
        | "submitted" => "uncertain",
        // Held by the human's stop: kept, and nothing runs until resume.
        "stop_held" | "held" => "held",
        "retained_unsent" => "retained_unsent",
        "interruption" | "interrupted" => "interrupted",
        "claude_rejected" | "refused" | "rejected" => "refused",
        "journaled" => "journaled",
        _ => "unrepresented",
    }
}

/// What the old store proves about the inputs of one conversation, read once:
/// which turns completed, and which inputs became an instruction. "Settled"
/// (answered) is given only with such a proof; without it an input arrives
/// uncertain (told once, never replayed) or open, never silently closed.
pub(crate) struct Proofs {
    completed_turns: std::collections::HashSet<i64>,
    /// The source of each Telegram update, and of each app input (`event_id`
    /// of a `conversation` source). The old store writes a source and its
    /// instruction in one transaction (`interaction.rs`, the instruction
    /// insert), so a source proves its instruction exists, in this topic or
    /// in the one it was routed to.
    source_of_update: BTreeMap<i64, String>,
    source_of_input: BTreeMap<String, String>,
}

impl Proofs {
    pub(crate) fn of(m1: &Value) -> Self {
        let completed_turns = table_rows(m1, "turns")
            .into_iter()
            .filter(|t| text(t.get("status")) == "completed")
            .filter_map(|t| t.get("id").and_then(Value::as_i64))
            .collect();
        let mut source_of_update = BTreeMap::new();
        let mut source_of_input = BTreeMap::new();
        for src in table_rows(m1, "interaction_sources") {
            let id = text(src.get("id"));
            if let Some(update) = src.get("update_id").and_then(Value::as_i64) {
                source_of_update.insert(update, id.clone());
            }
            if text(src.get("channel")).split(':').next() == Some("conversation") {
                source_of_input.insert(text(src.get("event_id")), id);
            }
        }
        Self {
            completed_turns,
            source_of_update,
            source_of_input,
        }
    }

    fn completed(&self, turn: Option<&Value>) -> bool {
        turn.and_then(Value::as_i64)
            .is_some_and(|t| self.completed_turns.contains(&t))
    }
}

/// Settled with its proof, uncertain without.
fn proven(proof: bool) -> &'static str {
    if proof { "settled" } else { "uncertain" }
}

/// The outcome of an old-engine interaction instruction (`TransportPhase`).
/// - `accepted`: the native session took it; answered only if its turn
///   (`local_turn`) completed, else uncertain.
/// - `cancelled` with `new_core_journal` (#1785): handed to the new core's
///   journal, which owns it and delivers it under its key: `journaled`, not
///   imported. `cancelled` with the closing act's `owner_retirement`
///   (kind `closed_by_move`): closed by the move, not processed. Any other
///   `cancelled` (an interrupt the native session
///   confirmed, or a withdrawal before the submission fence) ended without
///   an answer and is never run again: interrupted.
/// - `rejected`: refused by the native side before work: refused.
/// - `submitting`, `steering`, `uncertain`: may have reached the native
///   session: uncertain, never replayed (C4).
fn instruction_outcome(i: &Map<String, Value>, proofs: &Proofs) -> &'static str {
    let doc = parsed(i.get("doc"));
    match i.get("phase").and_then(Value::as_str).unwrap_or_default() {
        "accepted" => proven(proofs.completed(doc.get("local_turn"))),
        // The closing act's form: the old engine's own owner retirement,
        // with the move's kind (scripts/continuity_close.py).
        "cancelled" if doc["owner_retirement"]["kind"] == CLOSED_BY_MOVE => "closed",
        // Somebody waits for it: the Gateway hands it to the new engine
        // after the flip, under its own obligation. It is no original yet.
        "cancelled" if doc["moved"]["as"] == "asked" => "journaled",
        "cancelled" if !doc["new_core_journal"].is_null() => "journaled",
        "cancelled" => "interrupted",
        "rejected" => "refused",
        "submitting" | "steering" | "uncertain" => "uncertain",
        "queued" => "queued",
        "retained_unsent" => "retained_unsent",
        _ => "unrepresented",
    }
}

/// The outcome of a Telegram update (`incoming_updates.status`).
/// - `settled`: its turn completed with an answer; checked against the turn.
/// - `handled`: dispatched as an instruction, whose own phase carries the
///   answer (a restart consults it): settled here only if its source row is
///   in the bundle (written with that instruction), else uncertain.
/// - `journaled`: the engine flag's journal owns it (not imported).
/// - `stop_held`: held by a stop.
fn update_outcome(u: &Map<String, Value>, proofs: &Proofs) -> &'static str {
    let update = u.get("update_id").and_then(Value::as_i64).unwrap_or(0);
    match u.get("status").and_then(Value::as_str).unwrap_or_default() {
        "settled" => proven(proofs.completed(u.get("turn_id"))),
        "handled" => proven(proofs.source_of_update.contains_key(&update)),
        "journaled" => "journaled",
        "stop_held" => "held",
        CLOSED_BY_MOVE => "closed",
        "received" | "queued" => "queued",
        "processing" | "answering" | "started" | "steering" | "undetermined" => "uncertain",
        _ => "unrepresented",
    }
}

/// The outcome of a DaimonApp input (`conversation_inputs.phase`).
/// - `claude_replied`, `matrix_replied`, `answered`: an answer was recorded.
/// - `accepted`, `foreground`, `settled`: answered only if its turn
///   (`local_turn`) completed, else uncertain.
/// - `routed`: now another topic's instruction; settled here only if its
///   source row (written with that instruction) is in the bundle, else
///   uncertain.
/// - `journaled`: the new core's journal owns it (not imported).
fn input_outcome(input: &Map<String, Value>, proofs: &Proofs) -> &'static str {
    let id = text(input.get("id"));
    match input
        .get("phase")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "claude_replied" | "matrix_replied" | "answered" => "settled",
        "accepted" | "foreground" | "settled" => proven(proofs.completed(input.get("local_turn"))),
        "routed" => proven(proofs.source_of_input.contains_key(&id)),
        "journaled" => "journaled",
        "received" | "queued" | "pending" | "retained" => "queued",
        "retained_unsent" => "retained_unsent",
        // No turn ever took it (scripts/continuity_close.py --crossing).
        CLOSED_BY_MOVE => "closed",
        "claude_rejected" => "refused",
        "interruption" => "interrupted",
        "uncertain"
        | "preparation_unconfirmed"
        | "foreground_captured"
        | "matrix_received"
        | "matrix_requested"
        | "claude_unconfirmed"
        | "sending"
        | "steering"
        | "general_delivery" => "uncertain",
        _ => "unrepresented",
    }
}

/// The outcome of a retained return (`engine_flag_returns.phase`).
/// - `routed`: now an attributed input of the topic's route, carried as that
///   instruction: settled here only if that instruction is in the bundle
///   (`interaction_session_authors.flag_return`), else uncertain.
/// - `submitted`: handed to a native turn whose outcome this row does not
///   record: uncertain (a return the new engine wrote keeps its own phase
///   from `engine_flag_return_meta`).
/// - `refused` by the route before any work: kept unsent, retried (#1576).
fn return_outcome(phase: &str, routed: bool) -> &'static str {
    match phase {
        "retained" | "handing" | "queued" => "queued",
        "submitting" | "uncertain" | "submitted" => "uncertain",
        "routed" => proven(routed),
        "refused" => "retained_unsent",
        _ => "unrepresented",
    }
}

/// How the import maps every input of an M1 bundle, by origin, old state,
/// the state it arrives in and its author label, and how many of each, with
/// the count per label and what is still pending: the operator's read-only
/// check before a move (`examples/census.rs`). It reads the one
/// classification ([`inventory`]); nothing is written.
#[must_use]
pub fn census(m1: &Value) -> BTreeMap<String, usize> {
    let inv = inventory(m1);
    let mut out = BTreeMap::new();
    for e in inv.entries.values() {
        *out.entry(format!(
            "{} | {} -> {} | {}",
            e.origin,
            e.old_state,
            e.state,
            e.label.kind()
        ))
        .or_insert(0) += 1;
        *out.entry(format!("label | {}", e.label.kind()))
            .or_insert(0) += 1;
        if e.pending() {
            *out.entry(format!("PENDING | {}", e.origin)).or_insert(0) += 1;
        }
    }
    *out.entry("originals".into()).or_insert(0) += inv.entries.len();
    for (_, status) in &inv.running {
        *out.entry(format!("PENDING | turn {status}")).or_insert(0) += 1;
    }
    out
}

/// The states of an export that the translation has no name for, each once
/// with where it is: the import would refuse the move for any of them.
#[must_use]
pub fn unrepresented(m1: &Value) -> Vec<String> {
    let found: std::collections::BTreeSet<String> = inventory(m1)
        .entries
        .values()
        .filter(|e| e.state == "unrepresented")
        .map(|e| format!("{} {}", e.origin, e.old_state))
        .collect();
    found.into_iter().collect()
}

/// What is still to be done in the old store, by original id (and the turns
/// still running): the move refuses while any is left, and names them. The
/// closing act closes exactly these rows.
#[must_use]
pub fn pending(m1: &Value) -> Vec<Value> {
    let inv = inventory(m1);
    let kept = [
        ("interaction_instructions", "doc"),
        ("general_deliveries", "body"),
        ("conversation_inputs", "doc"),
    ]
    .map(|(table, words)| (table, words, table_rows(m1, table)));
    let mut out: Vec<Value> = inv
        .pending()
        .into_iter()
        .map(|(id, e)| {
            // The row as exported, so the closing act closes exactly it: its
            // session and the SHA-256 of its document (of a delivery, its words).
            let row = kept.iter().find(|(table, ..)| *table == e.row.table).and_then(
                |(_, words, rows)| Some((*words, rows.iter().find(|r| r.get("id") == Some(&e.row.key))?)));
            let session = row.and_then(|(_, r)| r.get("session_id")).cloned().unwrap_or(Value::Null);
            let doc = row.and_then(|(words, r)| r.get(words)).and_then(Value::as_str).map_or(Value::Null, |d| {
                Value::String(format!("{:x}", Sha256::digest(d.as_bytes())))
            });
            json!({"original": id, "origin": e.origin, "table": e.row.table,
                   "key_column": e.row.key_column, "key": e.row.key, "column": e.row.column,
                   "state": e.old_state, "session": session, "doc_sha256": doc,
                   "label": e.label.kind(), "written": e.written,
                   "line": e.text.lines().next().unwrap_or_default().chars().take(100).collect::<String>()})
        })
        .collect();
    out.extend(inv.running.iter().map(|(r, status)| {
        json!({"original": null, "origin": "turn", "table": r.table, "key_column": r.key_column,
               "key": r.key, "column": r.column, "state": status, "session": null, "doc_sha256": null,
               "label": null, "written": 0, "line": ""})
    }));
    out
}

/// The outcome of a delivery to the general (`general_deliveries.phase`):
/// `delivered` into a turn is incorporated only if that turn
/// (`local_turn`) completed, else uncertain. `settled`: its owner settled an
/// uncertain one, with evidence and without running it again. `superseded`:
/// another engine went on in its place, and it never ran.
fn general_outcome(g: &Map<String, Value>, proofs: &Proofs) -> &'static str {
    match g.get("phase").and_then(Value::as_str).unwrap_or_default() {
        "delivered" => proven(proofs.completed(g.get("local_turn"))),
        "settled" => "settled",
        "superseded" => "interrupted",
        "retained_unsent" => "retained_unsent",
        // No native session ever had it (scripts/continuity_close.py --crossing).
        CLOSED_BY_MOVE => "closed",
        "received" | "queued" | "pending" | "retained" => "queued",
        "uncertain" | "sending" | "submitting" | "steering" | "accepted" => "uncertain",
        _ => "unrepresented",
    }
}

/// The one conversion of every time the old engine writes (crosscheck 7b),
/// as milliseconds: an integer is Unix seconds (`requested_at`,
/// `answered_at`), a text RFC 3339 (`updated_at`, `completed_at`); 0 when
/// absent or unreadable.
fn millis(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0).saturating_mul(1000),
        Some(Value::String(s)) => rfc3339_millis(s)
            .and_then(|t| u64::try_from(t).ok())
            .unwrap_or(0),
        _ => 0,
    }
}

/// An RFC 3339 time (`2026-12-11T12:02:53.311463824+00:00`, `...Z`, any
/// offset) as Unix milliseconds. Hand-written: `chrono` is flagged
/// unmaintained by the advisory database for the core's dependency check.
fn rfc3339_millis(s: &str) -> Option<i64> {
    let num = |t: &str, a: usize, b: usize| t.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(s, 0, 4)?, num(s, 5, 7)?, num(s, 8, 10)?);
    let (h, mi, se) = (num(s, 11, 13)?, num(s, 14, 16)?, num(s, 17, 19)?);
    let rest = s.get(19..)?;
    let frac = rest
        .strip_prefix('.')
        .map_or(0, |f| 1 + f.bytes().take_while(u8::is_ascii_digit).count());
    let ms: i64 = format!("{:0<3}", rest.get(1..frac.min(4)).unwrap_or(""))
        .parse()
        .ok()?;
    let offset = match rest.get(frac..)? {
        "Z" | "z" => 0,
        z if z.len() == 6 && z.starts_with(['+', '-']) => {
            [1, -1][usize::from(z.starts_with('-'))] * (num(z, 1, 3)? * 60 + num(z, 4, 6)?)
        }
        _ => return None,
    };
    // Days from the civil date (H. Hinnant's algorithm).
    let y = if mo <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((mo + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some((((days * 24 + h) * 60 + mi - offset) * 60 + se) * 1000 + ms)
}

/// Old-engine stop operations that no longer hold their topics.
const RELEASED: [&str; 4] = ["resumed", "resumed_with_failures", "released", "superseded"];

/// The time a UUID v7 (a stop operation's id) was made, in milliseconds; 0
/// for any other id.
fn uuid_millis(id: &str) -> u64 {
    id.get(..13)
        .map(|s| s.replace('-', ""))
        .and_then(|h| u64::from_str_radix(&h, 16).ok())
        .unwrap_or(0)
}

/// Who wrote an original whose author the old store did not record. An
/// author is never inferred (not the conversation's human, not the target's):
/// what the export does not prove stays unknown, and an unknown author has no
/// human's authority.
pub const UNKNOWN_AUTHOR: &str = "author unknown (the old engine recorded none)";

/// The author a row recorded (a stop's, a consultation's): its human, or
/// unknown. Never presumed.
fn human_author(h: Option<&Value>) -> Author {
    recorded_human(h).map_or_else(
        || Label::Unknown.author(),
        |id| Author::Human {
            id: HumanId::new(id.to_string()),
        },
    )
}

/// The conversation's own internal return address.
fn internal(conv: &ConversationId) -> ReturnAddress {
    ReturnAddress {
        surface: Surface::Internal,
        conversation: conv.0.clone(),
        message: None,
    }
}

fn put<T: serde::Serialize>(
    docs: &mut BTreeMap<String, BTreeMap<String, Value>>,
    kind: &str,
    id: &str,
    v: &T,
) -> Result<(), BridgeError> {
    docs.entry(kind.into())
        .or_default()
        .insert(id.into(), serde_json::to_value(v)?);
    Ok(())
}

/// The turns, the oldest first. The export orders its rows as text, where turn
/// 10 comes before turn 4.
fn turns_of(bundle: &Value) -> Vec<Map<String, Value>> {
    let mut turns = table_rows(bundle, "turns");
    turns.sort_by_key(|t| t.get("id").and_then(Value::as_i64));
    turns
}

/// The native session that the conversation had last, with the harness that it
/// ran on: `(harness, session)`, both from the one reference that the export
/// gives as effective (`native_reference` in the old engine's `continuity.rs`).
/// The harness of the last turn is not that of the session when the turn failed
/// before it had one, and `sessions.codex_thread_id` is of Codex alone. None
/// when the export gives none, or not both.
fn effective(m1: &Value) -> Option<(&str, &str)> {
    let effective = &m1["contract"]["native"]["effective"];
    Some((
        effective["harness"].as_str()?,
        effective["session"].as_str()?,
    ))
}

/// The continuity seed of the new native session: what the daimon was doing,
/// from the conversation's history (C3).
fn seed(bundle: &Value, inv: &Inventory, archived: Option<&str>) -> String {
    let turns = turns_of(bundle);
    let session = archived.map_or_else(
        || "it names no native session of it".to_owned(),
        |id| format!("its native session {id} is archived read-only"),
    );
    let mut out = format!(
        "Continuity seed: this conversation moved from the previous engine; {session}. {} earlier turns.",
        turns.len()
    );
    for t in turns.iter().rev().take(6).rev() {
        // The author label of the original bound to the turn (unknown
        // when none is): never "human" without a proof. The words stay as
        // written.
        let who = inv.turn_label(t.get("id")).seed_name();
        let _ = write!(
            out,
            "\n- {who}: {}\n  answer: {}",
            text(t.get("prompt")),
            text(t.get("assistant_text"))
        );
    }
    out
}

/// The old engine's bundle as the new core's conversation bundle (R2).
pub fn old_to_core(m1: &Value, target: &Target) -> Result<ConversationBundle, BridgeError> {
    if m1["format"] != M1_FORMAT {
        return Err(BridgeError::Format(M1_FORMAT));
    }
    let chat = m1["conversation"]["chat"]
        .as_i64()
        .ok_or_else(|| BridgeError::Missing("conversation.chat".into()))?;
    let thread = m1["conversation"]["thread"].as_i64().unwrap_or(0);
    let inv = inventory(m1);
    let human = m1["conversation"]["human"]
        .as_i64()
        .map(|h| h.to_string())
        .unwrap_or_default();
    let session_row = table_rows(m1, "sessions")
        .into_iter()
        .next()
        .ok_or_else(|| BridgeError::Missing("sessions".into()))?;
    let local = session_row.get("id").and_then(Value::as_i64).unwrap_or(0);
    let conv = ConversationId::new(&target.conversation);
    let turns = turns_of(m1);
    let previous = effective(m1);
    let mut docs = BTreeMap::new();
    let current = SessionId::new(format!("{}~seeded-{local}", conv.0));
    if let Some((harness, native)) = previous {
        let archived = SessionId::new(format!("{}~archived-{local}", conv.0));
        put(
            &mut docs,
            "session",
            &archived.0,
            &Session {
                id: archived.clone(),
                conversation: conv.clone(),
                harness: HarnessName::new(harness),
                native_session: Some(native.to_owned()),
                revision: 0,
                state: SessionState::Archived,
                seed: None,
                harness_version: None,
                identity: None,
                external_writes: false,
                relocating_to: None,
                compacted: None,
                transcript: None,
                workspace: None,
                bound_after: None,
                restorations: Vec::new(),
                not_restored: None,
                guide: None,
                lost: false,
            },
        )?;
    }
    put(
        &mut docs,
        "session",
        &current.0,
        &Session {
            id: current.clone(),
            conversation: conv.clone(),
            harness: HarnessName::new(&target.harness),
            native_session: None,
            revision: 1,
            state: SessionState::Opening,
            seed: Some(seed(m1, &inv, previous.map(|(_, native)| native))),
            harness_version: None,
            identity: None,
            external_writes: false,
            relocating_to: None,
            compacted: None,
            transcript: None,
            workspace: None,
            bound_after: None,
            restorations: Vec::new(),
            not_restored: None,
            guide: None,
            lost: false,
        },
    )?;
    let workspace = session_row
        .get("topic_folder")
        .and_then(Value::as_str)
        .or_else(|| session_row.get("cwd").and_then(Value::as_str))
        .unwrap_or_default()
        .to_string();
    put(
        &mut docs,
        "conversation",
        &conv.0,
        &Conversation {
            id: conv.clone(),
            owner: "imported".into(),
            participants: vec![HumanId::new(&human)],
            workspace,
            embodiment: target.embodiment.clone(),
            harness: Some(HarnessName::new(&target.harness)),
            session: Some(current.clone()),
            revision: 1,
            stop: None,
            pause: None,
            reachable: Vec::new(),
            automatic: daimon_core::model::Automatic::default(),
            untold_pause: None,
            resumed: None,
            fence: None,
            kept_texts: Vec::new(),
            untold_cuts: Vec::new(),
            arbiter: false,
            // The entry sets it at every start (#1779 review).
            home_surface: None,
            told_closed: false,
        },
    )?;
    // The topic's durable stop decides whether it is stopped (crosscheck 7a
    // and its review): one not released holds the conversation; an original
    // a released stop held stays unrun (never replayed), on its own.
    let stop_op = table_rows(m1, "stop_operations")
        .into_iter()
        .rfind(|s| !RELEASED.contains(&text(s.get("phase")).as_str()));
    let observed = table_rows(m1, "native_input_receipts");
    for u in table_rows(m1, "incoming_updates") {
        let mut payload = parsed(u.get("payload_json"));
        // The old engine keeps a forward's origin beside the update.
        if let Some(origin) = u.get("forwarded_origin_json").filter(|o| o.is_string()) {
            payload["forwarded_origin"] = parsed(Some(origin));
        }
        let m = &payload["message"];
        let update = u.get("update_id").and_then(Value::as_i64).unwrap_or(0);
        // Only what the inventory counts: a person's message, not a command,
        // not one the journal owns (the incoming engine takes it from there).
        let Some(entry) = inv.entries.get(&format!("o-tg{update}")) else {
            continue;
        };
        let body = entry.text.clone();
        // A voice clip's attributed transcript is its text (F13).
        let kind = if !m["voice"].is_null() {
            InputKind::VoiceTranscript
        } else if !m["document"].is_null() || m["photo"].as_array().is_some_and(|p| !p.is_empty()) {
            InputKind::File
        } else if let Some(q) = m["reply_to_message"]["text"].as_str() {
            InputKind::QuotedReply { quoted: q.into() }
        } else {
            InputKind::Text
        };
        let status = u.get("status").and_then(Value::as_str).unwrap_or_default();
        let state_name = match entry.state {
            "held" if stop_op.is_none() => "interrupted",
            other => other,
        };
        let (phase, state) = phase_of(
            state_name,
            &format!(
                "t-previous{}",
                u.get("turn_id").and_then(Value::as_i64).unwrap_or(0)
            ),
        )
        .map_err(|_| {
            BridgeError::Unrepresented(format!("telegram update {update} in state {status}"))
        })?;
        // The three receipts, from what the old engine recorded.
        let incorporated = observed
            .iter()
            .find(|r| r.get("update_id").and_then(Value::as_i64) == Some(update))
            .map(|r| millis(r.get("observed_at")));
        let published = turns
            .iter()
            .find(|t| {
                t.get("id") == u.get("turn_id") && !u.get("turn_id").is_none_or(Value::is_null)
            })
            .filter(|_| state_name == "settled")
            .map(|t| millis(t.get("completed_at")));
        let receipts = Receipts {
            reception: Timestamp(millis(u.get("updated_at"))),
            incorporation: incorporated.map(Timestamp),
            publication: published.map(Timestamp),
            // An imported message is history: no reaction is owed on it.
            shown: None,
        };
        // A private chat's answer is for its human only.
        let audience = if m["chat"]["type"] == "private" {
            // A private chat is one person's: its id is theirs.
            Audience::Human {
                id: HumanId::new(
                    m["from"]["id"]
                        .as_i64()
                        .or_else(|| m["chat"]["id"].as_i64())
                        .unwrap_or_default()
                        .to_string(),
                ),
            }
        } else {
            Audience::Everyone
        };
        let id = OriginalId::new(format!("o-tg{update}"));
        let o = Original {
            id: id.clone(),
            conversation: conv.clone(),
            author: entry.label.author(),
            surface: Surface::Telegram,
            kind,
            text: body,
            attachments: Vec::new(),
            return_address: ReturnAddress {
                surface: Surface::Telegram,
                conversation: format!("{chat}:{thread}"),
                message: m["message_id"].as_i64().map(|i| i.to_string()),
            },
            audience: audience.clone(),
            receipts: receipts.clone(),
            obligation: Some(Obligation {
                owner: conv.clone(),
                state,
            }),
            refers_to: None,
            consultation: None,
            phase,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            wake: daimon_core::model::WakeClass::Evidence,
            dedup: Some(format!("tg:{update}")),
            envelope: Some(SurfaceEnvelope::telegram(&payload)),
            again: None,
            speaks_to: None,
            commission: None,
            project: None,
        };
        put(&mut docs, "original", &id.0, &o)?;
    }
    let address = format!("{chat}:{thread}");
    carry_more(m1, &conv, &address, &inv, &mut docs)?;
    // Stopped, also with nothing queued, confirmed as the old engine saw
    // it: nothing runs until the human resumes it (C8).
    let stop = stop_op.map(|s| {
        let at = Timestamp(uuid_millis(&text(s.get("id"))));
        StopRecord {
            confirmed_at: (text(s.get("phase")) == "stopped").then_some(at),
            by: human_author(s.get("human")),
            evidence: None,
            at,
            said: false,
            resume: None,
            paused_goal: None,
        }
    });
    if let (Some(stop), Some(c)) = (
        stop,
        docs.get_mut("conversation")
            .and_then(|m| m.get_mut(&conv.0)),
    ) {
        c["stop"] = serde_json::to_value(stop)?;
    }
    // The native goal as M1 observed it through the adapter's read, beside
    // the Gateway's own goal row: reconciled, or the translation stops.
    let native = native_goal_of(m1)?;
    let gateway = table_rows(m1, "gateway_goals").into_iter().next();
    if gateway.is_none() {
        if let Some(n) = native
            .as_ref()
            .filter(|n| !no_goal_left(n["status"].as_str()))
        {
            return Err(BridgeError::Unrepresented(format!(
                "a native goal ({}) with no Gateway goal row: the bundle has only its objective's digest",
                n["status"]
            )));
        }
    }
    if let Some(g) = gateway {
        let status = match g.get("status").and_then(Value::as_str) {
            Some("paused") => GoalStatus::Paused,
            Some("complete" | "completed" | "done") => GoalStatus::Complete,
            Some("active") => GoalStatus::Active,
            other => return Err(BridgeError::Unrepresented(format!("goal status {other:?}"))),
        };
        // An observed native goal is what runs: its status, spend and budget
        // win over the row's; its objective must be the row's.
        let status = match &native {
            Some(n) => {
                let objective = g
                    .get("objective")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if n["objective_sha256"].is_string()
                    && n["objective_sha256"] != json!(text_sha(objective))
                {
                    return Err(BridgeError::Unrepresented(
                        "a native goal whose objective is not the Gateway goal's".into(),
                    ));
                }
                match n["status"].as_str() {
                    Some("active") => GoalStatus::Active,
                    Some("paused") => GoalStatus::Paused,
                    Some("complete") => GoalStatus::Complete,
                    other => {
                        return Err(BridgeError::Unrepresented(format!(
                            "native goal status {other:?}"
                        )));
                    }
                }
            }
            None => status,
        };
        // Spend and budget as the old engine recorded them (its detail).
        let mut detail = parsed(g.get("detail"));
        if let (Some(n), Some(d)) = (&native, detail.as_object_mut()) {
            for (from, to) in [
                ("token_budget", "tokenBudget"),
                ("tokens_used", "tokensUsed"),
                ("time_used_seconds", "timeUsedSeconds"),
            ] {
                if n[from].is_u64() {
                    d.insert(to.into(), n[from].clone());
                }
            }
            // A budget the native read observed as absent (an explicit null)
            // is no limit: the row's earlier limit goes, in both spellings.
            // A field the read did not carry stays unknown (the row's).
            if n.get("token_budget").is_some_and(Value::is_null) {
                d.remove("tokenBudget");
                d.remove("token_budget");
            }
        } else if let Some(n) = &native {
            detail = json!({"tokenBudget": n["token_budget"], "tokensUsed": n["tokens_used"], "timeUsedSeconds": n["time_used_seconds"]});
        }
        let num = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| detail.get(*k).and_then(Value::as_u64))
                .unwrap_or(0)
        };
        let budget = ["tokenBudget", "token_budget"]
            .iter()
            .find_map(|k| detail.get(*k).and_then(Value::as_u64))
            .map(|tokens| Spend { tokens, seconds: 0 });
        let rounds =
            u64::try_from(g.get("rounds").and_then(Value::as_i64).unwrap_or(0)).unwrap_or(0);
        let author = Author::Human {
            id: HumanId::new(&human),
        };
        put(
            &mut docs,
            "goal",
            &conv.0,
            &Goal {
                conversation: conv.clone(),
                session: current.clone(),
                objective: text(g.get("objective")),
                revision: rounds + 1,
                status,
                paused_by: (status == GoalStatus::Paused).then(|| author.clone()),
                budget,
                accounting: Spend {
                    tokens: num(&["tokensUsed", "tokens_used", "tokens"]),
                    seconds: num(&["timeUsedSeconds", "time_used_seconds", "seconds"]),
                },
                native_goal_ref: None,
                braked: None,
                waiting: None,
                woken: None,
                decided_at: None,
                updated_by: author,
                updated_at: Timestamp(millis(g.get("updated_at"))),
            },
        )?;
    }
    Ok(ConversationBundle::new(conv, docs))
}

/// Whether a goal's recorded status says that no goal is left: the one rule
/// of every gate a move passes. `cleared` is what `/goal clear` leaves behind:
/// Claude's transcript keeps the goal's record, so its reader never says
/// `none` again. Any other status refuses the move, a finished one too.
#[must_use]
pub fn no_goal_left(status: Option<&str>) -> bool {
    matches!(status, Some("none" | "cleared"))
}

/// The native goal M1 recorded for the effective native session: `None`
/// when the adapter's read found none; an error when it was not read (an
/// unread native goal is unknown, never "no goal") or when M1 recorded it in
/// a form this translation does not know.
fn native_goal_of(m1: &Value) -> Result<Option<Value>, BridgeError> {
    let goals = m1["contract"]["goals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut found = None;
    for g in goals.into_iter().filter(|g| g["kind"] == "native") {
        match (g["state"].as_str(), g["status"].as_str()) {
            (Some("observed"), Some("none")) => {}
            (Some("observed"), Some(_)) => found = Some(g),
            _ => {
                return Err(BridgeError::Unrepresented(format!(
                    "the native goal of {} was not read (export with --native-goals)",
                    g["native_session"]
                )));
            }
        }
    }
    Ok(found)
}

/// The digest M1 gives an objective text.
fn text_sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn sha(v: &Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).unwrap_or_default())
    )
}

/// Stamps M1's digests (each table's and the bundle's).
pub fn stamp(bundle: &mut Value) {
    if let Some(tables) = bundle["tables"].as_object_mut() {
        for table in tables.values_mut() {
            let d = sha(&json!({"columns": table["columns"], "rows": table["rows"]}));
            table["sha256"] = json!(d);
        }
    }
    let mut body = bundle.clone();
    if let Some(o) = body.as_object_mut() {
        o.remove("sha256");
        o.remove("exported_at");
    }
    bundle["sha256"] = json!(sha(&body));
}

/// The native session of the new core's current session.
fn current_native(core: &ConversationBundle) -> Option<String> {
    core.docs.get("session").and_then(|s| {
        s.values()
            .filter(|s| s["state"]["state"] != "archived")
            .find_map(|s| s["native_session"].as_str().map(str::to_owned))
    })
}

/// The text of the new engine's answers to an original (empty when none).
/// A time as the old engine writes it in its rows (RFC 3339 with
/// nanoseconds and `+00:00`, M5 finding 4). The driver passes `@SECONDS`;
/// any other form is kept as given.
pub fn old_time(now: &str) -> String {
    match now.strip_prefix('@').and_then(|s| s.parse::<u64>().ok()) {
        Some(secs) => daimon_core::ids::Timestamp(secs.saturating_mul(1_000)).rfc3339(),
        None => now.to_string(),
    }
}

/// The answer texts the new core gave to an original, as written.
fn answers(core: &ConversationBundle, id: &str) -> Vec<String> {
    let covers = |d: &&Value| {
        d["covers"]
            .as_array()
            .is_some_and(|c| c.iter().any(|x| x == id))
    };
    core.docs
        .get("delivery")
        .into_iter()
        .flat_map(|d| d.values())
        .filter(|d| d["kind"] == "answer" && covers(d))
        .filter_map(|d| d["text"].as_str().map(str::to_owned))
        .collect()
}

/// How the old engine keeps an instruction the new core answered: the
/// native receiver's rule (`daimon_engine_flag::disposition`, as the test
/// entry's emitter applies it; M5 review r1) with the instruction's retained
/// request ids. Settled (`accepted`) when a declaration covers it (by a
/// request id, the instruction or the original) and completes one of its
/// requests; any other answer of the new core (none, another instruction
/// covered, progress) leaves it open, kept as evidence. One the new core
/// never answered itself (it arrived answered) keeps its state.
fn instruction_settles(core: &ConversationBundle, old: &Value, o: &Value, instr: &str) -> bool {
    // Its retained requests: the instruction's own, and the session request
    // it executes, named in its author (the obligation's id).
    let mut requests: Vec<String> = table_rows(old, "interaction_instructions")
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(instr))
        .and_then(|r| serde_json::from_value(parsed(r.get("doc"))["requests"].clone()).ok())
        .unwrap_or_default();
    requests.extend(
        daimon_core::declaration::request_of(o["author"]["name"].as_str().unwrap_or(""))
            .map(str::to_owned),
    );
    let orig = o["id"].as_str().unwrap_or_default();
    daimon_core::declaration::completes(&answers(core, orig), &[instr, orig], &requests)
}

/// The harness's early stop of the turn that answered an original (#1637).
fn stopped_early(core: &ConversationBundle, id: &str) -> Option<daimon_core::model::EarlyStop> {
    let covers = |d: &&Value| {
        d["covers"]
            .as_array()
            .is_some_and(|c| c.iter().any(|x| x == id))
    };
    let turns = core.docs.get("turn")?;
    core.docs
        .get("delivery")?
        .values()
        .filter(|d| d["kind"] == "answer" && covers(d))
        .filter_map(|d| turns.get(d["turn"].as_str()?)?.get("stopped_early"))
        .find_map(|s| serde_json::from_value(s.clone()).ok())
}

/// The answer as history keeps it: what a person could read, no declaration,
/// then the harness's status when it stopped the answer early.
fn answer_of(core: &ConversationBundle, id: &str) -> String {
    let mut parts: Vec<_> = answers(core, id)
        .iter()
        .map(|t| daimon_core::declaration::strip(t))
        .collect();
    if !parts.is_empty() {
        parts.extend(stopped_early(core, id).map(|s| s.notice(true)));
    }
    parts.join("\n\n")
}

/// The turn of the old engine's history for an original the new engine
/// answered (C2): its text, the new engine's answer, the native session and
/// harness the new engine used. The id is `core:<original>`; the importing
/// store assigns its own id, stable per source (`continuity import`).
fn answer_turn(
    core: &ConversationBundle,
    bundle: &mut Value,
    o: &Value,
    session: &Value,
    human: i64,
    now: &str,
) {
    let id = o["id"].as_str().unwrap_or_default();
    let answer = answer_of(core, id);
    let current_native = current_native(core);
    let harness = core.docs.get("conversation").and_then(|c| {
        c.values()
            .find_map(|c| c["harness"].as_str().map(str::to_owned))
    });
    // The words as written; who wrote them is kept apart, by the
    // instruction bound to this turn and its authorship (review r7).
    let prompt = o["text"].clone();
    let turn = obj(
        &json!({"id": format!("core:{id}"), "session_id": session, "from_user_id": human,
        "prompt": prompt, "review_json": "null", "status": "completed", "assistant_text": answer,
        "started_at": old_time(now), "completed_at": old_time(now), "native_thread_id": current_native,
        "execution_harness": harness, "private_handoff": 0}),
    );
    set_row(bundle, "turns", &turn, &["id"]);
}

/// A JSON object's fields (a row).
fn obj(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn set_row(bundle: &mut Value, table: &str, values: &Map<String, Value>, key: &[&str]) {
    let t = &mut bundle["tables"][table];
    // A table the base did not carry (no row of this conversation yet) is
    // carried with this row's columns: a row is never dropped silently (the
    // import refuses a column the store does not have).
    if t.is_null() {
        *t = json!({"columns": values.keys().collect::<Vec<_>>(), "rows": []});
    }
    let columns: Vec<String> = t["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c.as_str().map(str::to_owned))
        .collect();
    let row: Vec<Value> = columns
        .iter()
        .map(|c| values.get(c).cloned().unwrap_or(Value::Null))
        .collect();
    let rows = t["rows"].as_array_mut();
    let Some(rows) = rows else { return };
    let index = |name: &str| columns.iter().position(|c| c == name);
    let same = |r: &Value| {
        key.iter().all(|k| {
            index(k).is_some_and(|i| r[i] == values.get(*k).cloned().unwrap_or(Value::Null))
        })
    };
    if let Some(existing) = rows.iter_mut().find(|r| same(r)) {
        for (i, c) in columns.iter().enumerate() {
            if let Some(v) = values.get(c) {
                existing[i] = v.clone();
            }
        }
    } else {
        rows.push(Value::Array(row));
    }
}

/// What the old engine receives back (R3).
#[derive(Debug, Clone)]
pub struct Rollback {
    /// The completed M1 bundle, stamped, for `continuity import`.
    pub bundle: Value,
    /// Telegram updates of originals still queued in the new core: the
    /// driver journals them for the old engine (carry keys).
    pub carry: Vec<Value>,
    /// Web submissions still queued in the new core: the driver journals
    /// them for the old engine's web entry (carry keys).
    pub carry_web: Vec<Value>,
    /// Instructions of the old store the new core never sent to its
    /// harness: the driver journals each for the old engine
    /// (`{"carry_instruction": ID}`), which runs it under its own id.
    pub carry_instructions: Vec<Value>,
}

/// What R3 hands the driver to journal for the old engine, besides Telegram.
#[derive(Default)]
struct Carries {
    web: Vec<Value>,
    instructions: Vec<Value>,
}

/// The new core's documents completing the old engine's earlier bundle (R3).
pub fn core_to_old(
    core: &ConversationBundle,
    base: &Value,
    now: &str,
) -> Result<Rollback, BridgeError> {
    if base["format"] != M1_FORMAT {
        return Err(BridgeError::Format(M1_FORMAT));
    }
    // The new core's export must be intact and of the conversation the
    // base bundle (and the handover's key) names: anything else would be
    // certified by an exact read-back of the wrong data.
    if core.format != daimon_core::engine::BUNDLE_FORMAT || !core.intact() {
        return Err(BridgeError::Format(daimon_core::engine::BUNDLE_FORMAT));
    }
    let chat = base["conversation"]["chat"].as_i64().unwrap_or(0);
    let thread = base["conversation"]["thread"].as_i64().unwrap_or(0);
    if core.conversation.0 != format!("{chat}:{thread}") {
        return Err(BridgeError::Unrepresented(format!(
            "a bundle of {} completing the base of {chat}:{thread}",
            core.conversation.0
        )));
    }
    let human = base["conversation"]["human"].as_i64().unwrap_or(0);
    let session = base["conversation"]["session"].clone();
    let mut bundle = base.clone();
    let existing: BTreeMap<i64, Map<String, Value>> = table_rows(base, "incoming_updates")
        .into_iter()
        .filter_map(|u| u.get("update_id").and_then(Value::as_i64).map(|i| (i, u)))
        .collect();
    let docs = |kind: &str| core.docs.get(kind).cloned().unwrap_or_default();
    let mut carry = Vec::new();
    let mut lost = Vec::new();
    // Stopped by the human on the new engine: still-queued originals stay
    // held by that stop in the old engine, never run on arrival (C8).
    let stopped = docs("conversation").values().any(|c| !c["stop"].is_null());
    for o in docs("original").values() {
        let Some(update) = o["dedup"]
            .as_str()
            .and_then(|d| d.strip_prefix("tg:"))
            .and_then(|n| n.parse::<i64>().ok())
        else {
            continue;
        };
        let phase = o["phase"]["phase"].as_str().unwrap_or_default();
        // Every phase named; only an original proven never sent runs on
        // arrival (C4). One exposed to the harness, or covered by a result
        // that had nothing for its audience (unanswered), keeps its open
        // obligation and is never run again automatically.
        let status = match phase {
            "answered" | "resolved" => "settled",
            "uncertain" | "submitting" | "accepted" | "unanswered" => "undetermined",
            "interrupted" | "reconciliation" => "interruption",
            "queued" | "retained_unsent" if stopped => "stop_held",
            "queued" | "retained_unsent" => "received",
            other => {
                return Err(BridgeError::Unrepresented(format!(
                    "original phase {other}"
                )));
            }
        };
        // The update as the surface gave it (crosscheck 7f): the stored row,
        // else the envelope the new engine kept from ingress; either is
        // checked against the other, and anything missing or different is
        // reported before the import.
        // An envelope that keeps no payload (only a presumed author) is none
        // to hand back.
        let envelope: Option<SurfaceEnvelope> =
            serde_json::from_value::<Option<SurfaceEnvelope>>(o["envelope"].clone())?
                .filter(|e| !e.raw.is_null());
        let payload = match (existing.get(&update), &envelope) {
            (Some(u), _) => parsed(u.get("payload_json")),
            (None, Some(e)) => e.raw.clone(),
            (None, None) => {
                lost.push((text(o.get("id")), vec!["envelope", "chat.type", "files"]));
                continue;
            }
        };
        if let Some(e) = &envelope {
            let seen = SurfaceEnvelope::telegram(&payload);
            let differs: Vec<&'static str> = [
                ("update_id", payload["update_id"] != json!(update)),
                ("chat.type", seen.chat_type != e.chat_type),
                ("forum_topic", seen.forum_topic != e.forum_topic),
                ("files", seen.files != e.files),
            ]
            .into_iter()
            .filter_map(|(f, d)| d.then_some(f))
            .collect();
            if !differs.is_empty() {
                lost.push((text(o.get("id")), differs));
            }
        }
        let previous = existing
            .get(&update)
            .and_then(|u| u.get("status"))
            .and_then(Value::as_str)
            .map(outcome);
        let mut row = obj(
            &json!({"update_id": update, "payload_json": payload.to_string(),
            "status": status, "instance_id": "core-m4-bridge", "updated_at": old_time(now),
            "topic_creation_control": 0}),
        );
        if let Some(u) = existing.get(&update) {
            for (k, v) in u {
                if k != "status" && k != "updated_at" {
                    row.insert(k.clone(), v.clone());
                }
            }
        }
        set_row(&mut bundle, "incoming_updates", &row, &["update_id"]);
        if status == "received" {
            carry.push(payload.clone());
        }
        // An answer the new engine gave becomes a turn of the history (C2).
        if status == "settled" && previous != Some("settled") {
            answer_turn(core, &mut bundle, o, &session, human, now);
        }
    }
    if !lost.is_empty() {
        return Err(BridgeError::Lost(lost));
    }
    let mut carries = Carries::default();
    carry_back(core, base, &mut bundle, now, stopped, &mut carries)?;
    let stop = docs("conversation")
        .values()
        .next()
        .map(|c| c["stop"].clone())
        .unwrap_or_default();
    stop_back(&stop, base, &mut bundle, (chat, thread, human));
    if let Some(g) = docs("goal").values().next() {
        let rounds = g["revision"].as_u64().unwrap_or(1).saturating_sub(1);
        // Spend and budget kept (C5).
        let detail = json!({"tokensUsed": g["accounting"]["tokens"],
            "timeUsedSeconds": g["accounting"]["seconds"], "tokenBudget": g["budget"]["tokens"]});
        let mut row = obj(
            &json!({"chat_id": chat, "thread_id": thread, "human_id": human,
            "id": format!("core-goal-{}", g["revision"]), "objective": g["objective"],
            "status": g["status"], "parent_instruction": "", "rounds": rounds,
            "pending_dispatch": 0, "updated_at": old_time(now), "detail": detail.to_string()}),
        );
        if let Some(old) = table_rows(base, "gateway_goals").into_iter().next() {
            for k in ["id", "parent_instruction", "last_instruction"] {
                if let Some(v) = old.get(k) {
                    row.insert(k.into(), v.clone());
                }
            }
        }
        set_row(
            &mut bundle,
            "gateway_goals",
            &row,
            &["chat_id", "thread_id"],
        );
    }
    bundle["carried_from"] = json!({"format": core.format, "digest": core.digest});
    stamp(&mut bundle);
    Ok(Rollback {
        bundle,
        carry,
        carry_web: carries.web,
        carry_instructions: carries.instructions,
    })
}

/// The topic's durable stop on the way back (crosscheck 7a): a stop of the
/// new engine is a stop operation of this topic alone, confirmed as the new
/// engine confirmed it, so the old engine holds the topic (with nothing
/// queued too) and the human resumes or releases it there. A topic resumed
/// on the new engine releases a stop of this topic alone; one the human
/// gave for every topic stays the old engine's to lift.
fn stop_back(
    stop: &Value,
    base: &Value,
    bundle: &mut Value,
    (chat, thread, human): (i64, i64, i64),
) {
    let held = table_rows(base, "stop_operations")
        .into_iter()
        .rfind(|s| !RELEASED.contains(&text(s.get("phase")).as_str()));
    let phase = if stop["confirmed_at"].is_null() {
        "unconfirmed"
    } else {
        "stopped"
    };
    let row = match held {
        Some(mut s) if parsed(s.get("document"))["scope"] == "topic" => {
            let phase = if stop.is_null() { "released" } else { phase };
            let mut doc = parsed(s.get("document"));
            doc["phase"] = json!(phase);
            s.insert("phase".into(), json!(phase));
            s.insert("document".into(), json!(doc.to_string()));
            s
        }
        Some(_) => return,
        None if stop.is_null() => return,
        None => {
            let id = format!("core-stop-{chat}-{thread}-{}", stop["at"]);
            let native = table_rows(base, "sessions")
                .first()
                .and_then(|s| s.get("codex_thread_id").cloned());
            let target = json!({"key": {"chat_id": chat, "thread_id": thread}, "native": native,
                "was_busy": false, "before": null, "paused": null, "phase": "native_stopped",
                "reason": "stopped on the new engine", "resume_turn": null, "physical": null});
            let doc = json!({"id": id, "human": human, "phase": phase, "targets": [target], "scope": "topic"});
            obj(
                &json!({"id": id, "human": human, "nonce": id, "phase": phase, "document": doc.to_string()}),
            )
        }
    };
    set_row(bundle, "stop_operations", &row, &["id"]);
}

/// The files an old-engine row refers to, as core attachments (the bytes
/// travel with the bundle; see [`carried_files`]).
fn attachments(m1: &Value, row: &Value) -> Vec<Attachment> {
    // Borrowed: it has the bytes of every file, and this runs for each input.
    let Some(files) = m1["files"].as_object() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    collect_refs(row, files, &mut found);
    found.sort();
    found.dedup();
    found
        .into_iter()
        .map(|key| {
            let f = &files[&key];
            Attachment {
                name: key.rsplit('/').next().unwrap_or(&key).to_string(),
                media_type: f["mime"]
                    .as_str()
                    .unwrap_or("application/octet-stream")
                    .to_string(),
                bytes: f["bytes"].as_u64().unwrap_or(0),
                digest: format!("sha256:{}", f["sha256"].as_str().unwrap_or_default()),
                kept_at: None,
            }
        })
        .collect()
}

fn collect_refs(v: &Value, files: &Map<String, Value>, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            if let Ok(inner) = serde_json::from_str::<Value>(s) {
                if inner.is_object() || inner.is_array() {
                    collect_refs(&inner, files, out);
                }
            }
            for prefix in ["files/", "voice/"] {
                let key = format!("{prefix}{s}");
                if files.contains_key(&key) {
                    out.push(key);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_refs(x, files, out)),
        Value::Object(o) => o.values().for_each(|x| collect_refs(x, files, out)),
        _ => {}
    }
}

/// The carried file bytes (base64), by bundle key, for the incoming engine's
/// file store.
pub fn carried_files(m1: &Value) -> BTreeMap<String, String> {
    m1["files"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, f)| f["data"].as_str().map(|d| (k.clone(), d.to_string())))
        .collect()
}

/// Reads an M1 bundle as the old engine writes it (gzip JSON).
pub fn read_m1(path: &std::path::Path) -> Result<Value, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    flate2::read::GzDecoder::new(file)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes the carried files of an M1 bundle into the incoming engine's file
/// store `dir`, each under its bundle key with `/` made `-` (R2 step 5).
/// Writing them again writes the same bytes. Returns how many.
pub fn write_carried_files(m1: &Value, dir: &std::path::Path) -> Result<usize, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let files = carried_files(m1);
    for (key, data) in &files {
        let bytes = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            data.split_whitespace().collect::<String>(),
        )
        .map_err(|e| format!("bad file data: {e}"))?;
        let path = dir.join(key.replace('/', "-"));
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(files.len())
}

fn phase_of(outcome: &str, turn: &str) -> Result<(Phase, ObligationState), BridgeError> {
    Ok(match outcome {
        "settled" => (
            Phase::Answered,
            ObligationState::Answered {
                turn: TurnId::new(turn),
            },
        ),
        "uncertain" => (
            Phase::Uncertain {
                since: Timestamp(0),
                // The old store does not say. The core tells it only with the
                // first human message there ever was in its conversation.
                told: false,
            },
            ObligationState::Open,
        ),
        "retained_unsent" => (
            Phase::RetainedUnsent {
                retry_at: Timestamp(0),
                reason: RefusalReason::Unavailable,
            },
            ObligationState::Open,
        ),
        // Closed by the move, not processed (the closing act): history.
        "interrupted" | "refused" | "closed" => (Phase::Interrupted, ObligationState::Released),
        // Held by a stop: queued, and the conversation carries the stop.
        "queued" | "held" => (Phase::Queued, ObligationState::Open),
        other => return Err(BridgeError::Unrepresented(format!("state {other}"))),
    })
}

#[allow(clippy::too_many_arguments)]
fn original(
    conv: &ConversationId,
    id: String,
    author: Author,
    surface: Surface,
    kind: InputKind,
    text: String,
    attachments: Vec<Attachment>,
    address: ReturnAddress,
    outcome: &str,
    dedup: String,
) -> Result<Original, BridgeError> {
    let (phase, state) = phase_of(outcome, &format!("t-previous-{id}"))?;
    Ok(Original {
        id: OriginalId::new(id),
        conversation: conv.clone(),
        author,
        surface,
        kind,
        text,
        attachments,
        return_address: address,
        audience: Audience::Everyone,
        receipts: Receipts::default(),
        obligation: Some(Obligation {
            owner: conv.clone(),
            state,
        }),
        refers_to: None,
        consultation: None,
        phase,
        attempts: Vec::new(),
        declined_by: Vec::new(),
        wake: daimon_core::model::WakeClass::Evidence,
        dedup: Some(dedup),
        envelope: None,
        again: None,
        speaks_to: None,
        commission: None,
        project: None,
    })
}

fn delivery_state(phase: &str, message: Option<String>) -> DeliveryState {
    match phase {
        "sent" | "published" | "delivered" | "settled" => DeliveryState::Published {
            message,
            at: Timestamp(0),
        },
        "pending" | "queued" | "retained" => DeliveryState::Pending,
        // Possibly sent: it stays uncertain, never sent again automatically.
        _ => DeliveryState::Uncertain {
            since: Timestamp(0),
            revision: 0,
        },
    }
}

/// Web originals with voice and files, session-request instructions,
/// retained returns, consultations and deliveries per destination and part.
fn carry_more(
    m1: &Value,
    conv: &ConversationId,
    address: &str,
    inv: &Inventory,
    docs: &mut BTreeMap<String, BTreeMap<String, Value>>,
) -> Result<(), BridgeError> {
    for input in table_rows(m1, "conversation_inputs") {
        let id = text(input.get("id"));
        let doc = parsed(input.get("doc"));
        let voice = doc.get("voice").is_some_and(Value::is_object);
        let files = attachments(m1, &Value::Object(input.clone()));
        let kind = if voice {
            InputKind::VoiceTranscript
        } else if files.is_empty() {
            InputKind::Text
        } else {
            InputKind::File
        };
        // Journaled for the new core: its journal owns it (not imported).
        let Some(entry) = inv.entries.get(&format!("o-web-{id}")) else {
            continue;
        };
        let o = original(
            conv,
            format!("o-web-{id}"),
            entry.label.author(),
            Surface::Web,
            kind,
            entry.text.clone(),
            files,
            ReturnAddress {
                surface: Surface::Web,
                conversation: conv.0.clone(),
                message: Some(id.clone()),
            },
            entry.state,
            format!("web:{id}"),
        )?;
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    let authors = table_rows(m1, "interaction_session_authors");
    for i in table_rows(m1, "interaction_instructions") {
        let id = text(i.get("id"));
        // Handed to the new core's journal (#1785): the journal owns it and
        // delivers it under its key; importing it too would be a copy that
        // takes that key as already answered.
        let Some(entry) = inv.entries.get(&format!("o-instr-{id}")) else {
            continue;
        };
        // A return of a cross-session event (review r9) keeps the key the
        // live receiver uses, so a retry of the event finds it here.
        let event = authors
            .iter()
            .find(|a| text(a.get("input_id")) == text(i.get("input_id")))
            .and_then(|a| {
                parsed(a.get("doc"))["cross_engine_event"]
                    .as_str()
                    .map(str::to_string)
            });
        // Answered where a person wrote it only where the record proves it
        // (the inventory's return); everything else stays internal.
        let (surface, address) = entry
            .ret
            .clone()
            .unwrap_or_else(|| (Surface::Internal, internal(conv)));
        let o = original(
            conv,
            format!("o-instr-{id}"),
            entry.label.author(),
            surface,
            InputKind::Text,
            entry.text.clone(),
            Vec::new(),
            address,
            entry.state,
            event.map_or_else(|| format!("instruction:{id}"), |e| format!("event:{e}")),
        )?;
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    // A module's return keeps its producer, id, phase and receipts as the
    // new engine had them, while the old engine left the row as R3 wrote it
    // (crosscheck 7c); otherwise its phase is the old engine's.
    let meta: BTreeMap<String, Map<String, Value>> = table_rows(m1, "engine_flag_return_meta")
        .into_iter()
        .map(|m| (text(m.get("dedup")), m))
        .collect();
    for r in table_rows(m1, "engine_flag_returns") {
        let dedup = text(r.get("dedup"));
        let phase = text(r.get("phase"));
        let m = meta.get(&dedup);
        let id = m.map_or_else(
            || format!("o-ret-{}", dedup.replace(':', "-")),
            |m| text(m.get("id")),
        );
        let Some(entry) = inv.entries.get(&id) else {
            continue;
        };
        // Every phase the old engine writes, by name (review round 2); any
        // other phase stops the move.
        if entry.state == "unrepresented" {
            return Err(BridgeError::Unrepresented(format!(
                "return {dedup} in phase {phase}"
            )));
        }
        // Already admitted as a portable instruction (its own original)
        // while the row is still pending: a snapshot taken mid-way.
        let routed = authors
            .iter()
            .any(|a| parsed(a.get("doc"))["flag_return"] == dedup.as_str());
        if entry.state == "queued" && routed {
            return Err(BridgeError::Unsettled(format!(
                "return {dedup} handed to its route"
            )));
        }
        let mut o = original(
            conv,
            id,
            entry.label.author(),
            Surface::Internal,
            InputKind::Text,
            entry.text.clone(),
            Vec::new(),
            internal(conv),
            entry.state,
            dedup,
        )?;
        if let Some(m) = m.filter(|m| text(m.get("written")) == phase) {
            o.phase = serde_json::from_value(parsed(m.get("phase")))?;
            o.receipts = serde_json::from_value(parsed(m.get("receipts")))?;
            o.obligation = serde_json::from_value(parsed(m.get("obligation")))?;
        }
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    for g in table_rows(m1, "general_deliveries") {
        let id = text(g.get("id"));
        let Some(entry) = inv.entries.get(&format!("o-general-{id}")) else {
            continue;
        };
        let o = original(
            conv,
            format!("o-general-{id}"),
            entry.label.author(),
            Surface::Internal,
            InputKind::Text,
            entry.text.clone(),
            Vec::new(),
            internal(conv),
            entry.state,
            format!("general:{id}"),
        )?;
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    for c in table_rows(m1, "arbiter_consultations") {
        let id = text(c.get("request_id"));
        let key = |chat: &str, topic: &str| {
            format!(
                "{}:{}",
                c.get(chat).and_then(Value::as_i64).unwrap_or(0),
                c.get(topic).and_then(Value::as_i64).unwrap_or(0)
            )
        };
        let answered = c.get("answered_at").is_some_and(|a| !a.is_null());
        let opened = Timestamp(millis(c.get("requested_at")));
        let consultation = Consultation {
            result: Vec::new(),
            answer: None,
            // An old-engine consultation carries no goal authority here, and
            // a stop recorded there already ended its chain on that side.
            goal_revision: None,
            chain_revoked: false,
            depth: 0,
            stopped_early: None,
            commission: None,
            project: None,
            left_at: None,
            withdrawn: false,
            goal_change: None,
            goal_ask: None,
            person_asked: None,
            shared_turn: Vec::new(),
            handed: None,
            also_for: None,
            set_off_by: None,
            answered_for: None,
            opened_at: opened,
            id: ConsultationId::new(format!("c-{id}")),
            from: ConversationId::new(key("caller_chat", "caller_topic")),
            to: ConversationId::new(key("arbiter_chat", "arbiter_topic")),
            original: None,
            effective_author: human_author(c.get("human_id")),
            return_to: ConversationId::new(key("caller_chat", "caller_topic")),
            visibility: Visibility::Private,
            scope: ConsultScope::Arbiter,
            question: text(c.get("reason")),
            request: OriginalId::new(format!("o-consult-{id}")),
            state: if answered {
                ConsultationState::Returned {
                    original: OriginalId::new(format!("o-consult-return-{id}")),
                }
            } else {
                ConsultationState::Open
            },
            deadline: opened.plus(30 * 60 * 1000),
        };
        put(docs, "consultation", &format!("c-{id}"), &consultation)?;
    }
    // Deliveries per destination and part: published stays published,
    // possibly sent stays uncertain, proven unsent is pending.
    let updates = table_rows(m1, "incoming_updates");
    // By turn and by publication: a long history has tens of thousands of each.
    let mut covered: BTreeMap<String, Vec<OriginalId>> = BTreeMap::new();
    for u in &updates {
        if let (Some(turn), Some(n)) =
            (u.get("turn_id"), u.get("update_id").and_then(Value::as_i64))
        {
            covered
                .entry(turn.to_string())
                .or_default()
                .push(OriginalId::new(format!("o-tg{n}")));
        }
    }
    let covers = |turn: Option<&Value>| -> Vec<OriginalId> {
        turn.and_then(|t| covered.get(&t.to_string()))
            .cloned()
            .unwrap_or_default()
    };
    let publications = table_rows(m1, "topic_publications");
    let mut parts: BTreeMap<i64, Vec<Map<String, Value>>> = BTreeMap::new();
    for part in table_rows(m1, "topic_publication_parts") {
        if let Some(publication) = part.get("publication").and_then(Value::as_i64) {
            parts.entry(publication).or_default().push(part);
        }
    }
    for p in &publications {
        let pid = p.get("id").and_then(Value::as_i64).unwrap_or(0);
        let mine = parts.get(&pid).map_or(&[][..], Vec::as_slice);
        let total = u32::try_from(mine.len()).unwrap_or(1);
        for part in mine {
            let n =
                u32::try_from(part.get("part").and_then(Value::as_i64).unwrap_or(0)).unwrap_or(0);
            let d = Delivery {
                id: DeliveryId::new(format!("d-pub{pid}-{n}")),
                conversation: None,
                turn: None,
                covers: covers(p.get("local_turn")),
                destination: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: address.to_string(),
                    message: None,
                },
                audience: Audience::Everyone,
                part: n,
                parts: total,
                kind: DeliveryKind::Answer,
                text: text(part.get("body")),
                file: None,
                state: delivery_state(
                    part.get("phase")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    part.get("message_id")
                        .and_then(Value::as_i64)
                        .map(|m| m.to_string()),
                ),
                created_at: Timestamp(0),
                late: None,
                said: None,
                progress: None,
                quiet: false,
                speaks_to: None,
                cut: None,
            };
            put(docs, "delivery", &d.id.0.clone(), &d)?;
        }
    }
    let ideliveries = table_rows(m1, "interaction_deliveries");
    let iparts = table_rows(m1, "interaction_delivery_parts");
    for d in &ideliveries {
        let did = text(d.get("id"));
        let mine: Vec<_> = iparts
            .iter()
            .filter(|x| text(x.get("delivery_id")) == did)
            .collect();
        let total = u32::try_from(mine.len()).unwrap_or(1);
        let phase = ["phase", "state", "status"]
            .iter()
            .find_map(|k| d.get(*k).and_then(Value::as_str))
            .unwrap_or_default();
        for part in mine {
            let n =
                u32::try_from(part.get("part").and_then(Value::as_i64).unwrap_or(0)).unwrap_or(0);
            let message = part
                .get("message_id")
                .and_then(Value::as_i64)
                .map(|m| m.to_string());
            let state = if message.is_some() { "sent" } else { phase };
            let x = Delivery {
                id: DeliveryId::new(format!("d-int-{did}-{n}")),
                conversation: None,
                turn: None,
                covers: Vec::new(),
                destination: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: address.to_string(),
                    message: None,
                },
                audience: Audience::Everyone,
                part: n,
                parts: total,
                kind: DeliveryKind::Answer,
                text: text(part.get("text")),
                file: None,
                state: delivery_state(state, message),
                created_at: Timestamp(0),
                late: None,
                said: None,
                progress: None,
                quiet: false,
                speaks_to: None,
                cut: None,
            };
            put(docs, "delivery", &x.id.0.clone(), &x)?;
        }
    }
    Ok(())
}

/// What R3 does with an original of the new core, the same for every
/// surface (Telegram and web): only one proven never sent runs on arrival,
/// unless the human's stop holds it (C8); one exposed to the harness, or
/// covered by a result with nothing for its audience (unanswered), keeps its
/// open obligation and never runs again (C4); an unknown phase stops the
/// translation before anything is imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    Settled,
    Exposed,
    Interrupted,
    Held,
    Carry,
}

fn back_of(phase: &str, stopped: bool) -> Result<Back, BridgeError> {
    Ok(match phase {
        "answered" | "resolved" => Back::Settled,
        "uncertain" | "submitting" | "accepted" | "unanswered" => Back::Exposed,
        "interrupted" | "reconciliation" => Back::Interrupted,
        "queued" | "retained_unsent" if stopped => Back::Held,
        "queued" | "retained_unsent" => Back::Carry,
        other => {
            return Err(BridgeError::Unrepresented(format!(
                "original phase {other}"
            )));
        }
    })
}

/// Everything else the new core holds for the conversation, back into the
/// old engine's rows: web originals, retained returns, deliveries per part
/// (uncertain stays uncertain) and consultations.
/// An original the new engine took for an old-store instruction or a
/// cross-session return, as the old store's phase (`None`: still queued or
/// proven unsent) and, for an answer there is, its history turn.
fn back_of_instruction(
    core: &ConversationBundle,
    bundle: &mut Value,
    o: &Value,
    session: &Value,
    human: i64,
    now: &str,
) -> Result<(Option<&'static str>, Value), BridgeError> {
    let phase = o["phase"]["phase"].as_str().unwrap_or_default();
    let original = o["id"].as_str().unwrap_or_default();
    let instruction = o["dedup"]
        .as_str()
        .and_then(|d| d.strip_prefix("instruction:"))
        .unwrap_or_default();
    let back = match phase {
        "resolved" if o["phase"]["action"] == "dismissed" => "cancelled",
        // The owner settled it.
        "resolved" => "accepted",
        "answered" if instruction_settles(core, bundle, o, instruction) => "accepted",
        // Exposed to the harness, answered with nothing for its audience, or
        // answered with a declaration that defers it or completes nothing
        // (it stays open in the old engine): never retried automatically.
        "answered" | "uncertain" | "submitting" | "accepted" | "unanswered" | "reconciliation" => {
            "uncertain"
        }
        "interrupted" => "cancelled",
        "queued" | "retained_unsent" => return Ok((None, Value::Null)),
        other => {
            return Err(BridgeError::Unrepresented(format!(
                "instruction phase {other}"
            )));
        }
    };
    // History for every answer there is (C2), also one that left the
    // instruction open (crosscheck 7e); the import binds the instruction to
    // that turn, checking it is the instruction of the same author.
    if back != "cancelled" && !answer_of(core, original).is_empty() {
        answer_turn(core, bundle, o, session, human, now);
        return Ok((Some(back), json!(format!("core:{original}"))));
    }
    Ok((Some(back), Value::Null))
}

fn carry_back(
    core: &ConversationBundle,
    base: &Value,
    bundle: &mut Value,
    now: &str,
    stopped: bool,
    carries: &mut Carries,
) -> Result<(), BridgeError> {
    let Carries {
        web: carry_web,
        instructions: carry_instructions,
    } = carries;
    let human = base["conversation"]["human"].as_i64().unwrap_or(0);
    let session = base["conversation"]["session"].clone();
    let chat = base["conversation"]["chat"].as_i64().unwrap_or(0);
    let thread = base["conversation"]["thread"].as_i64().unwrap_or(0);
    let docs = |kind: &str| core.docs.get(kind).cloned().unwrap_or_default();
    let (mut outcomes, mut cross): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    let arrived = inventory(base);
    let inputs: BTreeMap<String, Map<String, Value>> = table_rows(base, "conversation_inputs")
        .into_iter()
        .map(|r| (text(r.get("id")), r))
        .collect();
    for o in docs("original").values() {
        let dedup = o["dedup"].as_str().unwrap_or_default();
        let phase = o["phase"]["phase"].as_str().unwrap_or_default();
        // A web original: its client's id, or (one admitted without a
        // client id, before every web original had one) its own id.
        let web_id = dedup.strip_prefix("web:").map(str::to_string).or_else(|| {
            (dedup.is_empty() && o["return_address"]["surface"] == "web")
                .then(|| o["id"].as_str().unwrap_or_default().to_string())
        });
        if let Some(id) = web_id.as_deref() {
            let status = match back_of(phase, stopped)? {
                Back::Settled => "settled",
                Back::Exposed => "uncertain",
                Back::Interrupted => "interruption",
                Back::Held => "stop_held",
                Back::Carry => "retained",
            };
            let doc =
                json!({"binding": "core-m4", "id": id, "text": o["text"].clone()}).to_string();
            let mut row = inputs.get(id).cloned().unwrap_or_else(|| {
                obj(
                    &json!({"id": id, "human_id": human, "session_id": session, "native_thread": "",
                    "local_turn": null, "retired": 0, "doc": doc, "instance_id": "core-m4-bridge",
                    "created_at": old_time(now)}),
                )
            });
            let previous = row.get("phase").and_then(Value::as_str).map(outcome);
            row.insert("phase".into(), json!(status));
            set_row(bundle, "conversation_inputs", &row, &["id"]);
            // A web original the new engine answered is a turn of the
            // history too (C2), as a Telegram one is.
            if outcome(status) == "settled" && previous != Some("settled") {
                answer_turn(core, bundle, o, &session, human, now);
            }
            if status == "retained" {
                let doc = parsed(row.get("doc"));
                let submit = json!({"binding": doc.get("binding").cloned().unwrap_or(json!("core-m4")), "id": id, "text": o["text"].clone()});
                carry_web.push(json!({"id": id, "submit": submit.to_string()}));
            }
        } else if let Some(id) = dedup.strip_prefix("instruction:") {
            // An instruction of the old store the new engine took: the same
            // classification as every original (review r6). Its outcome is
            // carried by id, and the import reconciles it with the live row
            // (one created after the R2 export included), in the transaction
            // that writes the history. Still queued or proven unsent: the old
            // store keeps it as it is and retries it (review r7).
            // Held by the human's stop (crosscheck 7d): on the resume list
            // too, with the topic's stop (`stop_back`); the old engine keeps
            // it unsent while that stop holds the topic and runs it once the
            // human lifts it.
            // Accepted in the old store with no proof of its answer, so
            // imported uncertain, or kept unsent there and closed by its late
            // packet, and not touched here since (never offered to the
            // harness, never answered): the old store's row stays as it is,
            // with no outcome to reconcile.
            let as_imported = arrived
                .entries
                .get(o["id"].as_str().unwrap_or_default())
                .is_some_and(|e| {
                    let same = match e.state {
                        "settled" => phase == "answered",
                        "uncertain" => phase == "uncertain",
                        "refused" | "interrupted" => phase == "interrupted",
                        _ => false,
                    };
                    same && match e.old_state.as_str() {
                        "accepted" => phase == "uncertain",
                        old => old == "retained_unsent",
                    }
                });
            if as_imported
                && o["attempts"].as_array().is_none_or(Vec::is_empty)
                && answer_of(core, o["id"].as_str().unwrap_or_default()).is_empty()
            {
                continue;
            }
            let (back, turn) = back_of_instruction(core, bundle, o, &session, human, now)?;
            if let Some(back) = back {
                let mut outcome = json!({"id": id, "phase": back, "turn": turn});
                // An author the old engine never recorded goes back as none,
                // never as a session's name (the old import matches it with
                // the row's requester).
                if turn.is_string() && o["author"]["name"] != UNKNOWN_AUTHOR {
                    outcome["author"] = o["author"]["name"].clone();
                } else if turn.is_string() {
                    outcome["author"] = Value::Null;
                }
                outcomes.push(outcome);
            } else {
                carry_instructions.push(json!(id));
            }
        } else if let Some(event) = dedup.strip_prefix("event:") {
            // A cross-session event this conversation received on the new
            // core (review r9): R3's import applies it with the old engine's
            // own receiver function, under the same event id (an existing
            // return is found, not doubled), with its execution phase here;
            // a return never sent to the harness runs once back there, also
            // under a stop: held unsent there until the human lifts it, as an
            // instruction is (crosscheck 7d and its review).
            let (back, turn) = back_of_instruction(core, bundle, o, &session, human, now)?;
            let back = back.unwrap_or("retained_unsent");
            cross.push(json!({"event": event, "request": event.split(':').next(),
                "completed": event.split(':').nth(1) == Some("completed"), "executor": o["author"]["name"],
                "text": o["text"].clone(), "phase": back, "turn": turn}));
            if back == "retained_unsent" {
                carry_instructions.push(json!(format!("cross:{event}")));
            }
        } else if dedup.starts_with("tg:") || dedup.starts_with("general:") {
            // Telegram originals are carried above. General deliveries stay
            // retained in the old store, which retries them.
        } else if o["author"]["kind"] == "module" || o["author"]["kind"] == "conversation" {
            let retained = phase == "queued" || phase == "retained_unsent";
            let state = ["submitted", "retained"][usize::from(retained)];
            let row = obj(
                &json!({"dedup": dedup, "chat_id": chat, "thread_id": thread,
                "human_id": human, "text": o["text"].clone(), "phase": state, "updated_at": old_time(now)}),
            );
            if bundle["tables"]["engine_flag_returns"].is_null() {
                bundle["tables"]["engine_flag_returns"] = json!({
                    "columns": ["dedup", "chat_id", "thread_id", "human_id", "text", "phase", "updated_at"],
                    "rows": []
                });
            }
            set_row(bundle, "engine_flag_returns", &row, &["dedup"]);
            // Its producer, id, exact phase, obligation and receipts (7c).
            let meta = obj(
                &json!({"dedup": dedup, "chat_id": chat, "thread_id": thread,
                "id": o["id"], "producer": o["author"].to_string(), "phase": o["phase"].to_string(),
                "obligation": o["obligation"].to_string(), "receipts": o["receipts"].to_string(), "written": state}),
            );
            set_row(bundle, "engine_flag_return_meta", &meta, &["dedup"]);
        }
    }
    for d in docs("delivery").values() {
        let id = d["id"].as_str().unwrap_or_default();
        let published = d["state"]["state"] == "published";
        let message = d["state"]["message"]
            .as_str()
            .and_then(|m| m.parse::<i64>().ok());
        if let Some(rest) = id.strip_prefix("d-pub") {
            let Some((p, n)) = rest.split_once('-') else {
                continue;
            };
            if !published {
                continue;
            }
            let (p, n) = (p.parse::<i64>().unwrap_or(0), n.parse::<i64>().unwrap_or(0));
            let row = obj(&json!({"publication": p, "part": n, "phase": "sent",
                "message_id": message, "body": d["text"]}));
            set_row(
                bundle,
                "topic_publication_parts",
                &row,
                &["publication", "part"],
            );
        } else if let Some(rest) = id.strip_prefix("d-int-") {
            let Some((did, n)) = rest.rsplit_once('-') else {
                continue;
            };
            if !published {
                continue;
            }
            let n = n.parse::<i64>().unwrap_or(0);
            let row = obj(
                &json!({"delivery_id": did, "part": n, "text": d["text"], "message_id": message}),
            );
            set_row(
                bundle,
                "interaction_delivery_parts",
                &row,
                &["delivery_id", "part"],
            );
        }
    }
    for c in docs("consultation").values() {
        let Some(id) = c["id"].as_str().and_then(|i| i.strip_prefix("c-")) else {
            continue;
        };
        if c["state"]["state"] == "returned" {
            if let Some(old) = table_rows(base, "arbiter_consultations")
                .into_iter()
                .find(|r| text(r.get("request_id")) == id)
            {
                if old.get("answered_at").is_none_or(Value::is_null) {
                    let mut row = old.clone();
                    row.insert(
                        "answered_at".into(),
                        json!(now.trim_start_matches('@').parse::<i64>().unwrap_or(0)),
                    );
                    set_row(bundle, "arbiter_consultations", &row, &["request_id"]);
                }
            }
        }
    }
    // Instruction outcomes by id, reconciled by the import with the live
    // rows (`continuity import`).
    if !outcomes.is_empty() {
        bundle["instruction_outcomes"] = json!(outcomes);
    }
    if !cross.is_empty() {
        bundle["cross_returns"] = json!(cross);
    }
    Ok(())
}

#[cfg(test)]
mod test_times;
