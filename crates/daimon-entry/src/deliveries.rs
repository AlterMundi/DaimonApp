//! The operator's way out of an uncertain delivery, on the status port beside
//! the renewal (operator.rs) and authenticated the same way
//! (`control_secret`).
//!
//! A delivery handed to a surface whose answer never came (a cut after
//! `sending` was stored, a lost answer) is `uncertain`: it may have arrived,
//! so it is never sent again by itself. Someone looks at the surface and says:
//!
//! - `POST /v1/deliveries` `{}`: the uncertain ones of the served
//!   conversation, oldest first (id, part, kind, since when, first words).
//! - `POST /v1/deliveries` `{resolve, as, reason}`: settles one, `as`
//!   `arrived` or `send_again`. `send_again` makes it owed: it goes out by the
//!   normal path, pacing and receipt included. Journaled with who and why.
//!   Refused for anything not uncertain. Only the delivery changes.
//! - `daimon-entry deliveries <config.json> [--resolve ID --as
//!   arrived|send-again --reason TEXT]`: the same, to the running entry.

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, DeliveryId};
use daimon_core::model::{Delivery, DeliveryState, ResolveAction};
use serde_json::{Value, json};

use crate::operator::{answer, ask, authorized, operator};
use crate::{call, http};

const PATH: &str = "/v1/deliveries";

/// The control of the status port; `None`: not this one.
pub(crate) fn serve(
    handle: &HostHandle,
    conversation: &str,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if (req.method.as_str(), req.path.as_str()) != ("POST", PATH) {
        return None;
    }
    let Some(secret) = secret else {
        return Some(answer(
            404,
            "operator controls are off: the entry has no control_secret",
        ));
    };
    if !authorized(secret, req.authorization.as_deref()) {
        return Some(answer(401, "not authorized"));
    }
    let asked = match request(&req.body) {
        Ok(asked) => asked,
        Err(e) => return Some(answer(400, &e)),
    };
    let conv = ConversationId::new(conversation);
    let got = call(handle, move |core, now| {
        let Some(Resolution { id, action, reason }) = asked else {
            return Ok(json!({ "uncertain": listed(core, &conv) }));
        };
        if !core.uncertain_deliveries(&conv).iter().any(|d| d.id == id) {
            return Err((
                409,
                format!("{id} is not an uncertain delivery of this conversation: nothing changed"),
            ));
        }
        core.resolve_delivery(now, &id, action, operator(), reason)
            .map(|()| json!({ "resolved": id, "as": action }))
            .map_err(|e| (409, e.to_string()))
    });
    Some(match got {
        Some(Ok(v)) => (200, v.to_string()),
        Some(Err((status, e))) => answer(status, &e),
        None => answer(503, "the entry is stopping"),
    })
}

fn listed(core: &Core, conv: &ConversationId) -> Vec<Value> {
    let one = |d: Delivery| {
        let since = match &d.state {
            DeliveryState::Uncertain { since } => Some(*since),
            _ => None,
        };
        let words: String = d.text.chars().take(80).collect();
        json!({
            "id": d.id,
            "part": format!("{}/{}", d.part + 1, d.parts),
            "kind": d.kind,
            "surface": d.destination.surface,
            "to": d.destination.conversation,
            "since": since,
            "file": d.file.map(|f| f.name),
            "first_words": words,
        })
    };
    core.uncertain_deliveries(conv)
        .into_iter()
        .map(one)
        .collect()
}

struct Resolution {
    id: DeliveryId,
    action: ResolveAction,
    reason: String,
}

/// The request: `{}` lists (`None`); `resolve`, `as` and `reason` together
/// settle one. Anything else is refused before the core is asked.
fn request(body: &[u8]) -> Result<Option<Resolution>, String> {
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err("the body is not a JSON object".into());
    };
    if body.is_empty() {
        return Ok(None);
    }
    if let Some(key) = body
        .keys()
        .find(|k| !["resolve", "as", "reason"].contains(&k.as_str()))
    {
        return Err(format!("{key} is not a field of this request"));
    }
    let field = |name: &str| {
        body.get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("a resolution names {name}"))
    };
    let action = match field("as")? {
        "arrived" => ResolveAction::Settled,
        "send_again" => ResolveAction::SendAgain,
        other => return Err(format!("as is arrived or send_again, not {other}")),
    };
    Ok(Some(Resolution {
        id: DeliveryId::new(field("resolve")?),
        action,
        reason: field("reason")?.to_string(),
    }))
}

/// `daimon-entry deliveries ...`: 0 done, 1 refused or failed, 2 a bad
/// invocation.
pub(crate) fn cli(args: &[String]) -> i32 {
    let done = invocation(args).and_then(|(config, body)| ask(config, PATH, &body));
    match done {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry deliveries: {e}");
            code
        }
    }
}

/// The config path and the body, checked as the entry checks it.
fn invocation(args: &[String]) -> Result<(&String, Value), (i32, String)> {
    let usage = || {
        (
            2,
            "usage: daimon-entry deliveries <config.json> [--resolve ID --as arrived|send-again --reason TEXT]"
                .to_string(),
        )
    };
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let mut body = json!({});
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match flag.as_str() {
            "--resolve" => body["resolve"] = json!(value),
            "--as" => body["as"] = json!(value.replace('-', "_")),
            "--reason" => body["reason"] = json!(value),
            _ => return Err(usage()),
        }
    }
    request(body.to_string().as_bytes()).map_err(|e| (2, e))?;
    Ok((path, body))
}

#[cfg(test)]
#[path = "../tests/unit/deliveries.rs"]
mod tests;
