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
//! - `POST /v1/conversations/{id}/control` `{op: stop|resume|pause_goal|resume_goal|set_goal|relocate|select_harness|renew_session, objective?, workspace?, harness?, reason?, seed?}`
//! - `POST /v1/resolve` `{original?|delivery? with revision, action: settled|send_again|dismissed}`
//! - `POST /v1/attention` `{conversation, kind: heartbeat|alert|inbox|mailbox, key, text}`: an attention return
//! - `POST /v1/controller` `{conversation, op}`: a controller call outside any turn
//! - `GET /v1/observe`: the engine-neutral observation view
//! - `GET /v1/stats`: counters of the core's work (observation views built, store writes)
//!
//! Telegram commands: `/stop`, `/resume`, `/pause`, `/goal OBJECTIVE`,
//! `/resolve ID settled|again|dismiss` (a delivery: `ID@REVISION`).

#![forbid(unsafe_code)]

mod attention;
mod flag;
mod http;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use daimon_core::CoreError;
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
    /// many milliseconds. Omitted: 1000, the old engine's limit in a
    /// private chat (parity); 0, only the surface budget, must be set.
    #[serde(default = "parity_pacing")]
    telegram_pacing_ms: u64,
    /// Writes per chat in one burst (1, the old engine's limit, or 2: a
    /// draft never takes a final reply's write). See `ChatPace`.
    #[serde(default = "one")]
    telegram_burst: u32,
    /// Under pacing, a draft is written only once it has been the turn's
    /// latest for this long: a turn whose end follows its last draft at once
    /// (an agent's last chunk and its end together) shows its reply without
    /// a draft taking the chat's write first.
    #[serde(default = "draft_settle")]
    telegram_draft_settle_ms: u64,
    /// Project running turns' drafts to the groups of Telegram (on unless
    /// false).
    #[serde(default = "default_true")]
    telegram_drafts: bool,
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
    /// The engine flag (M4): which engine this entry runs as and the shared
    /// flag store. Without it every conversation is this core's.
    #[serde(default)]
    flag: Option<flag::FlagConfig>,
    /// The adapters' state directory, shared by two entries that hand
    /// conversations to each other (the native store is the body's).
    #[serde(default)]
    adapter_state: Option<PathBuf>,
    /// Poll the Bot API for updates (one poller per bot); when false the
    /// entry only publishes to it.
    #[serde(default = "default_true")]
    telegram_poll: bool,
}

fn parity_pacing() -> u64 {
    1_000
}

fn draft_settle() -> u64 {
    60
}

fn one() -> u32 {
    1
}

fn default_true() -> bool {
    true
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
    turn_max_ms: Option<u64>,
    interrupt_grace_ms: Option<u64>,
    retry_backoff_ms: Option<u64>,
    retry_backoff_max_ms: Option<u64>,
    consultation_deadline_ms: Option<u64>,
    wait_backoff_ms: Option<u64>,
    id_space: Option<String>,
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
        turn_max_ms: config.core.turn_max_ms.unwrap_or(defaults.turn_max_ms),
        interrupt_grace_ms: config
            .core
            .interrupt_grace_ms
            .unwrap_or(defaults.interrupt_grace_ms),
        retry_backoff_ms: config
            .core
            .retry_backoff_ms
            .unwrap_or(defaults.retry_backoff_ms),
        retry_backoff_max_ms: config
            .core
            .retry_backoff_max_ms
            .unwrap_or(defaults.retry_backoff_max_ms),
        consultation_deadline_ms: config
            .core
            .consultation_deadline_ms
            .unwrap_or(defaults.consultation_deadline_ms),
        wait_backoff_ms: config
            .core
            .wait_backoff_ms
            .unwrap_or(defaults.wait_backoff_ms),
        require_binding: config.matrix.is_some(),
        id_space: config.core.id_space.clone().unwrap_or_default(),
        adapter: daimon_core::contract::AdapterConfig {
            routes: Vec::new(),
            placeholders: config.placeholders.clone(),
            ..Default::default()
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
                owner: flag::LOCAL.into(),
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
            Some(Author::Human {
                id: HumanId::new(HUMAN),
            }),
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
        state_dir: config
            .adapter_state
            .clone()
            .unwrap_or_else(|| config.dir.join("adapter")),
    };
    let flag = match &config.flag {
        Some(f) => Some(Arc::new(flag::Flag::open(f, config)?)),
        None => None,
    };
    if let Some(f) = &flag {
        flag::install(f.clone());
    }
    let mut host = Host::new(core, Box::new(launcher), Box::new(SystemClock));
    let handle = host.handle();
    if let Some(f) = flag.clone() {
        let handle = handle.clone();
        let cfg = config.clone();
        std::thread::spawn(move || flag::run(&handle, &cfg, &f));
    }
    let listener = TcpListener::bind(&config.web).map_err(|e| e.to_string())?;
    let web_addr = listener.local_addr().map_err(|e| e.to_string())?;
    let history = Arc::new(Mutex::new(load_history(&config.dir)));
    {
        let handle = handle.clone();
        let history = history.clone();
        let cfg = config.clone();
        let flag = flag.clone();
        std::thread::spawn(move || {
            http::serve(&listener, move |req| {
                web(&handle, &cfg, flag.as_deref(), &history, req)
            });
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
        let flag = flag.clone();
        let homes: BTreeMap<String, (i64, i64)> = config
            .conversations
            .iter()
            .filter_map(|c| Some((c.id.clone(), c.telegram?)))
            .collect();
        let pacing = config.telegram_pacing_ms;
        let drafts = config.telegram_drafts;
        let burst = config.telegram_burst;
        let settle = config.telegram_draft_settle_ms;
        if config.telegram_poll {
            std::thread::spawn(move || telegram_poll(&h1, &cfg, flag.as_deref(), &api));
        }
        std::thread::spawn(move || {
            telegram_send(&h2, &api2, &homes, (pacing, burst, settle), drafts);
        });
    }
    if let Some(att) = config.attention.clone() {
        let handle = handle.clone();
        let flag = flag.clone();
        let conversations: Vec<String> =
            config.conversations.iter().map(|c| c.id.clone()).collect();
        let dir = config.dir.clone();
        std::thread::spawn(move || attention::run(&handle, &att, flag, &conversations, &dir));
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

pub(crate) fn human() -> Author {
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
    receive_core(handle, incoming).map_err(|e| e.to_string())
}

/// As [`receive`], keeping the core's error (transient or refused).
pub(crate) fn receive_core(
    handle: &HostHandle,
    incoming: Incoming,
) -> Result<OriginalId, CoreError> {
    call(handle, move |core, now| core.receive(now, incoming))
        .unwrap_or_else(|| Err(CoreError::Rejected("host gone".into())))
        .map(|r| r.original)
}

/// Runs one write of the conversation under the engine flag: directly
/// (then the admission is released), journaled for the owner with
/// `journal`, or refused with 503 when the flag cannot record anything.
fn admitted(
    flag: Option<&flag::Flag>,
    conv: &str,
    entry: flag::EntryPoint,
    kind: flag::IngressKind,
    dedup: &str,
    payload: &Value,
    here: impl FnOnce() -> (u16, String),
) -> (u16, String) {
    let Some(f) = flag else {
        return here();
    };
    let a = f.try_admit(conv, entry, kind, dedup, payload);
    match &a {
        flag::Admit::Here(_) => {
            let r = here();
            f.confirm(&a);
            r
        }
        flag::Admit::Journaled => ok(&json!({ "ok": true, "journaled": true })),
        flag::Admit::Failed(e) => (503, json!({ "error": e }).to_string()),
    }
}

/// A client id for a web message sent without one: unique in this entry.
fn generated_client_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("entry-{}-{}-{n}", std::process::id(), Timestamp::now().0)
}

/// Releases a direct admission when dropped (every path out of a route).
struct Release<'a>(Option<&'a flag::Flag>, Option<flag::Admit>);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        if let (Some(f), Some(a)) = (self.0, &self.1) {
            f.confirm(a);
        }
    }
}

/// The conversation an original or a delivery belongs to.
fn conversation_of(
    handle: &HostHandle,
    original: Option<&OriginalId>,
    delivery: Option<&DeliveryId>,
) -> Option<String> {
    let (original, delivery) = (original.cloned(), delivery.cloned());
    call(handle, move |core, _| {
        core.conversation_of(original.as_ref(), delivery.as_ref())
            .map(|c| c.as_str().to_string())
    })
    .flatten()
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
    flag: Option<&flag::Flag>,
    history: &Mutex<Vec<WebMessage>>,
    req: &http::Request,
) -> (u16, String) {
    let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
    let parts: Vec<&str> = req.path.trim_start_matches('/').split('/').collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["v1", "health"]) => ok(&json!({ "ok": true })),
        // Counters of the core's work (the latency benchmark).
        ("GET", ["v1", "stats"]) => {
            match call(handle, |core, _| serde_json::to_value(core.stats())) {
                Some(Ok(v)) => ok(&v),
                _ => bad("stats failed"),
            }
        }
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
            // Every web original has a stable identity from its admission:
            // the client's id, or one given here and kept in the body, so
            // the journal and the original carry the same key (R3 finds it).
            let mut body = body;
            if body["client_id"].as_str().is_none_or(str::is_empty) {
                body["client_id"] = json!(generated_client_id());
            }
            let incoming = web_incoming(id, &body);
            let mut admitted = flag::Admit::Here(None);
            if let Some(f) = flag {
                let dedup = incoming.dedup.clone().unwrap_or_else(|| f.unique("web"));
                admitted = f.try_admit(
                    id,
                    flag::EntryPoint::Web,
                    flag::IngressKind::Human,
                    &dedup,
                    &body,
                );
                match &admitted {
                    flag::Admit::Here(_) => {}
                    flag::Admit::Journaled => {
                        return ok(&json!({ "original": null, "journaled": true }));
                    }
                    // Nothing was recorded: the client must send it again.
                    flag::Admit::Failed(e) => return (503, json!({ "error": e }).to_string()),
                }
            }
            let received = receive(handle, incoming);
            if let Some(f) = flag {
                f.confirm(&admitted);
            }
            match received {
                Ok(original) => ok(&json!({ "original": original })),
                Err(e) => bad(e),
            }
        }
        ("POST", ["v1", "conversations", id, "returns"]) => {
            // A return owed to the conversation from outside this core (a
            // session request's result, a consultation answered on the
            // other engine): the session-request entry point.
            let dedup = body["dedup"].as_str().unwrap_or_default().to_string();
            let mut admitted = flag::Admit::Here(None);
            if let Some(f) = flag {
                admitted = f.try_admit(
                    id,
                    flag::EntryPoint::SessionRequest,
                    flag::IngressKind::Return,
                    &dedup,
                    &body,
                );
                match &admitted {
                    flag::Admit::Here(_) => {}
                    flag::Admit::Journaled => {
                        return ok(&json!({ "original": null, "journaled": true }));
                    }
                    flag::Admit::Failed(e) => return (503, json!({ "error": e }).to_string()),
                }
            }
            let applied = flag::apply_return(handle, id, &body);
            if let Some(f) = flag {
                f.confirm(&admitted);
            }
            match applied {
                Ok(original) => ok(&json!({ "original": original })),
                Err(e) => bad(e),
            }
        }
        ("POST", ["v1", "handover", op]) => flag::handover(handle, op, &body),
        ("GET", ["v1", "handover", op, conv]) => {
            flag::handover(handle, op, &json!({ "conversation": conv }))
        }
        ("GET", ["v1", "conversations", id, "messages"]) => {
            let mut list: Vec<WebMessage> = history
                .lock()
                .map(|h| {
                    h.iter()
                        .filter(|m| m.conversation == *id)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            // What was told while the turn ran became (part of) the answer
            // at its end (#1687): the client reads it as it is now.
            if list.iter().any(|m| m.kind == "progress") {
                let now = call(handle, |core, _| core.observe().deliveries).unwrap_or_default();
                for m in list.iter_mut().filter(|m| m.kind == "progress") {
                    if let Some(d) = now.iter().find(|d| d.id.0 == m.delivery) {
                        *m = web_message(d);
                    }
                }
            }
            ok(&json!({ "messages": list }))
        }
        ("POST", ["v1", "conversations", id, "control"]) => {
            let (op, arg, seed) = control_request(&body);
            let stop = op == "stop";
            let mut admitted = flag::Admit::Here(None);
            if let Some(f) = flag {
                let dedup = f.unique("control");
                admitted = if stop {
                    f.stop_first(id, flag::EntryPoint::Web, &dedup, &body)
                } else {
                    f.try_admit(
                        id,
                        flag::EntryPoint::Web,
                        flag::IngressKind::Control,
                        &dedup,
                        &body,
                    )
                };
                match &admitted {
                    flag::Admit::Here(_) => {}
                    flag::Admit::Journaled => return ok(&json!({ "ok": true, "journaled": true })),
                    // Nothing was recorded: not received, the client sends it again.
                    flag::Admit::Failed(e) => return (503, json!({ "error": e }).to_string()),
                }
            }
            let id = ConversationId::new(*id);
            let r = handle.call(move |host: &mut Host| {
                end_before(host, &id, &op, &arg)?;
                let now = host.now();
                control_core(&mut host.core, now, &id, &op, arg, seed)
            });
            let r = r.map(|r| r.map_err(|e| e.to_string()));
            if let Some(f) = flag {
                f.confirm(&admitted);
            }
            match r {
                Some(Ok(())) => ok(&json!({ "ok": true })),
                Some(Err(e)) => bad(e),
                None => bad("host gone"),
            }
        }
        ("POST", ["v1", "resolve"]) => {
            let original = body["original"].as_str().map(OriginalId::new);
            let delivery = body["delivery"].as_str().map(DeliveryId::new);
            let target = original.as_ref().map(|o| o.0.clone()).or_else(|| {
                // Of a delivery, the attempt that was looked at.
                let revision = body["revision"].as_str().unwrap_or_default();
                delivery.as_ref().map(|d| format!("{}@{revision}", d.0))
            });
            let Some(target) = target else {
                return bad("original or delivery required");
            };
            let Some(conv) = conversation_of(handle, original.as_ref(), delivery.as_ref()) else {
                return bad("unknown original or delivery");
            };
            let action = body["action"].as_str().unwrap_or("settled").to_string();
            // A resolve is a control of its conversation: the same
            // implementation directly and from the journal.
            let control = json!({ "op": "resolve", "target": target, "action": action });
            let dedup = flag.map(|f| f.unique("resolve")).unwrap_or_default();
            admitted(
                flag,
                &conv,
                flag::EntryPoint::Web,
                flag::IngressKind::Control,
                &dedup,
                &control,
                || {
                    let id = ConversationId::new(&conv);
                    let (op, arg, seed) = control_request(&control);
                    match handle.call(move |host: &mut Host| {
                        end_before(host, &id, &op, &arg)?;
                        let now = host.now();
                        control_core(&mut host.core, now, &id, &op, arg, seed)
                    }) {
                        Some(Ok(())) => ok(&json!({ "ok": true })),
                        Some(Err(e)) => bad(e),
                        None => bad("host gone"),
                    }
                },
            )
        }
        ("POST", ["v1", "attention"]) => {
            let Ok(o) = serde_json::from_value::<daimon_attention::Offer>(body.clone()) else {
                return bad("bad offer");
            };
            // An attention producer's return goes through the engine flag
            // like any return: journaled for the owner during a handover.
            let conv = o.conversation.clone();
            // The module's own identity of the item: kind and producer key
            // (an alert and a mailbox item may share a producer key).
            let dedup = format!("attention:{}:{}", o.kind.name(), o.key);
            let payload = json!({ "attention": body });
            admitted(
                flag,
                &conv,
                flag::EntryPoint::Alert,
                flag::IngressKind::Return,
                &dedup,
                &payload,
                || match attention::offer(handle, o) {
                    Ok(id) => ok(&json!({ "original": id })),
                    Err(e) => bad(e),
                },
            )
        }
        ("POST", ["v1", "controller"]) => {
            let conv = ConversationId::new(body["conversation"].as_str().unwrap_or_default());
            // A controller call is answered now and cannot wait in the
            // journal: it runs only under a direct admission (this engine
            // owns the conversation, no handover is in progress).
            let admission = flag.map(|f| f.try_direct(conv.as_str()));
            match &admission {
                None | Some(flag::Admit::Here(_)) => {}
                Some(flag::Admit::Journaled) => {
                    return (
                        409,
                        json!({ "error": "the conversation is owned by the other engine or moving" }).to_string(),
                    );
                }
                Some(flag::Admit::Failed(e)) => return (503, json!({ "error": e }).to_string()),
            }
            let _release = Release(flag, admission.clone());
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

/// The original a web client's message makes.
fn web_incoming(id: &str, body: &Value) -> Incoming {
    // The old engine journals its request under "submit" with the canonical
    // fields beside it; either form gives the same original.
    let submit: Value = body["submit"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    let body = if body["text"].is_null() && !submit.is_null() {
        &json!({ "text": submit["text"], "client_id": body["client_id"].as_str().or(submit["id"].as_str()), "audience": body["audience"] })
    } else {
        body
    };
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
    let audience = body["audience"]
        .as_str()
        .map_or(Audience::Everyone, |h| Audience::Human {
            id: HumanId::new(h),
        });
    Incoming {
        conversation: ConversationId::new(id),
        author: human(),
        surface: Surface::Web,
        kind,
        text,
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Web,
            conversation: id.to_string(),
            message: client.clone(),
        },
        audience,
        dedup: client.map(|c| format!("web:{c}")),
        envelope: None,
        wake: daimon_core::model::WakeClass::Evidence,
    }
}

/// A control whose sender gets no answer (Telegram, the journal): a resume that
/// is refused is told in the conversation.
pub(crate) fn unanswered_control(
    core: &mut Core,
    now: Timestamp,
    id: &ConversationId,
    op: &str,
    arg: String,
    seed: Option<String>,
) -> Result<(), CoreError> {
    if op == "resume" {
        // The test entry is an operator: no human is named for its resume.
        return crate::flag::stop_settling(id)
            .and_then(|()| core.resume_or_tell(now, id, daimon_core::model::Author::Core));
    }
    control_core(core, now, id, op, arg, seed)
}

/// Before a control that changes the session (a renewal): its previous
/// worker is ended and seen to end, as `Host::renew_session` does, so the
/// core never opens the new session beside it. A change the core would
/// refuse anyway is left to it (it says why); nothing is ended for it.
/// Test hook (journeys): while the file `DAIMON_TEST_END_UNOBSERVED` names
/// exists, it is removed, the host waits only briefly for that end, and
/// fails as many reaping attempts as the file says, as a failed `wait`
/// would: that end is not observed now (later attempts reap it).
pub(crate) fn end_before(
    host: &mut Host,
    id: &ConversationId,
    op: &str,
    arg: &str,
) -> Result<(), CoreError> {
    if op == "renew_session"
        && let Ok(previous) = host.core.check_renew(id, arg)
    {
        if let Some(marker) = std::env::var_os("DAIMON_TEST_END_UNOBSERVED")
            && let Ok(n) = std::fs::read_to_string(&marker)
        {
            let _ = std::fs::remove_file(&marker);
            host.set_switch_end_wait(Duration::from_millis(200));
            host.inject_wait_failures(n.trim().parse().unwrap_or(1));
        }
        host.end_previous(&previous, "renewed")?;
    }
    Ok(())
}

/// One implementation of a conversation control, for a request accepted
/// directly and for one taken from the ingress journal.
pub(crate) fn control_core(
    core: &mut Core,
    now: Timestamp,
    id: &ConversationId,
    op: &str,
    arg: String,
    seed: Option<String>,
) -> Result<(), CoreError> {
    match op {
        // Its intent and the withdrawal of its requests first (review r11,
        // crosscheck 6); a resume never overtakes a stop still settling.
        "stop" => crate::flag::stop_conversation(core, now, id),
        "resume" => crate::flag::stop_settling(id).and_then(|()| core.resume(now, id)),
        "pause_goal" | "pause" => core.pause_goal(now, id, &human()),
        "resume_goal" => core.resume_goal(now, id, human()),
        "set_goal" | "goal" => core.set_goal(now, id, arg, human()).map(|_| ()),
        "relocate" => core.relocate(now, id, arg),
        "select_harness" => core
            .select_harness(now, id, HarnessName::new(&arg), Some(human()), seed)
            .map(|_| ()),
        "renew_session" => core.renew_session(now, id, human(), arg, seed).map(|_| ()),
        "resolve" => telegram_command_core(core, now, id, &format!("resolve {arg}")),
        other => Err(CoreError::Rejected(format!("unknown op {other}"))),
    }
}

/// A web control request's operation, argument and seed.
pub(crate) fn control_request(body: &Value) -> (String, String, Option<String>) {
    let op = body["op"].as_str().unwrap_or_default().to_string();
    if op == "resolve" {
        let arg = format!(
            "{} {}",
            body["target"].as_str().unwrap_or_default(),
            body["action"].as_str().unwrap_or("settled")
        );
        return (op, arg, None);
    }
    let arg = ["objective", "workspace", "harness", "reason"]
        .iter()
        .find_map(|k| body[*k].as_str())
        .unwrap_or_default()
        .to_string();
    (op, arg, body["seed"].as_str().map(str::to_string))
}

fn web_delivery_loop(handle: &HostHandle, history: &Mutex<Vec<WebMessage>>, dir: &std::path::Path) {
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let Some(pending) = call(handle, |core, _| core.pending_deliveries(Surface::Web)) else {
            return;
        };
        for d in pending {
            let id = d.id.clone();
            match call(handle, move |core, now| core.delivery_sending(now, &id)) {
                Some(Ok(())) => {}
                Some(Err(_)) => continue,
                None => return,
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
        daimon_core::model::DeliveryKind::File => "file",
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

/// One Telegram update as the entry understands it.
pub(crate) enum TelegramItem {
    /// A slash command for the conversation.
    Command(String),
    /// An original.
    Original(Box<Incoming>),
}

/// Parses one Bot API update into its conversation and item.
pub(crate) fn telegram_item(config: &Config, u: &Value) -> Option<(String, TelegramItem)> {
    let update_id = u["update_id"].as_i64().unwrap_or(0);
    let m = &u["message"];
    let chat = m["chat"]["id"].as_i64().unwrap_or(0);
    let thread = m["message_thread_id"].as_i64().unwrap_or(0);
    let conv = telegram_conversation(config, chat, thread)?;
    let text = m["text"]
        .as_str()
        .or_else(|| m["caption"].as_str())
        .unwrap_or_default()
        .to_string();
    if let Some(command) = text.strip_prefix('/') {
        return Some((conv, TelegramItem::Command(command.to_string())));
    }
    let (kind, text) = if let Some(voice) = m.get("voice").filter(|v| !v.is_null()) {
        // The fake Bot API carries the fixture transcript of the clip
        // (the ASR of the journeys is out of scope of the core).
        (
            InputKind::VoiceTranscript,
            voice["transcript"].as_str().unwrap_or_default().to_string(),
        )
    } else if m.get("document").is_some_and(|d| !d.is_null())
        || m["photo"].as_array().is_some_and(|p| !p.is_empty())
    {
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
        // The update as received: chat type, forum topic, file references
        // (crosscheck 7f), so a move back hands the original over whole.
        envelope: Some(daimon_core::model::SurfaceEnvelope::telegram(u)),
        wake: daimon_core::model::WakeClass::Evidence,
    };
    Some((conv, TelegramItem::Original(Box::new(incoming))))
}

/// Gives a Telegram item to this core.
fn telegram_poll(handle: &HostHandle, config: &Config, flag: Option<&flag::Flag>, api: &str) {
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
            let Some((conv, item)) = telegram_item(config, u) else {
                offset = offset.max(update_id + 1);
                continue;
            };
            // Every entry point resolves the owner from the engine flag.
            let admitted = match (&item, flag) {
                (_, None) => flag::Admit::Here(None),
                (TelegramItem::Command(c), Some(f)) if c.split(' ').next() == Some("stop") => f
                    .stop_first(
                        &conv,
                        flag::EntryPoint::Telegram,
                        &format!("tg:{update_id}"),
                        u,
                    ),
                (item, Some(f)) => f.try_admit(
                    &conv,
                    flag::EntryPoint::Telegram,
                    if matches!(item, TelegramItem::Command(_)) {
                        flag::IngressKind::Control
                    } else {
                        flag::IngressKind::Human
                    },
                    &format!("tg:{update_id}"),
                    u,
                ),
            };
            match &admitted {
                flag::Admit::Here(_) => {
                    let applied =
                        telegram_item_applied(handle, &conv, item, format!("tg:{update_id}"));
                    if let Some(f) = flag {
                        f.confirm(&admitted);
                    }
                    match applied {
                        Ok(()) => {}
                        // Not durable here: the offset stays before this
                        // update, and Telegram delivers it again.
                        Err(e) if transient(&e) => {
                            eprintln!("telegram: update {update_id} not applied yet: {e}");
                            std::thread::sleep(Duration::from_millis(200));
                            break;
                        }
                        Err(e) => eprintln!("telegram: update {update_id} refused: {e}"),
                    }
                }
                flag::Admit::Journaled => {}
                // Not kept anywhere: the offset stays before this update, so
                // Telegram delivers it again (and the ones after it).
                flag::Admit::Failed(e) => {
                    eprintln!("engine flag: Telegram update {update_id} not admitted: {e}");
                    std::thread::sleep(Duration::from_millis(200));
                    break;
                }
            }
            offset = offset.max(update_id + 1);
        }
    }
}

/// A Telegram command, as one core operation.
pub(crate) fn telegram_command_core(
    core: &mut Core,
    now: Timestamp,
    id: &ConversationId,
    command: &str,
) -> Result<(), CoreError> {
    let (name, arg) = command.split_once(' ').unwrap_or((command, ""));
    let arg = arg.trim().to_string();
    match name {
        "resolve" => {
            let (target, action) = arg.split_once(' ').unwrap_or((arg.as_str(), "settled"));
            let action = match action {
                "again" | "send_again" => ResolveAction::SendAgain,
                "dismiss" | "dismissed" => ResolveAction::Dismissed,
                _ => ResolveAction::Settled,
            };
            if target.starts_with("d-") {
                let by = Author::Module {
                    name: "test-entry".into(),
                };
                let (id, attempt) = target.split_once('@').unwrap_or((target, ""));
                let id = DeliveryId::new(id);
                core.resolve_delivery(now, (&id, attempt), action, by, arg.clone())
            } else {
                core.resolve(now, &OriginalId::new(target), action)
            }
        }
        other => unanswered_control(core, now, id, other, arg, None),
    }
}

/// A store that could not write now: the item is kept and tried again.
pub(crate) fn transient(e: &CoreError) -> bool {
    matches!(e, CoreError::Store(_) | CoreError::Io(_))
}

/// Applies one Telegram item in one core operation: an original under its
/// update's dedup key, a command with its effect recorded under `key`
/// (applied once, also when delivered again after a crash).
pub(crate) fn telegram_item_applied(
    handle: &HostHandle,
    conv: &str,
    item: TelegramItem,
    key: String,
) -> Result<(), CoreError> {
    let id = ConversationId::new(conv);
    // Test hook (journeys): each update's first application fails, as a
    // store write would, after its admission.
    let fail = std::env::var_os("DAIMON_TEST_FAIL_FIRST_TELEGRAM")
        .map(|d| std::path::PathBuf::from(d).join(key.replace(':', "_")))
        .filter(|m| !m.exists());
    call(handle, move |core, now| {
        if let Some(marker) = fail {
            let _ = std::fs::write(marker, b"failed once");
            core.inject_commit_failures(1);
        }
        match item {
            TelegramItem::Command(command) => core
                .apply_once(now, &key, |core, now| {
                    telegram_command_core(core, now, &id, &command)
                })
                .map(|_| ()),
            TelegramItem::Original(incoming) => core.receive(now, *incoming).map(|_| ()),
        }
    })
    .unwrap_or_else(|| Err(CoreError::Rejected("host gone".into())))
}

/// Telegram writes per chat (cross-check a3): replies and drafts in
/// separate queues under one per-chat allowance, a bucket of `burst`
/// writes refilled at one per `pacing_ms`. A reply needs one write; a
/// draft needs a full bucket (and spends one). With `burst` 1 (the
/// default) that is the old engine's limit, one write per chat per
/// `pacing_ms`, with replies before drafts in each pass; with 2, a draft
/// never takes the last write a final reply could use, at the price of a
/// burst of two writes. A 429 stops every writer of the account (the shared
/// [`SurfaceBudget`], F15), not one chat.
struct ChatPace {
    pacing_ms: u64,
    capacity: f64,
    chats: BTreeMap<String, (f64, std::time::Instant)>,
    /// The soonest a write held back now could be taken.
    soonest: Option<Duration>,
}

/// What a write is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Reply,
    Draft,
}

impl ChatPace {
    fn new(pacing_ms: u64, burst: u32) -> Self {
        Self {
            pacing_ms,
            capacity: f64::from(burst.clamp(1, 2)),
            chats: BTreeMap::new(),
            soonest: None,
        }
    }

    fn hold(&mut self, wait: Duration) -> bool {
        self.soonest = Some(self.soonest.map_or(wait, |s| s.min(wait)));
        false
    }

    /// Takes a write for `chat` now if its lane may; false leaves it queued.
    fn take(&mut self, chat: &str, lane: Lane, now: std::time::Instant) -> bool {
        if self.pacing_ms == 0 {
            return true;
        }
        let capacity = self.capacity;
        let entry = self
            .chats
            .entry(chat.to_string())
            .or_insert((capacity, now));
        #[allow(clippy::cast_precision_loss)]
        let refill = now.duration_since(entry.1).as_millis() as f64 / self.pacing_ms as f64;
        entry.0 = (entry.0 + refill).min(capacity);
        entry.1 = now;
        let need = match lane {
            Lane::Reply => 1.0,
            Lane::Draft => capacity,
        };
        if entry.0 + 1e-9 < need {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let wait = ((need - entry.0) * self.pacing_ms as f64).ceil() as u64;
            return self.hold(Duration::from_millis(wait.max(1)));
        }
        entry.0 -= 1.0;
        true
    }

    /// Gives back a write taken for a chat that was not made.
    fn refund(&mut self, chat: &str) {
        if let Some(entry) = self.chats.get_mut(chat) {
            entry.0 = (entry.0 + 1.0).min(self.capacity);
        }
    }

    /// When to try the writes held back in this pass again (and forget it).
    fn next_try(&mut self) -> Duration {
        self.soonest
            .take()
            .unwrap_or(Duration::from_millis(50))
            .clamp(Duration::from_millis(1), Duration::from_secs(1))
    }
}

/// The `retry_after` of a Bot API 429 answer.
fn retry_after(sent: &Sent) -> Option<u64> {
    let Sent::Answered { status: 429, body } = sent else {
        return None;
    };
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    Some(v["parameters"]["retry_after"].as_u64().unwrap_or(1))
}

/// The account is rate limited now: hold every writer until it lifts.
fn limited(budget: &SurfaceBudget, pace: &mut ChatPace) -> bool {
    let now = Timestamp::now();
    match budget.blocked(now) {
        Some(until) => !pace.hold(Duration::from_millis(until.0.saturating_sub(now.0).max(1))),
        None => false,
    }
}

/// A 429 from any writer stops them all (F15).
fn rate_limited(budget: &mut SurfaceBudget, sent: &Sent) -> bool {
    match retry_after(sent) {
        Some(seconds) => {
            budget.rate_limited(Timestamp::now().plus(seconds.max(1) * 1_000));
            true
        }
        None => false,
    }
}

#[allow(clippy::too_many_lines)]
fn telegram_send(
    handle: &HostHandle,
    api: &str,
    homes: &BTreeMap<String, (i64, i64)>,
    (pacing_ms, burst, settle_ms): (u64, u32, u64),
    with_drafts: bool,
) {
    let mut budget = SurfaceBudget::new(1_000, 20, 5);
    let mut pace = ChatPace::new(pacing_ms, burst);
    // Woken by every core change (a6); the timeout only retries writes the
    // per-chat allowance or a rate limit held back.
    let Some((wake, mut cursor)) = call(handle, |core, _| {
        (core.wake(), core.store().outbox_bounds().map_or(0, |b| b.1))
    }) else {
        return;
    };
    // Reactions owed when the entry starts: originals still in progress
    // that the harness already took (the history needs none).
    let mut owed: Vec<(OriginalId, Option<String>)> = call(handle, |core, _| {
        core.incorporated_in_progress(Surface::Telegram)
    })
    .unwrap_or_default();
    let mut reacted: BTreeSet<OriginalId> = BTreeSet::new();
    let mut reacted_order: std::collections::VecDeque<OriginalId> =
        std::collections::VecDeque::new();
    let mut drafted: BTreeMap<String, String> = BTreeMap::new();
    // The latest draft of each turn and since when it is the latest.
    let mut latest: BTreeMap<String, (String, std::time::Instant)> = BTreeMap::new();
    // Drafts whose write failed for a passing cause: not before, and the
    // next wait (doubling up to 30 s).
    let mut backoff: BTreeMap<String, (std::time::Instant, Duration)> = BTreeMap::new();
    let settle = Duration::from_millis(if pacing_ms > 0 { settle_ms } else { 0 });
    let mut seen = wake.seen();
    loop {
        let pending = call(handle, |core, _| core.pending_deliveries(Surface::Telegram));
        let Some(pending) = pending else {
            return;
        };
        // Replies first, so when a rate limit lifts the final reply goes
        // before any projection.
        let mut held = limited(&budget, &mut pace);
        for d in pending {
            if held && budget.blocked(Timestamp::now()).is_some() {
                break;
            }
            let chat_of = d
                .destination
                .conversation
                .split(':')
                .next()
                .unwrap_or("0")
                .to_string();
            if !pace.take(&chat_of, Lane::Reply, std::time::Instant::now()) {
                held = true;
                continue;
            }
            if let Permit::NotBefore(_) = budget.request(Timestamp::now(), &WriteKind::Reply) {
                pace.refund(&chat_of);
                held = true;
                break;
            }
            let id = d.id.clone();
            match call(handle, move |core, now| core.delivery_sending(now, &id)) {
                Some(Ok(())) => {}
                Some(Err(_)) => continue,
                None => return,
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
            held |= rate_limited(&mut budget, &sent);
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
        // Projection: the latest draft of each running turn (stale drafts
        // are replaced, a finished turn's are dropped); a draft not
        // accepted stays owed while it is the latest.
        let homes = homes.clone();
        let drafts = if with_drafts {
            call(handle, move |core, _| {
                core.drafts(Surface::Telegram)
                    .into_iter()
                    .filter_map(|d| {
                        // Not in a private chat: there a message for another
                        // topic would land on it (#1601).
                        let (chat, thread) = homes
                            .get(d.conversation.as_str())
                            .filter(|(chat, _)| *chat < 0)?;
                        Some((d.turn.0, format!("{chat}:{thread}"), d.text))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        drafted.retain(|turn, _| drafts.iter().any(|(t, _, _)| t == turn));
        latest.retain(|turn, _| drafts.iter().any(|(t, _, _)| t == turn));
        backoff.retain(|turn, _| drafts.iter().any(|(t, _, _)| t == turn));
        for (turn, chat_thread, text) in drafts {
            if drafted.get(&turn) == Some(&text) {
                continue;
            }
            let since = match latest.get(&turn) {
                Some((t, at)) if *t == text => *at,
                _ => {
                    let now = std::time::Instant::now();
                    latest.insert(turn.clone(), (text.clone(), now));
                    now
                }
            };
            if let Some(left) = settle.checked_sub(since.elapsed()).filter(|l| !l.is_zero()) {
                pace.hold(left);
                held = true;
                continue;
            }
            if let Some((until, _)) = backoff.get(&turn)
                && let Some(left) = until.checked_duration_since(std::time::Instant::now())
            {
                pace.hold(left);
                held = true;
                continue;
            }
            if limited(&budget, &mut pace) {
                held = true;
                break;
            }
            let chat_of = chat_thread.split(':').next().unwrap_or("0").to_string();
            if !pace.take(&chat_of, Lane::Draft, std::time::Instant::now()) {
                held = true;
                continue;
            }
            if budget.request(
                Timestamp::now(),
                &WriteKind::Projection {
                    key: format!("draft:{turn}"),
                },
            ) != Permit::Now
            {
                pace.refund(&chat_of);
                held = true;
                break;
            }
            let (chat, thread) = chat_thread.split_once(':').unwrap_or(("0", "0"));
            let sent = http::post(
                &format!("{api}/sendMessageDraft"),
                &json!({ "chat_id": chat.parse::<i64>().unwrap_or(0), "message_thread_id": thread.parse::<i64>().unwrap_or(0),
                         "draft_id": turn, "text": text }).to_string(),
                Duration::from_secs(2),
            );
            held |= rate_limited(&mut budget, &sent);
            match sent {
                // Written; or refused for good (400, 403): this version of
                // the draft is retired, a later one is tried.
                Sent::Answered {
                    status: 200 | 400 | 403,
                    ..
                } => {
                    backoff.remove(&turn);
                    drafted.insert(turn, text);
                }
                // The rate limit holds every writer (above).
                Sent::Answered { status: 429, .. } => {}
                // A passing failure: tried again after a growing wait.
                _ => {
                    let step = backoff.get(&turn).map_or(Duration::from_secs(1), |(_, s)| {
                        (*s * 2).min(Duration::from_secs(30))
                    });
                    backoff.insert(turn, (std::time::Instant::now() + step, step));
                    held = true;
                }
            }
        }
        // Projection: an acceptance reaction per original, found from the
        // outbox after the cursor and recovered by id (a1); if the outbox
        // was compacted past the cursor, from the originals in progress.
        let after = cursor;
        let found = call(handle, move |core, _| {
            let (first, last) = core.store().outbox_bounds().unwrap_or((0, 0));
            if first > after + 1 {
                return (last, core.incorporated_in_progress(Surface::Telegram));
            }
            let events = core.store().events_after(after, 1_000).unwrap_or_default();
            let next = events.last().map_or(after, |(seq, _)| *seq);
            let ids: Vec<OriginalId> = events
                .into_iter()
                .filter_map(|(_, e)| match e.kind {
                    daimon_core::events::EventKind::PhaseChanged { original, .. }
                    | daimon_core::events::EventKind::OriginalReceived { original, .. } => {
                        Some(original)
                    }
                    _ => None,
                })
                .collect();
            (next, core.incorporated(&ids, Surface::Telegram))
        });
        if let Some((next, found)) = found {
            cursor = next;
            owed.extend(found);
        }
        let mut by_key: BTreeMap<String, OriginalId> = BTreeMap::new();
        for (id, dedup) in owed.drain(..) {
            if !reacted.contains(&id) {
                by_key.insert(dedup.unwrap_or_default(), id);
            }
        }
        let mut keys = by_key.into_iter();
        for (key, id) in keys.by_ref() {
            if limited(&budget, &mut pace)
                || budget.request(
                    Timestamp::now(),
                    &WriteKind::Projection { key: id.0.clone() },
                ) != Permit::Now
            {
                owed.push((id, Some(key)));
                held = true;
                break;
            }
            let sent = http::post(
                &format!("{api}/setMessageReaction"),
                &json!({ "original": id.0 }).to_string(),
                Duration::from_secs(2),
            );
            held |= rate_limited(&mut budget, &sent);
            match sent {
                Sent::Answered { status: 200, .. } => {
                    reacted.insert(id.clone());
                    reacted_order.push_back(id);
                    if reacted_order.len() > 4_096
                        && let Some(old) = reacted_order.pop_front()
                    {
                        reacted.remove(&old);
                    }
                }
                // Not taken now (a rate limit, no answer): still owed.
                Sent::Answered { status: 429, .. } | Sent::Refused | Sent::Unacknowledged => {
                    owed.push((id, Some(key)));
                    held = true;
                }
                // Refused for good: obsolete.
                Sent::Answered { .. } => {}
            }
        }
        owed.extend(keys.map(|(k, id)| (id, Some(k))));
        // Wait for the next change; a write held back is tried again soon.
        let timeout = if held {
            pace.next_try()
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, timeout);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// J17: a draft takes one write of its chat, refused or not, and the
    /// reply gets the next: it waits what is left of the interval, no more.
    #[test]
    fn a_reply_waits_one_interval_after_a_draft() {
        let start = std::time::Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut pace = ChatPace::new(1_000, 1);
        assert!(pace.take("a", Lane::Draft, at(0)));
        assert!(!pace.take("a", Lane::Reply, at(400)));
        assert_eq!(pace.next_try(), Duration::from_millis(600));
        assert!(pace.take("b", Lane::Reply, at(400)), "another chat");
        assert!(!pace.take("a", Lane::Reply, at(999)));
        assert!(pace.take("a", Lane::Reply, at(1_000)));
        assert!(!pace.take("a", Lane::Draft, at(1_999)));
    }
}
