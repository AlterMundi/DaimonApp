//! What an M1 bundle holds, classified once (`SabioFable`'s ruling on #1883):
//! every row that becomes an original, with its origin, its old state, the
//! state it arrives in, and ONE author label. The translation, the seed, the
//! census, the pending check and the closing message all read this; none of
//! them classifies an author or a state on its own.
//!
//! The label:
//! - the conversation's paired human, with a proof;
//! - another person, with a proof;
//! - a session or module, when the record says so;
//! - unknown: no proof, a missing source row, or records that contradict
//!   each other (never chosen between). Unknown never becomes `human` and
//!   inherits no one's trust.
//!
//! The proofs: a Telegram message's `from` (Telegram's own); an app input's
//! recorded human (written by the authenticated app door); an instruction's
//! source row of a person's channel (Telegram, the app), with the human the
//! instruction's document records agreeing when it records one. A session
//! request, a session author record or a local producer's channel says
//! "session or module"; that record beside a person's channel is a
//! contradiction: unknown.

use std::collections::BTreeMap;

use daimon_core::ids::{ConversationId, HumanId};
use daimon_core::model::{Author, ReturnAddress, Surface};
use serde_json::{Map, Value, json};

use super::closing::late_links;
use super::{
    Proofs, UNKNOWN_AUTHOR, general_outcome, input_outcome, instruction_outcome, millis, parsed,
    return_outcome, table_rows, text, update_outcome,
};

/// The kind of the owner retirement the closing act writes on a pending
/// instruction (`cancelled`, `owner_retirement.kind`): closed by the move,
/// not processed. The instruction map reads it as `closed`.
pub const CLOSED_BY_MOVE: &str = "closed_by_move";

/// Who wrote an original, as the old store proves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    /// The conversation's paired human.
    Paired {
        /// Their id.
        human: i64,
    },
    /// Another person.
    Person {
        /// Their id.
        human: i64,
    },
    /// A session or a module, as the record names it.
    Record {
        /// The name the record gives.
        name: String,
    },
    /// A return's producer exactly as the new core had it (kept across a
    /// move back and forth, crosscheck 7c): a module, a conversation or a
    /// session, never a human.
    Producer(Author),
    /// Not proven.
    Unknown,
}

impl Label {
    /// The original's author in the new core. Unknown is a module named
    /// "author unknown": never a human, with no human's authority.
    #[must_use]
    pub fn author(&self) -> Author {
        match self {
            Self::Paired { human } | Self::Person { human } => Author::Human {
                id: HumanId::new(human.to_string()),
            },
            Self::Record { name } => Author::Module { name: name.clone() },
            Self::Producer(a) => a.clone(),
            Self::Unknown => Author::Module {
                name: UNKNOWN_AUTHOR.into(),
            },
        }
    }

    /// The label's kind, for counts.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Paired { .. } => "paired human",
            Self::Person { .. } => "other person",
            Self::Record { .. } | Self::Producer(_) => "session or module",
            Self::Unknown => "author unknown",
        }
    }

    /// How the continuity seed names the author of a turn.
    #[must_use]
    pub fn seed_name(&self) -> String {
        match self {
            Self::Paired { .. } => "human".into(),
            Self::Person { human } => format!("another person ({human})"),
            Self::Record { name } => name.clone(),
            Self::Producer(a) => match a {
                Author::Module { name } => name.clone(),
                Author::Conversation { id } => id.0.clone(),
                Author::Session { id, .. } => format!("session {id}"),
                Author::Core => "core".into(),
                Author::Human { .. } | Author::ExternalWriter { .. } => "author unknown".into(),
            },
            Self::Unknown => "author unknown".into(),
        }
    }

    /// A person (paired or not), proven.
    #[must_use]
    pub fn is_person(&self) -> bool {
        matches!(self, Self::Paired { .. } | Self::Person { .. })
    }
}

/// One row of the old store that becomes an original.
#[derive(Debug, Clone)]
pub struct Entry {
    /// `telegram update`, `app input`, `instruction`, `retained return`,
    /// `general delivery`.
    pub origin: &'static str,
    /// The table, the key column and the key of its row, and the column
    /// holding its state (what the closing act writes).
    pub row: Row,
    /// Its state in the old store.
    pub old_state: String,
    /// The state it arrives in: `settled`, `uncertain`, `interrupted`,
    /// `refused`, `closed`, or (pending) `queued`, `held`,
    /// `retained_unsent`; `unrepresented` stops the translation.
    pub state: &'static str,
    /// Its author.
    pub label: Label,
    /// Where a person reads its answer, where the record proves it.
    pub ret: Option<(Surface, ReturnAddress)>,
    /// When it was written (milliseconds; 0 when the store did not record).
    pub written: u64,
    /// Its words.
    pub text: String,
    /// A person's message on Telegram (its own update, or an instruction
    /// from a Telegram source).
    pub telegram: bool,
    /// The Telegram update it came from, when one is recorded.
    pub update: Option<i64>,
    /// What a message with no words carried: `voice`, `photo`, `document`.
    pub carried: Option<&'static str>,
    /// How long that sound is, in seconds, as Telegram says.
    pub seconds: Option<u64>,
    /// What the old engine did with it before this move, or in it: somebody
    /// moved it to another conversation (`elsewhere`), or the move's closing
    /// act found that it had started (`cut`), or that it may carry words of a
    /// person that no session ever had (`travels`).
    pub fate: Option<&'static str>,
    /// When the sound of this voice was measured as already missing, before
    /// the move (`missing_since_before` of the bundle).
    pub missing: Option<String>,
    /// A voice of the app whose words are recorded nowhere.
    pub unheard: bool,
}

/// A row of the old store, as the closing act addresses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The table.
    pub table: &'static str,
    /// Its key column.
    pub key_column: &'static str,
    /// The key.
    pub key: Value,
    /// The column holding its state.
    pub column: &'static str,
}

impl Entry {
    /// A voice of the app whose words nobody ever had: its sound is here, or
    /// it was already missing before the move.
    #[must_use]
    pub fn never_heard(&self) -> bool {
        self.origin == "app input"
            && self.carried == Some("voice")
            && self.state != "settled"
            && self.unheard
    }

    /// Still to be done in the old store: kept unsent, queued or held.
    #[must_use]
    pub fn pending(&self) -> bool {
        matches!(self.state, "queued" | "held" | "retained_unsent")
    }
}

/// Every original-to-be of a bundle, by original id, and the original each
/// turn answered.
#[derive(Debug, Clone, Default)]
pub struct Inventory {
    /// By original id.
    pub entries: BTreeMap<String, Entry>,
    /// Every original bound to each turn of the history: a turn whose
    /// originals disagree is the author unknown's (`SabioAstra`'s r3).
    pub turns: BTreeMap<i64, Vec<String>>,
    /// Turns still queued, running or observing in the old store, with that
    /// state.
    pub running: Vec<(Row, String)>,
}

impl Inventory {
    /// The label of a turn's author, from every original bound to it (each
    /// already reconciled with the other records of its words): theirs when
    /// they all agree; unknown when they disagree or none is bound.
    #[must_use]
    pub fn turn_label(&self, turn: Option<&Value>) -> Label {
        let labels: Vec<&Label> = turn
            .and_then(Value::as_i64)
            .and_then(|t| self.turns.get(&t))
            .into_iter()
            .flatten()
            .filter_map(|id| self.entries.get(id))
            .map(|e| &e.label)
            .collect();
        match labels.split_first() {
            Some((first, rest)) if rest.iter().all(|l| l == first) => (*first).clone(),
            _ => Label::Unknown,
        }
    }

    /// What is still to be done in the old store: the move refuses while
    /// any is left (the engine that started the work finishes it, or the
    /// closing act closes it).
    #[must_use]
    pub fn pending(&self) -> Vec<(String, &Entry)> {
        self.entries
            .iter()
            .filter(|(_, e)| e.pending())
            .map(|(id, e)| (id.clone(), e))
            .collect()
    }
}

/// When the sound of a voice capture was measured as already missing before
/// the move, if the export says so.
fn missing_since(m1: &Value, capture: &str) -> Option<String> {
    m1["absent"]
        .as_array()?
        .iter()
        .find(|a| a["item"] == "voice_clip" && a["ref"] == capture)?["missing_since_before"]
        .as_str()
        .map(str::to_owned)
}

/// How long a WAV sound is, from its header (base64); none for another kind.
fn wav_seconds(data: &str) -> Option<u64> {
    let head =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data.get(..64)?).ok()?;
    if head.get(..4)? != b"RIFF" || head.get(8..12)? != b"WAVE" {
        return None;
    }
    let rate = u32::from_le_bytes(head.get(28..32)?.try_into().ok()?);
    let bytes = (data.len() as u64 / 4 * 3).saturating_sub(44);
    (rate > 0).then(|| bytes.div_ceil(u64::from(rate)))
}

/// A recorded human id (a number, or a number written as text).
pub(crate) fn recorded_human(h: Option<&Value>) -> Option<i64> {
    match h? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The kind of an `interaction_sources.channel`: `telegram` (written
/// `telegram:<bot>`), `conversation` (DaimonApp), or a local producer
/// (`local-session`, `local-session-result`, `local-late-originals`, ...).
fn channel_kind(channel: &str) -> &str {
    channel.split(':').next().unwrap_or_default()
}

fn person(paired: Option<i64>, human: Option<i64>) -> Label {
    match human {
        Some(h) if Some(h) == paired => Label::Paired { human: h },
        Some(h) => Label::Person { human: h },
        None => Label::Unknown,
    }
}

/// When Telegram says a message was sent (`date`, in seconds), in ms.
pub(crate) fn telegram_date(message: &Value) -> Option<u64> {
    message["date"]
        .as_u64()
        .filter(|s| *s > 0)
        .and_then(|s| s.checked_mul(1000))
}

/// Whether an update becomes an original: a person's message that is not a
/// command and that the journal does not own.
fn imported_update(u: &Map<String, Value>) -> bool {
    let payload = parsed(u.get("payload_json"));
    let m = &payload["message"];
    let body = m["text"]
        .as_str()
        .or_else(|| m["caption"].as_str())
        .unwrap_or_default();
    !(m.is_null()
        || m["from"]["is_bot"] == json!(true)
        || u.get("status") == Some(&json!("journaled"))
        || body.starts_with('/'))
}

/// The outcome of an instruction, given that of the late packet that carried
/// it, by the recorded link ([`late_links`]). The old engine leaves an
/// original it packed `retained_unsent` for good and never offers it again:
/// what became of it is what became of its packet. Answered with the packet's
/// answer; uncertain, refused or cut as the packet was; still pending while
/// the packet is, and when nothing links it to one that ended.
fn carried_outcome(own: &'static str, packet: Option<&'static str>) -> &'static str {
    match packet {
        Some(p @ ("settled" | "uncertain" | "refused" | "interrupted"))
            if own == "retained_unsent" =>
        {
            p
        }
        _ => own,
    }
}

/// The one classification of a bundle.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn inventory(m1: &Value) -> Inventory {
    let proofs = Proofs::of(m1);
    let paired = m1["conversation"]["human"].as_i64();
    let (chat, thread) = (
        m1["conversation"]["chat"].as_i64().unwrap_or(0),
        m1["conversation"]["thread"].as_i64().unwrap_or(0),
    );
    let conv = ConversationId::new(format!("{chat}:{thread}"));
    let mut inv = Inventory::default();
    // The records of the same words (a Telegram message and the instruction
    // the old engine made of it; an app input and its instruction), by the
    // first record: reconciled before anything is labelled.
    let mut words: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let bind = |inv: &mut Inventory, turn: Option<&Value>, id: &str| {
        if let Some(t) = turn.and_then(Value::as_i64) {
            let ids = inv.turns.entry(t).or_default();
            if !ids.iter().any(|i| i == id) {
                ids.push(id.to_string());
            }
        }
    };
    let updates = table_rows(m1, "incoming_updates");
    for u in updates.iter().filter(|u| imported_update(u)) {
        let payload = parsed(u.get("payload_json"));
        let m = &payload["message"];
        let update = u.get("update_id").and_then(Value::as_i64).unwrap_or(0);
        let id = format!("o-tg{update}");
        bind(&mut inv, u.get("turn_id"), &id);
        words
            .entry(format!("tg:{update}"))
            .or_default()
            .push(id.clone());
        let transcript = table_rows(m1, "interaction_voice_inputs")
            .into_iter()
            .find(|v| v.get("update_id").and_then(Value::as_i64) == Some(update))
            .and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_owned));
        inv.entries.insert(
            id,
            Entry {
                origin: "telegram update",
                row: Row {
                    table: "incoming_updates",
                    key_column: "update_id",
                    key: json!(update),
                    column: "status",
                },
                old_state: text(u.get("status")),
                state: update_outcome(u, &proofs),
                label: person(paired, recorded_human(m["from"].get("id"))),
                ret: None,
                written: telegram_date(m).unwrap_or_else(|| millis(u.get("updated_at"))),
                text: transcript.unwrap_or_else(|| {
                    m["text"]
                        .as_str()
                        .or_else(|| m["caption"].as_str())
                        .unwrap_or_default()
                        .to_string()
                }),
                telegram: true,
                update: Some(update),
                carried: if !m["voice"].is_null() || !m["audio"].is_null() {
                    Some("voice")
                } else if m["photo"].as_array().is_some_and(|p| !p.is_empty()) {
                    Some("photo")
                } else if !m["document"].is_null() {
                    Some("document")
                } else {
                    None
                },
                seconds: m["voice"]["duration"]
                    .as_u64()
                    .or_else(|| m["audio"]["duration"].as_u64()),
                fate: None,
                missing: None,
                unheard: false,
            },
        );
    }
    for input in table_rows(m1, "conversation_inputs") {
        let state = input_outcome(&input, &proofs);
        if state == "journaled" {
            continue;
        }
        let key = text(input.get("id"));
        let id = format!("o-web-{key}");
        words
            .entry(format!("web:{key}"))
            .or_default()
            .push(id.clone());
        bind(&mut inv, input.get("local_turn"), &id);
        let doc = parsed(input.get("doc"));
        let voice = doc.get("voice").is_some_and(Value::is_object);
        let missing = missing_since(m1, &key).filter(|_| voice);
        let mut said = text(doc.get("text"));
        let unheard = voice && said.trim().is_empty();
        if let Some(at) = missing.as_ref().filter(|_| unheard) {
            // Its mark travels as its words, so that nobody reads it later as
            // something the new core lost.
            said = format!(
                "[A voice note with no audio nor text since before this conversation moved to the new core (measured {at}). It was not lost in the move or after it.]"
            );
        }
        inv.entries.insert(
            id,
            Entry {
                origin: "app input",
                row: Row {
                    table: "conversation_inputs",
                    key_column: "id",
                    key: json!(key),
                    column: "phase",
                },
                old_state: text(input.get("phase")),
                state,
                label: person(paired, recorded_human(input.get("human_id"))),
                ret: None,
                written: millis(doc.get("created_at").or_else(|| input.get("created_at"))),
                text: said,
                telegram: false,
                update: None,
                carried: voice.then_some("voice"),
                seconds: voice
                    .then(|| m1["files"][format!("voice/{key}")]["data"].as_str())
                    .flatten()
                    .and_then(wav_seconds),
                fate: None,
                missing,
                unheard,
            },
        );
    }
    let sources = table_rows(m1, "interaction_sources");
    let requests = table_rows(m1, "interaction_session_requests");
    let authors = table_rows(m1, "interaction_session_authors");
    let instructions = table_rows(m1, "interaction_instructions");
    let outcomes: BTreeMap<String, &'static str> = instructions
        .iter()
        .map(|i| (text(i.get("id")), instruction_outcome(i, &proofs)))
        .collect();
    let carrier: BTreeMap<String, String> =
        late_links(m1).into_iter().map(|(c, o)| (o, c)).collect();
    for i in instructions {
        let key = text(i.get("id"));
        let own = outcomes[&key];
        if own == "journaled" {
            continue;
        }
        let packet = carrier.get(&key).and_then(|c| outcomes.get(c)).copied();
        let state = carried_outcome(own, packet);
        let id = format!("o-instr-{key}");
        if let Some(s) = sources
            .iter()
            .find(|s| text(s.get("id")) == text(i.get("input_id")))
        {
            let first = match (
                channel_kind(&text(s.get("channel"))),
                s.get("update_id").and_then(Value::as_i64),
            ) {
                ("telegram", Some(u)) => Some(format!("tg:{u}")),
                ("conversation", _) => Some(format!("web:{}", text(s.get("event_id")))),
                _ => None,
            };
            if let Some(first) = first {
                words.entry(first).or_default().push(id.clone());
            }
        }
        let doc = parsed(i.get("doc"));
        bind(&mut inv, doc.get("local_turn"), &id);
        let input = text(i.get("input_id"));
        let source = sources.iter().find(|s| text(s.get("id")) == input);
        let request = requests
            .iter()
            .find(|r| text(r.get("target_instruction")) == key);
        // What the record says: a session request it executes, or the
        // recorded authorship of its input.
        let record = request
            .map(|r| {
                format!(
                    "session_request {} from {}:{}",
                    text(r.get("id")),
                    r.get("caller_chat").and_then(Value::as_i64).unwrap_or(0),
                    r.get("caller_topic").and_then(Value::as_i64).unwrap_or(0)
                )
            })
            .or_else(|| {
                let a = authors
                    .iter()
                    .find(|a| text(a.get("input_id")) == input)
                    .map(|a| parsed(a.get("doc")))?;
                let kind = a["kind"].as_str()?.to_string();
                let s = &a["session"];
                Some(match (s["chat_id"].as_i64(), s["thread_id"].as_i64()) {
                    (Some(c), Some(t)) => format!("{kind} from {c}:{t}"),
                    _ => kind,
                })
            });
        let channel = source.map(|s| text(s.get("channel"))).unwrap_or_default();
        let kind = channel_kind(&channel);
        let personal = matches!(kind, "telegram" | "conversation");
        let label = match (record, source) {
            // A session's record beside a person's channel: contradiction.
            (Some(_), Some(_)) if personal => Label::Unknown,
            (Some(name), _) => Label::Record { name },
            (None, Some(s)) if personal => {
                let mine = recorded_human(doc.get("human_id"));
                let theirs = recorded_human(s.get("human_id"));
                match (mine, theirs) {
                    (Some(a), Some(b)) if a != b => Label::Unknown,
                    (_, Some(b)) => person(paired, Some(b)),
                    // The source of a person's channel records no human.
                    (_, None) => Label::Unknown,
                }
            }
            (None, Some(_)) if !kind.is_empty() => Label::Record {
                name: kind.to_string(),
            },
            // No source row, or one with no channel: unknown.
            (None, _) => Label::Unknown,
        };
        let update = source.and_then(|s| s.get("update_id").and_then(Value::as_i64));
        let sent = update
            .and_then(|n| {
                updates
                    .iter()
                    .find(|u| u.get("update_id").and_then(Value::as_i64) == Some(n))
            })
            .and_then(|u| telegram_date(&parsed(u.get("payload_json"))["message"]));
        let written = request.map_or_else(
            || sent.unwrap_or_else(|| source.map_or(0, |s| millis(s.get("created_at")))),
            |r| millis(r.get("requested_at")),
        );
        let ret = if label.is_person() {
            person_return(&doc, source, &conv)
        } else {
            None
        };
        inv.entries.insert(
            id,
            Entry {
                origin: "instruction",
                row: Row {
                    table: "interaction_instructions",
                    key_column: "id",
                    key: json!(key),
                    column: "phase",
                },
                old_state: text(i.get("phase")),
                state,
                label,
                ret,
                written,
                text: ["text", "instruction", "body", "prompt"]
                    .iter()
                    .find_map(|k| doc.get(*k).and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_string(),
                telegram: kind == "telegram",
                update,
                carried: None,
                seconds: None,
                fate: if !doc["late_context"]["moved_to"].is_null() {
                    Some("elsewhere")
                } else if doc["moved"]["as"] == "cut" {
                    Some("cut")
                } else {
                    None
                },
                missing: None,
                unheard: false,
            },
        );
    }
    let meta: BTreeMap<String, Map<String, Value>> = table_rows(m1, "engine_flag_return_meta")
        .into_iter()
        .map(|m| (text(m.get("dedup")), m))
        .collect();
    for r in table_rows(m1, "engine_flag_returns") {
        let dedup = text(r.get("dedup"));
        let phase = text(r.get("phase"));
        let routed = authors
            .iter()
            .any(|a| parsed(a.get("doc"))["flag_return"] == dedup.as_str());
        let m = meta.get(&dedup);
        let id = m.map_or_else(
            || format!("o-ret-{}", dedup.replace(':', "-")),
            |m| text(m.get("id")),
        );
        // Its producer, as the record (the return's meta) names it; never
        // a human.
        let label = match m
            .and_then(|m| serde_json::from_value::<Author>(parsed(m.get("producer"))).ok())
        {
            None => Label::Record {
                name: "return".into(),
            },
            Some(Author::Module { name }) if name == UNKNOWN_AUTHOR => Label::Unknown,
            Some(Author::Human { .. } | Author::ExternalWriter { .. }) => Label::Unknown,
            Some(a) => Label::Producer(a),
        };
        inv.entries.insert(
            id,
            Entry {
                origin: "retained return",
                row: Row {
                    table: "engine_flag_returns",
                    key_column: "dedup",
                    key: json!(dedup),
                    column: "phase",
                },
                old_state: phase.clone(),
                state: return_outcome(&phase, routed),
                label,
                ret: None,
                written: millis(r.get("updated_at")),
                text: text(r.get("text")),
                telegram: false,
                update: None,
                carried: None,
                seconds: None,
                fate: None,
                missing: None,
                unheard: false,
            },
        );
    }
    for g in table_rows(m1, "general_deliveries") {
        let key = text(g.get("id"));
        let id = format!("o-general-{key}");
        bind(&mut inv, g.get("local_turn"), &id);
        inv.entries.insert(
            id,
            Entry {
                origin: "general delivery",
                row: Row {
                    table: "general_deliveries",
                    key_column: "id",
                    key: json!(key),
                    column: "phase",
                },
                old_state: text(g.get("phase")),
                state: general_outcome(&g, &proofs),
                label: Label::Record {
                    name: text(g.get("kind")),
                },
                ret: None,
                written: millis(g.get("created_at")),
                text: text(g.get("body")),
                telegram: false,
                update: None,
                carried: None,
                seconds: None,
                fate: match parsed(g.get("settlement"))["as"].as_str() {
                    Some("travels") => Some("travels"),
                    _ => None,
                },
                missing: None,
                unheard: false,
            },
        );
    }
    for t in table_rows(m1, "turns") {
        if let Some(status @ ("queued" | "running" | "observing")) =
            t.get("status").and_then(Value::as_str)
        {
            inv.running.push((
                Row {
                    table: "turns",
                    key_column: "id",
                    key: t.get("id").cloned().unwrap_or(Value::Null),
                    column: "status",
                },
                status.to_string(),
            ));
        }
    }
    reconcile(&mut inv, &words);
    inv
}

/// Every record of the same words is reconciled before anything is
/// labelled: when they disagree on who wrote (a Telegram message proven by
/// its sender and the instruction made of it with a contradicting source),
/// each of them is the author unknown's, never chosen between, with no
/// return to a person (`SabioAstra`'s r3: contradiction anywhere). A turn
/// is labelled after this, from all its originals ([`Inventory::turn_label`]).
fn reconcile(inv: &mut Inventory, words: &BTreeMap<String, Vec<String>>) {
    for ids in words.values() {
        let agree = ids
            .iter()
            .filter_map(|id| inv.entries.get(id))
            .map(|e| &e.label)
            .collect::<Vec<_>>()
            .windows(2)
            .all(|w| w[0] == w[1]);
        if agree {
            continue;
        }
        for id in ids {
            if let Some(e) = inv.entries.get_mut(id) {
                e.label = Label::Unknown;
                e.ret = None;
            }
        }
    }
}

/// Where a person reads the answer to an instruction, where the record
/// proves it; None otherwise. The instruction's origin and its source's must
/// agree on chat, thread and message (a message id is chat-local: the thread
/// alone proves nothing).
/// - A Telegram source in this conversation's own chat and thread: its message.
/// - A DaimonApp source (`conversation`, no Telegram message): the app
///   conversation where the human wrote and the app's input id.
fn person_return(
    doc: &Value,
    source: Option<&Map<String, Value>>,
    conv: &ConversationId,
) -> Option<(Surface, ReturnAddress)> {
    let (chat, thread) = conv.0.split_once(':')?;
    let (chat, thread): (i64, i64) = (chat.parse().ok()?, thread.parse().ok()?);
    let source = source?;
    let origin = &doc["origin"];
    let (o_chat, o_thread) = (origin["chat_id"].as_i64()?, origin["thread_id"].as_i64()?);
    let agrees = source.get("origin_chat").and_then(Value::as_i64) == Some(o_chat)
        && source.get("origin_thread").and_then(Value::as_i64) == Some(o_thread)
        && source.get("origin_message").and_then(Value::as_i64) == origin["message_id"].as_i64();
    if !agrees {
        return None;
    }
    match (
        channel_kind(&text(source.get("channel"))),
        origin["message_id"].as_i64(),
    ) {
        ("telegram", Some(message)) if o_chat == chat && o_thread == thread => Some((
            Surface::Telegram,
            ReturnAddress {
                surface: Surface::Telegram,
                conversation: conv.0.clone(),
                message: Some(message.to_string()),
            },
        )),
        ("conversation", None) => {
            let input = text(source.get("event_id"));
            (!input.is_empty()).then(|| {
                (
                    Surface::Web,
                    ReturnAddress {
                        surface: Surface::Web,
                        conversation: format!("{o_chat}:{o_thread}"),
                        message: Some(input),
                    },
                )
            })
        }
        _ => None,
    }
}
