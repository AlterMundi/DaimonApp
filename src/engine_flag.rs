//! The Gateway's side of the engine flag store (core-spec §5 M4, ADR 0008).
//!
//! Every entry point of this Gateway (Telegram, the web client's input
//! submission, Matrix, mailbox and heartbeat returns, session requests, alert
//! producers, a person's Stop) writes what comes for a conversation in the
//! durable journal of the shared store, and the conversation's entry of the new
//! core takes it from there. This Gateway answers nothing itself. Without an
//! `[engine_flag]` section nothing is opened and nothing is journaled.
//!
//! A conversation that no entry has waits ([`EngineFlag::asleep`]): for the
//! opener, if it is one that the new core may take; for nobody, if the engine
//! that this Gateway had before answered there
//! ([`EngineFlag::nobody_answers`]), and then its person is told.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use daimon_engine_flag::{
    Admission, ClosedCommand, CommandAdmission, ConversationKey, Engine, EventKind, FlagStore,
    GatewayDelivery, JournalEntry, Obligation, ObligationEvent, Pause, PauseAnswer, PauseAsk,
    PauseCame,
};
pub(crate) use daimon_engine_flag::{EntryPoint, IngressKind};
use serde::Deserialize;
use serde_json::Value;

use crate::installed::GlobalStop;
use crate::models::SessionKey;

/// Gives back a reservation when dropped ([`EngineFlag::reserve`]).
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
    /// The flag store shared with the entries of the new core.
    pub store: PathBuf,
    /// Requests across engines through the obligation ledger (session
    /// requests to a conversation of the new core, consultations from
    /// it). Off (the default; the isolated start of #Rewrite,
    /// docs/core-rewrite-entry.md): such a request is refused before it is
    /// accepted, with the refusal visible to the requester.
    #[serde(default)]
    pub cross_engine: bool,
    /// The local door of each conversation the new core owns and that takes
    /// requests (`CHAT:THREAD` = the socket in its entry's configuration,
    /// #1694). Session requests go through it, with `cross_engine` on or off.
    #[serde(default)]
    pub doors: BTreeMap<String, PathBuf>,
    /// The door of a topic born on the new core that `doors` does not name:
    /// a path with `{thread}`, where `scripts/topic/open_topic.py` puts it
    /// (#1778). A request to one with no entry yet waits for it, and its
    /// sender is told. It is also the switch: without it (the default) a topic
    /// that the paired human opens waits. With it, too, until the acceptance
    /// report of its class is valid.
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
    /// it.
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

/// What the new core's door did with a request of this Gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Handed {
    /// It is an original there: its id.
    Accepted(String),
    /// Not accepted yet, and why. It is sent again by itself.
    Waiting(String),
}

/// A request the door did not take is sent again this often.
const DOOR_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// The flag as this Gateway uses it.
pub(crate) struct EngineFlag {
    store: Option<Mutex<FlagStore>>,
    /// `EngineFlagConfig::cross_engine`.
    cross_engine: bool,
    /// `EngineFlagConfig::doors`.
    doors: BTreeMap<String, PathBuf>,
    /// `EngineFlagConfig::new_topic_door`.
    new_topic_door: Option<String>,
    /// `EngineFlagConfig::store`: beside it, the files the new core hands to
    /// this Gateway (daimon_engine_flag::gateway_files).
    path: Option<PathBuf>,
    /// `EngineFlagConfig::global_stop`.
    global_stop: GlobalStop,
    /// `EngineFlagConfig::goes_on`.
    goes_on: BTreeSet<String>,
    /// The notices that nobody answers which are not recorded yet, by their id.
    not_told: Mutex<BTreeMap<String, Offered>>,
    /// The instructions this process sent through a door. A restart sends
    /// the open ones once more, and the door finds the same originals.
    handed: Mutex<BTreeMap<String, (Handed, Instant)>>,
    /// Since when this process sees each request of the new core wait as
    /// it does ([`EngineFlag::waits_since`]).
    waits: Mutex<BTreeMap<String, (String, Instant)>>,
    /// Since when this process fails to take each request of the new core.
    untaken: Mutex<BTreeMap<String, Instant>>,
    /// When the waits were looked at last.
    looked: Mutex<Option<Instant>>,
    /// Whether an answer to the new core may be missing in the ledger that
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

/// The native session and turn of a request a conversation of the new core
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
    /// No flag: this Gateway takes nothing for anybody.
    pub(crate) fn disabled() -> Self {
        Self {
            store: None,
            cross_engine: false,
            doors: BTreeMap::new(),
            new_topic_door: None,
            path: None,
            global_stop: GlobalStop::Off,
            goes_on: BTreeSet::new(),
            not_told: Mutex::default(),
            handed: Mutex::default(),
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
            .release_engine_admissions(Engine::Gateway)
            .context("Could not release the earlier process's admissions")?;
        Ok(Self {
            store: Some(Mutex::new(store)),
            cross_engine: config.cross_engine,
            doors: config.doors.clone(),
            new_topic_door: config.new_topic_door.clone(),
            path: Some(config.store.clone()),
            global_stop: GlobalStop::asked(config.global_stop.as_deref()),
            goes_on,
            not_told: Mutex::default(),
            handed: Mutex::default(),
            waits: Mutex::default(),
            untaken: Mutex::default(),
            looked: Mutex::default(),
            answers_missing: AtomicBool::new(true),
        })
    }

    /// Names the Gateway's store to whoever has to know that it never served a
    /// topic: the gate of those born on the new core, and
    /// [`EngineFlag::stays`].
    pub(crate) fn name_store(&self, path: &std::path::Path) -> Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        // What this Gateway runs with, for the gate and the entries' health.
        let on = self.waits_for_new_topics();
        let path = std::fs::canonicalize(path)?;
        self.with(|s| {
            s.new_topic_door(on)?;
            s.name_old_store(&path)
        })?;
        Ok(())
    }

    pub(crate) fn enabled(&self) -> bool {
        self.store.is_some()
    }

    /// No entry has the conversation: what arrives for it waits, and the person
    /// is told so.
    pub(crate) fn asleep(&self, k: SessionKey) -> Result<bool> {
        Ok(self.enabled() && !self.foreign(k)?)
    }

    /// The conversations where nobody may answer and something came:
    /// [`EngineFlag::nobody_answers`] says of each.
    pub(crate) fn all_that_stay(&self) -> Result<Vec<String>> {
        Ok(self.with(|s| s.untaken())?.unwrap_or_default())
    }

    /// Whether nobody answers there now, nor will: no entry has it, and the
    /// engine that this Gateway had before served it, or `goes_on` names it.
    pub(crate) fn nobody_answers(&self, k: SessionKey) -> Result<bool> {
        let id = key(k);
        if !self.asleep(k)? {
            return Ok(false);
        }
        if self.goes_on.contains(id.as_str()) {
            return Ok(true);
        }
        let left = self.with(|s| Ok(s.left_behind(&id)))?;
        left.unwrap_or(Ok(false)).map_err(anyhow::Error::msg)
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

    /// Whether requests across engines are taken (`cross_engine`).
    pub(crate) fn cross_engine(&self) -> bool {
        self.cross_engine
    }

    /// True when the new core has the conversation (its record names it):
    /// never one that sleeps, which is nobody's.
    pub(crate) fn foreign(&self, k: SessionKey) -> Result<bool> {
        Ok(self
            .with(|s| s.owner(&key(k)))?
            .is_some_and(|o| o.engine == Some(Engine::New)))
    }

    /// True when a request from this Gateway to the conversation must be
    /// refused before it is accepted: the new core has it, it has no door
    /// and requests across engines are off.
    pub(crate) fn refuses_cross_engine(&self, k: SessionKey) -> Result<bool> {
        Ok(!self.cross_engine && self.door(k)?.is_none() && self.foreign(k)?)
    }

    /// Whether a request of `caller` may be handed on now: always for the
    /// Gateway's own; for the new core's (#1728) only behind its journal (a
    /// Stop not applied yet) and while the ledger holds it open.
    pub(crate) fn may_hand(&self, caller: SessionKey, obligation: &str) -> Result<bool> {
        let behalf = |s: &mut FlagStore| s.on_behalf(&key(caller), obligation);
        Ok(!self.foreign(caller)? || self.with(behalf)?.unwrap_or(true))
    }

    /// The door of a conversation of the new core, when it has one.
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

    /// Whether requests to the topics born on the new core wait for their
    /// door (`new_topic_door`).
    pub(crate) fn waits_for_new_topics(&self) -> bool {
        self.enabled() && self.new_topic_door.is_some()
    }

    /// Whether a topic the paired human opens is the new core's: with the
    /// switch, while somebody opens the entries of those topics, and once the
    /// acceptance report of their class is valid: it is never born with less
    /// than it needs. Otherwise it waits ([`Self::born_late`]).
    pub(crate) fn takes_new_topics(&self) -> Result<bool> {
        let takes =
            |s: &mut FlagStore| Ok(s.opener_works(now())? && s.common_topic_accepted(now())?);
        Ok(self.waits_for_new_topics() && self.with(takes)?.unwrap_or(false))
    }

    /// Gives a topic just opened to the new core, before anything of it is
    /// journaled.
    pub(crate) fn born_there(&self, k: SessionKey, name: &str) -> Result<()> {
        self.with(|s| {
            s.assign(&key(k), Engine::New, now())?;
            s.register_conversation(&key(k), name, now())
        })?;
        Ok(())
    }

    /// Says to the new core up to which number this Gateway knows topics.
    pub(crate) fn local_topics_until(&self, chat: i64, highest: i64) -> Result<()> {
        self.with(|s| s.local_topics_until(chat, highest))?;
        Ok(())
    }

    /// [`Self::born_there`] of one that was opened while the new core did not
    /// take it: what waits there goes with it. False when this Gateway served
    /// anything of it, or the person stopped it meanwhile.
    pub(crate) fn born_late(&self, k: SessionKey, human: i64, name: &str) -> Result<bool> {
        let id = key(k);
        let born = |s: &mut FlagStore| {
            Ok(s.old_history(&id) == Ok(0) && s.assign_held(&id, human, name, now())?)
        };
        Ok(self.with(born)?.unwrap_or(false))
    }

    /// The conversations of the new core, with their names.
    pub(crate) fn owned(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .with(|s| s.owned_here())?
            .unwrap_or_default()
            .into_iter()
            .map(|(k, name)| (k.as_str().to_string(), name))
            .collect())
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

    /// Records the door's answer; true when it is news.
    pub(crate) fn door_answered(&self, instruction: &str, answer: Handed) -> bool {
        self.handed.lock().is_ok_and(|mut handed| {
            let before = handed.insert(instruction.into(), (answer.clone(), Instant::now()));
            before.is_none_or(|(h, _)| h != answer)
        })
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

    /// Writes one ingress item in the journal of the conversation, for its
    /// entry. Without the flag nobody would take it: an error, and it is not
    /// accepted.
    pub(crate) fn admit(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: impl FnOnce() -> Value,
    ) -> Result<()> {
        anyhow::ensure!(
            self.enabled(),
            "This Gateway has no [engine_flag]: there is nobody to give it to"
        );
        let payload = payload();
        let admission =
            self.with(|s| s.journal_for_owner(&key(k), entry, kind, dedup, &payload, now()))?;
        if let Some(Admission::Journaled {
            seq,
            owner,
            duplicate,
        }) = admission
        {
            tracing::info!(conversation = %key(k), seq, owner = named(owner), duplicate, entry = entry.as_str(),
                "Ingress journaled for the conversation's entry");
        }
        Ok(())
    }

    /// What this person said, or other conversations commissioned, to
    /// conversations that no entry has, and nobody has taken yet.
    pub(crate) fn held(&self, human: i64) -> Result<Vec<daimon_engine_flag::Held>> {
        Ok(self.with(|s| s.held(human))?.unwrap_or_default())
    }

    /// What this person wrote to topics of the new core that no entry took,
    /// once whoever opens them stopped, and since when that is. While it works
    /// it says itself why one does not open.
    pub(crate) fn unopened(&self, human: i64) -> Result<(u64, Vec<daimon_engine_flag::Held>)> {
        if !self.waits_for_new_topics() {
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

    /// Does `work` on a conversation while nothing can come in for it ([`FlagStore::while_it_sleeps`]). It
    /// refuses one that something may still wake. Whoever calls it may have the
    /// Gateway's store, and `work` asks nothing of the flag.
    pub(crate) fn while_asleep<R>(
        &self,
        k: SessionKey,
        human: i64,
        work: impl FnOnce() -> Result<R>,
    ) -> Result<R> {
        let done = self.with(|s| s.while_it_sleeps(&key(k), human, work))?;
        done.flatten().context(
            "Unsettled work is closed only in a topic where nothing waits: no message, no commission and no Stop",
        )?
    }

    /// Since when nobody gives the new core the topics that wait for it: whoever
    /// opens them stopped then, or (0) it takes none here. `None`: it takes them.
    pub(crate) fn nobody_opens_since(&self) -> Result<Option<u64>> {
        if !self.enabled() || self.takes_new_topics()? {
            return Ok(None);
        }
        let missed = self.with(|s| s.opener_missed(now()))?.flatten();
        Ok(Some(missed.unwrap_or(0)))
    }

    /// Queues a command of the app for the conversation's entry, when that
    /// entry takes commands. `None`: no flag, this Gateway serves everything.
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

    /// The name was taken into this Gateway's store.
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
            _ => Ok(0),
        });
        i64::try_from(stood.ok()?.unwrap_or(0)).ok()
    }

    /// What each conversation says of it.
    pub(crate) fn pause_answers(&self, pause: &str) -> Result<Vec<PauseAnswer>> {
        Ok(self.with(|s| s.pause_answers(pause))?.unwrap_or_default())
    }

    fn confirm(&self, admission: u64) {
        if let Err(error) = self.with(|s| s.release_direct(admission)) {
            tracing::warn!("Engine flag confirmation failed: {error:#}");
        }
    }

    /// A reservation of this Gateway on a conversation that its entry has (#1823
    /// review r3), released when the guard is dropped. `None`, and nothing
    /// recorded, where no entry has it.
    pub(crate) fn reserve(&self, k: SessionKey) -> Result<Option<ConfirmGuard<'_>>> {
        let granted = self.with(|s| {
            let revision = s.owner(&key(k))?.revision;
            s.bridge_reserve(&key(k), Engine::Gateway, revision, now())
        })?;
        Ok(granted.flatten().map(|id| ConfirmGuard {
            flag: self,
            admission: Some(id),
        }))
    }

    /// The reservations that this Gateway holds on the
    /// conversation now (0 without a flag for it).
    pub(crate) fn admissions_held(&self, k: SessionKey) -> Result<u64> {
        Ok(self
            .with(|s| s.admissions_of(&key(k), Engine::Gateway))?
            .unwrap_or(0))
    }

    /// Binds what a request asks to its ledger record, before it is sent.
    pub(crate) fn bind_request(&self, obligation: &str, content: &Value) -> Result<()> {
        self.with(|s| s.bind_request(obligation, content))?
            .context("Engine flag not configured")
    }

    /// Records an obligation this Gateway hands to the other one.
    pub(crate) fn register_obligation(&self, obligation: &Obligation) -> Result<()> {
        self.with(|s| s.register_obligation(obligation, now()))?;
        Ok(())
    }

    /// The requests conversations of the new core asked and this Gateway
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

    /// The consultations this Gateway took whose answer may not be in the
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

    /// An answer of this Gateway to a request of the new one: written once,
    /// also after a notice that there was none, which it corrects.
    pub(crate) fn emit_answer(
        &self,
        obligation: &Obligation,
        event_id: &str,
        kind: EventKind,
        body: &Value,
    ) -> Result<()> {
        self.with(|s| s.emit_answer(obligation, event_id, kind, body, Engine::Gateway, now()))?;
        Ok(())
    }

    /// This Gateway's own word on a request that waits or got no answer: only
    /// while the ledger has no answer for it, and once.
    pub(crate) fn emit_notice(
        &self,
        obligation: &str,
        event_id: &str,
        kind: EventKind,
        text: &str,
    ) -> Result<()> {
        self.with(|s| s.emit_notice(obligation, event_id, kind, text, Engine::Gateway, now()))?;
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

    /// The name a conversation of the new core gave itself.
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

    /// Events this Gateway must deliver to requesting conversations it owns.
    pub(crate) fn pending_events(&self) -> Result<Vec<ObligationEvent>> {
        Ok(self
            .with(|s| s.pending_events(Engine::Gateway))?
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
        if !self.enabled() {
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

    /// The requester's receipt of an event (once; a second call returns the
    /// first receipt).
    pub(crate) fn deliver(&self, event_id: &str, receipt: &str) -> Result<()> {
        self.with(|s| s.deliver(event_id, Engine::Gateway, receipt, now()))?;
        Ok(())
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

    fn config(store: &std::path::Path) -> EngineFlagConfig {
        EngineFlagConfig {
            store: store.to_path_buf(),
            cross_engine: false,
            doors: Default::default(),
            new_topic_door: None,
            global_stop: None,
            goes_on: Default::default(),
        }
    }

    const K: SessionKey = SessionKey {
        chat_id: -1001,
        thread_id: 7,
    };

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
                cross_engine,
                ..config(&path)
            }))
            .unwrap();
            assert!(f.foreign(rewrite).unwrap());
            assert_eq!(f.refuses_cross_engine(rewrite).unwrap(), refused);
            // One that no entry has is never refused: it waits.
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
        let f = EngineFlag::open(Some(&config(&path))).unwrap();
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

    /// #1694: a door opens requests to its conversation alone, and only while
    /// the new core owns it. One the door did not take is due again later;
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
            cross_engine: false,
            doors: [rewrite, ours]
                .map(|k| (key(k).as_str().to_string(), door.clone()))
                .into(),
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
    }

    /// #1778: a topic born on the new core is asked through the door its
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
            new_topic_door: door.map(str::to_string),
            ..config(&store)
        };
        for bad in ["door.sock", "/run/door.sock"] {
            assert!(EngineFlag::open(Some(&config(Some(bad)))).is_err(), "{bad}");
        }
        let off = EngineFlag::open(Some(&config(None))).unwrap();
        assert!(!off.waits_for_new_topics() && !off.has_doors());
        let f = EngineFlag::open(Some(&config(Some("/run/t{thread}/door.sock")))).unwrap();
        assert!(f.waits_for_new_topics() && f.has_doors());
        assert_eq!(f.door(topic(8)).unwrap(), None, "no entry has it yet");
        f.born_there(topic(8), "Garden").unwrap();
        f.born_there(topic(8), "Garden").unwrap(); // the same update again
        assert_eq!(f.door(topic(8)).unwrap(), Some("/run/t8/door.sock".into()));
        assert!(!f.refuses_cross_engine(topic(8)).unwrap());
        assert!(off.refuses_cross_engine(topic(8)).unwrap());
        assert_eq!(f.owned().unwrap(), [("-1001:8".into(), "Garden".into())]);
    }

    /// What comes is written in the journal once and in order, whoever is to
    /// take it; without a store nobody would, and it is not accepted.
    #[test]
    fn what_comes_waits_in_the_journal_for_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let send = |f: &EngineFlag, id: &str| {
            f.admit(
                K,
                EntryPoint::Telegram,
                IngressKind::Human,
                id,
                || serde_json::json!({"id": id}),
            )
        };
        assert!(send(&EngineFlag::disabled(), "tg:1").is_err());
        let f = EngineFlag::open(Some(&config(&path))).unwrap();
        for id in ["tg:1", "tg:1", "tg:2"] {
            send(&f, id).unwrap();
        }
        let mut entry = FlagStore::open(&path).unwrap();
        // Kept however long it waits.
        entry.compact(now() + 1_000_000_000_000, 0).unwrap();
        assert!(f.asleep(K).unwrap());
        let kept = entry.journal(&key(K)).unwrap();
        let ids: Vec<_> = kept.iter().map(|e| e.payload["id"].clone()).collect();
        assert_eq!(ids, ["tg:1", "tg:2"]);
    }

    /// Nobody answers where a conversation from before the new core is, or where `goes_on`
    /// says so, which is refused where it is written badly; never where an
    /// entry has it. One that nobody served waits for the new core, also while
    /// this Gateway is writing its first message in the journal.
    #[test]
    fn nobody_answers_only_where_the_engine_of_before_served() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let gateway = dir.path().join("gateway.sqlite");
        let with = |goes_on: &[&str]| {
            EngineFlag::open(Some(&EngineFlagConfig {
                goes_on: (goes_on.iter())
                    .map(|old| (old.to_string(), "100:9".to_owned()))
                    .collect(),
                ..config(&path)
            }))
        };
        for bad in ["garden", "100", "100:07", "+100:7", "100:0"] {
            assert!(with(&[bad]).is_err(), "{bad:?}");
        }
        let topic = |thread| SessionKey::new(100, Some(thread));
        let f = with(&["100:6"]).unwrap();
        let nobody = |thread| f.nobody_answers(topic(thread));
        assert!(nobody(6).unwrap());
        assert!(nobody(7).is_err(), "it is not known whether it was served");
        rusqlite::Connection::open(&gateway)
            .unwrap()
            .execute_batch(
                r#"CREATE TABLE sessions(id INTEGER, chat_id INTEGER, thread_id INTEGER);
                 CREATE TABLE turns(session_id INTEGER);
                 CREATE TABLE incoming_updates(status TEXT, payload_json TEXT);
                 INSERT INTO sessions VALUES(1,100,7),(2,100,8);
                 INSERT INTO turns VALUES(1);
                 INSERT INTO incoming_updates VALUES('processing',
                   '{"message": {"chat": {"id": 100}, "message_thread_id": 8, "text": "a"}}');"#,
            )
            .unwrap();
        f.name_store(&gateway).unwrap();
        assert_eq!([6, 7, 8].map(|t| nobody(t).unwrap()), [true, true, false]);
        let mut entry = FlagStore::open(&path).unwrap();
        for thread in [6, 7] {
            entry
                .assign(&key(topic(thread)), Engine::New, now())
                .unwrap();
            assert!(!nobody(thread).unwrap(), "an entry has it");
        }
    }
}
