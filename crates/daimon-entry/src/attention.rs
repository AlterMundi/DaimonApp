//! Attention in the production entry (#1823 P3, design §5.6, §5.7, §9.4):
//! the shared driver of `daimon-attention` for the conversation this entry
//! serves, **off until a machine-checked transfer proof exists**.
//!
//! The proof, checked by the entry and never asserted by an operator:
//!
//! 1. the flag names this core the owner, at owner revision *r*;
//! 2. the configured `authority.original_ref` names a retained human
//!    original of this conversation (its id or its surface dedup key) in
//!    this core (design §5.6);
//! 3. the module record holds an *active* import receipt: verified, not
//!    given back, for the configured held producer, hold generation and
//!    source binding, made under owner revision *r* and for exactly the
//!    configured sources (`daimon-entry attention import`, then `verify`,
//!    offline under the writer lock);
//! 4. the flag store's producer hold is taken for this core at *r*
//!    ([`daimon_engine_flag::FlagStore::take_hold`]): published and not
//!    released, at that generation and binding, no handover in progress, and
//!    the held producer has no admission in flight (held *and drained*), all
//!    in one transaction. From its publication through its release the held
//!    producer gets no new bridge reservation.
//!
//! A missing, stale or unreadable proof keeps attention off, with the reason
//! in health; it is checked again every few seconds. Activation, every step,
//! every control and the hand-back take one exclusive right in this entry,
//! and every commit checks the active receipt again on the record it writes
//! (the module's inner check): a receipt given back or changed since is
//! never written past. Each step runs under a direct admission whose owner
//! revision must still be *r*; a moved conversation turns attention off,
//! and health reads the actual state at read time.
//!
//! Giving the transfer back (`give_back`, paused and settled) retires the
//! receipt in the core, then gives the hold back; when the second write
//! fails (or the entry stops between them) the next check completes it,
//! needing no receipt. The work stays in the record until a forward import
//! retires its export (`export`).
//!
//! Each source's instructions file is pinned by digest and its exact bytes
//! kept in the content store: every batch of the source attaches them.
//! Controls act on the whole conversation; a `source` scope is refused.
//!
//! A `matrix_inbox` source (#1823 P4) adds two things:
//!
//! - **One answering owner per feed, across processes.** Attention is
//!   active only while this process holds the answering lock of each
//!   configured inbox. The lock is keyed by (being, embodiment, channel) and
//!   lives beside the flag store, like the writer lock. Another holder keeps
//!   attention off, with the reason in health.
//! - **Replies.** A reply is reserved in the record, then dispatched once
//!   (`--respond`) under the same direct admission (and exclusive right),
//!   and its outcome is recorded. An ambiguous one is inspected each tick
//!   and never sent again.
//!
//! Status: `GET /v1/attention` (and `/v1/health` → `attention`). Controls
//! with the operator's secret: `POST /v1/attention` `{op: status | pause |
//! resume | reconcile | give_back | reply | reply_reconcile, generation?,
//! batch?, again?, source?, message?, text?, sent?}` (`source` names the
//! inbox of a reply; it never scopes pause or resume). CLI:
//! `daimon-entry attention <config.json> status | pause | resume
//! --generation N | reconcile --batch ID [--again] --generation N |
//! give-back --generation N | reply --source ID --message ID --text TEXT |
//! reply-reconcile --source ID --message ID (--sent | --unsent)
//! --generation N` (to the running entry), `import FILE | verify
//! FILE | export --generation N --binding B --out FILE` (offline, while the
//! entry is stopped; the files an inventory names travel in `FILE.files/`)
//! and `baseline` (what the sources show now, as an inventory's sources).

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use daimon_attention::AttentionConfig;
use daimon_attention::driver::{self, Admitted, CoreCall, CoreStep, Ownership, StepError, Stepped};
use daimon_attention::inbox;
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
                    // The exact bytes are attached to every batch of the
                    // source (kept in the content store by `instructions`).
                    obj.insert("instructions_bytes".into(), json!(bytes.len()));
                }
            }
        }
        m.insert("conversation".into(), json!(conversation));
        // Every commit checks the record's active transfer receipt.
        m.insert("transfer_required".into(), json!(true));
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

    /// Keeps the exact bytes of every instructions file in the content
    /// store `store` under its digest (review #1857 §5): each batch of its
    /// source attaches them. A file that changed since the configuration
    /// was read refuses (its version is pinned).
    pub fn instructions(&self, config: &AttentionConfig, store: &Path) -> Result<(), String> {
        let Some(Value::Array(sources)) = self.module.get("sources") else {
            return Ok(());
        };
        for s in sources {
            let (Some(id), Some(file)) = (
                s.get("id").and_then(Value::as_str),
                s.get("instructions_file").and_then(Value::as_str),
            ) else {
                continue;
            };
            let bytes = std::fs::read(file).map_err(|e| format!("instructions {file}: {e}"))?;
            let version = daimon_attention::config::instructions_version(&bytes);
            if config
                .source(id)
                .and_then(|c| c.instructions_version.as_deref())
                != Some(version.as_str())
            {
                return Err(format!(
                    "instructions {file} changed since the configuration was read"
                ));
            }
            let hex = version.trim_start_matches("sha256:");
            keep(store, hex, &bytes)?;
        }
        Ok(())
    }
}

/// Writes `bytes` as `<store>/<hex>` (owner-only) unless it is there,
/// verified either way.
fn keep(store: &Path, hex: &str, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = store.join(hex);
    let digest_of = |b: &[u8]| daimon_attention::config::instructions_version(b);
    if std::fs::read(&path).is_ok_and(|b| digest_of(&b) == format!("sha256:{hex}")) {
        return Ok(());
    }
    std::fs::create_dir_all(store).map_err(|e| e.to_string())?;
    let tmp = store.join(format!(".{hex}.tmp"));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

enum State {
    Off {
        reason: String,
        checked_at: u64,
    },
    Active {
        epoch: u64,
        hold: ProducerHold,
        /// The answering locks of the configured inboxes, held while active.
        _answering: Vec<std::fs::File>,
    },
}

/// The configured inboxes' answering keys: (being, embodiment, channel).
fn feeds(config: &AttentionConfig) -> Vec<(String, String, String)> {
    config
        .sources
        .iter()
        .filter_map(|s| match &s.kind {
            daimon_attention::SourceKind::MatrixInbox {
                owner, channel_id, ..
            } => Some((
                owner.being_ref.clone(),
                owner.embodiment_id.clone(),
                channel_id.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// The answering lock of one feed, beside the flag store: one answering
/// owner per (being, embodiment, channel) across processes (design §9.4
/// point 7). Its file is named by a digest of the three.
pub(crate) fn answering_lock(
    flag_store: &Path,
    (being, embodiment, channel): (&str, &str, &str),
) -> Result<std::fs::File, String> {
    let flag_store = std::fs::canonicalize(flag_store)
        .map_err(|e| format!("flag store {}: {e}", flag_store.display()))?;
    let digest = daimon_attention::config::instructions_version(
        format!("{being}\n{embodiment}\n{channel}").as_bytes(),
    );
    let hex = digest
        .trim_start_matches("sha256:")
        .get(..16)
        .unwrap_or_default();
    let name = format!("{}.answering-{hex}.lock", flag_store.display());
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&name)
        .map_err(|e| format!("answering lock {name}: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another process answers the Matrix feed {channel} of {embodiment} (answering lock {name}); one answering owner per feed"
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("answering lock {name}: {e}")),
    }
}

/// One writer of attention's record at a time in this entry (review #1857
/// §4): activation, every step, every control and the hand-back take it, so
/// a give-back cannot interleave with a step or a control admitted before
/// it. Its guard can be held across threads (it is part of an admission).
#[derive(Default)]
struct Exclusive(Arc<(Mutex<bool>, Condvar)>);

struct Held(Arc<(Mutex<bool>, Condvar)>);

impl Exclusive {
    fn take(&self) -> Option<Held> {
        let (lock, cv) = &*self.0;
        let mut busy = lock.lock().ok()?;
        while *busy {
            busy = cv.wait(busy).ok()?;
        }
        *busy = true;
        Some(Held(self.0.clone()))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let (lock, cv) = &*self.0;
        if let Ok(mut busy) = lock.lock() {
            *busy = false;
        }
        cv.notify_one();
    }
}

/// Attention for the served conversation: its activation by proof, and the
/// right to write its record.
pub(crate) struct Attention {
    pub config: AttentionConfig,
    transfer: Transfer,
    authority: String,
    key: ConversationKey,
    flag: Arc<Flag>,
    handle: HostHandle,
    state: Mutex<State>,
    exclusive: Exclusive,
    pinner: driver::DirPinner,
    flag_store: std::path::PathBuf,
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
        entry: &EntryAttention,
        flag: Arc<Flag>,
        handle: HostHandle,
        pinner: driver::DirPinner,
        flag_store: std::path::PathBuf,
    ) -> Self {
        Self {
            key: ConversationKey::new(&config.conversation),
            config,
            transfer: entry.transfer.clone(),
            authority: entry.authority.original_ref.clone(),
            flag,
            handle,
            state: Mutex::new(State::Off {
                reason: "not checked yet".into(),
                checked_at: 0,
            }),
            exclusive: Exclusive::default(),
            pinner,
            flag_store,
        }
    }

    fn owner(&self) -> Result<daimon_engine_flag::Owner, String> {
        self.flag
            .with(|s| s.owner(&self.key))
            .ok_or("the flag store cannot be read")?
            .map_err(|e| e.to_string())
    }

    /// Completes a hand-back whose core commit is made (idempotent, review
    /// #1857 §4): the hold of that generation taken by this core is given
    /// back; nothing to do when it is not taken by it. Needs no verified
    /// receipt, so a failure between the two writes (or a restart there)
    /// is completed by the next check.
    fn complete_give_back(&self, generation: u64) -> Result<(), String> {
        let t = &self.transfer;
        let hold = self
            .flag
            .with(|s| s.hold(&self.key, producer(t)))
            .ok_or("the flag store cannot be read")?
            .map_err(|e| e.to_string())?;
        match hold {
            Some(h) if h.generation == generation => match h.taken {
                Some((Engine::New, revision)) => self
                    .flag
                    .with(|s| s.give_back_hold(&self.key, producer(t), (Engine::New, revision)))
                    .ok_or("the flag store cannot be read")?
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Checks the proof, takes the answering locks and the hold: the owner
    /// revision, the hold and the locks. Called holding the exclusive right.
    fn activate(&self) -> Result<(u64, ProducerHold, Vec<std::fs::File>), String> {
        // One answering owner per feed, before anything is taken.
        let answering = feeds(&self.config)
            .iter()
            .map(|(b, e, c)| answering_lock(&self.flag_store, (b, e, c)))
            .collect::<Result<Vec<_>, _>>()?;
        let owner = self.owner()?;
        if owner.engine != Engine::New {
            return Err(format!("the flag names {} the owner", owner.engine));
        }
        let (c, reference) = (self.config.clone(), self.authority.clone());
        let (receipt, authority) = call(&self.handle, move |core, _| {
            let conv = daimon_core::ids::ConversationId::new(&c.conversation);
            (
                transfer::receipt(core, &c),
                core.human_original(&conv, &reference),
            )
        })
        .ok_or("the core is stopping")?;
        let receipt = receipt
            .ok_or("no inventory was imported (daimon-entry attention import, then verify)")?;
        if let Some(g) = &receipt.given_back {
            let done = self.complete_give_back(receipt.generation);
            return Err(match (done, &g.exported) {
                (Err(e), _) => format!(
                    "given back; the hold is not given back yet ({e}), tried again at the next check"
                ),
                (Ok(()), None) => {
                    "given back: export the work, then a new transfer is needed to start".into()
                }
                (Ok(()), Some(d)) => format!(
                    "given back and exported ({d}): a new transfer that retires it is needed to start"
                ),
            });
        }
        // The standing authority resolves to the retained human original
        // that granted it (design §5.6, review #1857 §5).
        if authority.is_none() {
            return Err(format!(
                "the authority {} is not a retained human original of this conversation",
                self.authority
            ));
        }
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
        if receipt.sources_digest != self.config.sources_digest() {
            return Err(
                "the receipt was verified for other sources than the configured ones".into(),
            );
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
            Ok(hold) => Ok((owner.revision, hold, answering)),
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
    /// Called holding the exclusive right.
    fn epoch(&self) -> Option<u64> {
        let s = self.state.lock().ok()?;
        match &*s {
            State::Active { epoch, .. } => Some(*epoch),
            State::Off { checked_at, .. } if now().saturating_sub(*checked_at) < RECHECK_MS => None,
            State::Off { .. } => {
                drop(s);
                let got = self.activate();
                let mut s = self.state.lock().ok()?;
                match got {
                    Ok((epoch, hold, answering)) => {
                        eprintln!(
                            "daimon-entry: attention active at owner revision {epoch} (hold generation {})",
                            hold.generation
                        );
                        *s = State::Active {
                            epoch,
                            hold,
                            _answering: answering,
                        };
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

    /// `/v1/health` → `attention`, and `GET /v1/attention`: the actual
    /// state at read time (review #1857 §4): an active state whose owner
    /// moved, or whose receipt no longer authorizes, reads off.
    pub fn health(&self) -> Value {
        let c = self.config.clone();
        let module = call(&self.handle, move |core, now| {
            (
                daimon_attention::health::health(core, now, &c),
                transfer::receipt(core, &c),
            )
        });
        let sources = self.config.sources_digest();
        let owner = self.owner();
        let snapshot = match self.state.lock().as_deref() {
            Ok(State::Active { epoch, hold, .. }) => Ok((*epoch, hold.clone())),
            Ok(State::Off { reason, .. }) => Err(reason.clone()),
            Err(_) => Err("poisoned".into()),
        };
        let state = snapshot.and_then(|(epoch, hold)| {
            match &owner {
                Ok(o) if o.engine == Engine::New && o.revision == epoch => {}
                Ok(o) => {
                    return Err(format!(
                        "the conversation moved (owner {} at revision {}); attention stopped",
                        o.engine, o.revision
                    ));
                }
                Err(e) => return Err(format!("the owner cannot be read: {e}")),
            }
            match module.as_ref().map(|(_, r)| r) {
                Some(Some(r)) if r.active(&sources) => Ok((epoch, hold)),
                Some(_) => Err("the receipt no longer authorizes attention".into()),
                None => Err("the entry is stopping".into()),
            }
        });
        let mut out = match &state {
            Ok((epoch, hold)) => json!({"owner_revision": epoch, "hold": hold}),
            Err(reason) => json!({"state": "off", "reason": reason}),
        };
        if let Some((module, receipt)) = module {
            if state.is_ok()
                && let (Value::Object(o), Value::Object(m)) = (&mut out, module)
            {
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
        let reply_op = matches!(op.as_str(), "reply" | "reply_reconcile");
        if !reply_op && body.get("source").is_some_and(|s| !s.is_null()) {
            return answer(
                400,
                "source-scoped controls are not supported: pause and resume act on the whole conversation",
            );
        }
        let generation = body["generation"].as_u64();
        // Controls write the record under the same exclusive right as a
        // step (and the give-back completes under it).
        let Some(admitted) = self.admit(&self.config.conversation) else {
            return answer(409, &format!("attention is off: {}", self.reason()));
        };
        if op == "reply" {
            return self.reply(body, admitted);
        }
        let (c, epoch) = (self.config.clone(), admitted.epoch);
        let batch = body["batch"].as_str().map(str::to_string);
        let (source, message) = (
            body["source"].as_str().unwrap_or_default().to_string(),
            body["message"].as_str().unwrap_or_default().to_string(),
        );
        let sent = body["sent"].as_bool();
        let again = body["again"].as_bool().unwrap_or(false);
        let op2 = op.clone();
        let pinner = self.pinner.clone();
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
                    Some(&pinner),
                ),
                "give_back" => {
                    transfer::give_back(core, now, &c, epoch, generation.unwrap_or(u64::MAX))
                }
                "reply_reconcile" => match sent {
                    Some(sent) => inbox::reconcile_reply(
                        core,
                        now,
                        &c,
                        epoch,
                        (&source, &message),
                        sent,
                        generation.unwrap_or(u64::MAX),
                    ),
                    None => Err(StepError::Body(
                        "reply_reconcile needs sent: true or false".into(),
                    )),
                },
                other => Err(StepError::Body(format!("unknown op {other:?}"))),
            }
        });
        let result = match got {
            None => return answer(503, "the entry is stopping"),
            Some(Err(e)) => return answer(409, &e.to_string()),
            Some(Ok(g)) => g,
        };
        if op == "give_back" {
            // The receipt is retired: nothing writes under it from now on.
            self.off("given back: a new transfer is needed to start".into());
            let done = self.complete_give_back(self.transfer.generation);
            drop(admitted);
            if let Err(e) = done {
                return answer(
                    500,
                    &format!(
                        "given back; the hold is not given back yet ({e}): the entry completes it at its next check"
                    ),
                );
            }
        }
        (200, json!({"control_generation": result}).to_string())
    }

    /// Reserves a reply, dispatches it once and records its outcome, all
    /// under `admitted` (with the exclusive right): while it is held no
    /// handover reaches rest and no give-back interleaves, so a send already
    /// started drains here with its receipt or its uncertainty.
    fn reply(&self, body: &Value, admitted: Admitted) -> (u16, String) {
        let (Some(source), Some(message), Some(text)) = (
            body["source"].as_str().map(str::to_string),
            body["message"].as_str().map(str::to_string),
            body["text"].as_str().map(str::to_string),
        ) else {
            return answer(400, "reply needs source, message and text");
        };
        let (c, epoch, pinner) = (self.config.clone(), admitted.epoch, self.pinner.clone());
        let reserved = call(&self.handle, move |core, now| {
            inbox::reserve(core, now, &c, epoch, (&source, &message, &text), &pinner)
        });
        let intent = match reserved {
            None => return answer(503, "the entry is stopping"),
            Some(Err(e)) => return answer(409, &e.to_string()),
            Some(Ok(i)) => i,
        };
        if !intent.fresh {
            drop(admitted);
            return (200, json!(intent).to_string());
        }
        let result = inbox::host(
            &intent.command,
            "--respond",
            &intent.input,
            intent.timeout_ms,
        );
        let (c, i) = (self.config.clone(), intent.clone());
        let recorded = call(&self.handle, move |core, now| {
            inbox::outcome(core, now, &c, epoch, &i, result)
        });
        drop(admitted);
        match recorded {
            None => answer(
                503,
                "the entry is stopping; the reply stays reserved and is inspected",
            ),
            Some(Err(e)) => answer(500, &e.to_string()),
            Some(Ok(state)) => {
                let mut out = intent;
                out.state = state;
                (200, json!(out).to_string())
            }
        }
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
        let exclusive = self.exclusive.take()?;
        let epoch = self.epoch()?;
        let moved = |owner: Option<daimon_engine_flag::Owner>| {
            let why = owner.map_or_else(
                || "the owner cannot be read".to_string(),
                |o| format!("owner {} at revision {}", o.engine, o.revision),
            );
            self.off(format!("the conversation moved ({why}); attention stopped"));
        };
        let Some(Ok(Some(id))) = self
            .flag
            .with(|s| s.try_direct(&self.key, Engine::New, now()))
        else {
            // Refused: the owner may have moved, said so at once rather
            // than staying active in health (review #1857 §4).
            match self.owner() {
                Ok(o) if o.engine == Engine::New && o.revision == epoch => {}
                other => moved(other.ok()),
            }
            return None;
        };
        let guard = Release(self.flag.clone(), id);
        let owner = self.owner().ok();
        if !owner
            .as_ref()
            .is_some_and(|o| o.engine == Engine::New && o.revision == epoch)
        {
            drop(guard);
            moved(owner);
            return None;
        }
        Some(Admitted {
            epoch,
            guard: Box::new((guard, exclusive)),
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

/// Where this entry stages attention's evidence, and the content store the
/// harness reads.
pub(crate) fn pinner(config: &Config) -> driver::DirPinner {
    driver::DirPinner {
        staging: config.dir.join("attention").join("staging"),
        store: config.attachments(),
    }
}

/// Runs attention until the host is gone.
pub(crate) fn run(attention: &Arc<Attention>, handle: &HostHandle) {
    let configs = [attention.config.clone()];
    driver::run(
        &HostCall(handle.clone()),
        &configs,
        attention.as_ref(),
        Some(&attention.pinner),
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

const USAGE: &str = "usage: daimon-entry attention <config.json> status | pause | resume --generation N | reconcile --batch ID [--again] --generation N | give-back --generation N | reply --source ID --message ID --text TEXT | reply-reconcile --source ID --message ID (--sent | --unsent) --generation N | import FILE | verify FILE | export --generation N --binding B --out FILE | baseline";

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
    if !verb.starts_with("reply") && rest.iter().any(|a| a == "--source") {
        return Err((
            2,
            "source-scoped controls are not supported: pause and resume act on the whole conversation".into(),
        ));
    }
    match verb.as_str() {
        "status" | "pause" | "resume" | "reconcile" | "give-back" | "reply" | "reply-reconcile" => {
            let mut body = json!({"op": verb.replace('-', "_")});
            if let Some(g) = generation {
                body["generation"] = json!(g);
            }
            if verb == "reconcile" {
                body["batch"] = json!(flag_value(rest, "--batch").ok_or_else(usage)?);
                body["again"] = json!(rest.iter().any(|a| a == "--again"));
            }
            if verb.starts_with("reply") {
                body["source"] = json!(flag_value(rest, "--source").ok_or_else(usage)?);
                body["message"] = json!(flag_value(rest, "--message").ok_or_else(usage)?);
            }
            if verb == "reply" {
                body["text"] = json!(flag_value(rest, "--text").ok_or_else(usage)?);
            }
            if verb == "reply-reconcile" {
                let sent = rest.iter().any(|a| a == "--sent");
                if sent == rest.iter().any(|a| a == "--unsent") {
                    return Err(usage());
                }
                body["sent"] = json!(sent);
            }
            online(&config, &body)
        }
        "import" | "verify" => {
            let file = rest.first().ok_or_else(usage)?;
            let bytes = std::fs::read(file).map_err(|e| (1, format!("inventory {file}: {e}")))?;
            // The files the inventory names travel beside it, by hex digest.
            let files_dir = std::path::PathBuf::from(format!("{file}.files"));
            let pinner = pinner(&config);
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
                    let read = |d: &str| {
                        let hex = d.strip_prefix("sha256:").ok_or("not a sha256 digest")?;
                        std::fs::read(files_dir.join(hex)).map_err(|e| e.to_string())
                    };
                    json!(
                        transfer::import(core, now, &module, &bytes, &b, &read, &pinner)
                            .map_err(unprepared)?
                    )
                } else {
                    let v = transfer::verify(core, now, &module, &bytes, &b, &pinner)
                        .map_err(unprepared)?;
                    if !v.clean {
                        return Err(format!("not clean: {}", json!(v)));
                    }
                    json!(v)
                };
                Ok(out.to_string())
            })
        }
        "baseline" => baseline(&module).map_err(|e| (1, e)),
        "export" => {
            let generation = generation.ok_or_else(usage)?;
            let binding = flag_value(rest, "--binding").ok_or_else(usage)?.to_string();
            let out = flag_value(rest, "--out").ok_or_else(usage)?.to_string();
            let pinner = pinner(&config);
            offline(&config, |core, store, now| {
                let key = ConversationKey::new(&config.conversation.id);
                let owner = store.owner(&key).map_err(|e| e.to_string())?;
                let ex = transfer::export(
                    core,
                    now,
                    &module,
                    owner.revision,
                    "new",
                    generation,
                    &binding,
                    &pinner,
                )
                .map_err(unprepared)?;
                let dir = std::path::PathBuf::from(format!("{out}.files"));
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                for (d, b) in &ex.files {
                    let hex = d.trim_start_matches("sha256:");
                    std::fs::write(dir.join(hex), b).map_err(|e| e.to_string())?;
                }
                std::fs::write(&out, &ex.bytes).map_err(|e| e.to_string())?;
                Ok(
                    json!({"inventory": out, "digest": ex.digest, "files": ex.files.len()})
                        .to_string(),
                )
            })
        }
        _ => Err(usage()),
    }
}

/// What the configured sources show now, as an inventory's `sources`
/// (every configured source named, schedules empty): each item with the
/// significant revision the module compares, open ones in their first
/// episode, opened now. A seed for an exporter that has no baseline of its
/// own; an exporter that has one carries what it last offered instead.
fn baseline(module: &AttentionConfig) -> Result<String, String> {
    let at = now();
    let mut sources = serde_json::Map::new();
    for c in &module.sources {
        let base = match &c.kind {
            // An inbox's baseline is explicit: its binding and a cursor at
            // the start (everything in it unhandled). A real transfer
            // carries the other engine's cursor and obligations instead.
            daimon_attention::SourceKind::MatrixInbox {
                owner, channel_id, ..
            } => json!({"items": [], "inbox": {"owner": owner, "channel_id": channel_id,
                                              "cursor": 0, "messages": []}}),
            _ => json!({"items": []}),
        };
        sources.insert(c.id.clone(), base);
    }
    for mut reader in driver::sources(module) {
        if daimon_attention::inbox::is_inbox(module, reader.id()) {
            continue;
        }
        let o = reader.poll(at);
        let daimon_attention::source::Read::Items { items, partial } = o.read else {
            return Err(format!("source {} cannot be read now", o.source));
        };
        if let Some(p) = partial {
            return Err(format!("source {} reads partially now: {p}", o.source));
        }
        let items: Vec<Value> = items
            .iter()
            .map(|i| {
                let first = u32::from(i.open);
                json!({"scope": i.scope, "id": i.id, "revision": i.revision(), "open": i.open,
                       "severity": i.severity, "episode": first, "transition": first,
                       "opened_at": at, "reminders": 0})
            })
            .collect();
        sources.insert(o.source.clone(), json!({ "items": items }));
    }
    Ok(json!({ "sources": sources }).to_string())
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
