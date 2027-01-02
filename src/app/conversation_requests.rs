//! The questions and approvals that a turn from before the new core left: what was
//! decided of each, and what was not, to read. Nothing waits for an answer.
use super::*;
use crate::store::ConversationRequest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Action {
    Answer { text: String },
    Option { index: usize },
    Approval { choice: String },
    Cancel,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    binding: String,
    id: String,
    revision: String,
    action: Action,
}

fn revision(snapshot: &ConversationRequest, payload: &Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(
            json!([
                snapshot.scope,
                snapshot.item.id,
                snapshot.item.state,
                payload
            ])
            .to_string()
            .as_bytes()
        )
    )
}
fn response(snapshot: &ConversationRequest, payload: &Value, offset: usize) -> Result<Value> {
    let body = payload["body"].as_str().unwrap_or(&snapshot.item.action);
    let length = body.chars().count();
    if offset > length {
        bail!("Invalid request text offset");
    }
    let text: String = body.chars().skip(offset).take(4000).collect();
    let end = offset + text.chars().count();
    let mut result = payload.clone();
    result["body"] = json!(text);
    result["schema"] = json!("telecodex.conversation-request/v1");
    result["id"] = json!(snapshot.item.id);
    result["revision"] = json!(revision(snapshot, payload));
    result["capture_version"] = json!(snapshot.capture_version);
    result["binding"] = json!(snapshot.binding);
    result["entry_binding"] = snapshot.entry_binding.clone();
    result["target"] = json!(snapshot.key);
    result["audio_track"] = json!(if json!(snapshot.key) == snapshot.entry_binding[1] {
        "conversation"
    } else {
        "session"
    });
    result["state"] = json!(snapshot.item.state);
    result["title"] = json!(snapshot.item.title.chars().take(200).collect::<String>());
    result["offset"] = json!(offset);
    result["next_offset"] = if end < length {
        json!(end)
    } else {
        Value::Null
    };
    result["recorded_revisions"] = json!(
        snapshot.item.source["conversationDecisions"]
            .as_object()
            .map(|v| v.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    );
    result["native_incorporation"] = json!("Not established by recording a decision");
    Ok(result)
}
fn receipt(binding: &Value, doc: &Value, fresh: bool) -> Value {
    json!({"schema":"telecodex.conversation-decision/v1","id":doc["id"],"revision":doc["revision"],
        "entry_binding":binding["entry_binding"],"binding":binding["binding"],"new_decision":fresh,
        "recorded":true,"recorded_at":doc["recorded_at"],"source_binding":doc["binding"],
        "native_incorporation":"Not established by recording a decision"})
}
fn retained_receipt(
    app: &App,
    human: i64,
    entry: SessionKey,
    id: &str,
    rev: &str,
    fresh: bool,
) -> Result<Value> {
    let binding = app
        .shared
        .store
        .conversation_request_binding(human, entry)?;
    let doc = app
        .shared
        .store
        .conversation_decision_receipt(human, entry, id, rev)?
        .context("Decision recording unconfirmed")?;
    Ok(receipt(&binding, &doc, fresh))
}
fn selected_response(
    app: &App,
    entry: SessionKey,
    snapshot: &ConversationRequest,
    payload: &Value,
    offset: usize,
) -> Result<Value> {
    let mut result = response(snapshot, payload, offset)?;
    result["actionable"] = json!(false);
    result["label"] = json!(if snapshot.key == entry {
        "Conversation".into()
    } else {
        format!("#{}", super::routing::label(&app.shared, snapshot.key))
    });
    Ok(result)
}
async fn detail(
    app: &App,
    human: i64,
    entry: SessionKey,
    id: &str,
    offset: usize,
) -> Result<Value> {
    detail_scoped(app, human, entry, id, offset, false).await
}
fn request_snapshot(
    app: &App,
    human: i64,
    entry: SessionKey,
    id: &str,
    internal: bool,
) -> Result<ConversationRequest> {
    if internal {
        app.shared.store.internal_native_request(human, entry, id)
    } else {
        app.shared.store.conversation_request(human, entry, id)
    }
}
async fn detail_scoped(
    app: &App,
    human: i64,
    entry: SessionKey,
    id: &str,
    offset: usize,
    internal: bool,
) -> Result<Value> {
    let snapshot = request_snapshot(app, human, entry, id, internal)?;
    let payload = json!({"kind":snapshot.item.source["kind"],"body":snapshot.item.action,
        "choices":[],"allows_text":false,"can_cancel":false});
    selected_response(app, entry, &snapshot, &payload, offset)
}
fn already_recorded(
    app: &App,
    human: i64,
    entry: SessionKey,
    d: &Decision,
    action: &Value,
) -> Result<Option<Value>> {
    let binding = app
        .shared
        .store
        .conversation_request_binding(human, entry)?;
    if binding["binding"] != d.binding {
        bail!("Selected conversation changed");
    }
    if let Some(doc) =
        app.shared
            .store
            .conversation_decision_receipt(human, entry, &d.id, &d.revision)?
    {
        if doc["action"] != *action {
            bail!("A recorded decision cannot be replaced");
        }
        return Ok(Some(receipt(&binding, &doc, false)));
    }
    Ok(None)
}

pub(super) async fn command(app: &App, human: i64, args: &str) -> Result<Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction not configured")?;
    if cfg.human_id != human {
        bail!("Conversation request owner mismatch");
    }
    let entry = cfg.entry();
    if let Some(raw) = args.strip_prefix("internal decide ") {
        let decision: Decision = serde_json::from_str(raw)?;
        return decide(app, human, entry, decision, true).await;
    }
    if let Some(raw) = args.strip_prefix("internal dismiss ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Dismissal {
            binding: String,
            id: String,
            revision: String,
        }
        let selected: Dismissal = serde_json::from_str(raw)?;
        return app.shared.store.internal_dismiss_human_task(
            human,
            entry,
            &selected.binding,
            &selected.id,
            &selected.revision,
        );
    }
    if let Some(args) = args.strip_prefix("internal ") {
        let fields: Vec<_> = args.split_whitespace().collect();
        return match fields.as_slice() {
            ["list", after] => {
                let mut page =
                    app.shared
                        .store
                        .internal_pending_page(human, entry, after.parse()?)?;
                let binding = page["binding"].clone();
                let entry_binding = page["entry_binding"].clone();
                for item in page["items"]
                    .as_array_mut()
                    .context("Missing internal items")?
                {
                    let id = item["id"]
                        .as_str()
                        .context("Missing internal identity")?
                        .to_owned();
                    item["binding"] = binding.clone();
                    item["entry_binding"] = entry_binding.clone();
                    if item["kind"] == "native" {
                        let detail = detail_scoped(app, human, entry, &id, 0, true).await?;
                        for key in [
                            "kind",
                            "revision",
                            "state",
                            "actionable",
                            "question_index",
                            "question_total",
                            "capture_version",
                            "target",
                            "audio_track",
                        ] {
                            item[key] = detail[key].clone();
                        }
                    } else if item["kind"] == "task" {
                        let task = app.shared.store.internal_human_task(human, entry, &id)?;
                        for key in ["revision", "state", "can_dismiss"] {
                            item[key] = task[key].clone();
                        }
                    }
                }
                Ok(page)
            }
            ["request", id, offset] | ["request", id, offset, _] if id.len() <= 64 => {
                let value = detail_scoped(app, human, entry, id, offset.parse()?, true).await?;
                if fields.len() == 4 && value["revision"] != fields[3] {
                    bail!("Internal request changed; read its current proposal");
                }
                Ok(value)
            }
            ["task", id, offset] | ["task", id, offset, _] if id.len() <= 64 => {
                let mut value = app.shared.store.internal_human_task(human, entry, id)?;
                if fields.len() == 4 && value["revision"] != fields[3] {
                    bail!("Internal action changed; read its current text");
                }
                let offset: usize = offset.parse()?;
                let body = value["body"].as_str().context("Missing task text")?;
                let length = body.chars().count();
                if offset > length {
                    bail!("Invalid task offset");
                }
                let part: String = body.chars().skip(offset).take(4000).collect();
                let end = offset + part.chars().count();
                value["body"] = json!(part);
                value["offset"] = json!(offset);
                value["next_offset"] = if end < length {
                    json!(end)
                } else {
                    Value::Null
                };
                let target: SessionKey = serde_json::from_value(value["target"].clone())?;
                value["label"] = json!(super::routing::label(&app.shared, target));
                Ok(value)
            }
            ["receipt", id, rev] if id.len() <= 64 && rev.len() == 64 => {
                retained_receipt(app, human, entry, id, rev, false)
            }
            _ => bail!("Expected internal list CURSOR, request ID OFFSET or decide JSON"),
        };
    }
    if let Some(raw) = args.strip_prefix("tasks dismiss ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Dismissal {
            binding: String,
            id: String,
            revision: String,
        }
        let selected: Dismissal = serde_json::from_str(raw)?;
        return app.shared.store.conversation_dismiss_human_task(
            human,
            entry,
            &selected.binding,
            &selected.id,
            &selected.revision,
        );
    }
    if let Some(args) = args.strip_prefix("tasks ") {
        let fields: Vec<_> = args.split_whitespace().collect();
        return match fields.as_slice() {
            ["list", after] => {
                let mut value =
                    app.shared
                        .store
                        .conversation_human_tasks(human, entry, after.parse()?)?;
                for item in value["items"].as_array_mut().context("Missing task list")? {
                    let key: SessionKey = serde_json::from_value(item["target"].clone())?;
                    item["label"] = json!(if key == entry {
                        "Conversation".into()
                    } else {
                        format!("#{}", super::routing::label(&app.shared, key))
                    });
                }
                Ok(value)
            }
            ["detail", id, offset] | ["detail", id, offset, _] if id.len() <= 64 => {
                let mut value = app.shared.store.conversation_human_task(human, entry, id)?;
                if fields.len() == 4 && value["revision"] != fields[3] {
                    bail!("Task changed; read its current action");
                }
                let body = value["body"].as_str().context("Missing task action")?;
                let offset: usize = offset.parse()?;
                let length = body.chars().count();
                if offset > length {
                    bail!("Invalid task text offset");
                }
                let text: String = body.chars().skip(offset).take(4000).collect();
                let end = offset + text.chars().count();
                value["body"] = json!(text);
                value["offset"] = json!(offset);
                value["next_offset"] = if end < length {
                    json!(end)
                } else {
                    Value::Null
                };
                let key: SessionKey = serde_json::from_value(value["target"].clone())?;
                value["label"] = json!(if key == entry {
                    "Conversation".into()
                } else {
                    format!("#{}", super::routing::label(&app.shared, key))
                });
                Ok(value)
            }
            _ => bail!("Expected tasks list CURSOR or detail ID OFFSET [REVISION]"),
        };
    }
    if let Some(raw) = args.strip_prefix("decide ") {
        let decision: Decision = serde_json::from_str(raw)?;
        return decide(app, human, entry, decision, false).await;
    }
    let fields: Vec<_> = args.split_whitespace().collect();
    match fields.as_slice() {
        ["list", after] => {
            let (rows, more) =
                app.shared
                    .store
                    .conversation_request_ids(human, entry, after.parse()?)?;
            let mut items = Vec::new();
            for (_, id) in &rows {
                let mut item = detail(app, human, entry, id, 0).await?;
                item["preview"] = json!(
                    item["body"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(240)
                        .collect::<String>()
                );
                for key in ["body", "choices", "allows_text", "can_cancel"] {
                    item.as_object_mut().expect("request object").remove(key);
                }
                items.push(item);
            }
            // Empty pages also carry authenticated configured-entry provenance.
            let page = app
                .shared
                .store
                .conversation_request_binding(human, entry)?;
            Ok(
                json!({"schema":"telecodex.conversation-request-list/v1","entry_binding":page["entry_binding"],
                "binding":page["binding"],"items":items,"cursor":rows.last().map_or(after.parse().unwrap_or(0),|row|row.0),"more":more}),
            )
        }
        ["receipt", id, rev] if id.len() <= 64 && rev.len() == 64 => {
            retained_receipt(app, human, entry, id, rev, false)
        }
        ["detail", id, "0"] if id.len() <= 64 => detail(app, human, entry, id, 0).await,
        ["detail", id, offset, expected] if id.len() <= 64 && expected.len() == 64 => {
            let result = detail(app, human, entry, id, offset.parse()?).await?;
            if result["revision"] != *expected {
                bail!("Native request changed; read its current proposal");
            }
            Ok(result)
        }
        _ => bail!("Expected requests list CURSOR, detail ID OFFSET or decide JSON"),
    }
}

/// Check a frozen human question selection before capture: no question is open.
pub(super) fn validate_reply(reply: Option<&crate::store::ConversationReply>) -> Result<()> {
    // What was only listened to is context, never an answer.
    let asks = |reply: &&crate::store::ConversationReply| {
        !reply.context_only && reply.source.starts_with("request:")
    };
    anyhow::ensure!(
        reply.filter(asks).is_none(),
        "Selected question is no longer current"
    );
    Ok(())
}

/// What was recorded of a decision sent again; nothing takes a new one.
async fn decide(
    app: &App,
    human: i64,
    entry: SessionKey,
    d: Decision,
    internal: bool,
) -> Result<Value> {
    if d.id.len() > 64 || d.revision.len() != 64 {
        bail!("Invalid request decision identity");
    }
    let action = serde_json::to_value(&d.action)?;
    if let Some(result) = already_recorded(app, human, entry, &d, &action)? {
        return Ok(result);
    }
    request_snapshot(app, human, entry, &d.id, internal)?;
    bail!("Native request no longer pending")
}
