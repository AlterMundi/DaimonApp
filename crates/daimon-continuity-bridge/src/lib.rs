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
    SessionState, Spend, Surface, Visibility,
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
    /// The bundle lacks something the translation needs.
    #[error("bundle lacks {0}")]
    Missing(String),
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

/// The engine-neutral outcome of an old-engine state (M1's vocabulary).
fn outcome(state: &str) -> &'static str {
    match state {
        "handled" | "settled" | "accepted" | "routed" | "claude_replied" | "matrix_replied"
        | "foreground" => "settled",
        "undetermined" | "uncertain" | "preparation_unconfirmed" => "uncertain",
        "retained_unsent" => "retained_unsent",
        "interruption" => "interrupted",
        "claude_rejected" => "refused",
        _ => "queued",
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

/// The continuity seed of the new native session: what the daimon was doing,
/// from the conversation's history (C3).
fn seed(bundle: &Value, archived: &str) -> String {
    let turns = table_rows(bundle, "turns");
    let mut out = format!(
        "Continuity seed: this conversation moved from the previous engine; its native session {archived} is archived read-only. {} earlier turns.",
        turns.len()
    );
    for t in turns.iter().rev().take(6).rev() {
        let _ = write!(
            out,
            "\n- human: {}\n  answer: {}",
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
            arbiter: false,
        },
    )?;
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
        let (phase, state) =
            match outcome(u.get("status").and_then(Value::as_str).unwrap_or_default()) {
                "settled" => (
                    Phase::Answered,
                    ObligationState::Answered {
                        turn: TurnId::new(format!(
                            "t-previous{}",
                            u.get("turn_id").and_then(Value::as_i64).unwrap_or(0)
                        )),
                    },
                ),
                "uncertain" => (
                    Phase::Uncertain {
                        since: Timestamp(0),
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
                _ => (Phase::Queued, ObligationState::Open),
            };
        let id = OriginalId::new(format!("o-tg{update}"));
        put(
            &mut docs,
            "original",
            &id.0,
            &Original {
                id: id.clone(),
                conversation: conv.clone(),
                author: Author::Human {
                    id: HumanId::new(
                        m["from"]["id"]
                            .as_i64()
                            .map_or_else(|| human.clone(), |i| i.to_string()),
                    ),
                },
                surface: Surface::Telegram,
                kind,
                text: body,
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: format!("{chat}:{thread}"),
                    message: m["message_id"].as_i64().map(|i| i.to_string()),
                },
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
                dedup: Some(format!("tg:{update}")),
            },
        )?;
    }
    let address = format!("{chat}:{thread}");
    carry_more(m1, &conv, &address, &human, &mut docs)?;
    if let Some(g) = table_rows(m1, "gateway_goals").into_iter().next() {
        let status = match g.get("status").and_then(Value::as_str) {
            Some("paused") => GoalStatus::Paused,
            Some("complete" | "completed" | "done") => GoalStatus::Complete,
            _ => GoalStatus::Active,
        };
        put(
            &mut docs,
            "goal",
            &conv.0,
            &Goal {
                conversation: conv.clone(),
                session: current.clone(),
                objective: text(g.get("objective")),
                revision: 1,
                status,
                paused_by: None,
                budget: None,
                accounting: Spend {
                    tokens: 0,
                    seconds: 0,
                },
                native_goal_ref: None,
                updated_by: Author::Human {
                    id: HumanId::new(&human),
                },
                updated_at: Timestamp(0),
            },
        )?;
    }
    Ok(ConversationBundle::new(conv, docs))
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

fn set_row(bundle: &mut Value, table: &str, values: &Map<String, Value>, key: &[&str]) {
    let t = &mut bundle["tables"][table];
    if t.is_null() {
        return;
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
    let chat = base["conversation"]["chat"].as_i64().unwrap_or(0);
    let thread = base["conversation"]["thread"].as_i64().unwrap_or(0);
    let human = base["conversation"]["human"].as_i64().unwrap_or(0);
    let session = base["conversation"]["session"].clone();
    let mut bundle = base.clone();
    let existing: BTreeMap<i64, Map<String, Value>> = table_rows(base, "incoming_updates")
        .into_iter()
        .filter_map(|u| u.get("update_id").and_then(Value::as_i64).map(|i| (i, u)))
        .collect();
    let mut next_turn = table_rows(base, "turns")
        .iter()
        .filter_map(|t| t.get("id").and_then(Value::as_i64))
        .max()
        .unwrap_or(0)
        + 1_000;
    let docs = |kind: &str| core.docs.get(kind).cloned().unwrap_or_default();
    let deliveries = docs("delivery");
    let current_native = docs("session")
        .values()
        .filter(|s| s["state"]["state"] != "archived")
        .find_map(|s| s["native_session"].as_str().map(str::to_owned));
    let harness = docs("conversation")
        .values()
        .find_map(|c| c["harness"].as_str().map(str::to_owned));
    let mut carry = Vec::new();
    let mut carry_web = Vec::new();
    for o in docs("original").values() {
        let Some(update) = o["dedup"]
            .as_str()
            .and_then(|d| d.strip_prefix("tg:"))
            .and_then(|n| n.parse::<i64>().ok())
        else {
            continue;
        };
        let phase = o["phase"]["phase"].as_str().unwrap_or_default();
        let status = match phase {
            "answered" | "resolved" => "settled",
            "uncertain" => "uncertain",
            "interrupted" | "reconciliation" => "interruption",
            _ => "received",
        };
        let message = o["return_address"]["message"]
            .as_str()
            .and_then(|m| m.parse::<i64>().ok());
        let payload = existing.get(&update).map_or_else(
            || {
                json!({"update_id": update, "message": {"message_id": message, "message_thread_id": thread,
                    "from": {"id": o["author"]["id"].as_str().and_then(|h| h.parse::<i64>().ok()).unwrap_or(human), "is_bot": false, "first_name": "Human"},
                    "chat": {"id": chat, "type": "private"}, "text": o["text"]}, "callback_query": null})
            },
            |u| parsed(u.get("payload_json")),
        );
        let previous = existing
            .get(&update)
            .and_then(|u| u.get("status"))
            .and_then(Value::as_str)
            .map(outcome);
        let mut row = Map::new();
        row.insert("update_id".into(), json!(update));
        row.insert("payload_json".into(), json!(payload.to_string()));
        row.insert("status".into(), json!(status));
        row.insert("instance_id".into(), json!("core-m4-bridge"));
        row.insert("updated_at".into(), json!(now));
        row.insert("topic_creation_control".into(), json!(0));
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
            let id = o["id"].as_str().unwrap_or_default();
            let answer: Vec<String> = deliveries
                .values()
                .filter(|d| {
                    d["kind"] == "answer"
                        && d["covers"]
                            .as_array()
                            .is_some_and(|c| c.iter().any(|x| x == id))
                })
                .filter_map(|d| d["text"].as_str().map(str::to_owned))
                .collect();
            let mut turn = Map::new();
            for (k, v) in [
                ("id", json!(next_turn)),
                ("session_id", session.clone()),
                ("from_user_id", json!(human)),
                ("prompt", o["text"].clone()),
                ("review_json", json!("null")),
                ("status", json!("completed")),
                ("assistant_text", json!(answer.join("\n\n"))),
                ("started_at", json!(now)),
                ("completed_at", json!(now)),
                ("native_thread_id", json!(current_native)),
                ("execution_harness", json!(harness)),
                ("private_handoff", json!(0)),
            ] {
                turn.insert(k.into(), v);
            }
            set_row(&mut bundle, "turns", &turn, &["id"]);
            next_turn += 1;
        }
    }
    carry_back(core, base, &mut bundle, now, &mut carry_web);
    if let Some(g) = docs("goal").values().next() {
        let mut row = Map::new();
        for (k, v) in [
            ("chat_id", json!(chat)),
            ("thread_id", json!(thread)),
            ("human_id", json!(human)),
            ("id", json!(format!("core-goal-{}", g["revision"]))),
            ("objective", g["objective"].clone()),
            ("status", g["status"].clone()),
            ("parent_instruction", json!("")),
            ("rounds", json!(0)),
            ("pending_dispatch", json!(0)),
            ("updated_at", json!(now)),
        ] {
            row.insert(k.into(), v);
        }
        if let Some(old) = table_rows(base, "gateway_goals").into_iter().next() {
            for k in [
                "id",
                "parent_instruction",
                "rounds",
                "last_instruction",
                "detail",
            ] {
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
        carry_web,
    })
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

fn phase_of(outcome: &str, turn: &str) -> (Phase, ObligationState) {
    match outcome {
        "settled" => (
            Phase::Answered,
            ObligationState::Answered {
                turn: TurnId::new(turn),
            },
        ),
        "uncertain" => (
            Phase::Uncertain {
                since: Timestamp(0),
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
        _ => (Phase::Queued, ObligationState::Open),
    }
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
) -> Original {
    let (phase, state) = phase_of(outcome, &format!("t-previous-{id}"));
    Original {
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
        dedup: Some(dedup),
    }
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
    human: &str,
    docs: &mut BTreeMap<String, BTreeMap<String, Value>>,
) -> Result<(), BridgeError> {
    let human_author = |h: Option<&Value>| Author::Human {
        id: HumanId::new(
            h.and_then(Value::as_i64)
                .map_or_else(|| human.to_string(), |i| i.to_string()),
        ),
    };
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
            outcome(
                input
                    .get("phase")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            format!("web:{id}"),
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
        let o = original(
            conv,
            format!("o-instr-{id}"),
            Author::Module {
                name: "session_request".into(),
            },
            Surface::Internal,
            InputKind::Text,
            body,
            Vec::new(),
            ReturnAddress {
                surface: Surface::Internal,
                conversation: conv.0.clone(),
                message: None,
            },
            outcome(i.get("phase").and_then(Value::as_str).unwrap_or_default()),
            format!("instruction:{id}"),
        );
        put(docs, "original", &o.id.0.clone(), &o)?;
    }
    for r in table_rows(m1, "engine_flag_returns") {
        let dedup = text(r.get("dedup"));
        let state = if r.get("phase").and_then(Value::as_str) == Some("retained") {
            "queued"
        } else {
            "settled"
        };
        let o = original(
            conv,
            format!("o-ret-{}", dedup.replace(':', "-")),
            Author::Module {
                name: "session_request".into(),
            },
            Surface::Internal,
            InputKind::Text,
            text(r.get("text")),
            Vec::new(),
            ReturnAddress {
                surface: Surface::Internal,
                conversation: conv.0.clone(),
                message: None,
            },
            state,
            dedup,
        );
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
            ReturnAddress {
                surface: Surface::Internal,
                conversation: conv.0.clone(),
                message: None,
            },
            outcome(g.get("phase").and_then(Value::as_str).unwrap_or_default()),
            format!("general:{id}"),
        );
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
        let consultation = Consultation {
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
            deadline: Timestamp(
                u64::try_from(c.get("requested_at").and_then(Value::as_i64).unwrap_or(0))
                    .unwrap_or(0)
                    .saturating_mul(1000)
                    .saturating_add(30 * 60 * 1000),
            ),
        };
        put(
            docs,
            "consultation",
            &consultation.id.0.clone(),
            &consultation,
        )?;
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
                state: delivery_state(
                    part.get("phase")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    part.get("message_id")
                        .and_then(Value::as_i64)
                        .map(|m| m.to_string()),
                ),
                created_at: Timestamp(0),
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
                state: delivery_state(state, message),
                created_at: Timestamp(0),
            };
            put(docs, "delivery", &x.id.0.clone(), &x)?;
        }
    }
    Ok(())
}

fn old_phase(phase: &str, queued: &'static str) -> &'static str {
    match phase {
        "answered" | "resolved" => "settled",
        "uncertain" => "uncertain",
        "interrupted" | "reconciliation" => "interruption",
        "retained_unsent" => "retained_unsent",
        _ => queued,
    }
}

/// Everything else the new core holds for the conversation, back into the
/// old engine's rows: web originals, retained returns, deliveries per part
/// (uncertain stays uncertain) and consultations.
fn carry_back(
    core: &ConversationBundle,
    base: &Value,
    bundle: &mut Value,
    now: &str,
    carry_web: &mut Vec<Value>,
) {
    let human = base["conversation"]["human"].as_i64().unwrap_or(0);
    let session = base["conversation"]["session"].clone();
    let chat = base["conversation"]["chat"].as_i64().unwrap_or(0);
    let thread = base["conversation"]["thread"].as_i64().unwrap_or(0);
    let docs = |kind: &str| core.docs.get(kind).cloned().unwrap_or_default();
    let inputs: BTreeMap<String, Map<String, Value>> = table_rows(base, "conversation_inputs")
        .into_iter()
        .map(|r| (text(r.get("id")), r))
        .collect();
    for o in docs("original").values() {
        let dedup = o["dedup"].as_str().unwrap_or_default();
        let phase = o["phase"]["phase"].as_str().unwrap_or_default();
        if let Some(id) = dedup.strip_prefix("web:") {
            let status = old_phase(phase, "retained");
            let mut row = inputs.get(id).cloned().unwrap_or_else(|| {
                let mut r = Map::new();
                for (k, v) in [
                    ("id", json!(id)),
                    ("human_id", json!(human)),
                    ("session_id", session.clone()),
                    ("native_thread", json!("")),
                    ("local_turn", Value::Null),
                    ("retired", json!(0)),
                    (
                        "doc",
                        json!(
                            json!({"binding": "core-m4", "id": id, "text": o["text"]}).to_string()
                        ),
                    ),
                    ("instance_id", json!("core-m4-bridge")),
                    ("created_at", json!(now)),
                ] {
                    r.insert(k.into(), v);
                }
                r
            });
            row.insert("phase".into(), json!(status));
            set_row(bundle, "conversation_inputs", &row, &["id"]);
            if status == "retained" {
                let doc = parsed(row.get("doc"));
                let submit = json!({"binding": doc.get("binding").cloned().unwrap_or(json!("core-m4")), "id": id, "text": o["text"]});
                carry_web.push(json!({"id": id, "submit": submit.to_string()}));
            }
        } else if dedup.starts_with("tg:")
            || dedup.starts_with("instruction:")
            || dedup.starts_with("general:")
        {
            // Telegram originals are carried above. Instructions and general
            // deliveries stay retained in the old store, which retries them;
            // one the new engine took stays journaled for good, so it never
            // runs twice.
        } else if o["author"]["kind"] == "module" || o["author"]["kind"] == "conversation" {
            let mut row = Map::new();
            for (k, v) in [
                ("dedup", json!(dedup)),
                ("chat_id", json!(chat)),
                ("thread_id", json!(thread)),
                ("human_id", json!(human)),
                ("text", o["text"].clone()),
                (
                    "phase",
                    json!(if phase == "queued" || phase == "retained_unsent" {
                        "retained"
                    } else {
                        "submitted"
                    }),
                ),
                ("updated_at", json!(now)),
            ] {
                row.insert(k.into(), v);
            }
            if bundle["tables"]["engine_flag_returns"].is_null() {
                bundle["tables"]["engine_flag_returns"] = json!({
                    "columns": ["dedup", "chat_id", "thread_id", "human_id", "text", "phase", "updated_at"],
                    "rows": []
                });
            }
            set_row(bundle, "engine_flag_returns", &row, &["dedup"]);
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
            let mut row = Map::new();
            row.insert("publication".into(), json!(p.parse::<i64>().unwrap_or(0)));
            row.insert("part".into(), json!(n.parse::<i64>().unwrap_or(0)));
            row.insert("phase".into(), json!("sent"));
            row.insert("message_id".into(), json!(message));
            row.insert("body".into(), d["text"].clone());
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
            let mut row = Map::new();
            row.insert("delivery_id".into(), json!(did));
            row.insert("part".into(), json!(n.parse::<i64>().unwrap_or(0)));
            row.insert("text".into(), d["text"].clone());
            row.insert("message_id".into(), json!(message));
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
}
