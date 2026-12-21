//! Attention in the production entry (#1823 P3, design §5.6, §5.7, §9.4):
//! the shared driver of `daimon-attention` for the conversation this entry
//! serves, **off until a machine-checked transfer proof exists**.
//!
//! The proof, checked by the entry and never asserted by an operator:
//!
//! 1. the flag names this core the owner, at owner revision *r*;
//! 2. the module record holds a *verified* import receipt for the
//!    configured held producer, hold generation and source binding, made
//!    under owner revision *r* (`daimon-entry attention import`, then
//!    `verify`, offline under the writer lock);
//! 3. the flag store's producer hold is taken for this core at *r*
//!    ([`daimon_engine_flag::FlagStore::take_hold`]): published and not
//!    released, at that generation and binding, no handover in progress, and
//!    the held producer has no admission in flight (held *and drained*), all
//!    in one transaction.
//!
//! A missing, stale or unreadable proof keeps attention off, with the reason
//! in health; it is checked again every few seconds. While attention is
//! active the held producer cannot be released (the flag refuses), and each
//! step runs under a direct admission whose owner revision must still be
//! *r*; a moved conversation turns attention off. Giving the transfer back
//! (`give_back`, paused and settled) clears the receipt's verification and
//! the take, so the other producer may be released.
//!
//! Status: `GET /v1/attention` (and `/v1/health` → `attention`). Controls
//! with the operator's secret: `POST /v1/attention` `{op: status | pause |
//! resume | reconcile | give_back, generation?, batch?, again?}`. CLI:
//! `daimon-entry attention <config.json> status | pause | resume
//! --generation N | reconcile --batch ID [--again] --generation N |
//! give-back --generation N` (to the running entry) and `import FILE |
//! verify FILE | export --generation N --binding B` (offline, while the
//! entry is stopped).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use daimon_attention::AttentionConfig;
use daimon_attention::driver::{self, Admitted, CoreCall, CoreStep, Ownership, StepError, Stepped};
use daimon_attention::transfer::{self, Binding};
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::{Core, Store};
use daimon_engine_flag::{ConversationKey, Engine, FlagStore, ProducerHold};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{Config, Flag, call, http, now, operator};

/// How often a missing proof is checked again.
const RECHECK_MS: u64 = 2_000;

/// The held producer whose hold is the proof.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transfer {
    /// The engine whose producer is held (the old engine).
    #[serde(default = "old")]
    pub producer: String,
    /// Its hold generation.
    pub generation: u64,
    /// The source binding it holds.
    pub binding: String,
}

fn old() -> String {
    "old".into()
}

/// Who authorized this standing attention (design §5.6).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Authority {
    /// Who.
    pub by: String,
    /// The retained original that authorized it.
    pub original_ref: String,
    /// A note.
    #[serde(default)]
    pub note: Option<String>,
}

/// The entry's `attention`: the module's settings (`interval_ms`,
/// `stuck_after_ms`, `max_wakes_per_hour`, `batch`, `backlog`, `sources`;
/// a source may name an absolute `instructions_file`, pinned by digest),
/// plus how it answers, who authorized it and the transfer it starts from.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct EntryAttention {
    /// Reactions stay inside the conversation (`internal`, the only value).
    #[serde(default = "internal")]
    pub answer: String,
    /// Who authorized it.
    pub authority: Authority,
    /// The held producer.
    pub transfer: Transfer,
    /// The module's settings.
    #[serde(flatten)]
    pub module: Map<String, Value>,
}

fn internal() -> String {
    "internal".into()
}

const SETTINGS: [&str; 6] = [
    "interval_ms",
    "stuck_after_ms",
    "max_wakes_per_hour",
    "batch",
    "backlog",
    "sources",
];

impl EntryAttention {
    /// The module configuration of `conversation`, validated, with each
    /// instructions file read and pinned by its digest.
    pub fn module(&self, conversation: &str) -> Result<AttentionConfig, String> {
        if self.answer != "internal" {
            return Err(format!(
                "attention.answer {:?}: only internal is supported",
                self.answer
            ));
        }
        let a = &self.authority;
        if a.by.trim().is_empty()
            || a.original_ref.trim().is_empty()
            || a.by.len() > 128
            || a.original_ref.len() > 128
        {
            return Err(
                "attention.authority needs by and original_ref (each at most 128 bytes)".into(),
            );
        }
        let t = &self.transfer;
        if t.producer != "old" || t.generation == 0 || t.binding.is_empty() || t.binding.len() > 256
        {
            return Err(
                "attention.transfer: producer old, generation from 1, a binding of 1 to 256 bytes"
                    .into(),
            );
        }
        let mut m = self.module.clone();
        if let Some(k) = m.keys().find(|k| !SETTINGS.contains(&k.as_str())) {
            return Err(format!("attention: unknown field {k}"));
        }
        if let Some(Value::Array(sources)) = m.get_mut("sources") {
            for s in sources.iter_mut() {
                let Some(obj) = s.as_object_mut() else {
                    continue;
                };
                if let Some(file) = obj.remove("instructions_file") {
                    let path = file
                        .as_str()
                        .map(Path::new)
                        .filter(|p| p.is_absolute())
                        .ok_or("attention: instructions_file must be an absolute path")?;
                    let bytes = std::fs::read(path)
                        .map_err(|e| format!("instructions {}: {e}", path.display()))?;
                    obj.insert(
                        "instructions_version".into(),
                        json!(daimon_attention::config::instructions_version(&bytes)),
                    );
                }
            }
        }
        m.insert("conversation".into(), json!(conversation));
        let note = a
            .note
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        m.insert(
            "provenance".into(),
            json!(format!("{} (original {}){note}", a.by, a.original_ref)),
        );
        let config: AttentionConfig =
            serde_json::from_value(Value::Object(m)).map_err(|e| format!("attention: {e}"))?;
        config.validate().map_err(|e| format!("attention: {e}"))?;
        Ok(config)
    }
}

enum State {
    Off { reason: String, checked_at: u64 },
    Active { epoch: u64, hold: ProducerHold },
}

/// Attention for the served conversation: its activation by proof, and the
/// right to write its record.
pub(crate) struct Attention {
    pub config: AttentionConfig,
    transfer: Transfer,
    key: ConversationKey,
    flag: Arc<Flag>,
    handle: HostHandle,
    state: Mutex<State>,
}

fn producer(t: &Transfer) -> Engine {
    Engine::parse(&t.producer).unwrap_or(Engine::Old)
}

struct Release(Arc<Flag>, u64);

impl Drop for Release {
    fn drop(&mut self) {
        let _ = self.0.with(|s| s.release_direct(self.1));
    }
}

impl Attention {
    pub fn new(
        config: AttentionConfig,
        transfer: Transfer,
        flag: Arc<Flag>,
        handle: HostHandle,
    ) -> Self {
        Self {
            key: ConversationKey::new(&config.conversation),
            config,
            transfer,
            flag,
            handle,
            state: Mutex::new(State::Off {
                reason: "not checked yet".into(),
                checked_at: 0,
            }),
        }
    }

    /// Checks the proof and takes the hold: the owner revision and the hold.
    fn activate(&self) -> Result<(u64, ProducerHold), String> {
        let owner = self
            .flag
            .with(|s| s.owner(&self.key))
            .ok_or("the flag store cannot be read")?
            .map_err(|e| e.to_string())?;
        if owner.engine != Engine::New {
            return Err(format!("the flag names {} the owner", owner.engine));
        }
        let c = self.config.clone();
        let receipt = call(&self.handle, move |core, _| transfer::receipt(core, &c))
            .ok_or("the core is stopping")?
            .ok_or("no inventory was imported (daimon-entry attention import, then verify)")?;
        let t = &self.transfer;
        if (
            receipt.producer.as_str(),
            receipt.generation,
            receipt.binding.as_str(),
        ) != (t.producer.as_str(), t.generation, t.binding.as_str())
        {
            return Err(format!(
                "the import is for {} generation {} binding {}, not the configured transfer",
                receipt.producer, receipt.generation, receipt.binding
            ));
        }
        if receipt.verified_at.is_none() {
            return Err("the imported inventory is not verified".into());
        }
        if receipt.owner_revision != owner.revision {
            return Err(format!(
                "the import was made at owner revision {}, the owner is at {}",
                receipt.owner_revision, owner.revision
            ));
        }
        let taken = self
            .flag
            .with(|s| {
                s.take_hold(
                    &self.key,
                    producer(t),
                    (t.generation, &t.binding),
                    (Engine::New, owner.revision),
                    now(),
                )
            })
            .ok_or("the flag store cannot be read")?
            .map_err(|e| e.to_string())?;
        match taken {
            Ok(hold) => Ok((owner.revision, hold)),
            Err(refusal) => Err(format!("the producer hold is no proof: {refusal}")),
        }
    }

    fn off(&self, reason: String) {
        if let Ok(mut s) = self.state.lock() {
            *s = State::Off {
                reason,
                checked_at: now(),
            };
        }
    }

    /// The epoch while active (checking the proof again when it is due).
    fn epoch(&self) -> Option<u64> {
        let mut s = self.state.lock().ok()?;
        match &*s {
            State::Active { epoch, .. } => Some(*epoch),
            State::Off { checked_at, .. } if now().saturating_sub(*checked_at) < RECHECK_MS => None,
            State::Off { .. } => {
                drop(s);
                let got = self.activate();
                s = self.state.lock().ok()?;
                match got {
                    Ok((epoch, hold)) => {
                        eprintln!(
                            "daimon-entry: attention active at owner revision {epoch} (hold generation {})",
                            hold.generation
                        );
                        *s = State::Active { epoch, hold };
                        Some(epoch)
                    }
                    Err(reason) => {
                        *s = State::Off {
                            reason,
                            checked_at: now(),
                        };
                        None
                    }
                }
            }
        }
    }

    /// `/v1/health` → `attention`, and `GET /v1/attention`.
    pub fn health(&self) -> Value {
        let (active, mut out) = match self.state.lock().as_deref() {
            Ok(State::Active { epoch, hold }) => {
                (true, json!({"owner_revision": epoch, "hold": hold}))
            }
            Ok(State::Off { reason, .. }) => (false, json!({"state": "off", "reason": reason})),
            Err(_) => (false, json!({"state": "off", "reason": "poisoned"})),
        };
        let c = self.config.clone();
        let module = call(&self.handle, move |core, now| {
            (
                daimon_attention::health::health(core, now, &c),
                transfer::receipt(core, &c),
            )
        });
        if let Some((module, receipt)) = module {
            if active && let (Value::Object(o), Value::Object(m)) = (&mut out, module) {
                o.extend(m);
            }
            out["receipt"] = json!(receipt);
        }
        out["transfer"] = json!({
            "producer": self.transfer.producer,
            "generation": self.transfer.generation,
            "binding": self.transfer.binding,
        });
        out
    }

    /// One operator control (`POST /v1/attention`).
    fn control(&self, body: &Value) -> (u16, String) {
        let op = body["op"].as_str().unwrap_or_default().to_string();
        if op == "status" {
            return (200, self.health().to_string());
        }
        let generation = body["generation"].as_u64();
        // Controls write the record under the same right as a step.
        let Some(admitted) = self.admit(&self.config.conversation) else {
            return answer(409, &format!("attention is off: {}", self.reason()));
        };
        let (c, epoch) = (self.config.clone(), admitted.epoch);
        let batch = body["batch"].as_str().map(str::to_string);
        let again = body["again"].as_bool().unwrap_or(false);
        let op2 = op.clone();
        let got = call(&self.handle, move |core, now| -> Result<u64, StepError> {
            match op2.as_str() {
                "pause" => driver::control(core, now, &c, epoch, true, generation),
                "resume" => driver::control(core, now, &c, epoch, false, generation),
                "reconcile" => driver::reconcile(
                    core,
                    now,
                    &c,
                    epoch,
                    batch.as_deref().unwrap_or_default(),
                    again,
                    generation.unwrap_or(u64::MAX),
                ),
                "give_back" => {
                    transfer::give_back(core, now, &c, epoch, generation.unwrap_or(u64::MAX))
                }
                other => Err(StepError::Body(format!("unknown op {other:?}"))),
            }
        });
        let result = match got {
            None => return answer(503, "the entry is stopping"),
            Some(Err(e)) => return answer(409, &e.to_string()),
            Some(Ok(g)) => g,
        };
        if op == "give_back" {
            let gave = self.flag.with(|s| {
                s.give_back_hold(&self.key, producer(&self.transfer), (Engine::New, epoch))
            });
            drop(admitted);
            self.off("given back: import and verify again to start".into());
            if !matches!(gave, Some(Ok(_))) {
                return answer(
                    500,
                    "the receipt was cleared but the hold was not given back; retry give_back",
                );
            }
        }
        (200, json!({"control_generation": result}).to_string())
    }

    fn reason(&self) -> String {
        match self.state.lock().as_deref() {
            Ok(State::Off { reason, .. }) => reason.clone(),
            Ok(State::Active { .. }) => "active".into(),
            Err(_) => "poisoned".into(),
        }
    }
}

impl Ownership for Attention {
    fn admit(&self, _conversation: &str) -> Option<Admitted> {
        let epoch = self.epoch()?;
        let id = self
            .flag
            .with(|s| s.try_direct(&self.key, Engine::New, now()))?
            .ok()??;
        let guard = Release(self.flag.clone(), id);
        let owner = self.flag.with(|s| s.owner(&self.key))?.ok()?;
        if owner.engine != Engine::New || owner.revision != epoch {
            drop(guard);
            self.off(format!(
                "the conversation moved (owner {} at revision {}); attention stopped",
                owner.engine, owner.revision
            ));
            return None;
        }
        Some(Admitted {
            epoch,
            guard: Box::new(guard),
        })
    }
}

/// The core on the host's thread, effects applied after each step.
struct HostCall(HostHandle);

impl CoreCall for HostCall {
    fn call(&self, f: CoreStep) -> Option<Result<Stepped, StepError>> {
        self.0.call(move |host: &mut daimon_core::host::Host| {
            let now = host.now();
            let r = f(&mut host.core, now);
            host.apply();
            r
        })
    }
}

/// Runs attention until the host is gone.
pub(crate) fn run(attention: &Arc<Attention>, handle: &HostHandle, config: &Config) {
    let pinner = driver::DirPinner {
        staging: config.dir.join("attention").join("staging"),
        store: config.attachments(),
    };
    let configs = [attention.config.clone()];
    driver::run(
        &HostCall(handle.clone()),
        &configs,
        attention.as_ref(),
        Some(&pinner),
        Duration::from_millis(250),
    );
}

fn answer(status: u16, error: &str) -> (u16, String) {
    (status, json!({ "error": error }).to_string())
}

/// `GET` and `POST /v1/attention`; `None`: another path.
pub(crate) fn serve(
    attention: Option<&Attention>,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if req.path != "/v1/attention" {
        return None;
    }
    let Some(attention) = attention else {
        return Some(answer(404, "attention is not configured"));
    };
    match req.method.as_str() {
        "GET" => Some((200, attention.health().to_string())),
        "POST" => {
            let Some(secret) = secret else {
                return Some(answer(
                    404,
                    "operator controls are off: the entry has no control_secret",
                ));
            };
            if !operator::authorized(secret, req.authorization.as_deref()) {
                return Some(answer(401, "not authorized"));
            }
            let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
                return Some(answer(400, "the body is not JSON"));
            };
            Some(attention.control(&body))
        }
        _ => Some(answer(405, "GET or POST")),
    }
}

// ---- CLI -------------------------------------------------------------------

/// `daimon-entry attention <config.json> …`: the exit code says how it went
/// (0 done, 1 refused or failed, 2 a bad invocation).
pub(crate) fn cli(args: &[String]) -> i32 {
    match cli_inner(args) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry attention: {e}");
            code
        }
    }
}

const USAGE: &str = "usage: daimon-entry attention <config.json> status | pause | resume --generation N | reconcile --batch ID [--again] --generation N | give-back --generation N | import FILE | verify FILE | export --generation N --binding B";

fn flag_value<'a>(rest: &'a [String], name: &str) -> Option<&'a str> {
    rest.iter()
        .position(|a| a == name)
        .and_then(|i| rest.get(i + 1))
        .map(String::as_str)
}

fn cli_inner(args: &[String]) -> Result<String, (i32, String)> {
    let usage = || (2, USAGE.to_string());
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let (verb, rest) = rest.split_first().ok_or_else(usage)?;
    let config: Config = std::fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(|e| (2, format!("bad config: {e}")))?;
    let entry = config
        .attention
        .clone()
        .ok_or_else(|| (1, "the config has no attention".to_string()))?;
    let module = entry.module(&config.conversation.id).map_err(|e| (1, e))?;
    let generation = flag_value(rest, "--generation")
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|_| usage())?;
    match verb.as_str() {
        "status" | "pause" | "resume" | "reconcile" | "give-back" => {
            let mut body = json!({"op": verb.replace('-', "_")});
            if let Some(g) = generation {
                body["generation"] = json!(g);
            }
            if verb == "reconcile" {
                body["batch"] = json!(flag_value(rest, "--batch").ok_or_else(usage)?);
                body["again"] = json!(rest.iter().any(|a| a == "--again"));
            }
            online(&config, &body)
        }
        "import" | "verify" => {
            let file = rest.first().ok_or_else(usage)?;
            let bytes = std::fs::read(file).map_err(|e| (1, format!("inventory {file}: {e}")))?;
            offline(&config, |core, store, now| {
                let key = ConversationKey::new(&config.conversation.id);
                let owner = store.owner(&key).map_err(|e| e.to_string())?;
                if owner.engine != Engine::New {
                    return Err(format!(
                        "the flag names {} the owner of {key}",
                        owner.engine
                    ));
                }
                let b = Binding {
                    producer: entry.transfer.producer.clone(),
                    generation: entry.transfer.generation,
                    binding: entry.transfer.binding.clone(),
                    owner_revision: owner.revision,
                };
                let out = if verb == "import" {
                    json!(transfer::import(core, now, &module, &bytes, &b).map_err(unprepared)?)
                } else {
                    let v = transfer::verify(core, now, &module, &bytes, &b).map_err(unprepared)?;
                    if !v.clean {
                        return Err(format!("not clean: {}", json!(v)));
                    }
                    json!(v)
                };
                Ok(out.to_string())
            })
        }
        "export" => {
            let generation = generation.ok_or_else(usage)?;
            let binding = flag_value(rest, "--binding").ok_or_else(usage)?.to_string();
            offline(&config, |core, _, _| {
                let inv = transfer::export(core, &module, "new", generation, &binding)
                    .map_err(unprepared)?;
                serde_json::to_string_pretty(&inv).map_err(|e| e.to_string())
            })
        }
        _ => Err(usage()),
    }
}

fn unprepared(e: StepError) -> String {
    match e {
        StepError::Core(daimon_core::CoreError::UnknownConversation(_)) => {
            "the conversation is not in this entry's store yet: start the entry once (attention stays off), stop it, then import".into()
        }
        other => other.to_string(),
    }
}

/// Runs `f` on this entry's core and flag store while the entry is stopped:
/// the writer lock is taken first, so a running entry refuses it.
fn offline(
    config: &Config,
    f: impl FnOnce(&mut Core, &FlagStore, Timestamp) -> Result<String, String>,
) -> Result<String, (i32, String)> {
    let key = ConversationKey::new(&config.conversation.id);
    let store = FlagStore::open(&config.flag_store).map_err(|e| (1, e.to_string()))?;
    let _writer = crate::writer_lock(&config.flag_store, &key).map_err(|e| (1, e))?;
    let core_store =
        Store::open(&config.dir.join("core.sqlite")).map_err(|e| (1, e.to_string()))?;
    let mut core = Core::open(core_store, crate::core_config(config), Timestamp::now())
        .map_err(|e| (1, e.to_string()))?;
    f(&mut core, &store, Timestamp::now()).map_err(|e| (1, e))
}

/// Sends one control to the running entry.
fn online(config: &Config, body: &Value) -> Result<String, (i32, String)> {
    let secret = operator::control_secret(config)
        .map_err(|e| (1, e))?
        .ok_or_else(|| (1, "the entry has no control_secret".to_string()))?;
    let status = operator::ready_status(&config.ready_file).map_err(|e| (1, e))?;
    let auth = format!("Bearer {secret}");
    let headers = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
    ];
    match http::post(
        &format!("http://{status}/v1/attention"),
        &headers,
        body.to_string().as_bytes(),
        Duration::from_secs(30),
    ) {
        http::Sent::Answered { status: 200, body } => {
            Ok(String::from_utf8_lossy(&body).into_owned())
        }
        http::Sent::Answered { status, body } => Err((
            1,
            format!("refused ({status}): {}", String::from_utf8_lossy(&body)),
        )),
        http::Sent::Refused => Err((1, format!("the entry at {status} is not running"))),
        http::Sent::Unacknowledged => Err((1, "no answer from the entry".into())),
    }
}

#[cfg(test)]
#[path = "../tests/unit/attention.rs"]
mod tests;
