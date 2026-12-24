//! The Gateway's general duties for a conversation the new core owns (#1785,
//! #1778).
//!
//! On the old engine the integrating (general) conversation reaches the
//! Gateway's duties through `interaction_controller`, granted per live turn
//! of this engine. A conversation the new core owns has no turn here, so it
//! reaches the same handlers through the owner socket instead:
//! `new-core controller {"conversation","operation","arguments"}`, which the
//! `daimon-gateway --new-core-mcp` server sends for the harness's
//! `interaction_controller` tool. That server is configured per entry, in the
//! owner's MCP list, with the kit's `gateway_controller` custody: the kit
//! writes the conversation's own key into its command line, so no session,
//! message or model can name another one.
//!
//! Each call is authorized here, every time: the conversation is this
//! Gateway's configured general (`cfg.entry()`), the flag names the new core
//! its owner, and the general's retained binding still holds. The operations
//! are those of the general's catalog that are model-free and need no human
//! original of this engine; the handlers are the ones the old engine's
//! controller calls, with the general's retained binding as their identity
//! and the flag journal as the physical turn of the batches it holds.
use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

/// The schema of the catalog.
pub(super) const SCHEMA: &str = "daimon.new-core-controller/v1";

/// The operations served, each with what it does. Every other operation of
/// the old general's catalog is refused with the reason below.
pub(super) const OPERATIONS: &[(&str, &str)] = &[
    ("capabilities", "This catalog."),
    (
        "heartbeat_control",
        "The heartbeat's admission control (status, pause, resume, set_paused, lane actions, configure_resources, configure_producer), the same handler as the owner console's heartbeat. Arguments: {action, generation, ...}.",
    ),
    (
        "heartbeat_source",
        "Read an offered source of a heartbeat batch in bounded parts ({return_id, source, revision, offset}). Batches arrive with their sources inlined; this reads one again, or past the inlined bound.",
    ),
    (
        "matrix_response",
        "Record what was done with a peer's Matrix original: pending, status, inspect, defer, no_reply (with its exact message_id and a reason), reply.",
    ),
    (
        "matrix_request",
        "Send the person's message, whole and as they wrote it, as a signed request to a member of the tribe ({selector: the member, words: that message or a part only it has, relation: new, amends or context, requests: the earlier request ids it amends or needs}). A message goes to one member, once.",
    ),
    ("matrix_status", "Read the status of a Matrix request."),
    (
        "workflow_status",
        "Read one workflow the general owns ({workflow}).",
    ),
    (
        "workflow_attention",
        "The workflows waiting for the general ({}).",
    ),
    (
        "workflow_advance",
        "Advance a workflow to its next step at an exact revision; the step's owner topic receives it.",
    ),
    (
        "workflow_question",
        "Answer a workflow step's question at its revision.",
    ),
    (
        "workflow_supersede",
        "Supersede a workflow at its revision.",
    ),
    ("workflow_finish", "Finish a workflow at its revision."),
    (
        "workflow_reported",
        "Record that a workflow return was reviewed.",
    ),
    (
        "workflow_result",
        "Read a step's result in bounded parts ({workflow, step, revision, offset}).",
    ),
    (
        "attention_source",
        "Read a routed result offered to the general.",
    ),
    (
        "attention_reported",
        "Record that a routed result was reviewed.",
    ),
    (
        "matrix_reported",
        "Record that a Matrix reply was taken in.",
    ),
    (
        "private_projection",
        "The configured private projection: status and inspect only (a run needs an execution of the old engine).",
    ),
    (
        "alerts_repair",
        "The configured alerts repair: status and inspect only (a run needs an execution of the old engine).",
    ),
    (
        "goal_inspect",
        "Read any topic's goal, activity and pending work ({selector}); changes nothing.",
    ),
    (
        "coordination_graph",
        "Read the coordination graph of the requests between topics.",
    ),
    (
        "live_context",
        "The language of a voice dialogue ({action, dialogue, ...}): read, part, incorporate, checkpoint, guide, guide_status. Each batch arrives by itself with the exact calls to make; copy them.",
    ),
];

/// Why the rest of the old general's catalog is not here.
const NOT_HERE: &str = "Not served for a conversation of the new core. Use the core's own tools: consult (session_request; with no question it hands over the person's message word for word, as dispatch did; with hold, one step after another, as workflow_declare did), create_topic (create), the goal_* tools with `conversation` for another topic's goal (goal_prepare/decide/execute) and without it for this one's, record_add for a new agreement. Questions and tasks for the person: consult to the person.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    conversation: String,
    operation: String,
    #[serde(default)]
    arguments: Value,
}

/// The catalog the `interaction_controller` tool describes.
pub(super) fn capabilities() -> Value {
    let operations: serde_json::Map<String, Value> = OPERATIONS
        .iter()
        .map(|(name, what)| ((*name).to_owned(), json!({"description": what})))
        .collect();
    json!({"schema": SCHEMA, "operations": operations, "not_served": NOT_HERE,
           "uncertainty": "Never repeat an uncertain operation; inspect retained outcomes before explicit recovery"})
}

/// The conversation of a call (`CHAT:THREAD`).
fn conversation(raw: &str) -> Result<SessionKey> {
    let (chat, thread) = raw
        .split_once(':')
        .context("Expected the conversation as CHAT:THREAD")?;
    Ok(SessionKey::new(chat.parse()?, Some(thread.parse()?)))
}

/// The one message the paired human wrote to this conversation that is `words`
/// or has them, as the flag journal keeps it: a conversation of the new core
/// has no turn of this engine to find an original by. What they forwarded, said
/// by voice or sent with a file is not their written words alone, and is not
/// sent on.
fn written(
    app: &App,
    key: SessionKey,
    human: i64,
    words: &str,
) -> Result<crate::interaction::SourceInput> {
    let words = words.trim();
    anyhow::ensure!(!words.is_empty(), "`words` is empty");
    let mut found = app.shared.engine_flag.written_to(key)?;
    let text = |p: &Value| {
        let text = p["message"]["text"].as_str().or(p["text"].as_str());
        text.map(str::to_owned)
    };
    found.retain(|e| {
        let p = &e.payload;
        let by = p["message"]["from"]["id"].as_i64().or(p["author"].as_i64());
        by == Some(human)
            && p["forwarded_origin"].is_null()
            && p["voice"] != true
            && p["files"].as_array().is_none_or(Vec::is_empty)
            && text(p).is_some_and(|t| t.contains(words))
    });
    if found
        .iter()
        .any(|e| text(&e.payload).as_deref().map(str::trim) == Some(words))
    {
        found.retain(|e| text(&e.payload).as_deref().map(str::trim) == Some(words));
    }
    let [e] = &found[..] else {
        bail!(
            "{} of the person's latest messages here have those words: give words that only the one to send has, as they are written",
            found.len()
        );
    };
    let p = &e.payload;
    let update = p["update_id"].as_i64();
    let event = match update {
        Some(update) => update.to_string(),
        None => p["client_id"]
            .as_str()
            .context("A message with no identity")?
            .to_owned(),
    };
    Ok(crate::interaction::SourceInput {
        telegram_files: Vec::new(),
        telegram_album_members: Vec::new(),
        tribu_source: None,
        transcription: None,
        channel: match update {
            Some(_) => format!("telegram:{}", app.shared.bot_id),
            None => "conversation".into(),
        },
        event_id: event,
        update_id: update,
        human_id: human,
        target_sessions: Vec::new(),
        origin: crate::interaction::ReturnRoute {
            chat_id: key.chat_id,
            thread_id: key.thread_id,
            message_id: p["message"]["message_id"].as_i64(),
        },
        text: text(p).unwrap_or_default(),
    })
}

/// One call of a new-core conversation's `interaction_controller`.
pub(super) async fn command(app: &App, human: i64, raw: &str) -> Result<Value> {
    anyhow::ensure!(raw.len() <= 20000, "Controller request too large");
    let call: Call = serde_json::from_str(raw)?;
    let key = conversation(&call.conversation)?;
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Controller owner mismatch");
    anyhow::ensure!(
        key == cfg.entry(),
        "The general's duties belong to this Gateway's general conversation; {} is not it",
        call.conversation
    );
    anyhow::ensure!(
        super::new_core::owned_by_new(app, key),
        "The general's duties are served here only while the new core owns the conversation"
    );
    let operation = call.operation.as_str();
    if operation == "capabilities" {
        return Ok(capabilities());
    }
    anyhow::ensure!(
        OPERATIONS.iter().any(|(name, _)| *name == operation),
        "{operation}: {NOT_HERE}"
    );
    let arguments = if call.arguments.is_null() {
        json!({})
    } else {
        call.arguments
    };
    anyhow::ensure!(
        arguments.is_object() && arguments.to_string().len() <= 16000,
        "Expected bounded object arguments"
    );
    let native = app
        .shared
        .store
        .get_session(key)?
        .and_then(|s| s.codex_thread_id)
        .context("The general has no retained binding identity")?;
    super::observer::tool_owner(&app.shared, key, human, &native)?;
    // The batches the new core holds were handed over through the journal:
    // that is their physical turn (`store::heartbeat::bridge`).
    let bound = crate::execution::ToolInvocation {
        local_turn: 0,
        harness: crate::execution::Harness::Codex,
        native_session: native.clone(),
        native_turn: "flag-journal".into(),
        tool: "interaction_controller".into(),
        namespace: None,
        arguments: Value::Null,
    };
    let closed = app.shared.shutdown.child_token();
    match operation {
        "heartbeat_control" => {
            super::heartbeat::execute(app, human, key, serde_json::from_value(arguments)?).await
        }
        "private_projection" | "alerts_repair" => {
            anyhow::ensure!(
                matches!(arguments["action"].as_str(), Some("status" | "inspect")),
                "{operation}: only status and inspect are served for the new core; a run needs an execution of the old engine"
            );
            super::workflows::tool(app, key, human, &bound, operation, arguments, &closed).await
        }
        "matrix_response" => {
            let physical = format!("new-core:{}", Uuid::now_v7());
            super::matrix::response_tool(app, key, human, &native, &physical, arguments, &closed)
                .await
        }
        "matrix_request" => {
            let mut arguments = arguments;
            let words = arguments
                .as_object_mut()
                .and_then(|a| a.remove("words"))
                .and_then(|w| w.as_str().map(str::to_owned))
                .context("matrix_request: `words` names the person's message to send")?;
            let source = written(app, key, human, &words)?;
            arguments["input_ref"] = match source.update_id {
                Some(update) => json!(update),
                None => json!(source.event_id),
            };
            super::matrix::tool(
                app,
                key,
                human,
                &native,
                arguments,
                &closed,
                true,
                Some(source),
            )
            .await
        }
        "matrix_status" => {
            super::matrix::tool(app, key, human, &native, arguments, &closed, false, None).await
        }
        "live_context" => super::dialogue::live_context(app, key, human, arguments).await,
        "goal_inspect" => super::goals::inspect(app, human, arguments).await,
        "coordination_graph" => Ok(serde_json::to_value(app.shared.store.coordination_graph(
            human,
            key.chat_id,
            None,
            serde_json::from_value(arguments)?,
        )?)?),
        _ => super::workflows::tool(app, key, human, &bound, operation, arguments, &closed).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_names_every_served_operation_once() {
        let catalog = capabilities();
        let operations = catalog["operations"].as_object().unwrap();
        assert_eq!(operations.len(), OPERATIONS.len());
        for wanted in [
            "heartbeat_control",
            "heartbeat_source",
            "matrix_response",
            "workflow_advance",
            "goal_inspect",
            "live_context",
        ] {
            assert!(operations.contains_key(wanted), "{wanted}");
        }
        // The old engine's own creation and routing stay with the core.
        for refused in [
            "dispatch",
            "create",
            "session_request",
            "heartbeat_reported",
        ] {
            assert!(!operations.contains_key(refused), "{refused}");
        }
    }

    #[test]
    fn a_conversation_is_named_by_chat_and_thread() {
        assert_eq!(
            conversation("100:7").unwrap(),
            SessionKey::new(100, Some(7))
        );
        assert!(conversation("100").is_err());
        assert!(conversation("x:7").is_err());
    }
}
