//! # daimon-test-entry
//!
//! The test entry of core-spec §2.1: an isolated executable that connects
//! the same fake surfaces the journeys use (a fake Telegram Bot API, the web
//! client, a fake Matrix host) to the new core, with one adapter worker per
//! session. It is never wired into production.
//!
//! `daimon-test-entry <config.json>`; the config is described by [`Config`].
//! When ready it writes `{"web": "127.0.0.1:PORT"}` to `ready_file`.
//!
//! Web API (JSON):
//! - `POST /v1/conversations/{id}/messages` `{text, client_id, kind?, quoted?, audience?}`
//! - `GET /v1/conversations/{id}/messages`: the published web answers
//! - `POST /v1/conversations/{id}/control` `{op: stop|resume|pause_goal|resume_goal|set_goal|relocate|select_harness, objective?, workspace?, harness?, seed?}`
//! - `POST /v1/resolve` `{original?|delivery?, action: settled|send_again|dismissed}`
//! - `POST /v1/attention` `{conversation, kind: heartbeat|alert|inbox|mailbox, key, text}`: an attention return
//! - `POST /v1/controller` `{conversation, op}`: a controller call outside any turn
//! - `GET /v1/observe`: the engine-neutral observation view
//!
//! Telegram commands: `/stop`, `/resume`, `/pause`, `/goal OBJECTIVE`,
//! `/resolve ID settled|again|dismiss`.

#![forbid(unsafe_code)]

mod attention;
mod http;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use daimon_core::budget::{Permit, SurfaceBudget, WriteKind};
use daimon_core::contract::ControllerOp;
use daimon_core::engine::{Incoming, NewConversation};
use daimon_core::host::{Host, HostHandle, Launcher};
use daimon_core::ids::{
    ConversationId, DeliveryId, HarnessName, HumanId, OriginalId, SessionId, SystemClock, Timestamp,
};
use daimon_core::model::{
    Audience, Author, Delivery, Embodiment, InputKind, ResolveAction, ReturnAddress, Surface,
};
use daimon_core::{Core, CoreConfig, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::Sent;

/// The entry's configuration.
#[derive(Debug, Clone, Deserialize)]
struct Config {
    /// Directory for the store, the web history and the adapter state.
    dir: PathBuf,
    /// The adapter executable and profile.
    adapter: AdapterConfigFile,
    /// Adapters per harness name; a harness not listed uses `adapter`.
    #[serde(default)]
    adapters: BTreeMap<String, AdapterConfigFile>,
    /// Telegram writes (replies and drafts) per chat at most once per this
    /// many milliseconds (0: only the surface budget).
    #[serde(default)]
    telegram_pacing_ms: u64,
    /// The attention module (heartbeat, alerts, inbox, mailbox; J6).
    #[serde(default)]
    attention: Option<daimon_attention::Config>,
    /// Placeholders the adapters' helpers need (F16), given in `open`.
    #[serde(default)]
    placeholders: Vec<(String, String)>,
    /// Telegram Bot API base (`http://host:port/botTOKEN`); absent disables Telegram.
    telegram: Option<String>,
    /// Address for the web API (`127.0.0.1:0` picks a port).
    web: String,
    /// Fake Matrix host base URL; when set, sessions open only with a
    /// verified identity binding, checked asynchronously.
    matrix: Option<String>,
    /// Conversations.
    conversations: Vec<ConversationConfig>,
    /// Core tunables.
    #[serde(default)]
    core: CoreTunables,
    /// Where to write readiness.
    ready_file: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
struct AdapterConfigFile {
    program: PathBuf,
    profile: String,
    /// The adapter's own configuration (for example its native harness).
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ConversationConfig {
    id: String,
    harness: String,
    #[serde(default)]
    telegram: Option<(i64, i64)>,
    #[serde(default)]
    arbiter: bool,
    #[serde(default)]
    reachable: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(clippy::struct_field_names)] // every tunable is a duration in milliseconds
struct CoreTunables {
    turn_deadline_ms: Option<u64>,
    interrupt_grace_ms: Option<u64>,
    retry_backoff_ms: Option<u64>,
    consultation_deadline_ms: Option<u64>,
}

struct EntryLauncher {
    default: AdapterConfigFile,
    adapters: BTreeMap<String, AdapterConfigFile>,
    state_dir: PathBuf,
}

impl Launcher for EntryLauncher {
    fn command(&self, _session: &SessionId, harness: &HarnessName) -> Option<Command> {
        let a = self.adapters.get(&harness.0).unwrap_or(&self.default);
        let mut cmd = Command::new(&a.program);
        cmd.arg("--harness")
            .arg(harness.as_str())
            .arg("--profile")
            .arg(&a.profile)
            .arg("--state-dir")
            .arg(&self.state_dir)
            .args(&a.args)
            .env_clear();
        Some(cmd)
    }
}

/// A web answer as the web client reads it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct WebMessage {
    conversation: String,
    delivery: String,
    kind: String,
    text: String,
    reply_to: Option<String>,
    covers: Vec<String>,
    part: u32,
    parts: u32,
}

const HUMAN: &str = "100";

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: daimon-test-entry <config.json>");
        std::process::exit(2);
    });
    let config: Config = match std::fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("bad config: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&config) {
        eprintln!("test entry failed: {e}");
        std::process::exit(1);
    }
}

fn run(config: &Config) -> Result<(), String> {
    std::fs::create_dir_all(&config.dir).map_err(|e| e.to_string())?;
    let defaults = CoreConfig::default();
    let core_config = CoreConfig {
        turn_deadline_ms: config
            .core
            .turn_deadline_ms
            .unwrap_or(defaults.turn_deadline_ms),
        interrupt_grace_ms: config
            .core
            .interrupt_grace_ms
            .unwrap_or(defaults.interrupt_grace_ms),
        retry_backoff_ms: config
            .core
            .retry_backoff_ms
            .unwrap_or(defaults.retry_backoff_ms),
        consultation_deadline_ms: config
            .core
            .consultation_deadline_ms
            .unwrap_or(defaults.consultation_deadline_ms),
        require_binding: config.matrix.is_some(),
        adapter: daimon_core::contract::AdapterConfig {
            routes: Vec::new(),
            placeholders: config.placeholders.clone(),
        },
        ..defaults
    };
    let store = Store::open(&config.dir.join("core.sqlite")).map_err(|e| e.to_string())?;
    let mut core = Core::open(store, core_config, Timestamp::now()).map_err(|e| e.to_string())?;
    let now = Timestamp::now();
    for conv in &config.conversations {
        let id = ConversationId::new(&conv.id);
        // A harness works in its conversation's own directory (C12).
        let _ = std::fs::create_dir_all(config.dir.join("workspaces").join(&conv.id));
        match core.create_conversation(
            now,
            NewConversation {
                id: id.clone(),
                owner: "test-entry".into(),
                participants: vec![HumanId::new(HUMAN)],
                workspace: config
                    .dir
                    .join("workspaces")
                    .join(&conv.id)
                    .display()
                    .to_string(),
                embodiment: embodiment(),
                arbiter: conv.arbiter,
            },
        ) {
            Ok(()) | Err(daimon_core::CoreError::ConversationExists(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
        core.select_harness(
            now,
            &id,
            HarnessName::new(&conv.harness),
            Author::Human {
                id: HumanId::new(HUMAN),
            },
            None,
        )
        .map_err(|e| e.to_string())?;
        core.set_reachable(
            now,
            &id,
            conv.reachable.iter().map(ConversationId::new).collect(),
        )
        .map_err(|e| e.to_string())?;
    }
    let launcher = EntryLauncher {
        default: config.adapter.clone(),
        adapters: config.adapters.clone(),
        state_dir: config.dir.join("adapter"),
    };
    let mut host = Host::new(core, Box::new(launcher), Box::new(SystemClock));
    let handle = host.handle();
    let listener = TcpListener::bind(&config.web).map_err(|e| e.to_string())?;
    let web_addr = listener.local_addr().map_err(|e| e.to_string())?;
    let history = Arc::new(Mutex::new(load_history(&config.dir)));
    {
        let handle = handle.clone();
        let history = history.clone();
        let cfg = config.clone();
        std::thread::spawn(move || {
            http::serve(&listener, move |req| web(&handle, &cfg, &history, req));
        });
    }
    {
        let handle = handle.clone();
        let history = history.clone();
        let dir = config.dir.clone();
        std::thread::spawn(move || web_delivery_loop(&handle, &history, &dir));
    }
    if let Some(api) = config.telegram.clone() {
        let (h1, h2) = (handle.clone(), handle.clone());
        let cfg = config.clone();
        let api2 = api.clone();
        std::thread::spawn(move || telegram_poll(&h1, &cfg, &api));
        let homes: BTreeMap<String, (i64, i64)> = config
            .conversations
            .iter()
            .filter_map(|c| Some((c.id.clone(), c.telegram?)))
            .collect();
        let pacing = config.telegram_pacing_ms;
        std::thread::spawn(move || telegram_send(&h2, &api2, &homes, pacing));
    }
    if let Some(att) = config.attention.clone() {
        let handle = handle.clone();
        std::thread::spawn(move || attention::run(&handle, &att));
    }
    if let Some(matrix) = config.matrix.clone() {
        let handle = handle.clone();
        std::thread::spawn(move || matrix_check(&handle, &matrix));
    }
    let mut ready = std::fs::File::create(&config.ready_file).map_err(|e| e.to_string())?;
    let _ = writeln!(
        ready,
        "{}",
        json!({ "web": web_addr.to_string(), "pid": std::process::id() })
    );
    host.run(|| false).map_err(|e| e.to_string())
}

fn embodiment() -> Embodiment {
    Embodiment {
        being: "test-being".into(),
        embodiment: "test-body".into(),
    }
}

fn human() -> Author {
    Author::Human {
        id: HumanId::new(HUMAN),
    }
}

fn load_history(dir: &std::path::Path) -> Vec<WebMessage> {
    std::fs::read_to_string(dir.join("web-history.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn call<R: Send + 'static>(
    handle: &HostHandle,
    f: impl FnOnce(&mut Core, Timestamp) -> R + Send + 'static,
) -> Option<R> {
    handle.call(move |host: &mut Host| {
        let now = host.now();
        f(&mut host.core, now)
    })
}

fn receive(handle: &HostHandle, incoming: Incoming) -> Result<OriginalId, String> {
    call(handle, move |core, now| core.receive(now, incoming))
        .ok_or("host gone")?
        .map(|r| r.original)
        .map_err(|e| e.to_string())
}

fn ok(v: &Value) -> (u16, String) {
    (200, v.to_string())
}

fn bad(e: impl std::fmt::Display) -> (u16, String) {
    (400, json!({ "error": e.to_string() }).to_string())
}

fn web(
    handle: &HostHandle,
    config: &Config,
    history: &Mutex<Vec<WebMessage>>,
    req: &http::Request,
) -> (u16, String) {
    let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
    let parts: Vec<&str> = req.path.trim_start_matches('/').split('/').collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["v1", "health"]) => ok(&json!({ "ok": true })),
        ("GET", ["v1", "observe"]) => {
            match call(handle, |core, _| serde_json::to_value(core.observe())) {
                Some(Ok(v)) => ok(&v),
                _ => bad("observe failed"),
            }
        }
        ("POST", ["v1", "conversations", id, "messages"]) => {
            if !config.conversations.iter().any(|c| c.id == *id) {
                return bad("unknown conversation");
            }
            let text = body["text"].as_str().unwrap_or_default().to_string();
            let client = body["client_id"].as_str().map(str::to_string);
            let kind = match body["kind"].as_str() {
                Some("voice") => InputKind::VoiceTranscript,
                Some("file") => InputKind::File,
                Some("quoted") => InputKind::QuotedReply {
                    quoted: body["quoted"].as_str().unwrap_or_default().to_string(),
                },
                _ => InputKind::Text,
            };
            let audience =
                body["audience"]
                    .as_str()
                    .map_or(Audience::Everyone, |h| Audience::Human {
                        id: HumanId::new(h),
                    });
            let incoming = Incoming {
                conversation: ConversationId::new(*id),
                author: human(),
                surface: Surface::Web,
                kind,
                text,
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Web,
                    conversation: (*id).to_string(),
                    message: client.clone(),
                },
                audience,
                dedup: client.map(|c| format!("web:{c}")),
            };
            match receive(handle, incoming) {
                Ok(original) => ok(&json!({ "original": original })),
                Err(e) => bad(e),
            }
        }
        ("GET", ["v1", "conversations", id, "messages"]) => {
            let list: Vec<WebMessage> = history
                .lock()
                .map(|h| {
                    h.iter()
                        .filter(|m| m.conversation == *id)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            ok(&json!({ "messages": list }))
        }
        ("POST", ["v1", "conversations", id, "control"]) => {
            let id = ConversationId::new(*id);
            let op = body["op"].as_str().unwrap_or_default().to_string();
            let arg = ["objective", "workspace", "harness"]
                .iter()
                .find_map(|k| body[*k].as_str())
                .unwrap_or_default()
                .to_string();
            let seed = body["seed"].as_str().map(str::to_string);
            let r = call(handle, move |core, now| {
                if op == "select_harness" {
                    return core
                        .select_harness(now, &id, HarnessName::new(&arg), human(), seed)
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                }
                control(core, now, &id, &op, arg)
            });
            match r {
                Some(Ok(())) => ok(&json!({ "ok": true })),
                Some(Err(e)) => bad(e),
                None => bad("host gone"),
            }
        }
        ("POST", ["v1", "resolve"]) => {
            let action = match body["action"].as_str() {
                Some("send_again" | "again") => ResolveAction::SendAgain,
                Some("dismissed" | "dismiss") => ResolveAction::Dismissed,
                _ => ResolveAction::Settled,
            };
            let original = body["original"].as_str().map(OriginalId::new);
            let delivery = body["delivery"].as_str().map(DeliveryId::new);
            let r = call(handle, move |core, now| match (original, delivery) {
                (Some(o), _) => core.resolve(now, &o, action).map_err(|e| e.to_string()),
                (None, Some(d)) => core
                    .resolve_delivery(now, &d, action)
                    .map_err(|e| e.to_string()),
                _ => Err("original or delivery required".into()),
            });
            match r {
                Some(Ok(())) => ok(&json!({ "ok": true })),
                Some(Err(e)) => bad(e),
                None => bad("host gone"),
            }
        }
        ("POST", ["v1", "attention"]) => {
            let Ok(o) = serde_json::from_value::<daimon_attention::Offer>(body) else {
                return bad("bad offer");
            };
            match attention::offer(handle, o) {
                Ok(id) => ok(&json!({ "original": id })),
                Err(e) => bad(e),
            }
        }
        ("POST", ["v1", "controller"]) => {
            let conv = ConversationId::new(body["conversation"].as_str().unwrap_or_default());
            let op: Result<ControllerOp, _> = serde_json::from_value(body["op"].clone());
            let Ok(op) = op else { return bad("bad op") };
            let r = call(handle, move |core, now| {
                let token = core
                    .controller_token(&conv)
                    .ok_or_else(|| "no session".to_string())?;
                core.controller(now, &token, op).map_err(|e| e.to_string())
            });
            match r {
                Some(Ok(reply)) => ok(&serde_json::to_value(reply).unwrap_or_default()),
                Some(Err(e)) => bad(e),
                None => bad("host gone"),
            }
        }
        _ => (404, json!({ "error": "not found" }).to_string()),
    }
}

fn control(
    core: &mut Core,
    now: Timestamp,
    id: &ConversationId,
    op: &str,
    objective: String,
) -> Result<(), String> {
    match op {
        "stop" => core.stop(now, id, &human()),
        "resume" => core.resume(now, id),
        "pause_goal" | "pause" => core.pause_goal(now, id, &human()),
        "resume_goal" => core.resume_goal(now, id, human()),
        "set_goal" | "goal" => core.set_goal(now, id, objective, human()).map(|_| ()),
        "relocate" => core.relocate(now, id, objective),
        other => return Err(format!("unknown op {other}")),
    }
    .map_err(|e| e.to_string())
}

fn web_delivery_loop(handle: &HostHandle, history: &Mutex<Vec<WebMessage>>, dir: &std::path::Path) {
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let Some(pending) = call(handle, |core, _| core.pending_deliveries(Surface::Web)) else {
            return;
        };
        for d in pending {
            let id = d.id.clone();
            if call(handle, move |core, now| core.delivery_sending(now, &id)).is_none() {
                return;
            }
            let message = web_message(&d);
            let line = serde_json::to_string(&message).unwrap_or_default();
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("web-history.jsonl"))
                .and_then(|mut f| writeln!(f, "{line}"));
            if let Ok(mut h) = history.lock() {
                h.push(message);
            }
            let id = d.id.clone();
            let _ = call(handle, move |core, now| {
                if written.is_ok() {
                    core.delivery_published(now, &id, Some(id.0.clone()))
                } else {
                    core.delivery_unacknowledged(now, &id)
                }
            });
        }
    }
}

fn kind_name(d: &Delivery) -> &'static str {
    match d.kind {
        daimon_core::model::DeliveryKind::Answer => "answer",
        daimon_core::model::DeliveryKind::Progress => "progress",
        daimon_core::model::DeliveryKind::Notice => "notice",
    }
}

fn web_message(d: &Delivery) -> WebMessage {
    WebMessage {
        conversation: d.destination.conversation.clone(),
        delivery: d.id.0.clone(),
        kind: kind_name(d).into(),
        text: d.text.clone(),
        reply_to: d.destination.message.clone(),
        covers: d.covers.iter().map(|o| o.0.clone()).collect(),
        part: d.part,
        parts: d.parts,
    }
}

fn telegram_conversation(config: &Config, chat: i64, thread: i64) -> Option<String> {
    config
        .conversations
        .iter()
        .find(|c| c.telegram == Some((chat, thread)))
        .map(|c| c.id.clone())
}

fn telegram_poll(handle: &HostHandle, config: &Config, api: &str) {
    let mut offset = 0i64;
    loop {
        let body = json!({ "offset": offset, "timeout": 1 }).to_string();
        let Sent::Answered { status: 200, body } =
            http::post(&format!("{api}/getUpdates"), &body, Duration::from_secs(5))
        else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let Some(updates) = parsed["result"].as_array() else {
            continue;
        };
        for u in updates {
            let update_id = u["update_id"].as_i64().unwrap_or(0);
            offset = offset.max(update_id + 1);
            let m = &u["message"];
            let chat = m["chat"]["id"].as_i64().unwrap_or(0);
            let thread = m["message_thread_id"].as_i64().unwrap_or(0);
            let Some(conv) = telegram_conversation(config, chat, thread) else {
                continue;
            };
            let text = m["text"]
                .as_str()
                .or_else(|| m["caption"].as_str())
                .unwrap_or_default()
                .to_string();
            if let Some(command) = text.strip_prefix('/') {
                telegram_command(handle, &conv, command);
                continue;
            }
            let (kind, text) = if let Some(voice) = m.get("voice").filter(|v| !v.is_null()) {
                // The fake Bot API carries the fixture transcript of the clip
                // (the ASR of the journeys is out of scope of the core).
                (
                    InputKind::VoiceTranscript,
                    voice["transcript"].as_str().unwrap_or_default().to_string(),
                )
            } else if m.get("document").is_some_and(|d| !d.is_null()) {
                (InputKind::File, text)
            } else if let Some(quoted) = m["reply_to_message"]["text"].as_str() {
                (
                    InputKind::QuotedReply {
                        quoted: quoted.to_string(),
                    },
                    text,
                )
            } else {
                (InputKind::Text, text)
            };
            let incoming = Incoming {
                conversation: ConversationId::new(&conv),
                author: human(),
                surface: Surface::Telegram,
                kind,
                text,
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: format!("{chat}:{thread}"),
                    message: m["message_id"].as_i64().map(|i| i.to_string()),
                },
                audience: Audience::Everyone,
                dedup: Some(format!("tg:{update_id}")),
            };
            let _ = receive(handle, incoming);
        }
    }
}

fn telegram_command(handle: &HostHandle, conv: &str, command: &str) {
    let id = ConversationId::new(conv);
    let (name, arg) = command.split_once(' ').unwrap_or((command, ""));
    let name = name.to_string();
    let arg = arg.trim().to_string();
    let _ = call(handle, move |core, now| match name.as_str() {
        "resolve" => {
            let (target, action) = arg.split_once(' ').unwrap_or((arg.as_str(), "settled"));
            let action = match action {
                "again" | "send_again" => ResolveAction::SendAgain,
                "dismiss" | "dismissed" => ResolveAction::Dismissed,
                _ => ResolveAction::Settled,
            };
            if target.starts_with("d-") {
                core.resolve_delivery(now, &DeliveryId::new(target), action)
                    .map_err(|e| e.to_string())
            } else {
                core.resolve(now, &OriginalId::new(target), action)
                    .map_err(|e| e.to_string())
            }
        }
        other => control(core, now, &id, other, arg),
    });
}

fn telegram_send(
    handle: &HostHandle,
    api: &str,
    homes: &BTreeMap<String, (i64, i64)>,
    pacing_ms: u64,
) {
    let mut budget = SurfaceBudget::new(1_000, 20, 5);
    // Optional pacing per chat, as Telegram imposes on a bot (the old engine
    // writes at most once a second to a private chat, drafts included).
    let mut last: BTreeMap<String, std::time::Instant> = BTreeMap::new();
    let mut paced = move |chat: &str| {
        let now = std::time::Instant::now();
        if pacing_ms > 0
            && last
                .get(chat)
                .is_some_and(|t| now.duration_since(*t) < Duration::from_millis(pacing_ms))
        {
            return false;
        }
        last.insert(chat.to_string(), now);
        true
    };
    let mut reacted: BTreeSet<OriginalId> = BTreeSet::new();
    let mut drafted: BTreeMap<String, String> = BTreeMap::new();
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let Some(pending) = call(handle, |core, _| core.pending_deliveries(Surface::Telegram))
        else {
            return;
        };
        for d in pending {
            let chat_of = d
                .destination
                .conversation
                .split(':')
                .next()
                .unwrap_or("0")
                .to_string();
            if !paced(&chat_of) {
                continue;
            }
            if let Permit::NotBefore(_) = budget.request(Timestamp::now(), &WriteKind::Reply) {
                break;
            }
            let id = d.id.clone();
            if call(handle, move |core, now| core.delivery_sending(now, &id)).is_none() {
                return;
            }
            let (chat, thread) = d
                .destination
                .conversation
                .split_once(':')
                .unwrap_or(("0", "0"));
            let mut body = json!({
                "chat_id": chat.parse::<i64>().unwrap_or(0),
                "message_thread_id": thread.parse::<i64>().unwrap_or(0),
                "text": d.text,
                "x_delivery": d.id.0,
                "x_kind": kind_name(&d),
                "x_covers": d.covers.iter().map(|o| o.0.clone()).collect::<Vec<_>>(),
            });
            if let Some(m) = d
                .destination
                .message
                .as_ref()
                .and_then(|m| m.parse::<i64>().ok())
            {
                body["reply_parameters"] = json!({ "message_id": m });
            }
            let sent = http::post(
                &format!("{api}/sendMessage"),
                &body.to_string(),
                Duration::from_secs(5),
            );
            let id = d.id.clone();
            let _ = call(handle, move |core, now| match sent {
                Sent::Answered { status: 200, body } => {
                    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    let message = v["result"]["message_id"].as_i64().map(|m| m.to_string());
                    core.delivery_published(now, &id, message)
                }
                Sent::Answered { .. } | Sent::Refused => core.delivery_unsent(now, &id),
                Sent::Unacknowledged => core.delivery_unacknowledged(now, &id),
            });
        }
        // Projection: the latest draft of each running turn, under the budget.
        let homes = homes.clone();
        let drafts = call(handle, move |core, _| {
            let o = core.observe();
            o.turns
                .iter()
                .filter(|t| t.state == "running" && !t.progress.is_empty())
                .filter_map(|t| {
                    let first = o
                        .originals
                        .iter()
                        .find(|x| t.originals.contains(&x.id) && x.surface == Surface::Telegram)?;
                    let (chat, thread) = homes.get(first.conversation.as_str())?;
                    Some((
                        t.id.0.clone(),
                        format!("{chat}:{thread}"),
                        t.progress.last()?.clone(),
                    ))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
        for (turn, chat_thread, text) in drafts {
            if drafted.get(&turn) == Some(&text) {
                continue;
            }
            if !paced(chat_thread.split(':').next().unwrap_or("0")) {
                continue;
            }
            if budget.request(
                Timestamp::now(),
                &WriteKind::Projection {
                    key: format!("draft:{turn}"),
                },
            ) != Permit::Now
            {
                break;
            }
            let (chat, thread) = chat_thread.split_once(':').unwrap_or(("0", "0"));
            let _ = http::post(
                &format!("{api}/sendMessageDraft"),
                &json!({ "chat_id": chat.parse::<i64>().unwrap_or(0), "message_thread_id": thread.parse::<i64>().unwrap_or(0),
                         "draft_id": turn, "text": text }).to_string(),
                Duration::from_secs(2),
            );
            drafted.insert(turn, text);
        }
        // Projection: an acceptance reaction per original, under the budget.
        let accepted = call(handle, |core, _| {
            core.observe()
                .originals
                .into_iter()
                .filter(|o| o.surface == Surface::Telegram && o.receipts.incorporation.is_some())
                .map(|o| (o.id, o.dedup))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
        let mut by_key: BTreeMap<String, OriginalId> = BTreeMap::new();
        for (id, dedup) in accepted {
            if !reacted.contains(&id) {
                by_key.insert(dedup.unwrap_or_default(), id);
            }
        }
        for (_, id) in by_key {
            if budget.request(
                Timestamp::now(),
                &WriteKind::Projection { key: id.0.clone() },
            ) != Permit::Now
            {
                break;
            }
            let _ = http::post(
                &format!("{api}/setMessageReaction"),
                &json!({ "original": id.0 }).to_string(),
                Duration::from_secs(2),
            );
            reacted.insert(id);
        }
    }
}

fn matrix_check(handle: &HostHandle, base: &str) {
    let e = embodiment();
    loop {
        let url = format!(
            "{base}/body-status?being={}&embodiment={}",
            e.being, e.embodiment
        );
        if let Sent::Answered { status: 200, body } = http::get(&url, Duration::from_millis(800)) {
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            if let Some(verified) = v["verified"].as_bool() {
                let e = e.clone();
                let _ = call(handle, move |core, now| {
                    core.record_binding(now, &e, verified)
                });
            }
        }
        // A silent or slow host changes nothing: the last verified binding stands.
        std::thread::sleep(Duration::from_millis(300));
    }
}
