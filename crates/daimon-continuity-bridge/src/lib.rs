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
            if channel_kind(&text(src.get("channel"))) == "conversation" {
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
///   imported. Any other `cancelled` (an interrupt the native session
///   confirmed, or a withdrawal before the submission fence) ended without
///   an answer and is never run again: interrupted.
/// - `rejected`: refused by the native side before work: refused.
/// - `submitting`, `steering`, `uncertain`: may have reached the native
///   session: uncertain, never replayed (C4).
fn instruction_outcome(i: &Map<String, Value>, proofs: &Proofs) -> &'static str {
    let doc = parsed(i.get("doc"));
    match i.get("phase").and_then(Value::as_str).unwrap_or_default() {
        "accepted" => proven(proofs.completed(doc.get("local_turn"))),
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

/// How the import maps every input of an M1 bundle, by origin, old state and
/// the state it gets (with the instruction's authorship and return), and how
/// many of each: the operator's read-only check before a move
/// (`examples/census.rs`). Same rules as `old_to_core`, nothing written.
#[must_use]
pub fn census(m1: &Value) -> BTreeMap<String, usize> {
    let proofs = Proofs::of(m1);
    let conv = ConversationId::new(format!(
        "{}:{}",
        m1["conversation"]["chat"].as_i64().unwrap_or(0),
        m1["conversation"]["thread"].as_i64().unwrap_or(0)
    ));
    let mut out = BTreeMap::new();
    let mut count = |key: String| *out.entry(key).or_insert(0) += 1;
    for u in table_rows(m1, "incoming_updates") {
        let payload = parsed(u.get("payload_json"));
        let m = &payload["message"];
        let status = text(u.get("status"));
        let body = m["text"]
            .as_str()
            .or_else(|| m["caption"].as_str())
            .unwrap_or_default();
        let new = if m.is_null() || m["from"]["is_bot"] == json!(true) {
            "not imported (no human message)"
        } else if status == "journaled" {
            "not imported (the journal owns it)"
        } else if body.starts_with('/') {
            "not imported (a command)"
        } else {
            update_outcome(&u, &proofs)
        };
        let author = if recorded_human(m["from"].get("id")).is_some() {
            "human"
        } else {
            "author unknown"
        };
        count(format!("telegram update | {status} -> {new} | {author}"));
    }
    for input in table_rows(m1, "conversation_inputs") {
        let phase = text(input.get("phase"));
        let author = if recorded_human(input.get("human_id")).is_some() {
            "human"
        } else {
            "author unknown"
        };
        count(format!(
            "app input | {phase} -> {} | {author}",
            input_outcome(&input, &proofs)
        ));
    }
    let sources = table_rows(m1, "interaction_sources");
    let requests = table_rows(m1, "interaction_session_requests");
    for i in table_rows(m1, "interaction_instructions") {
        let id = text(i.get("id"));
        let doc = parsed(i.get("doc"));
        let phase = text(i.get("phase"));
        let source = sources
            .iter()
            .find(|src| text(src.get("id")) == text(i.get("input_id")));
        let named = requests
            .iter()
            .any(|r| text(r.get("target_instruction")) == id)
            || instruction_author(m1, &text(i.get("input_id"))).is_some();
        let outcome = instruction_outcome(&i, &proofs);
        let (author, ret) = if named {
            ("session or module".to_string(), "internal".to_string())
        } else {
            let a = instruction_human(&doc, source);
            let r = human_return(&doc, source, &conv).map_or_else(
                || "no proven return".to_string(),
                |(surface, _)| format!("{surface:?} proven").to_lowercase(),
            );
            let a = match a {
                Author::Human { .. } => "human".to_string(),
                Author::Module { name } if name == UNKNOWN_AUTHOR => "author unknown".to_string(),
                Author::Module { name } => format!("module {name}"),
                _ => "other".to_string(),
            };
            (a, r)
        };
        let refused = author == "human"
            && ret == "no proven return"
            && matches!(outcome, "queued" | "held" | "retained_unsent");
        let new = if outcome == "journaled" {
            "not imported (the journal owns it)"
        } else if refused {
            "REFUSED (human, owed, no proven return)"
        } else {
            outcome
        };
        count(format!("instruction | {phase} -> {new} | {author}, {ret}"));
    }
    for g in table_rows(m1, "general_deliveries") {
        let phase = text(g.get("phase"));
        count(format!(
            "general delivery | {phase} -> {}",
            general_outcome(&g, &proofs)
        ));
    }
    let authors = table_rows(m1, "interaction_session_authors");
    for r in table_rows(m1, "engine_flag_returns") {
        let dedup = text(r.get("dedup"));
        let phase = text(r.get("phase"));
        let routed = authors
            .iter()
            .any(|a| parsed(a.get("doc"))["flag_return"] == dedup.as_str());
        count(format!(
            "retained return | {phase} -> {}",
            return_outcome(&phase, routed)
        ));
    }
    out
}

/// The outcome of a delivery to the general (`general_deliveries.phase`):
/// `delivered` into a turn is incorporated only if that turn
/// (`local_turn`) completed, else uncertain.
fn general_outcome(g: &Map<String, Value>, proofs: &Proofs) -> &'static str {
    match g.get("phase").and_then(Value::as_str).unwrap_or_default() {
        "delivered" => proven(proofs.completed(g.get("local_turn"))),
        "retained_unsent" => "retained_unsent",
        "received" | "queued" | "pending" | "retained" => "queued",
        "uncertain" | "sending" | "submitting" => "uncertain",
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

/// A Unix time in milliseconds as `YYYY-MM-DD HH:MM UTC` (H. Hinnant's civil
/// date from days); None for 0, the old store's "not recorded".
fn utc_minute(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let secs = i64::try_from(ms / 1000).ok()?;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some(format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    ))
}

/// An original carried to run in the new native session (queued, or kept
/// unsent and retried) says so at its head, with when it was written: the
/// session is new and seeded, and it must not take a request of days ago as
/// one of now. The human's own message is said to be carried and not
/// answered; every other one is to be checked before it is acted on. The
/// core already puts the human's first (`first_class`).
fn mark_carried(o: &mut Original, written_ms: u64) {
    if !matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. }) {
        return;
    }
    let when =
        utc_minute(written_ms).map_or_else(|| UNRECORDED_TIME.to_string(), |t| format!("on {t}"));
    let note = carried_head(&when, o.author.is_human());
    o.text = format!("{note}\n\n{}", o.text);
}

/// The head `mark_carried` gives an original written `when` (`on <minute>
/// UTC`, or that the old engine did not record it).
fn carried_head(when: &str, human: bool) -> String {
    if human {
        format!("{CARRIED}written {when}, before this session began, and not answered there.]")
    } else {
        format!(
            "{CARRIED}written {when}, before this session began. It may no longer apply: verify it still applies before acting on it.]"
        )
    }
}

/// When Telegram says a message was sent (`date`, in seconds), in
/// milliseconds.
fn telegram_date(message: &Value) -> Option<u64> {
    message["date"]
        .as_u64()
        .filter(|s| *s > 0)
        .and_then(|s| s.checked_mul(1000))
}

/// The start of the head `mark_carried` gives an original.
const CARRIED: &str = "[Carried over from the old engine: ";

/// An original's text as the old engine wrote it: without the head of
/// `mark_carried`, so a move back (R3) leaves the old store's text as it was.
/// Only a head exactly as the import writes it is taken off (one of its two
/// forms, with a time it can write): words a person wrote that merely start
/// the same way stay as they are (`SabioAstra` on #1883).
fn uncarried(text: &Value) -> Value {
    let Some((head, rest)) = text.as_str().and_then(|t| t.split_once("]\n\n")) else {
        return text.clone();
    };
    let head = format!("{head}]");
    let when = head
        .strip_prefix(CARRIED)
        .and_then(|h| h.strip_prefix("written "))
        .and_then(|h| h.split_once(", before this session began"))
        .map(|(when, _)| when)
        .filter(|when| is_carried_time(when));
    match when {
        Some(when) if head == carried_head(when, true) || head == carried_head(when, false) => {
            Value::from(rest)
        }
        _ => text.clone(),
    }
}

/// A time as `mark_carried` writes it: `on YYYY-MM-DD HH:MM UTC`, or that the
/// old engine did not record one.
fn is_carried_time(when: &str) -> bool {
    if when == UNRECORDED_TIME {
        return true;
    }
    let Some(t) = when
        .strip_prefix("on ")
        .and_then(|w| w.strip_suffix(" UTC"))
    else {
        return false;
    };
    let b = t.as_bytes();
    b.len() == 16
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b' ',
            13 => *c == b':',
            _ => c.is_ascii_digit(),
        })
}

/// What `mark_carried` says when the old engine recorded no time.
const UNRECORDED_TIME: &str = "at a time the old engine did not record";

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

/// A recorded human identifier (a number, or a number written as text).
fn recorded_human(h: Option<&Value>) -> Option<i64> {
    match h? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The author a row recorded: its human, or unknown.
fn human_author(h: Option<&Value>) -> Author {
    recorded_human(h).map_or_else(
        || Author::Module {
            name: UNKNOWN_AUTHOR.into(),
        },
        |id| Author::Human {
            id: HumanId::new(id.to_string()),
        },
    )
}

/// The kind of an `interaction_sources.channel`: `telegram` (written
/// `telegram:<bot>`), `conversation` (DaimonApp), or a local producer
/// (`local-session`, `local-session-result`, `local-late-originals`,
/// `local-goal-continuation`, `local-general-delivery`, ...).
fn channel_kind(channel: &str) -> &str {
    channel.split(':').next().unwrap_or_default()
}

/// Who wrote an instruction no session request or session author names, as
/// its source records it:
/// - a person's channel (Telegram, DaimonApp): the human its document and its
///   source both record (they must agree; one alone is enough);
/// - a local producer's channel: that producer, a module, never a human
///   (its `human_id` is the topic's owner, not a writer);
/// - no source, or recorded humans that disagree: unknown.
fn instruction_human(doc: &Value, source: Option<&Map<String, Value>>) -> Author {
    let Some(source) = source else {
        return human_author(None);
    };
    let channel = text(source.get("channel"));
    match channel_kind(&channel) {
        "telegram" | "conversation" => {}
        "" => return human_author(None),
        producer => {
            return Author::Module {
                name: producer.to_string(),
            };
        }
    }
    let mine = recorded_human(doc.get("human_id"));
    let theirs = recorded_human(source.get("human_id"));
    match (mine, theirs) {
        (Some(a), Some(b)) if a != b => human_author(None),
        (Some(a), _) | (None, Some(a)) => human_author(Some(&json!(a))),
        (None, None) => human_author(None),
    }
}

/// Where a person reads the answer to a human instruction, where the record
/// proves it; None otherwise. The instruction's origin and its source's must
/// agree on chat, thread and message (a message id is chat-local: the thread
/// alone proves nothing).
/// - A Telegram source in this conversation's own chat and thread: its message.
/// - A DaimonApp source (`conversation`, no Telegram message): the app
///   conversation where the human wrote and the app's input id, as the old
///   Gateway journals such a message for the new core (`web_return`).
fn human_return(
    doc: &Value,
    source: Option<&Map<String, Value>>,
    conv: &ConversationId,
) -> Option<(Surface, ReturnAddress)> {
    let (chat, thread) = conv.0.split_once(':')?;
    let (chat, thread): (i64, i64) = (chat.parse().ok()?, thread.parse().ok()?);
    let source = source?;
    let origin = &doc["origin"];
    let (o_chat, o_thread) = (origin["chat_id"].as_i64()?, origin["thread_id"].as_i64()?);
    let agrees = source.get("origin_chat").and_then(Value::as_i64) == Some(o_chat)
        && source.get("origin_thread").and_then(Value::as_i64) == Some(o_thread)
        && source.get("origin_message").and_then(Value::as_i64) == origin["message_id"].as_i64();
    if !agrees {
        return None;
    }
    match (
        channel_kind(&text(source.get("channel"))),
        origin["message_id"].as_i64(),
    ) {
        ("telegram", Some(message)) if o_chat == chat && o_thread == thread => Some((
            Surface::Telegram,
            ReturnAddress {
                surface: Surface::Telegram,
                conversation: conv.0.clone(),
                message: Some(message.to_string()),
            },
        )),
        ("conversation", None) => {
            let input = text(source.get("event_id"));
            (!input.is_empty()).then(|| {
                (
                    Surface::Web,
                    ReturnAddress {
                        surface: Surface::Web,
                        conversation: format!("{o_chat}:{o_thread}"),
                        message: Some(input),
                    },
                )
            })
        }
        _ => None,
    }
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

/// The author the old store recorded for an instruction's input, when it is
/// not the human: `session_request from <chat:thread>`.
fn instruction_author(bundle: &Value, input_id: &str) -> Option<String> {
    let author = table_rows(bundle, "interaction_session_authors")
        .into_iter()
        .find(|a| text(a.get("input_id")) == input_id)
        .map(|a| parsed(a.get("doc")))?;
    let kind = author["kind"].as_str()?;
    let session = &author["session"];
    Some(
        match (session["chat_id"].as_i64(), session["thread_id"].as_i64()) {
            (Some(chat), Some(thread)) => format!("{kind} from {chat}:{thread}"),
            _ => kind.to_string(),
        },
    )
}

/// The author of a turn: the instruction bound to it (`local_turn`) and the
/// authorship of that instruction's input.
fn turn_author(bundle: &Value, turn: Option<&Value>) -> Option<String> {
    let turn = turn?.as_i64()?;
    let i = table_rows(bundle, "interaction_instructions")
        .into_iter()
        .find(|i| parsed(i.get("doc"))["local_turn"].as_i64() == Some(turn))?;
    instruction_author(bundle, &text(i.get("input_id")))
}

/// The continuity seed of the new native session: what the daimon was doing,
/// from the conversation's history (C3).
fn seed(bundle: &Value, archived: &str) -> String {
    let turns = table_rows(bundle, "turns");
    let mut out = format!(
        "Continuity seed: this conversation moved from the previous engine; its native session {archived} is archived read-only. {} earlier turns.",
        turns.len()
    );
    for t in turns.iter().rev().take(6).rev() {
        // A turn a session request asked for keeps its author: the
        // instruction bound to the turn and its recorded authorship. The
        // words stay as written.
        let who = turn_author(bundle, t.get("id")).unwrap_or_else(|| "human".into());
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
    let proofs = Proofs::of(m1);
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
    let turns = table_rows(m1, "turns");
    let old_harness = turns
        .iter()
        .rev()
        .find_map(|t| t.get("execution_harness").and_then(Value::as_str))
        .or_else(|| session_row.get("selection_harness").and_then(Value::as_str))
        .unwrap_or("previous-engine")
        .to_string();
    let old_native = session_row
        .get("codex_thread_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut docs = BTreeMap::new();
    let archived = SessionId::new(format!("{}~archived-{local}", conv.0));
    let current = SessionId::new(format!("{}~seeded-{local}", conv.0));
    put(
        &mut docs,
        "session",
        &archived.0,
        &Session {
            id: archived.clone(),
            conversation: conv.clone(),
            harness: HarnessName::new(&old_harness),
            native_session: old_native.clone(),
            revision: 0,
            state: SessionState::Archived,
            seed: None,
            harness_version: None,
            identity: None,
            external_writes: false,
            relocating_to: None,
            compacted: None,
            transcript: None,
        },
    )?;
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
            seed: Some(seed(m1, old_native.as_deref().unwrap_or("(none)"))),
            harness_version: None,
            identity: None,
            external_writes: false,
            relocating_to: None,
            compacted: None,
            transcript: None,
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
            reachable: Vec::new(),
            automatic: daimon_core::model::Automatic::default(),
            untold_pause: None,
            kept_texts: Vec::new(),
            arbiter: false,
            // The entry sets it at every start (#1779 review).
            home_surface: None,
        },
    )?;
    // The topic's durable stop decides whether it is stopped (crosscheck 7a
    // and its review): one not released holds the conversation; an original
    // a released stop held stays unrun (never replayed), on its own.
    let stop_op = table_rows(m1, "stop_operations")
        .into_iter()
        .rfind(|s| !RELEASED.contains(&text(s.get("phase")).as_str()));
    for u in table_rows(m1, "incoming_updates") {
        let payload = parsed(u.get("payload_json"));
        let m = &payload["message"];
        // A journaled update belongs to the engine flag's journal, which the
        // incoming engine takes from; importing it too would be a copy.
        if m.is_null()
            || m["from"]["is_bot"] == json!(true)
            || u.get("status") == Some(&json!("journaled"))
        {
            continue;
        }
        let body = m["text"]
            .as_str()
            .or_else(|| m["caption"].as_str())
            .unwrap_or_default()
            .to_string();
        if body.starts_with('/') {
            continue;
        }
        let update = u.get("update_id").and_then(Value::as_i64).unwrap_or(0);
        // A voice clip's attributed transcript is its text (F13).
        let transcript = table_rows(m1, "interaction_voice_inputs")
            .into_iter()
            .find(|v| v.get("update_id").and_then(Value::as_i64) == Some(update))
            .and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_owned));
        let body = transcript.unwrap_or(body);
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
        let state_name = match update_outcome(&u, &proofs) {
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
        let incorporated = table_rows(m1, "native_input_receipts")
            .into_iter()
            .find(|r| r.get("update_id").and_then(Value::as_i64) == Some(update))
            .map(|r| millis(r.get("observed_at")));
        let published = table_rows(m1, "turns")
            .into_iter()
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
        let mut o = Original {
            id: id.clone(),
            conversation: conv.clone(),
            author: human_author(m["from"].get("id")),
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
        };
        // Written when Telegram says it was sent (`message.date`), not when
        // the old engine last touched the row (SabioAstra on #1883).
        mark_carried(&mut o, telegram_date(m).unwrap_or(receipts.reception.0));
        put(&mut docs, "original", &id.0, &o)?;
    }
    let address = format!("{chat}:{thread}");
    carry_more(m1, &conv, &address, &proofs, &mut docs)?;
    // Stopped, also with nothing queued, confirmed as the old engine saw
    // it: nothing runs until the human resumes it (C8).
    let stop = stop_op.map(|s| {
        let at = Timestamp(uuid_millis(&text(s.get("id"))));
        StopRecord {
            confirmed_at: (text(s.get("phase")) == "stopped").then_some(at),
            by: human_author(s.get("human")),
            at,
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
        if let Some(n) = &native {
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
                updated_by: author,
                updated_at: Timestamp(millis(g.get("updated_at"))),
            },
        )?;
    }
    Ok(ConversationBundle::new(conv, docs))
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
    let prompt = uncarried(&o["text"]);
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
    let files = m1["files"].as_object().cloned().unwrap_or_default();
    let mut found = Vec::new();
    collect_refs(row, &files, &mut found);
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
        "interrupted" | "refused" => (Phase::Interrupted, ObligationState::Released),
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
        },
    }
}

/// Web originals with voice and files, session-request instructions,
/// retained returns, consultations and deliveries per destination and part.
fn carry_more(
    m1: &Value,
    conv: &ConversationId,
    address: &str,
    proofs: &Proofs,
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
        let state = input_outcome(&input, proofs);
        if state == "journaled" {
            continue;
        }
        let o = original(
            conv,
            format!("o-web-{id}"),
            human_author(input.get("human_id")),
            Surface::Web,
            kind,
            text(doc.get("text")),
            files,
            ReturnAddress {
                surface: Surface::Web,
                conversation: conv.0.clone(),
                message: Some(id.clone()),
            },
            state,
            format!("web:{id}"),
        )?;
        let mut o = o;
        mark_carried(
            &mut o,
            millis(doc.get("created_at").or_else(|| input.get("created_at"))),
        );
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    for i in table_rows(m1, "interaction_instructions") {
        let id = text(i.get("id"));
        let doc = parsed(i.get("doc"));
        let body = ["text", "instruction", "body", "prompt"]
            .iter()
            .find_map(|k| doc.get(*k).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        // Its author as the old store recorded it (the requesting session),
        // whenever the request was made (review r7).
        // A session request it executes names its request (the obligation's
        // id, review r8) and the requesting session.
        let request = table_rows(m1, "interaction_session_requests")
            .into_iter()
            .find(|r| text(r.get("target_instruction")) == id);
        // One with neither is the human's (crosscheck 7e: never a session's).
        let sources = table_rows(m1, "interaction_sources");
        let written = request.as_ref().map_or_else(
            || {
                let src = sources
                    .iter()
                    .find(|src| text(src.get("id")) == text(i.get("input_id")));
                // A Telegram message's own date when its update is in the
                // export; else when the old engine received it.
                let sent = src
                    .and_then(|src| src.get("update_id").and_then(Value::as_i64))
                    .and_then(|update| {
                        table_rows(m1, "incoming_updates")
                            .into_iter()
                            .find(|u| u.get("update_id").and_then(Value::as_i64) == Some(update))
                    })
                    .and_then(|u| telegram_date(&parsed(u.get("payload_json"))["message"]));
                sent.or_else(|| src.map(|src| millis(src.get("created_at"))))
                    .unwrap_or(0)
            },
            |r| millis(r.get("requested_at")),
        );
        let name = match request {
            Some(r) => Some(format!(
                "session_request {} from {}:{}",
                text(r.get("id")),
                r.get("caller_chat")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                r.get("caller_topic")
                    .and_then(Value::as_i64)
                    .unwrap_or_default()
            )),
            None => instruction_author(m1, &text(i.get("input_id"))),
        };
        // A return of a cross-session event (review r9) keeps the key the
        // live receiver uses, so a retry of the event finds it here.
        let event = table_rows(m1, "interaction_session_authors")
            .into_iter()
            .find(|a| text(a.get("input_id")) == text(i.get("input_id")))
            .and_then(|a| {
                parsed(a.get("doc"))["cross_engine_event"]
                    .as_str()
                    .map(str::to_string)
            });
        // The human's own message is answered where the human wrote it, its
        // Telegram message, only where the record proves all of it: a
        // recorded human (the instruction's and its source's agree), a
        // Telegram source, and the same chat and thread as this conversation
        // in the instruction and in its source, with the same message. A
        // message id is chat-local: the thread alone proves nothing. A
        // session's or a module's stays internal.
        let source = sources
            .iter()
            .find(|src| text(src.get("id")) == text(i.get("input_id")));
        let author = match &name {
            Some(name) => Author::Module { name: name.clone() },
            None => instruction_human(&doc, source),
        };
        let proven = name
            .is_none()
            .then(|| human_return(&doc, source, conv))
            .flatten()
            .filter(|_| author.is_human());
        let (surface, address) = proven
            .clone()
            .unwrap_or_else(|| (Surface::Internal, internal(conv)));
        let outcome = instruction_outcome(&i, proofs);
        // Handed to the new core's journal (#1785): the journal owns it and
        // delivers it under its key; importing it too would be a copy that
        // takes that key as already answered.
        if outcome == "journaled" {
            continue;
        }
        // A person's message still owed an answer that has no return where a
        // person reads (not proven to be this topic's Telegram message) is
        // not answered internally in silence: the move stops and says so.
        if author.is_human()
            && proven.is_none()
            && matches!(outcome, "queued" | "held" | "retained_unsent")
        {
            return Err(BridgeError::Unrepresented(format!(
                "instruction {id}: a human message still owed an answer with no proven return in this topic"
            )));
        }
        let o = original(
            conv,
            format!("o-instr-{id}"),
            author,
            surface,
            InputKind::Text,
            body,
            Vec::new(),
            address,
            outcome,
            event.map_or_else(|| format!("instruction:{id}"), |e| format!("event:{e}")),
        )?;
        let mut o = o;
        mark_carried(&mut o, written);
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    // A module's return keeps its producer, id, phase and receipts as the
    // new engine had them, while the old engine left the row as R3 wrote it
    // (crosscheck 7c); otherwise its phase is the old engine's.
    let meta: BTreeMap<String, Map<String, Value>> = table_rows(m1, "engine_flag_return_meta")
        .into_iter()
        .map(|m| (text(m.get("dedup")), m))
        .collect();
    let authors = table_rows(m1, "interaction_session_authors");
    for r in table_rows(m1, "engine_flag_returns") {
        let dedup = text(r.get("dedup"));
        let phase = text(r.get("phase"));
        // Every phase the old engine writes, by name (review round 2): one
        // not yet handed to a turn (`handing`, `queued` live only in the
        // memory of the old process, which is at rest) is pending, as its own
        // restart recovery makes it; `submitting` may have reached a turn:
        // uncertain, never replayed (C4); any other phase stops the move.
        let routed = authors
            .iter()
            .any(|a| parsed(a.get("doc"))["flag_return"] == dedup.as_str());
        let state = match return_outcome(&phase, routed) {
            "unrepresented" => {
                return Err(BridgeError::Unrepresented(format!(
                    "return {dedup} in phase {phase}"
                )));
            }
            state => state,
        };
        // Already admitted as a portable instruction (its own original)
        // while the row is still pending: a snapshot taken mid-way.
        if state == "queued" && routed {
            return Err(BridgeError::Unsettled(format!(
                "return {dedup} handed to its route"
            )));
        }
        let m = meta.get(&dedup);
        let mut o = original(
            conv,
            m.map_or_else(
                || format!("o-ret-{}", dedup.replace(':', "-")),
                |m| text(m.get("id")),
            ),
            m.and_then(|m| serde_json::from_value(parsed(m.get("producer"))).ok())
                .unwrap_or_else(|| Author::Module {
                    name: "return".into(),
                }),
            Surface::Internal,
            InputKind::Text,
            text(r.get("text")),
            Vec::new(),
            internal(conv),
            state,
            dedup,
        )?;
        if let Some(m) = m.filter(|m| text(m.get("written")) == phase) {
            o.phase = serde_json::from_value(parsed(m.get("phase")))?;
            o.receipts = serde_json::from_value(parsed(m.get("receipts")))?;
            o.obligation = serde_json::from_value(parsed(m.get("obligation")))?;
        }
        mark_carried(&mut o, millis(r.get("updated_at")));
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    for g in table_rows(m1, "general_deliveries") {
        let id = text(g.get("id"));
        let o = original(
            conv,
            format!("o-general-{id}"),
            Author::Module {
                name: text(g.get("kind")),
            },
            Surface::Internal,
            InputKind::Text,
            text(g.get("body")),
            Vec::new(),
            internal(conv),
            general_outcome(&g, proofs),
            format!("general:{id}"),
        )?;
        let mut o = o;
        mark_carried(&mut o, millis(g.get("created_at")));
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
    let covers = |turn: Option<&Value>| -> Vec<OriginalId> {
        updates
            .iter()
            .filter(|u| turn.is_some() && u.get("turn_id") == turn)
            .filter_map(|u| u.get("update_id").and_then(Value::as_i64))
            .map(|n| OriginalId::new(format!("o-tg{n}")))
            .collect()
    };
    let publications = table_rows(m1, "topic_publications");
    let parts = table_rows(m1, "topic_publication_parts");
    for p in &publications {
        let pid = p.get("id").and_then(Value::as_i64).unwrap_or(0);
        let mine: Vec<_> = parts
            .iter()
            .filter(|x| x.get("publication").and_then(Value::as_i64) == Some(pid))
            .collect();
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
                json!({"binding": "core-m4", "id": id, "text": uncarried(&o["text"])}).to_string();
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
                let submit = json!({"binding": doc.get("binding").cloned().unwrap_or(json!("core-m4")), "id": id, "text": uncarried(&o["text"])});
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
            // imported uncertain, and not touched here since (never offered
            // to the harness, never answered): the old store's row stays as
            // it is, with no outcome to reconcile.
            let untouched = phase == "uncertain"
                && o["attempts"].as_array().is_none_or(Vec::is_empty)
                && answer_of(core, o["id"].as_str().unwrap_or_default()).is_empty();
            if untouched
                && table_rows(base, "interaction_instructions")
                    .iter()
                    .any(|r| text(r.get("id")) == id && text(r.get("phase")) == "accepted")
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
                "text": uncarried(&o["text"]), "phase": back, "turn": turn}));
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
                "human_id": human, "text": uncarried(&o["text"]), "phase": state, "updated_at": old_time(now)}),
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
mod test_carried;
#[cfg(test)]
mod test_times;
