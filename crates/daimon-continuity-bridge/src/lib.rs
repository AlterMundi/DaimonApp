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
    ConversationId, HarnessName, HumanId, OriginalId, SessionId, Timestamp, TurnId,
};
use daimon_core::model::{
    Audience, Author, Conversation, Embodiment, Goal, GoalStatus, InputKind, Obligation,
    ObligationState, Original, Phase, Receipts, RefusalReason, ReturnAddress, Session,
    SessionState, Spend, Surface,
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
    Ok(Rollback { bundle, carry })
}
