//! The Matrix body this conversation signs as (F11): when its binding cannot
//! be verified the conversation goes on, and nothing goes out signed as that
//! body, memory writes included.
//!
//! The adapter kit checks it, at each native start, before each call of a tool
//! that signs, and every few seconds while a harness runs (`body` in
//! `mcp-servers.json`, `adapters/kit/src/servers.rs`). This module does the
//! rest of the entry's part: the person is told once each way, the harness
//! starts again at rest when the verdict changed (its context and its tools
//! are of the verdict it started with), and the publications and `/status`
//! ask here. The alert to operations is alerts.rs.

use std::sync::Arc;
use std::time::Duration;

use daimon_core::error::CoreError;
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use serde_json::Value;

use crate::{Config, Reports, call, ingress};

const EVERY: Duration = Duration::from_secs(2);
/// What the core keeps the state told last under.
const TOLD: &str = "matrix-body";
const VERIFIED: &str = "verified";

/// What the running harness's adapter says of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Body {
    /// Why it is not verified now; None: it is.
    pub unverified: Option<String>,
    /// The harness started with the other verdict.
    pub stale: bool,
    /// Which body its owner selected.
    pub embodiment: Option<String>,
}

/// None: no adapter reported since it was started, or its owner selected no
/// Matrix body for it.
pub(crate) fn read(reports: &Reports) -> Option<Body> {
    of(&reports.latest("mcp-servers.json")?)
}

pub(crate) fn of(report: &Value) -> Option<Body> {
    let started = report.get("body")?;
    let now = started.get("now");
    let is = now.unwrap_or(started);
    let reason = || {
        is["reason"]
            .as_str()
            .unwrap_or("no reason given")
            .to_owned()
    };
    Some(Body {
        unverified: (is["state"] != VERIFIED).then(reason),
        stale: now.is_some(),
        embodiment: started["embodiment_id"].as_str().map(str::to_owned),
    })
}

/// The notice that is due, with the state it leaves told: once each way.
pub(crate) fn notice(
    body: &Body,
    told: Option<&str>,
    alerts: bool,
) -> Option<(&'static str, String)> {
    let state = if body.unverified.is_some() {
        "unverified"
    } else {
        VERIFIED
    };
    if state == told.unwrap_or(VERIFIED) {
        return None;
    }
    let text = if body.unverified.is_none() {
        "This conversation can sign again: from the next message on it writes memory, and reads and sends the tribe's messages.".to_owned()
    } else {
        let known = if alerts {
            " Operations has been told."
        } else {
            ""
        };
        format!(
            "This conversation goes on as usual, with one thing missing: it cannot be verified now which body of the being it signs as. Until it can, it writes no memory, and neither reads nor sends messages of the tribe.{known} It comes back by itself, and you will be told. The reason is in /status."
        )
    };
    Some((state, text))
}

/// Follows the adapter's reports for the life of the entry.
pub(crate) fn watch(handle: &HostHandle, config: &Config, reports: &Arc<Reports>) {
    loop {
        if let Some(body) = read(reports) {
            let (home, alerts) = (ingress::home(config, None), config.alerts.is_some());
            let conv = ConversationId::new(&config.conversation.id);
            let done = call(handle, move |core, now| {
                if body.stale {
                    core.restart_at_rest(now, &conv)?;
                }
                match notice(&body, core.told_state(TOLD)?.as_deref(), alerts) {
                    Some((state, text)) => core.notify_state(now, home, text, (TOLD, state)),
                    None => Ok::<_, CoreError>(()),
                }
            });
            if let Some(Err(e)) = done {
                eprintln!("daimon-entry: the Matrix body's state is not told yet: {e}");
            }
        }
        std::thread::sleep(EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_person_is_told_once_each_way_and_the_latest_verdict_counts() {
        let read = |body: Value| of(&json!({ "servers": [], "body": body })).unwrap();
        let ok = read(json!({ "state": "verified" }));
        let lost =
            read(json!({ "state": "verified", "now": { "state": "unverified", "reason": "r" } }));
        let back =
            read(json!({ "state": "unverified", "reason": "r", "now": { "state": "verified" } }));
        assert_eq!(of(&json!({ "servers": [] })), None, "no body selected");
        assert!(!ok.stale && lost.stale && back.stale);
        assert_eq!(lost.unverified.as_deref(), Some("r"));

        assert_eq!(notice(&ok, None, true), None);
        let (told, text) = notice(&lost, None, true).unwrap();
        assert!(text.contains("writes no memory") && text.contains("Operations has been told"));
        assert_eq!(notice(&lost, Some(told), true), None);
        let (again, text) = notice(&back, Some(told), true).unwrap();
        assert!(text.contains("can sign again"));
        assert_eq!(notice(&back, Some(again), true), None);
        assert!(
            !notice(&lost, Some(again), false)
                .unwrap()
                .1
                .contains("Operations")
        );
    }
}
