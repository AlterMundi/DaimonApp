//! An explicitly selected sibling original through the existing Gateway owner socket.
use super::*;
use crate::interaction::{ForegroundEngine, InteractionConfig};
use crate::store::{MatrixAuthor, WeOriginal, WePhase, WeSelection};

pub(super) struct ForegroundRun<'a> {
    pub shared: &'a AppShared,
    pub event: &'a str,
}

impl Drop for ForegroundRun<'_> {
    fn drop(&mut self) {
        self.shared
            .matrix_foreground_runs
            .lock()
            .expect("Matrix foreground mutex poisoned")
            .remove(self.event);
    }
}

pub(super) async fn owner(
    app: &App,
    cfg: &InteractionConfig,
    engine: ForegroundEngine,
    args: &str,
) -> Result<Value> {
    let store = &app.shared.store;
    let (human, entry) = (cfg.human_id, cfg.entry());
    if let Some(id) = args.strip_prefix("status ") {
        return Ok(store.we_status(human, entry, id)?.unwrap_or(Value::Null));
    }
    if let Some(id) = args.strip_prefix("interrupt ") {
        if super::commission::withdraw(app, cfg, id)? {
            return Ok(json!({"event_id":id,"interruption_requested":true}));
        }
        let active = app
            .shared
            .matrix_foreground_runs
            .lock()
            .expect("Matrix foreground mutex poisoned");
        let retained = store.we_status(human, entry, id)?;
        let requested = retained.is_some_and(|status| {
            matches!(
                status["phase"].as_str(),
                Some("starting" | "provider_exposed")
            ) && active.get(id).is_some_and(|(active_engine, cancel)| {
                if *active_engine != engine {
                    return false;
                }
                cancel.cancel();
                true
            })
        });
        return Ok(json!({"event_id":id,"interruption_requested":requested}));
    }
    let Some(raw) = args.strip_prefix("run ") else {
        bail!("Expected run with a selected original, or status or interrupt with its UUID");
    };
    anyhow::ensure!(raw.len() <= 4096, "Bounded Matrix selection required");
    let selected: WeSelection = serde_json::from_str(raw)?;
    let config = cfg
        .matrix_foreground(engine)
        .context("Selected native foreground route is unavailable")?;
    if let Some(conversation) = super::commission::runs_in(app, config)? {
        return super::commission::start(app, cfg, engine, selected, None, conversation).await;
    }
    super::old_turn::run_selected(app, cfg, engine, selected, None).await
}

pub(in crate::app) async fn authenticate_foreground_body(
    transport: &MatrixTransportConfig,
    source: &MatrixAuthor,
) -> Result<(Value, Value)> {
    let observed =
        host_command_mode(transport, &json!({"source":source}), Some("--body-status")).await?;
    let body = worker_body(source, &observed)?;
    Ok((observed, body))
}

pub(super) fn worker_body(source: &MatrixAuthor, status: &Value) -> Result<Value> {
    let observed = &status["local_origin"];
    anyhow::ensure!(
        status["schema"] == "dm.runtime.status/v1"
            && status["integrity"] == "ok"
            && status["being_ref"] == source.being_ref
            && observed["embodiment_id"] == source.embodiment_id
            && observed["incarnation_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty() && value.len() <= 240)
            && status["manifest_hash"]
                .as_str()
                .is_some_and(|value| value.len() == 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "Authenticated Matrix body differs from the foreground selection"
    );
    Ok(
        json!({"beingRef":source.being_ref,"embodimentId":source.embodiment_id,
        "incarnationId":observed["incarnation_id"],"manifestHash":status["manifest_hash"]}),
    )
}

/// The answer a body signed, as the body it was sent to has it: the exact
/// message its delivery names, with that delivery's receipt.
pub(super) async fn signed_reply(
    sender: &MatrixTransportConfig,
    by: &str,
    thread: &str,
    delivery: &Value,
    cursor: Option<String>,
) -> Result<WeOriginal> {
    let named = |field: &str| {
        delivery[field]
            .as_str()
            .filter(|raw| uuid::Uuid::parse_str(raw).is_ok_and(|id| id.to_string() == *raw))
            .map(str::to_owned)
    };
    let selection = WeSelection {
        event_id: named("message_id").context("Missing signed reply identity")?,
        author: by.to_owned(),
        thread_id: thread.to_owned(),
        cursor,
    };
    let receipt = named("receipt_event_id").context("Missing signed reply receipt")?;
    let source = super::body_of(sender)?;
    let (observed, _) = authenticate_foreground_body(sender, &source).await?;
    let reply: WeOriginal = serde_json::from_value(
        host_command_mode(
            sender,
            &json!({"source":source,"body":observed,"original":selection}),
            Some("--we-read"),
        )
        .await?,
    )?;
    anyhow::ensure!(
        reply.schema == "daimon-gateway.matrix-we-original/v1"
            && reply.event_id == selection.event_id
            && reply.author == selection.author
            && reply.thread_id == selection.thread_id
            && reply.receipt_event_id == receipt
            && !reply.text.trim().is_empty()
            && reply.text.len() <= 16384,
        "Authenticated Matrix reply differs from the selected return",
    );
    Ok(reply)
}

pub(super) fn settle_return(
    outcome: Option<Value>,
    send_id: &str,
    thread: &str,
) -> (WePhase, Value) {
    fn uuid_field(value: &Value) -> bool {
        value
            .as_str()
            .is_some_and(|text| uuid::Uuid::parse_str(text).is_ok_and(|id| id.to_string() == text))
    }
    let mut result = json!({"reason":"author_receipt_unconfirmed"});
    if let Some(value) = outcome.filter(|value| {
        value["schema"] == "daimon-gateway.matrix-we-return/v1"
            && value["request_id"] == send_id
            && value["thread_id"] == thread
            && uuid_field(&value["message_id"])
            && value["message_hash"].as_str().is_some_and(|hash| {
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }) {
        result["message_id"] = value["message_id"].clone();
        result["message_hash"] = value["message_hash"].clone();
        if value["state"] == "delivered" && uuid_field(&value["receipt_event_id"]) {
            return (
                WePhase::Delivered,
                json!({"message_id":value["message_id"],
                "message_hash":value["message_hash"],"receipt_event_id":value["receipt_event_id"]}),
            );
        }
    }
    (WePhase::ReturnUncertain, result)
}
