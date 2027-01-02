//! The engine flag in the old engine (core-spec §5 M4, ADR 0008).
//!
//! Every entry point of this engine (Telegram and TeleDaimon's owner-socket
//! admission, the web client's input submission, Matrix, mailbox and
//! heartbeat returns, session requests and the controller's dispatches,
//! controller calls, alert producers, the per-conversation stop) resolves
//! the conversation's owner from one per-conversation record in the shared
//! flag store before it accepts anything. Without an `[engine_flag]` section
//! nothing is opened and every conversation is this engine's, exactly as
//! before. With it, a conversation that was never moved is still this
//! engine's (the default owner is the old engine); during a handover, or
//! once another engine owns the conversation, the item goes to the durable
//! ingress journal instead, and this engine does not accept it.
//!
//! Entry points that retain their items in this engine's store (session
//! request instructions, returns, alerts) keep them retained when journaled
//! and retry them as before; the retry is accepted here only once this
//! engine owns the conversation again and took the journal item itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use daimon_engine_flag::{
    Admission, ClosedCommand, CommandAdmission, ConversationKey, EffectAdmission, Engine,
    EventKind, FlagStore, GatewayDelivery, JournalEntry, Obligation, ObligationEvent, Pause,
    PauseAnswer, PauseAsk, PauseCame,
};
pub(crate) use daimon_engine_flag::{EntryPoint, IngressKind};
use serde::Deserialize;
use serde_json::Value;

use crate::installed::GlobalStop;
use crate::models::SessionKey;

tokio::task_local! {
    /// The conversation whose reserved journal item this task is applying.
    static APPLYING: SessionKey;
}

/// Runs `f` as the application of a journal item of conversation `k` that
/// this engine already reserved: the entry points it goes through accept
/// the item here instead of admitting it again (the reservation holds the
/// conversation's rest until the item is confirmed applied).
pub(crate) async fn applying<F: std::future::Future>(k: SessionKey, f: F) -> F::Output {
    APPLYING.scope(k, f).await
}

/// Confirms a direct admission when dropped (see `EngineFlag::confirm`).
pub(crate) struct ConfirmGuard<'a> {
    flag: &'a EngineFlag,
    admission: Option<u64>,
}

impl Drop for ConfirmGuard<'_> {
    fn drop(&mut self) {
        if let Some(admission) = self.admission {
            self.flag.confirm(admission);
        }
    }
}

/// The `[engine_flag]` section of the configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineFlagConfig {
    /// The flag store shared with the new engine and the handover driver.
    pub store: PathBuf,
    /// Conversations opted in to the flag (`CHAT:THREAD`; `*` for every
    /// one). A conversation is engaged when it is listed here, has an owner
    /// record or has a handover in progress; for any other conversation the
    /// flag is inert (M5 finding 5): no admission lease, no ledger
    /// mirroring, no reconciliation. A conversation must be listed before
    /// its first R2, so a direct admission granted just before `begin`
    /// holds the handover's rest.
    #[serde(default)]
    pub topics: Vec<String>,
    /// Requests across engines through the obligation ledger (session
    /// requests to a conversation another engine owns, consultations from
    /// it). Off (the default; the isolated start of #Rewrite,
    /// docs/core-rewrite-entry.md): such a request is refused before it is
    /// accepted, with the refusal visible to the requester.
    #[serde(default)]
    pub cross_engine: bool,
    /// The local door of each conversation the new engine owns and that takes
    /// requests (`CHAT:THREAD` = the socket in its entry's configuration,
    /// #1694). Session requests go through it, with `cross_engine` on or off.
    #[serde(default)]
    pub doors: BTreeMap<String, PathBuf>,
    /// The old engine switched off (read at start; false, the default, is
    /// exactly as before). This Gateway stays door, producer and host of the
    /// app, and starts no native turn. What arrives for a conversation this
    /// engine owns waits in the journal, in order, and the person is told;
    /// the new core takes it after a handover, or this engine once it is on
    /// again.
    #[serde(default)]
    pub old_engine_off: bool,
    /// The door of a topic born on the new engine that `doors` does not name:
    /// a path with `{thread}`, where `scripts/topic/open_topic.py` puts it
    /// (#1778). A request to one with no entry yet waits for it, and its
    /// sender is told. It is also the switch: without it (the default) a topic
    /// the paired human opens is this engine's. With it, it goes on being, until
    /// the acceptance report of its class is valid.
    #[serde(default)]
    pub new_topic_door: Option<String>,
    /// The folder of the core's releases, where the person's `/stop all`
    /// pauses every conversation of this host (`app::stop_all`). Absent, the
    /// default, it stops nothing and says so; also while one of the releases
    /// there that could serve does not read a pause (`installed::GlobalStop`).
    #[serde(default)]
    pub global_stop: Option<PathBuf>,
    /// The conversations that nobody can move (`CHAT:OLD` = `CHAT:NEW`): what a
    /// person writes in one is answered, by this Gateway, with that nobody
    /// answers there. NEW is a note for whoever reads this file: nothing reads
    /// it. Whoever moves the others (`scripts/topic/move_topic.py`) reads this
    /// too and leaves them. With the old engine on, only where the session of
    /// one is not there. A Gateway from before this refuses to start with it.
    #[serde(default)]
    pub goes_on: BTreeMap<String, String>,
}

/// The conversations of `goes_on`, as they are written everywhere else.
fn goes_on(config: &EngineFlagConfig) -> Result<BTreeSet<String>> {
    let topic = |name: &String| {
        name.split_once(':')
            .and_then(|(chat, thread)| {
                Some(SessionKey {
                    chat_id: chat.parse().ok()?,
                    thread_id: thread.parse().ok()?,
                })
            })
            .is_some_and(|k| k.thread_id > 0 && key(k).as_str() == name)
    };
    for name in config.goes_on.keys() {
        anyhow::ensure!(
            topic(name),
            "[engine_flag] goes_on: {name} is not CHAT:THREAD of a Topic"
        );
    }
    Ok(config.goes_on.keys().cloned().collect())
}

/// What became of a notice that is not recorded yet, in this process.
#[derive(Default)]
struct Offered {
    /// Telegram has it: only its record is missing.
    taken: bool,
    /// How many times Telegram did not take it.
    refused: u32,
    /// Not before this.
    again: Option<Instant>,
}

/// A notice that Telegram did not take so many times is offered no more until
/// this starts again.
const OFFERS: u32 = 3;

/// What the new engine's door did with a request of this engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Handed {
    /// It is an original there: its id.
    Accepted(String),
    /// Not accepted yet, and why. It is sent again by itself.
    Waiting(String),
}

/// A request the door did not take is sent again this often.
const DOOR_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a move that a message began waits for whoever goes on with it.
/// After it, this engine takes the message.
const MOVE_LEASE_MS: u64 = 180_000;

/// Where an entry point hands an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// Accept it here, as always. With the flag configured, the direct
    /// admission's id: the entry point releases exactly it when done.
    Here(Option<u64>),
    /// It is in the ingress journal for the owner; do not accept it here.
    Journaled,
}

/// The flag as this engine uses it.
pub(crate) struct EngineFlag {
    store: Option<Mutex<FlagStore>>,
    /// Opted-in conversations (`EngineFlagConfig::topics`).
    topics: BTreeSet<String>,
    /// `EngineFlagConfig::cross_engine`.
    cross_engine: bool,
    /// `EngineFlagConfig::doors`.
    doors: BTreeMap<String, PathBuf>,
    /// `EngineFlagConfig::new_topic_door`.
    new_topic_door: Option<String>,
    /// `EngineFlagConfig::store`: beside it, the files the new core hands to
    /// this Gateway (daimon_engine_flag::gateway_files).
    path: Option<PathBuf>,
    /// `EngineFlagConfig::old_engine_off`.
    off: bool,
    /// `EngineFlagConfig::global_stop`.
    global_stop: GlobalStop,
    /// `EngineFlagConfig::goes_on`.
    goes_on: BTreeSet<String>,
    /// The notices that nobody answers which are not recorded yet, by their id.
    not_told: Mutex<BTreeMap<String, Offered>>,
    /// The instructions this process sent through a door. A restart sends
    /// the open ones once more, and the door finds the same originals.
    handed: Mutex<BTreeMap<String, (Handed, Instant)>>,
    /// Those that crossed with their Topic and whose wait ended with no word.
    overdue: Mutex<BTreeSet<String>>,
    /// Since when this process sees each request of the new engine wait as
    /// it does ([`EngineFlag::waits_since`]).
    waits: Mutex<BTreeMap<String, (String, Instant)>>,
    /// Since when this process fails to take each request of the new engine.
    untaken: Mutex<BTreeMap<String, Instant>>,
    /// When the waits were looked at last.
    looked: Mutex<Option<Instant>>,
    /// Whether an answer to the new engine may be missing in the ledger that
    /// this process has not looked for: at its start, and after a write failed.
    answers_missing: AtomicBool,
}

/// The flag's name for a topic.
/// A session request as an obligation of the ledger (one shape for its
/// acceptance, R2 and the emitter).
pub(crate) fn obligation(
    id: &str,
    caller: SessionKey,
    executor: SessionKey,
    instruction: &str,
    epoch: &str,
) -> Obligation {
    Obligation {
        id: id.into(),
        requester: key(caller),
        executor: key(executor),
        instruction: instruction.into(),
        author: serde_json::json!({"kind": "session_request", "session": caller}),
        state: "open".into(),
        epoch: epoch.into(),
    }
}

/// The native session and turn of a request a conversation of the new engine
/// asked (#1728): it has none here.
pub(crate) const NEW_ENGINE: &str = "engine:new";

/// How a log says who owns a conversation.
fn named(owner: Option<Engine>) -> &'static str {
    owner.map_or("nobody", Engine::as_str)
}

pub(crate) fn key(k: SessionKey) -> ConversationKey {
    ConversationKey::topic(k.chat_id, k.thread_id)
}

pub(crate) fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
}

impl EngineFlag {
    /// No flag: every conversation is this engine's.
    pub(crate) fn disabled() -> Self {
        Self {
            store: None,
            topics: BTreeSet::new(),
            cross_engine: false,
            doors: BTreeMap::new(),
            new_topic_door: None,
            path: None,
            off: false,
            global_stop: GlobalStop::Off,
            goes_on: BTreeSet::new(),
            not_told: Mutex::default(),
            handed: Mutex::default(),
            overdue: Mutex::default(),
            waits: Mutex::default(),
            untaken: Mutex::default(),
            looked: Mutex::default(),
            answers_missing: AtomicBool::new(true),
        }
    }

    pub(crate) fn open(config: Option<&EngineFlagConfig>) -> Result<Self> {
        let Some(config) = config else {
            return Ok(Self::disabled());
        };
        anyhow::ensure!(
            config
                .new_topic_door
                .as_ref()
                .is_none_or(|door| door.starts_with('/') && door.contains("{thread}")),
            "[engine_flag] new_topic_door is an absolute path with {{thread}}"
        );
        let goes_on = goes_on(config)?;
        let mut store =
            FlagStore::open(&config.store).context("Could not open the engine flag store")?;
        // This process starts: the handlers of an earlier one are gone and
        // can no longer write, so their direct admissions stop holding rest.
        store
            .release_engine_admissions(Engine::Old)
            .context("Could not release the earlier process's admissions")?;
        Ok(Self {
            store: Some(Mutex::new(store)),
            topics: config.topics.iter().cloned().collect(),
            cross_engine: config.cross_engine,
            doors: config.doors.clone(),
            new_topic_door: config.new_topic_door.clone(),
            path: Some(config.store.clone()),
            off: config.old_engine_off,
            global_stop: GlobalStop::asked(config.global_stop.as_deref()),
            goes_on,
            not_told: Mutex::default(),
            handed: Mutex::default(),
            overdue: Mutex::default(),
            waits: Mutex::default(),
            untaken: Mutex::default(),
            looked: Mutex::default(),
            answers_missing: AtomicBool::new(true),
        })
    }

    /// Names this engine's store to the gate of the topics born on the new
    /// engine, which reads in it that this engine never served one.
    pub(crate) fn name_store(&self, path: &std::path::Path) -> Result<()> {
        let on = self.waits_for_new_topics();
        // What this Gateway runs with, for the gate and the entries' health.
        self.with(|s| {
            s.new_topic_door(on)
                .and_then(|()| s.old_engine_off(self.off))
        })?;
        if on {
            let path = std::fs::canonicalize(path)?;
            self.with(|s| s.name_old_store(&path))?;
        }
        Ok(())
    }

    pub(crate) fn enabled(&self) -> bool {
        self.store.is_some()
    }

    /// The old engine is switched off here (`old_engine_off`): no native turn.
    pub(crate) fn old_engine_off(&self) -> bool {
        self.off
    }

    /// The conversation is this engine's and this engine is switched off:
    /// what arrives for it waits, and the person is told so.
    pub(crate) fn asleep(&self, k: SessionKey) -> Result<bool> {
        Ok(self.off && !self.foreign(k)?)
    }

    /// Whether a conversation of this engine stays with it: by `goes_on`, or
    /// because whoever moves the others says so. Never one that the new engine
    /// has, or that moves now.
    pub(crate) fn stays(&self, k: SessionKey) -> Result<bool> {
        let id = key(k);
        let said = (self.with(|s| s.stays())?).unwrap_or_default();
        Ok(
            (self.goes_on.contains(id.as_str()) || said.iter().any(|one| one == id.as_str()))
                && !self.foreign(k)?
                && !self.handover_in_progress(k)?,
        )
    }

    /// The conversations that stay with this engine while it is switched off,
    /// or could: [`EngineFlag::stays`] says of each.
    pub(crate) fn all_that_stay(&self) -> Result<BTreeSet<String>> {
        if !self.off {
            return Ok(Default::default());
        }
        let said = (self.with(|s| s.stays())?).unwrap_or_default();
        Ok(self.goes_on.iter().cloned().chain(said).collect())
    }

    /// Whether nobody answers there now, nor will: it stays, and this engine is
    /// switched off.
    pub(crate) fn nobody_answers(&self, k: SessionKey) -> Result<bool> {
        Ok(self.asleep(k)? && self.stays(k)?)
    }

    /// What this person sent there and nobody took
    /// ([`FlagStore::untold`]).
    pub(crate) fn untold(&self, k: SessionKey, human: i64) -> Result<Vec<JournalEntry>> {
        Ok(self.with(|s| s.untold(&key(k), human))?.unwrap_or_default())
    }

    /// Closes one, once they were told at `address` ([`FlagStore::close_told`]).
    pub(crate) fn close_told(
        &self,
        k: SessionKey,
        human: i64,
        seq: u64,
        address: &str,
    ) -> Result<()> {
        self.with(|s| s.close_told(&key(k), human, seq, address, now()))
            .map(drop)
    }

    /// Whether to offer this notice now: not before its time, nor once Telegram
    /// did not take it [`OFFERS`] times.
    pub(crate) fn may_tell_again(&self, id: &str) -> bool {
        let offered = self.not_told.lock().expect("told mutex poisoned");
        offered.get(id).is_none_or(|one| {
            one.refused < OFFERS && one.again.is_none_or(|at| Instant::now() >= at)
        })
    }

    /// Whether Telegram has it already.
    pub(crate) fn telegram_took(&self, id: &str) -> bool {
        let offered = self.not_told.lock().expect("told mutex poisoned");
        offered.get(id).is_some_and(|one| one.taken)
    }

    /// Whether Telegram took this notice, which was offered to it now.
    pub(crate) fn offered(&self, id: &str, taken: bool) {
        let mut offered = self.not_told.lock().expect("told mutex poisoned");
        let one = offered.entry(id.to_owned()).or_default();
        one.taken = taken;
        one.refused += u32::from(!taken);
    }

    /// This notice is recorded, or it is looked at again after so long.
    /// Returns whether it is offered no more.
    pub(crate) fn tried_to_tell(&self, id: &str, again: Option<Duration>) -> bool {
        let mut offered = self.not_told.lock().expect("told mutex poisoned");
        let Some(after) = again else {
            offered.remove(id);
            return false;
        };
        let one = offered.entry(id.to_owned()).or_default();
        one.again = Some(Instant::now() + after);
        one.refused >= OFFERS
    }

    /// The new core serves here: a conversation of it at least, or this
    /// engine is switched off.
    pub(crate) fn new_core_serves(&self) -> Result<bool> {
        let owners = self.with(|s| s.owners())?.unwrap_or_default();
        Ok(self.off || owners.iter().any(|(_, o)| o.engine == Some(Engine::New)))
    }

    /// Whether requests across engines are taken (`cross_engine`).
    pub(crate) fn cross_engine(&self) -> bool {
        self.cross_engine
    }

    /// True when another engine owns the conversation (its record names it):
    /// never one that sleeps, which is nobody's.
    pub(crate) fn foreign(&self, k: SessionKey) -> Result<bool> {
        Ok(self
            .with(|s| s.owner(&key(k)))?
            .is_some_and(|o| o.engine == Some(Engine::New)))
    }

    /// True when a request from this engine to the conversation must be
    /// refused before it is accepted: another engine owns it, it has no door
    /// and requests across engines are off.
    pub(crate) fn refuses_cross_engine(&self, k: SessionKey) -> Result<bool> {
        Ok(!self.cross_engine && self.door(k)?.is_none() && self.foreign(k)?)
    }

    /// Whether a request of `caller` may be handed on now: always for this
    /// engine's own; for the new engine's (#1728) only behind its journal (a
    /// Stop not applied yet) and while the ledger holds it open.
    pub(crate) fn may_hand(&self, caller: SessionKey, obligation: &str) -> Result<bool> {
        let behalf = |s: &mut FlagStore| s.on_behalf(&key(caller), obligation);
        Ok(!self.foreign(caller)? || self.with(behalf)?.unwrap_or(true))
    }

    /// The door of a conversation another engine owns, when it has one.
    pub(crate) fn door(&self, k: SessionKey) -> Result<Option<PathBuf>> {
        let named = self.doors.get(key(k).as_str());
        let Some(owner) = (match (named, &self.new_topic_door) {
            (None, None) => None,
            _ => self.with(|s| s.owner(&key(k)))?,
        }) else {
            return Ok(None);
        };
        if owner.engine != Some(Engine::New) {
            return Ok(None);
        }
        // One moved by hand has its own entry, with a door or with none; one
        // that moved by itself has the directory of its door there.
        Ok(named.cloned().or_else(|| {
            let door: PathBuf = self
                .new_topic_door
                .as_ref()?
                .replace("{thread}", &k.thread_id.to_string())
                .into();
            (owner.revision == 0 || door.parent().is_some_and(std::path::Path::is_dir))
                .then_some(door)
        }))
    }

    pub(crate) fn has_doors(&self) -> bool {
        !self.doors.is_empty() || self.new_topic_door.is_some()
    }

    /// Whether requests to the topics born on the new engine wait for their
    /// door (`new_topic_door`).
    pub(crate) fn waits_for_new_topics(&self) -> bool {
        self.enabled() && self.new_topic_door.is_some()
    }

    /// Whether a topic the paired human opens is the new engine's: with the
    /// switch, while somebody opens the entries of those topics, and once the
    /// acceptance report of their class is valid: it is never born with less
    /// than here. Otherwise it is this engine's, and served; or, with this
    /// engine switched off, held as one that sleeps ([`Self::born_late`]).
    pub(crate) fn takes_new_topics(&self) -> Result<bool> {
        let takes =
            |s: &mut FlagStore| Ok(s.opener_works(now())? && s.common_topic_accepted(now())?);
        Ok(self.waits_for_new_topics() && self.with(takes)?.unwrap_or(false))
    }

    /// Gives a topic just opened to the new engine, before anything of it is
    /// journaled. Refused when this engine or a move already has it.
    pub(crate) fn born_there(&self, k: SessionKey, name: &str) -> Result<()> {
        self.with(|s| {
            s.assign(&key(k), Engine::New, now())?;
            s.register_conversation(&key(k), name, now())
        })?;
        Ok(())
    }

    /// The number of a topic of a being with no Telegram, `wanted` by this
    /// name: one counter with the entries of the new engine, that also give
    /// some. `highest`: the last that this Gateway knows. `None`: no flag, and
    /// nobody else gives any.
    pub(crate) fn local_topic(&self, chat: i64, wanted: &str, highest: i64) -> Result<Option<i64>> {
        let given = self.with(|s| s.local_topic(chat, wanted, Some(highest)))?;
        Ok(given.flatten())
    }

    /// Says to the new engine up to which number this Gateway knows topics.
    pub(crate) fn local_topics_until(&self, chat: i64, highest: i64) -> Result<()> {
        self.with(|s| s.local_topics_until(chat, highest))?;
        Ok(())
    }

    /// [`Self::born_there`] of one that was opened while the new engine did not
    /// take it, with this engine switched off: what waits there goes with it.
    /// False when this engine served anything of it, a move of it began, or the
    /// person stopped it meanwhile.
    pub(crate) fn born_late(&self, k: SessionKey, human: i64, name: &str) -> Result<bool> {
        let id = key(k);
        let born = |s: &mut FlagStore| {
            Ok(s.old_history(&id) == Ok(0) && s.assign_held(&id, human, name, now())?)
        };
        Ok(self.off && self.with(born)?.unwrap_or(false))
    }

    /// The topics born on the new engine, with their names.
    pub(crate) fn born(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .with(|s| s.born_here())?
            .unwrap_or_default()
            .into_iter()
            .map(|(k, name)| (k.as_str().to_string(), name))
            .collect())
    }

    /// Whether the new engine would take a request of the conversation now:
    /// nothing of it waits in the journal and it is not being moved.
    pub(crate) fn quiet(&self, k: SessionKey) -> Result<bool> {
        Ok(self
            .with(|s| s.quiet(&key(k), Engine::New))?
            .unwrap_or_default())
    }

    /// What its door did with an instruction of this process, if sent.
    pub(crate) fn handed(&self, instruction: &str) -> Option<Handed> {
        let handed = self.handed.lock().ok()?;
        handed.get(instruction).map(|(h, _)| h.clone())
    }

    /// Whether the instruction is to be sent through its door now.
    pub(crate) fn door_due(&self, instruction: &str) -> bool {
        self.handed.lock().is_ok_and(|handed| {
            handed
                .get(instruction)
                .is_none_or(|(h, at)| matches!(h, Handed::Waiting(_)) && at.elapsed() >= DOOR_RETRY)
        })
    }

    /// Whether the door took it less than `within` ago.
    pub(crate) fn door_took(&self, instruction: &str, within: std::time::Duration) -> bool {
        self.handed.lock().is_ok_and(|handed| {
            handed
                .get(instruction)
                .is_some_and(|(h, at)| matches!(h, Handed::Accepted(_)) && at.elapsed() < within)
        })
    }

    /// Whether the door took it `within` ago or more, said once.
    pub(crate) fn door_overdue(&self, instruction: &str, within: std::time::Duration) -> bool {
        matches!(self.handed(instruction), Some(Handed::Accepted(_)))
            && !self.door_took(instruction, within)
            && self
                .overdue
                .lock()
                .is_ok_and(|mut said| said.insert(instruction.into()))
    }

    /// What the ledger says was told of an obligation.
    pub(crate) fn said_of(
        &self,
        id: &str,
    ) -> Result<
        Vec<(
            String,
            daimon_engine_flag::EventKind,
            daimon_engine_flag::Engine,
        )>,
    > {
        Ok(self.with(|s| s.said_of(id))?.unwrap_or_default())
    }

    /// Whether the ledger holds this event.
    pub(crate) fn holds_event(&self, event_id: &str) -> Result<bool> {
        Ok(self.with(|s| s.holds_event(event_id))?.unwrap_or_default())
    }

    /// Records the door's answer; true when it is news.
    pub(crate) fn door_answered(&self, instruction: &str, answer: Handed) -> bool {
        self.handed.lock().is_ok_and(|mut handed| {
            let before = handed.insert(instruction.into(), (answer.clone(), Instant::now()));
            before.is_none_or(|(h, _)| h != answer)
        })
    }

    /// True when the flag applies to the conversation: opted in, an owner
    /// record or a handover in progress. Otherwise it is inert for it.
    pub(crate) fn engaged(&self, k: SessionKey) -> Result<bool> {
        self.engaged_key(&key(k))
    }

    fn engaged_key(&self, k: &ConversationKey) -> Result<bool> {
        if !self.enabled() {
            return Ok(false);
        }
        if self.off || self.topics.contains("*") || self.topics.contains(k.as_str()) {
            return Ok(true);
        }
        // Also while something of it waits for this engine (retained while it
        // was switched off): a later message never passes it.
        Ok(self
            .with(|s| Ok(s.engaged(k)? || s.waits(k, Engine::Old)?))?
            .unwrap_or(false))
    }

    /// True when any conversation is engaged (opted in, an owner record or
    /// a handover in progress): only then is there a ledger to keep.
    pub(crate) fn any_engaged(&self) -> Result<bool> {
        if !self.enabled() {
            return Ok(false);
        }
        if self.off || !self.topics.is_empty() {
            return Ok(true);
        }
        Ok(self.with(|s| s.any_engaged())?.unwrap_or(false))
    }

    /// An obligation is kept in the ledger only when one of its sides is
    /// engaged.
    fn obligation_engaged(&self, o: &Obligation) -> Result<bool> {
        Ok(self.engaged_key(&o.requester)? || self.engaged_key(&o.executor)?)
    }

    fn with<R>(
        &self,
        f: impl FnOnce(&mut FlagStore) -> Result<R, daimon_engine_flag::FlagError>,
    ) -> Result<Option<R>> {
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let mut store = store
            .lock()
            .map_err(|_| anyhow::anyhow!("engine flag store poisoned"))?;
        Ok(Some(f(&mut store).context("Engine flag store failed")?))
    }

    /// Resolves the owner of the conversation for one ingress item. The
    /// payload is built only when the flag is configured.
    pub(crate) fn admit(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: impl FnOnce() -> Value,
    ) -> Result<Route> {
        if !self.engaged(k)? {
            return Ok(Route::Here(None));
        }
        // Applying this conversation's own reserved journal item: not a new
        // ingress item (admitting it again would journal it behind itself).
        if APPLYING
            .try_with(|applying| *applying == k)
            .unwrap_or(false)
        {
            return Ok(Route::Here(None));
        }
        let payload = payload();
        let admission = if self.asleep(k)? {
            // Journaled for this engine itself, which takes nothing now.
            self.with(|s| s.journal_for_owner(&key(k), entry, kind, dedup, &payload, now()))?
        } else {
            self.with(|s| s.admit(&key(k), Engine::Old, entry, kind, dedup, &payload, now()))?
        };
        Ok(match admission {
            None => Route::Here(None),
            Some(Admission::Direct { id: admission, .. }) => Route::Here(Some(admission)),
            Some(Admission::Journaled {
                seq,
                owner,
                handover,
                duplicate,
            }) => {
                tracing::info!(conversation = %key(k), seq, owner = named(owner), handover, duplicate, entry = entry.as_str(),
                    "Ingress journaled for the conversation's owning engine");
                Route::Journaled
            }
        })
    }

    /// Begins the move of a topic by the message that just came, when it may
    /// move (`daimon-engine-flag may-move`, which only
    /// `scripts/topic/open_topic.py` with its `moves` set gives) and `at_rest`
    /// says so of this engine. The caller then admits the message as always;
    /// with this engine switched off it waits in the journal already
    /// (`held`), and stays there when the move fails.
    /// Never while a topic is not opted in: its handlers would not hold it.
    /// `held`: what waits in one that sleeps, for this person, which begins it.
    pub(crate) fn moves_by_message(
        &self,
        k: SessionKey,
        held: Option<(&daimon_engine_flag::Held, i64)>,
        at_rest: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        let id = key(k);
        let opted = self.off || self.topics.contains("*") || self.topics.contains(id.as_str());
        let applying = APPLYING.try_with(|_| ()).is_ok();
        if !opted
            || applying
            || !self.waits_for_new_topics()
            || !self.with(|s| s.moves_now(&id, now()))?.unwrap_or(false)
            || !at_rest()?
        {
            return Ok(false);
        }
        let begun = self
            .with(|s| match held {
                Some((held, human)) => s.begin_by_held(held, human, now(), MOVE_LEASE_MS),
                None => s.begin_by_message(&id, now(), MOVE_LEASE_MS),
            })?
            .flatten();
        Ok(begun.is_some())
    }

    /// Whether the next message to the conversation may begin its move
    /// ([`Self::moves_by_message`]), whatever runs in it now.
    pub(crate) fn may_move(&self, k: SessionKey) -> Result<bool> {
        Ok(self.waits_for_new_topics()
            && self.with(|s| s.moves_now(&key(k), now()))?.unwrap_or(false))
    }

    /// What this person said, or other conversations commissioned, to
    /// conversations of this engine, switched off, that nobody has taken yet.
    pub(crate) fn held(&self, human: i64) -> Result<Vec<daimon_engine_flag::Held>> {
        if !self.off {
            return Ok(Vec::new());
        }
        Ok(self.with(|s| s.held(human))?.unwrap_or_default())
    }

    /// What this person wrote to topics of the new engine that no entry took,
    /// once whoever opens them stopped, and since when that is. While it works
    /// it says itself why one does not open.
    pub(crate) fn unopened(&self, human: i64) -> Result<(u64, Vec<daimon_engine_flag::Held>)> {
        if !self.off || !self.waits_for_new_topics() {
            return Ok(Default::default());
        }
        let waits = |s: &mut FlagStore| {
            Ok(match s.opener_missed(now())? {
                Some(since) => (since, s.unopened(human)?),
                None => Default::default(),
            })
        };
        Ok(self.with(waits)?.unwrap_or_default())
    }

    /// Does `work` on a conversation that moved or sleeps with this engine switched
    /// off, while nothing can come in for it ([`FlagStore::while_it_sleeps`]). It
    /// refuses one that something may still wake. Whoever calls it may have the
    /// Gateway's store, and `work` asks nothing of the flag.
    pub(crate) fn while_asleep<R>(
        &self,
        k: SessionKey,
        human: i64,
        work: impl FnOnce() -> Result<R>,
    ) -> Result<R> {
        let done = if self.off {
            self.with(|s| s.while_it_sleeps(&key(k), human, work))?
        } else {
            None
        };
        done.flatten().context(
            "Unsettled work is closed only with the old engine switched off, in a topic that moved or sleeps, that is not being moved and where nothing waits: no message, no commission and no Stop",
        )?
    }

    /// Whether somebody opens on the new engine the topics of this one that is
    /// switched off, when a person writes in them.
    pub(crate) fn opens_asleep(&self) -> Result<bool> {
        let looks = |s: &mut FlagStore| Ok(s.opener_works(now())? && s.mover_looks(now())?);
        Ok(self.off && self.waits_for_new_topics() && self.with(looks)?.unwrap_or(false))
    }

    /// With this engine switched off, until when whoever opens its topics
    /// spoke for itself, if that is over: nobody looks at what waits since
    /// then, or ever (0). `None`: somebody looks, or this engine serves.
    pub(crate) fn nobody_opens_since(&self) -> Result<Option<u64>> {
        if !self.off {
            return Ok(None);
        }
        let until = self.with(|s| s.mover_until())?.flatten().unwrap_or(0);
        Ok((now() >= until).then_some(until))
    }

    /// Says whether the command that writes voice down can begin on this host.
    /// `false`: there is no flag store to say it in.
    pub(crate) fn transcriber_works(&self, works: bool) -> Result<bool> {
        Ok(self.with(|s| s.transcriber_works(works, now()))?.is_some())
    }

    /// Since when it cannot, if it is this Gateway that tells it. The outer
    /// `None`: there is no flag store.
    pub(crate) fn transcriber_broken(&self) -> Result<Option<Option<u64>>> {
        self.with(|s| s.transcriber_told_by("gateway"))
    }

    /// Queues a command of the app for the conversation's entry, when that
    /// entry takes commands. `None`: no flag, this engine serves everything.
    pub(crate) fn admit_command(
        &self,
        k: SessionKey,
        dedup: &str,
        payload: &Value,
    ) -> Result<Option<CommandAdmission>> {
        self.with(|s| s.admit_command(&key(k), dedup, payload, now()))
    }

    /// What was already admitted under `dedup`, in whatever conversation.
    pub(crate) fn admitted(&self, dedup: &str) -> Result<Option<JournalEntry>> {
        Ok(self.with(|s| s.admitted(dedup))?.flatten())
    }

    /// What people wrote lately to a conversation, the latest first.
    pub(crate) fn written_to(&self, k: SessionKey) -> Result<Vec<JournalEntry>> {
        Ok(self
            .with(|s| s.written_to(&key(k), 200))?
            .unwrap_or_default())
    }

    /// The commands no entry takes any more, to answer in the app.
    pub(crate) fn closed_commands(&self) -> Result<Vec<ClosedCommand>> {
        Ok(self.with(|s| s.closed_commands(now()))?.unwrap_or_default())
    }

    /// A closed command was answered in the app.
    pub(crate) fn command_answered(&self, seq: u64) -> Result<()> {
        self.with(|s| s.command_answered(seq))?;
        Ok(())
    }

    /// The names persons gave conversations of the new core.
    pub(crate) fn renames(&self) -> Result<Vec<(String, String)>> {
        Ok(self.with(|s| s.renames())?.unwrap_or_default())
    }

    /// The name was taken into this engine's store.
    pub(crate) fn rename_taken(&self, conversation: &str, name: &str) -> Result<()> {
        self.with(|s| s.rename_taken(conversation, name))?;
        Ok(())
    }

    /// `EngineFlagConfig::global_stop`.
    pub(crate) fn global_stop(&self) -> &GlobalStop {
        &self.global_stop
    }

    /// Decides the person's order of a pause of everything, or of its end
    /// (`app::stop_all`, its only caller), once and in the order they wrote
    /// them: what it changed.
    pub(crate) fn decide_pause(
        &self,
        order: (u64, u64),
        asks: &PauseAsk,
        now: u64,
    ) -> Result<PauseCame> {
        self.with(|s| s.decide_pause(order, asks, now))?
            .context("No store of the pause is configured")
    }

    /// The newest pause of everything, also when it is over.
    pub(crate) fn pause(&self) -> Result<Option<Pause>> {
        Ok(self.with(|s| s.pause())?.flatten())
    }

    /// How long the pause held a conversation between two moments: only one of
    /// the new core, whose entry applies it. `None`: it cannot be read now.
    pub(crate) fn stood(&self, k: SessionKey, from: i64, to: i64) -> Option<i64> {
        let at = |ms: i64| u64::try_from(ms).unwrap_or(0);
        let stood = self.with(|s| match s.owner(&key(k))?.engine {
            Some(Engine::New) => s.paused_ms(&key(k), at(from), at(to)),
            Some(Engine::Old) | None => Ok(0),
        });
        i64::try_from(stood.ok()?.unwrap_or(0)).ok()
    }

    /// What each conversation says of it.
    pub(crate) fn pause_answers(&self, pause: &str) -> Result<Vec<PauseAnswer>> {
        Ok(self.with(|s| s.pause_answers(pause))?.unwrap_or_default())
    }

    /// Whether an item this engine reserved from the journal is being applied
    /// (not a new one from outside).
    pub(crate) fn applying_one() -> bool {
        APPLYING.try_with(|_| ()).is_ok()
    }

    /// A human stop: in one flag transaction a handover that has not
    /// flipped is aborted and the stop is admitted. `Here(id)` when this
    /// engine must stop it now: the admission holds any new handover's rest
    /// until the caller's guard releases it after the stop is applied;
    /// otherwise the stop is journaled for the owner.
    pub(crate) fn stop_first(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        dedup: &str,
        payload: impl FnOnce() -> Value,
    ) -> Result<Route> {
        if !self.engaged(k)? {
            return Ok(Route::Here(None));
        }
        let payload = payload();
        let Some((_, admission)) =
            self.with(|s| s.stop_admit(&key(k), Engine::Old, entry, dedup, &payload, now()))?
        else {
            return Ok(Route::Here(None));
        };
        Ok(match admission {
            Admission::Direct { id, .. } => Route::Here(Some(id)),
            Admission::Journaled { seq, owner, .. } => {
                tracing::info!(conversation = %key(k), seq, owner = named(owner), entry = entry.as_str(),
                    "Stop journaled for the conversation's owning engine");
                Route::Journaled
            }
        })
    }

    /// The same, where nothing of it may be running (`at_rest`): with this
    /// engine switched off the Stop is then kept in the journal, though
    /// nothing waits there. It has nothing to stop here, and holds the
    /// conversation closed to what others commission until its person takes
    /// it back.
    pub(crate) fn stop_or_keep(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        dedup: &str,
        payload: impl Fn() -> Value,
        at_rest: impl FnOnce() -> Result<bool>,
    ) -> Result<Route> {
        let route = self.stop_first(k, entry, dedup, &payload)?;
        if route == Route::Journaled || !self.asleep(k)? || !at_rest()? {
            return Ok(route);
        }
        let _confirm = self.confirm_on_drop(route);
        self.admit(k, entry, IngressKind::Control, dedup, payload)
    }

    /// The conversation's ownership when the flag applies to it: whether
    /// this engine keeps it (one that sleeps too, though it writes nothing
    /// there: [`EngineFlag::try_direct`] refuses it), and the ownership epoch (the owner record's
    /// revision, incremented by every committed flip). `None` when the flag
    /// is inert for it (no store, not opted in, never moved).
    pub(crate) fn ownership(&self, k: SessionKey) -> Result<Option<(bool, u64)>> {
        if !self.engaged(k)? {
            return Ok(None);
        }
        Ok(self
            .with(|s| s.owner(&key(k)))?
            .map(|o| (o.kept_by() == Engine::Old, o.revision)))
    }

    /// True when a handover of the conversation is in progress (begun, not
    /// released or aborted): no direct admission is granted meanwhile.
    pub(crate) fn handover_in_progress(&self, k: SessionKey) -> Result<bool> {
        if !self.engaged(k)? {
            return Ok(false);
        }
        Ok(self.with(|s| s.handover(&key(k)))?.flatten().is_some())
    }

    /// True when this engine owns the conversation (always without a flag).
    /// Only an instant's reading: a route that produces an effect holds
    /// [`EngineFlag::try_direct`] instead (cross-check of 2026-12-13, item 2).
    #[cfg(test)]
    pub(crate) fn owns(&self, k: SessionKey) -> Result<bool> {
        Ok(self
            .with(|s| s.owner(&key(k)))?
            .is_none_or(|o| o.engine == Some(Engine::Old)))
    }

    /// Items this engine reserved and did not confirm applied (a crash
    /// between the reservation and its effect): applied again on start.
    pub(crate) fn unapplied(&self) -> Result<Vec<JournalEntry>> {
        if self.off {
            return Ok(Vec::new());
        }
        Ok(self.with(|s| s.unapplied(Engine::Old))?.unwrap_or_default())
    }

    /// The item's effect is durable here.
    pub(crate) fn ack(&self, seq: u64) -> Result<()> {
        self.with(|s| s.ack(Engine::Old, seq))?;
        Ok(())
    }

    /// The entry point is done with an item it was admitted directly: a
    /// handover stops waiting for it. Returned by [`EngineFlag::confirm_on_drop`]
    /// so every path out of the entry point confirms.
    pub(crate) fn confirm(&self, admission: u64) {
        if let Err(error) = self.with(|s| s.release_direct(admission)) {
            tracing::warn!("Engine flag confirmation failed: {error:#}");
        }
    }

    /// Confirms the direct admission when the returned guard is dropped.
    pub(crate) fn confirm_on_drop(&self, route: Route) -> ConfirmGuard<'_> {
        let admission = match route {
            Route::Here(admission) => admission,
            Route::Journaled => None,
        };
        ConfirmGuard {
            flag: self,
            admission,
        }
    }

    /// A direct admission or nothing (an operation that cannot wait in
    /// the journal): `Here(Some(id))` when this engine owns the conversation,
    /// no handover is in progress and nothing of it waits; otherwise
    /// `Journaled` and nothing is recorded.
    pub(crate) fn try_direct(&self, k: SessionKey) -> Result<Route> {
        if self.asleep(k)? {
            return Ok(Route::Journaled);
        }
        if !self.engaged(k)? {
            return Ok(Route::Here(None));
        }
        Ok(
            match self.with(|s| s.try_direct(&key(k), Engine::Old, now()))? {
                None => Route::Here(None),
                Some(Some(id)) => Route::Here(Some(id)),
                Some(None) => Route::Journaled,
            },
        )
    }

    /// A bridge reservation of this engine on a conversation the other
    /// engine owns at `owner_revision` (#1823 review r3): `Here(Some(id))`
    /// while it holds, released on drop of its guard like a direct
    /// admission; `Journaled` (nothing recorded) otherwise.
    pub(crate) fn bridge_reserve(&self, k: SessionKey, owner_revision: u64) -> Result<Route> {
        if !self.engaged(k)? {
            return Ok(Route::Journaled);
        }
        Ok(
            match self.with(|s| s.bridge_reserve(&key(k), Engine::Old, owner_revision, now()))? {
                Some(Some(id)) => Route::Here(Some(id)),
                _ => Route::Journaled,
            },
        )
    }

    /// Direct admissions and bridge reservations this engine holds on the
    /// conversation now (0 without a flag for it).
    pub(crate) fn admissions_held(&self, k: SessionKey) -> Result<u64> {
        if !self.engaged(k)? {
            return Ok(0);
        }
        Ok(self
            .with(|s| s.admissions_of(&key(k), Engine::Old))?
            .unwrap_or(0))
    }

    /// Records a cross-session obligation and emits one event of it, as its
    /// executor (review r8): idempotent by ids.
    pub(crate) fn emit_obligation_event(
        &self,
        obligation: &Obligation,
        event_id: &str,
        kind: EventKind,
        body: &Value,
    ) -> Result<()> {
        if !self.obligation_engaged(obligation)? {
            return Ok(());
        }
        self.with(|s| {
            s.register_obligation(obligation, now())?;
            s.emit(&obligation.id, event_id, kind, body, Engine::Old, now())
        })?;
        Ok(())
    }

    /// One obligation of the ledger by its id (none without a flag).
    pub(crate) fn obligation(&self, id: &str) -> Result<Option<Obligation>> {
        Ok(self.with(|s| s.obligation(id))?.flatten())
    }

    /// The whole results the other engine returned to this conversation for
    /// its request, oldest first: only those admitted, never one a Stop
    /// suppressed or nobody decided yet.
    pub(crate) fn results(&self, requester: SessionKey, request: &str) -> Result<Vec<Value>> {
        let events = self
            .with(|s| s.admitted_events(&key(requester), request))?
            .unwrap_or_default();
        Ok(events
            .into_iter()
            .filter(|e| e.emitted_by != Engine::Old)
            .map(|e| serde_json::json!({"event": e.event_id, "kind": e.kind, "text": e.body["text"]}))
            .collect())
    }

    /// Binds what a request asks to its ledger record, before it is sent.
    pub(crate) fn bind_request(&self, obligation: &str, content: &Value) -> Result<()> {
        self.with(|s| s.bind_request(obligation, content))?
            .context("Engine flag not configured")
    }

    /// Records an obligation this engine hands to the other one.
    pub(crate) fn register_obligation(&self, obligation: &Obligation) -> Result<()> {
        if !self.obligation_engaged(obligation)? {
            return Ok(());
        }
        self.with(|s| s.register_obligation(obligation, now()))?;
        Ok(())
    }

    /// The requests conversations of the new engine asked and this engine
    /// has not taken yet (#1728), and its refusal of one.
    pub(crate) fn new_engine_requests(&self) -> Result<Vec<daimon_engine_flag::Request>> {
        Ok(self
            .with(|s| s.requests(Some("pending"), None))?
            .unwrap_or_default())
    }

    /// How long this process has failed to take the request (from its first
    /// failure, now if this is it).
    pub(crate) fn untaken_for(&self, r: &daimon_engine_flag::Request) -> Duration {
        self.untaken.lock().map_or(Duration::ZERO, |mut untaken| {
            untaken
                .entry(format!("{}/{}", r.requester, r.consultation))
                .or_insert_with(Instant::now)
                .elapsed()
        })
    }

    /// The consultations this engine took whose answer may not be in the
    /// ledger: every open one, and also those that returned when an answer
    /// may be missing ([`EngineFlag::answers_missing`]), which this clears.
    pub(crate) fn consultations(&self) -> Result<Vec<daimon_engine_flag::TakenConsultation>> {
        let all = self.answers_missing.swap(false, Ordering::SeqCst);
        let found = self.with(|s| s.consultations(all));
        if found.is_err() && all {
            self.answers_missing();
        }
        Ok(found?.unwrap_or_default())
    }

    /// An answer could not be written: the next look covers every one.
    pub(crate) fn answers_missing(&self) {
        self.answers_missing.store(true, Ordering::SeqCst);
    }

    /// An answer of this engine to a request of the new one: written once,
    /// also after a notice that there was none, which it corrects.
    pub(crate) fn emit_answer(
        &self,
        obligation: &Obligation,
        event_id: &str,
        kind: EventKind,
        body: &Value,
    ) -> Result<()> {
        if !self.obligation_engaged(obligation)? {
            return Ok(());
        }
        self.with(|s| s.emit_answer(obligation, event_id, kind, body, Engine::Old, now()))?;
        Ok(())
    }

    /// This engine's own word on a request that waits or got no answer: only
    /// while the ledger has no answer for it, and once.
    pub(crate) fn emit_notice(
        &self,
        obligation: &str,
        event_id: &str,
        kind: EventKind,
        text: &str,
    ) -> Result<()> {
        self.with(|s| s.emit_notice(obligation, event_id, kind, text, Engine::Old, now()))?;
        Ok(())
    }

    /// The word of the opening of a conversation that sleeps, for whoever
    /// commissioned something to it.
    pub(crate) fn tell_asked(
        &self,
        executor: &daimon_engine_flag::ConversationKey,
        name: &str,
        blocked: bool,
        text: &str,
    ) -> Result<()> {
        self.with(|s| s.tell_asked(executor, name, blocked, text, now()))?;
        Ok(())
    }

    /// Whether `every` passed since the last time this said so.
    pub(crate) fn look_due(&self, every: Duration) -> bool {
        self.store.is_some()
            && self.looked.lock().is_ok_and(|mut looked| {
                let due = looked.is_none_or(|at| at.elapsed() >= every);
                if due {
                    *looked = Some(Instant::now());
                }
                due
            })
    }

    /// How long this process has seen each of these waits as it is now
    /// (`state`); every other wait is forgotten.
    pub(crate) fn waits_since(&self, now: Vec<(String, String)>) -> BTreeMap<String, Duration> {
        let Ok(mut waits) = self.waits.lock() else {
            return BTreeMap::new();
        };
        let before = std::mem::take(&mut *waits);
        for (id, state) in now {
            let since = before
                .get(&id)
                .filter(|(was, _)| *was == state)
                .map_or_else(Instant::now, |(_, since)| *since);
            waits.insert(id, (state, since));
        }
        waits
            .iter()
            .map(|(id, (_, since))| (id.clone(), since.elapsed()))
            .collect()
    }

    /// The requests of a conversation still waiting for an answer (none
    /// without a flag): one answered without confirmation is over for it.
    pub(crate) fn open_obligations_of(&self, requester: SessionKey) -> Result<Vec<Obligation>> {
        let open = self.with(|s| s.unanswered())?.unwrap_or_default();
        Ok(open
            .into_iter()
            .filter(|o| o.requester == key(requester))
            .collect())
    }

    /// The name a conversation of the new engine gave itself.
    pub(crate) fn conversation_name(&self, k: SessionKey) -> Result<Option<String>> {
        let named = self.with(|s| s.conversation_named(key(k).as_str()))?;
        Ok(named.flatten().map(|(_, name)| name))
    }

    /// Refuses a pending request. The ledger decides between this and its
    /// obligation: nothing is written for one already taken, and one refused
    /// is never run.
    pub(crate) fn refuse(&self, r: &daimon_engine_flag::Request, reason: &str) -> Result<()> {
        self.with(|s| s.settle_request(r, true, reason))?;
        Ok(())
    }

    /// Events this engine must deliver to requesting conversations it owns.
    pub(crate) fn pending_events(&self) -> Result<Vec<ObligationEvent>> {
        if !self.any_engaged()? {
            return Ok(Vec::new());
        }
        Ok(self
            .with(|s| s.pending_events(Engine::Old))?
            .unwrap_or_default())
    }

    /// Closes a request this Gateway made under its author's `consultation`:
    /// its executor is reminded of it no more.
    pub(crate) fn close_asked(&self, requester: &ConversationKey, asked: &str) -> Result<()> {
        self.with(|s| s.close_asked(requester, asked, now()))?;
        Ok(())
    }

    /// Whether the ledger says the requester withdrew this obligation.
    pub(crate) fn withdrawn(&self, obligation: &str) -> Result<bool> {
        Ok(self.obligation_state(obligation)?.as_deref() == Some("withdrawn"))
    }

    /// What the ledger says of this obligation: `open`, `returned` or
    /// `withdrawn`.
    pub(crate) fn obligation_state(&self, obligation: &str) -> Result<Option<String>> {
        let found = self.with(|s| s.obligation(obligation))?.flatten();
        Ok(found.map(|o| o.state))
    }

    /// Review r10: each side learns the other's withdrawals. Open obligations
    /// this store says are no longer current are withdrawn in the ledger;
    /// the ledger's withdrawn ones are withdrawn here. Run on every pass and
    /// right after a stop.
    pub(crate) fn reconcile_withdrawals(&self, store: &crate::store::Store) -> Result<()> {
        if !self.any_engaged()? {
            return Ok(());
        }
        // Open requests of this store the ledger does not know yet (accepted
        // before it, or a registration that failed) come in by id (r11).
        for o in store.engine_flag_open_requests(None)? {
            self.register_obligation(&o)?;
        }
        let ids = |state: &str| -> Result<Vec<(String, ConversationKey)>> {
            Ok(self
                .with(|s| s.obligations_in(state))?
                .unwrap_or_default()
                .into_iter()
                .map(|o| (o.id, o.requester))
                .collect())
        };
        let open = ids("open")?;
        let withdrawn: Vec<String> = ids("withdrawn")?.into_iter().map(|(id, _)| id).collect();
        let open_ids: Vec<String> = open.iter().map(|(id, _)| id.clone()).collect();
        for id in store.engine_flag_reconcile_requests(&open_ids, &withdrawn)? {
            if let Some((_, requester)) = open.iter().find(|(o, _)| *o == id) {
                self.withdraw(requester, std::slice::from_ref(&id))?;
            }
        }
        Ok(())
    }

    /// The requester withdrew these obligations (its store says so).
    pub(crate) fn withdraw(&self, requester: &ConversationKey, ids: &[String]) -> Result<()> {
        for id in ids {
            self.with(|s| s.withdraw(requester, Some(id), now()))?;
        }
        Ok(())
    }

    /// Whether this engine may apply an event's effect to a requester it
    /// owns: the ledger orders its first admission against the requester's
    /// withdrawal (cross-check item 5).
    pub(crate) fn admit_effect(&self, event_id: &str) -> Result<EffectAdmission> {
        self.with(|s| s.admit_effect(event_id, Engine::Old, now()))?
            .context("Engine flag not configured")
    }

    /// The requester's receipt of an event (once; a second call returns the
    /// first receipt).
    pub(crate) fn deliver(&self, event_id: &str, receipt: &str) -> Result<()> {
        self.with(|s| s.deliver(event_id, Engine::Old, receipt, now()))?;
        Ok(())
    }

    /// The journal items waiting for this engine (after an aborted handover
    /// or a rollback), taken in order.
    pub(crate) fn claim(&self, limit: usize) -> Result<Vec<JournalEntry>> {
        // Switched off: what is this engine's waits, unreserved.
        if self.off {
            return Ok(Vec::new());
        }
        Ok(self
            .with(|s| s.claim(Engine::Old, now(), limit))?
            .unwrap_or_default())
    }

    /// Answers of new-core conversations this Gateway has not shown yet in
    /// the app (#1785).
    /// Only those due now: one that keeps failing waits behind the others.
    pub(crate) fn gateway_due(&self, limit: usize) -> Result<Vec<GatewayDelivery>> {
        Ok(self
            .with(|s| s.gateway_due(limit, now()))?
            .unwrap_or_default())
    }

    /// One could not be shown: tried again later. The failed attempts so far.
    pub(crate) fn gateway_failed(
        &self,
        conversation: &ConversationKey,
        id: &str,
        failure: &str,
    ) -> Result<u32> {
        Ok(self
            .with(|s| s.gateway_failed(conversation, id, failure, now()))?
            .unwrap_or_default())
    }

    /// Stages the bytes of a file an app original brings, beside the flag
    /// store, for the new core to take with the journal item (SabioAstra r4
    /// #1797-3). Returns their SHA-256.
    pub(crate) fn stage_file(&self, bytes: &[u8]) -> Result<String> {
        let path = self.path.as_ref().context("Engine flag not configured")?;
        Ok(daimon_engine_flag::stage_gateway_file(path, bytes)?)
    }

    /// The bytes of a file the new core handed with an answer, by digest,
    /// read whole and checked (at most `limit` bytes).
    pub(crate) fn gateway_file(&self, sha256: &str, limit: u64) -> Result<Vec<u8>> {
        let path = self.path.as_ref().context("Engine flag not configured")?;
        Ok(daimon_engine_flag::read_gateway_file(path, sha256, limit)?)
    }

    /// One of them is shown: this Gateway's receipt, written once.
    pub(crate) fn gateway_delivered(
        &self,
        conversation: &ConversationKey,
        id: &str,
        receipt: &str,
    ) -> Result<()> {
        self.with(|s| s.gateway_delivered(conversation, id, receipt, now()))?;
        Ok(())
    }

    /// What the clients of the Gateway owe (#1787), in the store of the flag.
    pub(crate) fn outbox<R>(
        &self,
        f: impl FnOnce(&mut FlagStore, u64) -> Result<R, daimon_engine_flag::FlagError>,
    ) -> Result<R> {
        self.with(|s| f(s, now()))?
            .context("Engine flag not configured")
    }

    /// Where a file that an item carries is.
    pub(crate) fn staged_path(&self, sha256: &str) -> Option<PathBuf> {
        let store = self.path.as_ref()?;
        Some(daimon_engine_flag::gateway_files(store).join(sha256))
    }

    /// Whether the conversation's journal item under `dedup` was applied by
    /// its owner (`None`: no such item, or compacted once applied).
    pub(crate) fn journal_applied(&self, k: SessionKey, dedup: &str) -> Result<Option<bool>> {
        Ok(self.with(|s| s.journal_applied(&key(k), dedup))?.flatten())
    }

    /// What became of the original the owner took from that item, once its
    /// entry recorded it (#1785).
    pub(crate) fn journal_outcome(
        &self,
        k: SessionKey,
        dedup: &str,
    ) -> Result<Option<daimon_engine_flag::JournalOutcome>> {
        Ok(self.with(|s| s.journal_outcome(&key(k), dedup))?.flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: SessionKey = SessionKey {
        chat_id: -1001,
        thread_id: 7,
    };

    #[test]
    fn without_a_flag_every_conversation_is_this_engines() {
        let f = EngineFlag::disabled();
        let route = f
            .admit(
                K,
                EntryPoint::Telegram,
                IngressKind::Human,
                "tg:1",
                || unreachable!(),
            )
            .unwrap();
        assert_eq!(route, Route::Here(None));
        assert!(f.owns(K).unwrap());
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || unreachable!())
                .unwrap(),
            Route::Here(None)
        );
    }

    #[test]
    fn with_a_flag_a_conversation_never_moved_stays_here_and_a_moved_one_is_journaled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        // Opted in: a direct admission is leased, so it holds the rest of
        // a handover begun while it runs.
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path.clone(),
            topics: vec![key(K).as_str().to_string()],
            cross_engine: false,
            doors: Default::default(),
            old_engine_off: false,
            new_topic_door: None,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap();
        assert_eq!(
            f.admit(
                K,
                EntryPoint::Telegram,
                IngressKind::Human,
                "tg:1",
                || serde_json::json!({})
            )
            .unwrap(),
            Route::Here(Some(1))
        );
        // The driver begins moving it: from now on it is journaled.
        let mut driver = FlagStore::open(&path).unwrap();
        let h = driver.begin(&key(K), Engine::New, now(), 60_000).unwrap();
        assert_eq!(
            f.admit(
                K,
                EntryPoint::SessionRequest,
                IngressKind::Return,
                "instr:1",
                || serde_json::json!({})
            )
            .unwrap(),
            Route::Journaled
        );
        // A human stop aborts it: the conversation stays here and takes
        // what was journaled meanwhile, the stop after it (in order).
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || serde_json::json!({}))
                .unwrap(),
            Route::Journaled
        );
        assert!(driver.handover(&key(K)).unwrap().is_none(), "{}", h.id);
        let taken = f.claim(10).unwrap();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].conversation, key(K));
        // The journal loop confirms what it took (an instruction stays
        // retained in this engine's store, which retries it).
        for item in &taken {
            f.ack(item.seq).unwrap();
        }
        // Its own store retries the instruction: accepted here now.
        assert_eq!(
            f.admit(
                K,
                EntryPoint::SessionRequest,
                IngressKind::Return,
                "instr:1",
                || serde_json::json!({})
            )
            .unwrap(),
            Route::Here(Some(2))
        );
        assert!(f.owns(K).unwrap());
    }

    /// M5 finding 5: with a store and no owner record, no handover and no
    /// opt-in, the flag is inert: no admission lease, no obligation in the
    /// ledger, no pending event. The first owner record engages it for that
    /// conversation only.
    #[test]
    fn a_topic_of_the_new_engine_is_refused_cross_engine_requests_unless_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let rewrite = SessionKey {
            chat_id: -1001,
            thread_id: 77,
        };
        FlagStore::open(&path)
            .unwrap()
            .assign(&key(rewrite), Engine::New, now())
            .unwrap();
        for (cross_engine, refused) in [(false, true), (true, false)] {
            let f = EngineFlag::open(Some(&EngineFlagConfig {
                store: path.clone(),
                topics: Vec::new(),
                cross_engine,
                doors: Default::default(),
                old_engine_off: false,
                new_topic_door: None,
                global_stop: None,
                goes_on: Default::default(),
            }))
            .unwrap();
            assert!(f.foreign(rewrite).unwrap());
            assert_eq!(f.refuses_cross_engine(rewrite).unwrap(), refused);
            // A topic of this engine is never refused.
            let ours = SessionKey {
                chat_id: -1001,
                thread_id: 78,
            };
            assert!(!f.refuses_cross_engine(ours).unwrap());
        }
    }

    /// Only a conversation of the new core applies the pause: the other one
    /// goes on, and so do its clocks.
    #[test]
    fn the_pause_is_counted_only_where_it_holds_something() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let mut store = FlagStore::open(&path).unwrap();
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path,
            topics: vec!["*".into()],
            cross_engine: false,
            doors: Default::default(),
            old_engine_off: false,
            global_stop: None,
            goes_on: Default::default(),
            new_topic_door: None,
        }))
        .unwrap();
        let at = now();
        let ask = daimon_engine_flag::PauseAsk::Stand("100".into(), at + 600_000);
        store.decide_pause((at, 1), &ask, at).unwrap();
        let at = i64::try_from(at).unwrap();
        let stood = |f: &EngineFlag| f.stood(K, at - 60_000, at + 60_000);
        assert_eq!(stood(&f), Some(0));
        store.assign(&key(K), Engine::New, 1).unwrap();
        assert_eq!(stood(&f), Some(60_000));
        assert_eq!(stood(&EngineFlag::disabled()), Some(0));
    }

    /// Kept, so that no commission opens it; what may still run is stopped here.
    #[test]
    fn a_stop_to_one_that_sleeps_is_kept_where_nothing_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("flag.sqlite");
        let open = |off| {
            EngineFlag::open(Some(&EngineFlagConfig {
                store: store.clone(),
                topics: vec!["*".into()],
                cross_engine: true,
                doors: Default::default(),
                old_engine_off: off,
                global_stop: None,
                goes_on: Default::default(),
                new_topic_door: None,
            }))
            .unwrap()
        };
        let stop = |f: &EngineFlag, dedup: &str, at_rest| {
            let payload = || serde_json::json!({"x_control": {"command": "/stop", "args": ""}});
            f.stop_or_keep(K, EntryPoint::Telegram, dedup, payload, || Ok(at_rest))
                .unwrap()
        };
        let on = open(false);
        let here = stop(&on, "tg:1", true);
        assert!(matches!(here, Route::Here(Some(_))), "this engine serves");
        drop(on.confirm_on_drop(here));
        drop(on);
        let f = open(true);
        let running = stop(&f, "tg:2", false);
        assert!(matches!(running, Route::Here(Some(_))));
        drop(f.confirm_on_drop(running));
        assert_eq!(stop(&f, "tg:3", true), Route::Journaled);
        assert_eq!(stop(&f, "tg:3", true), Route::Journaled, "the same again");
        let kept = FlagStore::open(&store).unwrap().journal(&key(K)).unwrap();
        assert_eq!(kept.len(), 1);
    }

    /// #1694: a door opens requests to its conversation alone, and only while
    /// the new engine owns it. One the door did not take is due again later;
    /// one it took is not sent again by this process.
    #[test]
    fn a_door_takes_requests_for_its_conversation_of_the_new_engine_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let topic = |thread_id| SessionKey {
            chat_id: -1001,
            thread_id,
        };
        let (rewrite, other, ours) = (topic(77), topic(78), topic(79));
        let mut driver = FlagStore::open(&path).unwrap();
        for k in [rewrite, other] {
            driver.assign(&key(k), Engine::New, now()).unwrap();
        }
        let door = PathBuf::from("/run/door.sock");
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path,
            topics: Vec::new(),
            cross_engine: false,
            doors: [rewrite, ours]
                .map(|k| (key(k).as_str().to_string(), door.clone()))
                .into(),
            old_engine_off: false,
            new_topic_door: None,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap();
        assert_eq!(f.door(rewrite).unwrap(), Some(door));
        assert!(!f.refuses_cross_engine(rewrite).unwrap());
        assert!(f.refuses_cross_engine(other).unwrap());
        assert_eq!(f.door(ours).unwrap(), None);

        assert!(f.door_due("i1"));
        let waiting = Handed::Waiting("closed".into());
        assert!(f.door_answered("i1", waiting.clone()));
        assert!(!f.door_answered("i1", waiting), "the same reason again");
        assert!(!f.door_due("i1"), "not before the retry interval");
        f.door_answered("i2", Handed::Accepted("o1".into()));
        assert!(!f.door_due("i2"));
        // One that its door took and got no word: said once, after its time.
        let hour = Duration::from_secs(3600);
        assert!(f.door_took("i2", hour) && !f.door_overdue("i2", hour));
        assert!(f.door_overdue("i2", Duration::ZERO) && !f.door_overdue("i2", Duration::ZERO));
        assert!(
            !f.door_overdue("i1", Duration::ZERO),
            "its door has not taken it"
        );
    }

    /// #1778: a topic born on the new engine is asked through the door its
    /// entry will have; one that moved there with no door still refuses.
    #[test]
    fn a_topic_born_on_the_new_engine_has_its_door_by_its_thread() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("flag.sqlite");
        let topic = |thread_id| SessionKey {
            chat_id: -1001,
            thread_id,
        };
        let config = |door: Option<&str>| EngineFlagConfig {
            store: store.clone(),
            topics: Vec::new(),
            cross_engine: false,
            doors: Default::default(),
            new_topic_door: door.map(str::to_string),
            global_stop: None,
            goes_on: Default::default(),
            old_engine_off: false,
        };
        for bad in ["door.sock", "/run/door.sock"] {
            assert!(EngineFlag::open(Some(&config(Some(bad)))).is_err(), "{bad}");
        }
        let off = EngineFlag::open(Some(&config(None))).unwrap();
        assert!(!off.waits_for_new_topics() && !off.has_doors());
        let f = EngineFlag::open(Some(&config(Some("/run/t{thread}/door.sock")))).unwrap();
        assert!(f.waits_for_new_topics() && f.has_doors());
        assert_eq!(f.door(topic(8)).unwrap(), None, "still this engine's");
        f.born_there(topic(8), "Garden").unwrap();
        f.born_there(topic(8), "Garden").unwrap(); // the same update again
        assert_eq!(f.door(topic(8)).unwrap(), Some("/run/t8/door.sock".into()));
        assert!(!f.refuses_cross_engine(topic(8)).unwrap());
        assert!(off.refuses_cross_engine(topic(8)).unwrap());
        assert_eq!(f.born().unwrap(), [("-1001:8".into(), "Garden".into())]);
        // One this engine already has stays here.
        let mut driver = FlagStore::open(&store).unwrap();
        driver.assign(&key(topic(9)), Engine::Old, now()).unwrap();
        assert!(f.born_there(topic(9), "Other").is_err());
        assert_eq!(f.door(topic(9)).unwrap(), None);
    }

    /// #1694: `session_receive` reads what the ledger gave this requester: a
    /// result its Stop suppressed, or nobody decided yet, is not there.
    #[test]
    fn a_suppressed_result_is_not_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let topic = |thread_id| SessionKey {
            chat_id: -1001,
            thread_id,
        };
        let (asks, rewrite) = (topic(7), topic(8));
        let mut entry = FlagStore::open(&path).unwrap();
        entry.assign(&key(rewrite), Engine::New, now()).unwrap();
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path,
            topics: Vec::new(),
            cross_engine: false,
            doors: Default::default(),
            old_engine_off: false,
            new_topic_door: None,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap();
        let mut answered = |id: &str| {
            f.register_obligation(&obligation(id, asks, rewrite, id, "e"))
                .unwrap();
            let (event, body) = (format!("{id}:1"), serde_json::json!({"text": id}));
            let kind = EventKind::Completed;
            entry
                .emit(id, &event, kind, &body, Engine::New, now())
                .unwrap();
            event
        };
        let (kept, dropped) = (answered("kept"), answered("dropped"));
        let read = |id: &str| f.results(asks, id).unwrap();
        assert!(read("kept").is_empty(), "undecided");
        f.admit_effect(&kept).unwrap();
        f.withdraw(&key(asks), &["kept".into(), "dropped".into()])
            .unwrap();
        assert_eq!(
            f.admit_effect(&dropped).unwrap(),
            EffectAdmission::Withdrawn
        );
        f.deliver(&dropped, "suppressed:request withdrawn").unwrap();
        assert!(read("dropped").is_empty());
        assert_eq!(read("kept")[0]["text"], "kept");
        assert!(f.results(topic(9), "kept").unwrap().is_empty());
    }

    /// A conversation stays because `goes_on` has it, which is refused where it
    /// is written badly, or because whoever moves the others says so. None of
    /// them once the new engine has it, or while it moves.
    #[test]
    fn a_conversation_stays_where_its_owner_says_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let with = |goes_on: &[&str]| {
            EngineFlag::open(Some(&EngineFlagConfig {
                store: path.clone(),
                topics: vec!["*".into()],
                cross_engine: false,
                doors: Default::default(),
                old_engine_off: true,
                new_topic_door: None,
                global_stop: None,
                goes_on: (goes_on.iter())
                    .map(|old| (old.to_string(), "100:9".to_owned()))
                    .collect(),
            }))
        };
        for bad in ["garden", "100", "100:07", "+100:7", "100:0"] {
            assert!(with(&[bad]).is_err(), "{bad:?}");
        }
        let topic = |thread| SessionKey::new(100, Some(thread));
        let f = with(&["100:7", "100:6"]).unwrap();
        let mut driver = FlagStore::open(&path).unwrap();
        driver
            .say_stays(&["100:7", "100:8"].map(String::from))
            .unwrap();
        let stays = |thread| f.stays(topic(thread)).unwrap();
        assert_eq!([6, 7, 8, 9].map(stays), [true, true, true, false]);
        let h = driver
            .begin(&key(topic(8)), Engine::New, now(), 60_000)
            .unwrap();
        assert!(!stays(8), "it moves");
        driver.abort(&h.id, "x", now()).unwrap();
        assert!(stays(8));
        for thread in [6, 8] {
            driver
                .assign(&key(topic(thread)), Engine::New, now())
                .unwrap();
            assert!(!stays(thread), "it is of the new one");
        }
    }

    /// A topic with leave moves at its message, once: only opted in, with the
    /// door of those topics, at rest, and never for an item applied from the
    /// journal. Its requests find the door that its entry was given.
    #[tokio::test]
    async fn a_topic_with_leave_moves_at_its_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let door = format!("{}/t{{thread}}/door/door.sock", dir.path().display());
        let with = |topics: &[&str], door: Option<&str>, old_engine_off| {
            EngineFlag::open(Some(&EngineFlagConfig {
                store: path.clone(),
                topics: topics.iter().map(|t| t.to_string()).collect(),
                cross_engine: false,
                doors: Default::default(),
                old_engine_off,
                new_topic_door: door.map(str::to_string),
                global_stop: None,
                goes_on: Default::default(),
            }))
            .unwrap()
        };
        let open = |topics: &[&str], door| with(topics, door, false);
        let f = open(&["*"], Some(&door));
        let moves = |f: &EngineFlag, rest: bool| f.moves_by_message(K, None, || Ok(rest)).unwrap();
        assert!(
            !f.moves_by_message(K, None, || unreachable!("no leave"))
                .unwrap()
        );
        let mut driver = FlagStore::open(&path).unwrap();
        driver.may_move(&[key(K)], now() + 60_000).unwrap();
        assert!(!moves(&open(&[], Some(&door)), true), "not opted in");
        assert!(!moves(&open(&["*"], None), true), "it would have no door");
        let off = with(&["*"], Some(&door), true);
        assert!(!moves(&off, false), "something of it still runs here");
        assert!(!moves(&f, false), "not at rest");
        let applied = applying(K, async { moves(&f, true) });
        assert!(!applied.await, "it was journaled");
        assert!(moves(&f, true));
        assert!(!moves(&f, true), "once");
        let said = f.admit(K, EntryPoint::Telegram, IngressKind::Human, "tg:1", || {
            Value::Null
        });
        assert_eq!(said.unwrap(), Route::Journaled);

        // One that moved by hand has no door here; one that moved so, its own.
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO owners VALUES(?1, 'new', 1, 0, 1)",
            [key(K).as_str()],
        )
        .unwrap();
        assert_eq!(f.door(K).unwrap(), None);
        let own = PathBuf::from(door.replace("{thread}", &K.thread_id.to_string()));
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        assert_eq!(f.door(K).unwrap(), Some(own));
    }

    #[test]
    fn without_an_owner_or_an_opt_in_the_flag_is_inert() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path.clone(),
            topics: Vec::new(),
            cross_engine: false,
            doors: Default::default(),
            old_engine_off: false,
            new_topic_door: None,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap();
        const OTHER: SessionKey = SessionKey {
            chat_id: -1001,
            thread_id: 9,
        };
        assert!(!f.any_engaged().unwrap());
        assert_eq!(
            f.admit(K, EntryPoint::Telegram, IngressKind::Human, "tg:1", || {
                unreachable!("inert: no payload is built")
            })
            .unwrap(),
            Route::Here(None)
        );
        assert_eq!(f.try_direct(K).unwrap(), Route::Here(None));
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || unreachable!())
                .unwrap(),
            Route::Here(None)
        );
        f.register_obligation(&obligation("req-1", K, OTHER, "instr-1", "epoch"))
            .unwrap();
        assert!(f.pending_events().unwrap().is_empty());
        let rows = |table: &str| -> i64 {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(rows("obligations"), 0, "no ledger row without an owner");
        assert_eq!(rows("admissions"), 0, "no admission lease without an owner");
        assert_eq!(rows("journal"), 0);

        // An owner record engages the flag for that conversation only.
        let mut driver = FlagStore::open(&path).unwrap();
        driver.assign(&key(K), Engine::Old, now()).unwrap();
        assert!(f.engaged(K).unwrap() && !f.engaged(OTHER).unwrap());
        f.register_obligation(&obligation("req-2", K, OTHER, "instr-2", "epoch"))
            .unwrap();
        f.register_obligation(&obligation("req-3", OTHER, OTHER, "instr-3", "epoch"))
            .unwrap();
        assert_eq!(rows("obligations"), 1, "only the engaged conversation's");
    }

    #[test]
    fn switched_off_this_engine_takes_nothing_of_its_own_and_on_again_it_takes_all_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let open = |old_engine_off| {
            EngineFlag::open(Some(&EngineFlagConfig {
                store: path.clone(),
                topics: Vec::new(),
                cross_engine: false,
                doors: Default::default(),
                old_engine_off,
                new_topic_door: None,
                global_stop: None,
                goes_on: Default::default(),
            }))
            .unwrap()
        };
        const MOVED: SessionKey = SessionKey {
            chat_id: -1001,
            thread_id: 9,
        };
        FlagStore::open(&path)
            .unwrap()
            .assign(&key(MOVED), Engine::New, now())
            .unwrap();
        let send = |f: &EngineFlag, k, id: &str| {
            f.admit(
                k,
                EntryPoint::Telegram,
                IngressKind::Human,
                id,
                || serde_json::json!({"id": id}),
            )
            .unwrap()
        };
        let off = open(true);
        // A conversation never moved nor opted in waits too, once per item.
        for id in ["tg:1", "tg:1", "tg:2"] {
            assert_eq!(send(&off, K, id), Route::Journaled);
        }
        assert_eq!(off.try_direct(K).unwrap(), Route::Journaled);
        assert!(off.asleep(K).unwrap() && off.any_engaged().unwrap());
        assert!(off.claim(50).unwrap().is_empty() && off.unapplied().unwrap().is_empty());
        // The new core's conversation is journaled for it, as always.
        assert_eq!(send(&off, MOVED, "tg:3"), Route::Journaled);
        assert!(!off.asleep(MOVED).unwrap());
        // Kept however long it waits.
        FlagStore::open(&path)
            .unwrap()
            .compact(now() + 1_000_000_000_000, 0)
            .unwrap();
        drop(off);

        // On again: what waited comes first and in order; a later message
        // stays behind it until it is applied.
        let on = open(false);
        assert_eq!(send(&on, K, "tg:4"), Route::Journaled);
        let taken = on.claim(50).unwrap();
        let ids: Vec<_> = taken.iter().map(|e| e.payload["id"].clone()).collect();
        assert_eq!(ids, ["tg:1", "tg:2", "tg:4"]);
        assert_eq!(send(&on, K, "tg:5"), Route::Journaled);
        for item in on.claim(50).unwrap().iter().chain(&taken) {
            on.ack(item.seq).unwrap();
        }
        assert_eq!(send(&on, K, "tg:6"), Route::Here(None), "inert again");
    }
}
