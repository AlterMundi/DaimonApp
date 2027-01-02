//! The conversation's ingress, from the flag journal only.
//!
//! The old engine journals every item of a conversation the flag names
//! `new`: Telegram updates (also a stop typed in a message, as a control),
//! web and voice submissions and instructions routed from the app (answered
//! in the app through the Gateway, gateway.rs), Tribu requests by a member
//! of the tribe, heartbeat batches, session requests, returns and controls. This loop claims them, applies each once (its effect keyed by
//! the transport's identity or the journal item) and acknowledges it. After
//! a transient failure the conversation's later items wait: two human
//! decisions are never inverted by a retry.

use std::sync::Arc;
use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::client::Place;
use daimon_core::engine::{GoalChange, GoalReport, HumanGoal, Incoming};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, HumanId, Order};
use daimon_core::model::{
    Audience, Author, AuthorEvidence, InputKind, ON_ANOTHERS_WORDS, PEER_MESSAGES, ReturnAddress,
    Surface, SurfaceEnvelope, WakeClass,
};
use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagError, FlagStore, IngressKind, JournalEntry,
    typed_command,
};
use serde_json::Value;

use crate::commands::{self, Choose};
use crate::door::SessionRequest;
use crate::media::{self, Brought, Media};
use crate::notice;
use crate::pending::Ask;
use crate::settings::Settings;
use crate::{
    Config, Flag, Reports, StartGate, call, holds, human, ledger, now, pause, pending, status,
};

/// What one journal item asks of the core.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// An original (human or attributed), received under its dedup key.
    Original(Box<Incoming>),
    /// A message that brings a file: received once the file is read.
    Media(Box<Incoming>, Brought),
    /// The same, read: what is left of the message, and what its human is told.
    Read(Box<Option<Incoming>>, Option<String>),
    /// A request of an old-engine conversation (`receive_request`).
    Request(Box<SessionRequest>),
    /// A conversation control (`stop`), applied once.
    Control(String),
    /// The paired human's Resume of the conversation (the author verified at
    /// ingress), applied once and answered at `reply`, where it was asked.
    /// `asked`: when they wrote it, or when it was taken.
    Resume {
        author: Author,
        reply: ReturnAddress,
        asked: Option<Order>,
    },
    /// The paired human's `/renew [REASON]` (the author verified at
    /// ingress), answered once at `reply`, where the command came from.
    Renew {
        author: Author,
        reason: String,
        reply: ReturnAddress,
    },
    /// A person's `/goal` command (`author`: the sender the door carried,
    /// `None` when it carried none), answered once at `reply`, where it was
    /// asked. Only the paired human changes the goal ([`goal_command`]).
    Goal {
        author: Option<Author>,
        op: HumanGoal,
        reply: ReturnAddress,
    },
    /// The paired human's `/new [NAME]` (also `/clear`, which takes no name): the renewal of `/renew`, and the
    /// topic's new name once it is renewed (the author verified at ingress).
    New {
        author: Author,
        name: String,
        reply: ReturnAddress,
    },
    /// The paired human's `/model` or `/effort`, or anyone's question of what
    /// it is now (commands.rs), answered once at `reply`.
    Choose {
        what: Choose,
        args: String,
        reply: ReturnAddress,
    },
    /// The paired human's `/rename NAME`, answered at `reply` by the
    /// Telegram writer, which makes it.
    Rename { name: String, reply: ReturnAddress },
    /// The paired human's `/topic [NAME]`: a conversation of its own, made as
    /// the ones this conversation creates.
    Topic { name: String, reply: ReturnAddress },
    /// The paired human's `/icon [EMOJI|default]`, answered the same way.
    Icon { icon: String, reply: ReturnAddress },
    /// The topic's name or icon, or both, as the paired human changed them in
    /// Telegram's own interface.
    Edited {
        name: Option<String>,
        icon: Option<String>,
    },
    /// `/status`: the conversation's state, answered once at `reply`, where it
    /// was asked. It changes nothing, so it needs no sender; what waits for
    /// the paired human is told to them alone (`own`).
    Status { own: bool, reply: ReturnAddress },
    /// The paired human's `/pending`, typed or by its buttons (pending.rs),
    /// answered once at `reply`.
    Pending { ask: Ask, reply: ReturnAddress },
    /// The paired human's message that replies to one of a bot that names
    /// this one: its answer while it waits for them; else an original as any
    /// other.
    Reply(Box<Incoming>, String),
    /// A notice to this address, once; nothing else changes.
    Tell(ReturnAddress, String),
    /// What a module tells the person, under its DEDUP (notice.rs).
    Notice { dedup: String, text: String },
    /// The person's interruption of the turn that ran when they asked (at
    /// this instant, ms): that turn alone, applied once (`SabioAstra` r6
    /// #1797-2).
    Interrupt(u64),
    /// An operation this entry does not offer: answered with this notice at
    /// the conversation's home, once; nothing else changes (never a stop).
    Unavailable(String),
    /// Nothing to do (logged with its reason).
    Refused(String),
}

/// What the entry knows beside the core, for its commands.
pub(crate) struct Known {
    /// What the adapters reported of what runs.
    pub reports: Arc<Reports>,
    /// What the person chose.
    pub settings: Arc<Settings>,
    /// The owner's standing identity.
    pub identity: Option<Arc<crate::identity::Identity>>,
    /// The crossing to and from other releases.
    pub crossing: Option<Arc<crate::crossing::Crossing>>,
    /// Rung when something waits in the journal (door.rs).
    pub bell: Arc<daimon_core::wake::Wake>,
}

impl Known {
    /// Whether the release of this entry has not opened here yet.
    pub(crate) fn is_tried(&self) -> bool {
        let crossing = self.crossing.as_ref();
        crossing.is_some_and(|c| c.is_tried().unwrap_or(false))
    }
}

/// The answer to a command this entry does not offer.
fn unavailable(command: &str) -> Item {
    Item::Unavailable(unavailable_text(command))
}

/// A command as it was typed, for its answer: a long one shortened.
fn asked(name: &str, args: &str) -> String {
    let typed = format!("{name} {args}");
    let typed = daimon_core::segment::shortened(typed.trim_end(), 200, "…");
    format!("The command {typed}")
}

fn unavailable_text(command: &str) -> String {
    format!(
        "{command} is not available in this conversation yet (it runs on the new engine). Nothing was changed; the conversation keeps serving."
    )
}

/// The loop: unapplied items first (a crash after the reservation), then
/// new ones; the ledger's work after each pass.
pub(crate) fn run(
    handle: &HostHandle,
    config: &Config,
    flag: &Arc<Flag>,
    gate: &StartGate,
    known: &Arc<Known>,
) {
    let mut media = Media::new(handle, config);
    let mut checks = commands::Checks::default();
    let mut read = None;
    let mut paused = pause::Seen::default();
    let mut held = None;
    loop {
        // Before the journal is read: what comes during the pass is not missed.
        let rung = known.bell.seen();
        // Before any item: none begins work the person paused.
        pause::pass(handle, config, flag, &mut paused);
        holds::pass(handle, config, flag, &mut held);
        // Only this conversation's items: another conversation owned by the
        // new engine belongs to its own entry.
        let key = ConversationKey::new(&config.conversation.id);
        let (items, drained, rest) = match flag.with(|s| gather(s, &key)) {
            Some(Ok(got)) => got,
            failed => {
                // The reserved items could not be read: nothing is claimed or
                // applied (and no ledger work runs) until they can, so a Stop
                // among them is never overtaken by a later item (review r4).
                eprintln!("daimon-entry: reserved items not readable, pass aborted: {failed:?}");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        // Before this pass's items: a message that comes once the turn that
        // ran ended starts with what the person chose.
        restart_for_settings(handle, config, &known.settings);
        let asked: Vec<_> = items
            .iter()
            .map(|e| (e, dated(item(config, e), e.at)))
            .collect();
        // The Stops of this pass: the writer starts only once the journal
        // is drained and none is left unapplied (review of #1779, round 2).
        let mut stops: Vec<u64> = asked
            .iter()
            .filter(|(_, i)| matches!(i, Item::Control(op) if op == "stop"))
            .map(|(e, _)| e.seq)
            .collect();
        let mut asked = asked.into_iter();
        // What waits behind this pass, for a Stop among it.
        let rest: Vec<_> = rest.iter().map(|e| (e, item(config, e))).collect();
        // Whether every item of the pass was applied (none waits, as a
        // voice being written down does).
        let mut whole = true;
        while let Some((e, mut what)) = asked.next() {
            if let Item::Media(message, brought) = what {
                let conv = ConversationId::new(&config.conversation.id);
                let key = item_key(e);
                let now = call(handle, move |core, _| {
                    core.applied(&key).map(|done| (done, core.stopped(&conv)))
                });
                // A Stop never waits for the file of an earlier message, and
                // nothing is read while the conversation is stopped.
                let later = |op: &str| {
                    asked.as_slice().iter().find(|(_, i)| match i {
                        Item::Resume { .. } => op == "resume",
                        Item::Control(c) => c == op,
                        _ => false,
                    })
                };
                let got = match now {
                    Some(Ok((true, _))) => {
                        settle(flag, &media, e.seq);
                        continue;
                    }
                    Some(Ok((_, stopped)))
                        if later("stop").is_some() || (stopped && media.reads(e.seq)) =>
                    {
                        Some(media.stopped(e.seq))
                    }
                    Some(Ok((_, true))) => {
                        // A Resume after it does not wait for it either.
                        if let Some((e, resume)) = later("resume")
                            && starts(handle, flag, e) == Some(true)
                        {
                            let needless = commands::Checked::Needless;
                            apply(handle, config, known, e, resume.clone(), needless);
                        }
                        None
                    }
                    Some(Ok((_, false))) => media.take(e.seq, &brought),
                    _ => None,
                };
                let Some(got) = got else {
                    whole = false;
                    break;
                };
                let (message, told) = finished(config, &e.payload, *message, &brought, got);
                what = Item::Read(Box::new(message), told);
            }
            // The adapter checks a choice apart: a Stop behind it goes on.
            let mut checked = commands::Checked::Needless;
            if let Item::Choose { what, args, .. } = &what {
                let stop = asked
                    .as_slice()
                    .iter()
                    .any(|(_, i)| matches!(i, Item::Control(op) if op == "stop"));
                let of = config.clone();
                let harness = || call(handle, move |core, _| commands::harness(core, &of));
                let (reports, settings) = (&known.reports, &known.settings);
                let asks = (*what, args.as_str());
                let Some(got) = checks.of(e.seq, harness, config, reports, settings, asks, stop)
                else {
                    whole = false;
                    break;
                };
                checked = got;
            }
            // What comes before a Stop that waits too (all of it waited for
            // this entry) begins no turn just to be cut and never answered:
            // that Stop is applied first, and this waits for the Resume. When
            // the loop gets to the Stop, only what it ends is left to do.
            if begins(&what)
                && let Some((stop, op)) = next_stop(asked.as_slice().iter().chain(&rest))
                && !settled(stop.seq, give_control(handle, config, stop, op))
            {
                whole = false;
                break;
            }
            match starts(handle, flag, e) {
                Some(true) => {}
                // Closed: the Gateway answers it in the app.
                Some(false) => {
                    eprintln!("daimon-entry: command {} is closed: not applied", e.seq);
                    continue;
                }
                None => {
                    whole = false;
                    break;
                }
            }
            // The items after one that waits do too. A model or an effort
            // arranges its restart as it is applied (commands.rs); its
            // intent is cleared only once a committed call arranged it.
            let chooses = matches!(what, Item::Choose { .. });
            if !apply(handle, config, known, e, what, checked) {
                whole = false;
                break;
            }
            if chooses {
                restart_for_settings(handle, config, &known.settings);
            }
            settle(flag, &media, e.seq);
            stops.retain(|s| *s != e.seq);
        }
        // After the items: a Stop among them never waits for it.
        if drained {
            media.left_behind(&items);
        }
        media.sweep(&items);
        if drained && stops.is_empty() && !gate.is_open() {
            gate.open();
        }
        if drained && whole {
            accounted(handle, config, flag);
        }
        ledger::pass(handle, config, flag, known, &mut read);
        restart_for_settings(handle, config, &known.settings);
        known.bell.wait(rung, Duration::from_millis(100));
    }
}

/// Whether an item is something the conversation answers with a turn.
fn begins(what: &Item) -> bool {
    matches!(
        what,
        Item::Original(_) | Item::Read(..) | Item::Request(_) | Item::Reply(..)
    )
}

/// The Stop among the items that follow, unless a Resume comes before it.
fn next_stop<'a>(
    later: impl Iterator<Item = &'a (&'a JournalEntry, Item)>,
) -> Option<(&'a JournalEntry, &'a str)> {
    for (e, what) in later {
        match what {
            Item::Resume { .. } => return None,
            Item::Control(op) if op == "stop" => return Some((e, op)),
            _ => {}
        }
    }
    None
}

/// A model or an effort the person chose reaches the harness: its worker
/// restarts once the conversation is at rest, and the next one starts with
/// it (settings.rs). The command arranges that itself; this arranges it
/// again where that was not recorded (an entry restart in between).
fn restart_for_settings(handle: &HostHandle, config: &Config, settings: &Settings) {
    if !settings.get().restart {
        return;
    }
    let conv = ConversationId::new(&config.conversation.id);
    if let Some(Ok(_)) = call(handle, move |core, now| core.restart_at_rest(now, &conv))
        && let Err(e) = settings.update(|c| c.restart = false)
    {
        eprintln!("daimon-entry: the worker restarted, and that is not recorded: {e}");
    }
}

/// Lets the goal a session change carried, or a restart recovered, go on
/// once nothing of the conversation waits in the journal
/// ([`daimon_core::Core::ingress_accounted`]): the journal is read on the
/// host's thread, in the same operation, so a human message (also one whose
/// voice is still being written down) or a Stop journaled before it is
/// never overtaken by that continuation.
fn accounted(handle: &HostHandle, config: &Config, flag: &Arc<Flag>) {
    let conv = ConversationId::new(&config.conversation.id);
    let key = ConversationKey::new(&config.conversation.id);
    let flag = flag.clone();
    let _ = handle.call(move |host: &mut daimon_core::host::Host| {
        if !host.core.ingress_owed(&conv) {
            return;
        }
        let quiet = flag.with(|s| s.waiting_conversation(Engine::New, &key));
        if matches!(quiet, Some(Ok(waiting)) if waiting.is_empty()) {
            let now = host.now();
            if let Err(e) = host.core.ingress_accounted(now, &conv) {
                eprintln!("daimon-entry: the carried goal stays held: {e}");
            }
        }
    });
}

/// Whether an item may be applied now. A command of the app was only
/// reserved with its pass: waiting behind another item it may have expired,
/// or the conversation changed owner (`FlagStore::start_command`). `None`:
/// not known, the pass ends here and asks again.
fn starts(handle: &HostHandle, flag: &Flag, e: &JournalEntry) -> Option<bool> {
    if e.kind != IngressKind::Control || e.payload["op"] != "command" {
        return Some(true);
    }
    let key = item_key(e);
    let applied = call(handle, move |core, _| core.applied(&key))?.ok()?;
    flag.with(|s| s.start_command(e.seq, applied, now()))?.ok()
}

/// Marks an applied item as done in the journal. Until it is, the receipt of its
/// file stays.
fn settle(flag: &Flag, media: &Media, seq: u64) {
    if let Some(Ok(())) = flag.with(|s| s.ack(Engine::New, seq)) {
        media.settled(seq);
    }
}

/// The key under which an item is applied once.
fn item_key(e: &JournalEntry) -> String {
    format!("journal:{}", e.seq)
}

/// One pass's items in journal order: those reserved by an earlier pass and
/// not confirmed (a crash after the reservation), then fresh claims. When the
/// reserved items cannot be read nothing fresh is claimed, because one of them
/// may be a Stop that a later item must not overtake (review r4, item 1). A
/// failed fresh claim reserves nothing (one transaction): the reserved items
/// go on alone.
/// The items of a pass, whether its claim took every fresh item there was (the
/// journal is drained up to now), and else what waits behind them.
fn gather(
    s: &mut FlagStore,
    key: &ConversationKey,
) -> Result<(Vec<JournalEntry>, bool, Vec<JournalEntry>), FlagError> {
    const CLAIM: usize = 50;
    let mut items = s.unapplied_conversation(Engine::New, key)?;
    let drained = match s.claim_conversation(Engine::New, key, now(), CLAIM) {
        Ok(fresh) => {
            let drained = fresh.len() < CLAIM;
            items.extend(fresh);
            drained
        }
        Err(e) => {
            eprintln!("daimon-entry: no fresh claim this pass: {e}");
            false
        }
    };
    let mut rest = Vec::new();
    if !drained {
        let last = items.iter().map(|e| e.seq).max();
        rest = s.waiting_conversation(Engine::New, key)?;
        rest.retain(|e| Some(e.seq) > last);
    }
    Ok((items, drained, rest))
}

/// Whether a core call's outcome settles its item: applied, or refused for
/// good by the core. A store or I/O failure, or no answer from the host (the
/// host loop gone or not answering), leaves the item pending: it is applied
/// again, never turned into a permanent refusal (review r4, item 1).
pub(crate) fn settled(seq: u64, result: Option<Result<(), CoreError>>) -> bool {
    match result {
        Some(Ok(())) => true,
        None => {
            eprintln!("daimon-entry: journal item {seq} not applied yet: no answer from the host");
            false
        }
        Some(Err(err @ (CoreError::Store(_) | CoreError::Io(_)))) => {
            eprintln!("daimon-entry: journal item {seq} not applied yet: {err}");
            false
        }
        Some(Err(err)) => {
            eprintln!("daimon-entry: journal item {seq} refused: {err}");
            true
        }
    }
}

/// Applies one item; true when it is settled (done, or refused for good).
fn apply(
    handle: &HostHandle,
    config: &Config,
    known: &Arc<Known>,
    e: &JournalEntry,
    what: Item,
    checked: commands::Checked,
) -> bool {
    let key = item_key(e);
    let conv = ConversationId::new(&config.conversation.id);
    let result = match what {
        Item::Unavailable(text) => {
            let address = home(config, message_of(&e.payload)["message_id"].as_i64());
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| core.notify(now, address, text))
                    .map(|_| ())
            })
        }
        Item::Read(message, told) => {
            let message_id = message_of(&e.payload)["message_id"].as_i64();
            let address = asked_in_app(config, e).unwrap_or_else(|| home(config, message_id));
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    if let Some(told) = told {
                        core.notify(now, address, told)?;
                    }
                    message.map_or(Ok(()), |m| core.receive(now, m).map(|_| ()))
                })
                .map(|_| ())
            })
        }
        Item::Media(..) => return false,
        Item::Request(request) => {
            receive_request(handle, config, ledger::installed(), &request).map(|r| r.map(|_| ()))
        }
        Item::Original(incoming) => {
            // A plain text of the person in the Topic may be the answer they
            // were asked for with a button of `/pending`.
            let quotes = |i: &Incoming| {
                (i.envelope.as_ref()).is_some_and(|e| e.quoted.is_some() || e.forwarded.is_some())
            };
            let person = human(config);
            let plain = e.entry == EntryPoint::Telegram
                && incoming.author == person
                && incoming.kind == InputKind::Text
                && !quotes(&incoming);
            call(handle, move |core, now| {
                let asked = if plain {
                    pending::asked_for(core, now, &conv, &incoming)?
                } else {
                    None
                };
                match asked {
                    Some(item) => core
                        .apply_once(now, &key, |core, now| {
                            pending::reply(core, now, &conv, &item, *incoming)
                        })
                        .map(|_| ()),
                    None => core.receive(now, *incoming).map(|_| ()),
                }
            })
        }
        Item::Tell(address, text) => call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| core.notify(now, address, text))
                .map(|_| ())
        }),
        Item::Notice { dedup, text } => {
            let home = home(config, None);
            call(handle, move |core, now| {
                notice::tell(core, now, &conv, &home, &dedup, &text)
            })
        }
        Item::Renew {
            author,
            reason,
            reply,
        } => handle.call(move |host: &mut daimon_core::host::Host| {
            host.renew_or_tell(&key, &conv, author, &reason, reply)
        }),
        Item::Goal { author, op, reply } => {
            let config = config.clone();
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    apply_goal(core, now, &config, &conv, op, author, reply)
                })
                .map(|_| ())
            })
        }
        Item::New {
            author,
            name,
            reply,
        } => {
            let settings = known.settings.clone();
            handle.call(move |host: &mut daimon_core::host::Host| {
                let reason = "a new session was asked for (/new)";
                host.renew_or_tell(&key, &conv, author, reason, reply.clone())?;
                // What the core recorded, not what this pass saw: an entry
                // lost after the renewal still owes the rename.
                if name.is_empty() || !host.core.renewed_by(&key)? {
                    return Ok(());
                }
                let now = host.now();
                let named = format!("{key}:named");
                host.core
                    .apply_once(now, &named, |core, now| {
                        rename_or_tell(core, now, &settings, &key, &name, reply)
                    })
                    .map(|_| ())
            })
        }
        Item::Choose { what, args, reply } => {
            let (config, known) = (config.clone(), known.clone());
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    commands::choose(
                        core,
                        now,
                        &conv,
                        &config,
                        &known.settings,
                        what,
                        &args,
                        &checked,
                        reply,
                    )
                })
                .map(|_| ())
            })
        }
        Item::Rename { name, reply } => {
            let settings = known.settings.clone();
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    rename_or_tell(core, now, &settings, &key, &name, reply)
                })
                .map(|_| ())
            })
        }
        Item::Topic { name, reply } => call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| {
                core.human_topic(now, &conv, &name, reply)
            })
            .map(|_| ())
        }),
        Item::Icon { icon, reply } => {
            let settings = known.settings.clone();
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    match commands::icon(&settings, &key, &icon, reply.clone())? {
                        Some(refused) => core.notify(now, reply, refused).map(|_id| ()),
                        None => Ok(()),
                    }
                })
                .map(|_| ())
            })
        }
        Item::Edited { name, icon } => {
            let settings = known.settings.clone();
            call(handle, move |core, now| {
                core.apply_once(now, &key, |_, _| commands::edited(&settings, name, icon))
                    .map(|_| ())
            })
        }
        Item::Status { own, reply } => {
            let (config, known) = (config.clone(), known.clone());
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    let mut text =
                        status::text(core, now, &config, &known.reports, &known.settings.get());
                    if let Some(why) = known.identity.as_ref().and_then(|i| i.invalid()) {
                        let line = "Standing identity: its file is not valid, so the last valid one is served. Reason:";
                        text = format!("{text}\n{line} {why}");
                    }
                    if let Some(waits) = own.then(|| pending::count(core, &conv)).flatten() {
                        // Under its title: the app shows how a long one begins.
                        text = text.replacen("\n\n", &format!("\n\n{waits}\n"), 1);
                    }
                    core.notify(now, reply, text)
                })
                .map(|_| ())
            })
        }
        Item::Pending { ask, reply } => {
            let (config, known) = (config.clone(), known.clone());
            let incoming = |text: &str| {
                let (by, at) = (human(&config), reply.surface);
                let mut incoming = incoming(&config, by, at, text, reply.clone(), key.clone());
                incoming.envelope = Some(daimon_core::model::SurfaceEnvelope::author(
                    AuthorEvidence::Carried,
                ));
                incoming
            };
            let answer = match &ask {
                Ask::Answer(_, text) => Some(incoming(text)),
                _ => None,
            };
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    if let (Ask::Answer(item, _), Some(answer)) = (&ask, answer)
                        && let Some(told) = pending::answer(core, now, &conv, item, answer)?
                    {
                        // It is told in the conversation's own place. Elsewhere,
                        // as in the app, what the daimon says to it is its answer.
                        return if reply.surface.capabilities().place == Place::OfEach {
                            core.notify(now, reply, told)
                        } else {
                            Ok(())
                        };
                    }
                    let chosen = known.settings.get();
                    let told = pending::told(core, now, &config, &chosen, &ask, &reply)?;
                    core.notify(now, reply, told)
                })
                .map(|_| ())
            })
        }
        Item::Reply(incoming, item) => call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| {
                pending::reply(core, now, &conv, &item, *incoming)
            })
            .map(|_| ())
        }),
        Item::Resume {
            author,
            reply,
            asked,
        } => call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| {
                resume_and_tell_goal(core, now, &conv, &author, reply, asked)
            })
            .map(|_| ())
        }),
        Item::Control(op) => match give_control(handle, config, e, &op) {
            Some(Ok(())) if op == "stop" => call(handle, move |core, now| {
                // Here, not where the Stop is given: an answer written before
                // it still is one, when the Stop went ahead of it.
                core.apply_once(now, &format!("{key}:ends"), pending::stopped)
                    .map(|_| ())
            }),
            done => done,
        },
        Item::Interrupt(at) => call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| {
                core.interrupt_turn(now, &conv, daimon_core::ids::Timestamp(at))
                    .map(|_| ())
            })
            .map(|_| ())
        }),
        Item::Refused(why) => {
            eprintln!("daimon-entry: journal item {} refused: {why}", e.seq);
            return true;
        }
    };
    let refused = match &result {
        Some(Err(err)) if !matches!(err, CoreError::Store(_) | CoreError::Io(_)) => {
            who_asked(config, e)
                .map(|(reply, name)| (reply, format!("{name} was not applied: {err}.")))
        }
        _ => None,
    };
    let result = match refused {
        // Refused for good: whoever asked is told why, once.
        Some((reply, text)) => {
            eprintln!("daimon-entry: journal item {} refused: {text}", e.seq);
            let key = item_key(e);
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| core.notify(now, reply, text))
                    .map(|_| ())
            })
        }
        None => result,
    };
    settled(e.seq, result)
}

/// Asks for the topic's new name ([`commands::rename`]); when it is not taken,
/// whoever asked is told why.
fn rename_or_tell(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    settings: &Settings,
    key: &str,
    name: &str,
    reply: ReturnAddress,
) -> Result<(), CoreError> {
    match commands::rename(settings, key, name, reply.clone())? {
        Some(refused) => core.notify(now, reply, refused).map(|_id| ()),
        None => Ok(()),
    }
}

/// Whether the conversation's own notices, which the core sends to the
/// surface of its latest message, reach this address.
fn told_at_home(core: &daimon_core::Core, conv: &ConversationId, reply: &ReturnAddress) -> bool {
    core.home_address(conv)
        .is_some_and(|h| (h.surface, &h.conversation) == (reply.surface, &reply.conversation))
}

/// The key under which the answer to a Stop is given once.
fn told_key(key: &str) -> String {
    format!("{key}:told")
}

/// Gives a control of the journal to the core, once, and tells who asked.
fn give_control(
    handle: &HostHandle,
    config: &Config,
    e: &JournalEntry,
    op: &str,
) -> Option<Result<(), CoreError>> {
    let key = item_key(e);
    let conv = ConversationId::new(&config.conversation.id);
    let (author, evidence) = who_gave(config, e);
    let asked = match e.entry {
        EntryPoint::Telegram => Some(home(config, message_of(&e.payload)["message_id"].as_i64())),
        _ => asked_in_app(config, e),
    };
    let (at, to, reply) = (key.clone(), conv.clone(), asked.clone());
    let (what, stop) = (op.to_owned(), op == "stop");
    let given = daimon_core::ids::Timestamp(e.at);
    let done = call(handle, move |core, now| {
        if stop && core.stopped_with(&to, given) {
            core.apply_once(now, &told_key(&at), |_, _| Ok(()))?;
            return core
                .apply_once(now, &at, |core, now| {
                    ledger::withdraw_requested_by(to.as_str())?;
                    core.stop_moved(now, &to, &author)
                })
                .map(|_| ());
        }
        apply_control(core, now, &at, &to, &what, &author, evidence, reply)
    });
    match (done, asked) {
        (Some(Ok(())), Some(reply)) if stop => tell_stop(handle, &told_key(&key), &conv, &reply),
        (done, _) => done,
    }
}

/// Applies a control, once (`key`). A Stop of a conversation already stopped
/// is answered at `asked` in the same write: only here is it known that it
/// was, and the core does not tell it again, so an entry lost right after it
/// would leave it without an answer (review of #1922, 1). Any other Stop is
/// answered by [`tell_stop`], which finds what to say again after a crash.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_control(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    key: &str,
    conv: &ConversationId,
    op: &str,
    author: &Author,
    evidence: AuthorEvidence,
    asked: Option<ReturnAddress>,
) -> Result<(), CoreError> {
    core.apply_once(now, key, |core, now| {
        let already = op == "stop" && core.stop_confirmed(conv);
        control(core, now, conv, op, author, evidence)?;
        if let Some(reply) = asked.filter(|_| already) {
            core.apply_once(now, &told_key(key), |core, now| {
                // "Stopped. …" as "Already stopped. …".
                let words = core.stopped_words(conv);
                let rest = words.strip_prefix('S').unwrap_or(&words);
                core.notify(now, reply, format!("Already s{rest}"))
            })?;
        }
        Ok(())
    })
    .map(|_| ())
}

/// What whoever asked a Stop that was not confirmed yet is told at `reply`,
/// beside what the core tells at the conversation's home. `Ok(None)`:
/// nothing, the core tells it there. `Err`: it is still not confirmed; what
/// to say if it is not soon.
pub(crate) fn stop_answer(
    core: &daimon_core::Core,
    conv: &ConversationId,
    reply: &ReturnAddress,
) -> Result<Option<String>, &'static str> {
    if told_at_home(core, conv, reply) {
        Ok(None)
    } else if core.stop_confirmed(conv) {
        Ok(Some(core.stopped_words(conv)))
    } else {
        Err("Stopping: what runs here has been asked to stop. /status says when it has.")
    }
}

/// Answers a Stop just applied, once (`key`): a harness at rest confirms it
/// at once, so it is waited for up to a second before "Stopping" is said.
fn tell_stop(
    handle: &HostHandle,
    key: &str,
    conv: &ConversationId,
    reply: &ReturnAddress,
) -> Option<Result<(), CoreError>> {
    let mut tries = 10;
    loop {
        tries -= 1;
        let (key, conv, reply) = (key.to_owned(), conv.clone(), reply.clone());
        let told = call(handle, move |core, now| {
            if core.applied(&key)? {
                return Ok(true);
            }
            let text = match stop_answer(core, &conv, &reply) {
                Err(_) if tries > 0 => return Ok(false),
                Err(stopping) => Some(stopping.to_owned()),
                Ok(text) => text,
            };
            let Some(text) = text else { return Ok(true) };
            core.apply_once(now, &key, |core, now| core.notify(now, reply, text))
                .map(|_| true)
        })?;
        match told {
            Ok(false) => std::thread::sleep(Duration::from_millis(100)),
            told => return Some(told.map(|_| ())),
        }
    }
}

/// Where the app asked for this item, when it is one of the app's.
fn asked_in_app(config: &Config, e: &JournalEntry) -> Option<ReturnAddress> {
    let id = e.payload["client_id"]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let app = e.entry == EntryPoint::Web && e.payload["return"].is_object();
    app.then(|| web_return(config, &e.payload, Some(id)))?
}

/// Who gave a Stop: the sender its door carried, or the paired human by
/// default (a door that names nobody, as the operator's socket, still stops).
fn who_gave(config: &Config, e: &JournalEntry) -> (Author, AuthorEvidence) {
    let from = match e.entry {
        EntryPoint::Telegram => &message_of(&e.payload)["from"]["id"],
        _ => &e.payload["author"],
    };
    app_author(config, &serde_json::json!({ "author": from }))
}

/// The person who gave a command or a control and the name they gave it, for
/// an answer to them.
fn who_asked(config: &Config, e: &JournalEntry) -> Option<(ReturnAddress, String)> {
    let p = &e.payload;
    let command = match e.entry {
        EntryPoint::Telegram => &p["x_control"]["command"],
        _ => &p["command"],
    };
    let typed = (p["text"].as_str().filter(|_| !e.was_read())).and_then(typed_command);
    let name = command
        .as_str()
        .map(str::to_owned)
        .or_else(|| p["op"].as_str().map(|op| format!("/{op}")))
        .or(typed.map(|(name, _)| name))?;
    let reply = match e.entry {
        EntryPoint::Telegram => home(config, message_of(p)["message_id"].as_i64()),
        _ => asked_in_app(config, e)?,
    };
    Some((reply, name))
}

/// A request of an old-engine conversation, from the door or the journal:
/// one original of that session, whatever is sent again, and in the same
/// commit the post that shows it in this conversation's topic, unless the
/// sender kept it private. Its answer stays internal and returns through the
/// ledger.
pub(crate) fn receive_request(
    handle: &HostHandle,
    config: &Config,
    flag: Option<&Flag>,
    request: &SessionRequest,
) -> Option<Result<String, CoreError>> {
    // Without a list of projects no line of a request names one: it is text.
    let projects = config.projects();
    let named = daimon_core::project::asked_about(&request.text).filter(|_| projects.is_some());
    let about = match named {
        None => None,
        Some(name) => match daimon_core::project::resolve(projects.as_deref(), name) {
            Ok(id) => Some(id),
            // Its sender is answered at once: nothing works on it here.
            Err(unknown) => return Some(ledger::unknown_project(flag, config, request, &unknown)),
        },
    };
    let mut incoming = original(
        config,
        author(request),
        Surface::Internal,
        &request.text,
        None,
        format!("instruction:{}", request.instruction),
    );
    // As its sender's core read it: whoever works on it is told.
    incoming.envelope = SurfaceEnvelope::on_heard(request.on_heard.clone());
    // Its core changes the goal and shows it; the harness is asked nothing.
    if let Some(change) = request.goal.clone() {
        let person = request.person_asked.clone();
        return call(handle, move |core, now| {
            core.take_topic_goal(now, incoming, &change, person.as_ref())
                .map(|o| o.0)
        });
    }
    let home = home(config, None);
    let post = request.visible.then(|| visible(request));
    let key = format!("request:{}", request.instruction);
    call(handle, move |core, now| {
        core.apply_once(now, &key, |core, now| {
            let fresh = !core.receive_about(now, incoming.clone(), about)?.duplicate;
            if let Some(post) = post.filter(|_| fresh) {
                core.notify(now, home, post)?;
            }
            Ok(())
        })?;
        core.receive(now, incoming).map(|r| r.original.0)
    })
}

/// The session that asks, never the human.
fn author(request: &SessionRequest) -> Author {
    Author::Session {
        id: request.from.clone(),
        name: request.from_name.as_ref().map(|n| {
            let plain: String = n.chars().filter(|c| !c.is_control()).collect();
            plain.chars().take(80).collect()
        }),
        request: request.obligation.clone(),
        parent: request.parent.clone(),
        depth: request.depth,
        arbiter: request.arbiter,
        words: request.words,
    }
}

/// How the human sees the request in this conversation's topic: who asks,
/// and as much of the text as one message takes.
fn visible(request: &SessionRequest) -> String {
    const SHOWN: usize = 3_000;
    let from = request.from_name.as_deref().unwrap_or(&request.from);
    let text = daimon_core::segment::shortened(&request.text, SHOWN, " [...]");
    format!("← Request from #{from}\n\n{text}")
}

/// The conversation's home, replying to this message of it: its Topic on
/// Telegram, or the one conversation of a being that is only in the app, where
/// no message of Telegram is.
pub(crate) fn home(config: &Config, message: Option<i64>) -> ReturnAddress {
    if let Some(app) = &config.app_home {
        return ReturnAddress {
            surface: Surface::Web,
            conversation: app.clone(),
            message: None,
        };
    }
    ReturnAddress {
        surface: Surface::Telegram,
        conversation: config.conversation.id.clone(),
        message: message.map(|m| m.to_string()),
    }
}

/// The home of a conversation of this entry, by its id.
pub(crate) fn home_of(core: &daimon_core::Core, conv: &ConversationId) -> ReturnAddress {
    core.home_place(conv).unwrap_or_else(|| ReturnAddress {
        surface: Surface::Telegram,
        conversation: conv.0.clone(),
        message: None,
    })
}

/// The message of a Telegram update, new or edited.
fn message_of(update: &Value) -> &Value {
    let m = &update["message"];
    if m.is_object() {
        m
    } else {
        &update["edited_message"]
    }
}

/// The human's `/renew [REASON]` from `author` (`None`: no sender it could
/// verify), answered at `reply`, where it came from: a renewal of the native
/// session now, at rest. Only the paired human renews; anyone else is told
/// so there and nothing changes. `later` (postponing an automatic renewal)
/// belongs to the automatic policy, which this entry does not have.
fn renew(config: &Config, args: &str, author: Option<Author>, reply: ReturnAddress) -> Item {
    let Some(author) = author.filter(|a| *a == human(config)) else {
        return Item::Tell(
            reply,
            "Only the paired human can renew this conversation's session. Nothing was changed."
                .into(),
        );
    };
    match args.trim() {
        "later" => Item::Tell(reply, unavailable_text("The command /renew later")),
        "" | "now" => Item::Renew {
            author,
            reason: String::new(),
            reply,
        },
        reason => Item::Renew {
            author,
            reason: reason.to_owned(),
            reply,
        },
    }
}

/// The author an app item names itself (`author`), with no default: a
/// control that changes the session needs its sender.
fn named_author(p: &Value) -> Option<Author> {
    match &p["author"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
    .map(|id| Author::Human {
        id: HumanId::new(id),
    })
}

/// The longest objective `/goal` sets (the old engine's bound).
const MAX_OBJECTIVE: usize = 4_000;

/// The `/goal` command's arguments, read as the old engine reads them
/// (`src/app/goals.rs` and `session_goal.rs`' `human_action`: the arguments
/// trimmed, the keywords in any case, `stop`, `off`, `reset`, `none` and
/// `cancel` also clear): none shows the goal; `pause`, `resume`, `clear`;
/// `edit OBJECTIVE` and any other text set the objective. `edit` alone
/// opened the old engine's reply editor, which this entry does not have: it
/// is answered, nothing changes.
fn goal_op(args: &str) -> Result<HumanGoal, String> {
    let args = args.trim();
    if args.chars().count() > MAX_OBJECTIVE {
        return Err(format!(
            "A goal's objective is at most {MAX_OBJECTIVE} characters. Nothing was changed."
        ));
    }
    match args.to_lowercase().as_str() {
        "" => Ok(HumanGoal::Show),
        "pause" => Ok(HumanGoal::Pause),
        "resume" => Ok(HumanGoal::Resume),
        "clear" | "stop" | "off" | "reset" | "none" | "cancel" => Ok(HumanGoal::Clear),
        "edit" => Err(
            "The goal editor is not available here. Send /goal edit OBJECTIVE (or /goal OBJECTIVE) to change the objective. Nothing was changed."
                .into(),
        ),
        // Only the keywords are folded: the objective is kept as written.
        lower if lower.starts_with("edit ") => Ok(HumanGoal::Set(args[5..].trim().to_owned())),
        _ => Ok(HumanGoal::Set(args.to_owned())),
    }
}

/// A `/goal` command from `author` (`None`: no sender the door carried),
/// answered at `reply`. Showing the goal changes nothing; every other
/// command changes it only for the paired human, recorded as theirs:
/// anyone else, or a sender that cannot be verified, is told so there.
fn goal_command(config: &Config, args: &str, author: Option<Author>, reply: ReturnAddress) -> Item {
    let op = match goal_op(args) {
        Ok(op) => op,
        Err(text) => return Item::Tell(reply, text),
    };
    let paired = author.as_ref().is_some_and(|a| *a == human(config));
    if op != HumanGoal::Show && !paired {
        return Item::Tell(
            reply,
            "Only the paired human can change this conversation's goal. Nothing was changed."
                .into(),
        );
    }
    Item::Goal { author, op, reply }
}

/// The conversation's Resume from `author` (`None`: no sender the door
/// carried), answered at `reply`. Only the paired human resumes it, recorded
/// as theirs (it may resume the goal the Stop paused too): anyone else, or a
/// sender that cannot be verified, is told so there, and the Stop and the
/// goal stay as they are.
fn resume_command(config: &Config, author: Option<Author>, reply: ReturnAddress) -> Item {
    match author {
        Some(author) if author == human(config) => Item::Resume {
            author,
            reply,
            asked: None,
        },
        _ => Item::Tell(
            reply,
            "Only the paired human can resume this conversation. Nothing was changed.".into(),
        ),
    }
}

/// The commands this entry answers with their own work (a Stop is a control,
/// apart), from `author` (`None`: no sender the door carried), answered at
/// `reply`, where they were asked. The one path of each command: Telegram,
/// the app's typed text and controls, and a Topic selected in the app come
/// here. `None`: not one of them.
fn command(
    config: &Config,
    name: &str,
    args: &str,
    author: Option<Author>,
    reply: ReturnAddress,
) -> Option<Item> {
    Some(match (name, args.trim()) {
        ("/resume", "") => resume_command(config, author, reply),
        ("/renew", args) => renew(config, args, author, reply),
        ("/goal", args) => goal_command(config, args, author, reply),
        ("/status", "") => Item::Status {
            own: author.is_some_and(|a| a == human(config)),
            reply,
        },
        ("/pending", args) => {
            match paired(config, author, &reply, "ask what waits for them here") {
                Ok(_) => match pending::ask(args) {
                    Ok(ask) => Item::Pending { ask, reply },
                    Err(how) => Item::Tell(reply, how),
                },
                Err(refused) => *refused,
            }
        }
        ("/model", args) => choose_command(config, Choose::Model, args, author, reply),
        ("/effort" | "/think", args) => choose_command(config, Choose::Effort, args, author, reply),
        ("/rename", name) => match paired(config, author, &reply, "rename this Topic") {
            Ok(_) => Item::Rename {
                name: name.to_owned(),
                reply,
            },
            Err(refused) => *refused,
        },
        ("/topic" | "/new-topic" | "/new_topic", name) => {
            match paired(config, author, &reply, "create a topic from here") {
                Ok(_) => Item::Topic {
                    name: name.to_owned(),
                    reply,
                },
                Err(refused) => *refused,
            }
        }
        ("/icon", icon) => match paired(config, author, &reply, "change this Topic's icon") {
            Ok(_) => Item::Icon {
                icon: icon.to_owned(),
                reply,
            },
            Err(refused) => *refused,
        },
        (new @ ("/new" | "/clear"), name) => {
            match paired(config, author, &reply, "open a new session here") {
                Ok(author) => Item::New {
                    author,
                    // Text after `/clear` names nothing, as in the old engine.
                    name: if new == "/new" { name } else { "" }.to_owned(),
                    reply,
                },
                Err(refused) => *refused,
            }
        }
        _ => return None,
    })
}

/// The paired human who asked, or the answer to anyone else (also a sender
/// no door carried): nothing changes.
fn paired(
    config: &Config,
    author: Option<Author>,
    reply: &ReturnAddress,
    what: &str,
) -> Result<Author, Box<Item>> {
    author.filter(|a| *a == human(config)).ok_or_else(|| {
        let text = format!("Only the paired human can {what}. Nothing was changed.");
        Box::new(Item::Tell(reply.clone(), text))
    })
}

/// `/model` or `/effort`: without arguments what it is now, for anyone;
/// a choice only from the paired human.
fn choose_command(
    config: &Config,
    what: Choose,
    args: &str,
    author: Option<Author>,
    reply: ReturnAddress,
) -> Item {
    if !args.is_empty() {
        let change = format!("change the {}", what.name());
        if let Err(refused) = paired(config, author, &reply, &change) {
            return *refused;
        }
    }
    Item::Choose {
        what,
        args: args.to_owned(),
        reply,
    }
}

/// A command the paired human's app asks: answered in the app, where it was
/// asked (`input`: the app's id of what was typed).
fn app_command(
    config: &Config,
    p: &Value,
    name: &str,
    args: &str,
    input: Option<&str>,
) -> Option<Item> {
    let reachable = web_return(config, p, input);
    // A Resume is never lost for its answer's address.
    let unreachable = reachable.is_none() && name != "/resume";
    let reply = reachable.unwrap_or_else(|| home(config, None));
    let item = command(config, name, args, named_author(p), reply)?;
    Some(if unreachable {
        Item::Refused(format!(
            "{name} from the app with a return this entry cannot reach"
        ))
    } else {
        item
    })
}

/// Who changed the goal, for the person reading the answer.
fn who(config: &Config, by: &Author) -> String {
    match by {
        a if *a == human(config) => "the paired human".into(),
        Author::Human { id } => format!("human {id}"),
        Author::Conversation { id } => format!("the conversation {id}"),
        Author::Session { id, name, .. } => format!("#{}", name.as_deref().unwrap_or(id)),
        Author::Module { name } => format!("the {name} module"),
        Author::ExternalWriter { label } => label.clone(),
        Author::Core => "the core".into(),
    }
}

/// The answer to a `/goal` command: what it really did.
pub(crate) fn goal_answer(config: &Config, r: &GoalReport) -> String {
    let goal = r.goal.as_ref();
    let revision = goal.map_or(0, |g| g.revision);
    let objective = goal.map_or("", |g| g.objective.as_str());
    let paused_by = goal
        .and_then(|g| g.paused_by.as_ref())
        .map(|a| format!(", paused by {}", who(config, a)))
        .unwrap_or_default();
    let going = if r.stopped {
        " The conversation itself is stopped: send /resume too, and the goal goes on after it."
    } else if r.braked {
        " The loop brake holds it: /goal resume releases it, or it goes on after your next message."
    } else if r.running {
        " It goes on when the current turn ends."
    } else if r.goes_on && r.away {
        " It goes on by itself once the session is open again."
    } else if r.goes_on {
        " It goes on now."
    } else {
        " It goes on after your next message."
    };
    let said: String = match r.change {
        GoalChange::NoGoal => {
            "No goal is set. /goal OBJECTIVE sets one. Nothing was changed.".into()
        }
        GoalChange::Shown => {
            let status = match goal.map(|g| g.status) {
                _ if r.dormant => {
                    "active, from before goals went on by themselves here: /goal resume starts it"
                }
                Some(daimon_core::model::GoalStatus::Paused) => "paused",
                _ if r.braked => "active, held by the loop brake",
                _ if r.away && goal.is_some_and(|g| g.decided_at.is_none()) => {
                    "active, from before goals went on by themselves here, and no session is open now: /goal resume makes sure that it goes on"
                }
                _ => "active",
            };
            let waiting = goal
                .and_then(|g| g.waiting.as_ref())
                .map(|w| format!("\n{}", w.describe()))
                .unwrap_or_default();
            let next = if status == "active" && !r.dormant {
                "/goal pause · /goal clear"
            } else {
                "/goal resume · /goal clear"
            };
            format!(
                "Goal: {status} (revision {revision}{paused_by})\n\nObjective: {objective}{waiting}\n\n{next} · /goal OBJECTIVE replaces it"
            )
        }
        GoalChange::Set => format!("Goal set at revision {revision}: {objective}.{going}"),
        GoalChange::Paused => format!(
            "Goal paused at revision {revision}. Nothing continues it until /goal resume. A turn already running is not interrupted."
        ),
        GoalChange::NotActive => format!(
            "The goal is already paused (revision {revision}{paused_by}). Nothing was changed."
        ),
        GoalChange::Resumed => format!("Goal resumed at revision {revision}.{going}"),
        GoalChange::NotPaused => format!(
            "Nothing was paused: the goal is active (revision {revision}). Nothing was changed."
        ),
        GoalChange::Cleared => format!("Goal cleared at revision {revision}."),
    };
    if !r.for_another {
        return said;
    }
    format!(
        "{said}\n\nThis conversation heard somebody other than its paired human. Until the paired human's words arrive again, in a turn with nobody else's, it changes no other topic's goal; a /goal is not enough."
    )
}

/// Applies a `/goal` command and answers it at `reply`, in one write (the
/// entry runs it once per journal item, [`daimon_core::Core::apply_once`]).
/// A refusal of the core (no session open yet, say) is answered too; a store
/// failure is not, and the item is applied again.
pub(crate) fn apply_goal(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    config: &Config,
    conv: &ConversationId,
    op: HumanGoal,
    author: Option<Author>,
    reply: ReturnAddress,
) -> Result<(), CoreError> {
    // Showing needs no sender; a change was checked to be the paired human's.
    let by = author.unwrap_or_else(|| human(config));
    let text = match core.human_goal(now, conv, op, by) {
        Ok(report) => goal_answer(config, &report),
        Err(err @ (CoreError::Store(_) | CoreError::Io(_))) => return Err(err),
        Err(CoreError::NoHarness(_)) => {
            "No session is open in this conversation yet. Nothing was changed.".into()
        }
        Err(err) => format!("The goal was not changed: {err}."),
    };
    core.notify(now, reply, text).map(|_id| ())
}

/// The conversation's Resume ([`daimon_core::Core::resume_or_tell`]), always
/// answered once where it was asked (`reply`): resumed, not stopped at all,
/// kept until what was stopped has ended, or refused until then. Of its goal it says that the one the
/// Stop paused goes on with it (the core), or that one paused apart from the
/// Stop stays paused, naming `/goal resume`.
pub(crate) fn resume_and_tell_goal(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    conv: &ConversationId,
    author: &Author,
    reply: ReturnAddress,
    asked: Option<Order>,
) -> Result<(), CoreError> {
    use daimon_core::model::GoalStatus;
    let paused_before = core
        .goal(conv)
        .is_some_and(|g| g.status == GoalStatus::Paused);
    let was_stopped = core.stopped(conv);
    let was_paused = core.paused(conv);
    let asked_before = core.resume_kept(conv);
    match core.resume_or_tell(now, conv, author.clone(), asked) {
        // Without a home the core could not tell it: told below.
        Ok(()) | Err(CoreError::StillStopping(..)) => {}
        Err(err) => return Err(err),
    }
    if core.stopped(conv) {
        // It waits for what was stopped, kept by the core or refused. The
        // core tells it at the conversation's home, but for one it now keeps.
        let kept = core.resume_kept(conv);
        if (asked_before || !kept) && told_at_home(core, conv, &reply) {
            return Ok(());
        }
        let why = core.waits_for(conv);
        let text = if kept {
            format!("Not resumed yet: {why}. I resume it once it has stopped.")
        } else {
            format!(
                "Not resumed: {why}. Send /resume again once it has stopped: /status says when."
            )
        };
        return core.notify(now, reply, text).map(|_id| ());
    }
    let goal = core.goal(conv).map(|g| (g.status, g.revision));
    if let Some(pause) = core.pause_of(conv) {
        let until = daimon_core::engine::people_time(pause.until);
        // Ordered after this was written, though it was read before.
        let stop = if was_stopped {
            "Its Stop is over, but you paused everything after you wrote this"
        } else {
            "Nothing was changed: you paused everything after you wrote this"
        };
        let text = format!(
            "{stop}. It goes on with the rest at {until}; /resume now takes it out before."
        );
        return core.notify(now, reply, text).map(|_id| ());
    }
    let text = match goal {
        _ if was_paused && !was_stopped => {
            "Resumed: this conversation goes on. The others stay paused until the time that was set, or /resume all."
                .to_string()
        }
        Some((GoalStatus::Paused, _)) if !was_stopped => {
            "Nothing to resume: this conversation is not stopped. Its goal is paused: /goal resume continues it."
                .to_string()
        }
        _ if !was_stopped => {
            "Nothing to resume: this conversation is not stopped. Nothing was changed.".to_string()
        }
        Some((GoalStatus::Active, revision)) if paused_before => format!(
            "Resumed. The goal the Stop paused goes on too (revision {revision})."
        ),
        Some((GoalStatus::Paused, _)) => {
            "Resumed. The goal stays paused (it was paused apart from the Stop): /goal resume continues it."
                .to_string()
        }
        _ => "Resumed.".to_string(),
    };
    core.notify(now, reply, text).map(|_id| ())
}

/// One control of the conversation. A stop withdraws the conversation's
/// requests in the ledger first (a failed write refuses the stop, which
/// stays in the journal and is applied once the ledger recovers).
pub(crate) fn control(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    conv: &ConversationId,
    op: &str,
    author: &Author,
    evidence: AuthorEvidence,
) -> Result<(), CoreError> {
    match op {
        "stop" => ledger::withdraw_requested_by(conv.as_str())
            .and_then(|()| core.stop_from(now, conv, author, Some(evidence))),
        other => Err(CoreError::Rejected(format!("unknown control {other}"))),
    }
}

/// An original with when the door took it: it may have waited in the journal
/// while this entry was down.
fn dated(mut item: Item, at: u64) -> Item {
    if let Item::Original(i) | Item::Media(i, _) | Item::Reply(i, _) = &mut item
        && let Some(envelope) = &mut i.envelope
    {
        envelope.taken_at = Some(daimon_core::ids::Timestamp(at));
    }
    if let Item::Resume { asked, .. } = &mut item {
        asked.get_or_insert(Order::core(daimon_core::ids::Timestamp(at), 0));
    }
    item
}

/// What a journal item asks, read from its entry point, kind and payload.
pub(crate) fn item(config: &Config, e: &JournalEntry) -> Item {
    let p = &e.payload;
    match (e.entry, e.kind) {
        (EntryPoint::Telegram, kind) => {
            telegram(config, p, kind == IngressKind::Control, e.is_stop())
        }
        // Also one typed in the app that an older Gateway journaled as a
        // message (SabioAstra r4 #1797-1).
        _ if e.is_stop() => Item::Control("stop".into()),
        (_, IngressKind::Control) => match p["op"].as_str() {
            // A command typed in the app with this conversation selected, as
            // the Gateway recognized it (Telegram's `x_control`).
            Some("command") if e.entry == EntryPoint::Web => {
                let name = p["command"].as_str().unwrap_or_default().to_lowercase();
                let args = p["args"].as_str().unwrap_or_default().trim();
                let id = p["client_id"].as_str().filter(|id| !id.is_empty());
                app_command(config, p, &name, args, id).unwrap_or_else(|| {
                    let what = asked(&name, args);
                    match web_return(config, p, id) {
                        Some(reply) => Item::Tell(reply, unavailable_text(&what)),
                        None => Item::Refused(format!("{what}: no reachable return")),
                    }
                })
            }
            // The human's commands from the app's control path, as Telegram's:
            // from the sender it names, answered where they were asked. No
            // other entry point speaks for the human.
            Some(
                op @ ("resume" | "renew" | "goal" | "model" | "effort" | "rename" | "icon" | "new"),
            ) => {
                if e.entry != EntryPoint::Web {
                    return Item::Refused(format!(
                        "{op} from {:?}: only the human's app or Telegram asks it",
                        e.entry
                    ));
                }
                let args = p["reason"].as_str().filter(|_| op == "renew");
                let args = args.or(p["args"].as_str()).filter(|_| op != "resume");
                let (name, id) = (format!("/{op}"), p["client_id"].as_str());
                let id = id.filter(|id| !id.is_empty());
                app_command(config, p, &name, args.unwrap_or(""), id)
                    .unwrap_or_else(|| unavailable(&format!("The control {op}")))
            }
            Some("interrupt") => match p["asked_at"].as_u64() {
                Some(at) => Item::Interrupt(at),
                None => Item::Refused("an interruption without its instant".into()),
            },
            other => unavailable(&format!("The control {}", other.unwrap_or("(none)"))),
        },
        // A DaimonApp submission (web or voice, #1785): answered in the app,
        // through the Gateway (gateway.rs).
        (EntryPoint::Web, IngressKind::Human) => web(config, p),
        // A tribe member's @mention in public Tribu (#1785): who wrote it is
        // not recorded.
        (EntryPoint::Matrix, IngressKind::Human) => tribe(config, p),
        (other, IngressKind::Human) => Item::Refused(format!(
            "a human item from {} this entry does not read",
            other.as_str()
        )),
        (entry, IngressKind::Return) => returned(config, entry, p, &e.dedup),
    }
}

/// Where the app wants the answer to a submission: the Gateway conversation
/// where the human wrote (`return.conversation`, the entry's own key when
/// absent) and the app's input id.
fn web_return(config: &Config, p: &Value, input: Option<&str>) -> Option<ReturnAddress> {
    let r = &p["return"];
    if !r.is_null() && r["surface"] != "web" {
        return None;
    }
    let conversation = r["conversation"]
        .as_str()
        .unwrap_or(&config.conversation.id)
        .to_string();
    let message = r["message"].as_str().or(input).map(str::to_string);
    Some(ReturnAddress {
        surface: Surface::Web,
        conversation,
        message,
    })
}

/// The human who wrote in the app: the id the Gateway gives (carried), or
/// the paired one (presumed).
fn app_author(config: &Config, p: &Value) -> (Author, AuthorEvidence) {
    let id = match &p["author"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    id.map_or_else(
        || (human(config), AuthorEvidence::Presumed),
        |id| {
            (
                Author::Human {
                    id: HumanId::new(id),
                },
                AuthorEvidence::Carried,
            )
        },
    )
}

/// An original of the app that says what its door said of its author, and what
/// the client that sent it said of itself (`client`).
fn evidenced(mut incoming: Incoming, evidence: AuthorEvidence, p: &Value) -> Incoming {
    let mut envelope = daimon_core::model::SurfaceEnvelope::author(evidence);
    envelope.client = daimon_core::model::ClientSurface::reported(&p["client"]);
    envelope.raw = p[crate::submit::DOOR].clone();
    incoming.envelope = Some(envelope);
    incoming
}

/// The most a file of an app original may weigh, as a Telegram file.
const MAX_WEB_FILE: u64 = 20 * 1024 * 1024;

/// The files an app original brings (`SabioAstra` r4 #1797-3): staged by the
/// Gateway beside the flag store, kept here under their digest, as a
/// Telegram file is. The text says which point the person marked on a
/// picture, and which file could not be taken: never silently dropped.
/// One of them may be read apart (`but`, its digest).
fn web_files(config: &Config, p: &Value, but: Option<&str>) -> WebFiles {
    let mut kept = Vec::new();
    let (mut marked, mut said) = (Vec::new(), Vec::new());
    let all = p["files"].as_array().into_iter().flatten();
    for f in all.filter(|f| but.is_none_or(|but| f["sha256"] != but)) {
        let name = f["name"].as_str().unwrap_or("file").to_owned();
        let at = |field: &str| f["point"][field].as_u64();
        if let (Some(x), Some(y), Some(width), Some(height)) =
            (at("x"), at("y"), at("width"), at("height"))
        {
            marked.push(format!(
                "[The person marked a point on {name}: x={x}, y={y} of its {width} by {height} pixels, from the top-left corner. A mark drawn in the picture itself is part of the picture.]"
            ));
        }
        let taken = f["sha256"]
            .as_str()
            .ok_or_else(|| {
                f["unread"]
                    .as_str()
                    .unwrap_or("it has no digest")
                    .to_owned()
            })
            .and_then(|sha| {
                let body =
                    daimon_engine_flag::read_gateway_file(&config.flag_store, sha, MAX_WEB_FILE)
                        .map_err(|e| e.to_string())?;
                media::write(&config.attachments().join(sha), &body)
                    .map_err(|e| format!("it could not be kept ({e})"))?;
                Ok(daimon_core::model::Attachment {
                    name: name.clone(),
                    media_type: f["media_type"]
                        .as_str()
                        .unwrap_or("application/octet-stream")
                        .to_owned(),
                    bytes: body.len() as u64,
                    digest: daimon_core::files::digest(&body),
                    kept_at: None,
                })
            });
        match taken {
            Ok(file) => kept.push(file),
            Err(why) => said.push(format!(
                "[A file came with this message and was not read: {name}: {why}.]"
            )),
        }
    }
    let lines = |of: &[String]| of.iter().fold(String::new(), |all, l| all + l + "\n");
    WebFiles {
        kept,
        marked: lines(&marked),
        said: lines(&said),
    }
}

/// The files of an app original, and the lines the model reads before its
/// words: where a picture was marked, which the app shows on it, and which
/// file could not be taken.
#[derive(Default)]
struct WebFiles {
    kept: Vec<daimon_core::model::Attachment>,
    marked: String,
    said: String,
}

impl WebFiles {
    fn text(&self, words: &str) -> String {
        let text = format!("{}{}{words}", self.marked, self.said);
        text.trim_end().to_owned()
    }

    /// Adds them to their original, and how much of its text the marks are.
    fn put(self, incoming: &mut Incoming) {
        if let Some(envelope) = &mut incoming.envelope {
            envelope.marked = (!self.marked.is_empty()).then_some(self.marked.len());
        }
        if !self.kept.is_empty() && incoming.kind == InputKind::Text {
            incoming.kind = InputKind::File;
        }
        incoming.attachments = self.kept;
    }
}

/// A message whose file was read. What came beside a recording of an app is in the
/// same message: the other files, and the recording itself where nothing was made of it.
pub(crate) fn finished(
    config: &Config,
    p: &Value,
    mut message: Incoming,
    brought: &Brought,
    got: media::Got,
) -> (Option<Incoming>, Option<String>) {
    if let Some(its) = brought.beside() {
        let apart = (!matches!(got, media::Got::Nothing(_))).then_some(its);
        let files = web_files(config, p, apart);
        message.text = files.text(&message.text);
        files.put(&mut message);
    }
    media::finish(message, brought, got)
}

/// A DaimonApp submission, text or voice transcript, with its files,
/// answered in the app.
pub(crate) fn web(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    let no_files = p["files"].as_array().is_none_or(Vec::is_empty);
    // A typed control journaled as a message by an older Gateway is still
    // the conversation's control (SabioAstra r4 #1797-1). What a door gave was read
    // there: here it is words.
    let by_door = daimon_engine_flag::was_read(p);
    if no_files && p["voice"] != true && !by_door {
        let id = p["client_id"].as_str().filter(|id| !id.is_empty());
        if let Some((name, args)) = typed_command(text)
            && let Some(item) = app_command(config, p, &name, args, id)
        {
            return item;
        }
    }
    // A recording is written down as one of Telegram is.
    let recording = if p["recording"] == true {
        media::recorded(&p["files"][0])
    } else if by_door {
        media::recorded_beside(p)
    } else {
        None
    };
    // What came with it is read once it is ([`finished`]), not at each look.
    let files = if recording.is_some() {
        WebFiles::default()
    } else {
        web_files(config, p, None)
    };
    let text = files.text(text);
    if text.trim().is_empty() && files.kept.is_empty() && recording.is_none() {
        return Item::Refused("a web submission with no text".into());
    }
    let Some(id) = p["client_id"].as_str().filter(|id| !id.is_empty()) else {
        return Item::Refused("a web submission without its client id".into());
    };
    let Some(address) = web_return(config, p, Some(id)) else {
        return Item::Refused("a web submission with a return this entry cannot reach".into());
    };
    let (author, evidence) = app_author(config, p);
    let mut incoming = evidenced(
        incoming(
            config,
            author,
            Surface::Web,
            &text,
            address,
            if by_door {
                daimon_engine_flag::identity(id)
            } else {
                format!("web:{id}")
            },
        ),
        evidence,
        p,
    );
    if p["voice"] == true {
        incoming.kind = InputKind::VoiceTranscript;
    }
    if let Some(recording) = recording {
        return Item::Media(Box::new(incoming), recording);
    }
    files.put(&mut incoming);
    Item::Original(Box::new(incoming))
}

/// A public Tribu @mention by a member of the tribe: an original, with
/// the Gateway's text (the request and how to answer it publicly); its answer
/// is shown in this conversation's topic, where the old engine showed it.
fn tribe(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    if text.trim().is_empty() {
        return Item::Refused("a Tribu request with no text".into());
    }
    let Some(dedup) = p["dedup"].as_str().filter(|d| !d.is_empty()) else {
        return Item::Refused("a Tribu request without its source id".into());
    };
    // The Gateway's Tribu request names no author: a member of the tribe
    // wrote it, and who is not recorded. It is kept under the tribe
    // member's own identifier, never the paired human's, with nothing said
    // of evidence: an earlier release reads it as someone who is not the
    // paired human, and so does every later reading of the record.
    let author = Author::Human {
        id: HumanId::new(daimon_core::model::TRIBE_MEMBER),
    };
    Item::Original(Box::new(incoming(
        config,
        author,
        Surface::Matrix,
        text,
        home(config, None),
        dedup.into(),
    )))
}

/// A heartbeat batch the Gateway journaled (#1785): attributed to the
/// heartbeat, never to the human; what the conversation says about it is
/// shown in its topic (the old `telegram_entry_projection` echo). Routine
/// attention (#1823): it never lifts a goal's brake or ends a goal's wait.
fn heartbeat(config: &Config, p: &Value, text: &str) -> Item {
    let Some(dedup) = p["dedup"].as_str().filter(|d| !d.is_empty()) else {
        return Item::Refused("a heartbeat batch without its key".into());
    };
    let mut batch = incoming(
        config,
        Author::Module {
            // Its messaging lane brings what others wrote (the one point
            // where the items of a Matrix inbox enter): never anybody's
            // authority here.
            name: if p["heartbeat"]["lane"] == "messaging" {
                PEER_MESSAGES.into()
            } else {
                "heartbeat".into()
            },
        },
        Surface::Internal,
        text,
        home(config, None),
        dedup.into(),
    );
    batch.wake = WakeClass::Routine;
    Item::Original(Box::new(batch))
}

/// The owner's sleep harvest (DMK session harvest): the module that asks a
/// conversation what it learned, through the owner socket entry point.
pub(crate) const HARVEST: &str = "harvest";

/// The module that brings what a microphone heard.
const HEARD: &str = "heard";

/// The one report of the being's day, which its memory (DMK) composes after the
/// last sleep and brings through the owner socket entry point, once a day.
const DAILY_REPORT: &str = "daily_report";

/// The report of the day. `wake: false`: there is nothing to judge, and it is a
/// notice in the conversation, with no turn. `wake: true`: the being judges what
/// it brings, in a routine turn whose answer is shown in the conversation, as the
/// heartbeat's. Who composes it knows which: without it, nothing is supposed.
/// Not one of [`daimon_core::model::is_routine`]: this one is there to be read.
fn daily_report(config: &Config, p: &Value, text: &str, dedup: String) -> Item {
    let place = home(config, None);
    match p["wake"].as_bool() {
        None => Item::Refused("a daily report that does not say whether it wakes".into()),
        Some(false) => Item::Tell(place, text.into()),
        Some(true) => {
            let author = Author::Module {
                name: DAILY_REPORT.into(),
            };
            let mut report = incoming(config, author, Surface::Internal, text, place, dedup);
            report.wake = WakeClass::Routine;
            Item::Original(Box::new(report))
        }
    }
}

/// What a microphone heard that calls the daimon, as the module that listens
/// brings it by the door of an alert (`daimon-engine-flag STORE heard`): routine,
/// and on somebody else's words, whoever it seems to be. It is part of the
/// conversation, so its answer goes where the conversation is, for every client
/// as the answer to a person.
fn heard(config: &Config, p: &Value, text: &str, dedup: String) -> Item {
    let heard = match serde_json::from_value(p["heard"].clone()) {
        Ok(heard) => heard,
        Err(e) => return Item::Refused(format!("something heard that does not say where: {e}")),
    };
    let author = Author::Module {
        name: format!("{HEARD}{ON_ANOTHERS_WORDS}"),
    };
    let place = home(config, None);
    let mut said = incoming(config, author, Surface::Internal, text, place, dedup);
    said.kind = InputKind::VoiceTranscript;
    said.wake = WakeClass::Routine;
    said.envelope = Some(SurfaceEnvelope {
        heard: Some(heard),
        ..Default::default()
    });
    Item::Original(Box::new(said))
}

/// A return or routed instruction for the conversation, journaled under
/// `dedup` (the key of an attention return whose payload names none).
fn returned(config: &Config, entry: EntryPoint, p: &Value, dedup: &str) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    let no_files = p["files"].as_array().is_none_or(Vec::is_empty);
    if text.trim().is_empty() && no_files {
        return Item::Refused("a return with no text".into());
    }
    if p["heartbeat"].is_object() {
        return heartbeat(config, p, text);
    }
    let Some(instruction) = p["instruction"].as_str() else {
        // An attention return (alert, inbox, mailbox) or another module's,
        // attributed to the module that names itself, from a closed list:
        // the core's alerts (#1824), and the owner's sleep harvest and daily
        // report, only through the owner's own write path (the owner socket
        // entry point: the flag store is the owner's file). Each is its own:
        // one whose payload names no key keeps the journal's, never a shared
        // one that would make later ones copies.
        let dedup = p["dedup"].as_str().unwrap_or(dedup).into();
        if p["module"] == DAILY_REPORT && entry == EntryPoint::OwnerSocket {
            return daily_report(config, p, text, dedup);
        }
        if p["module"] == HEARD && entry == EntryPoint::Alert {
            return heard(config, p, text, dedup);
        }
        if p["module"] == "alerts"
            && p["kind"] == daimon_engine_flag::notice::KIND
            && entry == EntryPoint::Alert
        {
            let text = text.into();
            return Item::Notice { dedup, text };
        }
        let module = match (p["module"].as_str(), entry) {
            (Some("alerts"), _) => "alerts",
            (Some(HARVEST), EntryPoint::OwnerSocket) => HARVEST,
            _ => "",
        };
        // What no module of ours signs (what was said in a voice dialogue, a
        // workflow's result, an inbox) may be anybody's words.
        let author = Author::Module {
            name: match module {
                "" => format!("return{ON_ANOTHERS_WORDS}"),
                known => known.into(),
            },
        };
        // A journaled alert, mailbox or heartbeat return is routine
        // attention (#1823, design §9.3): it runs as its own turn, and never
        // lifts a goal's brake or ends a goal's wait. Another conversation's
        // or agent's return stays evidence a goal may wait for.
        //
        // A harvest question is routine too, and its answer is for the
        // harvest alone: an internal return address (never a person's
        // surface), so the core publishes nothing to anyone and runs it as
        // its own turn; the harvest reads the answer from the core's record.
        let mut incoming = original(config, author, Surface::Internal, text, None, dedup);
        if module == HARVEST
            || matches!(
                entry,
                EntryPoint::Alert | EntryPoint::Mailbox | EntryPoint::Heartbeat
            )
        {
            incoming.wake = WakeClass::Routine;
        }
        return Item::Original(Box::new(incoming));
    };
    let dedup = format!("instruction:{instruction}");
    match (p["obligation"].as_str(), p["from"].as_str()) {
        // The old engine refuses it first, with the reason.
        (Some(_), Some(_)) if !config.cross_engine => {
            Item::Refused("a session request while coordination is off".into())
        }
        // A session request of another conversation: attributed to it, never
        // to the human; its answer returns as a ledger event (ledger.rs).
        (Some(_), Some(_)) => match serde_json::from_value(p.clone()) {
            Ok(request) => Item::Request(Box::new(request)),
            Err(e) => Item::Refused(format!("a session request this entry cannot read: {e}")),
        },
        // The human's message routed to this topic from DaimonApp (#1785):
        // answered in the app, through the Gateway, at the origin it names.
        _ if p["return"]["surface"] == "web" => match web_return(config, p, None) {
            Some(address) => {
                // A command typed with this Topic selected is the command,
                // as with none selected, never words for the model.
                if let Some(item) = typed_command(text)
                    .filter(|_| no_files)
                    .and_then(|(name, args)| app_command(config, p, &name, args, None))
                {
                    return item;
                }
                let (author, evidence) = app_author(config, p);
                let files = web_files(config, p, None);
                let text = files.text(text);
                let mut incoming = evidenced(
                    incoming(config, author, Surface::Web, &text, address, dedup),
                    evidence,
                    p,
                );
                files.put(&mut incoming);
                Item::Original(Box::new(incoming))
            }
            None => Item::Refused(format!("a routed instruction {dedup} with no return")),
        },
        // The human's message routed to this topic from another Telegram
        // topic: this entry has no path to publish its answer at that origin,
        // and answering elsewhere would be the wrong destination. The old
        // engine cancels such routes before they reach here
        // (`routing::dispatch`); one that does is refused and logged.
        _ => Item::Refused(format!(
            "a routed instruction {dedup}: no answer path to its origin"
        )),
    }
}

/// Whether an update is a person's picture or sound of an album.
fn album(u: &Value) -> bool {
    let m = &u["message"];
    m["media_group_id"].is_string() && m["from"]["is_bot"] != true && media::brought(m).is_some()
}

/// A button pressed in this conversation's own topic. Those of `/pending`
/// carry the command they stand for, from whoever pressed them; of the old
/// engine's, the ones of its list open the one there is now.
fn pressed(config: &Config, q: &Value) -> Item {
    let m = &q["message"];
    let at = (m["chat"]["id"].as_i64(), m["message_thread_id"].as_i64());
    let home = config.conversation.telegram();
    // Without a Topic, it is the one whose journal it is in: the Gateway read
    // it from the button.
    if home.is_none_or(|(c, t)| (at.0, at.1.unwrap_or(t)) != (Some(c), t)) {
        return Item::Refused("a button of another chat or thread".into());
    }
    let by = q["from"]["id"].as_i64().map(|id| Author::Human {
        id: HumanId::new(id.to_string()),
    });
    let reply = self::home(config, m["message_id"].as_i64());
    let data = q["data"].as_str().unwrap_or_default();
    let carried = pending::pressed(data);
    // The Topic the button itself says, whatever the press or its journal do.
    if let Some((_, Some(topic))) = carried
        && home.is_none_or(|(_, t)| topic != t.to_string())
    {
        return Item::Refused("a button of another chat or thread".into());
    }
    let args = match (carried, data.split(':').next()) {
        (Some((args, _)), _) => args,
        (None, Some("qpending" | "qpage")) => "",
        (None, Some("qhistory")) => "history",
        (None, Some("hp" | "q" | "qopen")) => {
            let text = "That button is of the old list. Nothing was changed; /pending shows what waits for you now.\nEse botón es de la lista vieja. No se cambió nada; /pending muestra lo que te espera ahora.";
            return Item::Tell(reply, text.into());
        }
        _ => return Item::Tell(reply, unavailable_text("This button")),
    };
    command(config, pending::COMMAND, args, by, reply)
        .unwrap_or_else(|| Item::Refused("a button with no command".into()))
}

/// A Telegram update journaled by the old engine for this conversation.
fn telegram(config: &Config, u: &Value, control: bool, stop: bool) -> Item {
    if u["callback_query"].is_object() {
        return pressed(config, &u["callback_query"]);
    }
    let m = message_of(u);
    let home = config.conversation.telegram();
    let at = (m["chat"]["id"].as_i64(), m["message_thread_id"].as_i64());
    if home.is_none_or(|(c, t)| at != (Some(c), Some(t))) {
        return Item::Refused("a Telegram update of another chat or thread".into());
    }
    let Some(update) = u["update_id"].as_i64() else {
        return Item::Refused("a Telegram update without an id".into());
    };
    if m["forum_topic_edited"].is_object() {
        return edited(config, m);
    }
    let text = m["text"]
        .as_str()
        .or_else(|| m["caption"].as_str())
        .unwrap_or_default();
    // [`JournalEntry::is_stop`]: a bare command, or a stop order that the
    // Gateway recognized.
    if stop {
        return Item::Control("stop".into());
    }
    // The operation in `x_control` is the old engine's own recognition of a
    // command or a typed stop. State changes only on it, applied as it is: an
    // update without it is an ordinary message, whatever its text or caption
    // says (switch-on requires a Gateway that records it; review r3).
    // What a person forwards is quoted: it commands nothing, whatever it says.
    let forwarded = u["forwarded_origin"].is_object();
    let none = Value::Null;
    let c = if forwarded { &none } else { &u["x_control"] };
    if let Some(name) = c["command"].as_str() {
        let name = name.to_lowercase();
        let args = c["args"].as_str().unwrap_or_default().trim();
        let sender = m["from"]["id"].as_i64().map(|id| Author::Human {
            id: HumanId::new(id.to_string()),
        });
        let reply = self::home(config, m["message_id"].as_i64());
        let mut item = command(config, &name, args, sender, reply)
            .unwrap_or_else(|| unavailable(&asked(&name, args)));
        if let Item::Resume { asked, .. } = &mut item {
            *asked = daimon_core::model::SurfaceEnvelope::telegram(u).order;
        }
        return item;
    }
    // A control the old engine did not name: no state change. It journals the
    // members of an album as controls too (#1554).
    if control && !album(u) && !forwarded {
        return unavailable("This control");
    }
    let from = m["from"]["id"].as_i64();
    let author = from.map_or_else(
        || human(config),
        |id| Author::Human {
            id: HumanId::new(id.to_string()),
        },
    );
    let brought = media::brought(m);
    if brought.is_none() && text.trim().is_empty() {
        return Item::Refused("a Telegram update with no content".into());
    }
    let paired = author == human(config);
    let mut quoted = quoted(u);
    let kind = match quoted.take_if(|_| brought.is_none()) {
        Some(quoted) => InputKind::QuotedReply { quoted },
        None => InputKind::Text,
    };
    let mut incoming = original(
        config,
        author,
        Surface::Telegram,
        text,
        m["message_id"].as_i64(),
        format!("tg:{update}"),
    );
    incoming.kind = kind;
    // The surface's envelope (crosscheck 7f, #1580), as the test entry keeps it.
    let mut envelope = daimon_core::model::SurfaceEnvelope::telegram(u);
    envelope.author = Some(if from.is_some() {
        AuthorEvidence::Carried
    } else {
        AuthorEvidence::Presumed
    });
    envelope.quoted = quoted;
    incoming.envelope = Some(envelope);
    match brought {
        // What anyone sends in this conversation's own chat and thread is
        // read (Nicolás, 2026-12-19); the old engine read only its human's.
        Some(brought) => Item::Media(Box::new(incoming), brought),
        None => match answers(m).filter(|_| paired && !forwarded) {
            Some(item) => Item::Reply(Box::new(incoming), item),
            None => Item::Original(Box::new(incoming)),
        },
    }
}

/// The one that waits, or waited, for the person which the message of a bot
/// that this one replies to names.
fn answers(m: &Value) -> Option<String> {
    let to = &m["reply_to_message"];
    let text = to["text"]
        .as_str()
        .filter(|_| to["from"]["is_bot"] == true)?;
    pending::view(text)?.item()
}

/// What the message replies to: as the Gateway kept it where its own fields do
/// not say it (`quoted`: part of a text, a file), else the text, the caption
/// or the sticker of the message replied to.
fn quoted(u: &Value) -> Option<String> {
    let reply = &message_of(u)["reply_to_message"];
    let said = |v: &Value| {
        v.as_str()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
    };
    said(&u["quoted"])
        .or_else(|| said(&reply["text"]))
        .or_else(|| said(&reply["caption"]))
        .or_else(|| {
            let emoji = reply["sticker"].as_object()?.get("emoji").and_then(said);
            Some(emoji.map_or_else(|| "[sticker]".into(), |e| format!("[sticker {e}]")))
        })
}

/// The topic's name or icon changed. What the bot changed itself (a `/rename`,
/// an `/icon`) comes back this way too and is nobody's doing here; anybody
/// else's change but the paired human's is not taken either.
fn edited(config: &Config, m: &Value) -> Item {
    let from = &m["from"];
    let by = from["id"].as_i64().map(|id| Author::Human {
        id: HumanId::new(id.to_string()),
    });
    if from["is_bot"] == true || by.is_none_or(|by| by != human(config)) {
        return Item::Refused("the topic was not changed by the paired human".into());
    }
    let edit = &m["forum_topic_edited"];
    let name = edit["name"].as_str().filter(|n| !n.trim().is_empty());
    Item::Edited {
        name: name.map(str::to_string),
        icon: edit["icon_custom_emoji_id"].as_str().map(str::to_string),
    }
}

/// An original with the return address given.
fn incoming(
    config: &Config,
    author: Author,
    surface: Surface,
    text: &str,
    return_address: ReturnAddress,
    dedup: String,
) -> Incoming {
    Incoming {
        conversation: ConversationId::new(&config.conversation.id),
        author,
        surface,
        kind: InputKind::Text,
        text: text.to_string(),
        attachments: Vec::new(),
        return_address,
        audience: Audience::Everyone,
        dedup: Some(dedup),
        envelope: None,
        wake: WakeClass::Evidence,
    }
}

/// An original of the conversation; its answer goes to its home
/// (replying to `message` when given), except an attributed request, whose
/// answer stays internal and returns through the ledger.
fn original(
    config: &Config,
    author: Author,
    surface: Surface,
    text: &str,
    message: Option<i64>,
    dedup: String,
) -> Incoming {
    let id = &config.conversation.id;
    let internal = matches!(author, Author::Module { .. } | Author::Session { .. });
    Incoming {
        conversation: ConversationId::new(id),
        author,
        surface,
        kind: InputKind::Text,
        text: text.to_string(),
        attachments: Vec::new(),
        return_address: if internal {
            ReturnAddress {
                surface: Surface::Internal,
                conversation: id.clone(),
                message: message.map(|m| m.to_string()),
            }
        } else {
            home(config, message)
        },
        audience: Audience::Everyone,
        dedup: Some(dedup),
        envelope: None,
        wake: daimon_core::model::WakeClass::Evidence,
    }
}

#[cfg(test)]
#[path = "../tests/unit/ingress.rs"]
mod tests;
