//! # daimon-entry
//!
//! The production entry of the new core (docs/core-rewrite-entry.md). It
//! serves exactly the conversations the engine flag names `new`, today one:
//! #Rewrite. The old engine stays the only Telegram poller and the only
//! DaimonApp backend; because the flag's owner record names the new core
//! from the conversation's creation, every entry point of the old engine
//! journals the conversation's ingress instead of serving it. This entry:
//!
//! - takes those items from the flag journal (claim, apply once, ack; after
//!   a crash what it reserved and did not confirm is applied again);
//! - answers on the conversation's Telegram home through a loopback Bot API
//!   relay that holds the token;
//! - takes session requests from old-engine conversations at a local door
//!   (or, with `cross_engine`, from the journal), executes them and returns
//!   their results as ledger events, and sends its own consultations of
//!   old-engine conversations as ledger obligations (the old engine answers
//!   them as events);
//! - refuses to start unless the flag names it the owner: one writer.
//!
//! There is no handover, no way back and no direct ingress: moving a
//! conversation back is not a path this entry offers (Nicolás, 2026-12-13).
//!
//! `daimon-entry <config.json>`; see [`Config`]. When ready it writes
//! `{"status": "127.0.0.1:PORT", "pid": N}` to `ready_file`.
//! Status (loopback): `GET /v1/health`, `GET /v1/observe`.

#![forbid(unsafe_code)]

mod door;
mod http;
mod identity;
mod ingress;
mod ledger;
mod media;
mod telegram;

use std::io::Write as _;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use daimon_core::contract::AdapterConfig;
use daimon_core::engine::NewConversation;
use daimon_core::host::{Host, HostHandle, Launcher};
use daimon_core::ids::{ConversationId, HarnessName, HumanId, SessionId, SystemClock, Timestamp};
use daimon_core::model::{Author, Embodiment};
use daimon_core::{Core, CoreConfig, CoreError, Store};
use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
use serde::Deserialize;
use serde_json::json;

/// The owner name of the conversation this entry serves.
pub(crate) const LOCAL: &str = "daimon-entry";
/// The owner name of the copies of old-engine conversations it may consult:
/// retired here at once, never served.
pub(crate) const REMOTE: &str = "old-engine";

/// The entry's configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    /// Core store, adapter state and the conversation's workspace.
    pub dir: PathBuf,
    /// The adapter executable and profile.
    pub adapter: AdapterFile,
    /// The conversation this entry serves.
    pub conversation: Home,
    /// Old-engine conversations it may consult (`CHAT:THREAD` and a name).
    #[serde(default)]
    pub remote: Vec<Remote>,
    /// The engine flag store shared with the old engine.
    pub flag_store: PathBuf,
    /// The loopback Bot API relay base (`http://127.0.0.1:PORT/bot`).
    pub telegram: String,
    /// Telegram writes per chat at most once per this many milliseconds.
    #[serde(default = "pacing")]
    pub telegram_pacing_ms: u64,
    /// Loopback address of the status port (`127.0.0.1:0` picks one).
    pub status: String,
    /// Where readiness is written.
    pub ready_file: PathBuf,
    /// The paired human (Telegram user id).
    pub human: String,
    /// Being and body names the session is served as.
    pub being: String,
    /// The body.
    pub embodiment: String,
    /// The owner's standing identity, given to the harness (#1605). None: it
    /// is told its name only.
    #[serde(default)]
    pub standing_identity: Option<PathBuf>,
    /// Core tunables.
    #[serde(default)]
    pub core: Tunables,
    /// Who writes down what a voice message says. None: a voice message is
    /// answered with that.
    #[serde(default)]
    pub voice: Option<media::Voice>,
    /// Requests across engines (the obligation ledger both ways). Off (the
    /// default, the isolated start): consultations of old-engine
    /// conversations are refused before they open and session requests from
    /// them are refused with a visible answer; `remote` is ignored.
    #[serde(default)]
    pub cross_engine: bool,
    /// The local door (#1694): the owner-only socket where the old engine
    /// hands over its conversations' requests, with `cross_engine` on or
    /// off. None: no door.
    #[serde(default)]
    pub door: Option<PathBuf>,
}

impl Config {
    /// Where the files of messages are, each named by its SHA-256.
    pub fn attachments(&self) -> PathBuf {
        self.dir.join("attachments")
    }
}

fn pacing() -> u64 {
    1_000
}

/// The adapter a session runs with.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdapterFile {
    program: PathBuf,
    profile: String,
    #[serde(default)]
    args: Vec<String>,
    /// The owner's list of MCP servers for the harness, read by the adapter
    /// (`--mcp-servers`).
    #[serde(default)]
    mcp_servers: Option<PathBuf>,
    /// The owner's plugin directories for the harness (`--plugin-dir`).
    #[serde(default)]
    plugins: Vec<PathBuf>,
    /// The one account Goose runs on (#1632).
    #[serde(default)]
    provider: Option<Provider>,
}

/// An account of a model provider, by reference. The adapter starts with
/// exactly this one or not at all.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    /// `deepseek`, or `local` for a server on this machine.
    name: String,
    host: String,
    model: String,
    /// The private file that holds the key.
    key_file: PathBuf,
    /// The owner accepts that each turn is paid for.
    #[serde(default)]
    pay_per_use: bool,
}

/// The conversation this entry serves.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Home {
    /// `CHAT:THREAD`, the key the flag and the old engine use.
    pub id: String,
    /// Its title, given to the conversations it asks.
    pub name: String,
    /// The harness name the adapter serves.
    pub harness: String,
    /// The continuity seed of its first native session (read once, when the
    /// conversation is created here).
    #[serde(default)]
    pub seed_file: Option<PathBuf>,
}

impl Home {
    /// The Telegram chat and thread of its home.
    pub fn telegram(&self) -> Option<(i64, i64)> {
        let (c, t) = self.id.split_once(':')?;
        Some((c.parse().ok()?, t.parse().ok()?))
    }
}

/// An old-engine conversation this one may consult.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Remote {
    /// `CHAT:THREAD`.
    pub id: String,
}

/// Core tunables (milliseconds).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_field_names)]
pub(crate) struct Tunables {
    /// How long a turn may stay silent.
    turn_deadline_ms: Option<u64>,
    /// How long a turn may run in all.
    turn_max_ms: Option<u64>,
    interrupt_grace_ms: Option<u64>,
    retry_backoff_ms: Option<u64>,
    consultation_deadline_ms: Option<u64>,
}

struct EntryLauncher {
    adapter: AdapterFile,
    state_dir: PathBuf,
    attachments: PathBuf,
}

impl Launcher for EntryLauncher {
    fn command(&self, _session: &SessionId, harness: &HarnessName) -> Option<Command> {
        let mut cmd = Command::new(&self.adapter.program);
        cmd.arg("--harness")
            .arg(harness.as_str())
            .arg("--profile")
            .arg(&self.adapter.profile)
            .arg("--state-dir")
            .arg(&self.state_dir)
            .arg("--option")
            .arg(format!("attachments={}", self.attachments.display()))
            .args(&self.adapter.args)
            .env_clear();
        if let Some(list) = &self.adapter.mcp_servers {
            cmd.arg("--mcp-servers").arg(list);
        }
        for directory in &self.adapter.plugins {
            cmd.arg("--plugin-dir").arg(directory);
        }
        if let Some(p) = &self.adapter.provider {
            let paid = if p.pay_per_use { "allowed" } else { "refused" };
            let key = p.key_file.display().to_string();
            for (name, value) in [
                ("provider", p.name.as_str()),
                ("host", &p.host),
                ("model", &p.model),
                ("key-file", &key),
                ("pay-per-use", paid),
            ] {
                cmd.arg("--option").arg(format!("{name}={value}"));
            }
        }
        Some(cmd)
    }
}

impl EntryLauncher {
    /// With an owner's MCP list, plugins or account, the adapter checks its
    /// configuration before anything starts: a malformed one refuses the start.
    fn check(&self, harness: &str) -> Result<(), String> {
        let a = &self.adapter;
        let goose = a.profile == "goose";
        if a.provider.is_some() && !goose {
            return Err("adapter.provider is only for the goose profile".into());
        }
        if a.mcp_servers.is_none() && a.plugins.is_empty() && !goose {
            return Ok(());
        }
        let out = self
            .command(&SessionId::new("check"), &HarnessName::new(harness))
            .ok_or("no adapter")?
            .arg("--check-config")
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("adapter {}: {e}", self.adapter.program.display()))?;
        if out.status.success() {
            return Ok(());
        }
        Err(format!(
            "adapter configuration: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }

    /// Where the adapter reports, at each native start, which of the owner's
    /// MCP servers and plugins it configured and why it left others out, by
    /// their name in the health.
    fn reports(&self) -> Reports {
        let mut reports = Vec::new();
        if self.adapter.mcp_servers.is_some() {
            reports.push(("mcp_servers", self.state_dir.join("mcp-servers.json")));
        }
        if !self.adapter.plugins.is_empty() {
            reports.push(("plugins", self.state_dir.join("plugins.json")));
        }
        reports
    }
}

type Reports = Vec<(&'static str, PathBuf)>;

/// The flag store as this entry uses it (one connection, serialized).
pub(crate) struct Flag(Mutex<FlagStore>);

impl Flag {
    /// Runs `f` on the store; `None` when the lock is poisoned.
    pub fn with<R>(&self, f: impl FnOnce(&mut FlagStore) -> R) -> Option<R> {
        self.0.lock().ok().map(|mut s| f(&mut s))
    }
}

/// Milliseconds since the epoch.
pub(crate) fn now() -> u64 {
    Timestamp::now().0
}

/// One core operation on the host's thread.
pub(crate) fn call<R: Send + 'static>(
    handle: &HostHandle,
    f: impl FnOnce(&mut Core, Timestamp) -> R + Send + 'static,
) -> Option<R> {
    handle.call(move |host: &mut Host| {
        let now = host.now();
        f(&mut host.core, now)
    })
}

/// The paired human as an author.
pub(crate) fn human(config: &Config) -> Author {
    Author::Human {
        id: HumanId::new(&config.human),
    }
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: daimon-entry <config.json>");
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
    if let Err(e) = run(config) {
        eprintln!("daimon-entry failed: {e}");
        std::process::exit(1);
    }
}

fn core_config(config: &Config) -> CoreConfig {
    let d = CoreConfig::default();
    let t = &config.core;
    CoreConfig {
        turn_deadline_ms: t.turn_deadline_ms.unwrap_or(d.turn_deadline_ms),
        turn_max_ms: t.turn_max_ms.unwrap_or(d.turn_max_ms),
        interrupt_grace_ms: t.interrupt_grace_ms.unwrap_or(d.interrupt_grace_ms),
        retry_backoff_ms: t.retry_backoff_ms.unwrap_or(d.retry_backoff_ms),
        consultation_deadline_ms: t
            .consultation_deadline_ms
            .unwrap_or(d.consultation_deadline_ms),
        adapter: AdapterConfig {
            outputs: Some(config.dir.join("outputs").display().to_string()),
            ..AdapterConfig::default()
        },
        // Ids never collide with the old engine's or a test entry's.
        id_space: "e".into(),
        ..d
    }
}

/// Creates the served conversation (seeded, once) and the retired copies of
/// the old-engine conversations it may consult.
fn prepare(core: &mut Core, config: &Config, seed: Option<String>) -> Result<(), CoreError> {
    let now = Timestamp::now();
    let embodiment = Embodiment {
        being: config.being.clone(),
        embodiment: config.embodiment.clone(),
    };
    let home = ConversationId::new(&config.conversation.id);
    let workspace = config.dir.join("workspace");
    let _ = std::fs::create_dir_all(&workspace);
    bind_home(
        core,
        config,
        seed,
        now,
        NewConversation {
            id: home.clone(),
            owner: LOCAL.into(),
            participants: vec![HumanId::new(&config.human)],
            workspace: workspace.display().to_string(),
            embodiment: embodiment.clone(),
            arbiter: false,
        },
    )?;
    let remote: &[Remote] = if config.cross_engine {
        &config.remote
    } else {
        &[]
    };
    for r in remote {
        let id = ConversationId::new(&r.id);
        match core.create_conversation(
            now,
            NewConversation {
                id: id.clone(),
                owner: REMOTE.into(),
                participants: vec![HumanId::new(&config.human)],
                workspace: workspace.display().to_string(),
                embodiment: embodiment.clone(),
                arbiter: false,
            },
        ) {
            Ok(()) | Err(CoreError::ConversationExists(_)) => {}
            Err(e) => return Err(e),
        }
        let dormant = core
            .holds_of(&id)
            .iter()
            .any(|h| h.owner == daimon_core::engine::DORMANT_HOLD);
        if !dormant {
            core.retire_conversation(now, &id, REMOTE)?;
        }
    }
    core.set_reachable(
        now,
        &home,
        remote.iter().map(|r| ConversationId::new(&r.id)).collect(),
    )
}

/// Creates the served conversation and binds its first native session with
/// the seed. First initialization is two commits (create, then select the
/// harness): a process that died between them left a conversation with no
/// harness, which is bound now, with the seed. A conversation whose harness
/// is selected is never selected or seeded again: a restart resumes its
/// session (the adapter's native session id is in the store).
fn bind_home(
    core: &mut Core,
    config: &Config,
    seed: Option<String>,
    now: Timestamp,
    new: NewConversation,
) -> Result<(), CoreError> {
    let home = new.id.clone();
    match core.create_conversation(now, new) {
        Ok(()) | Err(CoreError::ConversationExists(_)) => {}
        Err(e) => return Err(e),
    }
    let unbound = core
        .observe()
        .conversations
        .iter()
        .any(|c| c.id == home && c.harness.is_none());
    if unbound {
        core.select_harness(
            now,
            &home,
            HarnessName::new(&config.conversation.harness),
            human(config),
            seed,
        )?;
    }
    Ok(())
}

fn seed_text(config: &Config) -> Result<Option<String>, String> {
    config
        .conversation
        .seed_file
        .as_ref()
        .map(|p| std::fs::read_to_string(p).map_err(|e| format!("seed {}: {e}", p.display())))
        .transpose()
}

/// The canonical path of the flag store (its directory's, when the file does
/// not exist yet).
fn canonical(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if let Ok(p) = std::fs::canonicalize(path) {
        return Ok(p);
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| format!("flag store {} has no file name", path.display()))?;
    std::fs::canonicalize(parent)
        .map(|p| p.join(name))
        .map_err(|e| format!("flag store {}: {e}", path.display()))
}

/// The exclusive lock of one conversation key's writer.
fn writer_lock(
    flag_store: &std::path::Path,
    key: &ConversationKey,
) -> Result<std::fs::File, String> {
    // The store's one name: two configured paths to the same file (a
    // symlink, a relative path) take the same lock.
    let flag_store = canonical(flag_store)?;
    let name = format!(
        "{}.writer-{}.lock",
        flag_store.display(),
        key.as_str().replace([':', '/'], "_")
    );
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&name)
        .map_err(|e| format!("writer lock {name}: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another entry already serves {key} (writer lock {name}); one writer only"
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("writer lock {name}: {e}")),
    }
}

fn run(config: Config) -> Result<(), String> {
    std::fs::create_dir_all(&config.dir).map_err(|e| e.to_string())?;
    let launcher = EntryLauncher {
        adapter: config.adapter.clone(),
        state_dir: config.dir.join("adapter"),
        attachments: config.attachments(),
    };
    launcher.check(&config.conversation.harness)?;
    let standing = config
        .standing_identity
        .as_ref()
        .map(|file| Arc::new(identity::Identity::new(file, &config.dir)));
    let text = standing.as_ref().map(|i| i.read()).transpose()?;
    let key = ConversationKey::new(&config.conversation.id);
    // One writer per conversation key, before anything else: a second entry
    // for the same key (whatever its directory) refuses to start. The lock
    // lives beside the flag store both engines share and is held for the
    // life of this process (released by the kernel when it ends).
    let _writer = writer_lock(&config.flag_store, &key)?;
    let mut store = FlagStore::open(&config.flag_store).map_err(|e| e.to_string())?;
    // One writer: the flag must name this core the owner before it serves.
    let owner = store.owner(&key).map_err(|e| e.to_string())?;
    if owner.engine != Engine::New {
        return Err(format!(
            "the engine flag names {} the owner of {key}; assign it to new first (runbook)",
            owner.engine
        ));
    }
    if store.handover(&key).map_err(|e| e.to_string())?.is_some() {
        return Err(format!("{key} has a handover in progress"));
    }
    // An earlier process of this entry is gone (the lock says so): its direct
    // admissions for this conversation stop holding anything. Another
    // conversation's admissions belong to its own entry.
    store
        .release_conversation_admissions(Engine::New, &key)
        .map_err(|e| e.to_string())?;
    let flag = Arc::new(Flag(Mutex::new(store)));
    ledger::install(flag.clone());

    let core_store = Store::open(&config.dir.join("core.sqlite")).map_err(|e| e.to_string())?;
    let mut core = Core::open(core_store, core_config(&config), Timestamp::now())
        .map_err(|e| e.to_string())?;
    let left = ledger::undrained(&core.observe(), &flag)?;
    if !left.is_empty() {
        return Err(format!(
            "session requests taken by an entry from before #1694 have not returned their answers: {}; let that entry finish them, or withdraw them, first (runbook 4b)",
            left.join(", ")
        ));
    }
    if let Some(text) = text {
        core.set_standing_identity(text);
    }
    prepare(&mut core, &config, seed_text(&config)?).map_err(|e| e.to_string())?;
    let reports = launcher.reports();
    for (_, stale) in &reports {
        let _ = std::fs::remove_file(stale);
    }
    let mut host = Host::new(core, Box::new(launcher), Box::new(SystemClock));
    let handle = host.handle();
    let config = Arc::new(config);

    {
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        std::thread::spawn(move || ingress::run(&handle, &config, &flag));
    }
    {
        let (handle, config) = (handle.clone(), config.clone());
        std::thread::spawn(move || telegram::run(&handle, &config));
    }
    if let Some(identity) = standing.clone() {
        let (handle, config) = (handle.clone(), config.clone());
        std::thread::spawn(move || identity.watch(&handle, &config));
    }
    if let Some(path) = &config.door {
        let listener = door::open(path)?;
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        std::thread::spawn(move || door::serve(&listener, &handle, &config, &flag));
    }
    let listener = TcpListener::bind(&config.status).map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    {
        let handle = handle.clone();
        std::thread::spawn(move || {
            http::serve(&listener, move |req| {
                status(&handle, &reports, standing.as_deref(), req)
            });
        });
    }
    let mut ready = std::fs::File::create(&config.ready_file).map_err(|e| e.to_string())?;
    let _ = writeln!(
        ready,
        "{}",
        json!({ "status": addr.to_string(), "pid": std::process::id() })
    );
    host.run(|| false).map_err(|e| e.to_string())
}

/// The entry serves with or without the owner's MCP servers and plugins: one
/// left out is named here with its reason and `ok` stays true.
fn health(
    reports: &[(&'static str, PathBuf)],
    standing: Option<&identity::Identity>,
) -> serde_json::Value {
    let mut health = json!({ "ok": true });
    if let Some(identity) = standing {
        health["standing_identity"] = identity.health();
    }
    for (name, path) in reports {
        health[*name] = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| json!("not reported by the adapter"));
    }
    health
}

fn status(
    handle: &HostHandle,
    reports: &[(&'static str, PathBuf)],
    standing: Option<&identity::Identity>,
    req: &http::Request,
) -> (u16, String) {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/health") => (200, health(reports, standing).to_string()),
        ("GET", "/v1/observe") => {
            match call(handle, |core, _| serde_json::to_value(core.observe())) {
                Some(Ok(v)) => (200, v.to_string()),
                _ => (500, json!({ "error": "observe failed" }).to_string()),
            }
        }
        _ => (404, json!({ "error": "not found" }).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_core::Effect;

    fn config() -> Config {
        serde_json::from_value(json!({
            "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
            "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
        }))
        .unwrap_or_else(|e| panic!("{e}"))
    }

    fn new_home(config: &Config) -> NewConversation {
        NewConversation {
            id: ConversationId::new(&config.conversation.id),
            owner: LOCAL.into(),
            participants: vec![HumanId::new(&config.human)],
            workspace: "/tmp/x/workspace".into(),
            embodiment: Embodiment {
                being: config.being.clone(),
                embodiment: config.embodiment.clone(),
            },
            arbiter: false,
        }
    }

    fn starts(core: &mut Core) -> usize {
        core.take_effects()
            .into_iter()
            .filter(|e| matches!(e, Effect::Start { .. }))
            .count()
    }

    /// Review r4, P1: the process died between creating the conversation
    /// and selecting its harness. The next start binds it (one session, with
    /// the seed); a later start never selects or seeds it again.
    #[test]
    fn a_first_initialization_cut_short_is_completed_once() {
        let c = config();
        let mut core = Core::open(
            Store::memory().unwrap_or_else(|e| panic!("{e}")),
            core_config(&c),
            Timestamp(1_000),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        // First start: the conversation is created, then the process dies.
        core.create_conversation(Timestamp(1_001), new_home(&c))
            .unwrap_or_else(|e| panic!("{e}"));
        let _ = core.take_effects();
        let view = |core: &Core| {
            core.observe()
                .conversations
                .into_iter()
                .find(|v| v.id.as_str() == c.conversation.id)
                .unwrap_or_else(|| panic!("no conversation"))
        };
        assert!(view(&core).harness.is_none());

        bind_home(
            &mut core,
            &c,
            Some("seed".into()),
            Timestamp(1_002),
            new_home(&c),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let bound = view(&core);
        assert_eq!(bound.harness.as_deref(), Some("h"));
        assert!(bound.session.is_some());
        assert_eq!(starts(&mut core), 1);

        // Every later start: the bound session is kept, never re-seeded.
        for t in [1_003, 1_004] {
            bind_home(
                &mut core,
                &c,
                Some("seed".into()),
                Timestamp(t),
                new_home(&c),
            )
            .unwrap_or_else(|e| panic!("{e}"));
            let again = view(&core);
            assert_eq!(again.session, bound.session);
            assert_eq!(again.revision, bound.revision);
            assert_eq!(starts(&mut core), 0, "a bound session started again");
        }
    }
}
