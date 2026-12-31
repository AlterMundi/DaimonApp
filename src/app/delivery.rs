//! `delivery.*` of `daimon.gateway-client/v1` on the owner socket (#1787): a
//! client takes what the conversations of the new engine owe the person, and
//! says what became of each thing.
//!
//! What an item may touch is decided here, as it is given: the place of its
//! own conversation, and of what was shown there only what this same way did.
use super::*;
use crate::tele_daimon::GATEWAY_CLIENT_API;
use daimon_client::delivery::{
    Close, Failed, Item, NOT_OPEN, Next, Open, Outcome, REPLACED, Receipt, Said, operation,
};
use daimon_engine_flag::{ConversationKey, OutItem};
use serde_json::{Value, json};
use std::time::Duration;

/// The longest a client is left waiting for an item.
const LONGEST: Duration = Duration::from_secs(20);
/// How often the store is looked at meanwhile: one read by an index.
const EVERY: Duration = Duration::from_millis(50);

/// The clients that take deliveries on this socket.
const CLIENTS: [&str; 1] = ["telegram"];

pub(super) async fn answer(app: &App, request: &Value) -> Value {
    let frame = &request["gateway_client"];
    let refused =
        |reason: &str| json!({"schema": GATEWAY_CLIENT_API, "ok": false, "reason": reason});
    if request.as_object().is_none_or(|object| object.len() != 1) {
        return refused("invalid_envelope");
    }
    if frame["api"] != GATEWAY_CLIENT_API {
        return refused("unsupported_api");
    }
    if frame["client"]
        .as_str()
        .is_none_or(|c| !CLIENTS.contains(&c))
    {
        return refused("unsupported_client");
    }
    let done = match frame["operation"].as_str().unwrap_or_default() {
        operation::OPEN => open(app, frame),
        operation::NEXT => next(app, frame).await,
        operation::RECEIPT => receipt(app, frame),
        operation::CLOSE => close(app, frame),
        _ => Ok(Err("unsupported_operation")),
    };
    match done {
        Ok(Ok(mut document)) => {
            document["schema"] = json!(GATEWAY_CLIENT_API);
            document["ok"] = json!(true);
            document
        }
        Ok(Err(reason)) => refused(reason),
        Err(error) => {
            tracing::warn!("A delivery operation failed: {error:#}");
            refused("unavailable")
        }
    }
}

/// The document it answers, or a refusal that did nothing.
type Done = Result<std::result::Result<Value, &'static str>>;

fn read<T: serde::de::DeserializeOwned>(frame: &Value) -> Option<T> {
    serde_json::from_value(frame.clone()).ok()
}

fn open(app: &App, frame: &Value) -> Done {
    let Some(open) = read::<Open>(frame).filter(|o| !o.run.is_empty()) else {
        return Ok(Err("invalid_request"));
    };
    let kinds: Vec<&str> = open.kinds.iter().map(String::as_str).collect();
    app.shared
        .engine_flag
        .outbox(|s, now| s.out_client(&open.client, &open.run, &kinds, now))?;
    Ok(Ok(json!({})))
}

fn keys(in_hand: Vec<(String, String)>) -> Vec<(ConversationKey, String)> {
    (in_hand.into_iter())
        .map(|(conversation, id)| (ConversationKey::new(conversation), id))
        .collect()
}

fn close(app: &App, frame: &Value) -> Done {
    let Some(close) = read::<Close>(frame) else {
        return Ok(Err("invalid_request"));
    };
    let in_hand = keys(close.in_hand);
    app.shared
        .engine_flag
        .outbox(|s, _| s.out_close(&close.client, &close.run, &in_hand))?;
    Ok(Ok(json!({})))
}

/// The answer with this item could not be written to whoever asked for it: it
/// is known that nothing was done with it.
pub(super) fn not_handed(app: &App, asked: &Value, answer: &Value) {
    let (frame, item) = (&asked["gateway_client"], &answer["item"]);
    let (Some(client), Some(run)) = (frame["client"].as_str(), frame["run"].as_str()) else {
        return;
    };
    let (Some(conversation), Some(id)) = (item["conversation"].as_str(), item["id"].as_str())
    else {
        return;
    };
    let conversation = ConversationKey::new(conversation);
    let back = app
        .shared
        .engine_flag
        .outbox(|s, _| s.out_not_handed(client, run, (&conversation, id)));
    if let Err(error) = back {
        tracing::warn!(
            id,
            "A delivery that was not handed over is not back yet: {error:#}"
        );
    }
}

async fn next(app: &App, frame: &Value) -> Done {
    let Some(next) = read::<Next>(frame) else {
        return Ok(Err("invalid_request"));
    };
    let flag = &app.shared.engine_flag;
    let in_hand = keys(next.in_hand);
    let until = tokio::time::Instant::now() + LONGEST.min(Duration::from_millis(next.wait_ms));
    loop {
        if !flag.outbox(|s, _| s.out_holds(&next.client, &next.run))? {
            let known = flag.outbox(|s, _| s.out_kinds(&next.client))?.is_some();
            return Ok(Err(if known { REPLACED } else { NOT_OPEN }));
        }
        let given = flag.outbox(|s, now| s.next_out(&next.client, &next.run, &in_hand, now))?;
        if let Some(given) = given {
            match item(app, &given)? {
                Ok(item) => return Ok(Ok(json!({"item": item}))),
                Err(reason) => {
                    tracing::warn!(id = %given.id, kind = %given.kind, reason, "A delivery was not given to its client");
                    let outcome = Outcome::Failed {
                        failure: Failed::Refused,
                        reason: reason.into(),
                        retry_after_ms: None,
                    };
                    let (client, run) = (&next.client, &next.run);
                    let which = (&given.conversation, given.id.as_str());
                    flag.outbox(|s, now| s.out_receipt(client, run, which, &outcome, now))?;
                }
            }
        } else if tokio::time::Instant::now() >= until {
            return Ok(Ok(json!({"item": null})));
        } else {
            tokio::time::sleep(EVERY).await;
        }
    }
}

/// The item as its client is given it, or why it is not.
fn item(app: &App, given: &OutItem) -> Result<std::result::Result<Item, &'static str>> {
    let flag = &app.shared.engine_flag;
    let Ok(said) = serde_json::from_value::<Said>(given.document.clone()) else {
        return Ok(Err("it says nothing this Gateway knows"));
    };
    let conversation = given.conversation.as_str();
    // The name of a conversation on Telegram is its place there.
    let its_own = match &said {
        Said::PlaceNew { .. } => {
            (conversation.split_once(':')).is_some_and(|(chat, _)| chat == given.place)
        }
        _ => given.place == conversation,
    };
    if !its_own {
        return Ok(Err("it is not a place of its conversation"));
    }
    if let Said::Live { receipt, .. } = &said
        && !flag.outbox(|s, _| s.out_shown(&given.client, &given.conversation, receipt))?
    {
        return Ok(Err("its conversation did not show that message this way"));
    }
    let path = match &said {
        Said::File(file) => {
            let path = flag.staged_path(&file.sha256).filter(|path| path.is_file());
            let Some(path) = path else {
                return Ok(Err("its bytes are not here"));
            };
            Some(path.to_string_lossy().into_owned())
        }
        _ => None,
    };
    Ok(Ok(Item {
        conversation: conversation.into(),
        id: given.id.clone(),
        place: given.place.clone(),
        answered: given.expires_at.is_none(),
        said,
        path,
    }))
}

fn receipt(app: &App, frame: &Value) -> Done {
    let Some(said) = read::<Receipt>(frame) else {
        return Ok(Err("invalid_request"));
    };
    let conversation = ConversationKey::new(said.conversation);
    let recorded = app.shared.engine_flag.outbox(|s, now| {
        let which = (&conversation, said.id.as_str());
        s.out_receipt(&said.client, &said.run, which, &said.outcome, now)
    })?;
    Ok(Ok(json!({"recorded": recorded})))
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
