//! The paired human's integrator stream for a conversation this core serves
//! (#1827): what DaimonApp and the Mini App read of it.
//!
//! The dashboard reads one per-human stream, `integrator_stream` in the old
//! Gateway's store, and shows each topic as a filter over it. A conversation
//! that moved here stops writing there, so it vanished from the app. With
//! `app_stream` set, this writer records the conversation's originals,
//! replies and statuses in that same table, under this core's own source
//! names (`core_originals`, `core_deliveries`, `core_turns`), with the
//! paired human and the old store's session of the conversation's key. The
//! stream keeps one sequence, so the app's cursor, its pages and its topic
//! filter need nothing new.
//!
//! - **Only what the human sees.** The rows are those of the paired human's
//!   binding of the topic: the session the human created and may still use
//!   (the dashboard's own binding). Only what was shown in the topic is
//!   projected: the people's messages posted there, the answers and notices
//!   posted there for everyone or for that human. An internal request (a
//!   session's, a module's, a consultation's), a return to a conversation
//!   or a part for another human is never copied, whatever the app hides.
//! - **What a peer wrote over Matrix is the peer's.** The mail that the
//!   Gateway's messaging lane brings (one batch, an internal original, with
//!   every message and its author) is written message by message, each with
//!   role `peer` and its author, never the batch nor its policy. The answer
//!   to a request, in a batch, is one more. The key is the message's own id,
//!   so one that comes as both, in another batch, or by a restart, is there
//!   once. An answer that the conversation reads with its own tools never
//!   reaches the core as an original: it has no row, and the Gateway's card
//!   shows it. This entry reads nothing of the Gateway's store for it: the
//!   stream says what reached the core (#1787). A Tribu request is a peer's original with
//!   its phases, since it is answered in the topic. What another body asks
//!   (`/we`) is a request: it is shown where the person wrote it.
//! - **What the being sent over Matrix is there as such.** The echo of each
//!   message to the tribe, to another being or to its other bodies
//!   (`matrix_publication`, #1829) is one row, whole once its parts are committed, under the send it echoes: a
//!   retry or a restart adds nothing. It is owed, and kept in its journal,
//!   until that row has these words, all of them; while something else has its
//!   place, `app_stream` says so. It is a `notice` with `sent: "matrix"`,
//!   and names no turn: it answers nobody and completes nothing. Its words say
//!   to whom it went.
//! - **Only what this core made.** An original, turn or delivery a handover
//!   translated from the old engine is already in the stream under the old
//!   engine's sources; only ids of this core's own id space are written.
//! - **Not what the Gateway shows itself.** A DaimonApp original and the
//!   answers on its `web` surface are recorded by the Gateway, which is
//!   their backend (`gateway.rs`, #1785): neither is written here. The
//!   exception is what was asked in the app with this topic selected: the
//!   Gateway shows its answer in the general (`#Topic: ...`), under the
//!   general's session, so the reply is written here for the topic's view.
//! - **Once, and never another's.** Every key starts with the paired human
//!   and the conversation (`HUMAN/CHAT:THREAD/LOCAL`): each core counts its
//!   own ids from 1, and the table's unique `(source, key, kind)` spans
//!   every topic. A row is inserted or found: found as it is, it is a replay
//!   (a restart writes the history again and changes nothing); found
//!   different, it is a conflict, told and not taken as written. A status
//!   is keyed by what it says and the attempt's turn (`ID:PHASE:TURN`), so
//!   a retry in a later turn is recorded, not folded into the first.
//! - **Only what was seen, and only its own answer completes.** A reply is
//!   written once Telegram acknowledged it (or the human settled it as
//!   seen); a pending, uncertain or dismissed one is not. An original is
//!   answered by its own publication receipt, the last part of its answer
//!   acknowledged, in a status of its own (`ID:answered:TURN`); a reply to
//!   another message, a shared turn or a notice completes nothing. A reply
//!   carries its turn only when it answers (an answer, a file of it), and
//!   nothing that can change after it is written: the originals it covers
//!   can grow (a steer acknowledged late), so they are not part of it.
//! - **As it happens.** What a turn says while it runs is written once
//!   Telegram has it, as a `progress` reply that answers nothing: it keeps its
//!   key and stays as it was written when it proves to be a part of the answer.
//!   Where that same delivery is the last text of its turn, a status
//!   (`ID:answer`) says once that it is the answer; the texts before it were
//!   only said on the way. An answer sent as a message of its own has its own
//!   row, also where its words were there as said on the way: they are there
//!   twice, and only one of them is the answer. The words are never compared
//!   to know which it was. An answer given at two places of the
//!   conversation is told as an earlier release does, and not named: which of its
//!   deliveries is the answer is for who makes them to say (#1787). Answers of before the first start of a release that
//!   does so stay as they were told. After the turn none is written any more. A step of
//!   the goal is told to run from its start, though it said nothing yet.
//! - **Settled by hand is said so.** An answer whose acknowledgement was lost
//!   and that a person settled as seen, or dismissed, ends the wait of its
//!   original (#1861), with `by_hand` in the status: never a receipt of
//!   Telegram. A dismissed reply stays out, and its original unconfirmed.
//! - **Whole, and with its files.** `text` keeps its bound; what is longer says
//!   `cut` and its size in characters (`chars`), and is whole in the column `whole` of the same row (an older
//!   Gateway ignores a column, and stops an export for a table it does not
//!   know). `files` names what came with it: name, type, size and digest, the
//!   bytes being beside the flag store for a time.
//! - **From where it was switched on.** The table keeps one sequence and the
//!   app shows it in that order, so a history written late would be its
//!   newest rows, before every other topic's recent ones. What was settled
//!   before the switch is never written (`stream_point.rs`).
//! - **In the order of the being too** (`daimon-stream`, #1787). Each row goes
//!   also to the one index that the being has of all its conversations, with the
//!   number that it has here and, in place of its words, the document of this
//!   core that has them. Whoever serves the apps will read it in place of this
//!   table, which ends when nothing reads it any more. The table is written
//!   first and alone counts: the index takes what it lacks with the next write,
//!   and a start gives it all that the table has of this conversation, so a time
//!   served by a release that does not know it leaves no hole.
//! - **Never the old engine's sources.** Only the read model is written: no
//!   table the Gateway acts on (its Telegram outbox, its turns) is touched.
//!
//! Without `app_stream`, or while the old store has no session of the
//! conversation's key bound to the paired human, nothing is written and the conversation serves as
//! before.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use daimon_core::Core;
use daimon_core::files::MAX_FILE_BYTES;
use daimon_core::host::HostHandle;
use daimon_core::ids::{OriginalId, Timestamp, TurnId};
use daimon_core::model::{
    Audience, Author, ConsultationState, Delivery, DeliveryKind, DeliveryState, PEER_MESSAGES,
    ResolveAction, Surface, TRIBE_MEMBER, TurnResult, anothers, whose_turn,
};
use daimon_core::observe::{Observation, OriginalView, TurnView};
use daimon_stream::{Index, Line, Words};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::publication::{Echo, Echoes};
use crate::stream_point::{Point, Switch, Told};
use crate::{Config, call, media};

/// What the stream keeps of a text, as the old engine's triggers do; the
/// core keeps the whole text.
pub(crate) const TEXT_BOUND: usize = 4000;

/// Where the stream is written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppStream {
    /// The old Gateway's store, which the dashboard reads
    /// (`telegram.sqlite3`). It is never created here.
    pub store: PathBuf,
}

/// One stream row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    /// `original`, `reply` or `status`.
    pub kind: &'static str,
    /// This core's source name.
    pub source: &'static str,
    /// The row's key within its source and kind.
    pub key: String,
    /// When it happened (ms), for the order of a history written at once.
    pub at: u64,
    /// The text, bounded.
    pub text: Option<String>,
    /// The whole text, if it fills the bound.
    pub whole: Option<String>,
    /// What the app reads beside the text.
    pub doc: Value,
    /// Keys of this source and kind that decide whether it is written.
    pub only: Only,
    /// The document of this core that has its words. None: it has none, or no
    /// document has them (an echo).
    pub words: Option<Document>,
}

/// A document of this core: its kind, its id and, of a batch of messages,
/// which one.
pub(crate) type Document = (&'static str, String, Option<String>);

/// When a row is written, by what the app already has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Only {
    #[default]
    Always,
    /// Not if one of these is there: the words of an answer, as an earlier
    /// release left them.
    Without(Vec<String>),
    /// Not if the Gateway already shows this message of the app here, as it
    /// does with what was said by voice.
    Unless(String),
    /// Only if this reply was written as said on the way.
    Proves(String),
    /// Only if this one is there: the end of a turn that was told to run. The
    /// same row comes later as `Always` when the turn has something to show.
    With(String),
}

impl Row {
    fn id(&self) -> (&'static str, String, &'static str) {
        (self.source, self.key.clone(), self.kind)
    }

    /// Whether it is an echo ([`sent`]). It is owed until its own row is
    /// there, so what is known of its key never stands for it.
    fn echo(&self) -> bool {
        self.doc["sent"] == "matrix"
    }
}

/// Whether an id was made by this core (`PREFIX-SPACE0000000000`), not
/// translated from another engine by a handover. The number is padded to ten
/// digits and longer once it needs more, as a counter that a handover
/// continued does from its first id.
pub(crate) fn made_here(id: &str, space: &str) -> bool {
    id.split_once('-').is_some_and(|(prefix, rest)| {
        !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_lowercase())
            && rest.strip_prefix(space).is_some_and(|n| {
                n.bytes().all(|b| b.is_ascii_digit())
                    && (n.len() == PADDED || n.len() > PADDED && !n.starts_with('0'))
            })
    })
}

/// The number of an id of the core, from its sequence: all its digits.
pub(crate) fn number(id: &str) -> Option<u64> {
    let digits = &id[id.trim_end_matches(|c: char| c.is_ascii_digit()).len()..];
    (digits.len() >= PADDED).then(|| digits.parse().ok())?
}

/// The digits an id's number is padded to (`Core::next_id`).
const PADDED: usize = 10;

fn bounded(text: &str) -> String {
    text.chars().take(TEXT_BOUND).collect()
}

/// The text of a message as its row has it, and whole if that cuts it. Its
/// `doc` says so, and names its files.
fn message<'a>(
    text: &str,
    files: impl Iterator<Item = (&'a String, &'a String, u64, &'a String)>,
    doc: &mut Value,
) -> (Option<String>, Option<String>) {
    let files: Vec<_> = files
        .map(|(name, media_type, bytes, digest)| {
            json!({"name": name, "media_type": media_type, "bytes": bytes, "sha256": bare(digest)})
        })
        .collect();
    if !files.is_empty() {
        doc["files"] = files.into();
    }
    let chars = text.chars().count();
    if chars > TEXT_BOUND {
        doc["cut"] = true.into();
        doc["chars"] = chars.into();
    }
    // One that fills the bound too: nothing else tells it from a cut one that
    // an earlier release wrote.
    let whole = (chars >= TEXT_BOUND).then(|| text.to_owned());
    (Some(bounded(text)), whole)
}

fn bare(digest: &str) -> &str {
    digest.trim_start_matches("sha256:")
}

/// How the answer of an original ended if a person settled a part of it, whose
/// acknowledgement was lost, and nothing of it is open: `settled` as seen, or
/// `dismissed`. With when the last of it was written.
fn by_hand(obs: &Observation, id: &OriginalId) -> Option<(&'static str, u64)> {
    let (mut hand, mut last) = (None, 0);
    let answers = |d: &&Delivery| {
        matches!(d.kind, DeliveryKind::Answer | DeliveryKind::File) && d.covers.contains(id)
    };
    for d in obs.deliveries.iter().filter(answers) {
        let at = match &d.state {
            DeliveryState::Published { at, .. } => at.0,
            DeliveryState::Resolved { action } => {
                if *action == ResolveAction::Dismissed {
                    hand = Some("dismissed");
                }
                hand = hand.or(Some("settled"));
                d.created_at.0
            }
            _ => return None,
        };
        last = at.max(last);
    }
    hand.map(|hand| (hand, last))
}

/// The time as the old triggers write it (`%Y-%m-%dT%H:%M:%fZ`).
pub(crate) fn stamp(ms: u64) -> String {
    let full = Timestamp(ms).rfc3339();
    format!("{}Z", full.get(..23).unwrap_or(&full))
}

/// What the app calls a message that `human` wrote in it, and the field that
/// says it: the app's own id, or that of the instruction the Gateway made of it
/// for the Topic that was selected. None for what anybody else wrote.
fn asked_in_app<'a>(
    o: &'a daimon_core::observe::OriginalView,
    human: &str,
) -> Option<(&'static str, &'a str)> {
    if !matches!(&o.author, Author::Human { id } if id.0 == human) {
        return None;
    }
    let (door, id) = o.dedup.as_deref()?.split_once(':')?;
    match door {
        "web" => Some(("event_id", id)),
        "instruction" => Some(("instruction", id)),
        _ => None,
    }
}

/// The phase name the app's stream reader knows for a core outcome.
fn phase(outcome: &str) -> &str {
    match outcome {
        "in_flight" => "accepted",
        "settled" => "answered",
        "held" => "retained",
        "reconciliation" | "unanswered" => "uncertain",
        other => other,
    }
}

/// The turn status the app's stream reader knows.
fn turn_status(state: &str, result: Option<&TurnResult>) -> &'static str {
    match (state, result) {
        (_, Some(TurnResult::Completed { .. })) => "completed",
        (_, Some(TurnResult::Interrupted { .. })) => "interrupted",
        (_, Some(TurnResult::RefusedBeforeWork { .. } | TurnResult::Uncertain)) => "failed",
        ("withdrawn", _) => "cancelled",
        _ => "running",
    }
}

/// Whether a delivery is shown to `human`: one for everyone in the topic,
/// or one for that human alone. Never one for a conversation (an internal
/// return) or for another human.
pub(crate) fn visible_to(audience: &Audience, human: &str) -> bool {
    match audience {
        Audience::Everyone => true,
        Audience::Human { id } => id.0 == human,
        Audience::Conversation { .. } => false,
    }
}

/// Where the Gateway's note for the model starts, after the words of a Tribu
/// request (`tribe_text`, `src/app/new_core.rs`): the app shows the words. It
/// is the last one: words that quote it are before, and the record inside the
/// note is JSON, with no line break as it is.
const TRIBE_NOTE: &str = "\n\n[This is the paired human's own deliberate @ request";

/// What a peer wrote over Matrix, by whichever way it came: the same row, under
/// the message's own id. Without its words, or its author, it is none.
fn peer(o: &OriginalView, id: &str, offer: &Value, home: &str) -> Option<Row> {
    let (author, said) = (&offer["author"], &offer["text"]);
    let said = said.as_str().filter(|t| !t.trim().is_empty())?;
    let author = author["being_ref"].as_str()?;
    // Nothing of how it came: the same message can come in another way.
    let mut doc = json!({"channel": "matrix", "role": "peer", "author": author,
        "message_id": id, "conversation": home, "engine": "new"});
    let (text, whole) = message(said, std::iter::empty(), &mut doc);
    Some(Row {
        kind: "original",
        source: "core_originals",
        key: format!("matrix:{id}"),
        at: o.receipts.reception.0,
        text,
        whole,
        doc,
        only: Only::Always,
        words: Some(("original", o.id.0.clone(), Some(id.to_owned()))),
    })
}

/// What peers wrote over Matrix in a batch of the messaging lane, a row for
/// each message. The batch is the Gateway's (`batch_text`, `src/app/new_core.rs`):
/// a heading, its policy and one JSON object, whose offers have their source
/// inlined: a mail of the inbox, or the answer to a request.
fn peers(o: &OriginalView, home: &str) -> Vec<Row> {
    let batch = (o.text.match_indices("\n\n{\n"))
        .filter_map(|(at, _)| {
            let mut found = serde_json::Deserializer::from_str(&o.text[at..]).into_iter::<Value>();
            found.next()?.ok()
        })
        .find(|v| (v["schema"].as_str()).is_some_and(|s| s.starts_with("daimon.heartbeat-batch/")));
    let offers = batch.as_ref().and_then(|b| b["offers"].as_array());
    (offers.into_iter().flatten())
        .filter_map(|offer| {
            let key = offer["key"].as_str()?;
            let id = (key.strip_prefix("matrix-inbox:")).or_else(|| key.strip_prefix("matrix:"))?;
            peer(o, id, &offer["source"], home)
        })
        .collect()
}

/// Says who each peer is, for those that the owner named, and whom each
/// answer to one of them is for.
fn name_peers(rows: &mut [Row], names: &std::collections::BTreeMap<String, String>) {
    for row in rows.iter_mut() {
        let doc = if row.doc["role"] == "peer" {
            &mut row.doc
        } else if row.doc["asked_by"]["kind"] == "being" {
            &mut row.doc["asked_by"]
        } else {
            continue;
        };
        if let Some(name) = doc["author"].as_str().and_then(|a| names.get(a)) {
            // The registry has only small letters.
            let mut rest = name.chars();
            let first = rest.next().into_iter().flat_map(char::to_uppercase);
            doc["name"] = first.chain(rest).collect::<String>().into();
        }
    }
}

/// How the app is told whose something is that is not the person's.
fn presented(author: &Author) -> Value {
    match author {
        Author::Session { id, name, .. } => {
            json!({"kind": "topic", "conversation": id, "name": name})
        }
        Author::Module { name } if daimon_core::model::is_routine(name) => {
            json!({"kind": "heartbeat"})
        }
        _ => json!({"kind": "being"}),
    }
}

/// Whose it is that one delivery says, if it is not the person's.
pub(crate) fn asked_by(obs: &Observation, home: &str, d: &Delivery) -> Option<Value> {
    // A notice is for whoever reads the conversation: what waits for the
    // person comes as one, whoever's turn it was.
    if d.kind == DeliveryKind::Notice {
        return None;
    }
    for_others(obs, home).remove(d.turn.as_ref()?)
}

/// The turns that serve only others, each with whose it is: another
/// conversation, another being, or the heartbeat. What such a turn says is not
/// said to the person. What a request of its own brought back is of whom that
/// request was made for. A turn that serves the person too, a step of the goal,
/// or one that has anything of which that is not known goes on with the person.
fn for_others(obs: &Observation, home: &str) -> HashMap<TurnId, Value> {
    let originals: HashMap<_, _> = obs.originals.iter().map(|o| (&o.id, o)).collect();
    let mut brought = HashMap::new();
    for c in &obs.consultations {
        let returns = c.commission.iter().flat_map(|m| &m.returns);
        let last = match &c.state {
            ConsultationState::Returned { original } | ConsultationState::Expired { original } => {
                Some(original)
            }
            ConsultationState::Open => None,
        };
        brought.extend(returns.chain(last).chain([&c.request]).map(|id| (id, c)));
    }
    let whose = |id: &OriginalId| {
        if let Some(c) = brought.get(id) {
            return Some((c.whose()?, None));
        }
        let o = *originals.get(id)?;
        let by = anothers(&o.author, o.surface, o.obligation.is_some())?;
        Some((by, Some(o)))
    };
    let of = |t: &TurnView| {
        let (by, o) = whose_turn(t.originals.iter().map(whose))?;
        let mut who = presented(&by);
        let wrote = o.filter(|_| matches!(&by, Author::Module { name } if name == PEER_MESSAGES));
        if let Some(o) = wrote {
            let mut wrote = peers(o, home).into_iter().map(|r| r.doc["author"].clone());
            let first = wrote.next();
            if let Some(one) = first.filter(|one| wrote.all(|a| a == *one)) {
                who["author"] = one;
            }
        }
        Some(who)
    };
    let turns = obs.turns.iter().filter(|t| !t.continuation);
    turns.filter_map(|t| Some((t.id.clone(), of(t)?))).collect()
}

/// Whether it is the last text of its turn, or a piece of it. The core makes
/// all that a turn said on the way parts of its result, and only the last one
/// is what the person waits for: the others stay where they were said.
fn is_last(all: &[Delivery], d: &Delivery) -> bool {
    let beside = |x: &&Delivery| {
        x.kind == d.kind
            && x.late.is_none()
            && x.turn == d.turn
            && x.audience == d.audience
            && (x.destination.surface, &x.destination.conversation)
                == (d.destination.surface, &d.destination.conversation)
    };
    (all.iter().filter(beside))
        .find(|x| x.part + 1 == x.parts)
        .is_some_and(|last| last.id == d.id || d.said.is_some() && last.said == d.said)
}

/// When it was seen: Telegram acknowledged it, or the human settled it as seen.
fn seen_at(d: &Delivery) -> Option<u64> {
    match &d.state {
        DeliveryState::Published { at, .. } => Some(at.0),
        DeliveryState::Resolved {
            action: ResolveAction::Settled,
        } => Some(d.created_at.0),
        _ => None,
    }
}

/// The turns whose answer is given at two places of the conversation: a message
/// that was read late gets it again where it was written, split in its own way.
/// The stream has each delivery, and does not say which of them is the answer:
/// they are told as an earlier release tells them, and none is named.
fn at_two_places<'a>(all: impl Iterator<Item = &'a Delivery>) -> HashSet<&'a TurnId> {
    let mut first = HashMap::new();
    let mut two = HashSet::new();
    for d in all.filter(|d| d.kind == DeliveryKind::Answer && d.late.is_none()) {
        let Some(turn) = &d.turn else { continue };
        let place = (
            d.destination.surface,
            &d.destination.conversation,
            &d.audience,
        );
        if *first.entry(turn).or_insert(place) != place {
            two.insert(turn);
        }
    }
    two
}

/// How an earlier release tells an answer: not where its words were there while
/// its turn ran.
fn unless_said(obs: &Observation, d: &Delivery) -> Only {
    let words: Vec<_> = (obs.deliveries.iter())
        .filter(|x| x.kind == DeliveryKind::Progress && x.turn == d.turn && x.text == d.text)
        .map(|x| x.id.0.clone())
        .collect();
    if words.is_empty() {
        Only::Always
    } else {
        Only::Without(words)
    }
}

/// Leaves the answers of before `since` as an earlier release told them: none
/// is named, and one whose words were there while its turn ran has no row.
fn as_before(rows: &mut Vec<Row>, obs: &Observation, since: &Point) {
    let old: HashMap<&str, &Delivery> = (obs.deliveries.iter())
        .filter(|d| d.kind == DeliveryKind::Answer && !since.told(&d.id.0))
        .map(|d| (d.id.0.as_str(), d))
        .collect();
    let named = |r: &Row| {
        r.doc["answer"]
            .as_str()
            .is_some_and(|id| old.contains_key(id))
    };
    rows.retain(|r| (r.kind, r.source) != ("status", "core_deliveries") || !named(r));
    for r in (rows.iter_mut()).filter(|r| (r.kind, r.source) == ("reply", "core_deliveries")) {
        if let Some(d) = old.get(r.key.as_str()) {
            r.only = unless_said(obs, d);
        }
    }
}

/// The rows of the conversation `home` in an observation, as the paired
/// `human` sees them: the people's messages posted in the topic (with
/// their phase, per attempt), what peers wrote over Matrix, the replies
/// posted there that the human may see, and the statuses of the turns that
/// serve or answer them, in the order they happened. Nothing internal is
/// projected: no module, session or consultation original, no return to a
/// conversation, no part for another human, no turn that serves only those
/// (#1849 review).
///
/// `in_app`: the being is only in the app, where what the person wrote is
/// part of the conversation as in a topic. One that is on Telegram too leaves
/// that to the Gateway.
pub(crate) fn rows(
    obs: &Observation,
    home: &str,
    space: &str,
    human: &str,
    now: Timestamp,
    in_app: bool,
) -> Vec<Row> {
    let mut out = Vec::new();
    let mut received = std::collections::HashMap::new();
    let mut seen_turns = HashSet::new();
    let mut of_app = HashSet::new();
    let others = for_others(obs, home);
    for o in &obs.originals {
        // A person's message in the topic itself: everyone there saw it.
        // On Matrix, a member of the tribe: never the paired human, whatever
        // identifier an earlier entry kept it under.
        let person = matches!(o.author, Author::Human { .. });
        let tribe = person && o.surface == Surface::Matrix;
        let posted = person && o.surface == Surface::Telegram || tribe;
        if o.conversation.0 != home || !made_here(&o.id.0, space) {
            continue;
        }
        if matches!(&o.author, Author::Module { name } if name == PEER_MESSAGES) {
            out.extend(peers(o, home));
        }
        let asked = (in_app && o.surface == Surface::Web)
            .then(|| asked_in_app(o, human))
            .flatten();
        if asked.is_some() {
            of_app.extend(o.attempts.iter().map(|a| &a.turn));
        } else if !posted {
            continue;
        }
        let at = o.receipts.reception.0;
        received.insert(o.id.clone(), at);
        // The same message given again: they wrote it once.
        if o.again.is_some() {
            seen_turns.extend(o.attempts.iter().map(|a| a.turn.clone()));
            continue;
        }
        let update = o
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("tg:"))
            .and_then(|n| n.parse::<i64>().ok());
        let mut doc = json!({"channel": format!("telegram:{home}"), "role": "human",
            "input_id": o.id.0, "update_id": update, "conversation": home, "engine": "new",
            "voice": matches!(o.kind, daimon_core::model::InputKind::VoiceTranscript)});
        if tribe {
            (doc["channel"], doc["role"]) = ("matrix".into(), "peer".into());
            doc["author"] = TRIBE_MEMBER.into();
        }
        // What the app calls it is in every row of it.
        let of = |mut doc: Value| {
            if let Some((name, id)) = &asked {
                doc[*name] = (*id).into();
            }
            doc
        };
        let mut only = Only::Always;
        if let Some((_, id)) = &asked {
            doc["channel"] = "conversation".into();
            doc = of(doc);
            only = Only::Unless((*id).to_owned());
        }
        let files = o.attachments.iter();
        let files = files.map(|f| (&f.name, &f.media_type, f.bytes, &f.digest));
        // The note of a kept file is for the model, and the file is listed.
        let mut said = media::without_note(&o.text, &o.attachments);
        if tribe {
            said = said
                .rsplit_once(TRIBE_NOTE)
                .map_or(said, |(words, _)| words);
        }
        let (text, whole) = message(said, files, &mut doc);
        // What was sent on to this Topic is here already: the Gateway shows it
        // under the Topic it was sent to.
        if !matches!(asked, Some(("instruction", _))) {
            out.push(Row {
                kind: "original",
                source: "core_originals",
                key: o.id.0.clone(),
                at,
                text,
                whole,
                doc,
                only,
                words: Some(("original", o.id.0.clone(), None)),
            });
        }
        seen_turns.extend(o.attempts.iter().map(|a| a.turn.clone()));
        // Every attempt keeps its own rows: a retry in a later turn is a new
        // status of the original, never the earlier turn's again.
        let turn = o.attempts.last().map(|a| a.turn.0.clone());
        let attempt = turn.as_deref().unwrap_or("-");
        if let Some(t) = o.receipts.incorporation {
            out.push(Row {
                kind: "status",
                source: "core_originals",
                key: format!("{}:incorporated:{attempt}", o.id.0),
                at: t.0,
                text: None,
                whole: None,
                doc: of(json!({"input_id": o.id.0, "native_accepted": true, "local_turn": turn})),
                only: Only::Always,
                words: None,
            });
        }
        let name = phase(&o.outcome);
        // Answered is what the human saw: the original's own publication
        // receipt (the last part of its answer acknowledged by Telegram),
        // never the core's settlement alone, a reply to another message or
        // a turn it shares. Until then its earlier phase stands (review of
        // #1849, round 2).
        let published = o.receipts.publication;
        if name == "answered" && published.is_none() {
            let Some((hand, last)) = by_hand(obs, &o.id) else {
                continue;
            };
            let mut doc = of(json!({"input_id": o.id.0, "phase": "uncertain",
                "local_turn": turn, "by_hand": hand}));
            if hand == "settled" {
                (doc["phase"], doc["published"]) = (name.into(), true.into());
            }
            out.push(Row {
                kind: "status",
                source: "core_originals",
                key: format!("{}:{hand}:{attempt}", o.id.0),
                at: last.max(at),
                text: None,
                whole: None,
                doc,
                only: Only::Always,
                words: None,
            });
            continue;
        }
        let at = match name {
            "answered" => published,
            "accepted" => o.receipts.incorporation,
            _ => None,
        }
        .map_or(at, |t| t.0.max(at));
        out.push(Row {
            kind: "status",
            source: "core_originals",
            key: format!("{}:{name}:{attempt}", o.id.0),
            at,
            text: None,
            whole: None,
            doc: of(if name == "answered" {
                json!({"input_id": o.id.0, "phase": name, "local_turn": turn, "published": true})
            } else {
                json!({"input_id": o.id.0, "phase": name, "local_turn": turn})
            }),
            only: Only::Always,
            words: None,
        });
    }
    let mut answered = std::collections::HashMap::new();
    // Posted in the topic, or answered in the app's general to a person who had
    // this topic selected: the Gateway records that one under the general, so
    // the topic's own view would never show it.
    let shown = |d: &Delivery| {
        d.destination.shows(home) && visible_to(&d.audience, human) && made_here(&d.id.0, space)
    };
    let twice = at_two_places(obs.deliveries.iter().filter(|d| shown(d)));
    for d in &obs.deliveries {
        let running = |t: &daimon_core::ids::TurnId| {
            obs.turns
                .iter()
                .any(|x| x.id == *t && x.finished_at.is_none())
        };
        let (kind, answers) = match d.kind {
            DeliveryKind::Answer => ("answer", true),
            DeliveryKind::File => ("file", true),
            DeliveryKind::Notice => ("notice", false),
            DeliveryKind::Progress if d.turn.as_ref().is_some_and(running) => ("progress", false),
            DeliveryKind::Progress => continue,
        };
        // Only what Telegram acknowledged, or the human settled as seen: a
        // pending, sending, uncertain or dismissed delivery was not seen.
        let (true, Some(at)) = (shown(d), seen_at(d)) else {
            continue;
        };
        if let Some(t) = &d.turn {
            seen_turns.insert(t.clone());
            if answers {
                let last = answered.entry(t.clone()).or_insert(0);
                *last = at.max(*last);
            }
        }
        let twice = kind == "answer" && d.turn.as_ref().is_some_and(|t| twice.contains(t));
        // Only an answer completes its turn in the app: a notice (a quota
        // refusal, a stop) says something about the turn and answers nothing.
        // What it says while it runs names its turn, and answers nothing yet.
        let turn = (d.turn.as_ref())
            .filter(|_| answers || kind == "progress")
            .map(|t| t.0.clone());
        // Nothing that changes after it is written: the originals a reply
        // covers can grow (a steer acknowledged late), so coverage is the
        // originals' own answered status, not part of the reply.
        let mut doc = json!({"delivery": d.id.0, "kind": kind, "local_turn": turn,
            "conversation": home, "engine": "new"});
        // A notice is for whoever reads the conversation: what waits for the
        // person comes as one, whoever's turn it was.
        if let Some(who) = d.turn.as_ref().and_then(|t| others.get(t))
            && kind != "notice"
        {
            doc["asked_by"] = who.clone();
        }
        if kind != "progress" {
            // Until then its place in the answer is not known.
            (doc["part"], doc["parts"]) = (d.part.into(), d.parts.into());
        }
        let files = d.file.iter();
        let files = files.map(|f| (&f.name, &f.media_type, f.bytes, &f.digest));
        let (text, whole) = message(&d.text, files, &mut doc);
        out.push(Row {
            kind: "reply",
            source: "core_deliveries",
            key: d.id.0.clone(),
            at,
            text,
            whole,
            doc,
            only: if twice {
                unless_said(obs, d)
            } else {
                Only::Always
            },
            words: Some(("delivery", d.id.0.clone(), None)),
        });
        if kind == "answer" && !twice && is_last(&obs.deliveries, d) {
            let it = d.id.0.clone();
            let mut doc = json!({"local_turn": turn, "conversation": home, "engine": "new",
                "answer": it});
            if let Some(who) = d.turn.as_ref().and_then(|t| others.get(t)) {
                doc["asked_by"] = who.clone();
            }
            out.push(Row {
                kind: "status",
                source: "core_deliveries",
                key: format!("{it}:answer"),
                at,
                text: None,
                whole: None,
                doc,
                only: Only::Proves(it),
                words: None,
            });
        }
    }
    for t in &obs.turns {
        if t.conversation.0 != home || !made_here(&t.id.0, space) {
            continue;
        }
        // A step of the goal is this conversation's own, and is told while it
        // runs though nothing of it was shown yet. The end of any turn that has
        // nothing to show is told only if it was told to run.
        let asked = of_app.contains(&t.id);
        let shown = asked || seen_turns.contains(&t.id);
        let status = turn_status(&t.state, t.result.as_ref());
        if !shown && !t.continuation && status == "running" {
            continue;
        }
        let started = t
            .originals
            .iter()
            .filter_map(|o| received.get(o))
            .max()
            .copied()
            .unwrap_or(t.started_at.0.min(now.0));
        let mut statuses = Vec::new();
        if shown || status == "running" {
            statuses.push(("running", started));
        }
        if status != "running" {
            let ended = (answered.get(&t.id).copied())
                .or(t.finished_at.filter(|_| asked || !shown).map(|at| at.0))
                .unwrap_or(started)
                .max(started);
            statuses.push((status, ended));
        }
        // That its harness compacts, and that it went on: the turn runs all
        // the while, and says so to a reader that knows nothing of this.
        for c in (t.compacting.iter()).filter(|_| status == "running") {
            let on = Some(("compacting", c.since, true));
            for (word, at, now) in on
                .into_iter()
                .chain(c.until.map(|at| ("compacted", at, false)))
            {
                out.push(Row {
                    kind: "status",
                    source: "core_turns",
                    key: format!("{}:{word}:{}", t.id.0, c.since.0),
                    at: at.0.max(started),
                    text: None,
                    whole: None,
                    doc: json!({"local_turn": t.id.0, "status": "running", "compacting": now,
                        "continuation": t.continuation, "conversation": home, "engine": "new"}),
                    only: Only::Always,
                    words: None,
                });
            }
        }
        for (status, at) in statuses {
            out.push(Row {
                kind: "status",
                source: "core_turns",
                key: format!("{}:{status}", t.id.0),
                at,
                text: None,
                whole: None,
                doc: json!({"local_turn": t.id.0, "status": status,
                    "continuation": t.continuation, "conversation": home, "engine": "new"}),
                only: if shown || status == "running" {
                    Only::Always
                } else {
                    Only::With(format!("{}:running", t.id.0))
                },
                words: None,
            });
        }
    }
    // Statuses after what they are about at the same instant: an original,
    // then its turn running, its reply, its outcome.
    let rank = |r: &Row| match (r.kind, r.source) {
        ("original", _) => 0,
        ("status", "core_turns") if r.key.ends_with(":running") => 1,
        ("reply", _) | ("status", "core_deliveries") => 2,
        _ => 3,
    };
    out.sort_by_key(|r| (r.at, rank(r)));
    out
}

/// What the being sent over Matrix, by its echo.
pub(crate) fn sent(echo: &Echo, home: &str) -> Row {
    let mut doc = json!({"kind": "notice", "sent": "matrix", "publication": echo.obligation,
        "conversation": home, "engine": "new"});
    let (text, whole) = message(&echo.text, std::iter::empty(), &mut doc);
    Row {
        kind: "reply",
        source: "core_deliveries",
        key: format!("matrix:{}", echo.obligation),
        at: echo.at,
        text,
        whole,
        doc,
        only: Only::Always,
        words: None,
    }
}

/// The writer's connection to the old store and what it knows is there.
pub(crate) struct Writer {
    path: PathBuf,
    human: i64,
    chat: i64,
    thread: Option<i64>,
    /// What every key of this writer starts with: the paired human and the
    /// conversation, so that two conversations' local ids (each core counts
    /// its own from 1) never meet in the table's one unique key.
    scope: String,
    conn: Option<Connection>,
    written: HashSet<(&'static str, String, &'static str)>,
    /// Rows `Only::With` something that was not there: not looked for again
    /// while they come so, and not written either.
    unmet: HashSet<(&'static str, String, &'static str)>,
    /// Keys found holding something else, told once and never taken as
    /// written.
    conflicts: HashSet<(&'static str, String, &'static str)>,
    /// Of each echo of the last write, in the order they were given, whether
    /// its own row is there: these words, whole, and nothing else.
    shown: Vec<bool>,
    /// The session the rows would go under, if it is not there: why.
    lacks: Option<String>,
    /// The order of the being, which has each row with the number it has here.
    index: Option<Index>,
    /// The rows that it does not have yet, and why it could not take them.
    owes: (Vec<Line>, Option<String>),
}

/// A stored row as the writer compares it: human, session, text and doc; with
/// its number and its time.
type Held = (
    i64,
    Option<i64>,
    Option<String>,
    Option<String>,
    i64,
    String,
);

/// What a write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Written {
    /// Rows new to the store.
    pub new: usize,
    /// Rows already there as they are (a restart writing the history again).
    pub replayed: usize,
    /// Rows whose key holds different content: not written, told.
    pub conflicting: usize,
}

impl Writer {
    /// A writer for the conversation `key` (`CHAT:THREAD`) of `human`.
    pub(crate) fn new(path: &Path, human: &str, key: &str) -> Result<Self, String> {
        let human = human
            .parse()
            .map_err(|_| format!("app_stream: the paired human {human} is not a Telegram id"))?;
        let (chat, thread) = key.split_once(':').unwrap_or((key, ""));
        let chat = chat
            .parse()
            .map_err(|_| format!("app_stream: {key} names no Telegram chat"))?;
        let thread = if thread.is_empty() {
            None
        } else {
            Some(
                thread
                    .parse()
                    .map_err(|_| format!("app_stream: {key} names no Telegram topic"))?,
            )
        };
        let scope = format!(
            "{human}/{chat}:{}/",
            thread.map(|t: i64| t.to_string()).unwrap_or_default()
        );
        Ok(Self {
            path: path.to_path_buf(),
            human,
            chat,
            thread,
            scope,
            conn: None,
            written: HashSet::new(),
            unmet: HashSet::new(),
            conflicts: HashSet::new(),
            shown: Vec::new(),
            lacks: None,
            index: None,
            owes: (Vec::new(), None),
        })
    }

    /// Whose rows it writes: what every key of them starts with.
    pub(crate) fn scope(&self) -> &str {
        &self.scope
    }

    /// The key a row is stored under.
    pub(crate) fn key(&self, row: &Row) -> String {
        format!("{}{}", self.scope, row.key)
    }

    fn conn(&mut self) -> Result<&mut Connection, String> {
        if self.conn.is_none() {
            // The Gateway's store: opened, never created.
            let conn = Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
            conn.busy_timeout(Duration::from_secs(5))
                .map_err(|e| e.to_string())?;
            self.conn = Some(conn);
        }
        self.conn
            .as_mut()
            .ok_or_else(|| "no connection".to_string())
    }

    /// The ids of this conversation the app has rows of.
    pub(crate) fn told(&mut self) -> Told {
        let scope = self.scope.clone();
        // Every key of the scope: `0` follows the `/` it ends with.
        let end = format!("{}0", scope.trim_end_matches('/'));
        let read = |conn: &Connection| -> rusqlite::Result<_> {
            conn.prepare(
                "SELECT source_key FROM integrator_stream
                 WHERE source IN ('core_originals','core_deliveries','core_turns')
                 AND source_key>=?1 AND source_key<?2",
            )?
            .query_map([&scope, &end], |r| r.get::<_, String>(0))?
            .map(|key| {
                let key = key?;
                let id = key[scope.len()..].split(':').next();
                Ok(id.unwrap_or_default().to_owned())
            })
            .collect()
        };
        read(self.conn()?).map_err(|e| e.to_string())
    }

    fn unwritten<'a>(&self, rows: &'a [Row]) -> Vec<&'a Row> {
        rows.iter()
            .filter(|r| {
                r.echo() || !self.written.contains(&r.id()) && !self.conflicts.contains(&r.id())
            })
            .filter(|r| !matches!(r.only, Only::With(_)) || !self.unmet.contains(&r.id()))
            .collect()
    }

    /// Writes the rows not written yet. Nothing is written (`Ok(None)`)
    /// while the store has no session of the conversation that the paired
    /// human created and may still use, the binding the dashboard shows a
    /// topic by: the stream of a topic nobody may see is never written.
    pub(crate) fn write(&mut self, rows: &[Row]) -> Result<Option<Written>, String> {
        self.shown.clear();
        let fresh = self.unwritten(rows);
        let fresh: Vec<_> = fresh.into_iter().map(|r| (r, self.key(r))).collect();
        if fresh.is_empty() {
            return Ok(Some(Written::default()));
        }
        let (human, chat, thread) = (self.human, self.chat, self.thread);
        let (scope, home) = (self.scope.clone(), self.home());
        let failed = |e: rusqlite::Error| e.to_string();
        let conn = self.conn()?;
        let tx = conn.transaction().map_err(failed)?;
        // The paired human's own first; else whose it is, to say so.
        let found: Option<(i64, i64, bool)> = tx
            .query_row(
                "SELECT s.id, s.creator_user_id, ifnull(u.allowed,0)=1
                 FROM sessions s LEFT JOIN users u ON u.tg_user_id=s.creator_user_id
                 WHERE s.chat_id=?1 AND s.thread_id IS ?2
                 ORDER BY s.creator_user_id=?3 DESC, s.id LIMIT 1",
                params![chat, thread, human],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(failed)?;
        let session = match found {
            Some((id, owner, true)) if owner == human => Ok(id),
            Some((_, owner, _)) if owner == human => Err(format!(
                "waits: the Gateway does not allow {human}, the paired human, any more"
            )),
            Some((_, owner, _)) => Err(format!(
                "waits: the session of this conversation in the Gateway belongs to {owner}, and the paired human here is {human}; its owner is never changed from here"
            )),
            None => Err(format!(
                "waits: the Gateway has no session of this conversation yet; the first message of {human} there makes it"
            )),
        };
        let session = match session {
            Ok(id) => id,
            Err(why) => {
                drop(tx);
                if self.lacks.as_ref() != Some(&why) {
                    eprintln!("daimon-entry: app_stream {why}");
                }
                self.lacks = Some(why);
                return Ok(None);
            }
        };
        if fresh.iter().any(|(r, _)| r.whole.is_some() || r.echo()) {
            let sql = "SELECT EXISTS(SELECT 1 FROM pragma_table_info('integrator_stream') WHERE name='whole')";
            if !tx.query_row(sql, [], |r| r.get(0)).map_err(failed)? {
                tx.execute_batch("ALTER TABLE integrator_stream ADD COLUMN whole TEXT")
                    .map_err(failed)?;
            }
        }
        let mut done = Written::default();
        let mut shown = Vec::new();
        let mut lines = Vec::new();
        let line = |r: &Row, key: &str, seq, at, links| Line {
            seq,
            kind: r.kind.into(),
            source: r.source.into(),
            key: key.to_owned(),
            at,
            shown: home.clone(),
            words: r.words.clone().map(|(doc, id, part)| Words {
                core: home.clone(),
                doc,
                id,
                part,
            }),
            links,
        };
        let (mut known, mut unmet, mut conflicting) = (Vec::new(), Vec::new(), Vec::new());
        {
            let mut insert = tx
                .prepare(
                    "INSERT OR IGNORE INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                )
                .map_err(failed)?;
            let mut there = tx
                .prepare(
                    "SELECT human_id,session_id,text,doc,seq,at FROM integrator_stream
                     WHERE source=?1 AND source_key=?2 AND kind=?3",
                )
                .map_err(failed)?;
            for (r, key) in &fresh {
                let mut has = |local: &String| {
                    there
                        .exists(params![r.source, format!("{scope}{local}"), r.kind])
                        .map_err(failed)
                };
                let write = match &r.only {
                    Only::Always => true,
                    Only::With(key) => has(key)?,
                    Only::Unless(id) => !tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM integrator_stream
                             WHERE session_id=?1 AND kind='original'
                             AND source='conversation_inputs' AND source_key=?2)",
                            params![session, id],
                            |x| x.get::<_, bool>(0),
                        )
                        .map_err(failed)?,
                    Only::Proves(local) => {
                        let was: Option<String> = there
                            .query_row(params![r.source, format!("{scope}{local}"), "reply"], |x| {
                                x.get(3)
                            })
                            .optional()
                            .map_err(failed)?;
                        was.and_then(|was| serde_json::from_str::<Value>(&was).ok())
                            .is_some_and(|was| was["kind"] == "progress")
                    }
                    Only::Without(keys) => {
                        let mut none = true;
                        for key in keys {
                            none &= !has(key)?;
                        }
                        none
                    }
                };
                if !write {
                    // The words that are there stay; what is not may come.
                    match r.only {
                        Only::With(_) => unmet.push(r.id()),
                        _ => known.push(r.id()),
                    }
                    continue;
                }
                let doc = r.doc.to_string();
                let n = insert
                    .execute(params![
                        human,
                        session,
                        r.kind,
                        r.source,
                        key,
                        stamp(r.at),
                        r.text,
                        doc
                    ])
                    .map_err(failed)?;
                if n == 1 {
                    done.new += 1;
                    known.push(r.id());
                    let seq = tx.last_insert_rowid();
                    lines.push(line(r, key, seq, stamp(r.at), doc));
                    shown.extend(r.echo().then_some(true));
                    keep_whole(&tx, r, key).map_err(failed)?;
                    continue;
                }
                // Ignored: the same row again, or something else under the key.
                let held: Option<Held> = there
                    .query_row(params![r.source, key, r.kind], |x| {
                        Ok((
                            x.get(0)?,
                            x.get(1)?,
                            x.get(2)?,
                            x.get(3)?,
                            x.get(4)?,
                            x.get(5)?,
                        ))
                    })
                    .optional()
                    .map_err(failed)?;
                let place = held
                    .as_ref()
                    .and_then(|(_, _, _, doc, seq, at)| Some((*seq, at.clone(), doc.clone()?)));
                let same = held.is_some_and(|(whose, at, text, was, ..)| {
                    let same = |was: String| was == doc || !r.echo() && said(&was, &r.doc);
                    (whose, at) == (human, Some(session))
                        && (text == r.text || with_note(r, text.as_deref()))
                        && was.is_some_and(same)
                });
                // Of an echo the app is owed every word, not only its start.
                let same = same && (!r.echo() || holds_whole(&tx, r, key).map_err(failed)?);
                shown.extend(r.echo().then_some(same));
                if same {
                    // One an earlier release wrote gets it now.
                    keep_whole(&tx, r, key).map_err(failed)?;
                    done.replayed += 1;
                    known.push(r.id());
                    lines.extend(place.map(|(seq, at, doc)| line(r, key, seq, at, doc)));
                } else {
                    done.conflicting += 1;
                    conflicting.push((r.id(), key.clone()));
                }
            }
        }
        tx.commit().map_err(failed)?;
        self.owes.0.extend(lines);
        self.lacks = None;
        self.shown = shown;
        self.written.extend(known);
        self.unmet.extend(unmet);
        for (id, key) in conflicting {
            let source = id.0;
            if self.conflicts.insert(id) {
                eprintln!(
                    "daimon-entry: app_stream: {source} {key} already holds another row; this one is not written"
                );
            }
        }
        self.order();
        Ok(Some(done))
    }

    /// The rows of this conversation that the table has. What came over Matrix
    /// does not say there in which batch: it comes with the history.
    fn there(&mut self) -> rusqlite::Result<Vec<Line>> {
        let (scope, home) = (self.scope.clone(), self.home());
        let end = format!("{}0", scope.trim_end_matches('/'));
        let Some(conn) = &self.conn else {
            return Ok(Vec::new());
        };
        let mut all = conn.prepare(
            "SELECT seq,kind,source,source_key,at,doc FROM integrator_stream
             WHERE source IN ('core_originals','core_deliveries','core_turns')
             AND source_key>=?1 AND source_key<?2 AND doc IS NOT NULL ORDER BY seq",
        )?;
        let all = all.query_map([&scope, &end], |r| {
            let (kind, key): (String, String) = (r.get(1)?, r.get(3)?);
            let id = key[scope.len()..].to_owned();
            let doc = match kind.as_str() {
                "original" => Some("original"),
                "reply" => Some("delivery"),
                _ => None,
            };
            Ok(Line {
                seq: r.get(0)?,
                kind,
                source: r.get(2)?,
                key,
                at: r.get(4)?,
                shown: home.clone(),
                words: doc.map(|doc| Words {
                    core: home.clone(),
                    doc,
                    id,
                    part: None,
                }),
                links: r.get(5)?,
            })
        })?;
        let matrix = format!("{scope}matrix:");
        all.filter(|l| l.as_ref().map_or(true, |l| !l.key.starts_with(&matrix)))
            .collect()
    }

    /// The conversation, as its key names it.
    fn home(&self) -> String {
        let scope = self.scope.trim_end_matches('/');
        let home = scope.split_once('/').map_or(scope, |(_, home)| home);
        home.trim_end_matches(':').to_owned()
    }

    /// Gives the order of the being what it does not have. The app reads the
    /// old table meanwhile, so one that cannot be written holds nothing: it is
    /// tried again with what comes, and with all that the table has.
    fn order(&mut self) {
        if self.owes.0.is_empty() {
            return;
        }
        let why = match self.give() {
            Ok(()) => None,
            Err(why) => {
                self.index = None;
                Some(why)
            }
        };
        if why != self.owes.1
            && let Some(why) = &why
        {
            eprintln!(
                "daimon-entry: {}: {why}; written again later",
                daimon_stream::FILE
            );
        }
        self.owes.1 = why;
    }

    fn give(&mut self) -> Result<(), String> {
        let mut owed = Vec::new();
        let mut index = if let Some(index) = self.index.take() {
            index
        } else {
            let path = self.path.with_file_name(daimon_stream::FILE);
            let index = Index::open(&path, &self.human.to_string()).map_err(|e| e.to_string())?;
            // What is in the table and is not told any more, as what was said on
            // the way while a release that does not know the index served.
            owed = self.there().map_err(|e| e.to_string())?;
            index
        };
        owed.extend_from_slice(&self.owes.0);
        let not = index.put(&owed).map_err(|e| e.to_string())?;
        self.index = Some(index);
        self.owes.0.clear();
        for l in not {
            eprintln!(
                "daimon-entry: {}: {} {} is not at {}: another row has the place",
                daimon_stream::FILE,
                l.source,
                l.key,
                l.seq
            );
        }
        Ok(())
    }
}

/// Writes the whole text of a row that cuts it, in the row itself.
fn keep_whole(tx: &Connection, r: &Row, key: &str) -> rusqlite::Result<()> {
    let Some(whole) = &r.whole else { return Ok(()) };
    tx.execute(
        "UPDATE integrator_stream SET whole=?1
         WHERE source=?2 AND source_key=?3 AND kind=?4 AND whole IS NULL",
        params![whole, r.source, key, r.kind],
    )
    .map(|_| ())
}

/// Whether the row that is there has this one's whole text, or none of its own
/// where this one is not cut.
fn holds_whole(tx: &Connection, r: &Row, key: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT whole IS ?1 FROM integrator_stream
         WHERE source=?2 AND source_key=?3 AND kind=?4",
        params![r.whole, r.source, key, r.kind],
        |x| x.get(0),
    )
}

/// Whether the text that is there is this message's with the model's note of a
/// file, which an earlier release wrote too: less than its start only where the
/// bound cut it.
fn with_note(r: &Row, was: Option<&str>) -> bool {
    let (Some(was), Some(now)) = (was, r.text.as_deref()) else {
        return false;
    };
    let start = if now.is_empty() { "" } else { "\n" }.to_owned() + media::KEPT_FOR_IT;
    let note = was.strip_prefix(now).unwrap_or_default();
    let cut = was.chars().count() == TEXT_BOUND && !note.is_empty() && start.starts_with(note);
    r.kind == "original" && r.doc["files"].is_array() && (note.starts_with(&start) || cut)
}

/// Whether the row that is there is this one as an earlier release wrote it,
/// or this answer as it was written while its turn ran.
fn said(was: &str, now: &Value) -> bool {
    serde_json::from_str::<Value>(was).is_ok_and(|was| {
        let (mut was, mut before) = (was, now.clone());
        // Whether it is known whom it answered, or how who wrote it is called,
        // changes nothing of what was said.
        for doc in [&mut was, &mut before]
            .into_iter()
            .filter_map(Value::as_object_mut)
        {
            doc.retain(|k, _| !matches!(k.as_str(), "asked_by" | "name"));
        }
        if let Some(doc) = before.as_object_mut() {
            doc.retain(|k, _| {
                !matches!(k.as_str(), "files" | "cut" | "chars") || !was[k].is_null()
            });
        }
        was == before
            || was["kind"] == "progress"
                && now["kind"] == "answer"
                && was["delivery"] == now["delivery"]
                && was["local_turn"] == now["local_turn"]
    })
}

/// Keeps for the app a copy of the bytes of a file, beside the flag store, for
/// as long as the bound lets it. What is too large is only named.
pub(crate) fn stage(flag_store: &Path, name: &str, bytes: &[u8]) {
    if let Err(e) = daimon_engine_flag::stage_gateway_file(flag_store, bytes) {
        eprintln!("daimon-entry: app_stream: {name} is not kept for the app: {e}");
    }
}

/// The files of the messages about to be written: this entry has them until a
/// day after their message is settled.
fn stage_files(config: &Config, rows: &[&Row]) {
    let originals = rows.iter().filter(|r| r.kind == "original");
    for f in originals.flat_map(|r| r.doc["files"].as_array().into_iter().flatten()) {
        let Some(sha) = f["sha256"].as_str() else {
            continue;
        };
        if f["bytes"].as_u64().is_none_or(|n| n > MAX_FILE_BYTES) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(config.attachments().join(sha)) {
            stage(&config.flag_store, sha, &bytes);
        }
    }
}

fn news(core: &Core, after: Option<u64>) -> Option<(u64, Observation)> {
    let (_, at) = core.store().outbox_bounds().ok()?;
    (after != Some(at)).then(|| (at, core.observe()))
}

/// Writes the stream while the host runs: a pass whenever the core's outbox
/// moved, at most every second. `space` is this core's id space. Nothing is
/// written while `switch` has no point to start from. `echoes`: what the
/// being sends over Matrix, if this entry signs it.
pub(crate) fn run(
    handle: &HostHandle,
    config: &Config,
    space: &str,
    switch: &Arc<Switch>,
    mut writer: Writer,
    mut echoes: Option<Echoes>,
) {
    let home = &config.conversation.id;
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let mut seen = wake.seen();
    let mut after = None;
    let human = writer.human.to_string();
    let in_app = config.app_home.is_some();
    let names = crate::labels::names(config);
    let mut from = None;
    // Why what was sent over Matrix is not read, until it is.
    let mut unread: Option<String> = None;
    // Why some of it is still owed to the app after the last write.
    let mut owed: Option<String> = None;
    loop {
        let Ok(point) = switch.ready(handle, || writer.told()) else {
            return;
        };
        if point != from {
            // Another point: the whole view is looked at again.
            (from, after) = (point, None);
        }
        let Some(start) = from.clone() else {
            writer.conn = None;
            seen = wake.wait(seen, Duration::from_secs(1));
            continue;
        };
        let (h, s, p) = (home.to_owned(), space.to_owned(), human.clone());
        let answers = switch.answers.clone();
        let told = call(handle, move |core, now| {
            news(core, after).map(|(at, mut obs)| {
                start.keep(&mut obs);
                let mut rows = rows(&obs, &h, &s, &p, now, in_app);
                as_before(&mut rows, &obs, &answers);
                (at, rows)
            })
        });
        let Some(news) = told else {
            return;
        };
        let was_unread = unread.take();
        let sent = echoes.as_mut().map_or(Ok(Vec::new()), Echoes::news);
        let mut sent = sent.unwrap_or_else(|e| {
            unread = Some(format!("what was sent over Matrix is not read: {e}"));
            Vec::new()
        });
        if unread != was_unread {
            if let Some(why) = &unread {
                eprintln!("daimon-entry: app_stream: {why}; read again later");
            }
            switch.waits(unread.clone().or(owed.clone()));
        }
        // In the order of the rows, to know which of them are there.
        sent.sort_by_key(|echo| echo.at);
        let news = match news {
            None if sent.is_empty() => None,
            None => Some((after, Vec::new())),
            Some((at, rows)) => Some((Some(at), rows)),
        };
        if let Some((at, mut rows)) = news {
            rows.extend(sent.iter().map(|echo| self::sent(echo, home)));
            name_peers(&mut rows, &names);
            rows.sort_by_key(|r| r.at);
            stage_files(config, &writer.unwritten(&rows));
            match writer.write(&rows) {
                Ok(Some(_)) => {
                    after = at;
                    // Each one by its own row: what another holds the place
                    // of is still owed.
                    let there = sent.iter().zip(&writer.shown);
                    let there: Vec<_> = there.filter(|(_, is)| **is).map(|(e, _)| e).collect();
                    let left = sent.len() - there.len();
                    if unread.is_none() {
                        owed = (left > 0).then(|| {
                            format!("the app does not show {left} sent over Matrix: something else is in their place")
                        });
                    }
                    if let Some(Err(e)) = echoes.as_mut().map(|e| e.written(&there)) {
                        owed = Some(format!("what was sent over Matrix is not noted: {e}"));
                    }
                    switch.waits(unread.clone().or(owed.clone()));
                }
                Ok(None) => switch.waits(writer.lacks.clone()),
                Err(why) => {
                    switch.waits(Some(why.clone()));
                    // Read again on the next pass, with a new connection.
                    eprintln!("daimon-entry: app_stream: {why}; the stream is written again later");
                    writer.conn = None;
                }
            }
        }
        seen = wake.wait(seen, Duration::from_secs(1));
    }
}

#[cfg(test)]
#[path = "../tests/unit/stream.rs"]
mod tests;
