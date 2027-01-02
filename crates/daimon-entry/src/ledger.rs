//! Requests across engines, through the obligation ledger of the flag store
//! (ADR 0008, review r8).
//!
//! - **Executor.** A session request of an old-engine conversation arrives
//!   as an original attributed to it (ingress.rs). Each logical answer the
//!   harness gives it (all its parts) is one event under a stable id, with
//!   the disposition of the rule both engines share; the old engine
//!   delivers it to the requester.
//! - **Requester.** The answer to a request this conversation made through
//!   the old engine arrives as an event and is received here once; a
//!   redelivery finds the same return. A stop withdraws the requests first:
//!   a later answer is suppressed. With `ask_outside` set, a committed
//!   consultation of a conversation this core does not serve is published
//!   as a request in the ledger, which the old Gateway takes through its own
//!   `session_request` (#1728; docs/core-rewrite-entry.md, "Requests across
//!   engines").
//! - **Direct (#1778).** When the asked conversation is one of this engine
//!   (the store names it and the new engine owns it), the asking entry
//!   writes the request, its obligation and its content itself, and the
//!   asked entry takes it from the store with the door's checks
//!   (`door::take`). No old engine is between them; answers come back as
//!   the same ledger events.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use daimon_core::engine::{GIVEN_AGAIN, Incoming, ReturnKey};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId, OriginalId, Timestamp};
use daimon_core::model::{
    Audience, Author, CommissionState, ConsultScope, Consultation, ConsultationState, InputKind,
    ON_ANOTHERS_WORDS, Phase, ProjectMark, Report, ReportState, ReturnAddress, Surface, Visibility,
    WordsOf,
};
use daimon_core::observe::{LogicalAnswer, Observation, OriginalView};
use daimon_core::provenance::{Born, Provenance};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{
    ConversationKey, Engine, EventKind, FlagError, Obligation, ObligationEvent, Request,
};
use serde_json::{Value, json};

use crate::binding::Body;
use crate::door::{self, SessionRequest};
use crate::{Config, Flag, Reports, call, now};

/// What whoever commissioned something to a stopped conversation reads.
const STOPPED: &str = "[Gateway] It cannot be done now: the person of this conversation stopped it, and nothing runs in it until their /resume there. Your commission is kept, and is done after that: do not send it again. Withdraw it if it is not needed any more.";

static LEDGER: OnceLock<Arc<Flag>> = OnceLock::new();

/// Installs the process's flag (once, at start).
pub(crate) fn install(flag: Arc<Flag>) {
    let _ = LEDGER.set(flag);
}

/// The process's flag.
pub(crate) fn installed() -> Option<&'static Flag> {
    LEDGER.get().map(Arc::as_ref)
}

/// A request that names a project this host does not know is answered, with
/// the ones it knows, and is over: nobody waits for it.
pub(crate) fn unknown_project(
    flag: Option<&Flag>,
    config: &Config,
    request: &SessionRequest,
    unknown: &daimon_core::project::Unknown,
) -> Result<String, CoreError> {
    let failed = |e: String| CoreError::Io(std::io::Error::other(e));
    let text = format!(
        "Not worked on: {unknown}. Ask again with one of those, or without the `[project: ...]` line."
    );
    let o = Obligation {
        id: request.obligation.clone(),
        requester: ConversationKey::new(&request.from),
        executor: ConversationKey::new(&config.conversation.id),
        instruction: request.instruction.clone(),
        author: json!({"kind": "session_request", "from": request.from}),
        state: "open".into(),
        epoch: String::new(),
    };
    let event = format!("{}:unknown-project", request.obligation);
    let body = json!({"text": text, "report": {"state": ReportState::Declined}});
    let told = flag.and_then(|f| {
        f.with(|s| {
            s.register_obligation(&o, now())?;
            s.emit(
                &o.id,
                &event,
                EventKind::Completed,
                &body,
                Engine::New,
                now(),
            )
        })
    });
    match told {
        // The list changed since it was told: what was told stays.
        Some(Ok(_) | Err(FlagError::ObligationConflict(_))) => Ok(event),
        Some(Err(e)) => Err(failed(e.to_string())),
        None => Err(failed("engine flag store poisoned".into())),
    }
}

/// A stop withdraws the conversation's open requests, before the stop is
/// confirmed (review r11). A failed write is a storage failure: the stop
/// stays in the journal and applies once the store recovers (review r12).
pub(crate) fn withdraw_requested_by(conv: &str) -> Result<(), CoreError> {
    let failed = |e: String| CoreError::Io(std::io::Error::other(e));
    let Some(f) = LEDGER.get() else {
        return Ok(());
    };
    match f.with(|s| s.withdraw(&ConversationKey::new(conv), None, now())) {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(failed(e.to_string())),
        None => Err(failed("engine flag store poisoned".into())),
    }
}

/// One pass of the ledger's work. The whole history is read only once the
/// core's outbox went on from `read`, where the last pass that wrote all it
/// had to left it.
pub(crate) fn pass(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    known: &crate::ingress::Known,
    read: &mut Option<u64>,
) {
    let reports = &known.reports;
    let after = *read;
    let asking = LEDGER.get().filter(|_| config.ask_outside).cloned();
    let home = config.conversation.id.clone();
    let news = call(handle, move |core, now| {
        let news = news(core, after);
        // What `home` asks and the refusals it reads, behind its journal.
        let asked = asking.as_ref().is_none_or(|f| {
            // An idle pass takes no admission.
            if news.is_none() && refused(f, &home).is_empty() {
                return true;
            }
            let asks = ordered(f, &home, || {
                refusals(core, now, &home, f);
                news.as_ref().is_none_or(|(_, view)| {
                    let published = publish(core, now, view, &home, f);
                    close_asked(core, &home, f) && published
                })
            });
            asks == Some(true)
        });
        news.map(|(at, view)| (at, view, asked))
    });
    // Both are attempted; the history is read again until both wrote.
    if let Some((at, view, published)) = news.flatten()
        && emit_answers_as(&view, flag, || Signer::of(reports))
        && published
    {
        *read = Some(at);
    }
    deliver(handle, config, flag);
    take_direct(handle, config, flag, &|| known.is_tried());
    release_closed(handle, config, flag);
    tell_stopped(handle, config, flag);
}

/// Executor: whoever commissioned something to a conversation that its person
/// stopped is told, once for each, as of one that does not open. It stays, and
/// is done after their `/resume`; a change of its goal is refused instead.
fn tell_stopped(handle: &HostHandle, config: &Config, flag: &Flag) {
    let home = ConversationId::new(&config.conversation.id);
    if call(handle, move |core, _| core.stopped(&home)) != Some(true) {
        return;
    }
    let me = ConversationKey::new(&config.conversation.id);
    if let Some(Err(e)) = flag.with(|s| s.tell_stopped(&me, STOPPED, now())) {
        eprintln!(
            "daimon-entry: who asked something of this stopped conversation is not told yet: {e}"
        );
    }
}

/// Writes what this conversation answered and withdrew, with no entry running.
/// False: not all of it, and it can be done again.
pub(crate) fn tell(core: &Core, config: &Config, flag: &Flag) -> bool {
    let answered = emit_answers_as(&outside(core), flag, || Signer::Down);
    close_asked(core, &config.conversation.id, flag) && answered
}

/// As this entry leaves for an earlier release, which knows no conversation
/// kept for a project: whoever asked one has its answer first. What is not
/// written here holds that release back ([`projects_told`]).
pub(crate) fn tell_before_it_leaves(core: &Core, config: &Config, flag: &Flag, reports: &Reports) {
    for _ in 0..10 {
        let answered = emit_answers_as(&outside(core), flag, || Signer::of(reports));
        if close_asked(core, &config.conversation.id, flag) && answered {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Whether whoever asked the conversations kept for projects has what they
/// answered. `copy` is of the ledger, and is written: what that adds is what
/// was not there. `None`: it cannot be read.
pub(crate) fn projects_told(core: &Core, main: &str, copy: &Flag) -> Option<bool> {
    let mut view = outside(core);
    let kept: BTreeSet<OriginalId> = (core.observe().originals.into_iter())
        .filter(|o| o.conversation.as_str() != main)
        .map(|o| o.id)
        .collect();
    view.originals.retain(|o| kept.contains(&o.id));
    if view.originals.is_empty() {
        return Some(true);
    }
    let key = ConversationKey::new(main);
    let there = || {
        let events = copy.with(|s| s.obligation_events(&key))?.ok()?;
        Some(
            events
                .into_iter()
                .map(|e| e.event_id)
                .collect::<BTreeSet<_>>(),
        )
    };
    let before = there()?;
    let all = emit_answers_as(&view, copy, || Signer::Down);
    Some(all && before == there()?)
}

/// Executor: a request whose obligation is not open any more (its requester
/// closed or withdrew it) is not checked here either.
fn release_closed(handle: &HostHandle, config: &Config, flag: &Flag) {
    let home = ConversationId::new(&config.conversation.id);
    let here = home.clone();
    let owed = call(handle, move |core, _| core.commissions_owed(&here));
    for id in owed.unwrap_or_default() {
        let Some(Ok(Some(o))) = flag.with(|s| s.obligation(&id)) else {
            continue;
        };
        if o.state != "open" {
            let (home, withdrawn) = (home.clone(), o.state == "withdrawn");
            let done = call(handle, move |core, now| {
                core.commission_released(now, &home, &id, withdrawn)
            });
            if let Some(Err(e)) = done {
                eprintln!("daimon-entry: a closed request is still checked: {e}");
            }
        }
    }
}

/// Requester: what this conversation closed by its own word is closed in the
/// ledger too, so nobody is reminded of it; what it withdrew is withdrawn
/// there, also when it was closed before. False when it could not be read or
/// written.
fn close_asked(core: &Core, home: &str, flag: &Flag) -> bool {
    let key = ConversationKey::new(home);
    let (Some(Ok(open)), Some(Ok(pending)), Some(Ok(held)), Some(Ok(over)), Some(Ok(unread))) = (
        flag.with(|s| s.obligations_in("open")),
        flag.with(|s| s.requests(Some("pending"), None)),
        flag.with(|s| s.requests(None, None)),
        flag.with(|s| s.obligations_in("returned")),
        flag.with(|s| s.requests(Some("refused"), None)),
    ) else {
        return false;
    };
    let closed_before: BTreeSet<&str> = over
        .iter()
        .filter(|o| o.requester == key)
        .filter_map(|o| o.author["consultation"].as_str())
        .chain(
            unread
                .iter()
                .filter(|r| r.requester == key)
                .map(|r| r.consultation.as_str()),
        )
        .collect();
    let live: BTreeSet<&str> = open
        .iter()
        .filter(|o| o.requester == key)
        .filter_map(|o| o.author["consultation"].as_str())
        .chain(
            pending
                .iter()
                .filter(|r| r.requester == key)
                .map(|r| r.consultation.as_str()),
        )
        .collect();
    let closed = |id: &str| {
        asked_by(core, home, id).is_some_and(|c| {
            c.commission.is_some() && matches!(c.state, ConsultationState::Returned { .. })
        })
    };
    let mut all = true;
    for r in held.iter().filter(|r| r.requester == key) {
        let (asked, id) = (r.consultation.as_str(), asked_as(&r.consultation).0);
        let (live, before) = (live.contains(asked), closed_before.contains(asked));
        let gone = (live || before) && withdrawn(core, home, id);
        // A key that holds another request is that one's: it stays.
        if !(gone || live && closed(id)) || !ours(r, core) {
            continue;
        }
        let done = flag.with(|s| {
            if gone {
                s.withdraw_asked(&key, asked, now())
            } else {
                s.close_asked(&key, asked, now())
            }
        });
        all &= matches!(done, Some(Ok(_)));
    }
    all
}

/// Whether this conversation withdrew the consultation it asked.
fn withdrawn(core: &Core, home: &str, id: &str) -> bool {
    asked_by(core, home, id).is_some_and(|c| c.withdrawn)
}

/// A consultation of this core by its id, when that conversation asked it.
fn asked_by(core: &Core, from: &str, id: &str) -> Option<Consultation> {
    core.consultation(&ConsultationId::new(id))
        .filter(|c| core.address_of(&c.from).as_str() == from)
        .map(|c| outward(core, c))
}

/// The consultation a key of the ledger is, and which reminder of it (0: the
/// question itself).
fn asked_as(key: &str) -> (&str, u32) {
    key.split_once('~')
        .and_then(|(id, n)| Some((id, n.parse().ok()?)))
        .unwrap_or((key, 0))
}

/// The reminder a consultation of the old engine may get, if any: which one,
/// and the check date it belongs to. The old engine checks nothing, so its
/// conversation is asked once more, for a date that found the last question
/// answered ([`answered`]). A date that came while that answer was awaited is
/// spent: the answer asks nothing by itself. At the limit nobody is asked,
/// also when an answer that came later reopened it.
fn reminder(c: &Consultation, limit: u32) -> Option<(u32, Timestamp)> {
    let m = c.commission.as_ref()?;
    let open = c.state == ConsultationState::Open
        && matches!(
            m.state,
            CommissionState::Answered | CommissionState::Progress
        );
    let due = m.checked_at.filter(|_| open && m.checks < limit)?;
    Some((m.checks, due))
}

/// The old engine's word that a request, or its answer, still waits there: no
/// answer, and nothing to ask again for.
fn waits(e: &ObligationEvent) -> bool {
    e.kind == EventKind::Progress && e.body["notice"] == true
}

/// When the question under this key of the ledger was answered: the last event
/// of its own obligation reached whoever asked then, and says something else
/// than that it waits.
fn answered(
    events: &[ObligationEvent],
    requester: &ConversationKey,
    key: &str,
    view: &Observation,
) -> Option<Timestamp> {
    let of = |e: &&ObligationEvent| {
        &e.obligation.requester == requester
            && e.obligation.author["consultation"].as_str() == Some(key)
    };
    let last = events.iter().rfind(of).filter(|e| !waits(e))?;
    // A suppressed one names no original.
    let given = last.receipt.as_deref()?;
    let read = view.originals.iter().find(|o| o.id.as_str() == given)?;
    Some(read.receipts.reception)
}

/// The obligation of a consultation asked directly (#1778): stable ids,
/// built from the requester and its consultation, so a retry writes the same
/// record; and the content the asked entry checks before it takes it.
fn direct_obligation(c: &Consultation, r: &Request, to: &ConversationKey) -> (Obligation, Value) {
    let from = c.from.as_str();
    let plain: String = from
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    let o = Obligation {
        id: format!("direct:{from}:{}", c.id),
        requester: r.requester.clone(),
        executor: to.clone(),
        instruction: format!("direct-{plain}-{}", c.id),
        // The chain goes with it (#1783 review): the receiver keeps the
        // five-hop limit and an arbiter's scope across entries.
        author: json!({"kind": "session_request", "consultation": c.id.as_str(), "from": from,
            "direct": true, "parent_original": r.body["parent"], "depth": c.depth,
            "arbiter": c.scope == ConsultScope::Arbiter,
            "words": c.words(), "goal": c.goal_asked(), "person_asked": c.person_asked, "on_heard": c.on_heard}),
        state: "open".into(),
        epoch: String::new(),
    };
    let visible = c.visibility == Visibility::Shared;
    let content = daimon_engine_flag::request_content(&c.question, &Value::Null, visible);
    (o, content)
}

/// Whether the request came over Matrix, from another body of the being (`/we`):
/// the Gateway wrote it here for the conversation that is the asked body, and
/// takes its answer back, signed as that body.
fn over_matrix(o: &Obligation) -> bool {
    o.requester
        .as_str()
        .starts_with(daimon_engine_flag::OVER_MATRIX)
}

/// Which body this conversation answers as.
enum Signer {
    /// Its adapter has not said since it was started (an entry that started
    /// again before it wrote the answer).
    Unsaid,
    /// As its adapter verified it; None: its owner selected none.
    Said(Option<Body>),
    /// No entry runs: a person closed the request ([`tell`]).
    Down,
}

/// How long an answer waits for its adapter to say which body it was.
const UNSAID: Duration = Duration::from_secs(60);

impl Signer {
    fn of(reports: &Reports) -> Self {
        match reports.latest("mcp-servers.json") {
            Some(report) => Self::Said(crate::binding::of(&report)),
            // Without a list no adapter reports, and there is no body.
            None if !reports.lists_servers() => Self::Said(None),
            None => Self::Unsaid,
        }
    }

    /// What the answers to `obligation` say of it: the Gateway signs them only
    /// as that body, and only when it was verified. None: they wait, as an
    /// answer never says of its body what nobody knows.
    fn answered_as(self, obligation: &str) -> Option<Value> {
        static WAITS: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
        let Ok(mut waits) = WAITS.lock() else {
            return None;
        };
        match self {
            Self::Said(body) => {
                waits.remove(obligation);
                Some(body.map_or(
                    Value::Null,
                    |b| json!({"embodiment_id": b.embodiment, "unverified": b.unverified}),
                ))
            }
            Self::Down => Some(json!({
                "unverified": "a person closed this request while its entry was down"
            })),
            Self::Unsaid => {
                let since = waits.entry(obligation.into()).or_insert_with(Instant::now);
                (since.elapsed() >= UNSAID).then(|| {
                    json!({"unverified": "its entry started again before it wrote this answer, and no session of it has verified the body since"})
                })
            }
        }
    }
}

/// How the last turn that had a request ended, when it ended with no answer:
/// nobody works on it any more.
fn ended(last: &OriginalView) -> Option<&'static str> {
    match last.phase {
        Phase::Interrupted => Some("stopped"),
        Phase::Unanswered { .. } => Some("no_answer"),
        Phase::Uncertain { .. } => Some("unknown"),
        Phase::Reconciliation { .. } => Some("quota"),
        _ => None,
    }
}

/// What this entry already took of the direct requests (#1778), and the
/// last reason one still waits, said once. A restart takes again: the
/// reception is idempotent under the request's instruction.
fn taken() -> &'static Mutex<HashMap<String, Option<String>>> {
    static TAKEN: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    TAKEN.get_or_init(Mutex::default)
}

/// Executor (#1778): the open requests other conversations of this engine
/// asked this one directly, taken from the store as the door takes the old
/// engine's (`door::take`: the same checks, ordering and reception). While its
/// release is only tried here, one about a project stays in the store: the
/// release before it, which may go on, would not see it once it is in a
/// project's conversation, and takes it itself.
fn take_direct(handle: &HostHandle, config: &Config, flag: &Flag, tried: &dyn Fn() -> bool) {
    let home = config.conversation.id.as_str();
    let Some(Ok(open)) = flag.with(|s| s.obligations_in("open")) else {
        return;
    };
    for o in open {
        if o.executor.as_str() != home || o.author["direct"] != true {
            continue;
        }
        let done = taken()
            .lock()
            .is_ok_and(|t| t.get(&o.id).is_some_and(Option::is_none));
        if done {
            continue;
        }
        // Taken only once its content is bound (the requester's last write).
        let Some(Ok(Some(content))) = flag.with(|s| s.bound_request(&o.id)) else {
            continue;
        };
        let name = flag
            .with(|s| s.conversation_named(o.requester.as_str()))
            .and_then(Result::ok)
            .flatten()
            .map(|(_, n)| n)
            .or_else(|| {
                let of = o.author["from_name"].as_str();
                of.filter(|_| over_matrix(&o)).map(str::to_owned)
            });
        let request: Result<SessionRequest, _> = serde_json::from_value(json!({
            "instruction": o.instruction, "text": content["text"], "from": o.requester.as_str(),
            "from_name": name, "obligation": o.id, "to": home, "parent": content["parent"],
            "report_to_topic": content["report_to_topic"].as_bool().unwrap_or(false),
        }));
        let Ok(request) = request else { continue };
        let about = config.of_projects.projects_registry.is_some()
            && daimon_core::project::asked_about(&request.text).is_some();
        let outcome = if about && tried() {
            Err("this release has not opened here yet".into())
        } else {
            door::take(handle, config, flag, &request)
        };
        if let Ok(mut t) = taken().lock() {
            match outcome {
                Ok(_) => {
                    t.insert(o.id.clone(), None);
                }
                Err(why) => {
                    if t.get(&o.id) != Some(&Some(why.clone())) {
                        eprintln!("daimon-entry: direct request {} waits: {why}", o.id);
                    }
                    t.insert(o.id.clone(), Some(why));
                }
            }
        }
    }
}

/// The request a consultation is in the ledger (#1728): its one identity,
/// built from the core's committed record for publishing it and for
/// checking what comes back for it.
fn request_of(c: &Consultation, core: &Core) -> Request {
    let parent = c.original.as_ref().and_then(|o| core.key_of(o));
    let private = c.visibility == Visibility::Private;
    let body = json!({"selector": selector_of(c), "text": c.question,
        "parent": parent, "private": private});
    let (requester, consultation) = (ConversationKey::new(c.from.as_str()), c.id.0.clone());
    Request {
        requester,
        consultation,
        body,
        reason: None,
    }
}

/// The request a consultation is under one of its keys: the question, or a
/// reminder of it (always the same words for the same key).
fn request_as(c: &Consultation, n: u32, core: &Core) -> Request {
    let mut r = request_of(c, core);
    if n > 0 {
        r.consultation = format!("{}~{n}", c.id);
        r.body["text"] = json!(format!(
            "[core] Reminder {n}: commission {} is still open; your last answer did not say it was finished. If it is, answer with the final result now. If it is not, finish it, or say what it waits for, or that you decline it. It was: «{}»",
            c.id, c.question
        ));
    }
    r
}

/// The selector a consultation's request carries. An explicit key keeps its
/// meaning on every route (#1783 review): one of the requester's own chat
/// is written as the old engine's stable topic id (`tTHREAD`), which it
/// resolves only as that topic, never as a title that reads like the key.
/// A key of another chat is written in its canonical form
/// ([`daimon_engine_flag::canonical_key`]); the old engine is never asked
/// with it (see [`unresolvable`]).
fn selector_of(c: &Consultation) -> String {
    match daimon_engine_flag::explicit_key(c.to.as_str()) {
        Some((chat, thread)) if home_chat(c) == Some(chat) => format!("t{thread}"),
        Some((chat, thread)) => format!("{chat}:{thread}"),
        None => c.to.as_str().to_string(),
    }
}

/// The chat of the requester's conversation, as an explicit key reads it.
fn home_chat(c: &Consultation) -> Option<i64> {
    daimon_engine_flag::explicit_key(c.from.as_str()).map(|(chat, _)| chat)
}

/// Why the old engine cannot be asked with this consultation's selector:
/// an explicit key of another chat, which it can only read as a title.
fn unresolvable(c: &Consultation) -> Option<String> {
    let (chat, thread) = daimon_engine_flag::explicit_key(c.to.as_str())?;
    (home_chat(c) != Some(chat)).then(|| {
        format!(
            "Not asked: {chat}:{thread} names a conversation of another chat that is not one of \
             this engine's, and the old engine cannot resolve it as that key."
        )
    })
}

/// The conversation that took a question of `from`, as a selector no title can
/// take: the one its obligation names. `None` while nobody took it, or when
/// the old engine cannot be asked for it by its key.
fn executor_of(c: &Consultation, flag: &Flag) -> Result<Option<String>, ()> {
    let key = taker(c, flag)?.and_then(|k| daimon_engine_flag::explicit_key(k.as_str()));
    Ok(key
        .filter(|(chat, _)| home_chat(c) == Some(*chat))
        .map(|(_, thread)| format!("t{thread}")))
}

/// The conversation that took a question, by its key; `None` while nobody did.
pub(crate) fn taker(c: &Consultation, flag: &Flag) -> Result<Option<ConversationKey>, ()> {
    for state in ["open", "returned"] {
        let Some(Ok(all)) = flag.with(|s| s.obligations_in(state)) else {
            return Err(());
        };
        let of = all.into_iter().find(|o| {
            o.requester.as_str() == c.from.as_str()
                && o.author["consultation"].as_str() == Some(c.id.as_str())
        });
        if let Some(o) = of {
            return Ok(Some(o.executor));
        }
    }
    Ok(None)
}

/// Whether the ledger's request is this core's consultation: only then does
/// what comes back for it reach it, and only its receipt settles it. A
/// reminder goes to whoever took the question, whatever the question named.
fn ours(held: &Request, core: &Core) -> bool {
    let (id, n) = asked_as(&held.consultation);
    asked_by(core, held.requester.as_str(), id).is_some_and(|c| {
        let mut own = request_as(&c, n, core).body;
        if n > 0 {
            own["selector"] = held.body["selector"].clone();
        }
        own == held.body
    })
}

/// Requester (#1728): each committed consultation of `home` for a
/// conversation this core does not serve, and not revoked by a Stop, is a
/// request in the ledger: for the old Gateway, or taken directly by the
/// asked entry when it is a conversation of this engine (#1778). Published on the core's thread
/// after the commit and only under a direct admission, so behind any item of
/// the journal not applied yet (a Stop whose commit failed, also after a
/// restart). A key the ledger holds for another request refuses it. False
/// when one is still to be written.
fn publish(core: &mut Core, now: Timestamp, view: &Observation, home: &str, flag: &Flag) -> bool {
    let mut all = true;
    for c in &view.consultations {
        let asked = !c.chain_revoked && !matches!(c.state, ConsultationState::Returned { .. });
        if c.from.as_str() != home || !asked || view.conversations.iter().any(|v| v.id == c.to) {
            continue;
        }
        let request = request_of(c, core);
        // A consultation the ledger already holds keeps the route it was
        // admitted on (#1783 review, round 4): a request taken with an open
        // obligation, or pending for the old engine, decides it until it
        // resolves. The catalog is not read again for it, so a handover of
        // the target that began since never turns an admitted consultation
        // into one not asked.
        let key = (&request.requester, request.consultation.as_str());
        match flag.with(|s| s.requests(None, Some(key))) {
            Some(Ok(held)) if !held.is_empty() => {
                all &= admitted(core, now, home, c, &held) && remind(core, c, view, flag);
                continue;
            }
            Some(Ok(_)) => {}
            _ => {
                all = false;
                continue;
            }
        }
        // A conversation of this engine is asked directly (#1778); any other
        // through the old engine, which resolves the selector.
        // A catalog that cannot be read now is not an absence (#1783
        // review): nothing is written for it this pass.
        let Some(Ok(named)) = flag.with(|s| s.conversation_named(c.to.as_str())) else {
            all = false;
            continue;
        };
        let direct = named.filter(|(to, _)| to.as_str() != home);
        if direct.is_none()
            && let Some(text) = unresolvable(c)
        {
            let told = internal(
                home,
                "session_request",
                text,
                format!("unresolvable:{}", c.id),
            );
            let of = Some((&c.id, CommissionState::Declined));
            let by = Provenance::of(Born::Word {
                about: c.project.as_ref(),
            });
            all &= receive(core, now, (&by, told), of, None, None).is_ok();
            continue;
        }
        // A message handed over goes once to a conversation, by whichever of
        // its names it was asked for.
        let key = daimon_engine_flag::canonical_key(c.to.as_str());
        let there = direct.as_ref().map(|(to, _)| to.0.clone()).or(key);
        if let Some((_, there)) = c.handed.as_ref().zip(there) {
            let Ok(first) = handed_before(c, &there, view, flag) else {
                all = false;
                continue;
            };
            if let Some(first) = first {
                let text = format!(
                    "Nothing was sent to {}: it is the conversation that already has that message, as commission {first}.",
                    c.to
                );
                let told = internal(home, "session_request", text, format!("handed:{}", c.id));
                let of = Some((&c.id, CommissionState::Declined));
                let by = Provenance::of(Born::Word {
                    about: c.project.as_ref(),
                });
                all &= receive(core, now, (&by, told), of, None, None).is_ok();
                continue;
            }
        }
        let held = match direct {
            Some((to, _)) => {
                let (o, content) = direct_obligation(c, &request, &to);
                flag.with(|s| s.request_direct(&request, &o, &content, crate::now()))
            }
            None => flag.with(|s| s.request(&request, crate::now())),
        };
        all &= match held {
            Some(Ok(held)) => admitted(core, now, home, c, &held),
            // It was heard before the asked one went back (#2189): whoever
            // asked is told, and it is not kept for later.
            Some(Err(e @ FlagError::NotRead(..))) => {
                let text = format!("Not asked: {e}.");
                let told = internal(home, "session_request", text, format!("gone_back:{}", c.id));
                let of = Some((&c.id, CommissionState::Declined));
                let by = Provenance::of(Born::Word {
                    about: c.project.as_ref(),
                });
                receive(core, now, (&by, told), of, None, None).is_ok()
            }
            _ => false,
        };
    }
    all
}

/// The commission that already took the message `c` hands over to the
/// conversation of this key.
fn handed_before(
    c: &Consultation,
    there: &str,
    view: &Observation,
    flag: &Flag,
) -> Result<Option<ConsultationId>, ()> {
    for other in &view.consultations {
        let same = other.id != c.id && other.from == c.from && other.handed == c.handed;
        let declined =
            (other.commission.as_ref()).is_some_and(|m| m.state == CommissionState::Declined);
        if !same || other.withdrawn || other.chain_revoked || declined {
            continue;
        }
        if taker(other, flag)?.is_some_and(|k| k.as_str() == there) {
            return Ok(Some(other.id.clone()));
        }
    }
    Ok(None)
}

/// Asks the old engine once more for a consultation its conversation answered
/// without closing it, for the check date that came ([`reminder`]). A
/// conversation of this engine checks what it serves by itself.
fn remind(core: &Core, c: &Consultation, view: &Observation, flag: &Flag) -> bool {
    let Some((n, date)) = reminder(c, core.config().commission_checks) else {
        return true;
    };
    let key = ConversationKey::new(c.from.as_str());
    let (Some(Ok(all)), Some(Ok(held)), Some(Ok(refused)), Some(Ok(events))) = (
        flag.with(|s| s.obligations_in("open")),
        flag.with(|s| s.requests(None, None)),
        flag.with(|s| s.requests(Some("closed"), None)),
        flag.with(|s| s.obligation_events(&key)),
    ) else {
        return false;
    };
    let direct = all.iter().any(|o| {
        o.requester == key
            && o.author["direct"] == true
            && o.author["consultation"].as_str() == Some(c.id.as_str())
    });
    let numbers = |of: &[Request]| -> Vec<u32> {
        of.iter()
            .filter(|r| r.requester == key)
            .map(|r| asked_as(&r.consultation))
            .filter(|(id, _)| *id == c.id.as_str())
            .map(|(_, n)| n)
            .collect()
    };
    let (sent, refused) = (numbers(&held), numbers(&refused));
    // The last question somebody took, or may take: one refused asks nobody.
    let last = sent.iter().filter(|n| !refused.contains(n)).max();
    let last = last.map(|n| request_as(c, *n, core).consultation);
    let given = last.and_then(|q| answered(&events, &key, &q, view));
    let due = !direct && !sent.contains(&n) && given.is_some_and(|at| at < date);
    match due.then_some(n) {
        Some(n) => {
            // To whoever took it, never to whoever has that title now: the
            // reminder quotes the question.
            let to = match executor_of(c, flag) {
                Ok(Some(to)) => to,
                Ok(None) => return true,
                Err(()) => return false,
            };
            let mut again = request_as(c, n, core);
            again.body["selector"] = json!(to);
            matches!(flag.with(|s| s.request(&again, now())), Some(Ok(_)))
        }
        None => true,
    }
}

/// What the ledger holds for a consultation's key: its own request (it is
/// asked, nothing more to write), or another one, which refuses it.
fn admitted(
    core: &mut Core,
    now: Timestamp,
    home: &str,
    c: &Consultation,
    held: &[Request],
) -> bool {
    if held.first().is_some_and(|h| ours(h, core)) {
        return true;
    }
    let text = format!("Not asked: another request holds {} in the ledger.", c.id);
    let told = internal(home, "session_request", text, format!("conflict:{}", c.id));
    let of = Some((&c.id, CommissionState::Declined));
    let by = Provenance::of(Born::Word {
        about: c.project.as_ref(),
    });
    receive(core, now, (&by, told), of, None, None).is_ok()
}

/// `f` under a direct admission of the conversation: behind every item of
/// its journal not applied yet (a Stop), also after a restart; `None` when
/// it is not admitted now.
fn ordered<T>(flag: &Flag, conversation: &str, f: impl FnOnce() -> T) -> Option<T> {
    let key = ConversationKey::new(conversation);
    let Some(Ok(Some(admission))) = flag.with(|s| s.try_direct(&key, Engine::New, now())) else {
        return None;
    };
    let done = f();
    let _ = flag.with(|s| s.release_direct(admission));
    Some(done)
}

/// Requester: a refusal of its own request is received by the rule an
/// answer is (`receive`) and closed in the ledger against that receipt. On
/// the core's thread: a Stop withdraws a refusal not read yet.
fn refusals(core: &mut Core, now: Timestamp, home: &str, flag: &Flag) {
    let refused = refused(flag, home);
    for r in refused {
        if !ours(&r, core) {
            continue;
        }
        let why = r.reason.as_deref().unwrap_or("refused");
        let to = r.body["selector"].as_str().unwrap_or_default();
        let text = format!("The Gateway refused the request to {to}: {why}");
        let (id, n) = asked_as(&r.consultation);
        let cid = ConsultationId::new(id);
        // A question nobody takes is over; a reminder nobody takes needs
        // somebody.
        let state = if n == 0 {
            CommissionState::Declined
        } else {
            CommissionState::Blocked
        };
        let dedup = format!("refused:{}", r.consultation);
        let told = internal(home, "session_request", text, dedup);
        let about = project_of(core, &cid);
        let by = Provenance::of(Born::Word {
            about: about.as_ref(),
        });
        if let Ok(receipt) = receive(core, now, (&by, told), Some((&cid, state)), None, None) {
            let _ = flag.with(|s| s.settle_request(&r, false, &receipt));
        }
    }
}

/// The refusals of `home`'s requests waiting to be read.
fn refused(flag: &Flag, home: &str) -> Vec<Request> {
    let all = flag.with(|s| s.requests(Some("refused"), None));
    let mut all = all.and_then(Result::ok).unwrap_or_default();
    all.retain(|r| r.requester.as_str() == home);
    all
}

/// An internal original by a module, once under its dedup.
fn internal(conversation: &str, name: &str, text: String, dedup: String) -> Incoming {
    Incoming {
        conversation: ConversationId::new(conversation),
        author: Author::Module { name: name.into() },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text,
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: conversation.into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(dedup),
        envelope: None,
        wake: daimon_core::model::WakeClass::Evidence,
    }
}

/// The history, when the outbox is not where it was, and where it is now.
fn news(core: &Core, after: Option<u64>) -> Option<(u64, Observation)> {
    let (_, at) = core.store().outbox_bounds().ok()?;
    (after != Some(at)).then(|| (at, outside(core)))
}

/// What the core holds, as the others of the ledger know it: what is of a
/// project's conversation is its parent's (#1784).
fn outside(core: &Core) -> Observation {
    let mut view = core.observe();
    for o in &mut view.originals {
        o.conversation = core.address_of(&o.conversation);
    }
    for c in &mut view.consultations {
        *c = outward(core, c);
    }
    view
}

/// A consultation as the others know it.
fn outward(core: &Core, c: &Consultation) -> Consultation {
    Consultation {
        from: core.address_of(&c.from),
        to: core.address_of(&c.to),
        ..c.clone()
    }
}

/// The disposition of an answer by the shared rule, and the answer without
/// its declaration; `None`: a declaration that does not cover it returns
/// nothing.
pub(crate) fn disposition(
    answer: &str,
    obligation: &str,
    instruction: &str,
    original: &str,
) -> Option<(EventKind, String)> {
    let (body, claim) = daimon_engine_flag::declaration(answer);
    let names = |ids: &[String]| {
        ids.iter()
            .any(|id| id == obligation || id == instruction || id == original)
    };
    let claim = claim.as_ref();
    let kind = daimon_engine_flag::disposition([
        claim.is_some(),
        claim.is_some_and(|c| names(&c.covered)),
        claim.is_some_and(|c| c.completed.iter().any(|id| id == obligation)),
        claim.is_some_and(|c| names(&c.deferred)),
    ])?;
    Some((kind, body.trim().to_string()))
}

use outgoing::{Draft, Event};

/// What leaves for another entry.
mod outgoing {
    use super::{EventKind, Provenance, Value, json};

    /// An event with nothing said of its provenance yet: its kind, its id's
    /// suffix and its body.
    pub(super) type Draft = (EventKind, String, Value);

    /// An event to write. [`Event::told`] is the only way to one.
    pub(super) struct Event(Draft);

    impl Event {
        /// The event of a piece of work, with its provenance (#1914): what
        /// its text says of its project, and what its receiver keeps of that.
        /// Under the same id: an earlier release gives nothing twice.
        pub(super) fn told(by: &Provenance, (kind, id, mut value): Draft) -> Self {
            let told = by.tells(value["text"].as_str().unwrap_or_default());
            value["text"] = json!(told.text());
            if let Some(p) = told.project() {
                value["project"] = json!({"id": p.id, "revision": p.revision, "says": told.says()});
            }
            Self((kind, id, value))
        }

        pub(super) fn parts(&self) -> (EventKind, &str, &Value) {
            let (kind, id, body) = &self.0;
            (*kind, id, body)
        }
    }
}

/// The event one logical answer is: its kind, its id's suffix and its body.
/// The disposition is read from the authored text alone, unless its turn
/// reported (`reports`, that turn's): then the last report is the
/// disposition, and what it says goes with the answer. The id stays the one
/// the declaration gives, which is the one an earlier release computes for the
/// same answer: after a rollback it finds this event and gives nothing twice.
/// The harness's status (#1637) is rendered after it, only for an answer that
/// is returned.
fn event(
    answer: &LogicalAnswer,
    reports: &[&Report],
    obligation: &str,
    instruction: &str,
    original: &str,
) -> Option<Draft> {
    let declared = disposition(&answer.text(), obligation, instruction, original);
    let named = declared.as_ref().map(|(kind, _)| *kind);
    let (kind, body) = match reports.last() {
        Some(last) => {
            let text = daimon_engine_flag::declaration(&answer.text())
                .0
                .trim()
                .to_string();
            (reported(last.state), text)
        }
        None => declared?,
    };
    let parts: Vec<Value> = answer
        .parts
        .iter()
        .map(|(id, text)| json!({"delivery": id, "text": text}))
        .collect();
    let mut value = json!({
        "text": answer.rendered(&body), "parts": parts, "history": format!("core:{original}"),
    });
    if let Some(stopped) = &answer.stopped_early {
        value["stopped_early"] = json!(stopped);
    }
    if let Some(last) = reports.last() {
        let lines = reports.iter().map(|r| r.line());
        let text = std::iter::once(answer.rendered(&body)).chain(lines);
        let text: Vec<String> = text.filter(|t| !t.trim().is_empty()).collect();
        value["text"] = json!(text.join("\n\n"));
        value["report"] = json!({"state": last.state});
    }
    let named = named.unwrap_or(kind).as_str();
    Some((kind, format!("{named}:{}", answer.result), value))
}

/// The provenance of what `turn` gave for a request, or of what was given
/// apart from any.
fn provenance(view: &Observation, request: &OriginalView, turn: Option<&str>) -> Provenance {
    turn.and_then(|id| view.turns.iter().find(|t| t.id.0 == id))
        .map_or_else(
            || {
                Provenance::of(Born::Apart {
                    project: request.project.as_ref().map(|p| p.id.as_str()),
                    why: "it was reported apart from the turn that worked on it",
                })
            },
            |t| t.provenance.clone(),
        )
}

/// The ledger's kind of a report. A commission that is over is `completed`
/// there, also when it was declined: the text says which.
fn reported(state: ReportState) -> EventKind {
    match state {
        ReportState::Done | ReportState::Declined => EventKind::Completed,
        ReportState::Progress | ReportState::Blocked => EventKind::Progress,
    }
}

/// The original that holds the request of an attributed one: itself, or the
/// request a reminder of the core repeats.
fn requested<'a>(view: &'a Observation, original: &OriginalView) -> Option<&'a OriginalView> {
    let request = |o: &OriginalView| match &o.author {
        Author::Session { request, .. } => Some(request.clone()),
        _ => None,
    };
    let id = request(original)?;
    view.originals.iter().find(|o| {
        o.conversation == original.conversation
            && request(o).as_ref() == Some(&id)
            && o.dedup
                .as_deref()
                .is_some_and(|d| d.starts_with("instruction:"))
    })
}

/// Whether that turn ended with its conversation acting for somebody else
/// than the paired person.
fn for_another(view: &Observation, turn: &str) -> bool {
    (view.turns.iter()).any(|t| t.id.0 == turn && t.for_another)
}

/// An event's body, which says whose words it comes of when they are not the
/// paired person's: whoever asked takes it as no ground of theirs. An earlier
/// entry, or the old engine, does not read it.
fn words_of(mut body: Value, another: bool) -> Value {
    if another {
        body["words"] = json!(WordsOf::Another);
    }
    body
}

/// Executor: one event per logical answer to an attributed request, and one
/// per report no answer carries. False when one is still to be written.
#[cfg(test)]
fn emit_answers(view: &Observation, flag: &Flag) -> bool {
    emit_answers_as(view, flag, || Signer::Said(None))
}

/// [`emit_answers`], with the body the conversation is now.
fn emit_answers_as(view: &Observation, flag: &Flag, signer: impl Fn() -> Signer) -> bool {
    let mut all = true;
    for original in &view.originals {
        let Some(instruction) = original
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("instruction:"))
        else {
            continue;
        };
        let Author::Session {
            id: requester,
            request: obligation,
            ..
        } = &original.author
        else {
            continue;
        };
        let o = Obligation {
            id: obligation.clone(),
            requester: ConversationKey::new(requester),
            executor: ConversationKey::new(original.conversation.as_str()),
            instruction: instruction.to_string(),
            author: json!({"kind": "session_request", "from": requester}),
            state: "open".into(),
            epoch: String::new(),
        };
        let reports = original.commission.as_ref().map_or(&[][..], |m| &m.reports);
        let mut events: Vec<(Provenance, Draft)> = Vec::new();
        let mut carried: Vec<String> = Vec::new();
        // Its own answers, then those to the core's reminders of it.
        let asked: Vec<&OriginalView> = (view.originals.iter())
            .filter(|o| requested(view, o).is_some_and(|r| r.id == original.id))
            .collect();
        for o in &asked {
            for answer in view.logical_answers(&o.id) {
                if carried.contains(&answer.result) {
                    continue;
                }
                let of: Vec<&Report> = reports
                    .iter()
                    .filter(|r| r.turn.as_ref().is_some_and(|t| t.0 == answer.result))
                    .collect();
                let id = original.id.as_str();
                let another = for_another(view, &answer.result);
                let one = event(&answer, &of, obligation, instruction, id);
                let by = provenance(view, original, Some(&answer.result));
                let one = one.map(|(kind, id, body)| (by, (kind, id, words_of(body, another))));
                events.extend(one);
                carried.push(answer.result);
            }
        }
        for (n, r) in reports.iter().enumerate() {
            let due = r.turn.as_ref().is_none_or(|t| {
                !carried.contains(&t.0)
                    && view.turns.iter().any(|v| &v.id == t && v.result.is_some())
            });
            if due {
                let mut body = json!({"text": r.line(), "report": {"state": r.state},
                    "history": format!("core:{}", original.id)});
                if let Some(at) = r.person_paused_at {
                    body["report"]["person_paused_at"] = json!(at);
                }
                let another =
                    r.for_another || r.turn.as_ref().is_some_and(|t| for_another(view, &t.0));
                let body = words_of(body, another);
                let by = provenance(view, original, r.turn.as_ref().map(|t| t.0.as_str()));
                events.push((by, (reported(r.state), format!("report:{n}"), body)));
            }
        }
        // Between bodies nobody reminds it or asks again: that it ended with
        // no answer is said, once.
        let over = (asked.last().filter(|_| over_matrix(&o)))
            .filter(|last| view.logical_answers(&last.id).is_empty())
            .and_then(|last| Some((ended(last)?, last.id.as_str())));
        // As the body it was when it answered: what is written stays so.
        let written: BTreeSet<String> = if over_matrix(&o) && !(events.is_empty() && over.is_none())
        {
            let Some(Ok(written)) = flag.with(|s| s.obligation_events(&o.requester)) else {
                all = false;
                continue;
            };
            let written: BTreeSet<String> = written.into_iter().map(|e| e.event_id).collect();
            let new = |suffix: &str| !written.contains(&format!("{obligation}:{suffix}"));
            events.retain(|(_, (_, suffix, _))| new(suffix));
            if !events.is_empty() {
                if let Some(signed) = signer().answered_as(obligation) {
                    for (_, (_, _, said)) in &mut events {
                        said["answered_as"] = signed.clone();
                    }
                } else {
                    all = false;
                    continue;
                }
            }
            if let Some((how, last)) = over {
                let body =
                    json!({"text": "", "ended": how, "history": format!("core:{}", original.id)});
                let by = Provenance::of(Born::Word { about: None });
                let ended = (EventKind::Completed, format!("ended:{last}"), body);
                events.push((by, ended));
            }
            written
        } else {
            BTreeSet::new()
        };
        for (by, draft) in events {
            let event = Event::told(&by, draft);
            let (kind, suffix, body) = event.parts();
            let event = format!("{obligation}:{suffix}");
            if written.contains(&event) {
                continue;
            }
            let r = flag.with(|s| {
                s.register_obligation(&o, now())?;
                s.emit(obligation, &event, kind, body, Engine::New, now())
            });
            all &= match r {
                Some(Ok(_)) => true,
                Some(Err(e)) => {
                    eprintln!("daimon-entry: event {event} not emitted: {e}");
                    // Another content under the same id stays another.
                    matches!(e, FlagError::ObligationConflict(_))
                }
                None => false,
            };
        }
    }
    all
}

/// What a receiver did with one event.
enum Applied {
    Receipt(String),
    Pending(String),
}

/// Requester: events for this conversation, applied once each under a
/// direct admission (the receipt names the return original, or why it was
/// suppressed).
fn deliver(handle: &HostHandle, config: &Config, flag: &Flag) {
    let events = flag
        .with(|s| s.pending_events(Engine::New))
        .and_then(Result::ok)
        .unwrap_or_default();
    for e in events {
        let requester = e.obligation.requester.clone();
        if requester.as_str() != config.conversation.id {
            continue;
        }
        let Some(applied) = ordered(flag, requester.as_str(), || apply_event(handle, flag, &e))
        else {
            continue;
        };
        if let Applied::Receipt(receipt) = &applied {
            if let Some(Err(err)) =
                flag.with(|s| s.deliver(&e.event_id, Engine::New, receipt, now()))
            {
                eprintln!(
                    "daimon-entry: receipt of {} not recorded yet: {err}",
                    e.event_id
                );
            }
        } else if let Applied::Pending(why) = &applied {
            eprintln!("daimon-entry: event {} left pending: {why}", e.event_id);
        }
    }
}

fn apply_event(handle: &HostHandle, flag: &Flag, e: &ObligationEvent) -> Applied {
    // What the ledger says now (a stop may have come after the event was
    // listed, or after the obligation returned).
    let revoked = match flag.with(|s| s.revoked(&e.obligation.id)) {
        Some(Ok(revoked)) => revoked,
        Some(Err(err)) => return Applied::Pending(err.to_string()),
        None => return Applied::Pending("engine flag store poisoned".into()),
    };
    // The request it answers, when it answers a consultation (#1728).
    let cid = e.obligation.author["consultation"].as_str();
    let key = cid.map(|c| (&e.obligation.requester, c));
    let held = match key.map(|k| flag.with(|s| s.requests(None, Some(k)))) {
        Some(Some(Ok(held))) => Some(held),
        Some(_) => return Applied::Pending("the request cannot be read".into()),
        None => None,
    };
    let e = e.clone();
    let r = call(handle, move |core, now| {
        receive_event(core, now, &e, revoked.as_deref(), held.as_deref())
    });
    match r {
        Some(Ok(receipt)) => Applied::Receipt(receipt),
        Some(Err(err)) => Applied::Pending(err.to_string()),
        None => Applied::Pending("host gone".into()),
    }
}

/// One event received: its receipt (the return original, or why it was
/// suppressed). What comes for an open consultation (#1728) is its return,
/// and closes it where it says so; what comes after is a session result.
fn receive_event(
    core: &mut Core,
    now: Timestamp,
    e: &ObligationEvent,
    revoked: Option<&str>,
    held: Option<&[Request]>,
) -> Result<String, CoreError> {
    // An answer to a consultation reaches only the request it was made for.
    let foreign = held.is_some_and(|h| !h.first().is_some_and(|h| ours(h, core)));
    // Withdrawn here, and the ledger not told yet.
    let gone = e.obligation.author["consultation"]
        .as_str()
        .is_some_and(|key| {
            let requester = e.obligation.requester.as_str();
            withdrawn(core, requester, asked_as(key).0)
        });
    let why = revoked
        .or(foreign.then_some("another request"))
        .or(gone.then_some("request withdrawn"));
    let mut text = e.body["text"].as_str().unwrap_or_default().to_string();
    // The one meaning of what its executor said, in either engine's words.
    let state = said(e);
    let cid = e.obligation.author["consultation"]
        .as_str()
        .map(|key| ConsultationId::new(asked_as(key).0));
    // That a request waits is told, and is no return of the commission.
    let of = cid.as_ref().filter(|_| !waits(e)).map(|cid| (cid, state));
    let asked = cid.as_ref().and_then(|cid| project_of(core, cid));
    let mark = serde_json::from_value::<ProjectMark>(e.body["project"].clone()).ok();
    let says = e.body["project"]["says"].as_str();
    let by = Provenance::of(Born::Received {
        asked: asked.as_ref().map(|p| p.id.as_str()),
        said: mark.as_ref().zip(says.filter(|s| !s.trim().is_empty())),
    });
    let mut name = format!("session_result from {}", e.obligation.executor);
    if e.body["words"] == json!(WordsOf::Another) {
        name.push_str(ON_ANOTHERS_WORDS);
        // Before the answer is: a cut between both leaves it no better.
        if let Some(cid) = cid.as_ref().filter(|_| why.is_none()) {
            let by = e.obligation.executor.to_string();
            core.answer_is_anothers(now, cid, by, e.obligation.id.clone())?;
        }
    }
    // Refused only because the turn that asked was not the person's alone:
    // their message goes again before this is read, and this says so.
    if let Ok(at) = serde_json::from_value(e.body["report"]["person_paused_at"].clone())
        && let Some(cid) = cid.as_ref().filter(|_| why.is_none())
        && core.give_shared_again(now, cid, at)?
    {
        text.push_str(GIVEN_AGAIN);
    }
    let dedup = format!("event:{}", e.event_id);
    let mut incoming = internal(e.obligation.requester.as_str(), &name, text.clone(), dedup);
    // What it had asked of itself (before it moved here) has no other asker:
    // the person reads what it says of it (#2010).
    if e.obligation.executor == e.obligation.requester {
        incoming.return_address = crate::ingress::home_of(core, &incoming.conversation);
    }
    receive(core, now, (&by, incoming), of, Some(text), why)
}

/// The project a consultation is about.
fn project_of(core: &Core, cid: &ConsultationId) -> Option<ProjectMark> {
    core.consultation(cid)?.project.clone()
}

/// What an event says of its commission: its report, else the disposition of
/// the rule both engines share.
fn said(e: &ObligationEvent) -> CommissionState {
    serde_json::from_value::<ReportState>(e.body["report"]["state"].clone()).map_or(
        match e.kind {
            EventKind::Completed => CommissionState::Done,
            EventKind::Progress => CommissionState::Progress,
            EventKind::FinalUnconfirmed => CommissionState::Answered,
        },
        CommissionState::from,
    )
}

/// The one delivery rule of a result under its key (`incoming.dedup`):
/// received before (its receipt was lost), the same receipt; withdrawn,
/// nothing; for an open consultation `of`, its return (with the
/// `answer` as authored); otherwise one late session result.
fn receive(
    core: &mut Core,
    now: Timestamp,
    (by, mut incoming): (&Provenance, Incoming),
    of: Option<(&ConsultationId, CommissionState)>,
    answer: Option<String>,
    suppressed: Option<&str>,
) -> Result<String, CoreError> {
    // Where it was asked, which may be a project's own conversation.
    if let Some(c) = of.and_then(|(cid, _)| core.consultation(cid))
        && core.address_of(&c.from) == incoming.conversation
    {
        incoming.conversation = c.from.clone();
    }
    // By key, never through the whole history: this runs for each event.
    if let Some(id) = core.received_before(&incoming) {
        return Ok(id.0.clone());
    }
    if let Some(why) = suppressed {
        return Ok(format!("suppressed:{why}"));
    }
    let told = by.tells(&incoming.text);
    incoming.text = told.text().to_string();
    let open = |(cid, _): &(&ConsultationId, CommissionState)| {
        core.consultation(cid)
            .is_some_and(|c| c.state == ConsultationState::Open)
    };
    if let Some((cid, state)) = of.filter(open)
        && let Some(rid) = core.receive_consultation_return(
            now,
            cid,
            &told,
            answer,
            incoming.dedup.clone().map(ReturnKey::Event),
            state,
        )?
    {
        return Ok(rid.0);
    }
    core.receive(now, incoming).map(|r| r.original.0)
}

#[cfg(test)]
#[path = "../../daimon-core/tests/common/early_stop_cases.rs"]
mod early_stop_cases;

#[cfg(test)]
#[path = "../../daimon-core/tests/common/mod.rs"]
pub(crate) mod sim;

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_core::model::Visibility;
    use daimon_engine_flag::FlagStore;

    fn flag() -> Flag {
        let Ok(store) = FlagStore::memory() else {
            panic!("no flag store");
        };
        Flag(std::sync::Mutex::new(store))
    }

    fn events(flag: &Flag) -> Vec<ObligationEvent> {
        let Some(Ok(events)) = flag.with(|s| s.pending_events(Engine::Old)) else {
            panic!("the ledger cannot be read");
        };
        events
    }

    fn asks(id: &str, request: &str) -> Author {
        Author::Session {
            id: id.into(),
            name: None,
            request: request.into(),
            parent: None,
            depth: 0,
            arbiter: false,
            words: None,
        }
    }

    /// One project, whose guide stands as the test says.
    #[derive(Debug)]
    struct Alpha(std::sync::Mutex<(u32, bool)>);

    impl daimon_core::project::Projects for Alpha {
        fn known(&self) -> Result<Vec<daimon_core::project::KnownProject>, String> {
            let one = |id: &str| daimon_core::project::KnownProject {
                id: id.into(),
                aliases: Vec::new(),
            };
            Ok(vec![one("alpha"), one("beta")])
        }

        fn look(&self, _: &str, since: &[String]) -> daimon_core::project::Look {
            let Ok(held) = self.0.lock() else {
                panic!("poisoned");
            };
            let now = format!("alpha-{}", held.0);
            let files = |r: &String| {
                if *r == now {
                    vec![]
                } else {
                    vec!["NORTE.md".into()]
                }
            };
            daimon_core::project::Look {
                guide: Some(daimon_core::project::Guide {
                    text: "the guide".into(),
                    brief: "the brief".into(),
                    gaps: Vec::new(),
                    changed: since.iter().map(|r| (r.clone(), files(r))).collect(),
                    revision: now.clone(),
                }),
                unverified: held.1.then(|| "its origin is away".into()),
            }
        }
    }

    /// #1914: every event of a piece of work says where it comes from, and
    /// its receiver keeps that and nothing else.
    #[test]
    fn an_event_and_its_receiver_say_where_the_work_comes_from() {
        let states = [
            ((0, false), "current at its return"),
            ((1, false), "NOT CURRENT"),
            ((0, true), "UNVERIFIED"),
        ];
        for (stands, says) in states {
            for way in ["answer", "with", "cut", "apart"] {
                let case = format!("{stands:?} {way}");
                let source = Arc::new(Alpha(std::sync::Mutex::new((0, false))));
                let config = daimon_core::CoreConfig {
                    projects: Some(source.clone()),
                    ..sim::config()
                };
                let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
                let mut s = sim::Sim::with(config.clone(), store, sim::caps());
                s.conversation("100:8", "h");
                let asked = Incoming {
                    author: asks("100:7", "r1"),
                    kind: InputKind::Text,
                    ..internal("100:8", "", "judge it".into(), "instruction:i1".into())
                };
                let t = s.t();
                let about = Some("alpha".to_string());
                let got = s.core.receive_about(t, asked, about);
                assert!(got.is_ok(), "{got:?}");
                s.drain();
                // The conversation kept for that project works it.
                let kept = s.core.projects().into_iter().find_map(|p| p.session);
                let sid = kept.unwrap_or_else(|| panic!("no conversation of the project"));
                s.boot(&sid);
                let (turn, _) = s.start(&sid);
                let tell = |s: &mut sim::Sim, turn: Option<&daimon_core::ids::TurnId>| {
                    let op = daimon_core::contract::ControllerOp::Report {
                        commission: "r1".into(),
                        state: ReportState::Done,
                        text: "judged".into(),
                    };
                    let call = daimon_core::ids::RequestId::new("k");
                    let turn = turn.cloned();
                    s.event(
                        &sid,
                        daimon_core::contract::AdapterEvent::ControllerCall { call, turn, op },
                    );
                };
                let becomes = || {
                    if let Ok(mut held) = source.0.lock() {
                        *held = stands;
                    }
                };
                match way {
                    "answer" => {
                        becomes();
                        s.complete(&sid, &turn, "judged");
                    }
                    "with" => {
                        becomes();
                        tell(&mut s, Some(&turn));
                        s.complete(&sid, &turn, "it goes");
                    }
                    "cut" => {
                        becomes();
                        tell(&mut s, Some(&turn));
                        let asked = daimon_core::model::InterruptCause::Requested;
                        s.outcome(
                            &sid,
                            &turn,
                            daimon_core::model::TurnResult::interrupted(asked),
                        );
                    }
                    _ => {
                        s.complete(&sid, &turn, "first word");
                        becomes();
                        tell(&mut s, None);
                    }
                }
                let told = |flag: &Flag| projects_told(&s.core, "100:8", flag);
                assert_eq!(told(&flag()), Some(false), "{case}: an answer not written");
                let flag = flag();
                assert!(emit_answers(&outside(&s.core), &flag), "{case}");
                assert_eq!(told(&flag), Some(true), "{case}");
                assert!(emit_answers(&outside(&s.core), &flag), "{case}: twice");
                let mut all = events(&flag);
                all.retain(|e| {
                    e.body["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("judged"))
                });
                assert_eq!(all.len(), 1, "{case}");
                let e = all.remove(0);
                let text = e.body["text"].as_str().unwrap_or_default().to_string();
                let compared = matches!(way, "answer" | "with");
                let says = if compared { says } else { "UNVERIFIED" };
                assert_eq!(text.matches("[Project").count(), 1, "{case}: {text}");
                assert!(text.contains(says), "{case}: {text}");
                let revision = (way != "apart").then_some("alpha-0");
                let end = text.rfind("[Project").map(|at| &text[at..]);
                let mark = json!({"id": "alpha", "revision": revision, "says": end});
                assert_eq!(e.body["project"], mark, "{case}");

                // Its receiver.
                let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
                let (mut one, cid) =
                    asking_for(store, "Alpha", config, Some("alpha"), Visibility::Private);
                let mut given = answer(&cid, 1, e.kind, &text);
                given.body = e.body.clone();
                let t = one.t();
                let id = receive_event(&mut one.core, t, &given, None, None);
                let id = id.unwrap_or_else(|e| panic!("{e}"));
                let back = one.obs().originals.into_iter().find(|o| o.id.0 == id);
                let back = back.unwrap_or_else(|| panic!("{case}: no return"));
                assert_eq!(back.text, text, "{case}");
                let kept = back.project.map(|p| (p.id, p.revision));
                let whole = ("alpha".to_string(), revision.map(str::to_string));
                assert_eq!(kept, Some(whole), "{case}");
            }
        }
        // Whoever says nothing of it, or speaks of another project.
        for body in [
            json!({"text": "judged"}),
            json!({"text": "judged", "project": {"id": "alpha", "revision": "alpha-0"}}),
            json!({"text": "judged", "project": {"id": "beta", "revision": "beta-0",
                "says": "[Project beta: current.]"}}),
        ] {
            let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let source = Arc::new(Alpha(std::sync::Mutex::new((0, false))));
            let config = daimon_core::CoreConfig {
                projects: Some(source),
                ..sim::config()
            };
            let (mut one, cid) =
                asking_for(store, "Alpha", config, Some("alpha"), Visibility::Private);
            let mut given = answer(&cid, 1, EventKind::Completed, "");
            given.body = body;
            let t = one.t();
            let id = receive_event(&mut one.core, t, &given, None, None);
            let id = id.unwrap_or_else(|e| panic!("{e}"));
            let back = one.obs().originals.into_iter().find(|o| o.id.0 == id);
            let back = back.unwrap_or_else(|| panic!("no return"));
            assert!(
                back.text.contains("[Project alpha: UNVERIFIED"),
                "{}",
                back.text
            );
            assert_eq!(back.project.and_then(|p| p.revision), None);
        }
    }

    /// Review of #1924: the first blocked return of another entry is cut
    /// where a person reads it; what is said of its guide is whole there,
    /// once and before what was cut, whatever project was asked about, and
    /// the asker has it all.
    #[test]
    fn a_blocked_return_of_another_entry_is_cut_and_its_warning_is_not() {
        let config = || daimon_core::CoreConfig {
            projects: Some(Arc::new(Alpha(std::sync::Mutex::new((0, false))))),
            ..sim::config()
        };
        let changed = "[Project alpha, guide at revision alpha-0: NOT CURRENT: the guide changed to revision alpha-1 (NORTE.md).]";
        let away = "[Project alpha, guide at revision alpha-0: UNVERIFIED at its return: its origin is away.]";
        for (says, asked) in [changed, away]
            .into_iter()
            .flat_map(|says| [Some("alpha"), None, Some("beta")].map(|asked| (says, asked)))
        {
            let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let (mut one, cid) = asking_for(store, "Alpha", config(), asked, Visibility::Shared);
            let work = "w".repeat(1_100);
            let mut given = answer(&cid, 1, EventKind::Progress, "");
            given.body = json!({"text": format!("{work}\n\n{says}"), "report": {"state": "blocked"},
                "project": {"id": "alpha", "revision": "alpha-0", "says": says}});
            let t = one.t();
            let id = receive_event(&mut one.core, t, &given, None, None);
            let id = id.unwrap_or_else(|e| panic!("{e}"));
            let view = one.obs();
            let back = view.originals.iter().find(|o| o.id.0 == id);
            // Done for another project than was asked: both are said.
            let other = asked == Some("beta");
            let own =
                "\n\n[Project beta: UNVERIFIED: whoever did it did not say at which revision.]";
            let whole = format!("{says}{}", if other { own } else { "" });
            assert_eq!(back.map(|o| &o.text), Some(&format!("{work}\n\n{whole}")));
            let of = back.and_then(|o| o.project.clone()).map(|p| p.id);
            assert_eq!(of.as_deref(), asked.or(Some("alpha")));
            let shown: Vec<_> = view
                .deliveries
                .iter()
                .filter(|d| d.text.starts_with("Blocked: "))
                .collect();
            assert_eq!(shown.len(), 1);
            let text = &shown[0].text;
            assert!(!text.contains(&work) && text.contains("www…"), "{text}");
            assert!(text.find(&whole) < text.find("www"), "{asked:?}: {text}");
            assert!(text.contains(&whole), "{asked:?}: {text}");
            assert_eq!(text.matches(says).count(), 1, "{text}");
        }
    }

    /// The journal has no answer to give: a resume that comes before what was
    /// stopped has ended is told in the conversation, and the stop stays.
    #[test]
    fn an_early_resume_is_told_to_the_human() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        s.say("100:8", "work");
        let (turn, _) = s.start(&sid);
        let home = sim::c("100:8");
        let asks = |s: &mut sim::Sim, op: &str| {
            let (t, home) = (s.t(), home.clone());
            let done = if op == "resume" {
                // Told where it was asked, in the app.
                let app = daimon_core::model::ReturnAddress {
                    surface: daimon_core::model::Surface::Web,
                    conversation: "100:1".into(),
                    message: Some("a1".into()),
                };
                crate::ingress::resume_and_tell_goal(
                    &mut s.core,
                    t,
                    &home,
                    &sim::human(),
                    app,
                    None,
                )
            } else {
                crate::ingress::control(
                    &mut s.core,
                    t,
                    &home,
                    op,
                    &sim::human(),
                    daimon_core::model::AuthorEvidence::Carried,
                )
            };
            done.unwrap_or_else(|e| panic!("{op}: {e}"));
            s.drain();
            let view = s.obs();
            let told = view.deliveries.iter();
            let told = told.filter(|d| {
                d.text.starts_with("Not resumed: the current turn")
                    && d.destination.surface == daimon_core::model::Surface::Web
            });
            (told.count(), view.conversations[0].stop_state.clone())
        };
        assert_eq!(asks(&mut s, "stop"), (0, Some("stopping".into())));
        assert_eq!(asks(&mut s, "resume"), (1, Some("stopping".into())));
        let ended = daimon_core::model::TurnResult::interrupted(
            daimon_core::model::InterruptCause::Requested,
        );
        s.outcome(&sid, &turn, ended);
        assert_eq!(asks(&mut s, "resume"), (1, None));
    }

    /// A Stop whose confirmation is awaited, and a Resume meanwhile (#1901),
    /// asked on the conversation's own surface or in the app: each is told
    /// once where it was asked, and "Stopped" only on evidence.
    #[test]
    fn a_resume_during_a_stop_is_told_where_it_was_asked() {
        use crate::ingress::{control, resume_and_tell_goal, stop_answer};
        use daimon_core::contract::{AdapterEvent, Capabilities};
        use daimon_core::model::{ReturnAddress, Surface};
        let caps = Capabilities {
            halt: true,
            ..sim::caps()
        };
        let halted = |s: &mut sim::Sim, sid: &daimon_core::ids::SessionId, runs: Option<&str>| {
            let event = AdapterEvent::Halted {
                order: s.halts.get(sid).copied().unwrap_or_default(),
                runs: runs.map(Into::into),
                background: Vec::new(),
            };
            s.event(sid, event);
        };
        for (in_app, work) in [(false, false), (true, false), (false, true), (true, true)] {
            let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let mut s = sim::Sim::with(sim::config(), store, caps.clone());
            let sid = s.conversation("100:8", "alpha");
            s.say("100:8", "hello");
            s.serve(&sid, "hi");
            let conv = sim::c("100:8");
            let home = s.core.home_address(&conv).unwrap_or_else(|| panic!());
            let app = ReturnAddress {
                surface: Surface::Web,
                conversation: "100:1".into(),
                message: Some("a1".into()),
            };
            let reply = if in_app { app } else { home };
            let t = s.t();
            control(
                &mut s.core,
                t,
                &conv,
                "stop",
                &sim::human(),
                daimon_core::model::AuthorEvidence::Carried,
            )
            .unwrap_or_else(|e| panic!("{e}"));
            s.drain();
            let answer = |s: &sim::Sim| stop_answer(&s.core, &conv, &reply);
            // Not confirmed: the app is not told "Stopped".
            assert_eq!(answer(&s).is_err(), in_app);
            halted(&mut s, &sid, None);
            assert_eq!(
                answer(&s),
                Ok(in_app.then(|| s.core.stopped_words(&conv))),
                "the core told it at home"
            );
            // A new worker is asked again, or work is seen after "Stopped".
            if work {
                halted(&mut s, &sid, Some("a late wake"));
            } else {
                s.exit(&sid);
                s.boot(&sid);
            }
            let before = s.obs().deliveries.len();
            let t = s.t();
            resume_and_tell_goal(&mut s.core, t, &conv, &sim::human(), reply.clone(), None)
                .unwrap_or_else(|e| panic!("{e}"));
            s.drain();
            let seen = s.obs().deliveries.split_off(before);
            let told: Vec<_> = seen
                .iter()
                .filter(|d| d.destination.surface == reply.surface)
                .map(|d| d.text.as_str())
                .collect();
            let start = if work {
                "Not resumed: a late wake"
            } else {
                "Not resumed yet: "
            };
            assert!(told.len() == 1 && told[0].starts_with(start), "{seen:?}");
            assert!(s.core.stopped(&conv));
            halted(&mut s, &sid, None);
            assert_eq!(s.core.stopped(&conv), work, "a kept resume is done");
        }
    }

    /// The history is read again only once the core wrote something, and what
    /// the ledger did not take is there at the next pass.
    #[test]
    fn the_history_is_read_once_for_each_thing_the_core_wrote() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        s.request_from("100:8", "what do you know?", asks("100:7", "r1"));
        let (turn, _) = s.start(&sid);
        let (at, _) = news(&s.core, None).unwrap_or_else(|| panic!("never read"));
        let draft = daimon_core::contract::AdapterEvent::Progress {
            turn: turn.clone(),
            text: "thin".into(),
        };
        s.event(&sid, draft);
        assert!(news(&s.core, Some(at)).is_none(), "read again for a draft");
        s.complete(&sid, &turn, "this");
        let (after, view) = news(&s.core, Some(at)).unwrap_or_else(|| panic!("not read"));
        assert!(news(&s.core, Some(after)).is_none());

        let broken = Arc::new(flag());
        let other = broken.clone();
        let poison = move || other.with(|_| panic!("poisoned for the test"));
        assert!(std::thread::spawn(poison).join().is_err());
        assert!(!emit_answers(&view, &broken), "taken for written");
        let flag = flag();
        assert!(emit_answers(&view, &flag));
        assert_eq!(events(&flag).len(), 1);
    }

    /// A request over Matrix that ends with no answer is told so once, and how:
    /// nobody else would ask again. Between conversations nothing is added, as
    /// the core that asked checks it.
    #[test]
    fn a_request_over_matrix_that_ends_with_no_answer_says_so_once() {
        use daimon_core::model::{InterruptCause, TurnResult};
        let requested = TurnResult::interrupted(InterruptCause::Requested);
        let quota = InterruptCause::QuotaAfterWork { observed_spend: 1 };
        for (asker, result, how) in [
            ("matrix:e", requested.clone(), Some("stopped")),
            ("matrix:e", TurnResult::interrupted(quota), Some("quota")),
            ("matrix:e", TurnResult::Uncertain, Some("unknown")),
            (
                "matrix:e",
                TurnResult::completed(Vec::new()),
                Some("no_answer"),
            ),
            ("100:7", requested, None),
        ] {
            let mut s = sim::Sim::new();
            let sid = s.conversation("100:8", "h");
            s.request_from("100:8", "is it ready?", asks(asker, "r1"));
            let (turn, _) = s.start(&sid);
            let flag = flag();
            assert!(emit_answers(&s.obs(), &flag));
            assert!(events(&flag).is_empty(), "it is at work");
            s.outcome(&sid, &turn, result);
            for _ in 0..2 {
                assert!(emit_answers(&s.obs(), &flag));
            }
            let got = events(&flag);
            let got: Vec<_> = got.iter().map(|e| e.body["ended"].as_str()).collect();
            assert_eq!(got, how.map(Some).into_iter().collect::<Vec<_>>());
        }
    }

    /// An answer over Matrix waits until the adapter says which body it was,
    /// and is not given another reason than the true one if it never does.
    #[test]
    fn an_answer_over_matrix_never_says_of_its_body_what_is_not_known() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        s.request_from("100:8", "is it ready?", asks("matrix:e", "r1"));
        s.serve(&sid, "yes");
        let flag = flag();
        assert!(!emit_answers_as(&s.obs(), &flag, || Signer::Unsaid));
        assert!(events(&flag).is_empty());
        let body = || {
            Signer::Said(Some(Body {
                unverified: None,
                stale: false,
                embodiment: Some("b".into()),
            }))
        };
        assert!(emit_answers_as(&s.obs(), &flag, body));
        // What is written stays so, whatever the adapter says later.
        assert!(emit_answers_as(&s.obs(), &flag, || Signer::Unsaid));
        let [e] = &events(&flag)[..] else {
            panic!("not one event");
        };
        assert_eq!(
            e.body["answered_as"],
            json!({"embodiment_id": "b", "unverified": null})
        );
    }

    /// #1694: requests of two conversations that waited together get a turn
    /// each, also across a restart between them: a plain answer, with no
    /// declaration, reaches only the one it is for.
    #[test]
    fn an_answer_reaches_only_the_conversation_that_asked() {
        let dir = std::env::temp_dir().join(format!("two-requesters-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let path = dir.join("core.db");
        let store = daimon_core::Store::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let mut s = sim::Sim::with(sim::config(), store, sim::caps());
        let sid = s.conversation("100:8", "h");
        let home = sim::c("100:8");
        let t = s.t();
        let stopped = s.core.stop(t, &home, &sim::human());
        stopped.unwrap_or_else(|e| panic!("{e}"));
        s.request_from("100:8", "what does A need?", asks("100:7", "r1"));
        s.request_from("100:8", "what does B need?", asks("100:9", "r2"));
        let t = s.t();
        s.core.resume(t, &home).unwrap_or_else(|e| panic!("{e}"));
        s.drain();
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1, "two requesters in one turn");
        s.complete(&sid, &turn, "only for A");
        let flag = flag();
        emit_answers(&s.obs(), &flag);
        assert_eq!(events(&flag).len(), 1);

        let now = s.now;
        drop(s);
        let mut s = sim::Sim::reopen(&path, sim::config(), sim::caps(), now);
        s.boot(&sid);
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1);
        s.complete(&sid, &turn, "only for B");
        emit_answers(&s.obs(), &flag);
        let got: Vec<_> = events(&flag)
            .into_iter()
            .map(|e| (e.obligation.requester.0, e.body["text"].clone()))
            .collect();
        assert_eq!(
            got,
            [
                ("100:7".to_string(), json!("only for A")),
                ("100:9".to_string(), json!("only for B"))
            ]
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_shared_rule_classifies_an_answer() {
        assert_eq!(
            disposition("plain", "r1", "i1", "o1"),
            Some((EventKind::FinalUnconfirmed, "plain".into()))
        );
        let done = "ok\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"i1\"],\"completed\":[\"r1\"]}</daimon-result>";
        assert_eq!(
            disposition(done, "r1", "i1", "o1"),
            Some((EventKind::Completed, "ok".into()))
        );
        let uncovered = "ok\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"x\"],\"completed\":[\"r1\"]}</daimon-result>";
        assert_eq!(disposition(uncovered, "r1", "i1", "o1"), None);
    }

    /// #1637: each case goes from the core's outcome to the shared ledger;
    /// the status never changes the authored answer's disposition, and the
    /// raw parts stay as evidence.
    #[test]
    fn an_early_stop_keeps_the_authored_disposition_through_the_ledger() {
        for (authored, kind, text) in early_stop_cases::CASES {
            let mut s = sim::Sim::new();
            let sid = s.conversation("100:8", "h");
            s.request_from(
                "100:8",
                "what do you know?",
                Author::Session {
                    id: "100:7".into(),
                    name: None,
                    request: "r1".into(),
                    parent: None,
                    depth: 0,
                    arbiter: false,
                    words: None,
                },
            );
            let (turn, _) = s.start(&sid);
            s.stop_early(&sid, &turn, *authored, early_stop_cases::STOP);
            let Ok(store) = FlagStore::memory() else {
                panic!("no flag store");
            };
            let flag = Flag(std::sync::Mutex::new(store));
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

    /// #1728: conversation 100:8 of a core that asks outside, with an open
    /// consultation of Alpha made in a turn that serves a human message.
    fn asking(store: daimon_core::Store) -> (sim::Sim, ConsultationId) {
        asking_to(store, "Alpha")
    }

    fn asking_to(store: daimon_core::Store, to: &str) -> (sim::Sim, ConsultationId) {
        asking_with(store, to, sim::config())
    }

    fn asking_with(
        store: daimon_core::Store,
        to: &str,
        config: daimon_core::CoreConfig,
    ) -> (sim::Sim, ConsultationId) {
        asking_for(store, to, config, None, Visibility::Private)
    }

    fn asking_for(
        store: daimon_core::Store,
        to: &str,
        config: daimon_core::CoreConfig,
        project: Option<&str>,
        visibility: Visibility,
    ) -> (sim::Sim, ConsultationId) {
        let config = daimon_core::CoreConfig {
            outside_consult: true,
            ..config
        };
        let mut s = sim::Sim::with(config, store, sim::caps());
        let sid = s.conversation("100:8", "h");
        s.say("100:8", "ask Alpha");
        let (turn, _) = s.start(&sid);
        let ask = daimon_core::contract::ControllerOp::Consult {
            to: sim::c(to),
            question: "what do you know?".into(),
            scope: daimon_core::model::ConsultScope::Conversation,
            visibility,
            project: project.map(Into::into),
        };
        let call = daimon_core::ids::RequestId::new("k");
        let event = daimon_core::contract::AdapterEvent::ControllerCall {
            call,
            turn: Some(turn),
            op: ask,
        };
        s.event(&sid, event);
        let [c] = &s.obs().consultations[..] else {
            panic!("no consultation")
        };
        (s, c.id.clone())
    }

    fn answer(cid: &ConsultationId, n: u32, kind: EventKind, text: &str) -> ObligationEvent {
        ObligationEvent {
            v: 1,
            event_id: format!("{cid}:{n}"),
            obligation: Obligation {
                id: "q1".into(),
                requester: ConversationKey::new("100:8"),
                executor: ConversationKey::new("100:7"),
                instruction: "i1".into(),
                author: json!({"kind": "session_request", "from": "100:8", "consultation": cid.as_str()}),
                state: "open".into(),
                epoch: String::new(),
            },
            kind,
            body: json!({"text": text}),
            emitted_by: Engine::Old,
            receipt: None,
            delivered_by: None,
        }
    }

    /// An answer made on somebody else's words says so where it is received:
    /// as the return of what was asked, and as a result that came later.
    #[test]
    fn an_answer_made_on_somebody_elses_words_is_received_as_theirs() {
        for theirs in [false, true] {
            let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let (mut s, cid) = asking(memory);
            for n in [1, 2] {
                let mut e = answer(&cid, n, EventKind::Completed, "noon");
                e.body = words_of(e.body, theirs);
                let t = s.t();
                let taken = receive_event(&mut s.core, t, &e, None, None);
                assert!(taken.is_ok(), "{taken:?}");
            }
            let view = s.obs();
            assert_eq!(view.consultations[0].answered_for.is_some(), theirs);
            let late = view.originals.iter().find_map(|o| match &o.author {
                Author::Module { name } => Some(name.ends_with(ON_ANOTHERS_WORDS)),
                _ => None,
            });
            assert_eq!(late, Some(theirs), "{:?}", view.originals);
        }
    }

    /// The old engine resolved the question and gave it to a conversation.
    fn taken_by(flag: &Flag, cid: &ConsultationId, executor: &str) {
        taken_as(flag, cid.as_str(), "o1", executor);
    }

    /// The same for one key of the ledger, under an obligation of its own.
    fn taken_as(flag: &Flag, key: &str, id: &str, executor: &str) {
        let o = Obligation {
            id: id.into(),
            requester: ConversationKey::new("100:8"),
            executor: ConversationKey::new(executor),
            instruction: format!("i-{id}"),
            author: json!({"kind": "session_request", "consultation": key}),
            state: "open".into(),
            epoch: String::new(),
        };
        let done = flag.with(|s| s.register_obligation(&o, 2));
        assert!(matches!(done, Some(Ok(()))), "{done:?}");
    }

    /// The ledger keeps the event of an obligation, and its receipt.
    fn recorded(flag: &Flag, obligation: &str, e: &ObligationEvent, receipt: &str) {
        let done = flag.with(|s| {
            s.emit(obligation, &e.event_id, e.kind, &e.body, Engine::Old, now())?;
            s.deliver(&e.event_id, Engine::New, receipt, now())
        });
        assert!(done.is_some_and(|r| r.is_ok()), "{e:?}");
    }

    fn pending_for_the_old_engine(flag: &Flag) -> Vec<Request> {
        flag.with(|s| s.requests(Some("pending"), None))
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    /// #1783 review, round 2: topic 7 «Beta» is the old engine's and topic
    /// 9 is titled "100:7". The key `100:7` reaches the old engine as its
    /// stable topic id `t7`, which it resolves only as topic 7 (never as
    /// the title of topic 9); a key of another chat, which it could only
    /// read as a title, is refused and told, never asked.
    #[test]
    fn an_explicit_key_keeps_its_meaning_on_the_old_engines_route() {
        let memory = || daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let ledger = flag();
        ledger.with(|s| {
            s.assign(&ConversationKey::new("100:8"), Engine::New, 1)?;
            s.register_conversation(&ConversationKey::new("100:7"), "Beta", 2)?;
            s.register_conversation(&ConversationKey::new("100:9"), "100:7", 3)
        });
        let (mut s, cid) = asking_to(memory(), "100:7");
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        let requests = pending_for_the_old_engine(&ledger);
        let [r] = &requests[..] else {
            panic!("not one request: {requests:?}");
        };
        assert_eq!(r.consultation, cid.as_str());
        assert_eq!(
            r.body["selector"].as_str(),
            Some("t7"),
            "the key reached the old engine as text it reads as a title"
        );
        assert!(ours(r, &s.core), "the published request is not recognized");

        // Another chat: not asked, told, settled.
        let other = flag();
        other.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let (mut s, _) = asking_to(memory(), "-200:7");
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &other));
        s.drain();
        assert_eq!(pending_for_the_old_engine(&other), Vec::new());
        assert!(matches!(
            s.obs().consultations[0].state,
            ConsultationState::Returned { .. }
        ));
        assert!(
            s.obs()
                .originals
                .iter()
                .any(|o| o.text.contains("Not asked: -200:7")),
            "not told"
        );
    }

    /// #1783 review, round 4: 100:8 consults -200:7, a conversation of the
    /// new engine; the ledger holds the request taken with its open
    /// obligation. A handover of -200:7 begins, and another publish pass
    /// runs: the admitted consultation keeps its route (it stays open, its
    /// obligation open, and it is never told it was not asked).
    #[test]
    fn an_admitted_consultation_keeps_its_route_through_a_handover() {
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let ledger = flag();
        let target = ConversationKey::new("-200:7");
        ledger.with(|s| {
            s.assign(&ConversationKey::new("100:8"), Engine::New, 1)?;
            s.register_conversation(&target, "Gamma", 2)?;
            s.assign(&target, Engine::New, 3)
        });
        let (mut s, cid) = asking_to(memory, "-200:7");
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        let open = |ledger: &Flag| {
            ledger
                .with(|s| s.obligations_in("open"))
                .and_then(Result::ok)
                .unwrap_or_default()
                .into_iter()
                .map(|o| o.executor)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            open(&ledger),
            std::slice::from_ref(&target),
            "not admitted directly"
        );
        let begun = ledger.with(|s| s.begin(&target, Engine::Old, 4, 60_000));
        assert!(matches!(begun, Some(Ok(_))), "no handover: {begun:?}");
        s.drain();
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        s.drain();
        assert_eq!(open(&ledger), [target], "the obligation did not stay open");
        let obs = s.obs();
        let c = obs.consultations.iter().find(|c| c.id == cid);
        assert!(
            c.is_some_and(|c| c.state == ConsultationState::Open),
            "the admitted consultation was closed: {c:?}"
        );
        assert!(
            !obs.originals.iter().any(|o| o.text.contains("Not asked")),
            "an admitted consultation was told it was not asked"
        );
    }

    /// #1783 review, round 4: 100:7 is a conversation of the new engine and
    /// 100:8 consults it as `100:007`. The key is canonicalized once, so the
    /// consultation is asked directly of 100:7, not handed to the old
    /// engine as `t7`.
    #[test]
    fn an_equivalent_numeric_key_is_asked_directly() {
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let ledger = flag();
        let target = ConversationKey::new("100:7");
        ledger.with(|s| {
            s.assign(&ConversationKey::new("100:8"), Engine::New, 1)?;
            s.register_conversation(&target, "Beta", 2)?;
            s.assign(&target, Engine::New, 3)
        });
        let (mut s, cid) = asking_to(memory, "100:007");
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        assert_eq!(
            pending_for_the_old_engine(&ledger),
            Vec::new(),
            "handed to the old engine"
        );
        let open = ledger
            .with(|s| s.obligations_in("open"))
            .and_then(Result::ok)
            .unwrap_or_default();
        let [o] = &open[..] else {
            panic!("not one obligation: {open:?}");
        };
        assert_eq!(o.executor, target);
        assert_eq!(o.author["consultation"].as_str(), Some(cid.as_str()));
    }

    /// #1783 review, round 2: the catalog cannot be read for a moment while
    /// the ledger can be written. Nothing is written for the consultation
    /// then (it is not handed to the old engine as if the target were
    /// absent); once the catalog reads again it goes directly to the new
    /// engine's conversation.
    #[test]
    fn an_unreadable_catalog_is_not_an_absence() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("flag.sqlite");
        let store = FlagStore::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let ledger = Flag(std::sync::Mutex::new(store));
        ledger.with(|s| {
            s.assign(&ConversationKey::new("100:8"), Engine::New, 1)?;
            s.register_conversation(&ConversationKey::new("100:9"), "Alpha", 2)?;
            s.assign(&ConversationKey::new("100:9"), Engine::New, 3)
        });
        let raw = rusqlite::Connection::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let rename = |from: &str, to: &str| {
            raw.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))
                .unwrap_or_else(|e| panic!("{e}"));
        };
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(memory);
        rename("conversations", "conversations_away");
        let (t, view) = (s.t(), s.obs());
        assert!(
            !publish(&mut s.core, t, &view, "100:8", &ledger),
            "a request still to be written"
        );
        let all = ledger
            .with(|s| s.requests(None, None))
            .and_then(Result::ok)
            .unwrap_or_default();
        assert_eq!(all, Vec::new(), "written while the catalog was unreadable");
        rename("conversations_away", "conversations");
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        assert_eq!(pending_for_the_old_engine(&ledger), Vec::new());
        let taken = ledger
            .with(|s| s.requests(Some("taken"), None))
            .and_then(Result::ok)
            .unwrap_or_default();
        assert_eq!(
            taken
                .iter()
                .map(|r| r.consultation.as_str())
                .collect::<Vec<_>>(),
            [cid.as_str()],
            "not asked directly"
        );
    }

    /// #1783 review: a consultation asked directly carries its chain to the
    /// receiver: its depth and whether it is an arbiter's.
    #[test]
    fn a_direct_request_carries_the_consultation_chain() {
        let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (s, _) = asking(store);
        let view = s.obs();
        let mut c = view.consultations[0].clone();
        let to = ConversationKey::new("100:9");
        let (o, _) = direct_obligation(&c, &request_of(&c, &s.core), &to);
        assert_eq!(
            (o.author["depth"].clone(), o.author["arbiter"].clone()),
            (json!(0), json!(false))
        );
        c.depth = 3;
        c.scope = ConsultScope::Arbiter;
        let (o, _) = direct_obligation(&c, &request_of(&c, &s.core), &to);
        assert_eq!(
            (o.author["depth"].clone(), o.author["arbiter"].clone()),
            (json!(3), json!(true))
        );
        // Asked on a stranger's words: the receiver knows.
        assert_eq!(
            o.author["words"],
            json!(c.original.as_ref().map(|_| "person"))
        );
        c.original = None;
        c.effective_author = Author::Human {
            id: daimon_core::ids::HumanId::new("200"),
        };
        let (o, _) = direct_obligation(&c, &request_of(&c, &s.core), &to);
        assert_eq!(o.author["words"], "another");
    }

    /// A progress and an answer that does not say it is the end reach whoever
    /// asked and leave the consultation open; a completed one closes it, once
    /// also when its event is delivered again; what comes after it, even with
    /// the same text, is a session result; a withdrawn request's answer is
    /// never read.
    #[test]
    fn only_a_completed_answer_closes_the_consultation() {
        let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(store);
        let view = s.obs();
        let held = [request_of(&view.consultations[0], &s.core)];
        let take = |s: &mut sim::Sim, e: &ObligationEvent, revoked: Option<&str>| {
            let t = s.t();
            let r = receive_event(&mut s.core, t, e, revoked, Some(&held));
            let r = r.unwrap_or_else(|e| panic!("{e}"));
            s.drain();
            (r, s.obs().consultations[0].state.clone())
        };
        let (_, state) = take(&mut s, &answer(&cid, 1, EventKind::Progress, "half"), None);
        assert_eq!(state, ConsultationState::Open);
        let unsure = answer(&cid, 6, EventKind::FinalUnconfirmed, "tests run");
        let (given, state) = take(&mut s, &unsure, None);
        assert_eq!(state, ConsultationState::Open);
        let view = s.obs();
        let c = &view.consultations[0];
        assert_eq!(c.stand(), CommissionState::Answered);
        assert_eq!(
            c.last_return().map(daimon_core::ids::OriginalId::as_str),
            Some(given.as_str())
        );
        let last = answer(&cid, 2, EventKind::Completed, "whole");
        let (first, state) = take(&mut s, &last, None);
        assert_eq!(
            state,
            ConsultationState::Returned {
                original: daimon_core::ids::OriginalId::new(&first)
            }
        );
        assert_eq!(take(&mut s, &last, None).0, first);
        // Another event with the very same text is another result.
        let later = answer(&cid, 3, EventKind::Completed, "whole");
        let (result, _) = take(&mut s, &later, None);
        assert_ne!(result, first);
        let view = s.obs();
        let o = view.originals.iter().find(|o| o.id.as_str() == result);
        let o = o.unwrap_or_else(|| panic!("no session result"));
        assert!(matches!(&o.author, Author::Module { name } if name.starts_with("session_result")));
        let withdrawn = answer(&cid, 4, EventKind::Completed, "too late");
        for why in ["request withdrawn", "request refused"] {
            let (receipt, _) = take(&mut s, &withdrawn, Some(why));
            assert_eq!(receipt, format!("suppressed:{why}"));
        }
        // An answer to another request under the same key is not read.
        let mut other = held[0].clone();
        other.body["text"] = json!("another question");
        let t = s.t();
        let foreign = answer(&cid, 5, EventKind::Completed, "not for you");
        let r = receive_event(&mut s.core, t, &foreign, None, Some(&[other]));
        assert_eq!(r.ok().as_deref(), Some("suppressed:another request"));
    }

    fn state_of(e: &ObligationEvent) -> CommissionState {
        said(e)
    }

    /// The report of a turn travels with its answer, as one event of a kind
    /// both engines know; the answers of an earlier release have none.
    #[test]
    fn a_report_travels_with_its_answer() {
        use daimon_core::contract::{AdapterEvent, ControllerOp};
        for (state, kind, stands) in [
            (
                ReportState::Done,
                EventKind::Completed,
                CommissionState::Done,
            ),
            (
                ReportState::Declined,
                EventKind::Completed,
                CommissionState::Declined,
            ),
            (
                ReportState::Progress,
                EventKind::Progress,
                CommissionState::Progress,
            ),
            (
                ReportState::Blocked,
                EventKind::Progress,
                CommissionState::Blocked,
            ),
        ] {
            let mut s = sim::Sim::new();
            let sid = s.conversation("100:8", "h");
            s.request_from("100:8", "is it ready?", asks("100:7", "r1"));
            let report = |s: &mut sim::Sim, turn, text: &str| {
                let op = ControllerOp::Report {
                    commission: "r1".into(),
                    state,
                    text: text.into(),
                };
                let call = daimon_core::ids::RequestId::new("k");
                s.event(&sid, AdapterEvent::ControllerCall { call, turn, op });
            };
            let (turn, _) = s.start(&sid);
            report(&mut s, Some(turn.clone()), "as I say");
            let flag = flag();
            assert!(emit_answers(&s.obs(), &flag));
            assert_eq!(events(&flag).len(), 0, "it waits for its answer");
            s.complete(&sid, &turn, "Look.");
            for _ in 0..2 {
                assert!(emit_answers(&s.obs(), &flag));
            }
            let [e] = &events(&flag)[..] else {
                panic!("not one event for {state:?}");
            };
            assert_eq!((e.kind, state_of(e)), (kind, stands));
            let line = format!("Look.\n\n[report: {}] as I say", stands.as_str());
            assert_eq!(e.body["text"].as_str(), Some(line.as_str()));
            // One made outside any turn is an event of its own.
            if !stands.closes() {
                report(&mut s, None, "again");
                assert!(emit_answers(&s.obs(), &flag));
                assert_eq!(events(&flag).len(), 2, "{state:?}");
                assert_eq!(state_of(&events(&flag)[1]), stands);
            }
        }
        let plain = answer(
            &ConsultationId::new("c1"),
            1,
            EventKind::FinalUnconfirmed,
            "x",
        );
        assert_eq!(state_of(&plain), CommissionState::Answered);
    }

    /// What answers a reminder of the core goes to whoever asked, as another
    /// event of the same obligation.
    #[test]
    fn an_answer_to_a_reminder_is_the_requests() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        s.request_from("100:8", "is it ready?", asks("100:7", "r1"));
        s.serve(&sid, "later");
        s.advance(sim::config().consultation_deadline_ms + 1);
        s.serve(&sid, "yes");
        let flag = flag();
        assert!(emit_answers(&s.obs(), &flag));
        let got: Vec<_> = events(&flag)
            .into_iter()
            .map(|e| {
                (
                    e.obligation.id,
                    e.obligation.instruction,
                    e.body["text"].clone(),
                )
            })
            .collect();
        let one = |text: &str| ("r1".to_string(), "i1".to_string(), json!(text));
        assert_eq!(got, [one("later"), one("yes")]);
    }

    /// An executor of the old engine, which keeps no commissions: its answer
    /// without a declaration leaves the consultation open, the check date asks
    /// it once more under a key of its own, and its completed answer closes
    /// the one consultation. Closing it withdraws what nobody took.
    #[test]
    fn an_old_engine_executor_is_asked_again_at_the_check_date() {
        let ledger = flag();
        ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(memory);
        let pass = |s: &mut sim::Sim| {
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            assert!(close_asked(&s.core, "100:8", &ledger));
            s.drain();
            let pending = pending_for_the_old_engine(&ledger);
            pending
                .into_iter()
                .map(|r| r.consultation)
                .collect::<Vec<_>>()
        };
        assert_eq!(pass(&mut s), [cid.as_str()]);
        taken_by(&ledger, &cid, "100:9");
        let take = |s: &mut sim::Sim, key: &str, n: u32, kind, text: &str| {
            let held = ledger
                .with(|f| f.requests(None, Some((&ConversationKey::new("100:8"), key))))
                .and_then(Result::ok)
                .unwrap_or_default();
            let e = answer(&ConsultationId::new(key), n, kind, text);
            let t = s.t();
            let r = receive_event(&mut s.core, t, &e, None, Some(&held));
            s.drain();
            let r = r.unwrap_or_else(|e| panic!("{e}"));
            recorded(&ledger, "o1", &e, &r);
            r
        };
        take(
            &mut s,
            cid.as_str(),
            1,
            EventKind::FinalUnconfirmed,
            "Not yet, tests run.",
        );
        assert_eq!(
            pass(&mut s),
            Vec::<String>::new(),
            "nothing is asked before the check date"
        );
        // The title it was asked by is another conversation's now.
        let renamed = ledger
            .with(|s| s.register_conversation(&ConversationKey::new("100:10"), "Alpha", 2))
            .is_some_and(|r| r.is_ok());
        assert!(renamed);
        s.advance(sim::config().consultation_deadline_ms + 20);
        let again = format!("{cid}~1");
        assert_eq!(pass(&mut s), std::slice::from_ref(&again));
        assert_eq!(pass(&mut s).len(), 1, "once for each check");
        let asked = pending_for_the_old_engine(&ledger).remove(0);
        assert_eq!(asked.body["selector"], "t9", "whoever took the question");
        let r = take(&mut s, &again, 2, EventKind::Completed, "All pass.");
        assert!(!r.starts_with("suppressed"), "{r}");
        let c = s.obs().consultations.remove(0);
        assert_eq!((c.id.clone(), c.stand()), (cid, CommissionState::Done));
        assert_eq!(
            pass(&mut s),
            Vec::<String>::new(),
            "nothing is left to take"
        );
    }

    /// One question to the old engine, the events it gives, each with whether it
    /// is a notice of the Gateway, and `checks` check dates: the reminders sent.
    fn reminded(events: &[(EventKind, &str, bool)], checks: u32) -> (Vec<String>, Consultation) {
        let ledger = flag();
        ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(memory);
        let pass = |s: &mut sim::Sim| {
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            s.drain();
        };
        pass(&mut s);
        taken_by(&ledger, &cid, "100:9");
        for (n, (kind, text, notice)) in (1..).zip(events) {
            let mut e = answer(&cid, n, *kind, text);
            e.body["notice"] = json!(notice);
            let t = s.t();
            let r = receive_event(&mut s.core, t, &e, None, None);
            s.drain();
            recorded(&ledger, "o1", &e, &r.unwrap_or_else(|e| panic!("{e}")));
        }
        for n in 0..checks {
            s.advance((sim::config().consultation_deadline_ms << n) + 20);
            pass(&mut s);
        }
        let sent = pending_for_the_old_engine(&ledger);
        let sent = sent.into_iter().map(|r| r.consultation);
        let sent = sent.filter_map(|k| Some(k.split_once('~')?.1.to_string()));
        (sent.collect(), s.obs().consultations.remove(0))
    }

    /// The old Gateway says that it still holds the request, or an answer it
    /// could not hand over: that is no answer, alone or after one, and nothing
    /// is asked again. The asker reads it, and the commission stands as it did.
    #[test]
    fn a_notice_that_a_request_waits_asks_nothing_again() {
        let notice = (EventKind::Progress, "[Gateway] The request waits.", true);
        let half = (EventKind::Progress, "Half of it.", false);
        let (sent, c) = reminded(&[notice], 1);
        assert_eq!((sent, c.stand()), (vec![], CommissionState::Asked));
        let (sent, c) = reminded(&[half, notice], 1);
        assert_eq!((sent, c.stand()), (vec![], CommissionState::Progress));
        let (sent, _) = reminded(&[notice, half], 1);
        assert_eq!(sent, ["1"], "a real answer after it is one");
    }

    /// Two events of one question answer that question, and not the reminder
    /// sent after them: another waits for the answer to the first.
    #[test]
    fn a_reminder_nobody_answered_is_not_followed_by_another() {
        let events = [
            (EventKind::Progress, "Half of it.", false),
            (EventKind::FinalUnconfirmed, "Not yet, tests run.", false),
        ];
        for checks in [1, 2] {
            assert_eq!(reminded(&events, checks).0, ["1"], "{checks} checks");
        }
    }

    /// What happens to a commission of the old engine.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Op {
        /// Its check date comes (a day passes, once it has none).
        Due,
        /// The last question asked is answered, without closing it.
        Answer,
        /// The old Gateway says that the last question still waits there.
        Notice,
        /// Its executor says that it is blocked.
        Blocked,
    }

    /// The commission through `ops`, its asker reading all it is told: the
    /// reminders sent after each one, and the commission at the end.
    fn through(ops: &[Op], limit: u32) -> (Vec<Vec<u32>>, Consultation) {
        let ledger = flag();
        ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let config = daimon_core::CoreConfig {
            commission_checks: limit,
            ..sim::config()
        };
        let (mut s, cid) = asking_with(memory, "Alpha", config);
        let sid = s.obs().conversations[0].session.clone();
        let sid = sid.unwrap_or_else(|| panic!("no session"));
        let mut turn = Some(s.obs().turns[0].id.clone());
        let mut pass = |s: &mut sim::Sim| -> Vec<u32> {
            // The asker reads what came, so that no check is put off for it.
            loop {
                let prepare = |(_, r): &(_, daimon_core::contract::Request)| {
                    matches!(r, daimon_core::contract::Request::Prepare { .. })
                };
                let next = turn.take();
                let Some(t) = next.or_else(|| s.sent.iter().any(prepare).then(|| s.start(&sid).0))
                else {
                    break;
                };
                s.complete(&sid, &t, "read");
            }
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            s.drain();
            for r in pending_for_the_old_engine(&ledger) {
                let n = asked_as(&r.consultation).1;
                taken_as(&ledger, &r.consultation, &format!("o{n}"), "100:9");
            }
            let all = ledger.with(|s| s.requests(None, None));
            let all = all.and_then(Result::ok).unwrap_or_default();
            let mut sent: Vec<u32> = all.iter().map(|r| asked_as(&r.consultation).1).collect();
            sent.sort_unstable();
            sent.retain(|n| *n > 0);
            sent
        };
        let mut sent = pass(&mut s);
        let mut seen = Vec::new();
        for (i, op) in (1..).zip(ops) {
            if *op == Op::Due {
                let c = s.obs().consultations.remove(0);
                let day = 24 * 60 * 60 * 1000;
                let left = c.deadline.0.checked_sub(s.now).unwrap_or(day);
                s.advance(left + 20);
            } else {
                let last = sent.last().copied().unwrap_or(0);
                let key = if last == 0 {
                    cid.0.clone()
                } else {
                    format!("{cid}~{last}")
                };
                let kind = match op {
                    Op::Answer => EventKind::FinalUnconfirmed,
                    _ => EventKind::Progress,
                };
                let mut e = answer(&ConsultationId::new(key), i, kind, &format!("event {i}"));
                e.event_id = format!("{cid}:event:{i}");
                match op {
                    Op::Notice => e.body["notice"] = json!(true),
                    Op::Blocked => e.body["report"] = json!({"state": "blocked"}),
                    _ => {}
                }
                let t = s.t();
                let r = receive_event(&mut s.core, t, &e, None, None);
                s.drain();
                let r = r.unwrap_or_else(|e| panic!("{e}"));
                recorded(&ledger, &format!("o{last}"), &e, &r);
                let view = s.obs();
                let told = view.originals.iter().any(|o| o.id.as_str() == r);
                assert!(told, "{ops:?}: {op:?} was not told to the asker");
            }
            sent = pass(&mut s);
            assert_eq!(sent, pass(&mut s), "{ops:?}: another pass asks nothing");
            seen.push(sent.clone());
        }
        (seen, s.obs().consultations.remove(0))
    }

    /// The reminders after a sequence, one digit each, and where it stands.
    fn at_the_end(ops: &[Op], limit: u32) -> (Vec<u32>, CommissionState) {
        let (mut seen, c) = through(ops, limit);
        (seen.pop().unwrap_or_default(), c.stand())
    }

    /// Review of #1887, round 3: a check date that found the answer still
    /// awaited is spent, and a late answer asks nothing by itself, neither
    /// before the next date nor past the limit, where the commission stands as
    /// the answer says until one more date blocks it again.
    #[test]
    fn a_late_answer_asks_nothing_by_itself() {
        use CommissionState as Is;
        use Op::{Answer, Due};
        let cases: [(&[Op], &[u32], Is); 6] = [
            (&[Due, Answer], &[], Is::Answered),
            (&[Due, Answer, Due], &[2], Is::Answered),
            (&[Answer, Due, Due, Answer], &[1], Is::Answered),
            (
                &[Answer, Due, Answer, Due, Answer, Due, Due],
                &[1, 2, 3],
                Is::Blocked,
            ),
            (
                &[Answer, Due, Answer, Due, Answer, Due, Due, Answer],
                &[1, 2, 3],
                Is::Answered,
            ),
            (
                &[Answer, Due, Answer, Due, Answer, Due, Due, Answer, Due],
                &[1, 2, 3],
                Is::Blocked,
            ),
        ];
        let limit = sim::config().commission_checks;
        let wrong: Vec<_> = cases
            .iter()
            .map(|(ops, sent, stands)| (ops, at_the_end(ops, limit), (sent.to_vec(), *stands)))
            .filter(|(_, got, expected)| got != expected)
            .collect();
        assert!(wrong.is_empty(), "(sequence, got, expected): {wrong:#?}");
    }

    /// Every sequence of five: a reminder goes out only at a check date, one at
    /// most for each, only where the last question had its answer, and never
    /// more than the limit allows.
    #[test]
    fn a_reminder_belongs_to_one_check_date() {
        const LIMIT: u32 = 3;
        const OPS: [Op; 4] = [Op::Due, Op::Answer, Op::Notice, Op::Blocked];
        for n in 0..OPS.len().pow(5) {
            let ops: Vec<Op> = (0..5)
                .map(|i| OPS[n / OPS.len().pow(i) % OPS.len()])
                .collect();
            let (seen, _) = through(&ops, LIMIT);
            let (mut expected, mut dates) = (Vec::new(), 0);
            let (mut answered, mut blocked) = (false, false);
            for (i, op) in ops.iter().enumerate() {
                match op {
                    Op::Answer => (answered, blocked) = (true, false),
                    Op::Notice => answered = false,
                    Op::Blocked => (answered, blocked) = (true, true),
                    // Nobody checks a blocked one.
                    Op::Due if blocked => {}
                    Op::Due => {
                        dates += 1;
                        blocked = dates >= LIMIT;
                        if answered && !blocked {
                            expected.push(dates);
                            answered = false;
                        }
                    }
                }
                assert_eq!(seen[i], expected, "after {} of {ops:?}", i + 1);
            }
            assert!(expected.len() < LIMIT as usize, "{ops:?}");
        }
    }

    /// Nobody took the question by a key of this chat: nobody is reminded.
    #[test]
    fn a_reminder_without_a_known_executor_is_not_sent() {
        for executor in [None, Some("200:9")] {
            let ledger = flag();
            ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
            let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let (mut s, cid) = asking(memory);
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            if let Some(key) = executor {
                taken_by(&ledger, &cid, key);
            }
            let e = answer(&cid, 1, EventKind::FinalUnconfirmed, "Not yet.");
            let t = s.t();
            let r = receive_event(&mut s.core, t, &e, None, None);
            if executor.is_some() {
                recorded(&ledger, "o1", &e, &r.unwrap_or_else(|e| panic!("{e}")));
            }
            s.advance(sim::config().consultation_deadline_ms + 20);
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            let asked = pending_for_the_old_engine(&ledger);
            assert!(asked.iter().all(|r| r.consultation == cid.0), "{asked:?}");
        }
    }

    /// The key of a consultation holds another request: this one is refused,
    /// and closing it leaves the other one as it was.
    #[test]
    fn a_refused_consultation_does_not_withdraw_the_request_that_holds_its_key() {
        let ledger = flag();
        ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(memory);
        let other = Request {
            requester: ConversationKey::new("100:8"),
            consultation: cid.0.clone(),
            body: json!({"selector": "Beta", "text": "another question", "parent": null, "private": false}),
            reason: None,
        };
        assert!(matches!(ledger.with(|f| f.request(&other, 1)), Some(Ok(_))));
        for _ in 0..2 {
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            assert!(close_asked(&s.core, "100:8", &ledger));
            s.drain();
        }
        let c = s.obs().consultations.remove(0);
        assert_eq!(c.stand(), CommissionState::Declined);
        let held = pending_for_the_old_engine(&ledger);
        assert_eq!(held.len(), 1, "still asked");
        assert_eq!(held[0].body, other.body);
    }

    /// Back on an earlier release, its rule, which knows no report, finds the
    /// event of every answer under the id it computes: nothing is given twice.
    #[test]
    fn an_answer_with_a_report_keeps_its_id_for_an_earlier_release() {
        use daimon_core::contract::{AdapterEvent, ControllerOp};
        let declared = "ok\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"r1\"],\"completed\":[\"r1\"]}</daimon-result>";
        for state in [
            ReportState::Done,
            ReportState::Declined,
            ReportState::Progress,
            ReportState::Blocked,
        ] {
            for text in ["Look.", declared] {
                let mut s = sim::Sim::new();
                let sid = s.conversation("100:8", "h");
                let asked = s.request_from("100:8", "is it ready?", asks("100:7", "r1"));
                let (turn, _) = s.start(&sid);
                let op = ControllerOp::Report {
                    commission: "r1".into(),
                    state,
                    text: "as I say".into(),
                };
                let call = daimon_core::ids::RequestId::new("k");
                let turn_of = Some(turn.clone());
                s.event(
                    &sid,
                    AdapterEvent::ControllerCall {
                        call,
                        turn: turn_of,
                        op,
                    },
                );
                s.complete(&sid, &turn, text);
                let flag = flag();
                assert!(emit_answers(&s.obs(), &flag));
                let before = events(&flag).len();
                for a in s.obs().logical_answers(&asked) {
                    let Some((kind, suffix, body)) = event(&a, &[], "r1", "i1", &asked.0) else {
                        panic!("nothing by the earlier rule");
                    };
                    let id = format!("r1:{suffix}");
                    let again = flag.with(|f| f.emit("r1", &id, kind, &body, Engine::New, 9));
                    assert!(
                        matches!(again, Some(Err(FlagError::ObligationConflict(_)))),
                        "{state:?} {text}: {again:?}"
                    );
                }
                assert_eq!(events(&flag).len(), before);
            }
        }
    }

    #[test]
    fn a_consultation_closed_by_its_owner_is_closed_in_the_ledger() {
        let ledger = flag();
        ledger.with(|s| {
            s.assign(&ConversationKey::new("100:8"), Engine::New, 1)?;
            s.register_conversation(&ConversationKey::new("100:9"), "Alpha", 2)?;
            s.assign(&ConversationKey::new("100:9"), Engine::New, 3)
        });
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(memory);
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        let states = || {
            ["open", "returned"].map(|state| {
                ledger
                    .with(|s| s.obligations_in(state))
                    .and_then(Result::ok)
                    .map_or(0, |o| o.len())
            })
        };
        assert!(close_asked(&s.core, "100:8", &ledger));
        assert_eq!(states(), [1, 0]);
        let sid = s.obs().conversations[0].session.clone();
        let sid = sid.unwrap_or_else(|| panic!("no session"));
        let op = daimon_core::contract::ControllerOp::Report {
            commission: cid.0.clone(),
            state: ReportState::Done,
            text: "enough".into(),
        };
        let call = daimon_core::ids::RequestId::new("k2");
        let turn = None;
        s.event(
            &sid,
            daimon_core::contract::AdapterEvent::ControllerCall { call, turn, op },
        );
        assert!(close_asked(&s.core, "100:8", &ledger));
        assert_eq!(states(), [0, 1]);
    }

    /// What its asker withdraws is withdrawn in the ledger, whatever it was
    /// there: not taken yet, open, answered without a confirmation (also by a
    /// release where any answer closed the consultation), or closed before by
    /// the asker's own word. An answer that comes later is suppressed, also
    /// before the ledger was told. Other requests stay as they were.
    #[test]
    fn a_consultation_its_asker_withdraws_is_withdrawn_in_the_ledger() {
        for shape in ["pending", "open", "answered", "closed"] {
            let ledger = flag();
            ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
            let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let (mut s, cid) = asking(memory);
            let (t, view) = (s.t(), s.obs());
            assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
            taken_as(&ledger, "c-other", "o2", "100:7");
            if shape != "pending" {
                taken_by(&ledger, &cid, "100:7");
            }
            if shape == "answered" {
                let e = answer(&cid, 1, EventKind::FinalUnconfirmed, "maybe");
                let t = s.t();
                let given = receive_event(&mut s.core, t, &e, None, None);
                let receipt = given.unwrap_or_else(|e| panic!("{e}"));
                recorded(&ledger, "o1", &e, &receipt);
            }
            if shape == "closed" {
                reports(&mut s, &cid, ReportState::Done, "k2");
                assert!(close_asked(&s.core, "100:8", &ledger));
            }
            reports(&mut s, &cid, ReportState::Declined, "k3");
            // It comes before the ledger was told.
            let late = answer(&cid, 9, EventKind::Completed, "too late");
            let t = s.t();
            let receipt = receive_event(&mut s.core, t, &late, None, None);
            assert_eq!(
                receipt.unwrap_or_default(),
                "suppressed:request withdrawn",
                "{shape}"
            );
            for _ in 0..2 {
                assert!(close_asked(&s.core, "100:8", &ledger));
            }
            let requests = |state| {
                ledger
                    .with(|s| s.requests(Some(state), None))
                    .and_then(Result::ok)
                    .map_or(0, |r| r.len())
            };
            assert_eq!(requests("withdrawn"), 1, "{shape}");
            if shape != "pending" {
                let why = ledger.with(|s| s.revoked("o1")).and_then(Result::ok);
                assert_eq!(why.flatten().as_deref(), Some("request withdrawn"));
            }
            let other = ledger.with(|s| s.revoked("o2")).and_then(Result::ok);
            assert_eq!(other.flatten(), None, "another request stays");
        }
    }

    fn reports(s: &mut sim::Sim, cid: &ConsultationId, state: ReportState, key: &str) {
        let sid = s.obs().conversations[0].session.clone();
        let sid = sid.unwrap_or_else(|| panic!("no session"));
        let op = daimon_core::contract::ControllerOp::Report {
            commission: cid.0.clone(),
            state,
            text: String::new(),
        };
        let call = daimon_core::ids::RequestId::new(key);
        let turn = None;
        s.event(
            &sid,
            daimon_core::contract::AdapterEvent::ControllerCall { call, turn, op },
        );
    }

    /// A consultation closed with `declined` before a withdrawal existed was
    /// only closed, and the update makes nothing else of it: the ledger keeps
    /// it returned and a late answer is still read. Said again, it is
    /// withdrawn.
    #[test]
    fn a_consultation_declined_before_the_update_stays_only_closed() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("core.sqlite");
        let store = daimon_core::Store::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let ledger = flag();
        ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let (mut s, cid) = asking(store);
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        taken_by(&ledger, &cid, "100:7");
        reports(&mut s, &cid, ReportState::Declined, "k2");
        let now = s.now;
        drop(s);
        // As the release before wrote it.
        let db = rusqlite::Connection::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let earlier = "UPDATE docs SET body = json_remove(body, '$.withdrawn')
            WHERE kind = 'consultation' AND json_extract(body, '$.withdrawn')";
        assert_eq!(db.execute(earlier, []).ok(), Some(1));
        drop(db);

        let mut s = sim::Sim::reopen(&path, sim::config(), sim::caps(), now);
        assert!(close_asked(&s.core, "100:8", &ledger));
        let revoked = |ledger: &Flag| {
            let why = ledger.with(|s| s.revoked("o1")).and_then(Result::ok);
            why.unwrap_or_else(|| panic!("no obligation"))
        };
        assert_eq!(revoked(&ledger), None, "withdrawn by the update");
        let late = answer(&cid, 9, EventKind::Completed, "late");
        let t = s.t();
        let receipt = receive_event(&mut s.core, t, &late, None, None).unwrap_or_default();
        assert!(!receipt.starts_with("suppressed:"), "{receipt}");

        let sid = s.obs().conversations[0].session.clone();
        s.boot(&sid.unwrap_or_else(|| panic!("no session")));
        reports(&mut s, &cid, ReportState::Declined, "k3");
        assert!(close_asked(&s.core, "100:8", &ledger));
        assert_eq!(revoked(&ledger).as_deref(), Some("request withdrawn"));
    }

    /// An event is received by the ids it names: whatever it is, the whole
    /// history is not read for it.
    #[test]
    fn an_event_is_received_without_reading_the_whole_history() {
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let ledger = flag();
        ledger.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
        let (mut s, cid) = asking(memory);
        let (t, view) = (s.t(), s.obs());
        assert!(publish(&mut s.core, t, &view, "100:8", &ledger));
        let held = ledger.with(|s| s.requests(None, None));
        let held = held.and_then(Result::ok).unwrap_or_default();
        let before = s.core.stats().observe_calls;
        // An answer, the same one again, one after a withdrawal, and one that
        // no consultation waits for.
        for (n, withdrawn) in [(1, false), (1, false), (2, true)] {
            if withdrawn {
                let at = s.core.stats().observe_calls;
                reports(&mut s, &cid, ReportState::Declined, "k2");
                // The test's own look for the session.
                assert_eq!(s.core.stats().observe_calls, at + 1);
            }
            let e = answer(&cid, n, EventKind::FinalUnconfirmed, "maybe");
            let t = s.t();
            let got = receive_event(&mut s.core, t, &e, None, Some(&held)).unwrap_or_default();
            assert_eq!(got.starts_with("suppressed:"), withdrawn, "{got}");
        }
        let mut other = answer(&cid, 3, EventKind::Completed, "news");
        other.obligation.author = json!({"kind": "session_request"});
        let t = s.t();
        let got = receive_event(&mut s.core, t, &other, None, None);
        assert!(got.is_ok(), "{got:?}");
        assert_eq!(s.core.stats().observe_calls, before + 1);
    }

    /// What it is told of a request it had made to itself is answered where the
    /// person reads; of one it had made to another conversation, as always.
    #[test]
    fn what_it_is_told_of_its_own_request_is_answered_in_the_topic() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("core.sqlite");
        let store = daimon_core::Store::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(store);
        let mut told = |n: u32, executor: &str| {
            let mut e = answer(&cid, n, EventKind::FinalUnconfirmed, "it was cut");
            e.obligation.author = json!({"kind": "session_request"});
            e.obligation.executor = ConversationKey::new(executor);
            let t = s.t();
            let id = receive_event(&mut s.core, t, &e, None, None);
            id.unwrap_or_else(|e| panic!("{e}"))
        };
        let ids = [told(1, "100:8"), told(2, "100:9")];
        drop(s);
        let db = rusqlite::Connection::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let [own, other] = ids.map(|id| {
            let body = "SELECT body FROM docs WHERE kind = 'original' AND id = ?1";
            let body: String = db
                .query_row(body, [id], |r| r.get(0))
                .unwrap_or_else(|e| panic!("{e}"));
            let o: daimon_core::model::Original =
                serde_json::from_str(&body).unwrap_or_else(|e| panic!("{e}"));
            assert!(!o.author.is_human());
            o.return_address
        });
        assert_eq!(
            (own.surface, own.conversation.as_str()),
            (Surface::Telegram, "100:8")
        );
        assert_eq!(other.surface, Surface::Internal);
    }

    /// So is one that a project's conversation withdraws: the others know it
    /// as asked by the one it belongs to.
    #[test]
    fn what_a_projects_conversation_withdrew_is_not_answered() {
        use daimon_core::contract::{AdapterEvent, ControllerOp};
        let config = daimon_core::CoreConfig {
            outside_consult: true,
            projects: Some(std::sync::Arc::new(Alpha(std::sync::Mutex::new((
                0, false,
            ))))),
            project_conversations: 2,
            ..sim::config()
        };
        let memory = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let mut s = sim::Sim::with(config, memory, sim::caps());
        s.conversation("100:8", "h");
        let about = internal("100:8", "Asker", "judge it".into(), "i:1".into());
        let about = Incoming {
            author: asks("100:7", "r1"),
            ..about
        };
        let t = s.t();
        let asked = s.core.receive_about(t, about, Some("alpha".into()));
        asked.unwrap_or_else(|e| panic!("{e}"));
        s.drain();
        let projects = s.core.projects();
        let child = projects.into_iter().find_map(|p| p.session);
        let child = child.unwrap_or_else(|| panic!("no conversation of the project"));
        s.boot(&child);
        let (turn, _) = s.start(&child);
        let ask = ControllerOp::Consult {
            to: sim::c("Alpha"),
            question: "what do you know?".into(),
            scope: daimon_core::model::ConsultScope::Conversation,
            visibility: Visibility::Shared,
            project: None,
        };
        let call = |s: &mut sim::Sim, key: &str, op| {
            let call = daimon_core::ids::RequestId::new(key);
            let turn = Some(turn.clone());
            s.event(&child, AdapterEvent::ControllerCall { call, turn, op });
        };
        call(&mut s, "k1", ask);
        let cid = s.obs().consultations.remove(0).id;
        let withdraw = ControllerOp::Report {
            commission: cid.0.clone(),
            state: ReportState::Declined,
            text: String::new(),
        };
        call(&mut s, "k2", withdraw);
        let late = answer(&cid, 9, EventKind::Completed, "too late");
        let t = s.t();
        let receipt = receive_event(&mut s.core, t, &late, None, None);
        assert_eq!(receipt.unwrap_or_default(), "suppressed:request withdrawn");
    }

    /// A committed consultation is published once, as one request; another
    /// request under its key refuses it; a revoked one is never published. A
    /// refusal follows the answer rule: the return of an open consultation,
    /// the same receipt when delivered again (a lost ledger acknowledgement).
    #[test]
    fn a_consultation_is_published_once_and_a_refusal_is_received_by_the_answer_rule() {
        let memory = || daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let publishes = |s: &mut sim::Sim, flag: &Flag| {
            let (t, view) = (s.t(), s.obs());
            let all = publish(&mut s.core, t, &view, "100:8", flag);
            s.drain();
            all
        };
        let pending = |flag: &Flag| {
            flag.with(|s| s.requests(Some("pending"), None))
                .and_then(Result::ok)
        };
        let flag = || {
            let f = flag();
            f.with(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
            f
        };
        let ledger = flag();
        let (mut s, cid) = asking(memory());
        assert!(publishes(&mut s, &ledger) && publishes(&mut s, &ledger));
        let requests = pending(&ledger).unwrap_or_default();
        let [r] = &requests[..] else {
            panic!("not one request: {requests:?}");
        };
        assert_eq!(r.consultation, cid.as_str());
        assert_eq!(
            (r.body["selector"].as_str(), r.body["private"].as_bool()),
            (Some("Alpha"), Some(true))
        );
        // Another core's consultation under the same key.
        let (mut other, same) = asking(memory());
        assert_eq!(same, cid);
        let mut planted = r.clone();
        planted.body["text"] = json!("something else");
        let conflicting = flag();
        conflicting.with(|s| s.request(&planted, 1));
        assert!(publishes(&mut other, &conflicting));
        assert!(matches!(
            other.obs().consultations[0].state,
            ConsultationState::Returned { .. }
        ));
        assert_eq!(
            pending(&conflicting).map(|p| p[0].body["text"].clone()),
            Some(json!("something else"))
        );
        // Its refusal is not this consultation's, and stays as it is.
        let (mut third, _) = asking(memory());
        conflicting.with(|s| s.settle_request(&planted, true, "no such topic"));
        let t = third.t();
        refusals(&mut third.core, t, "100:8", &conflicting);
        assert_eq!(third.obs().consultations[0].state, ConsultationState::Open);
        let still = conflicting
            .with(|s| s.requests(Some("refused"), None))
            .and_then(Result::ok);
        assert_eq!(still.map(|r| r.len()), Some(1));
        // Revoked by a Stop before it was published.
        let (mut stopped, _) = asking(memory());
        let t = stopped.t();
        stopped
            .core
            .stop(t, &sim::c("100:8"), &sim::human())
            .unwrap_or_else(|e| panic!("{e}"));
        let fresh = flag();
        assert!(publishes(&mut stopped, &fresh));
        assert_eq!(pending(&fresh).map(|p| p.len()), Some(0));
        // A refusal closes it, also after its check date.
        let refused = |s: &mut sim::Sim, flag: &Flag| {
            flag.with(|f| f.settle_request(r, true, "no such topic"));
            let t = s.t();
            refusals(&mut s.core, t, "100:8", flag);
            s.drain();
            let told = "The Gateway refused the request to Alpha: no such topic";
            let view = s.obs();
            (
                view.consultations[0].state.clone(),
                view.originals.iter().filter(|o| o.text == told).count(),
            )
        };
        // An alert may have any id, also the one that the refusal gets.
        let alert = |s: &mut sim::Sim| {
            let (id, t) = (format!("refused:{cid}"), s.t());
            let alert = internal("100:8", "alerts", "the disk is full".into(), id);
            let given = s.core.receive(t, alert).map(|r| r.duplicate);
            s.drain();
            given.unwrap_or_else(|e| panic!("{e}"))
        };
        assert!(!alert(&mut s));
        let (state, n) = refused(&mut s, &ledger);
        assert!(
            matches!(state, ConsultationState::Returned { .. }) && n == 1,
            "{state:?} {n}"
        );
        let (mut late, _) = asking(memory());
        late.advance(sim::config().consultation_deadline_ms + 1);
        let held = flag();
        held.with(|f| f.request(r, 1));
        let (state, n) = refused(&mut late, &held);
        assert!(
            matches!(state, ConsultationState::Returned { .. }) && n == 1,
            "{state:?} {n}"
        );
        assert!(alert(&mut s) && !alert(&mut late) && alert(&mut late));
        // Delivered again (its closing was lost): the same receipt.
        let again = internal(
            "100:8",
            "session_request",
            "again".into(),
            format!("refused:{cid}"),
        );
        let t = late.t();
        let first = late.obs().originals.into_iter().find(|o| {
            o.dedup == again.dedup
                && !matches!(&o.author, Author::Module { name } if name == "alerts")
        });
        let receipt = receive(
            &mut late.core,
            t,
            (&Provenance::of(Born::Word { about: None }), again),
            Some((&cid, CommissionState::Declined)),
            None,
            None,
        )
        .ok();
        assert_eq!(receipt, first.map(|o| o.id.0));
    }
}
