//! The conversations of the person, and how each one is now.
//!
//! What each is called, and when something was last said in it, is in the
//! index. How it is now, only its entry knows, and says it on this host
//! (`GET /v1/health`). One that does not say it is not known: it may sleep.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use daimon_client::v1::{Conversation as Told, Conversations, Topic};
use daimon_stream::Conversation;
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper::body::Bytes;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::give::destination;

/// How long an entry has to say how it is.
const WAITS: Duration = Duration::from_secs(1);
/// For how long what was said holds: who follows asks at each change.
const HOLDS: Duration = Duration::from_secs(1);
/// The most that it says.
const MOST: usize = 256 * 1024;

/// The identity of the list.
const SCHEMA: &str = "daimon.session-workspace/v1";

/// A conversation, and when something was last said in it.
pub type Row = (Conversation, Option<f64>);

/// How a conversation is now, as its entry says it
/// (`daimon-entry`, `topic_snapshot`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
struct Now {
    conversation: String,
    execution: String,
    goal_state: String,
    #[serde(default)]
    goal_revision: Option<u64>,
    #[serde(default)]
    queued: i64,
    #[serde(default)]
    waiting_for_human: Option<bool>,
    #[serde(default)]
    stopped: Option<bool>,
    #[serde(default)]
    error: Option<bool>,
    #[serde(default)]
    tools_running: Option<bool>,
    /// In milliseconds.
    #[serde(default)]
    last_conversation_at: Option<f64>,
    /// The rest: what serves it.
    #[serde(flatten)]
    more: Map<String, Value>,
}

/// What was said the last time, and when.
#[derive(Default)]
pub struct Topics(Mutex<Option<(Instant, Arc<Conversations>)>>);

impl Topics {
    /// The list. Those who ask at once are given the same one. `rows` is read
    /// only when what there was no longer holds.
    pub async fn list<E>(
        &self,
        main: Option<&str>,
        gives: bool,
        rows: impl Future<Output = Result<Vec<Row>, E>>,
    ) -> Result<Arc<Conversations>, E> {
        let mut last = self.0.lock().await;
        if let Some((at, list)) = &*last
            && at.elapsed() < HOLDS
        {
            return Ok(list.clone());
        }
        let all = Arc::new(list(main, gives, false, rows.await?).await);
        *last = Some((Instant::now(), all.clone()));
        Ok(all)
    }

    /// What there was no longer holds.
    pub async fn forget(&self) {
        *self.0.lock().await = None;
    }
}

/// The list, the last used first. Every entry is asked at once. `archived`:
/// they are those that are away, where nothing is given.
pub async fn list(
    main: Option<&str>,
    gives: bool,
    archived: bool,
    rows: Vec<Row>,
) -> Conversations {
    let gives = gives && !archived;
    let rows = rows.into_iter();
    let rows = rows.filter(|(c, _)| c.topic.is_some());
    let asked: Vec<_> = rows
        .map(|(c, said)| {
            let (id, at) = (c.id.clone(), c.status.clone());
            let how = tokio::spawn(async move {
                let said = tokio::time::timeout(WAITS, says(at.as_deref()?)).await;
                said.ok()?.filter(|now| now.conversation == id)
            });
            (c, said, how)
        })
        .collect();
    let mut sessions = Vec::with_capacity(asked.len());
    for (c, said, how) in asked {
        sessions.extend(one((main, gives), c, said, how.await.ok().flatten()));
    }
    sessions.sort_by(|a, b| {
        let last = |c: &Told| c.last_activity_at.unwrap_or(0.0);
        (last(b).total_cmp(&last(a))).then_with(|| a.id.0.cmp(&b.id.0))
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0.0, |d| d.as_secs_f64());
    Conversations {
        sessions,
        more: object(json!({"schema": SCHEMA, "truncated": false, "observed_at": now})),
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(it) => it,
        _ => Map::new(),
    }
}

/// A conversation as an app reads it.
fn one(
    (main, gives): (Option<&str>, bool),
    c: Conversation,
    said: Option<f64>,
    now: Option<Now>,
) -> Option<Told> {
    let fresh = now.is_some();
    let now = now.unwrap_or_default();
    let known = |one: &str, all: &[&str]| {
        let it = all.contains(&one).then_some(one);
        it.unwrap_or("unknown").to_owned()
    };
    let told = now.last_conversation_at.map(|ms| ms / 1000.0);
    let destination = gives.then(|| destination(&c)).flatten();
    Some(Told {
        id: Topic(c.topic?),
        title: c.name,
        last_activity_at: said.into_iter().chain(told).reduce(f64::max),
        execution: known(&now.execution, &["working", "queued", "idle"]),
        human_action_pending: now.waiting_for_human,
        waiting_count: fresh.then_some(now.queued),
        goal_state: Some(known(
            &now.goal_state,
            &["absent", "active", "paused", "complete"],
        )),
        destination,
        is_entry: main == Some(c.id.as_str()),
        runtime: fresh.then(|| runtime(&now.more)),
        more: object(json!({
            "fresh": fresh, "goal_revision": now.goal_revision, "stopped": now.stopped,
            "error": now.error, "tools_running": now.tools_running,
            "view_available": said.is_some(),
        })),
    })
}

/// What serves a conversation, and what is left of its quota.
fn runtime(more: &Map<String, Value>) -> Map<String, Value> {
    let named = ["harness", "model", "effort"]
        .into_iter()
        .filter_map(|k| Some((k.to_owned(), more.get(k)?.clone())));
    let usage = more.get("usage").and_then(Value::as_object);
    let usage = (usage.into_iter().flatten()).map(|(k, v)| (k.clone(), v.clone()));
    named.chain(usage).collect()
}

/// What an entry says. None: nobody is there, or it is not as it is known here.
async fn says(at: &str) -> Option<Now> {
    let at: std::net::SocketAddr = at.parse().ok()?;
    if !at.ip().is_loopback() {
        return None;
    }
    let to = tokio::net::TcpStream::connect(at).await.ok()?;
    let io = hyper_util::rt::TokioIo::new(to);
    let (mut ask, serves) = hyper::client::conn::http1::handshake(io).await.ok()?;
    let what = hyper::Request::get("/v1/health").header("host", at.to_string());
    let what = what.body(Empty::<Bytes>::new()).ok()?;
    let answer = async {
        let answer = ask.send_request(what).await.ok()?;
        let whole = answer.status() == hyper::StatusCode::OK;
        let body = Limited::new(answer.into_body(), MOST)
            .collect()
            .await
            .ok()?;
        whole.then(|| body.to_bytes())
    };
    // Who carries the connection ends with the last of the answer, or before it.
    let mut serves = std::pin::pin!(serves);
    let mut answer = std::pin::pin!(answer);
    let body = tokio::select! {
        biased;
        body = &mut answer => body,
        _ = &mut serves => answer.await,
    };
    let mut all: Value = serde_json::from_slice(&body?).ok()?;
    if all["ok"] != true {
        return None;
    }
    serde_json::from_value(all["topic"].take()).ok()
}

#[cfg(test)]
#[path = "../tests/unit/topics.rs"]
mod tests;
