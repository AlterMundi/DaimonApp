//! The engine flag in the test entry (core-spec M4). With a `flag` section
//! in its configuration the entry runs as one engine (`old` or `new`) beside
//! another entry that runs as the other one, both reading the same flag
//! store. Then every entry point resolves the owner of the conversation
//! before it accepts anything:
//!
//! - Telegram, web messages, web controls and returns are admitted through
//!   the flag: accepted here when this engine owns the conversation and no
//!   handover is in progress, journaled otherwise;
//! - a human stop goes to the flag first (it aborts a handover that has not
//!   flipped), then to the owner;
//! - a controller call is refused unless this engine owns the conversation.
//!
//! A background loop takes this engine's journal items, converges each
//! conversation on the owner the flag names (activate a copy this engine
//! now owns, retire one it gave away, release a handover hold left by an
//! aborted handover) and carries consultation returns for conversations
//! that moved to the other engine. The driver of a handover (R2/R3) uses
//! the `/v1/handover/...` routes for the engine-side steps and the
//! `daimon-engine-flag` command for the flag steps.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use daimon_core::engine::{ConversationBundle, Incoming, ReturnKey};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId, OriginalId, Timestamp};
use daimon_core::model::{Audience, Author, CommissionState, InputKind, ReturnAddress, Surface};
use daimon_core::observe::Observation;
use daimon_core::provenance::{Born, Provenance};
use daimon_engine_flag::{Admission, ConversationKey, Engine, FlagStore, JournalEntry};
pub(crate) use daimon_engine_flag::{EntryPoint, IngressKind};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Config, bad, call, ok, telegram_item, web_incoming};
use daimon_core::CoreError;
use daimon_engine_flag::{EffectAdmission, EventKind, Obligation};

/// The owner name a conversation carries in this core while it runs here.
pub(crate) const LOCAL: &str = "test-entry";
/// The owner name of a copy this core gave away.
const MOVED: &str = "moved";
/// A handover hold's reason names its handover after this prefix.
const HOLD_REASON: &str = "handover ";

/// The `flag` section of the configuration.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct FlagConfig {
    /// The flag store shared with the other engine.
    store: PathBuf,
    /// The engine this entry runs as: `old` or `new`.
    engine: String,
    /// Names this engine the owner of every configured conversation that
    /// has no owner record yet (a conversation created here).
    #[serde(default)]
    assign: bool,
}

/// What the flag says about one ingress item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admit {
    /// Accept it here now, then [`Flag::confirm`] (the direct admission's
    /// id, none for a stop this engine owns).
    Here(Option<u64>),
    /// Durably in the ingress journal for the owner.
    Journaled,
    /// Nobody can tell the owner and nothing was recorded: not received,
    /// the transport or the client must deliver it again.
    Failed(String),
}

/// Fault injection for journeys: while the file named by
/// `DAIMON_TEST_FLAG_FAIL` exists, every flag write of an entry point fails
/// as a store write would.
fn injected_failure() -> Option<String> {
    let path = std::env::var_os("DAIMON_TEST_FLAG_FAIL")?;
    std::path::Path::new(&path)
        .exists()
        .then(|| "engine flag store write failed (injected)".to_string())
}

/// The flag as this entry uses it.
pub(crate) struct Flag {
    store: Mutex<FlagStore>,
    me: Engine,
    counter: AtomicU64,
}

fn now() -> u64 {
    Timestamp::now().0
}

fn key(conv: &str) -> ConversationKey {
    ConversationKey::new(conv)
}

/// The flag this process runs with, for what the core's own lock must
/// serialize with the ledger (review r10: a stop withdraws the requester's
/// obligations, a receiver admits a result, never interleaved).
static LEDGER: std::sync::OnceLock<std::sync::Arc<Flag>> = std::sync::OnceLock::new();

/// Installs the process's flag (once, at start).
pub(crate) fn install(flag: std::sync::Arc<Flag>) {
    let _ = LEDGER.set(flag);
}

/// Test hook (journeys): true while the file the variable names exists.
fn injected(var: &str) -> bool {
    std::env::var_os(var).is_some_and(|m| std::path::Path::new(&m).exists())
}

fn storage(e: impl std::fmt::Display) -> CoreError {
    CoreError::Io(std::io::Error::other(e.to_string()))
}

/// A ledger write, or a storage failure (retryable).
fn ledger<T>(
    hook: &str,
    f: impl FnOnce(&mut FlagStore) -> Result<T, daimon_engine_flag::FlagError>,
) -> Result<T, CoreError> {
    if injected(hook) {
        return Err(storage(format!("{hook}: ledger write failed (injected)")));
    }
    match LEDGER.get().and_then(|l| l.with(f)) {
        Some(r) => r.map_err(storage),
        None => Err(storage("engine flag store poisoned")),
    }
}

/// A human stop (crosscheck item 6). A stop withdraws the obligations the
/// conversation asked for (a result arriving afterwards is suppressed, also
/// after a resume, review r10) and stops it in this core: two stores. So
/// its intent is written first, with its id and epoch, and while it is open
/// no result of the conversation is admitted (the ledger holds its events).
/// Then the withdrawal, then the stop, whose confirmation is the human's
/// "Stopped" (both sides agree by then). Any failure is a storage failure,
/// retryable (review r12): the same open intent is completed by the next
/// attempt of the stop (the journal keeps it pending, Telegram keeps its
/// offset) or by [`settle_stops`] after a restart, each side once.
pub(crate) fn stop_conversation(
    core: &mut daimon_core::engine::Core,
    now: Timestamp,
    id: &ConversationId,
) -> Result<(), CoreError> {
    if LEDGER.get().is_none() {
        return core.stop(now, id, &crate::human());
    }
    let k = key(id.as_str());
    let open = ledger("DAIMON_TEST_STOP_INTENT_FAILS", |s| {
        s.open_withdrawals(Some(&k))
    })?;
    let intent = if let Some(w) = open.into_iter().find(|w| w.obligation.is_none()) {
        w
    } else {
        let w = daimon_engine_flag::WithdrawalIntent {
            id: format!("stop:{id}:{}", now.0),
            requester: k,
            obligation: None,
            epoch: now.0,
            handover: None,
        };
        ledger("DAIMON_TEST_STOP_INTENT_FAILS", |s| {
            s.intend_withdrawal(&w, self::now())
        })?;
        w
    };
    ledger("DAIMON_TEST_WITHDRAW_FAILS", |s| {
        s.withdraw_intended(&intent.id, self::now())
    })?;
    if injected("DAIMON_TEST_STOP_CORE_FAILS") {
        core.inject_commit_failures(1);
    }
    core.stop(now, id, &crate::human())
}

/// A resume waits while a stop of the conversation is still settling: the
/// stop is completed (or resolved) first, never overtaken.
pub(crate) fn stop_settling(id: &ConversationId) -> Result<(), CoreError> {
    let k = key(id.as_str());
    match LEDGER
        .get()
        .and_then(|l| l.with(|s| s.open_withdrawals(Some(&k))))
    {
        None => Ok(()),
        Some(Ok(open)) if open.iter().all(|w| w.obligation.is_some()) => Ok(()),
        Some(Ok(_)) => Err(storage("the stop of this conversation is still settling")),
        Some(Err(e)) => Err(storage(e)),
    }
}

/// Completes every open stop intent of a conversation this core holds:
/// the stop applied (each side once), then the intent resolved, after the
/// stop is durable here. Run on every pass and after a restart.
pub(crate) fn settle_stops(handle: &HostHandle) {
    let Some(open) = LEDGER
        .get()
        .and_then(|l| l.with(|s| s.open_withdrawals(None)))
        .and_then(Result::ok)
    else {
        return;
    };
    for w in open.into_iter().filter(|w| w.obligation.is_none()) {
        let id = ConversationId::new(w.requester.as_str());
        let settled = call(handle, move |core, now| {
            let view = core.observe();
            let Some(c) = view.conversations.iter().find(|c| c.id == id) else {
                return Ok(());
            };
            if core.is_retired(&id, LOCAL) {
                return Ok(());
            }
            if !c.stopped {
                stop_conversation(core, now, &id)?;
            }
            ledger("DAIMON_TEST_STOP_RESOLVE_FAILS", |s| {
                s.resolve_withdrawal(&w.id, self::now())
            })
        });
        if let Some(Err(e)) = settled {
            eprintln!("engine flag: stop not settled yet: {e}");
        }
    }
}

/// What a receiver found or did for one event (review r10).
enum Applied {
    /// The return an earlier delivery, a retry or R2 left, or the receipt
    /// the ledger already holds.
    Found(String),
    /// The requester withdrew the request first.
    Withdrawn,
    /// The ledger could not be read: the event stays pending.
    Unread(String),
    /// Admitted now.
    Received(String),
}

impl Flag {
    pub(crate) fn open(cfg: &FlagConfig, config: &Config) -> Result<Self, String> {
        let mut store = FlagStore::open(&cfg.store).map_err(|e| e.to_string())?;
        let me = Engine::parse(&cfg.engine).map_err(|e| e.to_string())?;
        // This process starts: the handlers of an earlier one are gone, so
        // their direct admissions stop holding rest.
        store
            .release_engine_admissions(me)
            .map_err(|e| e.to_string())?;
        if cfg.assign {
            for c in &config.conversations {
                // A conversation that already has an owner keeps it.
                let _ = store.assign(&key(&c.id), me, now());
            }
        }
        Ok(Self {
            store: Mutex::new(store),
            me,
            counter: AtomicU64::new(0),
        })
    }

    fn with<R>(&self, f: impl FnOnce(&mut FlagStore) -> R) -> Option<R> {
        self.store.lock().ok().map(|mut s| f(&mut s))
    }

    /// A dedup key for an item the transport gives no identity to.
    pub(crate) fn unique(&self, prefix: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}:{}:{}:{n}", self.me, now())
    }

    /// Admits one ingress item.
    pub(crate) fn try_admit(
        &self,
        conv: &str,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: &Value,
    ) -> Admit {
        if let Some(e) = injected_failure() {
            return Admit::Failed(e);
        }
        match self.with(|s| s.admit(&key(conv), self.me, entry, kind, dedup, payload, now())) {
            Some(Ok(Admission::Direct { id, .. })) => Admit::Here(Some(id)),
            Some(Ok(Admission::Journaled { .. })) => Admit::Journaled,
            Some(Err(e)) => Admit::Failed(e.to_string()),
            None => Admit::Failed("engine flag store unavailable".into()),
        }
    }

    /// A direct admission or nothing (see `FlagStore::try_direct`).
    pub(crate) fn try_direct(&self, conv: &str) -> Admit {
        if let Some(e) = injected_failure() {
            return Admit::Failed(e);
        }
        match self.with(|s| s.try_direct(&key(conv), self.me, now())) {
            Some(Ok(Some(id))) => Admit::Here(Some(id)),
            Some(Ok(None)) => Admit::Journaled,
            Some(Err(e)) => Admit::Failed(e.to_string()),
            None => Admit::Failed("engine flag store unavailable".into()),
        }
    }

    /// The entry point accepted (or refused) an item admitted directly: a
    /// handover stops waiting for exactly this admission.
    pub(crate) fn confirm(&self, admitted: &Admit) {
        if let Admit::Here(Some(id)) = admitted {
            let _ = self.with(|s| s.release_direct(*id));
        }
    }

    /// A human stop: first the flag (a handover that has not flipped is
    /// aborted), then the owner: `Here` when this engine must stop it now,
    /// `Journaled` when it is durably journaled for the owner, `Failed`
    /// when neither could be recorded (never reported as received).
    pub(crate) fn stop_first(
        &self,
        conv: &str,
        entry: EntryPoint,
        dedup: &str,
        payload: &Value,
    ) -> Admit {
        if let Some(e) = injected_failure() {
            return Admit::Failed(e);
        }
        // One flag transaction: a handover not flipped is aborted and the
        // stop admitted; a direct admission holds any new handover's rest
        // until the stop is applied and the caller confirms it.
        match self.with(|s| s.stop_admit(&key(conv), self.me, entry, dedup, payload, now())) {
            Some(Ok((_, Admission::Direct { id, .. }))) => Admit::Here(Some(id)),
            Some(Ok((_, Admission::Journaled { .. }))) => Admit::Journaled,
            Some(Err(e)) => Admit::Failed(e.to_string()),
            None => Admit::Failed("engine flag store unavailable".into()),
        }
    }
}

/// A return owed to the conversation from outside this core.
pub(crate) fn apply_return(
    handle: &HostHandle,
    conv: &str,
    body: &Value,
) -> Result<Option<String>, CoreError> {
    let text = body["text"].as_str().unwrap_or_default().to_string();
    if let Some(cid) = body["consultation"].as_str() {
        let cid = ConsultationId::new(cid);
        let answer = body["answer"].as_str().map(str::to_string);
        // One carried without a state (an earlier release) was the end.
        let state = serde_json::from_value(body["state"].clone()).unwrap_or(CommissionState::Done);
        // The same answer may have come along in a handover meanwhile.
        let key = body["original"]
            .as_str()
            .map(|o| ReturnKey::Given(OriginalId::new(o)));
        let mark = serde_json::from_value(body["project"].clone()).ok();
        let told = Provenance::of(Born::Carried {
            mark: mark.as_ref(),
            text: &text,
        })
        .tells(&text);
        return call(handle, move |core, now| {
            core.receive_consultation_return(now, &cid, &told, answer, key, state)
        })
        .unwrap_or_else(|| Err(CoreError::Rejected("host gone".into())))
        .map(|r| r.map(|o| o.0));
    }
    // A session request names the conversation that asked (and its title):
    // the original's author keeps it, so its history never reads as the
    // human's words.
    // With its obligation's id: the executor's answers become events of it
    // (review r8), and the harness can name it in its declaration.
    let obligation = body["obligation"]
        .as_str()
        .map(|o| format!(" {o}"))
        .unwrap_or_default();
    let name = match (body["from"].as_str(), body["from_name"].as_str()) {
        (Some(from), Some(title)) => format!("session_request{obligation} from {title} ({from})"),
        (Some(from), None) => format!("session_request{obligation} from {from}"),
        _ => "session_request".to_string(),
    };
    let incoming = Incoming {
        conversation: ConversationId::new(conv),
        author: Author::Module { name },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text,
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: conv.to_string(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: body["dedup"].as_str().map(str::to_string),
        envelope: None,
        wake: daimon_core::model::WakeClass::Evidence,
    };
    crate::receive_core(handle, incoming).map(|o| Some(o.0))
}

/// True when an item's application is settled: done, or refused for good
/// (logged). A transient failure keeps it for the next pass.
fn settled<T>(seq: u64, r: Result<T, CoreError>) -> bool {
    match r {
        Ok(_) => true,
        Err(e) if crate::transient(&e) => {
            eprintln!("engine flag: journal item {seq} not applied yet: {e}");
            false
        }
        Err(e) => {
            eprintln!("engine flag: journal item {seq} refused: {e}");
            true
        }
    }
}

/// A Telegram item's effect key: its update, whichever path applies it.
fn telegram_key(e: &JournalEntry) -> String {
    e.payload["update_id"]
        .as_i64()
        .map_or_else(|| once(e), |id| format!("tg:{id}"))
}

/// The key an ingress journal item's effect is recorded under.
fn once(e: &JournalEntry) -> String {
    format!("journal:{}", e.seq)
}

/// Applies one journal item; true when its effect is durable here (an
/// original accepted, a control done) or it is refused for good (an item
/// with no content). A transient failure returns false: the item stays
/// reserved and unconfirmed, and is applied again.
fn apply(handle: &HostHandle, config: &Config, e: &JournalEntry, originals_only: bool) -> bool {
    let conv = e.conversation.as_str();
    match (e.entry, e.kind) {
        (EntryPoint::Telegram, kind) => {
            let Some((c, item)) = telegram_item(config, &e.payload) else {
                eprintln!(
                    "engine flag: journal item {} is not a Telegram update of a known conversation; refused",
                    e.seq
                );
                return true;
            };
            // The old engine journals a typed stop order inside a message
            // as a control: it is the human's stop of the conversation.
            let item = match item {
                crate::TelegramItem::Original(_) if kind == IngressKind::Control => {
                    crate::TelegramItem::Command("stop".into())
                }
                other => other,
            };
            match item {
                crate::TelegramItem::Command(_) if originals_only => true,
                // The effect's identity is the update itself, the same on the
                // direct path: a redelivery never applies it twice.
                item => settled(
                    e.seq,
                    crate::telegram_item_applied(handle, &c, item, telegram_key(e)),
                ),
            }
        }
        (_, IngressKind::Human) => {
            let incoming = web_incoming(conv, &e.payload);
            if incoming.text.trim().is_empty() && incoming.attachments.is_empty() {
                eprintln!(
                    "engine flag: journal item {} carries no content; refused",
                    e.seq
                );
                return true;
            }
            settled(e.seq, crate::receive_core(handle, incoming))
        }
        // An attention producer's return (alert, inbox, mailbox): offered
        // under its producer's key, so once.
        (_, IngressKind::Return) if e.payload.get("attention").is_some() => {
            match serde_json::from_value::<daimon_attention::Offer>(e.payload["attention"].clone())
            {
                Ok(o) => settled(e.seq, crate::attention::offer(handle, o)),
                Err(err) => {
                    eprintln!(
                        "engine flag: journal item {} is not an attention offer ({err}); refused",
                        e.seq
                    );
                    true
                }
            }
        }
        (_, IngressKind::Return) => settled(e.seq, apply_return(handle, conv, &e.payload)),
        (_, IngressKind::Control) if !originals_only => {
            // The same implementation as a control accepted directly, its
            // effect recorded with the item's key: once, also after a crash
            // between the effect and the acknowledgement.
            let id = ConversationId::new(conv);
            let (op, arg, seed) = crate::control_request(&e.payload);
            let key = once(e);
            // Test hook (journeys): the first control taken from the journal
            // fails before its effect, as a store write would.
            let fail = std::env::var_os("DAIMON_TEST_FAIL_FIRST_CONTROL")
                .map(std::path::PathBuf::from)
                .filter(|m| !m.exists());
            let done = handle.call(move |host: &mut daimon_core::host::Host| {
                if host.core.applied(&key)? {
                    return Ok(None);
                }
                crate::end_before(host, &id, &op, &arg)?;
                let now = host.now();
                let core = &mut host.core;
                if let Some(marker) = fail {
                    let _ = std::fs::write(marker, b"failed once");
                    core.inject_commit_failures(1);
                }
                core.apply_once(now, &key, |core, now| {
                    crate::unanswered_control(core, now, &id, &op, arg, seed)
                })
            });
            settled(
                e.seq,
                done.unwrap_or_else(|| Err(CoreError::Rejected("host gone".into()))),
            )
        }
        (_, IngressKind::Control) => true,
    }
}

/// Makes this core match the owner the flag names for one conversation.
fn converge(handle: &HostHandle, flag: &Flag, conv: &str) {
    let Some(Ok((owner, handover))) = flag.with(|s| {
        let k = key(conv);
        s.owner(&k).and_then(|o| s.handover(&k).map(|h| (o, h)))
    }) else {
        return;
    };
    let me = flag.me;
    let id = ConversationId::new(conv);
    let current = handover.as_ref().map(|h| h.id.clone());
    let _ = call(handle, move |core, now| {
        let holds = core.holds_of(&id);
        let dormant = holds
            .iter()
            .any(|h| h.owner == daimon_core::engine::DORMANT_HOLD);
        // A hold placed for a handover that is no longer in progress (a
        // stop, an expired lease or a restarted driver aborted it).
        let orphans: Vec<_> = holds
            .iter()
            .filter(|h| h.owner == daimon_core::engine::HANDOVER_HOLD)
            .filter(|h| {
                h.reason
                    .strip_prefix(HOLD_REASON)
                    .is_some_and(|hid| !hid.is_empty() && Some(hid) != current.as_deref())
            })
            .map(|h| h.id.clone())
            .collect();
        let retired = core.is_retired(&id, LOCAL);
        if owner.engine == Some(me) {
            match handover {
                // Ours and settled: a copy left dormant by the flip is
                // activated; a hold left by an aborted handover is released.
                None if dormant || retired => core.activate_conversation(now, &id, LOCAL),
                // The holds go, and the worker ended for the handover comes back.
                _ if !orphans.is_empty() => core.release_handover(now, &id),
                _ => Ok(()),
            }
        } else {
            match handover {
                // Being imported here: stays dormant until the flip.
                Some(h) if h.to == me => Ok(()),
                _ if !retired => core.retire_conversation(now, &id, MOVED),
                _ => Ok(()),
            }
        }
    });
}

/// Applies journal items in their order and acknowledges each settled one.
/// After a transient failure, the conversation's later items wait for the
/// next pass (two human decisions are never inverted by a retry); the flag
/// also admits nothing directly for it while one is unapplied.
fn apply_in_order<'a>(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    items: impl Iterator<Item = &'a JournalEntry>,
    crash_after_apply: Option<&std::path::Path>,
) {
    let mut waiting: BTreeSet<String> = BTreeSet::new();
    for e in items {
        if waiting.contains(e.conversation.as_str()) {
            continue;
        }
        if !apply(handle, config, e, false) {
            waiting.insert(e.conversation.as_str().to_string());
            continue;
        }
        // Test hook (journeys): die once after a durable effect, before
        // its acknowledgement.
        if let Some(marker) = crash_after_apply.filter(|m| !m.exists()) {
            let _ = std::fs::write(marker, b"crashed after apply");
            std::process::exit(9);
        }
        let _ = flag.with(|s| s.ack(flag.me, e.seq));
    }
}

/// The obligation an instruction original answers, from its author
/// (`session_request <obligation> from <title> (<chat:thread>)` or
/// `... from <chat:thread>`): (obligation, requesting conversation).
fn obligation_of(author: &str) -> Option<(String, String)> {
    let rest = author.strip_prefix("session_request ")?;
    let (id, from) = rest.split_once(" from ")?;
    let requester = match (from.rfind('('), from.ends_with(')')) {
        (Some(open), true) => from[open + 1..from.len() - 1].to_string(),
        _ => from.to_string(),
    };
    Some((id.to_string(), requester))
}

/// The disposition of a result for an obligation, by the native rule
/// (`daimon_engine_flag::disposition`, the old engine's `result_status_on`),
/// and the answer without its declaration; `None`: a declaration that does
/// not cover the instruction returns nothing. The helper names its
/// instruction by the obligation, the old instruction or this original.
fn disposition(
    answer: &str,
    obligation: &str,
    instruction: &str,
    original: &str,
) -> Option<(EventKind, String)> {
    let (body, claim) = daimon_engine_flag::declaration(answer);
    let kind = daimon_engine_flag::declared_disposition(
        claim.as_ref(),
        &[instruction, original],
        &[obligation],
    )?;
    Some((kind, body.trim().to_string()))
}

/// The executor's side (review r8, r9): each logical result this core
/// gave to an obligation it executes (one turn's answer, its parts in order,
/// once all are there) is one event in the shared ledger, under a stable id
/// (idempotent; the ledger, not memory, holds what is pending). Its
/// disposition is computed once, by the native rule both engines share.
fn emit_obligation_events(handle: &HostHandle, flag: &Flag) {
    if let Some(view) = call(handle, |core, _| core.observe()) {
        emit_answers(&view, flag);
    }
}

/// As the production entry's: the disposition comes from the authored text
/// alone, and the harness's status (#1637) is rendered after it.
fn emit_answers(view: &Observation, flag: &Flag) {
    for original in &view.originals {
        let instruction = original
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("instruction:"));
        let request = match &original.author {
            Author::Module { name } => obligation_of(name),
            _ => None,
        };
        let (Some(instruction), Some((obligation, requester))) = (instruction, request) else {
            continue;
        };
        let o = Obligation {
            id: obligation.clone(),
            requester: key(&requester),
            executor: key(original.conversation.as_str()),
            instruction: instruction.to_string(),
            author: json!({"kind": "session_request", "from": requester}),
            state: "open".into(),
            epoch: String::new(),
        };
        let id = original.id.as_str();
        for answer in view.logical_answers(&original.id) {
            let Some((kind, body)) = disposition(&answer.text(), &obligation, instruction, id)
            else {
                continue;
            };
            let event = format!("{obligation}:{}:{}", kind.as_str(), answer.result);
            let parts: Vec<Value> = answer
                .parts
                .iter()
                .map(|(delivery, text)| json!({"delivery": delivery, "text": text}))
                .collect();
            let mut body = json!({"text": answer.rendered(&body), "parts": parts, "history": format!("core:{id}")});
            if let Some(stopped) = &answer.stopped_early {
                body["stopped_early"] = json!(stopped);
            }
            // As the production entry's: with the provenance of its turn.
            if let Some(t) = view.turns.iter().find(|t| t.id.0 == answer.result) {
                let told = t
                    .provenance
                    .tells(body["text"].as_str().unwrap_or_default());
                body["text"] = json!(told.text());
                if told.project().is_some() {
                    body["project"] = json!(told.project());
                }
            }
            let r = flag.with(|s| {
                s.register_obligation(&o, now())?;
                s.emit(&obligation, &event, kind, &body, flag.me, now())
            });
            if let Some(Err(e)) = r {
                eprintln!("engine flag: obligation event {event} not emitted: {e}");
            }
        }
    }
}

/// The requester's side (review r8): events of obligations whose requesting
/// conversation this core owns, applied once each as a return original
/// under the event's id (a redelivery finds the same original: the
/// receipt), under a direct admission so a handover waits for it.
fn deliver_obligation_events(handle: &HostHandle, flag: &Flag) {
    let events = flag
        .with(|s| s.pending_events(flag.me))
        .and_then(Result::ok)
        .unwrap_or_default();
    for e in events {
        let requester = e.obligation.requester.as_str().to_string();
        let admitted = flag.try_direct(&requester);
        if !matches!(admitted, Admit::Here(_)) {
            continue;
        }
        let status = match e.kind {
            EventKind::Completed => "Worker-declared completion.",
            EventKind::Progress => "Worker reported progress; the dependency stays open.",
            EventKind::FinalUnconfirmed => {
                "Final answer without a declaration of completion; the dependency stays open."
            }
        };
        let incoming = Incoming {
            conversation: ConversationId::new(&requester),
            author: Author::Module {
                name: format!("session_result from {}", e.obligation.executor),
            },
            surface: Surface::Internal,
            kind: InputKind::Text,
            text: format!(
                "{status}\n\n{}",
                e.body["text"].as_str().unwrap_or_default()
            ),
            attachments: Vec::new(),
            return_address: ReturnAddress {
                surface: Surface::Internal,
                conversation: requester.clone(),
                message: None,
            },
            audience: Audience::Everyone,
            dedup: Some(format!("event:{}", e.event_id)),
            envelope: None,
            wake: daimon_core::model::WakeClass::Evidence,
        };
        // The return an earlier delivery, a retry or R2 left is found first;
        // otherwise the admission is serialized with the withdrawal: both
        // run under the core's lock (a stop withdraws the ledger's
        // obligations inside it, `stop_conversation`).
        let event = e.event_id.clone();
        let applied = call(handle, move |core, now| {
            let dedup = incoming.dedup.clone();
            if let Some(o) = core.observe().originals.iter().find(|o| o.dedup == dedup) {
                return Ok(Applied::Found(o.id.0.clone()));
            }
            // The ledger's one decision for the event (cross-check item 5),
            // which the old engine applies alike: admitted before any
            // withdrawal, the return is created (a stop since only holds
            // it); withdrawn first, it is suppressed. Unreadable, the event
            // stays pending.
            let read = LEDGER
                .get()
                .and_then(|f| f.with(|s| s.admit_effect(&event, f.me, now.0)));
            match read {
                // Test hook (journeys, cross-check item 5): the effect fails
                // after its admission while the marker exists.
                Some(Ok(EffectAdmission::Admitted))
                    if std::env::var_os("DAIMON_TEST_EFFECT_FAILS")
                        .is_some_and(|m| std::path::Path::new(&m).exists()) =>
                {
                    return Ok(Applied::Unread("effect failed (injected)".into()));
                }
                Some(Ok(EffectAdmission::Admitted)) => {}
                Some(Ok(EffectAdmission::Withdrawn)) => return Ok(Applied::Withdrawn),
                // A stop still settling: nothing decided, the event waits.
                Some(Ok(EffectAdmission::Settling)) => {
                    return Ok(Applied::Unread(
                        "a stop of the requester is settling".into(),
                    ));
                }
                Some(Ok(EffectAdmission::Delivered(receipt))) => {
                    return Ok(Applied::Found(receipt));
                }
                Some(Err(e)) => return Ok(Applied::Unread(e.to_string())),
                None => return Ok(Applied::Unread("engine flag store poisoned".into())),
            }
            core.receive(now, incoming)
                .map(|r| Applied::Received(r.original.0))
        });
        let receipt = match applied {
            Some(Ok(Applied::Found(id) | Applied::Received(id))) => id,
            Some(Ok(Applied::Withdrawn)) => "suppressed:request withdrawn".into(),
            Some(Ok(Applied::Unread(err))) => {
                eprintln!("engine flag: event {} left pending: {err}", e.event_id);
                flag.confirm(&admitted);
                continue;
            }
            Some(Err(err)) => {
                eprintln!("engine flag: event {} not applied yet: {err}", e.event_id);
                flag.confirm(&admitted);
                continue;
            }
            None => continue,
        };
        // Test hook (journeys, review r9): the receipt write fails after the
        // effect while the marker exists.
        if std::env::var_os("DAIMON_TEST_RECEIPT_FAILS")
            .is_some_and(|m| std::path::Path::new(&m).exists())
        {
            flag.confirm(&admitted);
            continue;
        }
        if let Some(Err(err)) = flag.with(|s| s.deliver(&e.event_id, flag.me, &receipt, now())) {
            eprintln!(
                "engine flag: receipt of {} not recorded yet: {err}",
                e.event_id
            );
        }
        flag.confirm(&admitted);
    }
}

/// The entry's flag loop: take journal items, converge, carry returns.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    // After a restart: apply again what this engine reserved and did not
    // confirm (a crash between the reservation and the effect); the dedup
    // keys make originals harmless to apply twice, and controls are
    // idempotent (stop, resume, pause, the same objective).
    let pending = flag
        .with(|s| s.unapplied(flag.me))
        .and_then(Result::ok)
        .unwrap_or_default();
    apply_in_order(handle, config, flag, pending.iter(), None);
    settle_stops(handle);
    let crash_marker =
        std::env::var_os("DAIMON_TEST_CRASH_AFTER_CLAIM").map(std::path::PathBuf::from);
    let crash_after_apply =
        std::env::var_os("DAIMON_TEST_CRASH_AFTER_APPLY").map(std::path::PathBuf::from);
    let mut forwarded: BTreeSet<String> = BTreeSet::new();
    loop {
        std::thread::sleep(Duration::from_millis(40));
        for c in &config.conversations {
            converge(handle, flag, &c.id);
        }
        let taken = flag
            .with(|s| s.claim(flag.me, now(), 50))
            .and_then(Result::ok)
            .unwrap_or_default();
        // Test hook (journeys): die once right after a reservation, before
        // its effect.
        if let Some(marker) = crash_marker
            .as_ref()
            .filter(|m| !taken.is_empty() && !m.exists())
        {
            let _ = std::fs::write(marker, b"crashed after claim");
            std::process::exit(9);
        }
        // Items an earlier pass could not apply are tried again first.
        let retry = flag
            .with(|s| s.unapplied(flag.me))
            .and_then(Result::ok)
            .unwrap_or_default();
        apply_in_order(
            handle,
            config,
            flag,
            retry
                .iter()
                .filter(|r| !taken.iter().any(|t| t.seq == r.seq))
                .chain(&taken),
            crash_after_apply.as_deref(),
        );
        settle_stops(handle);
        emit_obligation_events(handle, flag);
        deliver_obligation_events(handle, flag);
        let returns = call(handle, |core, _| core.outbound_returns(LOCAL)).unwrap_or_default();
        for r in returns {
            let dedup = if r.state.closes() {
                format!("return:{}", r.consultation)
            } else {
                format!("return:{}:{}", r.consultation, r.original)
            };
            if forwarded.contains(&dedup) {
                continue;
            }
            let payload = json!({ "consultation": r.consultation, "text": r.text, "project": r.project, "answer": r.answer, "state": r.state, "original": r.original, "dedup": dedup });
            match flag.try_admit(
                r.conversation.as_str(),
                EntryPoint::SessionRequest,
                IngressKind::Return,
                &dedup,
                &payload,
            ) {
                // Durably journaled for the owner: forwarded.
                Admit::Journaled => {
                    forwarded.insert(dedup);
                }
                // Owned here again: the core keeps it; nothing to forward.
                here @ Admit::Here(_) => flag.confirm(&here),
                // Not recorded: tried again on the next pass.
                Admit::Failed(e) => eprintln!("engine flag: return {dedup} not forwarded yet: {e}"),
            }
        }
    }
}

/// The engine-side steps of a handover, for its driver.
pub(crate) fn handover(handle: &HostHandle, op: &str, body: &Value) -> (u16, String) {
    let conv = ConversationId::new(body["conversation"].as_str().unwrap_or_default());
    let r: Option<Result<Value, String>> = match op {
        // R2: place a hold on the outgoing engine.
        "hold" => {
            let reason = format!(
                "{HOLD_REASON}{}",
                body["handover"].as_str().unwrap_or_default()
            );
            call(handle, move |core, now| {
                core.hold_for_handover(now, &conv, &reason)
                    .map(|h| json!({ "hold": h }))
                    .map_err(|e| e.to_string())
            })
        }
        // Test only (journeys, review r9): hold the conversation's work with
        // no handover, as a busy harness would; never released by the flag.
        "test-hold" => call(handle, move |core, now| {
            let scope = daimon_core::model::HoldScope::Conversation { id: conv };
            core.place_hold(
                now,
                &scope,
                "test".into(),
                "held by the test".into(),
                600_000,
                false,
            )
            .map(|h| json!({ "hold": h }))
            .map_err(|e| e.to_string())
        }),
        // R2: rest and the external writer's evidence.
        "rest" => call(handle, move |core, _| {
            let rest = core.rest(&conv).map_err(|e| e.to_string())?;
            let writer = core.writer_yield(&conv).map_err(|e| e.to_string())?;
            Ok(json!({ "rest": rest, "at_rest": rest.at_rest(), "writer": writer }))
        }),
        // R2: take the writer's evidence and end the worker (refused without
        // evidence: the conversation stays).
        "end-writer" => call(handle, move |core, now| {
            core.end_writer(now, &conv)
                .map_err(|e| e.to_string())
                .and_then(|w| serde_json::to_value(w).map_err(|e| e.to_string()))
        }),
        // An aborted handover, on the engine that keeps the conversation:
        // holds released, the writer reclaimed or the worker back.
        "release" => call(handle, move |core, now| {
            core.release_handover(now, &conv)
                .map(|()| json!({ "released": true }))
                .map_err(|e| e.to_string())
        }),
        // R2: the external writer yields for this handover (contract 1.3).
        "yield-writer" => {
            let handover = body["handover"].as_str().unwrap_or_default().to_string();
            call(handle, move |core, now| {
                core.yield_writer(now, &conv, &handover)
                    .map(|()| json!({ "asked": true }))
                    .map_err(|e| e.to_string())
            })
        }
        "probe" => call(handle, move |core, now| {
            core.probe(now, &conv)
                .map(|()| json!({}))
                .map_err(|e| e.to_string())
        }),
        "export" => call(handle, move |core, _| {
            core.export_conversation(&conv)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::to_value(b).map_err(|e| e.to_string()))
        }),
        "import" | "verify" => {
            let bundle: Result<ConversationBundle, _> = serde_json::from_value(body.clone());
            let Ok(bundle) = bundle else {
                return bad("bad bundle");
            };
            let import = op == "import";
            call(handle, move |core, now| {
                if import {
                    core.import_conversation(now, &bundle)
                        .map(|h| json!({ "hold": h }))
                        .map_err(|e| e.to_string())
                } else {
                    core.verify_conversation(&bundle)
                        .map(|d| json!({ "clean": d.is_empty(), "discrepancies": d }))
                        .map_err(|e| e.to_string())
                }
            })
        }
        _ => return bad("unknown handover step"),
    };
    match r {
        Some(Ok(v)) => ok(&v),
        Some(Err(e)) => bad(e),
        None => bad("host gone"),
    }
}

#[cfg(test)]
#[path = "../../daimon-core/tests/common/declaration_cases.rs"]
mod declaration_cases;

#[cfg(test)]
#[path = "../../daimon-core/tests/common/early_stop_cases.rs"]
mod early_stop_cases;

#[cfg(test)]
#[path = "../../daimon-core/tests/common/mod.rs"]
mod sim;

#[cfg(test)]
mod tests {
    use super::declaration_cases::{CASES, NAMES, REQUESTS};
    use super::*;

    /// The emitter classifies every shared case as the core and the ledger
    /// do (cross-check item 8), with the instruction and original as names
    /// and the obligation as the request.
    #[test]
    fn the_emitter_reads_every_shared_case_by_the_contract() {
        for case in CASES {
            let got = super::disposition(case.text, REQUESTS[0], NAMES[0], NAMES[1]);
            let kind = got.as_ref().map(|(k, _)| k.as_str());
            assert_eq!(kind, case.disposition, "{}", case.name);
            // An invalid block credits nothing.
            assert!(
                case.valid || kind == Some("final_unconfirmed"),
                "{}",
                case.name
            );
            if let Some((_, body)) = got {
                assert_eq!(body, case.visible.trim(), "{}", case.name);
            }
        }
    }

    /// #1637: each case goes from the core's outcome to the shared ledger;
    /// the status never changes the authored answer's disposition, and the
    /// raw parts stay as evidence.
    #[test]
    fn an_early_stop_keeps_the_authored_disposition_through_the_ledger() {
        for (authored, kind, text) in early_stop_cases::CASES {
            let mut s = sim::Sim::new();
            let sid = s.conversation("100:8", "h");
            s.session_request("100:8", "what do you know?");
            let (turn, _) = s.start(&sid);
            s.stop_early(&sid, &turn, *authored, early_stop_cases::STOP);
            let Ok(store) = FlagStore::memory() else {
                panic!("no flag store");
            };
            let flag = Flag {
                store: Mutex::new(store),
                me: Engine::New,
                counter: AtomicU64::new(0),
            };
            emit_answers(&s.obs(), &flag);
            emit_answers(&s.obs(), &flag);
            let Some(Ok(events)) = flag.with(|s| s.pending_events(Engine::Old)) else {
                panic!("the ledger cannot be read");
            };
            assert_eq!(events.len(), usize::from(kind.is_some()), "{authored:?}");
            let Some(e) = events.first() else { continue };
            assert_eq!(Some(e.kind.as_str()), *kind, "{authored:?}");
            assert_eq!(e.body["text"].as_str(), *text);
            assert_eq!(e.body["stopped_early"]["reason"], early_stop_cases::STOP.0);
            assert_eq!(e.body["parts"][0]["text"].as_str(), *authored);
        }
    }
}
