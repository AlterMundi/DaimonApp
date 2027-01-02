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
//! - answers what came from DaimonApp (a web or voice submission, or the
//!   human's message routed here from the app) in the app, by handing those
//!   deliveries to the old Gateway through the flag store (#1785);
//! - takes the heartbeat batches and the paired human's Tribu requests that
//!   the Gateway journals for it, and shows what it says about them in its
//!   topic (#1785);
//! - takes session requests from old-engine conversations at a local door
//!   (or, with `cross_engine`, from the journal), executes them and returns
//!   their results as ledger events; it asks no other conversation yet;
//! - refuses to start unless the flag names it the owner, or a handover
//!   moves the conversation here: one writer;
//! - takes the new core's steps of a handover into it (handover.rs): a
//!   conversation of the old engine with its history moves here in place
//!   (R2, a *held* start: nothing is served until the flag names this core
//!   the owner).
//!
//! There is no way back and no direct ingress: moving a conversation back is
//! not a path this entry offers (Nicolás, 2026-12-13).
//!
//! `daimon-entry <config.json>`; see [`Config`]. When ready it writes
//! `{"status": "127.0.0.1:PORT", "pid": N}` to `ready_file`.
//! Status (loopback): `GET /v1/health`, `GET /v1/observe`; with a
//! `control_secret`, the operator's controls (`POST /v1/renew`, also
//! `daimon-entry renew <config.json> --reason TEXT`; see [`operator`]; and
//! `POST /v1/switch-harness`, also `daimon-entry switch-harness <config.json>
//! --harness NAME --reason TEXT`, to a harness of `adapters`; see [`switch`];
//! and `POST /v1/deliveries`, also `daimon-entry deliveries <config.json>`, the
//! way out of an uncertain delivery; see [`deliveries`]).

#![forbid(unsafe_code)]

mod alert_store;
mod alerts;
mod app_home;
mod binding;
mod body;
mod commands;
mod copies;
mod crossing;
mod deliveries;
mod direction;
mod door;
mod gateway;
mod handover;
mod heard;
mod holds;
mod http;
mod identity;
mod ingress;
mod labels;
mod ledger;
mod maintenance;
mod media;
mod moved;
mod notice;
mod operator;
mod order;
mod pause;
mod pending;
mod project;
mod publication;
#[cfg(test)]
#[path = "../../daimon-engine-flag/tests/releases/mod.rs"]
mod releases;
mod role;
mod rollback;
mod sessions;
mod settings;
mod status;
mod stream;
mod stream_point;
mod submit;
mod switch;
mod telegram;
mod units;
mod voice;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use daimon_core::contract::AdapterConfig;
use daimon_core::engine::{ArbiterQuota, NewConversation};
use daimon_core::host::{Host, HostHandle, Launcher, state_dir};
use daimon_core::ids::{ConversationId, HarnessName, HumanId, SessionId, SystemClock, Timestamp};
use daimon_core::model::{Author, Embodiment};
use daimon_core::report::{PendingReports, Report};
use daimon_core::{Core, CoreConfig, CoreError, Store};
use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
use serde::Deserialize;
use serde_json::json;

/// The owner name of the conversation this entry serves.
pub(crate) const LOCAL: &str = "daimon-entry";

/// The entry's configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    /// Core store, adapter state and the conversation's workspace.
    pub dir: PathBuf,
    /// The adapter executable and profile of `conversation.harness`.
    pub adapter: AdapterFile,
    /// More adapters, by the harness each serves: the harnesses the operator
    /// may switch the conversation to (`switch-harness`) and back, with no
    /// restart. Empty (the default): only `conversation.harness` is served.
    /// A conversation bound to a harness with no adapter here refuses the
    /// start; nothing switches it silently.
    #[serde(default)]
    pub adapters: BTreeMap<String, AdapterFile>,
    /// The conversation this entry serves.
    pub conversation: Home,
    /// The engine flag store shared with the old engine.
    pub flag_store: PathBuf,
    /// The loopback Bot API relay base (`http://127.0.0.1:PORT/bot`). None:
    /// this being has no Telegram, and [`Self::app_home`] says where it is.
    #[serde(default)]
    pub telegram: Option<String>,
    /// Of a being that is only in `DaimonApp`: the conversation of the app
    /// where its person writes and reads (its general, `CHAT:THREAD`). It is
    /// the home of every conversation of the being: what one says on its own
    /// goes there, by the way the answers to the app go (gateway.rs), and
    /// nothing is ever asked of Telegram.
    #[serde(default)]
    pub app_home: Option<String>,
    /// The file with the secret the relay gives files for (only its user can
    /// read it). None: no file of a message is read.
    #[serde(default)]
    pub relay_secret: Option<PathBuf>,
    /// The largest file of a message that is downloaded and kept (#1844):
    /// one the harness is not given as is goes to the workspace's
    /// `incoming/`. Default 2 GiB; the relay has its own bound
    /// (`--max-download`), and the cloud Bot API gives no file over 20 MB.
    #[serde(default = "max_file_bytes")]
    pub max_file_bytes: u64,
    /// How many bytes the copies this entry keeps in `incoming/` may take
    /// together (#1844): past it the oldest go that no waiting message needs
    /// and nobody changed. Default 50 GiB.
    #[serde(default = "incoming_max_bytes")]
    pub incoming_max_bytes: u64,
    /// How often what the workers left running is looked at.
    #[serde(default = "lease_check")]
    pub lease_check_ms: u64,
    /// The leases of the units that harnesses start (units.rs), shared by every
    /// entry of the host. Default `daimon-lease` in the user's state directory.
    #[serde(default)]
    pub unit_leases: Option<PathBuf>,
    /// The folder of the `systemd-run` that harnesses find first. Default the
    /// `scripts/units` of the release this binary is of.
    #[serde(default)]
    pub unit_shims: Option<PathBuf>,
    /// Telegram writes per chat at most once per this many milliseconds.
    #[serde(default = "pacing")]
    pub telegram_pacing_ms: u64,
    /// The bot account this entry writes as. Every entry of the same flag
    /// store with the same name shares one write budget and one rate-limit
    /// hold (J13, F15). Default: one bot per flag store.
    #[serde(default = "telegram_bot")]
    pub telegram_bot: String,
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
    /// Written by `scripts/topic/open_topic.py` for a topic that it opens at
    /// its birth. Only such a topic is told what it lacks (`open_at_birth`);
    /// one set up by hand is served as it always was.
    #[serde(default)]
    pub opened_by_itself: bool,
    /// What a topic opened at its birth lacks (role.rs): from this release's
    /// catalog at each start, never configured. Empty for every other.
    #[serde(skip)]
    pub open_at_birth: std::collections::BTreeMap<String, String>,
    /// The owner's standing identity, given to the harness (#1605). None: it
    /// is told its name only. An `OWN-TEXT.md` beside it, what the being
    /// writes of itself, is given right after it (identity.rs).
    #[serde(default)]
    pub standing_identity: Option<PathBuf>,
    /// The being's orientation for this body (for `CompAII` its
    /// `EMBODIMENT.md`), given to the harness right after the standing
    /// identity (body.rs). A regular file only its owner can write, at most
    /// 16 KiB. None: no orientation.
    #[serde(default)]
    pub body_orientation: Option<PathBuf>,
    /// The owner's DMK writer (a wrapper of `memoryctl.py`). Validated when
    /// given, never named to the harness: its DMK line follows whether a
    /// `dmk_curate` server is configured (the arbiter's ruling).
    #[serde(default)]
    pub dmk_writer: Option<PathBuf>,
    /// The being's operating doctrine, an owner-held file given to every
    /// harness after the body orientation, by the same rules (body.rs).
    /// None: no doctrine.
    #[serde(default)]
    pub doctrine: Option<PathBuf>,
    /// Who the paired human is: an owner-held JSON file (body.rs) with
    /// their name and each client's identifier of them,
    /// `{"name": ..., "identifiers": [{"client": "telegram", "id": ...}]}`.
    /// None: the entry's `human` is the paired human's identifier on every
    /// client, as before, and no name is told.
    #[serde(default)]
    pub human_identity: Option<PathBuf>,
    /// The owner-configured display name of this body, told to the harness.
    #[serde(default)]
    pub display_name: Option<String>,
    /// The owner's labels registry (`dm.labels.registry/v1`, daimon-matrix
    /// `embodiment-labels.md`): the one source of each body's embodiment
    /// label, `<being>.<harness>@<host>`, derived with the being and body of
    /// the harness's DMK binding (`labels`). None: no label, which is said.
    #[serde(default)]
    pub labels_registry: Option<PathBuf>,
    /// An owner's earlier parts of the label. Not a name source: accepted so
    /// a configuration of before keeps starting, and only checked against
    /// the labels derived from the registry (a difference is said).
    #[serde(default)]
    pub embodiment_label: Option<daimon_core::contract::EmbodimentLabel>,
    /// Core tunables.
    #[serde(default)]
    pub core: Tunables,
    /// Who writes down what a voice message says. None: a voice message is
    /// answered with that.
    #[serde(default)]
    pub voice: Option<media::Voice>,
    /// Whether a session request that an old-engine conversation left in the
    /// journal runs here. Off (the default): it is refused.
    #[serde(default)]
    pub cross_engine: bool,
    /// The local door (#1694): the owner-only socket where the old engine
    /// hands over its conversations' requests, with `cross_engine` on or
    /// off. None: no door.
    #[serde(default)]
    pub door: Option<PathBuf>,
    /// A consultation of a conversation this core does not serve is asked
    /// through the old Gateway, by its selector (#1728). Off by default:
    /// this conversation asks no other.
    #[serde(default)]
    pub ask_outside: bool,
    /// This conversation may change the goal of others without the person's
    /// message behind each change, as every one of theirs could with the old
    /// engine (their standing grant of `owned_sessions`). `false` takes it
    /// from this one: only the person's decision.
    #[serde(default)]
    pub coordinates: Option<bool>,
    /// This conversation is an arbiter: it answers each request once, asks
    /// nobody and has no goal. What each conversation may ask it can be
    /// bounded; its `/status` tells what each one used. None: it is not one.
    #[serde(default)]
    pub arbiter: Option<Arbiter>,
    /// The file with the secret of the operator's controls on the status
    /// port (only the entry's user can read it). None: no control is served.
    #[serde(default)]
    pub control_secret: Option<PathBuf>,
    /// The core's Alerts client (#1824): an incident per failure episode,
    /// and its stages told to the general. None: no alert is published.
    #[serde(default)]
    pub alerts: Option<alerts::AlertsConfig>,
    /// The conversation's role in the daimon (#1785): `{"name": "general"}`
    /// gives it the general's duties (role.rs). None: a topic like any other.
    #[serde(default)]
    pub role: Option<role::Role>,
    /// What a held start imports (R2 into this core, handover.rs): the old
    /// engine's bundle for the handover in progress. Read only while a
    /// handover moves the conversation here.
    #[serde(default)]
    pub handover: Option<handover::HandoverConfig>,
    /// Signed conversation publications to the tribe (#1829,
    /// publication.rs): the resource, as `[interaction.matrix_publication]`
    /// names it for the old engine (surface, audience, signing custody).
    /// Set with `publication_socket`. None: no publication is served.
    #[serde(default)]
    pub matrix_publication: Option<daimon_publication::PublicationConfig>,
    /// The owner-only socket where the Matrix body commits them, speaking
    /// the Gateway control socket's `matrix publication` commands.
    #[serde(default)]
    pub publication_socket: Option<PathBuf>,
    /// The paired human's integrator stream in DaimonApp and the Mini App
    /// (#1827, stream.rs): the old Gateway's store, where this conversation's
    /// originals, replies and statuses are recorded beside the other topics'.
    /// None: the app does not show this conversation's turns.
    #[serde(default)]
    pub app_stream: Option<stream::AppStream>,
    /// The files that direct this conversation (#1914, direction.rs): given
    /// back each time its harness compacts. None: the goal and the
    /// record alone are.
    #[serde(default)]
    pub direction: Option<direction::Files>,
    /// The settings of projects, of their own file ([`project::Settings`]).
    #[serde(skip)]
    pub of_projects: project::Settings,
}

impl Config {
    /// Where the conversation is shown: on Telegram, or only in the app.
    /// Neither, or both, is no configuration to serve with.
    pub fn check_home(&self) -> Result<(), String> {
        let wrong = |why: &str| Err(format!("bad config: {why}"));
        let Some(app) = &self.app_home else {
            return match self.telegram {
                Some(_) => Ok(()),
                None => wrong(
                    "neither `telegram` nor `app_home`: nobody would see what this conversation says",
                ),
            };
        };
        if self.telegram.is_some() {
            return wrong("`telegram` and `app_home`: a being has one home");
        }
        if self.relay_secret.is_some() {
            return wrong("`relay_secret` without `telegram`: there is no relay to ask");
        }
        if self.app_stream.is_none() {
            return wrong(
                "`app_home` without `app_stream`: the app would not show this conversation",
            );
        }
        let chat = |key: &str| {
            let (chat, thread) = key.split_once(':')?;
            thread.parse::<i64>().ok()?;
            chat.parse::<i64>().ok()
        };
        match (chat(app), chat(&self.conversation.id)) {
            (Some(there), Some(here)) if there == here => Ok(()),
            _ => wrong(&format!(
                "`app_home` is {app}, and has to be the general of {} (CHAT:THREAD)",
                self.conversation.id
            )),
        }
    }

    /// The configuration in a file, of the release that reads it: without the
    /// settings of projects, which only an entry that opens needs.
    pub fn read(path: &Path) -> Result<Self, String> {
        std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(daimon_core::release::resolved)
            .and_then(|b| {
                project::Settings::elsewhere(&b)?;
                serde_json::from_slice(&b).map_err(|e| e.to_string())
            })
            .map_err(|e| format!("bad config: {e}"))
    }

    /// Where the files of messages are, each named by its SHA-256.
    pub fn attachments(&self) -> PathBuf {
        self.dir.join("attachments")
    }

    /// The host's projects, if the owner lists them.
    pub fn projects(&self) -> Option<Arc<dyn daimon_core::project::Projects>> {
        let file = self.of_projects.projects_registry.as_deref()?;
        Some(Arc::new(project::Source::new(
            file,
            &self.dir.join("projects"),
        )))
    }

    /// Every adapter by the harness it serves: `adapter` for
    /// `conversation.harness`, and `adapters`. Naming `conversation.harness`
    /// in `adapters` too is refused: one adapter per harness.
    pub fn harness_adapters(&self) -> Result<BTreeMap<String, AdapterFile>, String> {
        let home = &self.conversation.harness;
        if self.adapters.contains_key(home) {
            return Err(format!(
                "`adapters` names {home}, the harness `adapter` serves: one adapter per harness"
            ));
        }
        let mut all = self.adapters.clone();
        all.insert(home.clone(), self.adapter.clone());
        Ok(all)
    }
}

fn incoming_max_bytes() -> u64 {
    50 * 1024 * 1024 * 1024
}

fn max_file_bytes() -> u64 {
    2 * 1024 * 1024 * 1024
}

fn lease_check() -> u64 {
    600_000
}

/// Where an adapter keeps its state, and what its workers started, unless its
/// own arguments say otherwise ([`state_dir`]).
fn adapter_state(config: &Config) -> PathBuf {
    config.dir.join("adapter")
}

/// Ends, now and then, what the workers left, and tells of the units whose
/// lease is over.
fn reap(handle: &HostHandle, config: &Config, flag: &Flag) {
    let mut bounded: Option<std::time::Instant> = None;
    while call(handle, |_, _| ()).is_some() {
        daimon_core::lease::reap(&adapter_state(config));
        if bounded.is_none_or(|at| at.elapsed() >= Duration::from_secs(3600)) {
            bounded = Some(std::time::Instant::now());
            if let Some(Err(e)) = flag.with(|s| s.bound_gateway_files(&config.flag_store)) {
                eprintln!("daimon-entry: the files kept for the app are not bounded: {e}");
            }
        }
        units::sweep(handle, config, flag);
        std::thread::sleep(Duration::from_millis(config.lease_check_ms));
    }
}

fn pacing() -> u64 {
    1_000
}

fn telegram_bot() -> String {
    "telegram".into()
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
}

impl AdapterFile {
    /// The value of an adapter option the configuration gives
    /// (`--option KEY=VALUE`; the last one wins, as the adapters read them).
    pub fn option(&self, key: &str) -> Option<&str> {
        self.args
            .windows(2)
            .filter(|w| w[0] == "--option")
            .filter_map(|w| w[1].split_once('='))
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v)
            .next_back()
    }
}

/// An arbiter's quota (docs/arbiter-topics.md): requests of each conversation
/// per UTC day and per week from Monday. Absent: no bound.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arbiter {
    #[serde(default)]
    daily_requests_per_caller: Option<u32>,
    #[serde(default)]
    weekly_requests_per_caller: Option<u32>,
}

/// The conversation this entry serves.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Home {
    /// `CHAT:THREAD`, the key the flag and the old engine use.
    pub id: String,
    /// Its title: how the other conversations of this engine ask it by
    /// name (#1778).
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
    /// The first re-check after a goal continuation that ran no tool (0: none).
    wait_backoff_ms: Option<u64>,
    /// How long a harness that wakes its own session may take to tell its model
    /// that a task ended, before the core does.
    wait_background_grace_ms: Option<u64>,
    /// The loop brake's bounds (#1636): turns nobody outside asked for, and
    /// continuations of a person's goal. The first, when absent, is computed
    /// from the account of the harness it is on ([`paid`]).
    automatic_limit: Option<u32>,
    /// How long after each failed turn a conversation held for its failed
    /// turns tries one thing that waits; the last one is repeated.
    failure_trials_ms: Option<Vec<u64>>,
    human_goal_limit: Option<u32>,
    /// Requests this conversation has open at once with others; the next ones
    /// wait their turn.
    open_requests_limit: Option<usize>,
}

type Running = Arc<Mutex<Option<(String, SystemTime)>>>;

/// How long the adapter may take to check a person's choice.
const CHOICE_CHECK: Duration = Duration::from_secs(10);

pub(crate) struct EntryLauncher {
    /// Every adapter by the harness it serves (`Config::harness_adapters`):
    /// a session runs the adapter of its own harness, so a harness switch
    /// starts the other adapter with no restart.
    adapters: BTreeMap<String, AdapterFile>,
    /// What gives a lease to the units a harness starts.
    units: Option<units::Shims>,
    state_dir: PathBuf,
    attachments: PathBuf,
    /// The harness whose adapter was started last, and when.
    running: Running,
    /// The model and the effort the person chose, after the configured ones.
    settings: Arc<settings::Settings>,
}

impl Launcher for EntryLauncher {
    fn command(&self, _session: &SessionId, harness: &HarnessName) -> Option<Command> {
        let chosen = self.settings.get().of(harness.as_str());
        self.adapter_command(harness, &chosen)
    }

    fn started(&self, harness: &HarnessName) {
        if let Ok(mut running) = self.running.lock() {
            *running = Some((harness.as_str().to_string(), SystemTime::now()));
        }
    }
}

impl EntryLauncher {
    fn of(config: &Config, settings: &Arc<settings::Settings>) -> Result<Self, String> {
        Ok(Self {
            adapters: config.harness_adapters()?,
            units: units::Shims::of(config),
            state_dir: adapter_state(config),
            attachments: config.attachments(),
            running: Arc::default(),
            settings: settings.clone(),
        })
    }

    /// The adapter's command line for a worker of `harness`, with what the
    /// person chose for it after the configured options.
    fn adapter_command(&self, harness: &HarnessName, chosen: &settings::Choice) -> Option<Command> {
        let adapter = self.adapters.get(harness.as_str())?;
        let mut cmd = Command::new(&adapter.program);
        cmd.arg("--harness")
            .arg(harness.as_str())
            .arg("--profile")
            .arg(&adapter.profile)
            .arg("--state-dir")
            .arg(&self.state_dir)
            .arg("--option")
            .arg(format!("attachments={}", self.attachments.display()))
            .args(match &self.units {
                Some(units) => units.given(&adapter.args),
                None => adapter.args.clone(),
            })
            .args(chosen.options())
            .env_clear();
        if let Some(list) = &adapter.mcp_servers {
            cmd.arg("--mcp-servers").arg(list);
        }
        for directory in &adapter.plugins {
            cmd.arg("--plugin-dir").arg(directory);
        }
        Some(cmd)
    }

    /// With an owner's MCP list or plugins, every adapter checks its
    /// configuration before anything starts: a malformed one refuses the
    /// start (also one for a harness the conversation is not on now, which
    /// a switch could otherwise only find out by refusing every worker).
    fn check(&self) -> Result<(), String> {
        for (harness, adapter) in &self.adapters {
            if adapter.mcp_servers.is_none() && adapter.plugins.is_empty() {
                continue;
            }
            let out = self
                .adapter_command(&HarnessName::new(harness), &settings::Choice::default())
                .ok_or("no adapter")?
                .arg("--check-config")
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("adapter {}: {e}", adapter.program.display()))?;
            if !out.status.success() {
                return Err(format!(
                    "adapter configuration ({harness}): {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        Ok(())
    }

    /// Whether the adapter takes the model and the effort of `chosen` together
    /// with the configured options (#1846): it checks them with
    /// `--check-config`, as its next worker would get them, before the entry
    /// keeps them. An adapter that does not answer in time refuses them. The
    /// model it would run is returned: what a family of the registry is now.
    pub(crate) fn check_choice(
        &self,
        harness: &str,
        chosen: &settings::Choice,
    ) -> Result<Option<String>, String> {
        let told = self.checked(harness, chosen)?;
        Ok(told["model"].as_str().map(str::to_string))
    }

    /// The automatic limit of each harness, by the account its adapter says it
    /// has. None when one is written in the configuration: that one is for all.
    fn limits(&self, config: &Config) -> Limits {
        if config.core.automatic_limit.is_some() {
            return Limits::new();
        }
        (self.adapters.keys())
            .map(|harness| {
                let told = self.checked(harness, &settings::Choice::default());
                let pool = told.unwrap_or_default();
                (harness.clone(), paid(pool["account_pool"].as_str()))
            })
            .collect()
    }

    /// What the adapter says of a choice (`--check-config`), or why it is none.
    fn checked(
        &self,
        harness: &str,
        chosen: &settings::Choice,
    ) -> Result<serde_json::Value, String> {
        self.asked(harness, chosen, "--check-config")
    }

    /// What the adapter answers to a question that starts nothing.
    fn asked(
        &self,
        harness: &str,
        chosen: &settings::Choice,
        question: &str,
    ) -> Result<serde_json::Value, String> {
        let mut child = self
            .adapter_command(&HarnessName::new(harness), chosen)
            .ok_or_else(|| format!("there is no adapter for {harness}"))?
            .arg(question)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("the adapter could not check it: {e}"))?;
        let until = std::time::Instant::now() + CHOICE_CHECK;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if std::time::Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the adapter did not check it in time".into());
                }
            }
        };
        if status.success() {
            let mut told = String::new();
            if let Some(mut out) = child.stdout.take() {
                use std::io::Read as _;
                let _ = out.by_ref().take(4096).read_to_string(&mut told);
            }
            return Ok(serde_json::from_str(&told).unwrap_or_default());
        }
        let mut why = String::new();
        if let Some(mut err) = child.stderr.take() {
            use std::io::Read as _;
            let _ = err.by_ref().take(4096).read_to_string(&mut why);
        }
        let why = why.trim();
        Err(if why.is_empty() {
            format!("the adapter refuses it ({status})")
        } else {
            format!("the adapter refuses it: {why}")
        })
    }

    /// What the entry's configuration gives this harness's adapter.
    pub(crate) fn configured(&self, harness: &str, option: &str) -> Option<&str> {
        self.adapters.get(harness)?.option(option)
    }

    /// The harnesses a worker can start for.
    fn harnesses(&self) -> Vec<String> {
        self.adapters.keys().cloned().collect()
    }

    /// Where each adapter reports what its harness runs with.
    fn reports(&self) -> Reports {
        let of = |(harness, adapter): (&String, &AdapterFile)| {
            let cmd =
                self.adapter_command(&HarnessName::new(harness), &settings::Choice::default())?;
            let reporter = Reporter {
                state: state_dir(&cmd)?,
                servers: adapter.mcp_servers.is_some(),
                plugins: !adapter.plugins.is_empty(),
            };
            Some((harness.clone(), reporter))
        };
        Reports {
            adapters: self.adapters.iter().filter_map(of).collect(),
            state: self.state_dir.clone(),
            running: self.running.clone(),
            body: Mutex::default(),
        }
    }

    /// What the adapter says of the Matrix body its harness signs as, with no
    /// harness running (`--check-body`): None where it has none.
    fn body(&self, harness: &str) -> Result<Option<binding::Body>, String> {
        let told = self.asked(harness, &settings::Choice::default(), "--check-body")?;
        let body = told.get("body").ok_or("it does not say")?;
        Ok(binding::of(&told).filter(|_| !body.is_null()))
    }
}

/// What one adapter reports, and where.
struct Reporter {
    state: PathBuf,
    /// It has an owner's MCP list.
    servers: bool,
    /// It has the owner's plugins.
    plugins: bool,
}

/// What the adapters write, at each native start, in their own state
/// directories: which of the owner's MCP servers and plugins the harness got
/// and why others were left out, and the skills the harness itself lists.
pub(crate) struct Reports {
    adapters: BTreeMap<String, Reporter>,
    /// The default state directory.
    state: PathBuf,
    running: Running,
    /// How the Matrix body stands (binding.rs).
    pub body: Mutex<binding::Known>,
}

impl Reports {
    /// The adapter started last, its harness and when it was started.
    fn running(&self) -> Option<(String, SystemTime, &Reporter)> {
        let (harness, since) = self.running.lock().ok()?.clone()?;
        let adapter = self.adapters.get(&harness)?;
        Some((harness, since, adapter))
    }

    /// Its processes that run now; before any, those of the default directory.
    fn processes(&self) -> Vec<serde_json::Value> {
        let running = self.running();
        daimon_core::lease::alive(running.map_or(&self.state, |(.., a)| &a.state))
    }

    /// A report the adapter of `harness` wrote after it was started: an
    /// earlier one, also of the same harness, is not of what runs now.
    fn read(path: &Path, harness: &str, since: SystemTime) -> Option<serde_json::Value> {
        // A file's time comes from a clock some milliseconds behind.
        let written =
            std::fs::metadata(path).and_then(|m| m.modified()).ok()? + Duration::from_millis(20);
        let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (written >= since && report["harness"] == harness).then_some(report)
    }

    /// What the adapter of `harness` reported in `file`, if that is the one
    /// started last and it wrote it since.
    pub fn of(&self, harness: &str, file: &str) -> Option<serde_json::Value> {
        let (running, since, adapter) = self.running()?;
        (running == harness)
            .then(|| Self::read(&adapter.state.join(file), harness, since))
            .flatten()
    }

    /// When the adapter started last was started.
    pub fn started(&self) -> Option<SystemTime> {
        Some(self.running()?.1)
    }

    /// What the adapter started last reported in `file`, since it was started.
    pub fn latest(&self, file: &str) -> Option<serde_json::Value> {
        let (harness, since, adapter) = self.running()?;
        Self::read(&adapter.state.join(file), &harness, since)
    }

    /// Whether the adapter started last, or any before one is, has the
    /// owner's list of servers: it reports what it gave of it.
    pub fn lists_servers(&self) -> bool {
        match self.running() {
            Some((.., a)) => a.servers,
            None => self.adapters.values().any(|a| a.servers),
        }
    }

    /// Adds to the health what the adapter started last reported.
    fn add(&self, health: &mut serde_json::Value) {
        let running = self.running();
        let expected = |has: fn(&Reporter) -> bool| match &running {
            Some((.., a)) => has(a),
            None => self.adapters.values().any(has),
        };
        for (field, file, expected) in [
            ("mcp_servers", "mcp-servers.json", expected(|a| a.servers)),
            ("plugins", "plugins.json", expected(|a| a.plugins)),
            // Only an adapter whose harness lists its skills writes it.
            ("skills", "skills.json", false),
            // Only one whose harness says it: its version and the qualified one.
            ("harness", "harness.json", false),
            // Only one that places the identity before a text of ours.
            ("identity_placement", "identity-placement.json", false),
            // Only of what chooses at the socket between ways to pay: the
            // seat of an account pool is told by `/status` alone.
            ("seat", "seat.json", false),
        ] {
            let shown = |r: &serde_json::Value| field != "seat" || r["names"] == "route";
            if let Some(report) = self.latest(file).filter(shown) {
                health[field] = report;
            } else if expected {
                health[field] = json!("not reported by the adapter");
            }
        }
    }
}

/// The served conversation must be on a harness this entry has an adapter
/// for: otherwise every worker would be refused (or never start) and the
/// conversation would wait forever. Refused at the start, never switched
/// silently: a switch is the operator's attributed decision
/// (`switch-harness`), taken while the entry runs.
fn bound_harness_served(core: &Core, config: &Config, harnesses: &[String]) -> Result<(), String> {
    let home = ConversationId::new(&config.conversation.id);
    let Some(view) = core
        .observe()
        .conversations
        .into_iter()
        .find(|c| c.id == home)
    else {
        return Ok(());
    };
    match view.harness {
        Some(bound) if !harnesses.contains(&bound) => Err(format!(
            "{home} is on harness {bound} (session {}), and this configuration has adapters for {} only: give {bound} its adapter (`adapter` with `conversation.harness`, or `adapters`) and start again; to move the conversation to another harness, switch it while the entry runs (`daimon-entry switch-harness`). Nothing was switched",
            view.session.map_or_else(|| "none".into(), |s| s.0),
            harnesses.join(", ")
        )),
        _ => Ok(()),
    }
}

/// The flag store as this entry uses it (one connection, serialized).
pub(crate) struct Flag(Mutex<FlagStore>);

impl std::fmt::Debug for Flag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Flag")
    }
}

impl Flag {
    /// Runs `f` on the store; `None` when the lock is poisoned.
    pub fn with<R>(&self, f: impl FnOnce(&mut FlagStore) -> R) -> Option<R> {
        self.0.lock().ok().map(|mut s| f(&mut s))
    }
}

/// Opened once the ingress has applied every Stop the journal held for this
/// conversation at start (review of #1779, round 2): the Telegram writer
/// waits for it, so a restart never posts a creation or a reply ahead of a
/// Stop admitted while the entry was down.
#[derive(Default)]
pub(crate) struct StartGate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl StartGate {
    /// Lets the writer start.
    pub fn open(&self) {
        if let Ok(mut open) = self.open.lock()
            && !*open
        {
            *open = true;
            self.changed.notify_all();
        }
    }

    /// Whether it is open.
    pub fn is_open(&self) -> bool {
        self.open.lock().is_ok_and(|o| *o)
    }

    /// Waits until it is open.
    pub fn wait(&self) {
        let Ok(mut open) = self.open.lock() else {
            return;
        };
        while !*open {
            match self.changed.wait(open) {
                Ok(o) => open = o,
                Err(_) => return,
            }
        }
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

/// Asks the core to record the results this writer holds (see
/// [`daimon_core::report`]): whether none is left, or `None` when the host
/// is gone. One the core could not write stays held and is asked again on
/// the writer's next pass; the operation it reports is never repeated for it.
pub(crate) fn record<R: Report>(
    handle: &HostHandle,
    reports: &mut PendingReports<R>,
) -> Option<bool> {
    if reports.is_empty() {
        return Some(true);
    }
    let mut held = std::mem::take(reports);
    let Some((held, done)) = handle.call(move |host: &mut Host| {
        let now = host.now();
        let done = held.record(&mut host.core, now);
        (held, done)
    }) else {
        // The host is gone, and the writer with it.
        return None;
    };
    for (operation, e) in &done.settled {
        eprintln!("daimon-entry: {operation}: settled already ({e})");
    }
    if let Some((operation, e)) = &done.failed {
        eprintln!("daimon-entry: {operation}: not recorded ({e}); its record is retried");
    }
    *reports = held;
    Some(reports.is_empty())
}

/// The paired human as an author.
pub(crate) fn human(config: &Config) -> Author {
    Author::Human {
        id: HumanId::new(&config.human),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("renew") {
        std::process::exit(operator::cli(&args[1..]));
    }
    if let Some(name @ ("sessions" | "bind" | "cd" | "close-projects")) =
        args.first().map(String::as_str)
    {
        std::process::exit(sessions::cli(name, &args[1..]));
    }
    if args.first().map(String::as_str) == Some("switch-harness") {
        std::process::exit(switch::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("goal-pause") {
        std::process::exit(maintenance::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("app-stream") {
        std::process::exit(stream_point::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("deliveries") {
        std::process::exit(deliveries::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("rollback-check") {
        std::process::exit(rollback::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("takes-over") {
        std::process::exit(rollback::takes_over_cli(&args[1..]));
    }
    for (command, kind) in [
        ("not-opened", alerts::Kind::ReleaseRefused),
        ("keeps-ending", alerts::Kind::EntryEnds),
    ] {
        if args.first().is_some_and(|a| a == command) {
            std::process::exit(alerts::told_by_start(kind, &args[1..]));
        }
    }
    if args.first().map(String::as_str) == Some("movable") {
        std::process::exit(handover::movable(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("publication-hold") {
        std::process::exit(publication::hold_cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("lease") {
        std::process::exit(units::lease_cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("leases") {
        std::process::exit(units::cli(&args[1..]));
    }
    let path = args.first().cloned().unwrap_or_else(|| {
        eprintln!(
            "usage: daimon-entry <config.json> | renew <config.json> --reason TEXT | switch-harness <config.json> --harness NAME --reason TEXT | goal-pause <config.json> --id ID ... | rollback-check <config.json> [--for N] | takes-over <config.json> | not-opened <config.json> WHY | keeps-ending <config.json> WHY | movable <bundle.json.gz> | publication-hold <config.json> ..."
        );
        std::process::exit(2);
    });
    let config = match Config::read(Path::new(&path)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(config, Path::new(&path)) {
        eprintln!("daimon-entry failed: {e}");
        std::process::exit(1);
    }
}

pub(crate) fn core_config(config: &Config) -> CoreConfig {
    let d = CoreConfig::default();
    let t = &config.core;
    CoreConfig {
        progress_message: true,
        app_home: config.app_home.clone(),
        shown_to: only_reader(config),
        turn_deadline_ms: t.turn_deadline_ms.unwrap_or(d.turn_deadline_ms),
        turn_max_ms: t.turn_max_ms.unwrap_or(d.turn_max_ms),
        interrupt_grace_ms: t.interrupt_grace_ms.unwrap_or(d.interrupt_grace_ms),
        retry_backoff_ms: t.retry_backoff_ms.unwrap_or(d.retry_backoff_ms),
        wait_backoff_ms: t.wait_backoff_ms.unwrap_or(d.wait_backoff_ms),
        wait_background_grace_ms: t
            .wait_background_grace_ms
            .unwrap_or(d.wait_background_grace_ms),
        automatic_limit: t.automatic_limit.unwrap_or(d.automatic_limit),
        failure_trials_ms: (t.failure_trials_ms.clone()).unwrap_or(d.failure_trials_ms),
        human_goal_limit: t.human_goal_limit.unwrap_or(d.human_goal_limit),
        consultation_deadline_ms: t
            .consultation_deadline_ms
            .unwrap_or(d.consultation_deadline_ms),
        outside_consult: config.ask_outside,
        coordinates: config.coordinates.unwrap_or(d.coordinates),
        general: matches!(&config.role, Some(r) if r.name == role::Name::General),
        open_requests_limit: t
            .open_requests_limit
            .unwrap_or(d.open_requests_limit)
            .max(1),
        arbiter_quota: (config.arbiter.as_ref()).map_or(d.arbiter_quota, |a| ArbiterQuota {
            daily: a.daily_requests_per_caller,
            weekly: a.weekly_requests_per_caller,
        }),
        direction: config
            .direction
            .clone()
            .map(|d| Arc::new(d) as Arc<dyn daimon_core::direction::Direction>),
        projects: config.projects(),
        project_conversations: (config.of_projects.project_conversations)
            .unwrap_or(d.project_conversations),
        project_rest_ms: (config.of_projects.project_rest_ms).unwrap_or(d.project_rest_ms),
        adapter: AdapterConfig {
            outputs: Some(config.dir.join("outputs").display().to_string()),
            base_context: Some(body::base_context(config)),
            ..AdapterConfig::default()
        },
        // Ids never collide with the old engine's or a test entry's.
        id_space: "e".into(),
        // Its journal holds what the core has not seen yet (a voice being
        // written down, a Stop): a carried goal waits for it.
        ingress_gate: true,
        ..d
    }
}

/// The automatic turns of a conversation whose account is of no shared pool.
const OUTSIDE_THE_POOL: u32 = 500;

/// The automatic limit of each harness this entry has an adapter for, and why.
pub(crate) type Limits = BTreeMap<String, (u32, &'static str)>;

/// What an adapter said of the account its harness runs on (`account_pool` of
/// its `--check-config`): one that is or may be of the pool that others share
/// has the lower limit.
fn paid(pool: Option<&str>) -> (u32, &'static str) {
    let shared = CoreConfig::default().automatic_limit;
    match pool {
        Some("yes") => (shared, "its account is of the pool"),
        Some("no") => (OUTSIDE_THE_POOL, "its account is not of the pool"),
        Some(_) => (
            shared,
            "no pool is configured for its harness, and its account cannot be told from one of the pool",
        ),
        None => (shared, "its adapter did not say which account it has"),
    }
}

/// The automatic limit in force for a conversation on this harness, and where
/// it comes from.
fn automatic_limit_health(config: &Config, limits: &Limits, harness: &str) -> serde_json::Value {
    let (value, from, why) = match (config.core.automatic_limit, limits.get(harness)) {
        (Some(value), _) => (
            value,
            "written in entry.json",
            "core.automatic_limit has a value, which wins over the computed one",
        ),
        (None, Some((value, why))) => (*value, "computed", *why),
        (None, None) => {
            let (value, why) = paid(None);
            (value, "computed", why)
        }
    };
    json!({ "value": value, "harness": harness, "from": from, "why": why })
}

/// The paired human, where they alone read what the conversation shows: its
/// home is their private chat (whose number is the person's own), and what it
/// publishes, if anything, is for them.
///
/// A being that is only in the app has no chat: its home there is the paired
/// person's own, and they are who its description says (`human:CLIENT:ID` of
/// each identifier, as a publication names them).
fn only_reader(config: &Config) -> Option<HumanId> {
    let (chat, _) = config.conversation.telegram()?;
    let (home, them) = if config.app_home.is_some() {
        (true, body::references(config))
    } else {
        let own = chat > 0 && chat.to_string() == config.human;
        (own, vec![format!("human:telegram:{}", config.human)])
    };
    let published = config.matrix_publication.as_ref();
    let alone = home && published.is_none_or(|p| p.audience.iter().all(|a| them.contains(a)));
    alone.then(|| HumanId::new(&config.human))
}

/// The served conversation, created once with its seed.
pub(crate) fn prepare(
    core: &mut Core,
    config: &Config,
    seed: Option<String>,
) -> Result<(), CoreError> {
    let workspace = config.dir.join("workspace");
    let _ = std::fs::create_dir_all(&workspace);
    bind_home(
        core,
        config,
        seed,
        Timestamp::now(),
        NewConversation {
            id: ConversationId::new(&config.conversation.id),
            owner: LOCAL.into(),
            participants: vec![HumanId::new(&config.human)],
            workspace: workspace.display().to_string(),
            embodiment: Embodiment {
                being: config.being.clone(),
                embodiment: config.embodiment.clone(),
            },
            arbiter: false,
        },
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
    // What it makes on its own (a topic) is made where it lives, even before
    // any human has written.
    let surface = ingress::home(config, None).surface;
    core.set_home_surface(now, &home, surface)?;
    core.set_arbiter(now, &home, config.arbiter.is_some())?;
    core.set_project(now, &home, config.of_projects.project.clone())?;
    // An earlier release may have served since.
    core.serves_again(now)?;
    // It asks no other conversation until #1728 gives a route: an earlier
    // entry may have saved some it could, and nobody would take the question.
    core.set_reachable(now, &home, Vec::new())?;
    let unbound = core
        .observe()
        .conversations
        .iter()
        .any(|c| c.id == home && c.harness.is_none());
    if unbound {
        // From configuration: nobody's decision, recorded as none (#1870
        // review).
        core.select_harness(
            now,
            &home,
            HarnessName::new(&config.conversation.harness),
            None,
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

/// The exclusive lock of one conversation key's writer, which whoever has it
/// is given this long to let go.
fn writer_lock(
    flag_store: &std::path::Path,
    key: &ConversationKey,
    wait: Duration,
) -> Result<std::fs::File, String> {
    // The store's one name: two configured paths to the same file (a
    // symlink, a relative path) take the same lock.
    let flag_store = std::fs::canonicalize(flag_store)
        .map_err(|e| format!("flag store {}: {e}", flag_store.display()))?;
    let path = daimon_engine_flag::writer_lock(&flag_store, key);
    let name = path.display();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("writer lock {name}: {e}"))?;
    let began = std::time::Instant::now();
    let mut locked = file.try_lock();
    while matches!(locked, Err(std::fs::TryLockError::WouldBlock)) && began.elapsed() < wait {
        std::thread::sleep(Duration::from_millis(100));
        locked = file.try_lock();
    }
    match locked {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another entry already serves {key} (writer lock {name}); one writer only"
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("writer lock {name}: {e}")),
    }
}

/// Serves until the process ends, or this entry leaves for another release.
fn run(mut config: Config, path: &Path) -> Result<(), String> {
    let crossing = crossing::Crossing::open(path)?.map(Arc::new);
    if let Some(c) = &crossing {
        c.watch_opening()?;
    }
    config.check_home()?;
    std::fs::create_dir_all(&config.dir).map_err(|e| e.to_string())?;
    let settings = Arc::new(settings::Settings::open(&config.dir)?);
    let launcher = EntryLauncher::of(&config, &settings)?;
    launcher.check()?;
    let limits = launcher.limits(&config);
    if let Some(file) = &config.relay_secret {
        media::secret(file)?;
    }
    let control = operator::control_secret(&config)?;
    let standing = config
        .standing_identity
        .as_ref()
        .map(|file| identity::Identity::new(file, &config.dir))
        .map(Arc::new);
    // A role whose duties cannot be read refuses the start.
    if let Some(role) = &config.role {
        role.duties()?;
    }
    // So does a body orientation or a DMK writer that is not valid.
    body::check(&config)?;
    let key = ConversationKey::new(&config.conversation.id);
    // Opening makes the store when there is none, so it has a path to lock.
    let mut store = FlagStore::open(&config.flag_store).map_err(|e| e.to_string())?;
    // One writer per conversation key, before anything is read or written
    // there: a second entry for the same key (whatever its directory) refuses
    // to start. The lock lives beside the flag store both engines share and is
    // held for the life of this process (released by the kernel when it ends).
    let _writer = writer_lock(&config.flag_store, &key, Duration::ZERO)?;
    // One writer: the flag must name this core the owner before it serves,
    // or a handover must be moving the conversation here (a held start).
    let owner = store.owner(&key).map_err(|e| e.to_string())?;
    let moving = store.handover(&key).map_err(|e| e.to_string())?;
    let held = match (&owner.engine, &moving) {
        (Some(Engine::New), None) => false,
        (Some(Engine::New), Some(_)) => return Err(format!("{key} has a handover in progress")),
        (Some(Engine::Old) | None, Some(h)) if h.to == Engine::New => true,
        (Some(engine), _) => {
            return Err(format!(
                "the engine flag names {engine} the owner of {key}; assign it to new, or move it here by R2 (runbook)"
            ));
        }
        (None, _) => {
            return Err(format!(
                "the engine flag names nobody the owner of {key}: it sleeps, with the old engine switched off; move it here by R2 (runbook)"
            ));
        }
    };
    if config.opened_by_itself && store.born(&key).map_err(|e| e.to_string())? {
        config.open_at_birth =
            daimon_engine_flag::acceptance::open_at_birth(&config.conversation.harness);
    }
    // No valid standing identity refuses the start. Not silent: holding the
    // writer lock, and with the flag naming this engine the owner, its
    // identity episode is opened first (#1848); a blocked duplicate never
    // gets here.
    let text = match role::compose(&config, standing.as_deref()) {
        Ok(text) => text,
        Err(e) => {
            if let Some(a) = config.alerts.as_ref().filter(|_| !held) {
                let flag = Flag(Mutex::new(store));
                alerts::startup_refused(&config, a, &flag, &e);
            }
            return Err(e);
        }
    };
    // Nor do settings of projects that cannot be read: nobody knows then
    // which project this conversation is for.
    config.of_projects = match project::Settings::beside(path) {
        Ok(of) => of,
        Err(e) => {
            if let Some(a) = config.alerts.as_ref().filter(|_| !held) {
                alerts::opening_refused(&config, a, &Flag(Mutex::new(store)), &e);
            }
            return Err(e);
        }
    };
    // An earlier process of this entry is gone (the lock says so): its direct
    // admissions for this conversation stop holding anything. Another
    // conversation's admissions belong to its own entry.
    store
        .release_conversation_admissions(Engine::New, &key)
        .map_err(|e| e.to_string())?;
    let flag = Arc::new(Flag(Mutex::new(store)));
    ledger::install(flag.clone());
    if let Some(c) = &crossing {
        c.reads_pause(flag.clone());
    }

    let core_store = Store::open(&config.dir.join("core.sqlite")).map_err(|e| e.to_string())?;
    let mut serving = core_config(&config);
    serving.automatic_limits = (limits.iter())
        .map(|(harness, (limit, _))| (harness.clone(), *limit))
        .collect();
    serving.successor = crossing
        .clone()
        .map(|c| c as Arc<dyn daimon_core::Successor>);
    let mut core = Core::open(core_store, serving, Timestamp::now()).map_err(|e| e.to_string())?;
    if let Some(c) = &crossing {
        c.waits_for_projects()?;
    }
    if held {
        let ended = handover::incoming(
            &mut core,
            &flag,
            &key,
            &mut |h| {
                handover::translated(
                    &config,
                    h,
                    &|| {
                        flag.with(|s| s.stopped_asleep(&key))
                            .ok_or("engine flag store poisoned")?
                            .map(|stop| stop.map(|e| Timestamp(e.at)))
                            .map_err(|e| e.to_string())
                    },
                    // With the old engine on, the ones that stay answer.
                    &|| {
                        flag.with(|s| if s.is_off()? { s.stays() } else { Ok(vec![]) })
                            .ok_or("engine flag store poisoned")?
                            .map_err(|e| e.to_string())
                    },
                )
            },
            &mut || std::thread::sleep(Duration::from_millis(250)),
        )?;
        if let handover::Held::Aborted(reason) = ended {
            // The old engine keeps the conversation; nothing was served here.
            eprintln!("daimon-entry: not serving {key}: {reason}");
            return Ok(());
        }
    }
    // A copy a handover imported runs here once the flag released it (also
    // after a restart between the release and this point).
    handover::activate(&mut core, &ConversationId::new(&config.conversation.id))?;
    // The other entries of this engine find it by its name (#1778): the one
    // a /rename gave it, else the configured one.
    let name = settings
        .get()
        .name
        .unwrap_or_else(|| config.conversation.name.clone());
    flag.with(|s| s.register_entry(&key, &name, now()))
        .ok_or("engine flag store poisoned")?
        .map_err(|e| e.to_string())?;
    if let Some(text) = text {
        core.set_standing_identity(text.text, text.own);
    }
    let seed = seed_text(&config)?;
    // It refuses, among others, another project than the one it has.
    if let Err(e) = prepare(&mut core, &config, seed).map_err(|e| e.to_string()) {
        if let Some(a) = &config.alerts {
            alerts::opening_refused(&config, a, &flag, &e);
        }
        return Err(e);
    }
    // So is what was heard and waited in the journal; from here on its producers
    // give more (`prepare` did the same in the core).
    flag.with(|s| s.put_back(&key, rollback::STATE))
        .ok_or("engine flag store poisoned")?
        .map_err(|e| e.to_string())?;
    let harnesses = launcher.harnesses();
    bound_harness_served(&core, &config, &harnesses)?;
    let reports = Arc::new(launcher.reports());
    // Before anything is served: what is answered from here on is told.
    let app = if config.app_stream.is_some() {
        let (writer, now) = (app_writer(&config)?, Timestamp::now());
        let switch = stream_point::Switch::open(&mut core, now, writer.scope());
        Some(Arc::new(switch))
    } else {
        None
    };
    let conv = ConversationId::new(&config.conversation.id);
    pause::before_serving(&mut core, Timestamp::now(), &conv, &flag);
    holds::before_serving(&mut core, &flag);
    // Before this process says in the ready file that it serves.
    let mut copies =
        (config.telegram.is_some()).then(|| copies::Copies::open(&config, core.sequence()));
    let mut host = Host::new(core, Box::new(launcher), Box::new(SystemClock));
    let handle = host.handle();
    let config = Arc::new(config);

    let gate = Arc::new(StartGate::default());
    let bell = Arc::new(daimon_core::wake::Wake::default());
    {
        let (handle, config, flag, gate) =
            (handle.clone(), config.clone(), flag.clone(), gate.clone());
        let known = Arc::new(ingress::Known {
            reports: reports.clone(),
            settings: settings.clone(),
            identity: standing.clone(),
            crossing: crossing.clone(),
            bell: bell.clone(),
        });
        std::thread::spawn(move || ingress::run(&handle, &config, &flag, &gate, &known));
    }
    {
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        std::thread::spawn(move || reap(&handle, &config, &flag));
    }
    {
        let (handle, config, flag, gate) =
            (handle.clone(), config.clone(), flag.clone(), gate.clone());
        let settings = settings.clone();
        std::thread::spawn(move || {
            // Never ahead of a Stop the journal held at start.
            gate.wait();
            if let Some(copies) = copies.take() {
                telegram::run(&handle, &config, &flag, &settings, copies);
            } else {
                app_home::run(&handle, &config, &flag, &settings);
            }
        });
    }
    {
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        std::thread::spawn(move || gateway::run(&handle, &config, &flag));
    }
    {
        let (handle, config) = (handle.clone(), config.clone());
        std::thread::spawn(move || moved::run(&handle, &config));
    }
    if config.alerts.is_some() {
        let state = alert_store::load(&config)?;
        let (handle, config, flag, identity, reports, crossing) = (
            handle.clone(),
            config.clone(),
            flag.clone(),
            standing.clone(),
            reports.clone(),
            crossing.clone(),
        );
        std::thread::spawn(move || {
            alerts::run(
                &handle,
                &config,
                &flag,
                identity.as_ref(),
                &reports,
                crossing.as_deref(),
                state,
            );
        });
    }
    let publisher = publication::configured(
        config.matrix_publication.as_ref(),
        config.publication_socket.as_ref(),
    )?
    .map(|(cfg, path)| {
        let (human, conversation) = (&config.human, &config.conversation.id);
        publication::Publisher::open(cfg, &config.dir, human, conversation)
            .map(|publisher| (Arc::new(publisher), path))
    })
    .transpose()?;
    if let Some(app) = app.clone() {
        let core = config.dir.join("core.sqlite");
        let writer = app_writer(&config)?.followed(&config.conversation, core, &config.status);
        // Before the socket serves: nothing is published that it does not see.
        let echoes = (publisher.as_ref())
            .map(|(publisher, _)| publication::Echoes::of(publisher))
            .transpose()?;
        let (handle, config, space) = (
            handle.clone(),
            config.clone(),
            core_config(&config).id_space,
        );
        std::thread::spawn(move || stream::run(&handle, &config, &space, &app, writer, echoes));
    }
    if let Some(identity) = standing.clone() {
        let (handle, config) = (handle.clone(), config.clone());
        std::thread::spawn(move || identity.watch(&handle, &config));
    }
    {
        let (handle, dir) = (handle.clone(), config.dir.clone());
        std::thread::spawn(move || voice::watch(&handle, &dir));
    }
    {
        let (handle, config, reports) = (handle.clone(), config.clone(), reports.clone());
        let asked = EntryLauncher::of(&config, &settings)?;
        std::thread::spawn(move || {
            binding::watch(&handle, &config, &reports, |harness| asked.body(harness));
        });
    }
    {
        let (handle, config) = (handle.clone(), config.clone());
        std::thread::spawn(move || maintenance::watch(&handle, &config));
    }
    if let Some((publisher, path)) = publisher {
        let listener = door::open(&path)?;
        let socket = Arc::new(publication::Socket {
            handle: handle.clone(),
            config: config.clone(),
            flag: flag.clone(),
            gate: gate.clone(),
            unverified: {
                let reports = reports.clone();
                Box::new(move || binding::read(&reports)?.unverified)
            },
            publisher,
        });
        std::thread::spawn(move || publication::serve(&listener, &socket));
    }
    if let Some(path) = &config.door {
        let listener = door::open(path)?;
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        let key = ConversationKey::new(&config.conversation.id);
        if let Some(Err(e)) = flag.with(|s| s.say_door(&key, path)) {
            eprintln!("daimon-entry: where its door is was not written: {e}");
        }
        std::thread::spawn(move || door::serve(&listener, &handle, &config, &flag, &bell));
    }
    let listener = TcpListener::bind(&config.status).map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    {
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        let home = config.conversation.id.clone();
        let (crossing, reports) = (crossing.clone(), reports.clone());
        let switching = switch::Switching {
            home: home.clone(),
            harnesses,
        };
        std::thread::spawn(move || {
            http::serve(&listener, move |req| {
                operator::serve(&handle, &home, control.as_deref(), req)
                    .or_else(|| sessions::serve(&handle, &home, control.as_deref(), req))
                    .or_else(|| maintenance::serve(&handle, &home, control.as_deref(), req))
                    .or_else(|| deliveries::serve(&handle, &home, control.as_deref(), req))
                    .or_else(|| {
                        let told = || app_writer(&config)?.told();
                        stream_point::serve(&handle, app.as_ref(), told, control.as_deref(), req)
                    })
                    .or_else(|| switch::serve(&handle, &switching, control.as_deref(), req))
                    .unwrap_or_else(|| {
                        status(
                            &handle,
                            &flag,
                            &config,
                            &StatusView {
                                reports: &reports,
                                standing: standing.as_deref(),
                                app: app.as_deref(),
                                settings: &settings,
                                limits: &limits,
                                crossing: crossing.as_deref(),
                            },
                            req,
                        )
                    })
            });
        });
    }
    let mut ready = std::fs::File::create(&config.ready_file).map_err(|e| e.to_string())?;
    let _ = writeln!(
        ready,
        "{}",
        json!({ "status": addr.to_string(), "pid": std::process::id() })
    );
    if let Some(c) = &crossing {
        c.watch_serving(&handle, &config.conversation.id);
    }
    host.run(|| false).map_err(|e| e.to_string())?;
    if crossing.is_some_and(|c| daimon_core::Successor::serves_projects(&*c) == Some(false)) {
        ledger::tell_before_it_leaves(&host.core, &config, &flag, &reports);
    }
    // Everything of it is in its stores; its other threads end with it.
    std::process::exit(crossing::CROSSES);
}

/// The writer of the app's stream, for this conversation.
fn app_writer(config: &Config) -> Result<stream::Writer, String> {
    let app = config.app_stream.as_ref().ok_or("no app_stream")?;
    stream::Writer::new(&app.store, &config.human, &config.conversation.id)
}

/// The entry serves with or without the owner's MCP servers and plugins: one
/// left out is named here with its reason and `ok` stays true.
fn health(
    reports: &Reports,
    standing: Option<&identity::Identity>,
    role: Option<&role::Role>,
) -> serde_json::Value {
    let mut health = json!({ "ok": true, "processes": reports.processes() });
    if let Some(identity) = standing {
        health["standing_identity"] = identity.health();
        if let Some(bytes) = identity.own_text_bytes() {
            health["own_text_bytes"] = bytes.into();
        }
    }
    if let Some(role) = role {
        health["role"] = role.health();
    }
    reports.add(&mut health);
    match binding::stands(reports) {
        binding::Stands::Unknown | binding::Stands::Without => {}
        binding::Stands::Verified => health["matrix_body"] = json!({ "state": "verified" }),
        binding::Stands::Lost(since, why) => {
            health["matrix_body"] = json!({ "state": "unverified", "since": since, "reason": why });
        }
    }
    health
}

struct StatusView<'a> {
    reports: &'a Reports,
    standing: Option<&'a identity::Identity>,
    app: Option<&'a stream_point::Switch>,
    settings: &'a settings::Settings,
    limits: &'a Limits,
    crossing: Option<&'a crossing::Crossing>,
}

/// The project of the conversation, what holds a change of it, and the
/// conversations it keeps for others: how each stands, and how many files of
/// history their sessions left and their size, which nothing deletes.
fn projects_health(core: &Core, home: &ConversationId) -> serde_json::Value {
    let kept = core.projects_of(home);
    let files = kept.iter().flat_map(|p| &p.transcripts);
    let sizes: Vec<u64> = files
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .collect();
    json!({
        "conversation": core.project_stands(home),
        "kept": kept,
        "resident": kept.iter().filter(|p| p.resident).count(),
        "sessions": kept.iter().map(|p| p.sessions).sum::<usize>(),
        "history_files": sizes.len(),
        "history_bytes": sizes.iter().sum::<u64>(),
    })
}

fn status(
    handle: &HostHandle,
    flag: &Flag,
    config: &Config,
    view: &StatusView<'_>,
    req: &http::Request,
) -> (u16, String) {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/health") => {
            let mut h = health(view.reports, view.standing, config.role.as_ref());
            // The switch of a topic that opens by itself (#1778), as the gate reads it.
            h["new_topic_door"] = flag
                .with(|s| s.new_topics(now()))
                .and_then(Result::ok)
                .unwrap_or_else(|| json!("the flag store could not be read"));
            if !config.open_at_birth.is_empty() {
                h["open_at_birth"] = json!(config.open_at_birth);
            }
            if let Some(app) = view.app {
                h["app_stream"] = app.health();
            }
            // The person's last pause of everything on this host.
            h["pause"] = json!(flag.with(|s| s.pause()).and_then(Result::ok).flatten());
            // Which release serves, and why not yet the one that is to.
            h["release"] = view.crossing.map_or_else(
                || json!({ "error": "not started by start-topic: it follows no release" }),
                |c| c.health(handle),
            );
            // Compact topic state for dashboard, activity cards and topic catalogue (#2042).
            let home_id = ConversationId::new(&config.conversation.id);
            if let Some(Some(ts)) = call(handle, move |core, _| core.topic_status(&home_id)) {
                let chosen = view.settings.get();
                h["topic"] = status::topic_snapshot(
                    &ts,
                    daimon_core::ids::Timestamp(now()),
                    config,
                    view.reports,
                    &chosen,
                );
            }
            // The rollback gate (#1823): a binary without the wake class would
            // resume these goals earlier; hold or pause them before a
            // downgrade. Only an explicit `safe: true` clears one: a core
            // that cannot answer says so (SabioAstra r2).
            h["rollback"] = match call(handle, |core, _| core.goals_waiting_behind_routine()) {
                Some(goals) => json!({
                    "safe": goals.is_empty(),
                    "goals_waiting_behind_routine": goals,
                }),
                None => json!({ "safe": false, "error": "the core did not answer" }),
            };
            let home = ConversationId::new(&config.conversation.id);
            // The loop brake's automatic limit (#1886), of the harness it is on now.
            let on = home.clone();
            let harness = call(handle, move |core, _| {
                let obs = core.observe();
                let held = alerts::holders(&obs, on.as_str());
                let mut all = obs.conversations.into_iter();
                let harness = all.find(|c| c.id == on).and_then(|c| c.harness);
                (harness, held)
            });
            let (harness, held) = harness.unwrap_or_default();
            // The sessions that wait for a process.
            h["held"] = json!(held);
            h["automatic_limit"] = automatic_limit_health(
                config,
                view.limits,
                &harness.unwrap_or_else(|| config.conversation.harness.clone()),
            );
            h["projects"] = call(handle, move |core, _| projects_health(core, &home))
                .unwrap_or_else(|| json!({ "error": "the core did not answer" }));
            // What each compaction lost and was given back (#1914).
            h["compactions"] = json!(call(handle, |core, _| core.compactions()));
            (200, h.to_string())
        }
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

    /// A session runs the adapter of its own harness; `adapters` may not
    /// name the harness `adapter` serves; a harness with no adapter has no
    /// worker command.
    /// Only a home that is the paired human's own chat, with nothing published
    /// to anybody else, is shown to them alone.
    #[test]
    fn only_a_private_chat_is_shown_to_its_person_alone() {
        let config = |home: &str, audience: Option<&[&str]>| -> Config {
            let mut c = serde_json::json!({
                "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
                "conversation": {"id": home, "name": "n", "harness": "h"},
                "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot",
                "status": "127.0.0.1:0", "ready_file": "/tmp/r", "human": "100",
                "being": "b", "embodiment": "e"
            });
            if let Some(audience) = audience {
                c["matrix_publication"] = serde_json::json!({
                    "surface_ref": "s", "audience": audience, "signing_key_file": "/k"
                });
            }
            serde_json::from_value(c).unwrap_or_else(|e| panic!("{e}"))
        };
        let alone = Some(HumanId::new("100"));
        let theirs = "human:telegram:100";
        assert_eq!(only_reader(&config("100:8", None)), alone);
        assert_eq!(only_reader(&config("100:8", Some(&[theirs]))), alone);
        let shared: &[&str] = &[theirs, "human:telegram:200"];
        assert_eq!(only_reader(&config("100:8", Some(shared))), None);
        for home in ["-100:8", "-100100:8", "200:8", "100", "home"] {
            assert_eq!(only_reader(&config(home, None)), None, "{home}");
        }
    }

    /// The configuration of a being that is only in the app, with `more` on it.
    fn in_app(more: &serde_json::Value) -> Config {
        let mut c = json!({
            "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": "/tmp/f", "status": "127.0.0.1:0", "ready_file": "/tmp/r",
            "human": "100", "being": "b", "embodiment": "e",
            "app_home": "100:1", "app_stream": {"store": "/tmp/s"}
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            c[key] = value.clone();
        }
        c.as_object_mut()
            .unwrap_or_else(|| panic!("an object"))
            .retain(|_, v| !v.is_null());
        serde_json::from_value(c).unwrap_or_else(|e| panic!("{e}"))
    }

    /// A conversation is shown on Telegram or in the app: one of them, whole.
    #[test]
    fn a_being_has_one_home() {
        assert_eq!(config().check_home(), Ok(()));
        assert_eq!(in_app(&json!({})).check_home(), Ok(()));
        for (more, why) in [
            (json!({"app_home": null}), "neither"),
            (json!({"telegram": "http://127.0.0.1:1/bot"}), "one home"),
            (json!({"relay_secret": "/s"}), "no relay"),
            (json!({"app_stream": null}), "would not show"),
            (json!({"app_home": "200:1"}), "the general of 100:8"),
            (json!({"app_home": "100"}), "CHAT:THREAD"),
            (json!({"app_home": "100:x"}), "CHAT:THREAD"),
        ] {
            let said = in_app(&more).check_home();
            assert!(
                said.as_ref().is_err_and(|e| e.contains(why)),
                "{more}: {said:?}"
            );
        }
    }

    /// What a conversation of such a being says on its own goes to the general
    /// of the app; an answer to an update of Telegram would too.
    #[test]
    fn without_telegram_home_is_the_app() {
        let config = in_app(&json!({}));
        for message in [None, Some(7)] {
            let home = ingress::home(&config, message);
            assert_eq!(home.surface, daimon_core::model::Surface::Web);
            assert_eq!((home.conversation.as_str(), home.message), ("100:1", None));
        }
        let mut core = Core::open(
            Store::memory().unwrap_or_else(|e| panic!("{e}")),
            core_config(&config),
            Timestamp(1),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        prepare(&mut core, &config, None).unwrap_or_else(|e| panic!("{e}"));
        let id = ConversationId::new("100:8");
        assert_eq!(ingress::home_of(&core, &id), ingress::home(&config, None));
    }

    /// In the app the reader is who the being's description says is its person,
    /// by any of their names. One published to anybody else is not theirs alone.
    #[test]
    fn in_the_app_the_only_reader_is_the_paired_person() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let file = dir.path().join("human.json");
        let described = json!({"name": "P", "identifiers": [
            {"client": "web", "id": "100"}, {"client": "local", "id": "u-1"}]});
        std::fs::write(&file, described.to_string()).unwrap_or_else(|e| panic!("{e}"));
        let to = |audience: &[&str]| {
            only_reader(&in_app(&json!({
                "conversation": {"id": "-900:8", "name": "n", "harness": "h"},
                "human_identity": file,
                "matrix_publication": {"surface_ref": "s", "audience": audience, "signing_key_file": "/k"}
            })))
        };
        let alone = Some(HumanId::new("100"));
        assert_eq!(only_reader(&in_app(&json!({}))), alone);
        assert_eq!(to(&["human:local:u-1"]), alone);
        assert_eq!(to(&["human:web:100", "human:local:u-1"]), alone);
        assert_eq!(to(&["human:local:u-1", "human:local:u-2"]), None);
        assert_eq!(to(&["human:local:u-2"]), None);
        assert_eq!(to(&["human:telegram:100"]), None);
    }

    #[test]
    fn each_harness_runs_its_own_adapter() {
        let mut c = config();
        c.adapters.insert(
            "other".into(),
            serde_json::from_value(json!({"program": "other-adapter", "profile": "app-server",
                "args": ["--option", "model=openai:sol"], "mcp_servers": "/m.json"}))
            .unwrap_or_else(|e| panic!("{e}")),
        );
        let launcher = EntryLauncher {
            adapters: c.harness_adapters().unwrap_or_else(|e| panic!("{e}")),
            state_dir: "/s".into(),
            attachments: "/a".into(),
            running: Arc::default(),
            settings: Arc::default(),
            units: None,
        };
        assert_eq!(launcher.harnesses(), ["h", "other"]);
        let argv = |harness: &str| {
            launcher
                .command(&SessionId::new("x"), &HarnessName::new(harness))
                .map(|cmd| {
                    std::iter::once(cmd.get_program())
                        .chain(cmd.get_args())
                        .map(|a| a.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                })
        };
        let other = argv("other").unwrap_or_default();
        assert_eq!(other[0], "other-adapter");
        assert!(
            other.windows(2).any(|w| w == ["--harness", "other"]),
            "{other:?}"
        );
        assert!(
            other.windows(2).any(|w| w == ["--mcp-servers", "/m.json"]),
            "{other:?}"
        );
        let home = argv("h").unwrap_or_default();
        assert_eq!(home[0], "a");
        assert!(!home.iter().any(|a| a == "--mcp-servers"), "{home:?}");
        assert!(argv("unknown").is_none());
        c.adapters.insert("h".into(), c.adapter.clone());
        assert!(
            c.harness_adapters().is_err(),
            "two adapters for one harness"
        );
    }

    /// The health reads what the adapter started last wrote in the state
    /// directory its own arguments give it: never another adapter's, nor what
    /// an earlier entry's left. Nothing of it is touched.
    #[test]
    fn the_health_reads_the_report_of_the_adapter_that_runs() {
        let root = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (shared, own) = (root.path().join("adapter"), root.path().join("own"));
        let write = |dir: &Path, name: &str, body: serde_json::Value, at: SystemTime| {
            std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{e}"));
            let mut file = std::fs::File::create(dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            file.write_all(body.to_string().as_bytes())
                .and_then(|()| file.set_modified(at))
                .unwrap_or_else(|e| panic!("{e}"));
        };
        let mut c = config();
        c.adapter.mcp_servers = Some("/m.json".into());
        c.adapter.plugins = vec!["/p".into()];
        // The word as another option's value is not the option.
        let args = json!([
            "--native-arg",
            "--state-dir",
            "--state-dir",
            own,
            "--native-arg",
            "x"
        ]);
        let other = json!({"program": "o", "profile": "p", "mcp_servers": "/m.json", "args": args});
        let other = serde_json::from_value(other).unwrap_or_else(|e| panic!("{e}"));
        c.adapters.insert("other".into(), other);
        let launcher = EntryLauncher {
            adapters: c.harness_adapters().unwrap_or_else(|e| panic!("{e}")),
            state_dir: shared.clone(),
            attachments: "/a".into(),
            running: Arc::default(),
            settings: Arc::default(),
            units: None,
        };
        let reports = launcher.reports();
        let health = || {
            let mut health = json!({});
            reports.add(&mut health);
            health
        };
        let unknown = "not reported by the adapter";
        let theirs = json!({"harness": "other", "servers": ["s"]});
        let skills = json!({"harness": "other", "skills": ["k"]});
        write(
            &own,
            "mcp-servers.json",
            theirs.clone(),
            SystemTime::UNIX_EPOCH,
        );
        let none = json!({"mcp_servers": unknown, "plugins": unknown});
        assert_eq!(health(), none);
        // Asking for its command does not start it.
        let other = HarnessName::new("other");
        assert!(launcher.command(&SessionId::new("x"), &other).is_some());
        assert_eq!(health(), none);
        launcher.started(&other);
        assert_eq!(
            health(),
            json!({"mcp_servers": unknown}),
            "an earlier entry's"
        );
        assert!(own.join("mcp-servers.json").exists());
        write(&own, "mcp-servers.json", theirs.clone(), SystemTime::now());
        write(&own, "skills.json", skills.clone(), SystemTime::now());
        assert_eq!(health(), json!({"mcp_servers": theirs, "skills": skills}));
        // The seat of a pool is not of the health; what a router chose is.
        let seat = json!({"harness": "other", "slot": "s1"});
        write(&own, "seat.json", seat, SystemTime::now());
        assert_eq!(health(), json!({"mcp_servers": theirs, "skills": skills}));
        let seat = json!({"harness": "other", "slot": "own", "names": "route"});
        write(&own, "seat.json", seat.clone(), SystemTime::now());
        assert_eq!(health()["seat"], seat);
        // In one directory, what another harness wrote is not this one's.
        let mine = json!({"harness": "h", "servers": []});
        write(&shared, "mcp-servers.json", mine.clone(), SystemTime::now());
        write(&shared, "skills.json", skills, SystemTime::now());
        let plugins = json!({"harness": "other", "plugins": []});
        write(&shared, "plugins.json", plugins, SystemTime::now());
        std::thread::sleep(Duration::from_millis(50));
        launcher.started(&HarnessName::new("h"));
        assert_eq!(
            health(),
            json!({"mcp_servers": unknown, "plugins": unknown})
        );
        write(&shared, "mcp-servers.json", mine.clone(), SystemTime::now());
        assert_eq!(health(), json!({"mcp_servers": mine, "plugins": unknown}));
        // The same harness started again, and wrote nothing yet.
        std::thread::sleep(Duration::from_millis(50));
        launcher.started(&HarnessName::new("h"));
        assert_eq!(
            health(),
            json!({"mcp_servers": unknown, "plugins": unknown})
        );
    }

    /// The automatic limit is of the account of each harness (#1886), as its
    /// adapter tells it. A written one is for all, and the health tells the two
    /// apart.
    #[test]
    fn the_automatic_limit_is_computed_from_the_account_unless_written() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let mut c = config();
        c.adapters.clear();
        for (name, said) in [
            ("h", r#"{"account_pool":"yes"}"#),
            ("outside", r#"{"account_pool":"no"}"#),
            ("unsure", r#"{"account_pool":"may_be"}"#),
            ("silent", r#"{"model":null}"#),
        ] {
            use std::os::unix::fs::PermissionsExt as _;
            let program = dir.path().join(name);
            std::fs::write(&program, format!("#!/bin/sh\necho '{said}'\n"))
                .and_then(|()| {
                    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))
                })
                .unwrap_or_else(|e| panic!("{e}"));
            let adapter: AdapterFile =
                serde_json::from_value(json!({"program": program, "profile": "p"}))
                    .unwrap_or_else(|e| panic!("{e}"));
            if name == "h" {
                c.adapter = adapter;
            } else {
                c.adapters.insert(name.into(), adapter);
            }
        }
        let launcher = EntryLauncher::of(&c, &Arc::default()).unwrap_or_else(|e| panic!("{e}"));
        let limits = launcher.limits(&c);
        for (harness, value, why) in [
            ("h", 200, "is of the pool"),
            ("outside", 500, "is not of the pool"),
            ("unsure", 200, "cannot be told"),
            ("silent", 200, "did not say"),
        ] {
            let health = automatic_limit_health(&c, &limits, harness);
            assert_eq!(
                (limits[harness].0, &health["value"]),
                (value, &json!(value))
            );
            assert_eq!(health["from"], "computed");
            assert!(health["why"].as_str().is_some_and(|w| w.contains(why)));
        }
        c.core.automatic_limit = Some(7);
        assert!(launcher.limits(&c).is_empty() && core_config(&c).automatic_limit == 7);
        let health = automatic_limit_health(&c, &Limits::new(), "outside");
        assert_eq!(
            (&health["value"], &health["from"]),
            (&json!(7), &json!("written in entry.json"))
        );
    }

    /// A start whose configuration has no adapter for the harness the
    /// conversation is bound to is refused, and switches nothing: this is
    /// what a changed `conversation.harness` on an existing conversation
    /// meets (the store keeps its harness).
    #[test]
    fn a_start_without_an_adapter_for_the_bound_harness_is_refused() {
        let c = config();
        let mut core = Core::open(
            Store::memory().unwrap_or_else(|e| panic!("{e}")),
            core_config(&c),
            Timestamp(1_000),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        bind_home(&mut core, &c, None, Timestamp(1_001), new_home(&c))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(bound_harness_served(&core, &c, &["h".into()]).is_ok());
        // The operator edited the configuration to another harness only.
        let mut edited = c.clone();
        edited.conversation.harness = "other".into();
        bind_home(
            &mut core,
            &edited,
            None,
            Timestamp(1_002),
            new_home(&edited),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let refused = bound_harness_served(&core, &edited, &["other".into()]).unwrap_err();
        assert!(
            refused.contains("is on harness h") && refused.contains("Nothing was switched"),
            "{refused}"
        );
        let view = core.observe().conversations.remove(0);
        assert_eq!(
            (view.harness.as_deref(), view.revision),
            (Some("h"), 1),
            "switched at the start"
        );
        // With the bound harness's adapter kept (in `adapters`), it starts.
        assert!(bound_harness_served(&core, &edited, &["other".into(), "h".into()]).is_ok());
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
