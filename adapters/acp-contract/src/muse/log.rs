//! What Muse's durable log of a session proves about one turn. A log that
//! cannot be read proves nothing.

use std::io::BufRead as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::antigravity::utc;

const SESSION: &str = "runtime.session";
const MAX_QUOTA_MESSAGE: usize = 2048;

/// The records of the log in order, until `each` has enough. A transaction
/// holds its records as nested texts.
fn records(path: &Path, mut each: impl FnMut(&Value) -> bool) {
    let Ok(file) = std::fs::File::open(path) else {
        return;
    };
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { return };
        if !line.contains(SESSION) && !line.contains("tool_batch.") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let more = match entry["children"].as_array() {
            Some(children) => children
                .iter()
                .filter_map(|c| serde_json::from_str(c["record_json"].as_str()?).ok())
                .all(|r| each(&r)),
            None => each(&entry),
        };
        if !more {
            return;
        }
    }
}

/// The kind of a record of this turn's run.
fn of_run<'a>(record: &'a Value, turn: &str) -> Option<&'a str> {
    let p = &record["payload"];
    let run = record["payload_type"] == SESSION && p["kind"] == "run" && p["run_id"] == turn;
    run.then(|| p["event"]["kind"].as_str()).flatten()
}

/// The context of the last model step: what the next turn would send again.
pub(super) fn prompt_tokens(path: &Path) -> u64 {
    let mut tokens = 0;
    records(path, |r| {
        let event = &r["payload"]["event"];
        if r["payload_type"] == SESSION && event["kind"] == "model_completed" {
            let seen = event["usage"]["input_tokens"].as_u64();
            tokens = seen
                .or_else(|| event["estimated_prompt_tokens"].as_u64())
                .unwrap_or(tokens);
        }
        true
    });
    tokens
}

/// The standing identity in effect when the turn started.
pub(super) fn identity(path: &Path, turn: &str) -> Option<String> {
    let (mut now, mut found) = (None, None);
    records(path, |r| {
        if r["payload_type"] == "runtime.session.metadata" {
            if let Some(append) = r["payload"]["record"].get("system_prompt_append") {
                now = append["text"].as_str().map(str::to_string);
            }
        } else if of_run(r, turn) == Some("started") {
            found = now.take();
            return false;
        }
        true
    });
    found
}

/// The provider refused the turn's model request and nothing ran before: no
/// model step was completed and no tool was called.
pub(super) fn refused_before_work(path: &Path, turn: &str) -> bool {
    let (mut inside, mut refused, mut work) = (false, false, false);
    records(path, |r| {
        match of_run(r, turn) {
            Some("started") => inside = true,
            Some("model_completed") => work = true,
            Some("terminal") => return false,
            _ => {}
        }
        let kind = r["payload_type"].as_str().unwrap_or_default();
        work |= inside && kind.starts_with("tool_batch.");
        let p = &r["payload"];
        if inside && kind == SESSION && p["kind"] == "task" && p["run_id"] == turn {
            let facets = p["event"]["details"]["facets"].as_array();
            refused |= facets.into_iter().flatten().any(|f| {
                f["kind"] == "external_attempt"
                    && f["http_status"] == 429
                    && f["error_kind"] == "tier_limit"
            });
        }
        true
    });
    refused && !work
}

/// The subscription's quota is exhausted, until `reset` (milliseconds since
/// the epoch) where Muse names a time to come.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Limit {
    pub(super) reset: Option<u64>,
}

/// The limit a failed turn's error names. Muse has a field for it; earlier
/// releases give only the provider's message, which counts word for word.
pub(super) fn limit(error: &Value) -> Option<Limit> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let ahead = |at: &u64| u128::from(*at) > now.as_millis();
    if error["quota"].is_object() {
        let reset = error["quota"]["resetsAtMs"].as_u64().filter(ahead);
        return Some(Limit { reset });
    }
    let message = error["message"].as_str()?;
    let code = message.strip_prefix("API error 429")?;
    if error["kind"] != "modelError"
        || message.len() > MAX_QUOTA_MESSAGE
        || code.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        || !message.contains("Subscription quota exhausted")
    {
        return None;
    }
    let (_, reset) = message
        .split_once("Your usage window resets at ")
        .unwrap_or_default();
    let reset = reset.split_once('Z').map(|(time, _)| format!("{time}Z"));
    let reset = reset.and_then(|r| utc(&r)).filter(ahead);
    Some(Limit { reset })
}
