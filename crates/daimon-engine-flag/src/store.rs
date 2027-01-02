//! The flag store: one SQLite file shared by both engines and the handover
//! driver. Every change is one `BEGIN IMMEDIATE` transaction, so the reads
//! a decision depends on and its write are one atomic step.
//!
//! Retention (§6.7): owner records are one row per moved conversation;
//! handover records end at release or abort (their history is a few rows per
//! move); journal items are deleted by [`FlagStore::compact`] once their
//! owner has claimed and applied them and they are older than the
//! retention given.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use crate::acceptance::{Accepted, InClass};
use crate::commands::{COMMAND_WAIT_MS, take_in, waiting_in};
use crate::handover::{Handover, Step, StopOutcome, WriterEvidence};
use crate::journal::{Admission, EntryPoint, IngressKind, JournalEntry};
use crate::obligation::asked_in;
use crate::{ConversationKey, Engine, FlagError, Owner, Waiting};

/// 2: `obligations.epoch` and `obligations.withdrawn_at` (review r10)
/// migrated onto stores created before them, and the ordered
/// `obligation_log` (cross-check items 5 and 9). 3: `obligations.content`;
/// later in 3, the `conversations` the new engine's entries name (#1778), a
/// table of its own that no earlier reader touches; later still in 3, the
/// `gateway_answers` an entry hands to the old Gateway (#1785), likewise, and
/// the `commands` of the app with who takes them (#1922), and the `outbox` of the
/// clients (#1787).
const SCHEMA_VERSION: &str = "3";

/// How long one act of the opener speaks for it ([`FlagStore::opener_works`]):
/// longer than its longest one.
const OPENER_MS: u64 = 60 * 60 * 1_000;

/// How long it may take to look again before whoever waits is told
/// ([`FlagStore::opener_missed`]): one opening, whose start alone may take 20
/// minutes, and its report.
const MISSED_MS: u64 = 30 * 60 * 1_000;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL,
        revision INTEGER NOT NULL, position INTEGER NOT NULL, changed_at INTEGER NOT NULL);
     CREATE TABLE IF NOT EXISTS journal(seq INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL,
        entry TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL, payload TEXT NOT NULL, at INTEGER NOT NULL,
        taken_by TEXT, applied INTEGER NOT NULL DEFAULT 0, UNIQUE(conversation, dedup));
     CREATE INDEX IF NOT EXISTS journal_unapplied ON journal(taken_by, seq) WHERE applied = 0;
     CREATE TABLE IF NOT EXISTS cursors(conversation TEXT NOT NULL, engine TEXT NOT NULL, position INTEGER NOT NULL,
        PRIMARY KEY(conversation, engine));
     CREATE TABLE IF NOT EXISTS handovers(id TEXT NOT NULL UNIQUE, conversation TEXT PRIMARY KEY,
        from_engine TEXT NOT NULL, to_engine TEXT NOT NULL, expected_revision INTEGER NOT NULL,
        step TEXT NOT NULL, position INTEGER, bundle TEXT, writer TEXT,
        lease_until INTEGER NOT NULL, started_at INTEGER NOT NULL);
     CREATE TABLE IF NOT EXISTS history(seq INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL,
        at INTEGER NOT NULL, event TEXT NOT NULL);
     CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
     CREATE TABLE IF NOT EXISTS admissions(id INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL,
        engine TEXT NOT NULL, until INTEGER NOT NULL);
     CREATE TABLE IF NOT EXISTS obligations(id TEXT PRIMARY KEY, requester TEXT NOT NULL, executor TEXT NOT NULL,
        instruction TEXT NOT NULL, author TEXT NOT NULL, state TEXT NOT NULL, created_at INTEGER NOT NULL,
        epoch TEXT NOT NULL DEFAULT '', withdrawn_at INTEGER, content TEXT);
     CREATE INDEX IF NOT EXISTS obligations_by_state ON obligations(state, created_at, id, requester);
     CREATE TABLE IF NOT EXISTS obligation_events(event_id TEXT PRIMARY KEY, obligation TEXT NOT NULL REFERENCES obligations(id),
        kind TEXT NOT NULL, body TEXT NOT NULL, emitted_by TEXT NOT NULL, emitted_at INTEGER NOT NULL,
        receipt TEXT, delivered_by TEXT, delivered_at INTEGER);
     CREATE INDEX IF NOT EXISTS obligation_events_by_obligation ON obligation_events(obligation, kind);
     CREATE INDEX IF NOT EXISTS obligation_events_undelivered ON obligation_events(emitted_at) WHERE receipt IS NULL;
     CREATE TABLE IF NOT EXISTS obligation_log(seq INTEGER PRIMARY KEY AUTOINCREMENT,
        obligation TEXT NOT NULL REFERENCES obligations(id), event_id TEXT, step TEXT NOT NULL, at INTEGER NOT NULL);
     CREATE INDEX IF NOT EXISTS obligation_log_event ON obligation_log(event_id);
     CREATE TABLE IF NOT EXISTS requests(requester TEXT NOT NULL, consultation TEXT NOT NULL, body TEXT NOT NULL,
        state TEXT NOT NULL, obligation TEXT, reason TEXT, receipt TEXT, at INTEGER NOT NULL,
        PRIMARY KEY(requester, consultation));
     CREATE TABLE IF NOT EXISTS told(seq INTEGER PRIMARY KEY, conversation TEXT NOT NULL, entry TEXT NOT NULL,
        kind TEXT NOT NULL, dedup TEXT NOT NULL, payload TEXT NOT NULL, at INTEGER NOT NULL,
        address TEXT NOT NULL, closed_at INTEGER NOT NULL, UNIQUE(conversation, dedup));
     CREATE INDEX IF NOT EXISTS requests_by_state ON requests(state, at);
     CREATE TABLE IF NOT EXISTS conversations(id TEXT PRIMARY KEY, name TEXT NOT NULL, at INTEGER NOT NULL);";

/// What an engine reserved and did not confirm, of every conversation.
pub(crate) fn unapplied_sql() -> String {
    format!("SELECT {ENTRY_COLUMNS} FROM journal WHERE taken_by = ?1 AND applied = 0 ORDER BY seq")
}

/// [`FlagStore::waiting_conversation`], also within a write.
fn waiting_on(
    conn: &Connection,
    engine: Engine,
    key: &ConversationKey,
) -> Result<Vec<JournalEntry>, FlagError> {
    let mut found = entries(
        conn,
        &format!(
            "SELECT {ENTRY_COLUMNS} FROM journal j WHERE j.conversation = ?2 AND j.applied = 0
               AND (j.taken_by = ?1 OR (j.taken_by IS NULL
                    AND j.seq > COALESCE((SELECT position FROM cursors c WHERE c.conversation = j.conversation AND c.engine = ?1), 0)))
             ORDER BY j.seq"
        ),
        &[&engine.as_str(), &key.as_str()],
    )?;
    for taken in [true, false] {
        found.extend(waiting_in(conn, key, engine, taken)?);
    }
    found.sort_by_key(|e| e.seq);
    Ok(found)
}

/// Whether a handover of any conversation is in progress, or was left so.
fn any_handover(conn: &Connection) -> Result<bool, FlagError> {
    let sql = "SELECT EXISTS(SELECT 1 FROM handovers)";
    Ok(conn.query_row(sql, [], |r| r.get(0))?)
}

/// The flag store.
pub struct FlagStore {
    pub(crate) conn: Connection,
    /// Which one who opened it asked for, where they said it ([`FlagStore::of`]).
    of: Option<String>,
}

/// What `meta` calls which store this is: random, and made with it.
const IDENTITY: &str = "identity";

pub(crate) fn u(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

pub(crate) fn i(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

pub(crate) fn owner_in(conn: &Connection, key: &ConversationKey) -> Result<Owner, FlagError> {
    let row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT engine, revision, position FROM owners WHERE conversation = ?1",
            params![key.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match row {
        // Only here is the mark read: where it is not set, or in a store that
        // never had it, nothing changes.
        None if off_in(conn)? => Ok(Owner::NOBODY),
        None => Ok(Owner::DEFAULT),
        Some((engine, revision, position)) => Ok(Owner {
            engine: Some(crate::named(&engine)?),
            revision: u(revision),
            position: u(position),
        }),
    }
}

pub(crate) fn cursor_in(
    conn: &Connection,
    key: &ConversationKey,
    engine: Engine,
) -> Result<u64, FlagError> {
    Ok(conn
        .query_row(
            "SELECT position FROM cursors WHERE conversation = ?1 AND engine = ?2",
            params![key.as_str(), engine.as_str()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map_or(0, u))
}

fn name_in(
    conn: &Connection,
    key: &ConversationKey,
    name: &str,
    now: u64,
) -> Result<(), FlagError> {
    conn.execute(
        "INSERT INTO conversations(id, name, at) VALUES(?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, at = excluded.at",
        params![key.as_str(), name, i(now)],
    )?;
    Ok(())
}

fn set_cursor(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    engine: Engine,
    position: u64,
) -> Result<(), FlagError> {
    tx.execute(
        "INSERT INTO cursors(conversation, engine, position) VALUES(?1, ?2, ?3)
         ON CONFLICT(conversation, engine) DO UPDATE SET position = excluded.position",
        params![key.as_str(), engine.as_str(), i(position)],
    )?;
    Ok(())
}

const HANDOVER_JSON: &str = "SELECT json_object('id', id, 'conversation', conversation,
    'from', from_engine, 'to', to_engine, 'expected_revision', expected_revision, 'step', step,
    'position', position, 'bundle', bundle, 'writer', json(writer), 'lease_until', lease_until,
    'started_at', started_at) FROM handovers";

/// Handovers matching a condition on one argument.
fn handovers(
    conn: &Connection,
    condition: &str,
    arg: &dyn rusqlite::ToSql,
) -> Result<Vec<Handover>, FlagError> {
    let mut stmt = conn.prepare(&format!("{HANDOVER_JSON} WHERE {condition}"))?;
    let rows = stmt.query_map([arg], |r| r.get::<_, String>(0))?;
    rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
}

pub(crate) fn handover_of(
    conn: &Connection,
    key: &ConversationKey,
) -> Result<Option<Handover>, FlagError> {
    Ok(handovers(conn, "conversation = ?1", &key.as_str())?.pop())
}

fn handover_by_id(conn: &Connection, id: &str) -> Result<Option<Handover>, FlagError> {
    Ok(handovers(conn, "id = ?1", &id)?.pop())
}

/// The acceptance a handover began under, or was given after
/// ([`FlagStore::accept`]), as its history keeps it.
fn acceptance_in(conn: &Connection, h: &Handover) -> Result<Value, FlagError> {
    let events = conn
        .prepare("SELECT event FROM history WHERE conversation = ?1 ORDER BY seq")?
        .query_map(params![h.conversation.as_str()], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut given = Value::Null;
    for e in &events {
        let mut e: Value = serde_json::from_str(e)?;
        if (e["event"] == "begun" || e["event"] == "accepted") && e["handover"] == h.id.as_str() {
            given = e["acceptance"].take();
        }
    }
    Ok(given)
}

/// Why this acceptance does not let its conversation go to the new core: it is
/// over, the class that it is of was stopped, its key is another spelling of a topic's, or a word of it let another
/// loss go already. Asked by whoever changes
/// the owner, in that same transaction.
fn unfit(
    conn: &Connection,
    key: &ConversationKey,
    accepted: &Value,
    now: u64,
) -> Result<Option<String>, FlagError> {
    if let Some(why) = over(accepted, now) {
        return Ok(Some(why));
    }
    // One stopped after this conversation was accepted by it, too.
    if let Some(class) = accepted["class"].as_str()
        && let Some(kept) = kept_in(conn, class)?
        && kept["commit"] == accepted["commit"]
        && let Some(why) = kept["stopped"].as_str()
    {
        return Ok(Some(stopped(why)));
    }
    spent(conn, key, accepted)
}

fn stopped(why: &str) -> String {
    format!("moves of its class are stopped: {why}")
}

pub(crate) fn kept_in(conn: &Connection, key: &str) -> Result<Option<Value>, FlagError> {
    let text: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?;
    Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
}

/// Whether the old engine is switched off here ([`FlagStore::old_engine_off`]).
pub(crate) fn off_in(conn: &Connection) -> Result<bool, FlagError> {
    Ok(kept_in(conn, "old_engine_off")? == Some(Value::Bool(true)))
}

fn identity_in(conn: &Connection) -> Result<Option<String>, FlagError> {
    let sql = "SELECT value FROM meta WHERE key = ?1";
    Ok(conn.query_row(sql, [IDENTITY], |r| r.get(0)).optional()?)
}

/// [`FlagStore::opener_works`], also within a write.
fn opener_works_in(conn: &Connection, now: u64) -> Result<bool, FlagError> {
    Ok(opener_worked_in(conn)?.is_some_and(|at| now < at.saturating_add(OPENER_MS)))
}

fn opener_worked_in(conn: &Connection) -> Result<Option<u64>, FlagError> {
    let at: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'opener_worked_at'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(at.and_then(|at| at.parse().ok()))
}

/// [`FlagStore::common_topic_accepted`], also within a write.
fn common_accepted_in(conn: &Connection, now: u64) -> Result<bool, FlagError> {
    let class = kept_in(conn, "common_topic")?;
    let Some(class) = class.as_ref().and_then(|c| c["class"].as_str()) else {
        return Ok(false);
    };
    Ok(kept_in(conn, class)?
        .filter(|k| k["commit"].is_string())
        .filter(|k| kept_in(conn, "opener_commit").is_ok_and(|c| c.as_ref() == Some(&k["commit"])))
        .is_some_and(|k| k["stopped"].is_null() && over(&k, now).is_none()))
}

fn words(accepted: &Value) -> Option<&serde_json::Map<String, Value>> {
    accepted["words"].as_object().filter(|w| !w.is_empty())
}

/// The word of this acceptance that already let go of another row, or of the
/// same one of another conversation. Only a move that changed the owner uses a
/// word, and its history says which: `assigned`, or the `begun` of a handover
/// that `flipped`. A message is its chat's: other chats count from one too.
fn spent(
    conn: &Connection,
    key: &ConversationKey,
    accepted: &Value,
) -> Result<Option<String>, FlagError> {
    // One spelling per topic: another would be another conversation here, and
    // a message is of the chat its key names.
    match canonical_key(key.as_str()) {
        Some(c) if c != key.as_str() => {
            return Ok(Some(format!("{key} is not how its topic is written: {c}")));
        }
        None if words(accepted).is_some() => {
            return Ok(Some(format!(
                "{key} names no chat, so no message in it lets go of a row"
            )));
        }
        _ => {}
    }
    let Some(words) = words(accepted) else {
        return Ok(None);
    };
    let chat = |k: &str| explicit_key(k).map(|(chat, _)| chat);
    let events = conn
        .prepare("SELECT conversation, event FROM history ORDER BY seq")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut begun = BTreeMap::new();
    for (moved, event) in events {
        // One that cannot be read may be of this chat.
        if chat(&moved).is_some_and(|c| Some(c) != chat(key.as_str())) {
            continue;
        }
        let mut e: Value = serde_json::from_str(&event)?;
        let id = e["handover"].as_str().unwrap_or_default().to_string();
        let used = match e["event"].as_str() {
            Some("begun" | "accepted") => {
                begun.insert(id, e["acceptance"]["words"].take());
                continue;
            }
            Some("flipped") => begun.remove(&id).unwrap_or(Value::Null),
            Some("assigned") => e["acceptance"]["words"].take(),
            _ => continue,
        };
        for (row, citation) in used.as_object().into_iter().flatten() {
            if let Some((now_for, _)) = words.iter().find(|(r, c)| {
                crate::acceptance::same_word(
                    c.as_str().unwrap_or_default(),
                    citation.as_str().unwrap_or_default(),
                ) && (*r != row || canonical_key(&moved).as_deref() != Some(key.as_str()))
            }) {
                return Ok(Some(format!(
                    "{}, given as the word for {now_for}, already let go of {row} when {moved} moved: a word is for one conversation and one row, so ask for a message of its own",
                    citation.as_str().unwrap_or_default()
                )));
            }
        }
    }
    Ok(None)
}

/// Why this acceptance does not speak for its conversation any more.
fn over(accepted: &Value, now: u64) -> Option<String> {
    match accepted["until"].as_u64() {
        _ if accepted.is_null() => None,
        Some(until) if now <= until => None,
        Some(_) => Some("its acceptance report is over 24 hours old".into()),
        None => Some("its acceptance report does not say until when it holds".into()),
    }
}

fn put_handover(tx: &Transaction<'_>, h: &Handover) -> Result<(), FlagError> {
    tx.execute(
        "INSERT INTO handovers(id, conversation, from_engine, to_engine, expected_revision, step, position, bundle, writer, lease_until, started_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(conversation) DO UPDATE SET step = excluded.step, position = excluded.position,
           bundle = excluded.bundle, writer = excluded.writer, lease_until = excluded.lease_until
         WHERE handovers.id = excluded.id",
        params![
            h.id,
            h.conversation.as_str(),
            h.from.as_str(),
            h.to.as_str(),
            i(h.expected_revision),
            h.step.as_str(),
            h.position.map(i),
            h.bundle,
            h.writer.as_ref().map(serde_json::to_string).transpose()?,
            i(h.lease_until),
            i(h.started_at),
        ],
    )?;
    Ok(())
}

/// What `meta` calls the leave of a conversation to move
/// ([`FlagStore::may_move`]).
const MAY_MOVE: &str = "may_move:";

/// For how long one look of whoever moves the topics speaks for it
/// ([`FlagStore::mover_looks`]): longer than one move and one measure.
const MOVER_MS: u64 = 20 * 60 * 1_000;

/// What waits for an engine that is switched off, in one conversation: the
/// words of a person, or else what others commissioned ([`FlagStore::held`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Held {
    /// The conversation.
    pub conversation: ConversationKey,
    /// The person wrote there. Without it nobody did, and what follows is of
    /// the commissions in `asked`.
    pub person: bool,
    /// What other conversations commissioned to it, the oldest first.
    pub asked: Vec<crate::Asked>,
    /// How many messages of theirs wait.
    pub items: u64,
    /// The first of them.
    pub since: u64,
    /// The one before the last, when there is one.
    pub before: Option<u64>,
    /// They stopped the conversation before it and did not say `/resume`
    /// since: it is not answered until they do.
    pub stopped: bool,
    /// The last of them: its position (of a commission, when it came), when it
    /// came and its id.
    pub seq: u64,
    /// When the last one came.
    pub at: u64,
    /// The transport's id of the last one.
    pub dedup: String,
}

impl Held {
    /// What waits where nobody wrote: these commissions, the oldest first.
    fn commissioned(asked: Vec<crate::Asked>, stopped: bool) -> Option<Self> {
        let (first, last) = (asked.first()?, asked.last()?);
        Some(Self {
            conversation: last.executor.clone(),
            person: false,
            items: asked.len() as u64,
            since: first.at,
            before: asked.iter().rev().nth(1).map(|before| before.at),
            stopped,
            seq: last.at,
            at: last.at,
            dedup: format!("instruction:{}", last.instruction),
            asked,
        })
    }
}

/// What the person wrote that waits in each conversation that `engine` has:
/// by conversation, and those that they stopped and did not resume since.
#[allow(clippy::type_complexity)]
fn written_in(
    conn: &Connection,
    human: i64,
    engine: Engine,
) -> Result<
    (
        std::collections::BTreeMap<String, Held>,
        std::collections::BTreeSet<String>,
    ),
    FlagError,
> {
    let waiting = entries(
            conn,
            &format!(
                "SELECT {ENTRY_COLUMNS} FROM journal j
                 WHERE COALESCE((SELECT engine FROM owners o WHERE o.conversation = j.conversation), 'old') = ?1
                   AND j.applied = 0
                   AND j.seq > COALESCE((SELECT position FROM cursors c WHERE c.conversation = j.conversation AND c.engine = ?1), 0)
                 ORDER BY j.seq"
            ),
            &[&engine.as_str()],
        )?;
    let mut out: std::collections::BTreeMap<String, Held> = std::collections::BTreeMap::new();
    let mut stopped = std::collections::BTreeSet::new();
    for e in waiting {
        let key = e.conversation.as_str();
        if e.is_stop() {
            out.remove(key);
            stopped.insert(key.to_owned());
        } else if says(&e, human) {
            // What was said while it was stopped is answered from here on.
            if resumes(&e) && stopped.remove(key) {
                out.remove(key);
            }
            let last = out.get(key);
            let held = Held {
                conversation: e.conversation.clone(),
                person: true,
                asked: Vec::new(),
                items: last.map_or(0, |h| h.items) + 1,
                since: last.map_or(e.at, |h| h.since),
                before: last.map(|h| h.at),
                stopped: stopped.contains(key),
                seq: e.seq,
                at: e.at,
                dedup: e.dedup,
            };
            out.insert(held.conversation.as_str().to_owned(), held);
        }
    }
    Ok((out, stopped))
}

/// [`FlagStore::held`], also within a write.
fn held_in(conn: &Connection, human: i64) -> Result<Vec<Held>, FlagError> {
    let (mut out, stopped) = written_in(conn, human, Engine::Old)?;
    let mut asked = std::collections::BTreeMap::<_, Vec<_>>::new();
    for one in asked_in(conn, None)? {
        if owner_in(conn, &one.executor)?.kept_by() == Engine::Old {
            let key = one.executor.as_str().to_owned();
            asked.entry(key).or_default().push(one);
        }
    }
    for (key, all) in asked {
        if let Some(held) = out.get_mut(&key) {
            held.asked = all;
        } else if let Some(held) = Held::commissioned(all, stopped.contains(&key)) {
            out.insert(key, held);
        }
    }
    let mut out: Vec<_> = out.into_values().collect();
    out.sort_by_key(|h| (!h.person, h.since));
    Ok(out)
}

/// What of this waits still: what the person wrote there, or else the
/// commissions of it that nobody withdrew, unless the person stopped it.
fn still_held(conn: &Connection, of: &Held, human: i64) -> Result<Option<Held>, FlagError> {
    let mut held = held_in(conn, human)?.into_iter();
    let Some(mut held) = held.find(|h| h.conversation == of.conversation) else {
        return Ok(None);
    };
    if held.person {
        return Ok(Some(held));
    }
    held.asked.retain(|a| of.asked.iter().any(|o| o.id == a.id));
    Ok(Held::commissioned(held.asked, held.stopped).filter(|h| !h.stopped))
}

/// Whether a handover was begun by commissions alone and none of them waits
/// any more: each was withdrawn or ended meanwhile.
fn withdrawn_in(conn: &Connection, h: &Handover) -> Result<bool, FlagError> {
    let cause: Option<String> = conn
        .query_row(
            "SELECT json_extract(event, '$.cause') FROM history
             WHERE conversation = ?1 AND json_extract(event, '$.event') = 'begun'
               AND json_extract(event, '$.handover') = ?2",
            params![h.conversation.as_str(), h.id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let cause: Value = cause.map_or(Ok(Value::Null), |c| serde_json::from_str(&c))?;
    let Some(ids) = cause["asked"]
        .as_array()
        .filter(|_| cause["person"] == false)
    else {
        return Ok(false);
    };
    let waits = asked_in(conn, Some(&h.conversation))?;
    Ok(!waits.iter().any(|a| ids.iter().any(|i| i["id"] == *a.id)))
}

/// Whether an item is only a name or an icon that the topic got: no engine
/// answers it.
fn renames(e: &JournalEntry) -> bool {
    e.entry == EntryPoint::Telegram
        && ["forum_topic_created", "forum_topic_edited"]
            .iter()
            .any(|k| e.payload["message"][k].is_object())
}

/// Whether nobody is answered anything when a conversation that is stopped
/// takes this item: words and returns wait there, and a command does not.
fn quiet(e: &JournalEntry) -> bool {
    let p = &e.payload;
    let typed = p["text"]
        .as_str()
        .is_some_and(|t| t.trim().starts_with('/'));
    let command = typed || p["x_control"]["command"].is_string();
    e.is_stop() || renames(e) || e.kind != IngressKind::Control && !command
}

/// The Stop that keeps a conversation that sleeps closed, among what `waits`
/// in its journal: the last one, with nothing there that is answered also
/// while it is stopped, a `/resume` the first.
fn stands(waits: &[JournalEntry]) -> Option<&JournalEntry> {
    let last = waits.iter().rfind(|e| e.is_stop())?;
    waits.iter().all(quiet).then_some(last)
}

/// What waits in the journal of one that sleeps, the oldest first.
fn waits_asleep(conn: &Connection, key: &ConversationKey) -> Result<Vec<JournalEntry>, FlagError> {
    entries(
        conn,
        &format!(
            "SELECT {ENTRY_COLUMNS} FROM journal j WHERE conversation = ?1 AND applied = 0
               AND (taken_by IS NOT NULL OR seq > COALESCE((SELECT position FROM cursors c
                    WHERE c.conversation = j.conversation AND c.engine = 'old'), 0)) ORDER BY seq"
        ),
        &[&key.as_str()],
    )
}

/// Whether an item takes a Stop back.
fn resumes(e: &JournalEntry) -> bool {
    let p = &e.payload;
    p["x_control"]["command"] == "/resume"
        || [&p["text"], &p["message"]["text"]]
            .iter()
            .any(|t| t.as_str().is_some_and(|t| t.trim() == "/resume"))
}

/// Whether an item is something that this person says and somebody is to
/// answer: words, a file, a voice or a command, in the conversation or from
/// the app. A rename, an icon, a pressed button, a lone sticker, another
/// member's message and what a conversation asks are not.
fn says(e: &JournalEntry, human: i64) -> bool {
    let p = &e.payload;
    let words = |v: &Value| v.as_str().is_some_and(|t| !t.trim().is_empty());
    match e.entry {
        EntryPoint::Telegram => {
            let m = &p["message"];
            let brought = |k: &str| match &m[k] {
                Value::Array(all) => !all.is_empty(),
                one => one.is_object(),
            };
            m["from"]["id"].as_i64() == Some(human)
                && (words(&m["text"])
                    || words(&m["caption"])
                    || ["photo", "document", "audio", "voice", "video"]
                        .into_iter()
                        .any(brought))
        }
        EntryPoint::Web | EntryPoint::SessionRequest => {
            p["author"].as_i64() == Some(human)
                && p["obligation"].is_null()
                && p["op"].is_null()
                && (words(&p["text"]) || p["files"].as_array().is_some_and(|f| !f.is_empty()))
        }
        _ => false,
    }
}

/// What this person sent to one that sleeps, by whatever way, and nobody took:
/// words, files, commands, a Stop, a pressed button. Not a name or an icon that
/// they gave the topic, nor what a conversation asks.
fn untold_in(
    conn: &Connection,
    key: &ConversationKey,
    human: i64,
) -> Result<Vec<JournalEntry>, FlagError> {
    let mut waits = entries(
        conn,
        &format!(
            "SELECT {ENTRY_COLUMNS} FROM journal j WHERE conversation = ?1 AND applied = 0 AND taken_by IS NULL
               AND seq > COALESCE((SELECT position FROM cursors c
                    WHERE c.conversation = j.conversation AND c.engine = 'old'), 0) ORDER BY seq"
        ),
        &[&key.as_str()],
    )?;
    waits.retain(|e| sent(e, human));
    Ok(waits)
}

/// Whether this person sent it and waits for an answer.
fn sent(e: &JournalEntry, human: i64) -> bool {
    let p = &e.payload;
    match e.entry {
        EntryPoint::Telegram if p["callback_query"].is_object() => {
            p["callback_query"]["from"]["id"].as_i64() == Some(human)
        }
        EntryPoint::Telegram => {
            says(e, human)
                || p["message"]["sticker"].is_object()
                    && p["message"]["from"]["id"].as_i64() == Some(human)
        }
        EntryPoint::Web | EntryPoint::SessionRequest => {
            p["author"].as_i64() == Some(human) && p["obligation"].is_null()
        }
        _ => false,
    }
}

/// How long what was closed is kept: longer than Telegram or the app sends the
/// same thing again.
const TOLD_KEPT_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

fn forget_told(tx: &Transaction<'_>, now: u64, keep_ms: u64) -> Result<usize, FlagError> {
    Ok(tx.execute(
        "DELETE FROM told WHERE closed_at < ?1",
        params![i(now.saturating_sub(keep_ms))],
    )?)
}

fn forget_moves(tx: &Transaction<'_>) -> Result<(), FlagError> {
    tx.execute(
        "DELETE FROM meta WHERE substr(key, 1, ?1) = ?2",
        params![i(MAY_MOVE.len() as u64), MAY_MOVE],
    )?;
    Ok(())
}

/// Writes the handover and its `begun`; the caller checked that it may.
#[allow(clippy::too_many_arguments)]
fn begin_in(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    owner: &Owner,
    to: Engine,
    now: u64,
    lease_ms: u64,
    accepted: Option<&Accepted>,
    (by, cause, carries): (&str, Option<&Held>, &[String]),
) -> Result<Handover, FlagError> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))?;
    let h = Handover {
        id: format!("hv-{}-{}-{}", owner.revision + 1, now, n + 1),
        conversation: key.clone(),
        from: owner.kept_by(),
        to,
        expected_revision: owner.revision,
        step: Step::Begun,
        position: None,
        bundle: None,
        writer: None,
        lease_until: now.saturating_add(lease_ms),
        started_at: now,
    };
    put_handover(tx, &h)?;
    let mut begun = json!({"handover": h.id, "event": "begun", "from": h.from.as_str(), "to": to.as_str(),
        "revision": owner.revision, "acceptance": accepted, "by": by, "cause": cause});
    if !carries.is_empty() {
        begun["carries"] = json!(carries);
    }
    record(tx, key, now, &begun)?;
    Ok(h)
}

fn record(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    now: u64,
    event: &Value,
) -> Result<(), FlagError> {
    tx.execute(
        "INSERT INTO history(conversation, at, event) VALUES(?1, ?2, ?3)",
        params![key.as_str(), i(now), event.to_string()],
    )?;
    Ok(())
}

fn end_handover(
    tx: &Transaction<'_>,
    h: &Handover,
    now: u64,
    event: &Value,
) -> Result<(), FlagError> {
    tx.execute("DELETE FROM handovers WHERE id = ?1", params![h.id])?;
    record(tx, &h.conversation, now, event)
}

fn abort_in(tx: &Transaction<'_>, h: &Handover, now: u64, reason: &str) -> Result<(), FlagError> {
    end_handover(
        tx,
        h,
        now,
        &json!({"handover": h.id, "event": "aborted", "at_step": h.step.as_str(), "reason": reason,
                "owner": h.from.as_str()}),
    )
}

fn release_in(tx: &Transaction<'_>, h: &Handover, now: u64, reason: &str) -> Result<(), FlagError> {
    end_handover(
        tx,
        h,
        now,
        &json!({"handover": h.id, "event": "released", "reason": reason, "owner": h.to.as_str()}),
    )
}

/// Orphan recovery (§6.6): a handover whose lease ran out is aborted, or
/// released if its conditional write already committed. So is, before that
/// write, one that commissions began and that nobody waits for any more.
pub(crate) fn expire_in(tx: &Transaction<'_>, now: u64) -> Result<(), FlagError> {
    for h in handovers(tx, "lease_until < ?1", &i(now))? {
        if h.step == Step::Flipped {
            release_in(tx, &h, now, "lease expired after the flip")?;
        } else {
            abort_in(tx, &h, now, "lease expired")?;
        }
    }
    for h in handovers(tx, "step <> ?1", &Step::Flipped.as_str())? {
        if withdrawn_in(tx, &h)? {
            abort_in(tx, &h, now, "withdrawn")?;
        }
    }
    Ok(())
}

/// The handover a write is for, once what ended meanwhile did. That stays
/// written also when it is this one.
fn going<'c>(
    tx: Transaction<'c>,
    id: &str,
    now: u64,
) -> Result<(Transaction<'c>, Handover), FlagError> {
    expire_in(&tx, now)?;
    let Some(h) = handover_by_id(&tx, id)? else {
        tx.commit()?;
        return Err(FlagError::NoHandover(id.into()));
    };
    Ok((tx, h))
}

/// Grants a direct admission and returns its id. It holds the
/// conversation's rest until the entry point releases exactly this id
/// ([`FlagStore::release_direct`]) or the engine that holds it restarts
/// ([`FlagStore::release_engine_admissions`]): a handler that still runs
/// keeps the right to write, so no time limit ends it.
fn grant_direct(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    engine: Engine,
    now: u64,
) -> Result<u64, FlagError> {
    tx.execute(
        "INSERT INTO admissions(conversation, engine, until) VALUES(?1, ?2, ?3)",
        params![key.as_str(), engine.as_str(), i(now)],
    )?;
    Ok(u(tx.last_insert_rowid()))
}

fn pending_direct(conn: &Connection, key: &ConversationKey) -> Result<u64, FlagError> {
    Ok(u(conn.query_row(
        "SELECT COUNT(*) FROM admissions WHERE conversation = ?1",
        params![key.as_str()],
        |r| r.get::<_, i64>(0),
    )?))
}

fn quiet_in(conn: &Connection, key: &ConversationKey, engine: Engine) -> Result<bool, FlagError> {
    Ok(handover_of(conn, key)?.is_none()
        && unclaimed_in(conn, key, engine)? == 0
        && unapplied_in(conn, key, engine)? == 0)
}

fn unapplied_in(
    conn: &Connection,
    key: &ConversationKey,
    engine: Engine,
) -> Result<u64, FlagError> {
    Ok(u(conn.query_row(
        "SELECT COUNT(*) FROM journal WHERE conversation = ?1 AND taken_by = ?2 AND applied = 0",
        params![key.as_str(), engine.as_str()],
        |r| r.get::<_, i64>(0),
    )?) + waiting_in(conn, key, engine, true)?.len() as u64)
}

fn unclaimed_in(
    conn: &Connection,
    key: &ConversationKey,
    engine: Engine,
) -> Result<u64, FlagError> {
    let cursor = cursor_in(conn, key, engine)?;
    Ok(u(conn.query_row(
        "SELECT COUNT(*) FROM journal WHERE conversation = ?1 AND seq > ?2",
        params![key.as_str(), i(cursor)],
        |r| r.get::<_, i64>(0),
    )?) + waiting_in(conn, key, engine, false)?.len() as u64)
}

pub(crate) const ENTRY_COLUMNS: &str =
    "json_object('seq', seq, 'conversation', conversation, 'entry', entry,
    'kind', kind, 'dedup', dedup, 'payload', json(payload), 'at', at)";

pub(crate) fn entries(
    conn: &Connection,
    sql: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<JournalEntry>, FlagError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(args, |r| r.get::<_, String>(0))?;
    rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
}

impl FlagStore {
    /// Opens (or creates) the flag store file. Both engines and the driver
    /// open the same file; writers wait for each other up to ten seconds.
    pub fn open(path: &Path) -> Result<Self, FlagError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.busy_timeout(Duration::from_secs(10))?;
        Self::init(conn)
    }

    /// The store as it is, for a reader that changes nothing in it: neither its
    /// schema, which another release may own, nor its file. One that is not
    /// there yet is empty.
    pub fn read_only(path: &Path) -> Result<Self, FlagError> {
        if !path.exists() {
            return Self::memory();
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        Ok(Self { conn, of: None })
    }

    /// The store of this identity, for who knows something of that one and of no
    /// other. A path, or a file, does not say which it is: another one may be in
    /// its place, and what it does not have says nothing of the one that was
    /// there. It is looked at here, and again in each write and in
    /// [`FlagStore::notice_stands`], in their transaction; another reading may be of one
    /// that came after. None is made here, nor is the schema of the one that is there.
    ///
    /// # Errors
    /// [`FlagError::AnotherStore`], also where it has no identity; or none is there.
    pub fn of(path: &Path, identity: &str) -> Result<Self, FlagError> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(10))?;
        let of = Some(identity.to_owned());
        let store = Self { conn, of };
        store.is_that()?;
        Ok(store)
    }

    /// Which store this is. None: one that no release that gives it opened yet, or
    /// there is none. A copy of a store is the same one, as it was then.
    pub fn identity(path: &Path) -> Result<Option<String>, FlagError> {
        // The file is opened once and as it is. To look first whether it is there says
        // nothing of when it is opened, and a store made meanwhile would be another one.
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let conn = match Connection::open_with_flags(path, flags) {
            Ok(conn) => conn,
            Err(e) => {
                let why = std::fs::metadata(path).err().map(|e| e.kind());
                let none = why == Some(std::io::ErrorKind::NotFound);
                return if none { Ok(None) } else { Err(e.into()) };
            }
        };
        conn.busy_timeout(Duration::from_secs(10))?;
        identity_in(&conn)
    }

    pub(crate) fn is_that(&self) -> Result<(), FlagError> {
        match &self.of {
            Some(of) if identity_in(&self.conn)?.as_ref() != Some(of) => {
                Err(FlagError::AnotherStore)
            }
            _ => Ok(()),
        }
    }

    /// An in-memory store for tests.
    pub fn memory() -> Result<Self, FlagError> {
        Self::init(Connection::open_in_memory()?)
    }

    /// Creates the schema, or migrates a store created by an earlier
    /// version, in one transaction: a failure leaves the file as it was.
    fn init(mut conn: Connection) -> Result<Self, FlagError> {
        // Foreign keys on, and checked (the obligation events and log
        // reference their obligation): the bundled SQLite has them on by
        // default; another build, or a connection inside a transaction, may
        // not (cross-check item 9).
        conn.pragma_update(None, "foreign_keys", "ON")?;
        if conn.pragma_query_value(None, "foreign_keys", |r| r.get::<_, i64>(0))? != 1 {
            return Err(FlagError::Corrupt("foreign keys are not enforced".into()));
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA)?;
        tx.execute_batch(crate::intent::INTENTS)?;
        tx.execute_batch(crate::bot::BOT_BUDGET)?;
        tx.execute_batch(crate::gateway::GATEWAY_DELIVERIES)?;
        tx.execute_batch(crate::gateway::JOURNAL_OUTCOMES)?;
        tx.execute_batch(crate::outbox::OUTBOX)?;
        tx.execute_batch(crate::commands::COMMANDS)?;
        tx.execute_batch(crate::pauses::PAUSES)?;
        tx.execute_batch(crate::holds::HOLDS)?;
        tx.execute_batch(crate::away::PUT_AWAY)?;
        tx.execute_batch(crate::given::GIVEN)?;
        tx.execute_batch(crate::aside::ASIDE)?;
        for (column, definition) in crate::gateway::GATEWAY_COLUMNS {
            let sql =
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('gateway_answers') WHERE name = ?1)";
            if !tx.query_row(sql, [column], |r| r.get::<_, bool>(0))? {
                tx.execute_batch(&format!(
                    "ALTER TABLE gateway_answers ADD COLUMN {column} {definition}"
                ))?;
            }
        }
        // Columns added after the table was first created: `CREATE TABLE IF
        // NOT EXISTS` leaves an existing table as it was (cross-check item
        // 9). Existing rows, their ids and receipts, stay as they are.
        for (column, definition) in [
            ("epoch", "TEXT NOT NULL DEFAULT ''"),
            ("withdrawn_at", "INTEGER"),
            ("content", "TEXT"),
        ] {
            let sql =
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('obligations') WHERE name = ?1)";
            if !tx.query_row(sql, [column], |r| r.get::<_, bool>(0))? {
                tx.execute_batch(&format!(
                    "ALTER TABLE obligations ADD COLUMN {column} {definition}"
                ))?;
            }
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('schema', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value WHERE meta.value <> excluded.value",
            params![SCHEMA_VERSION],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES(?1, lower(hex(randomblob(16))))",
            [IDENTITY],
        )?;
        tx.commit()?;
        Ok(Self { conn, of: None })
    }

    pub(crate) fn tx(&mut self) -> Result<Transaction<'_>, FlagError> {
        let Self { conn, of } = self;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if of.is_some() && identity_in(&tx)? != *of {
            return Err(FlagError::AnotherStore);
        }
        Ok(tx)
    }

    // ---- conversations of the new engine (#1778) -------------------------

    /// An entry names the conversation it serves, once at start: how the
    /// others find it by name.
    pub fn register_conversation(
        &mut self,
        key: &ConversationKey,
        name: &str,
        now: u64,
    ) -> Result<(), FlagError> {
        name_in(&self.conn, key, name, now)
    }

    /// Whoever opens the entries of the topics born here worked at `now`
    /// (`scripts/topic/open_topic.py`, #1778), with the release of this binary.
    pub fn opener_worked(&mut self, now: u64) -> Result<(), FlagError> {
        self.keep("opener_commit", &json!(crate::acceptance::commit()))?;
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES('opener_worked_at', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![now.to_string()],
        )?;
        Ok(())
    }

    /// Whether somebody opens those entries: it is switched on, and worked in
    /// the last hour. Without it a topic with no entry is served by nobody.
    pub fn opener_works(&self, now: u64) -> Result<bool, FlagError> {
        opener_works_in(&self.conn, now)
    }

    /// Since when whoever opens those entries is missed: it did not begin to
    /// look for as long as the longest look takes. 0: it never worked here.
    pub fn opener_missed(&self, now: u64) -> Result<Option<u64>, FlagError> {
        let since = opener_worked_in(&self.conn)?.map_or(0, |at| at.saturating_add(MISSED_MS));
        Ok((now >= since).then_some(since))
    }

    /// What the old engine runs with, its `new_topic_door`: it says so as it
    /// starts, and only when that changed.
    pub fn new_topic_door(&self, on: bool) -> Result<(), FlagError> {
        if self.gateway_opens()? != on {
            self.keep("new_topic_door", &json!(on))?;
        }
        Ok(())
    }

    fn gateway_opens(&self) -> Result<bool, FlagError> {
        Ok(self.kept("new_topic_door")? == Some(Value::Bool(true)))
    }

    /// The switch of a topic that opens by itself (#1778), as it is on this
    /// host now: `on` with both halves, the running Gateway's
    /// `new_topic_door` and the opener's ticks. `/v1/health` shows it, and the
    /// gate reads it for the setting `new_topic_door` of the catalog.
    pub fn new_topics(&self, now: u64) -> Result<Value, FlagError> {
        let (gateway, opener) = (self.gateway_opens()?, self.opener_works(now)?);
        Ok(json!({"on": gateway && opener, "gateway": gateway, "opener": opener}))
    }

    /// Whether the conversation is the new engine's since it was created: it
    /// has its record, never flipped, and no handover of it ever began. The
    /// old engine may still have served one that was assigned by hand
    /// ([`Self::old_history`]).
    pub fn born(&self, key: &ConversationKey) -> Result<bool, FlagError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM owners WHERE conversation = ?1 AND engine = 'new' AND revision = 0)
                AND NOT EXISTS(SELECT 1 FROM history WHERE conversation = ?1 AND json_extract(event, '$.event') = 'begun')",
            [key.as_str()],
            |r| r.get(0),
        )?)
    }

    /// Names the old engine's own store, for what this one cannot know. Only
    /// the old engine writes it, as it starts.
    pub fn name_old_store(&self, path: &Path) -> Result<(), FlagError> {
        self.keep("old_store", &json!(path))
    }

    /// How much of the conversation the old engine served itself: its turns,
    /// and the messages it took and did not hand to the new core. Each message
    /// of a topic born here is journaled for its owner; that the topic was
    /// opened, renamed or closed is no message (the old engine writes those
    /// keys in every message, null in the others).
    ///
    /// # Errors
    ///
    /// When it cannot be told: the old engine named no store, or it cannot be
    /// read. Never taken as none.
    pub fn old_history(&self, key: &ConversationKey) -> Result<u64, String> {
        let named = self.kept("old_store").map_err(|e| e.to_string())?;
        let path = named
            .as_ref()
            .and_then(Value::as_str)
            .ok_or("the old engine has not named its store: is new_topic_door set, and was it started since?")?;
        let (chat, thread) =
            explicit_key(key.as_str()).ok_or_else(|| format!("{key} is no topic"))?;
        let told = || -> Result<i64, rusqlite::Error> {
            let old =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            old.busy_timeout(std::time::Duration::from_secs(5))?;
            old.query_row(
                "SELECT (SELECT count(*) FROM turns WHERE session_id IN
                          (SELECT id FROM sessions WHERE chat_id = ?1 AND thread_id = ?2))
                      + (SELECT count(*) FROM incoming_updates
                         WHERE status NOT IN ('journaled', 'received')
                           AND json_extract(payload_json, '$.message.chat.id') = ?1
                           AND json_extract(payload_json, '$.message.message_thread_id') = ?2
                           AND NOT EXISTS(SELECT 1 FROM json_each(payload_json, '$.message')
                                          WHERE key LIKE 'forum_topic_%' AND type <> 'null'))",
                params![chat, thread],
                |r| r.get(0),
            )
        };
        told()
            .map(u)
            .map_err(|e| format!("the old engine's store cannot be read: {e}"))
    }

    /// What is kept under `key`, which only this version writes.
    pub(crate) fn kept(&self, key: &str) -> Result<Option<Value>, FlagError> {
        kept_in(&self.conn, key)
    }

    pub(crate) fn keep(&self, key: &str, value: &Value) -> Result<(), FlagError> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value.to_string()],
        )?;
        Ok(())
    }

    /// The acceptance of a topic's class: the one that stands for this release,
    /// or the one its report brings, kept from now on for every topic of it.
    /// A class that was stopped refuses until another release.
    pub fn class_accepted(&self, topic: InClass, now: u64) -> Result<Accepted, FlagError> {
        let refused = |why: String| FlagError::Unaccepted(topic.id.clone(), why);
        let here = crate::acceptance::commit();
        let kept = self.kept(&topic.id)?.filter(|k| k["commit"] == here);
        if let Some(why) = kept.as_ref().and_then(|k| k["stopped"].as_str()) {
            return Err(refused(stopped(why)));
        }
        let accepted = if let Some(kept) = kept.filter(|k| over(k, now).is_none()) {
            serde_json::from_value(kept)?
        } else {
            let accepted = topic.judged.map_err(refused)?;
            self.keep(&topic.id, &serde_json::to_value(&accepted)?)?;
            accepted
        };
        // Whose report judged the class, and which one put this topic in it.
        Ok(Accepted {
            topic_report_sha256: Some(topic.report_sha256),
            ..accepted
        })
    }

    /// Stops the moves of a class in this release, or lets them go on: what of
    /// it failed before `now` is then tried again.
    pub fn class_stop(&self, id: &str, why: Option<&str>, now: u64) -> Result<Value, FlagError> {
        let mut kept = self
            .kept(id)?
            .filter(|_| id.starts_with("class:"))
            .ok_or_else(|| FlagError::Unaccepted(id.into(), "no such class was accepted".into()))?;
        kept["stopped"] = json!(why);
        if why.is_none() {
            kept["went"] = json!(now);
        }
        self.keep(id, &kept)?;
        Ok(kept)
    }

    /// Every class judged, with what stops it.
    pub fn classes(&self) -> Result<Vec<Value>, FlagError> {
        self.conn
            .prepare("SELECT value FROM meta WHERE key LIKE 'class:%' ORDER BY key")?
            .query_map([], |r| r.get::<_, String>(0))?
            .map(|t| Ok(serde_json::from_str(&t?)?))
            .collect()
    }

    /// Names the class of the common topic, one that a person opens now; none
    /// while its report is refused.
    pub fn common_topic(&self, class: Option<&str>) -> Result<(), FlagError> {
        self.keep("common_topic", &json!({"class": class}))
    }

    /// Whether a common topic, one a person opens, may be born here now: the
    /// acceptance report of its class is valid, and is of the release that the
    /// opener runs now. After another one is installed none is born until the
    /// class is judged again with it.
    pub fn common_topic_accepted(&self, now: u64) -> Result<bool, FlagError> {
        common_accepted_in(&self.conn, now)
    }

    /// Gives a handover that began without one its acceptance: the entry that
    /// comes in moves nothing without it.
    pub fn accept(&mut self, id: &str, accepted: &Accepted, now: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        let h = handover_by_id(&tx, id)?.ok_or_else(|| FlagError::NoHandover(id.into()))?;
        let acceptance = serde_json::to_value(accepted)?;
        if let Some(why) = unfit(&tx, &h.conversation, &acceptance, now)? {
            return Err(FlagError::Unaccepted(h.conversation.as_str().into(), why));
        }
        record(
            &tx,
            &h.conversation,
            now,
            &json!({"handover": h.id, "event": "accepted", "acceptance": acceptance}),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The conversations the new engine owns since they were created, with
    /// the name each was registered under.
    pub fn born_here(&self) -> Result<Vec<(ConversationKey, String)>, FlagError> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.name FROM conversations c JOIN owners o ON o.conversation = c.id
             WHERE o.engine = 'new' AND o.revision = 0 ORDER BY c.id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((ConversationKey::new(r.get::<_, String>(0)?), r.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The conversations the new core owns, with the name each was registered
    /// under.
    pub fn owned_here(&self) -> Result<Vec<(ConversationKey, String)>, FlagError> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.name FROM conversations c JOIN owners o ON o.conversation = c.id
             WHERE o.engine = 'new' ORDER BY c.id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((ConversationKey::new(r.get::<_, String>(0)?), r.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The conversations that are not of the new core and where something
    /// came that nobody took.
    pub fn untaken(&self) -> Result<Vec<String>, FlagError> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT conversation FROM journal j WHERE applied = 0 AND taken_by IS NULL
               AND NOT EXISTS(SELECT 1 FROM owners o
                              WHERE o.conversation = j.conversation AND o.engine = 'new')",
        )?;
        let found = stmt.query_map([], |r| r.get(0))?;
        Ok(found.collect::<Result<_, _>>()?)
    }

    /// Whether the Gateway served the conversation before the new core, and no
    /// entry has it: nobody answers there.
    ///
    /// # Errors
    ///
    /// As [`Self::old_history`].
    pub fn left_behind(&self, key: &ConversationKey) -> Result<bool, String> {
        match self.owner(key).map_err(|e| e.to_string())?.engine {
            Some(engine) => Ok(engine != Engine::New),
            None => Ok(self.old_history(key)? > 0),
        }
    }

    /// What each conversation is called now, of those that an entry registered.
    pub fn names(&self) -> Result<Vec<(ConversationKey, String)>, FlagError> {
        let mut all = self.conn.prepare("SELECT id, name FROM conversations")?;
        let all = all.query_map([], |r| Ok((ConversationKey(r.get(0)?), r.get(1)?)))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// The conversation of the new engine a selector names: its key
    /// (`CHAT:THREAD`) or its name, case-insensitive, with or without a
    /// leading `#`. A selector in the form of a key is only a key, never
    /// a title that reads like one (#1783 review). Only one the new engine
    /// owns, with no handover in progress, and only when exactly one
    /// matches; otherwise `None` (the old engine resolves it).
    pub fn conversation_named(
        &self,
        selector: &str,
    ) -> Result<Option<(ConversationKey, String)>, FlagError> {
        let wanted = selector.trim().trim_start_matches('#').to_lowercase();
        if wanted.is_empty() {
            return Ok(None);
        }
        let mut q = self
            .conn
            .prepare("SELECT id, name FROM conversations ORDER BY id")?;
        let rows = q
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        // A key is compared in its canonical form (#1783 review, round 4):
        // `100:007`, `+100:7` and `100:7` name the same conversation.
        let explicit = canonical_key(&wanted);
        let mut found = Vec::new();
        for (id, name) in rows {
            let named = if explicit.is_some() {
                canonical_key(&id) == explicit
            } else {
                name.trim_start_matches('#').to_lowercase() == wanted
            };
            if !named {
                continue;
            }
            let key = ConversationKey::new(&id);
            if owner_in(&self.conn, &key)?.engine == Some(crate::Engine::New)
                && handover_of(&self.conn, &key)?.is_none()
            {
                found.push((key, name));
            }
        }
        Ok(if found.len() == 1 { found.pop() } else { None })
    }

    // ---- resolution ----------------------------------------------------

    /// The owner of a conversation: the old engine at revision 0 unless it
    /// was moved, or nobody where that engine is switched off.
    pub fn owner(&self, key: &ConversationKey) -> Result<Owner, FlagError> {
        owner_in(&self.conn, key)
    }

    /// Every conversation with an owner record.
    pub fn owners(&self) -> Result<Vec<(ConversationKey, Owner)>, FlagError> {
        let mut stmt = self
            .conn
            .prepare("SELECT conversation FROM owners ORDER BY conversation")?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        keys.into_iter()
            .map(|k| {
                let key = ConversationKey::new(k);
                owner_in(&self.conn, &key).map(|o| (key, o))
            })
            .collect()
    }

    /// The conversations of the new engine with journal items not applied.
    /// Only counts, the moment of the oldest and whether the conversation was
    /// born there (never moved): what each says stays in the store.
    pub fn waiting(&self) -> Result<Vec<Waiting>, FlagError> {
        let mut stmt = self.conn.prepare(
            "SELECT o.conversation, o.revision, COUNT(*), MIN(j.at),
                    (SELECT name FROM conversations c WHERE c.id = o.conversation)
             FROM owners o JOIN journal j ON j.conversation = o.conversation AND j.applied = 0
             WHERE o.engine = 'new' GROUP BY o.conversation ORDER BY 4",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Waiting {
                    conversation: ConversationKey::new(r.get::<_, String>(0)?),
                    born_here: r.get::<_, i64>(1)? == 0,
                    items: u(r.get(2)?),
                    since: u(r.get(3)?),
                    name: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The handover in progress with this id, if any.
    pub fn handover_named(&self, id: &str) -> Result<Option<Handover>, FlagError> {
        handover_by_id(&self.conn, id)
    }

    /// The handover in progress for a conversation, if any.
    pub fn handover(&self, key: &ConversationKey) -> Result<Option<Handover>, FlagError> {
        handover_of(&self.conn, key)
    }

    /// True when the flag applies to the conversation in this store: an
    /// owner record or a handover in progress (the old engine's
    /// `[engine_flag] topics` opt-in is the other way, M5 finding 5).
    pub fn engaged(&self, key: &ConversationKey) -> Result<bool, FlagError> {
        let owned: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM owners WHERE conversation = ?1)",
            [key.as_str()],
            |r| r.get(0),
        )?;
        Ok(owned || handover_of(&self.conn, key)?.is_some())
    }

    /// True when something of the conversation waits for `engine` in the
    /// journal, reserved by it or not.
    pub fn waits(&self, key: &ConversationKey, engine: Engine) -> Result<bool, FlagError> {
        Ok(
            unclaimed_in(&self.conn, key, engine)? > 0
                || unapplied_in(&self.conn, key, engine)? > 0,
        )
    }

    /// True when nothing of the conversation waits for `engine` in the journal
    /// and no handover of it is in progress: what [`FlagStore::try_direct`]
    /// asks before it grants.
    pub fn quiet(&self, key: &ConversationKey, engine: Engine) -> Result<bool, FlagError> {
        quiet_in(&self.conn, key, engine)
    }

    /// True when any conversation has an owner record or a handover in
    /// progress.
    pub fn any_engaged(&self) -> Result<bool, FlagError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM owners) OR EXISTS(SELECT 1 FROM handovers)",
            [],
            |r| r.get(0),
        )?)
    }

    /// The recorded history of a conversation's handovers.
    pub fn history(&self, key: &ConversationKey) -> Result<Vec<Value>, FlagError> {
        let mut stmt = self
            .conn
            .prepare("SELECT event FROM history WHERE conversation = ?1 ORDER BY seq")?;
        let rows = stmt
            .query_map(params![key.as_str()], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.iter()
            .map(|s| serde_json::from_str(s).map_err(FlagError::from))
            .collect()
    }

    /// Why a handover into the new core must not go on to its flip: it did
    /// not begin under an acceptance report of this release (an earlier
    /// `daimon-engine-flag` began it, say), the report is over, or another move
    /// used a word of it. `None` when
    /// it may, and for any other handover. Never asked of one whose owner has
    /// changed: that one only goes on.
    pub fn unaccepted(&self, id: &str, now: u64) -> Result<Option<String>, FlagError> {
        let Some(h) = handover_by_id(&self.conn, id)? else {
            return Ok(None);
        };
        if h.to != Engine::New || h.step == Step::Flipped {
            return Ok(None);
        }
        let given = acceptance_in(&self.conn, &h)?;
        let here = crate::acceptance::commit();
        Ok(match given["commit"].as_str() {
            Some(c) if c == here => unfit(&self.conn, &h.conversation, &given, now)?,
            Some(c) => Some(format!(
                "it began under an acceptance report of {c}, and this release is {here}"
            )),
            None => Some("it began without an acceptance report".into()),
        })
    }

    /// Names the owner of a conversation that was never moved and has
    /// nothing journaled (a conversation created on that engine). Refused
    /// with [`FlagError::Conflict`] otherwise: a conversation with history
    /// changes owner only through a handover. The store cannot see history
    /// the old engine keeps in its own tables: the caller names only a
    /// conversation that engine created itself.
    pub fn assign(
        &mut self,
        key: &ConversationKey,
        engine: Engine,
        now: u64,
    ) -> Result<Owner, FlagError> {
        self.assign_with(key, engine, || now, None)
    }

    /// [`Self::assign`] under an accepted report, which its history keeps and
    /// which still has to hold once the store is this writer's (`clock`).
    pub fn assign_with(
        &mut self,
        key: &ConversationKey,
        engine: Engine,
        clock: impl FnOnce() -> u64,
        accepted: Option<&Accepted>,
    ) -> Result<Owner, FlagError> {
        let tx = self.tx()?;
        let now = clock();
        let existing = owner_in(&tx, key)?;
        let recorded: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM owners WHERE conversation = ?1)
                     OR EXISTS(SELECT 1 FROM journal WHERE conversation = ?1)
                     OR EXISTS(SELECT 1 FROM told WHERE conversation = ?1)
                     OR EXISTS(SELECT 1 FROM handovers WHERE conversation = ?1)",
            params![key.as_str()],
            |r| r.get(0),
        )?;
        if recorded {
            if existing.engine == Some(engine) && existing.revision == 0 {
                return Ok(existing);
            }
            return Err(FlagError::Conflict(key.clone()));
        }
        if engine == Engine::New
            && let Some(why) = unfit(&tx, key, &serde_json::to_value(accepted)?, now)?
        {
            return Err(FlagError::Unaccepted(key.as_str().into(), why));
        }
        tx.execute(
            "INSERT INTO owners(conversation, engine, revision, position, changed_at) VALUES(?1, ?2, 0, 0, ?3)",
            params![key.as_str(), engine.as_str(), i(now)],
        )?;
        record(
            &tx,
            key,
            now,
            &json!({"event": "assigned", "owner": engine.as_str(), "acceptance": accepted}),
        )?;
        tx.commit()?;
        Ok(Owner {
            engine: Some(engine),
            revision: 0,
            position: 0,
        })
    }

    /// [`Self::assign`] to the new engine of a conversation that a person
    /// opened while it could not take it and the old engine was switched off:
    /// all that came since waits in the journal, and the new engine takes it
    /// from its first item, under this name. False, and nothing changes, unless
    /// the old engine is off, never took anything of it, no move of it ever
    /// began, this person still waits there with no Stop of theirs in force,
    /// and the new engine takes new ones. All of it is read again here: what
    /// the caller saw before may have changed.
    pub fn assign_held(
        &mut self,
        key: &ConversationKey,
        human: i64,
        name: &str,
        now: u64,
    ) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        let touched: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM owners WHERE conversation = ?1)
                     OR EXISTS(SELECT 1 FROM history WHERE conversation = ?1)
                     OR EXISTS(SELECT 1 FROM told WHERE conversation = ?1)
                     OR EXISTS(SELECT 1 FROM journal WHERE conversation = ?1
                               AND (taken_by IS NOT NULL OR applied <> 0))",
            params![key.as_str()],
            |r| r.get(0),
        )?;
        if touched
            || !off_in(&tx)?
            || cursor_in(&tx, key, Engine::Old)? > 0
            || pending_direct(&tx, key)? > 0
            || crate::intent::stop_open(&tx, key)?
            || !(held_in(&tx, human)?.iter())
                .any(|h| h.conversation == *key && h.person && !h.stopped)
            || !opener_works_in(&tx, now)?
            || !common_accepted_in(&tx, now)?
        {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO owners(conversation, engine, revision, position, changed_at) VALUES(?1, 'new', 0, 0, ?2)",
            params![key.as_str(), i(now)],
        )?;
        name_in(&tx, key, name, now)?;
        record(
            &tx,
            key,
            now,
            &json!({"event": "assigned", "owner": "new", "held": true}),
        )?;
        tx.commit()?;
        Ok(true)
    }

    // ---- ingress ---------------------------------------------------------

    /// Every entry point calls this with the engine it belongs to before it
    /// accepts an item. [`Admission::Direct`] means "accept it now, as
    /// always"; [`Admission::Journaled`] means the item is durably in the
    /// journal and the entry point must not accept it itself.
    #[allow(clippy::too_many_arguments)]
    pub fn admit(
        &mut self,
        key: &ConversationKey,
        receiving: Engine,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: &Value,
        now: u64,
    ) -> Result<Admission, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let admission = admit_in(&tx, key, receiving, entry, kind, dedup, payload, now)?;
        tx.commit()?;
        Ok(admission)
    }

    /// An item one conversation's entry hands to another conversation (an
    /// alert for the daimon's general, #1824): always journaled for whichever
    /// engine owns it, or will once it wakes, never a direct admission, since
    /// the caller does not serve that conversation. The same `dedup` is
    /// journaled once.
    pub fn journal_for_owner(
        &mut self,
        key: &ConversationKey,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: &Value,
        now: u64,
    ) -> Result<Admission, FlagError> {
        let tx = self.tx()?;
        let admission = journal_in(&tx, key, entry, kind, dedup, payload, now)?;
        tx.commit()?;
        Ok(admission)
    }

    /// A direct admission for an operation that is answered synchronously
    /// and cannot wait in the journal (a controller call of the session):
    /// granted only when `receiving` owns the conversation, no handover is
    /// in progress and nothing of it waits in the journal; otherwise `None`
    /// and nothing is recorded (the caller refuses the operation).
    pub fn try_direct(
        &mut self,
        key: &ConversationKey,
        receiving: Engine,
        now: u64,
    ) -> Result<Option<u64>, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let owner = owner_in(&tx, key)?;
        let granted = if owner.engine == Some(receiving) && quiet_in(&tx, key, receiving)? {
            Some(grant_direct(&tx, key, receiving, now)?)
        } else {
            None
        };
        tx.commit()?;
        Ok(granted)
    }

    /// A bridge reservation (#1823 review r3): the right of `producer`, not
    /// the owner, to place work for the owner (the old engine's heartbeat
    /// journaling batches for a conversation the new core owns). Granted
    /// only while another engine owns the conversation at exactly
    /// `owner_revision` and no handover of it is in progress. It is a
    /// direct admission row: it holds the conversation's rest until
    /// released ([`FlagStore::release_direct`]) or `producer` restarts.
    pub fn bridge_reserve(
        &mut self,
        key: &ConversationKey,
        producer: Engine,
        owner_revision: u64,
        now: u64,
    ) -> Result<Option<u64>, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let owner = owner_in(&tx, key)?;
        let granted = if owner.engine.is_some_and(|engine| engine != producer)
            && owner.revision == owner_revision
            && handover_of(&tx, key)?.is_none()
        {
            Some(grant_direct(&tx, key, producer, now)?)
        } else {
            None
        };
        tx.commit()?;
        Ok(granted)
    }

    /// The direct admissions (bridge reservations included) `engine` holds
    /// on the conversation now: none means nothing of it is in flight there.
    pub fn admissions_of(&self, key: &ConversationKey, engine: Engine) -> Result<u64, FlagError> {
        Ok(u(self.conn.query_row(
            "SELECT COUNT(*) FROM admissions WHERE conversation = ?1 AND engine = ?2",
            params![key.as_str(), engine.as_str()],
            |r| r.get::<_, i64>(0),
        )?))
    }

    /// Whether a request of the conversation may be handed on now (#1728):
    /// nothing of it waits in its owner's journal and no handover is in
    /// progress (the order a direct admission keeps), and its obligation is
    /// still open and not revoked ([`FlagStore::revoked`]).
    /// One read transaction: one snapshot of the ledger (review r6).
    pub fn on_behalf(&self, key: &ConversationKey, obligation: &str) -> Result<bool, FlagError> {
        let tx = self.conn.unchecked_transaction()?;
        let open = self
            .obligation(obligation)?
            .is_some_and(|o| o.state == "open");
        Ok(open
            && self.revoked(obligation)?.is_none()
            && quiet_in(&tx, key, owner_in(&tx, key)?.kept_by())?)
    }

    /// A human stop received by `receiving`, in one transaction: a handover
    /// that has not flipped is aborted, then the stop is admitted like any
    /// item. When the receiving engine owns the conversation the stop is a
    /// direct admission, so a new handover cannot reach rest before the stop
    /// is applied and released; otherwise it is journaled for the owner. One
    /// that sleeps may still have something running in the old engine from
    /// before: with nothing waiting, that engine is given the stop too.
    #[allow(clippy::too_many_arguments)]
    pub fn stop_admit(
        &mut self,
        key: &ConversationKey,
        receiving: Engine,
        entry: EntryPoint,
        dedup: &str,
        payload: &Value,
        now: u64,
    ) -> Result<(StopOutcome, Admission), FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let owner = owner_in(&tx, key)?;
        let outcome = stop_first_in(&tx, key, now)?;
        let asleep = owner.engine.is_none() && receiving == Engine::Old;
        let admission = if asleep && quiet_in(&tx, key, receiving)? {
            Admission::Direct {
                engine: receiving,
                id: grant_direct(&tx, key, receiving, now)?,
            }
        } else {
            admit_in(
                &tx,
                key,
                receiving,
                entry,
                IngressKind::Control,
                dedup,
                payload,
                now,
            )?
        };
        tx.commit()?;
        Ok((outcome, admission))
    }
}

/// The chat and thread a selector names when it is an explicit conversation
/// key, `CHAT:THREAD` (integers, with or without a leading `#`): such a
/// selector is only ever a key, never a title that reads like one, on every
/// route it takes (#1783 review).
pub fn explicit_key(selector: &str) -> Option<(i64, i64)> {
    let (chat, thread) = selector.trim().trim_start_matches('#').split_once(':')?;
    Some((chat.parse().ok()?, thread.parse().ok()?))
}

/// The one canonical form of a selector that is an explicit conversation
/// key (#1783 review, round 4): `CHAT:THREAD` with both integers written as
/// decimals with no sign but a minus and no leading zeros, so `100:007`,
/// `+100:7` and `#100:7` are all `100:7`. Every route compares keys in this
/// form, the catalog and the requester alike. `None` when the selector is
/// not a key.
pub fn canonical_key(selector: &str) -> Option<String> {
    explicit_key(selector).map(|(chat, thread)| format!("{chat}:{thread}"))
}

/// A Stop comes before a move that did not end: it goes no further.
pub(crate) fn stop_first_in(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    now: u64,
) -> Result<StopOutcome, FlagError> {
    let owner = owner_in(tx, key)?;
    Ok(match handover_of(tx, key)? {
        None => StopOutcome::NoHandover { owner },
        Some(h) if h.step == Step::Flipped => StopOutcome::AfterFlip { owner },
        Some(h) => {
            abort_in(tx, &h, now, "human stop")?;
            StopOutcome::Aborted { handover: h, owner }
        }
    })
}

/// [`FlagStore::journal_for_owner`], within a write.
pub(crate) fn journal_in(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    entry: EntryPoint,
    kind: IngressKind,
    dedup: &str,
    payload: &Value,
    now: u64,
) -> Result<Admission, FlagError> {
    expire_in(tx, now)?;
    let receiving = owner_in(tx, key)?.kept_by().other();
    admit_in(tx, key, receiving, entry, kind, dedup, payload, now)
}

#[allow(clippy::too_many_arguments)]
fn admit_in(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    receiving: Engine,
    entry: EntryPoint,
    kind: IngressKind,
    dedup: &str,
    payload: &Value,
    now: u64,
) -> Result<Admission, FlagError> {
    let owner = owner_in(tx, key)?;
    let handover = handover_of(tx, key)?.is_some();
    // What was heard and what another gave are two things, also under one id.
    let (heard, row) = (crate::heard::given(entry, payload), crate::heard::ROW);
    let (id, same) = match heard {
        Some(id) => (
            id,
            format!("json_extract(payload, '$.dedup') = ?2 AND {row}"),
        ),
        None => (dedup, format!("dedup = ?2 AND NOT {row}")),
    };
    let existing: Option<(i64, Option<String>, bool)> = tx
        .query_row(
            &format!("SELECT seq, taken_by, applied FROM journal WHERE conversation = ?1 AND {same} ORDER BY seq LIMIT 1"),
            params![key.as_str(), id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
        )
        .optional()?;
    if let Some((seq, taken_by, applied)) = existing {
        // Only once the journal item is applied: a transport redelivery of
        // an item still waiting in the journal keeps its place there (it
        // never overtakes an earlier item, nor runs beside its own copy).
        let own = !handover
            && owner.engine == Some(receiving)
            && taken_by.as_deref() == Some(receiving.as_str())
            && applied;
        let admission = if own {
            Some(grant_direct(tx, key, receiving, now)?)
        } else {
            None
        };
        // The receiving engine owns the conversation and took this very
        // item from the journal: it is its own, and its own dedup decides
        // (an entry point that retains items retries them from its store).
        if let Some(admission) = admission {
            return Ok(Admission::Direct {
                engine: receiving,
                id: admission,
            });
        }
        return Ok(Admission::Journaled {
            seq: u(seq),
            duplicate: true,
            owner: owner.engine,
            handover,
        });
    }
    // Its person was told already that nobody answers it: no engine takes it.
    let told: Option<i64> = tx
        .query_row(
            "SELECT seq FROM told WHERE conversation = ?1 AND dedup = ?2",
            params![key.as_str(), dedup],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(seq) = told.filter(|_| heard.is_none()) {
        return Ok(Admission::Journaled {
            seq: u(seq),
            duplicate: true,
            owner: owner.engine,
            handover,
        });
    }
    // Nothing of this conversation may be waiting in the journal, neither
    // unclaimed nor taken and not yet applied: a direct item never
    // overtakes an earlier one (two human decisions keep their order).
    if !handover
        && owner.engine == Some(receiving)
        && unclaimed_in(tx, key, receiving)? == 0
        && unapplied_in(tx, key, receiving)? == 0
    {
        let admission = grant_direct(tx, key, receiving, now)?;
        return Ok(Admission::Direct {
            engine: receiving,
            id: admission,
        });
    }
    let label;
    let dedup = if heard.is_some() {
        label = crate::heard::label(tx, key)?;
        &label
    } else {
        crate::heard::cede(tx, key, dedup)?;
        dedup
    };
    tx.execute(
            "INSERT INTO journal(conversation, entry, kind, dedup, payload, at) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![key.as_str(), entry.as_str(), kind.as_str(), dedup, payload.to_string(), i(now)],
        )?;
    let seq = u(tx.last_insert_rowid());
    Ok(Admission::Journaled {
        seq,
        duplicate: false,
        owner: owner.engine,
        handover,
    })
}

impl FlagStore {
    /// The engine takes the journal items waiting for the conversations it
    /// owns and that have no handover in progress, at most `limit`: none of
    /// one that sleeps, which is nobody's. Its
    /// cursor moves in the same transaction: the engine accepts each item
    /// under [`JournalEntry::dedup_key`], and after a crash it accepts
    /// [`FlagStore::claimed`] again, which the dedup key makes harmless.
    pub fn claim(
        &mut self,
        engine: Engine,
        now: u64,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        self.claim_in(engine, None, now, limit)
    }

    /// As [`FlagStore::claim`], for one conversation only: a host that
    /// serves one conversation never reserves another's items.
    pub fn claim_conversation(
        &mut self,
        engine: Engine,
        key: &ConversationKey,
        now: u64,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        self.claim_in(engine, Some(key.as_str()), now, limit)
    }

    fn claim_in(
        &mut self,
        engine: Engine,
        only: Option<&str>,
        now: u64,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        // Every entry of the host asks this several times a second, and nearly
        // always there is nothing: then none takes the one writer's turn of the
        // store, which whoever has something to write would wait for.
        if let Some(key) = only.map(ConversationKey::new)
            && waiting_on(&self.conn, engine, &key)?.is_empty()
            && !any_handover(&self.conn)?
        {
            return Ok(Vec::new());
        }
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let unrecorded = if off_in(&tx)? {
            ""
        } else {
            Engine::Old.as_str()
        };
        let mut found = entries(
            &tx,
            &format!(
                "SELECT {ENTRY_COLUMNS} FROM journal j
                 WHERE COALESCE((SELECT engine FROM owners o WHERE o.conversation = j.conversation), '{unrecorded}') = ?1
                   AND NOT EXISTS(SELECT 1 FROM handovers h WHERE h.conversation = j.conversation)
                   AND j.seq > COALESCE((SELECT position FROM cursors c WHERE c.conversation = j.conversation AND c.engine = ?1), 0)
                   AND (?3 IS NULL OR j.conversation = ?3)
                 ORDER BY j.seq LIMIT ?2"
            ),
            &[&engine.as_str(), &i64::try_from(limit).unwrap_or(i64::MAX), &only],
        )?;
        // The conversation's commands of the app, in the same order: an entry
        // that takes one has taken every earlier item.
        let mut commands = std::collections::BTreeSet::new();
        if let Some(key) = only.map(ConversationKey::new) {
            if owner_in(&tx, &key)?.engine == Some(engine) && handover_of(&tx, &key)?.is_none() {
                let since = now.saturating_sub(COMMAND_WAIT_MS);
                let given = waiting_in(&tx, &key, engine, false)?;
                for command in given.into_iter().filter(|c| c.at >= since) {
                    commands.insert(command.seq);
                    found.push(command);
                }
                found.sort_by_key(|e| e.seq);
                found.truncate(limit);
            }
        }
        for e in &found {
            if commands.contains(&e.seq) {
                take_in(&tx, e.seq)?;
                continue;
            }
            set_cursor(&tx, &e.conversation, engine, e.seq)?;
            tx.execute(
                "UPDATE journal SET taken_by = ?1 WHERE seq = ?2",
                params![engine.as_str(), i(e.seq)],
            )?;
        }
        tx.commit()?;
        Ok(found)
    }

    /// Items this engine reserved by [`FlagStore::claim`] and has not yet
    /// confirmed applied ([`FlagStore::ack`]): after a crash between the
    /// reservation and its durable effect the engine applies them again
    /// (their dedup keys make that harmless).
    pub fn unapplied(&self, engine: Engine) -> Result<Vec<JournalEntry>, FlagError> {
        entries(&self.conn, &unapplied_sql(), &[&engine.as_str()])
    }

    /// As [`FlagStore::unapplied`], for one conversation only.
    pub fn unapplied_conversation(
        &self,
        engine: Engine,
        key: &ConversationKey,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        let mut found = entries(
            &self.conn,
            &format!(
                "SELECT {ENTRY_COLUMNS} FROM journal WHERE taken_by = ?1 AND applied = 0 AND conversation = ?2 ORDER BY seq"
            ),
            &[&engine.as_str(), &key.as_str()],
        )?;
        found.extend(waiting_in(&self.conn, key, engine, true)?);
        found.sort_by_key(|e| e.seq);
        Ok(found)
    }

    /// Every item of one conversation that waits for this engine, read and
    /// reserved nothing: those it reserved and did not confirm, and those it
    /// would reserve next (#1844, the check before a downgrade).
    pub fn waiting_conversation(
        &self,
        engine: Engine,
        key: &ConversationKey,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        waiting_on(&self.conn, engine, key)
    }

    /// What people wrote to a conversation, the latest first, whichever
    /// engine took it: at most `limit`, of what the journal still keeps.
    pub fn written_to(
        &self,
        key: &ConversationKey,
        limit: u32,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        entries(
            &self.conn,
            &format!(
                "SELECT {ENTRY_COLUMNS} FROM (
                    SELECT seq, conversation, entry, kind, dedup, payload, at FROM journal
                    UNION ALL SELECT seq, conversation, entry, kind, dedup, payload, at FROM told)
                 WHERE conversation = ?1 AND kind = ?2 ORDER BY seq DESC LIMIT ?3"
            ),
            &[&key.as_str(), &IngressKind::Human.as_str(), &limit],
        )
    }

    /// The engine durably applied the item (its original is accepted, its
    /// control done).
    pub fn ack(&mut self, engine: Engine, seq: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        tx.execute(
            "UPDATE journal SET applied = 1 WHERE seq = ?1 AND taken_by = ?2",
            params![i(seq), engine.as_str()],
        )?;
        tx.execute(
            "UPDATE commands SET applied = 1 WHERE seq = ?1 AND taken_by = ?2",
            params![i(seq), engine.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The entry point accepted (or refused) the item it was admitted
    /// directly: a handover no longer waits for it.
    pub fn release_direct(&mut self, admission: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        tx.execute(
            "DELETE FROM admissions WHERE id = ?1",
            params![i(admission)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// An engine (re)starting: the handlers of its earlier process are gone
    /// and can no longer write, so their direct admissions stop holding
    /// rest. Returns how many were released.
    pub fn release_engine_admissions(&mut self, engine: Engine) -> Result<u64, FlagError> {
        let tx = self.tx()?;
        let n = tx.execute(
            "DELETE FROM admissions WHERE engine = ?1",
            params![engine.as_str()],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    /// As [`FlagStore::release_engine_admissions`], for one conversation: a
    /// host that serves one conversation restarts without touching the
    /// admissions of another host of the same engine.
    pub fn release_conversation_admissions(
        &mut self,
        engine: Engine,
        key: &ConversationKey,
    ) -> Result<u64, FlagError> {
        let tx = self.tx()?;
        let n = tx.execute(
            "DELETE FROM admissions WHERE engine = ?1 AND conversation = ?2",
            params![engine.as_str(), key.as_str()],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    /// Every journal item of a conversation (observation).
    pub fn journal(&self, key: &ConversationKey) -> Result<Vec<JournalEntry>, FlagError> {
        entries(
            &self.conn,
            &format!("SELECT {ENTRY_COLUMNS} FROM journal WHERE conversation = ?1 ORDER BY seq"),
            &[&key.as_str()],
        )
    }

    /// What came under an identity, in whatever conversation:
    /// what waits or was applied, the commands, and what its person was told that nobody takes. Each one that there is, the first first.
    pub fn with_identity(&self, dedup: &str) -> Result<Vec<JournalEntry>, FlagError> {
        let of = |table: &str| format!("SELECT {ENTRY_COLUMNS} FROM {table} WHERE dedup = ?1");
        let mut all = Vec::new();
        for table in ["journal", "told", "commands"] {
            all.extend(entries(&self.conn, &of(table), &[&dedup])?);
        }
        all.sort_by_key(|e| e.seq);
        Ok(all)
    }

    /// The position up to which an engine took a conversation's items.
    pub fn cursor(&self, key: &ConversationKey, engine: Engine) -> Result<u64, FlagError> {
        cursor_in(&self.conn, key, engine)
    }

    /// Deletes journal items older than `keep_ms` that their owner already
    /// claimed and applied, outside any handover. Returns how many. A
    /// claimed item not yet applied stays: its engine applies it again
    /// after a crash or a failed pass (cross-check item 3). A finished
    /// command loses only its payload: its id and how it ended stay, so the
    /// same id sent again is never a new command. What was closed because its
    /// person was told ([`FlagStore::close_told`]) goes after as long.
    pub fn compact(&mut self, now: u64, keep_ms: u64) -> Result<u64, FlagError> {
        let tx = self.tx()?;
        let n = tx.execute(
            "DELETE FROM journal WHERE at < ?1 AND applied = 1
               AND NOT EXISTS(SELECT 1 FROM handovers h WHERE h.conversation = journal.conversation)
               AND seq <= COALESCE((SELECT position FROM cursors c WHERE c.conversation = journal.conversation
                   AND c.engine = COALESCE((SELECT engine FROM owners o WHERE o.conversation = journal.conversation), 'old')), 0)",
            params![i(now.saturating_sub(keep_ms))],
        )? + tx.execute(
            "UPDATE commands SET payload = 'null' WHERE at < ?1 AND applied = 1 AND payload <> 'null'",
            params![i(now.saturating_sub(keep_ms))],
        )? + forget_told(&tx, now, keep_ms)?;
        tx.commit()?;
        Ok(n as u64)
    }

    // ---- handover (R2, R3) ---------------------------------------------

    /// Begins moving a conversation to `to`. From this instant every
    /// ingress item of the conversation is journaled and no engine takes
    /// journal items for it. The caller then places its hold on the
    /// outgoing engine.
    pub fn begin(
        &mut self,
        key: &ConversationKey,
        to: Engine,
        now: u64,
        lease_ms: u64,
    ) -> Result<Handover, FlagError> {
        self.begin_with(key, to, now, lease_ms, None)
    }

    /// [`Self::begin`] under an accepted report, which its history keeps:
    /// the incoming entry moves nothing into the new core without it.
    pub fn begin_with(
        &mut self,
        key: &ConversationKey,
        to: Engine,
        now: u64,
        lease_ms: u64,
        accepted: Option<&Accepted>,
    ) -> Result<Handover, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let owner = owner_in(&tx, key)?;
        if owner.kept_by() == to {
            return Err(match owner.engine {
                Some(_) => FlagError::AlreadyOwned(key.clone(), to),
                None => FlagError::NotOwner(key.clone(), to),
            });
        }
        if handover_of(&tx, key)?.is_some() {
            return Err(FlagError::HandoverInProgress(key.clone()));
        }
        // Crosscheck review: the owner settles an open stop before it lets go.
        if crate::intent::stop_open(&tx, key)? {
            return Err(FlagError::StopSettling(key.clone()));
        }
        // Before the conversation is held, not only at its flip.
        if to == Engine::New
            && let Some(why) = spent(&tx, key, &serde_json::to_value(accepted)?)?
        {
            return Err(FlagError::Unaccepted(key.as_str().into(), why));
        }
        let h = begin_in(
            &tx,
            key,
            &owner,
            to,
            now,
            lease_ms,
            accepted,
            ("hand", None, &[]),
        )?;
        tx.commit()?;
        Ok(h)
    }

    /// Lets each of these conversations move at its next message, until
    /// `until`, and no other: whoever moves them
    /// (`scripts/topic/open_topic.py`) measured them and says it again while
    /// it works, so its end is theirs too.
    pub fn may_move(&mut self, keys: &[ConversationKey], until: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        forget_moves(&tx)?;
        for key in keys {
            tx.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)",
                params![format!("{MAY_MOVE}{key}"), until.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Says whether the old engine is switched off here. Only the old engine
    /// writes it, as it starts.
    pub fn old_engine_off(&self, off: bool) -> Result<(), FlagError> {
        if self.is_off()? != off {
            self.keep("old_engine_off", &json!(off))?;
        }
        Ok(())
    }

    /// Whether the old engine is switched off here.
    pub fn is_off(&self) -> Result<bool, FlagError> {
        off_in(&self.conn)
    }

    /// Whoever moves the topics to the new engine looked at what waits.
    pub fn mover_looked(&self, now: u64) -> Result<(), FlagError> {
        self.keep("mover_looked_at", &json!(now))
    }

    /// Whether what waits for the old engine is looked at by whoever moves its
    /// topics.
    pub fn mover_looks(&self, now: u64) -> Result<bool, FlagError> {
        Ok(self.mover_until()?.is_some_and(|until| now < until))
    }

    /// Until when its last look spoke for it. `None`: it never looked.
    pub fn mover_until(&self) -> Result<Option<u64>, FlagError> {
        Ok(self
            .kept("mover_looked_at")?
            .and_then(|at| at.as_u64())
            .map(|at| at.saturating_add(MOVER_MS)))
    }

    /// What waits for conversations of the old engine that it has not taken:
    /// one line for each conversation. First those where this person wrote, the
    /// oldest first; what they said before a Stop of theirs counts no more.
    /// Then those that other conversations of the new engine commissioned
    /// something to ([`FlagStore::asked`]): never a heartbeat, a notice, a
    /// result, or what another being asks, which are no commissions of theirs.
    pub fn held(&self, human: i64) -> Result<Vec<Held>, FlagError> {
        held_in(&self.conn, human)
    }

    /// What this person wrote to conversations of the new engine and no entry
    /// took, the oldest first. An entry that runs takes what comes at once:
    /// these have none, and wait for whoever opens them.
    pub fn unopened(&self, human: i64) -> Result<Vec<Held>, FlagError> {
        let mut out: Vec<_> = written_in(&self.conn, human, Engine::New)?
            .0
            .into_values()
            .collect();
        out.sort_by_key(|held| held.since);
        Ok(out)
    }

    /// Does `work` if nothing waits for the conversation, and says `None` if
    /// something does, or can still wake it in the old engine: the new engine
    /// keeps it, or the old one where it sleeps,
    /// nobody moves it or is writing what came for it, nothing that was written
    /// to it waits, nor a Stop that nobody took or that settles, and nothing
    /// that was asked of it is open, also what has no number of its asker, as
    /// [`Self::begin_asleep`] looks at it. Nobody writes here while it works, in any process:
    /// what comes meanwhile finds it done. `work` reads nothing of this store.
    pub fn while_it_sleeps<T>(
        &mut self,
        key: &ConversationKey,
        human: i64,
        work: impl FnOnce() -> T,
    ) -> Result<Option<T>, FlagError> {
        let tx = self.tx()?;
        let keeps = owner_in(&tx, key)?.kept_by();
        let sleeps = handover_of(&tx, key)?.is_none()
            && pending_direct(&tx, key)? == 0
            && !crate::intent::stop_open(&tx, key)?
            && waiting_on(&tx, keeps, key)?.is_empty()
            && !crate::obligation::commissioned(&tx, key)?
            && !held_in(&tx, human)?.iter().any(|h| h.conversation == *key);
        // Nothing was written: the end of the transaction only lets the others in.
        Ok(sleeps.then(work))
    }

    /// The conversations that stay with the engine that is switched off, as
    /// whoever moves the others decided it (`moves.text` and
    /// `goes_on` of `scripts/topic/move_topic.py`).
    pub fn stays(&self) -> Result<Vec<String>, FlagError> {
        let kept = self.kept("stays")?;
        Ok(kept
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    /// Says which ones stay: these and no other.
    pub fn say_stays(&self, keys: &[String]) -> Result<(), FlagError> {
        if self.stays()? != keys {
            self.keep("stays", &json!(keys))?;
        }
        Ok(())
    }

    /// What this person sent to a conversation that sleeps and no engine took:
    /// what they are to be told of, where it stays.
    pub fn untold(
        &self,
        key: &ConversationKey,
        human: i64,
    ) -> Result<Vec<JournalEntry>, FlagError> {
        untold_in(&self.conn, key, human)
    }

    /// Closes one thing that this person sent to a conversation that stays, once
    /// they were told, at `address` ([`JournalEntry::address`]), that nobody
    /// answers there: it leaves the journal in one step. No engine takes it, of
    /// this release or of an earlier one, which reads the journal alone: not this
    /// one switched on again, nor a new one that the conversation moves to later.
    /// Nothing, unless it still sleeps and no move goes on. Returns whether it
    /// closed it. What was closed long ago is forgotten.
    pub fn close_told(
        &mut self,
        key: &ConversationKey,
        human: i64,
        seq: u64,
        address: &str,
        now: u64,
    ) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        if !off_in(&tx)?
            || owner_in(&tx, key)?.kept_by() != Engine::Old
            || handover_of(&tx, key)?.is_some()
        {
            return Ok(false);
        }
        let waits = untold_in(&tx, key, human)?.iter().any(|e| e.seq == seq);
        if waits {
            tx.execute(
                "INSERT INTO told SELECT seq, conversation, entry, kind, dedup, payload, at, ?2, ?3
                 FROM journal WHERE seq = ?1",
                params![i(seq), address, i(now)],
            )?;
            tx.execute("DELETE FROM journal WHERE seq = ?1", params![i(seq)])?;
        }
        forget_told(&tx, now, TOLD_KEPT_MS)?;
        tx.commit()?;
        Ok(waits)
    }

    /// Whether the conversation may move at a message of now.
    pub fn moves_now(&self, key: &ConversationKey, now: u64) -> Result<bool, FlagError> {
        Ok(self
            .kept(&format!("{MAY_MOVE}{key}"))?
            .and_then(|until| until.as_u64())
            .is_some_and(|until| now < until))
    }

    /// Begins the move of a conversation to the new engine by the message that
    /// just came, which the caller then admits: it is journaled, and the
    /// engine that owns the conversation in the end takes it, once. `None`:
    /// it does not move now, and nothing changed. Only one that may
    /// ([`Self::may_move`]) and is at rest here. One move takes the leave of
    /// every other: the next waits until this one is known to have gone well.
    /// It has no acceptance yet, and does not flip without it. With the old
    /// engine switched off the message waits in the journal already, maybe
    /// with others: they move with it.
    pub fn begin_by_message(
        &mut self,
        key: &ConversationKey,
        now: u64,
        lease_ms: u64,
    ) -> Result<Option<Handover>, FlagError> {
        self.begin_moved(key, None, now, lease_ms)
    }

    /// [`Self::begin_by_message`] of one that sleeps, by what waits there: one
    /// of [`Self::held`] of this person, with the commissions that may open it.
    /// Read again as it begins, and kept with the move ([`Self::moves_by_message`]):
    /// if the commissions that began it are all withdrawn before the flip, the
    /// move ends there. `None` also when nothing of it waits any more.
    pub fn begin_by_held(
        &mut self,
        held: &Held,
        human: i64,
        now: u64,
        lease_ms: u64,
    ) -> Result<Option<Handover>, FlagError> {
        self.begin_moved(&held.conversation, Some((held, human)), now, lease_ms)
    }

    fn begin_moved(
        &mut self,
        key: &ConversationKey,
        held: Option<(&Held, i64)>,
        now: u64,
        lease_ms: u64,
    ) -> Result<Option<Handover>, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let until = kept_in(&tx, &format!("{MAY_MOVE}{key}"))?.and_then(|v| v.as_u64());
        let owner = owner_in(&tx, key)?;
        let quiet = if off_in(&tx)? {
            handover_of(&tx, key)?.is_none() && unapplied_in(&tx, key, Engine::Old)? == 0
        } else {
            quiet_in(&tx, key, Engine::Old)?
        };
        if until.is_none_or(|until| now >= until)
            || owner.engine == Some(Engine::New)
            || !quiet
            || pending_direct(&tx, key)? > 0
            || crate::intent::stop_open(&tx, key)?
        {
            return Ok(None);
        }
        let cause = match held {
            None => None,
            Some((held, human)) => match still_held(&tx, held, human)? {
                None => return Ok(None),
                waits => waits,
            },
        };
        forget_moves(&tx)?;
        let h = begin_in(
            &tx,
            key,
            &owner,
            Engine::New,
            now,
            lease_ms,
            None,
            ("message", cause.as_ref(), &[]),
        )?;
        tx.commit()?;
        Ok(Some(h))
    }

    /// Begins the move of one that sleeps with nobody writing
    /// (`scripts/topic/sweep.py`), and takes the leave of every other as
    /// [`Self::begin_by_message`] does. Refused, with why, wherever the move
    /// could run a turn or somebody waits: with the old engine on, while
    /// anything that is no rename waits in its journal, a commission of it is
    /// open, or a Stop settles. After a Stop that settled nothing runs, nor in
    /// one that moves `closed`, so what waits there goes along
    /// ([`Self::stopped_asleep`]).
    ///
    /// What it asked and was never told is decided in the same write, in the
    /// order of [`Self::admit_effect`]: what it took back first (the ids of
    /// `withdrawn`, that its own store says; all of it, by that Stop) is
    /// suppressed, and the move `carries` the rest, for its seed. Those have
    /// their receipt at the flip: a move that does not happen leaves them as
    /// they were.
    pub fn begin_asleep(
        &mut self,
        key: &ConversationKey,
        now: u64,
        lease_ms: u64,
        closed: bool,
        withdrawn: &[String],
    ) -> Result<Result<Handover, &'static str>, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let owner = owner_in(&tx, key)?;
        let waits = waits_asleep(&tx, key)?;
        let stopped = stands(&waits).is_some();
        let why = if !off_in(&tx)? {
            "the old engine is not switched off"
        } else if owner.engine == Some(Engine::New) {
            "it is on the new engine already"
        } else if tx.query_row("SELECT EXISTS(SELECT 1 FROM handovers)", [], |r| r.get(0))? {
            "a move goes on"
        } else if unapplied_in(&tx, key, Engine::Old)? > 0
            || pending_direct(&tx, key)? > 0
            || crate::intent::stop_open(&tx, key)?
        {
            "a Stop of it, or something else that it took, settles"
        } else if !(stopped || closed && waits.iter().all(quiet))
            && waits.iter().any(|e| !renames(e))
        {
            "something waits in its journal"
        } else if crate::obligation::commissioned(&tx, key)? {
            "a commission of it is open"
        } else {
            let Some(carries) = crate::obligation::carries(&tx, key, withdrawn, stopped, now)?
            else {
                return Ok(Err("a withdrawal of something it asked settles"));
            };
            forget_moves(&tx)?;
            let h = begin_in(
                &tx,
                key,
                &owner,
                Engine::New,
                now,
                lease_ms,
                None,
                ("sweep", None, &carries),
            )?;
            tx.commit()?;
            return Ok(Ok(h));
        };
        Ok(Err(why))
    }

    /// The Stop that waits in the journal of one that sleeps and stands: what
    /// moves it holds it from its first moment, so that what waits with that
    /// Stop does not run, and nobody is told again that it stopped.
    pub fn stopped_asleep(&self, key: &ConversationKey) -> Result<Option<JournalEntry>, FlagError> {
        Ok(stands(&waits_asleep(&self.conn, key)?).cloned())
    }

    /// The last move of each conversation that began by itself, `by` a message
    /// (or what waited) or the `sweep` of the ones that sleep: its handover
    /// and how it is, a step in progress, `released` (it moved) or `aborted`,
    /// with the reason; and of one that slept its `cause`, what waited as it
    /// began ([`Self::begin_by_held`]). Never the message. Of one that the sweep
    /// began, the answers that it `carries` ([`Self::begin_asleep`]).
    pub fn moves_by_message(&self) -> Result<Vec<Value>, FlagError> {
        let mut stmt = self.conn.prepare(
            "SELECT conversation, at, event FROM history b
             WHERE json_extract(event, '$.event') = 'begun' AND json_extract(event, '$.by') IN ('message', 'sweep')
               AND seq = (SELECT MAX(seq) FROM history l WHERE l.conversation = b.conversation
                          AND json_extract(l.event, '$.event') = 'begun')
             ORDER BY seq",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, u(r.get(1)?), r.get::<_, String>(2)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        for (conversation, at, event) in rows {
            let mut begun = serde_json::from_str::<Value>(&event)?;
            let id = begun["handover"].take();
            let key = ConversationKey::new(conversation);
            let mut doc =
                json!({"conversation": key, "id": id, "at": at, "by": begun["by"].take()});
            if !begun["cause"].is_null() {
                doc["cause"] = begun["cause"].take();
            }
            if !begun["carries"].is_null() {
                doc["carries"] = begun["carries"].take();
            }
            if let Some(h) = handover_of(&self.conn, &key)? {
                doc["state"] = json!(h.step.as_str());
            } else {
                let last = self.history(&key)?.into_iter().rev().find(|e| {
                    e["handover"] == id && (e["event"] == "aborted" || e["event"] == "released")
                });
                doc["state"] = last.as_ref().map_or(Value::Null, |e| e["event"].clone());
                doc["reason"] = last.map_or(Value::Null, |mut e| e["reason"].take());
            }
            out.push(doc);
        }
        Ok(out)
    }

    /// Renews the handover's lease.
    pub fn renew(&mut self, id: &str, now: u64, lease_ms: u64) -> Result<Handover, FlagError> {
        self.step(id, None, now, |h, _| {
            h.lease_until = now.saturating_add(lease_ms);
            Ok(())
        })
    }

    fn step(
        &mut self,
        id: &str,
        to: Option<Step>,
        now: u64,
        f: impl FnOnce(&mut Handover, &Transaction<'_>) -> Result<(), FlagError>,
    ) -> Result<Handover, FlagError> {
        let (tx, mut h) = going(self.tx()?, id, now)?;
        if let Some(wanted) = to {
            let needs = wanted.previous().unwrap_or(Step::Begun);
            if h.step != needs {
                return Err(FlagError::OutOfOrder {
                    id: id.into(),
                    wanted,
                    needs,
                    at: h.step,
                });
            }
            h.step = wanted;
        }
        f(&mut h, &tx)?;
        put_handover(&tx, &h)?;
        if let Some(step) = to {
            record(
                &tx,
                &h.conversation,
                now,
                &json!({"handover": h.id, "event": step.as_str()}),
            )?;
        }
        tx.commit()?;
        Ok(h)
    }

    /// The outgoing engine is at rest under its hold.
    /// Refused while a direct admission granted before the handover is not
    /// yet confirmed, or while the outgoing engine has reserved journal items
    /// it has not applied: the position must cover everything it accepted.
    pub fn at_rest(&mut self, id: &str, now: u64) -> Result<Handover, FlagError> {
        self.step(id, Some(Step::AtRest), now, |h, tx| {
            if pending_direct(tx, &h.conversation)? > 0 {
                return Err(FlagError::AdmissionsPending(h.conversation.clone()));
            }
            if unapplied_in(tx, &h.conversation, h.from)? > 0 {
                return Err(FlagError::UnappliedJournal(h.conversation.clone()));
            }
            Ok(())
        })
    }

    /// Records the external-writer evidence. Without it the handover is
    /// aborted and the conversation stays on its engine.
    pub fn writer_yielded(
        &mut self,
        id: &str,
        evidence: Option<WriterEvidence>,
        now: u64,
    ) -> Result<Handover, FlagError> {
        let Some(evidence) = evidence else {
            let h = self.abort(id, "no evidence that the external writer yielded", now)?;
            return Err(FlagError::WriterNotYielded(h.conversation));
        };
        self.step(id, Some(Step::WriterYielded), now, |h, _| {
            h.writer = Some(evidence);
            Ok(())
        })
    }

    /// Records the digest of the exported bundle.
    pub fn exported(
        &mut self,
        id: &str,
        bundle_digest: &str,
        now: u64,
    ) -> Result<Handover, FlagError> {
        let digest = bundle_digest.to_string();
        self.step(id, Some(Step::Exported), now, move |h, _| {
            h.bundle = Some(digest);
            Ok(())
        })
    }

    /// Records the journal position up to which the outgoing engine took
    /// items: its cursor, which cannot move during the handover.
    pub fn positioned(&mut self, id: &str, now: u64) -> Result<Handover, FlagError> {
        self.step(id, Some(Step::Positioned), now, |h, tx| {
            h.position = Some(cursor_in(tx, &h.conversation, h.from)?);
            Ok(())
        })
    }

    /// The incoming engine imported the bundle (held).
    pub fn imported(&mut self, id: &str, now: u64) -> Result<Handover, FlagError> {
        self.step(id, Some(Step::Imported), now, |_, _| Ok(()))
    }

    /// Records the verify verdict. A verify that is not clean aborts the
    /// handover: the conversation stays on its engine.
    pub fn verified(&mut self, id: &str, clean: bool, now: u64) -> Result<Handover, FlagError> {
        if !clean {
            let h = self.abort(id, "verify was not clean", now)?;
            return Err(FlagError::VerifyNotClean(h.conversation));
        }
        self.step(id, Some(Step::Verified), now, |_, _| Ok(()))
    }

    /// **The conditional write.** Changes owner and revision in one
    /// transaction that succeeds only if the owner is still the outgoing
    /// engine at the expected revision, the outgoing engine's journal
    /// position is still the recorded one, and the handover is still in
    /// progress (not aborted by a stop, not expired). The incoming engine
    /// takes items from that position on. `clock` is read once the store is
    /// this writer's: waiting for another one takes time off a report.
    pub fn flip(&mut self, id: &str, clock: impl FnOnce() -> u64) -> Result<Owner, FlagError> {
        let tx = self.tx()?;
        let now = clock();
        let (tx, mut h) = going(tx, id, now)?;
        if h.step != Step::Verified {
            return Err(FlagError::OutOfOrder {
                id: id.into(),
                wanted: Step::Flipped,
                needs: Step::Verified,
                at: h.step,
            });
        }
        let key = h.conversation.clone();
        // In the transaction that changes the owner: a report that ended, or
        // a word another move used, since the last look moves nothing.
        if h.to == Engine::New
            && let Some(why) = unfit(&tx, &key, &acceptance_in(&tx, &h)?, now)?
        {
            return Err(FlagError::Unaccepted(id.into(), why));
        }
        let position = cursor_in(&tx, &key, h.from)?;
        if h.position != Some(position) {
            return Err(FlagError::Conflict(key));
        }
        tx.execute(
            "INSERT INTO owners(conversation, engine, revision, position, changed_at) VALUES(?1, 'old', 0, 0, ?2)
             ON CONFLICT(conversation) DO NOTHING",
            params![key.as_str(), i(now)],
        )?;
        let changed = tx.execute(
            "UPDATE owners SET engine = ?1, revision = revision + 1, position = ?2, changed_at = ?3
             WHERE conversation = ?4 AND engine = ?5 AND revision = ?6",
            params![
                h.to.as_str(),
                i(position),
                i(now),
                key.as_str(),
                h.from.as_str(),
                i(h.expected_revision)
            ],
        )?;
        if changed != 1 {
            return Err(FlagError::Conflict(key));
        }
        set_cursor(&tx, &key, h.to, position)?;
        crate::obligation::seeded(&tx, &h, now)?;
        h.step = Step::Flipped;
        put_handover(&tx, &h)?;
        let owner = owner_in(&tx, &key)?;
        record(
            &tx,
            &key,
            now,
            &json!({"handover": h.id, "event": "flipped", "owner": h.to.as_str(),
                    "revision": owner.revision, "position": position}),
        )?;
        tx.commit()?;
        Ok(owner)
    }

    /// Ends a flipped handover: the incoming engine takes journal items from
    /// the recorded position and its own entry points accept directly once
    /// nothing waits in the journal.
    pub fn release(&mut self, id: &str, now: u64) -> Result<Owner, FlagError> {
        let (tx, h) = going(self.tx()?, id, now)?;
        if h.step != Step::Flipped {
            return Err(FlagError::OutOfOrder {
                id: id.into(),
                wanted: Step::Flipped,
                needs: Step::Flipped,
                at: h.step,
            });
        }
        release_in(&tx, &h, now, "released")?;
        let owner = owner_in(&tx, &h.conversation)?;
        tx.commit()?;
        Ok(owner)
    }

    /// Aborts a handover that has not flipped. The conversation stays with
    /// its owner, which takes what was journaled meanwhile.
    pub fn abort(&mut self, id: &str, reason: &str, now: u64) -> Result<Handover, FlagError> {
        let (tx, h) = going(self.tx()?, id, now)?;
        if h.step == Step::Flipped {
            return Err(FlagError::OutOfOrder {
                id: id.into(),
                wanted: Step::Begun,
                needs: Step::Verified,
                at: h.step,
            });
        }
        abort_in(&tx, &h, now, reason)?;
        tx.commit()?;
        Ok(h)
    }

    /// A human stop of the conversation, from any entry point: it aborts a
    /// handover that has not flipped and tells the caller which engine must
    /// stop the conversation (C8).
    pub fn stop(&mut self, key: &ConversationKey, now: u64) -> Result<StopOutcome, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let outcome = stop_first_in(&tx, key, now)?;
        tx.commit()?;
        Ok(outcome)
    }

    /// Recovery when the handover driver starts: every handover it left is
    /// aborted, or released if it already flipped. Returns them.
    pub fn recover(&mut self, now: u64) -> Result<Vec<Handover>, FlagError> {
        let tx = self.tx()?;
        let mut out = Vec::new();
        for h in handovers(&tx, "1 = ?1", &1)? {
            if h.step == Step::Flipped {
                release_in(&tx, &h, now, "driver restarted after the flip")?;
            } else {
                abort_in(&tx, &h, now, "driver restarted")?;
            }
            out.push(h);
        }
        tx.commit()?;
        Ok(out)
    }

    /// Orphan recovery on demand (also done by every write).
    pub fn expire(&mut self, now: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        tx.commit()?;
        Ok(())
    }
}

/// The open fails when foreign keys cannot be turned on (here: a connection
/// already inside a transaction, where the pragma is a no-op).
#[cfg(test)]
#[test]
fn a_store_without_foreign_keys_does_not_open() -> Result<(), FlagError> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN;")?;
    assert!(matches!(FlagStore::init(conn), Err(FlagError::Corrupt(_))));
    Ok(())
}

#[cfg(test)]
mod snapshot {
    use super::*;

    /// Review r6 (#1728): whether a request may be handed on is read in one
    /// snapshot. Another connection applies the requester's Stop (its
    /// withdrawal, then the journal item) while the decision is being read: it
    /// never combines the open obligation from before with the quiet journal
    /// from after.
    #[test]
    fn a_request_is_handed_on_from_one_snapshot() -> Result<(), FlagError> {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().map_err(|e| FlagError::Corrupt(e.to_string()))?;
        let path = dir.path().join("flag.sqlite");
        let (mut gateway, mut entry) = (FlagStore::open(&path)?, FlagStore::open(&path)?);
        let alpha = ConversationKey::topic(100, 8);
        entry.assign(&alpha, Engine::New, 1)?;
        entry.register_obligation(
            &crate::Obligation {
                id: "req-1".into(),
                requester: alpha.clone(),
                executor: ConversationKey::topic(100, 7),
                instruction: "in-1".into(),
                author: json!({"kind": "session_request", "consultation": "c-1"}),
                state: "open".into(),
                epoch: "e1".into(),
            },
            1,
        )?;
        entry.stop_admit(
            &alpha,
            Engine::Old,
            EntryPoint::Telegram,
            "tg:stop",
            &json!({}),
            2,
        )?;
        assert!(!gateway.on_behalf(&alpha, "req-1")?, "behind the Stop");
        // The entry applies the Stop while the Gateway reads.
        let slot = Arc::new(Mutex::new(Some((entry, alpha.clone()))));
        gateway.conn.progress_handler(
            10,
            Some(move || {
                if let Some((mut entry, alpha)) = slot.lock().ok().and_then(|mut s| s.take()) {
                    let stop = entry
                        .claim_conversation(Engine::New, &alpha, 3, 10)
                        .unwrap_or_default();
                    let _ = entry.withdraw(&alpha, None, 3);
                    for e in &stop {
                        drop(entry.ack(Engine::New, e.seq));
                    }
                }
                false
            }),
        )?;
        let handed = gateway.on_behalf(&alpha, "req-1")?;
        gateway.conn.progress_handler(10, None::<fn() -> bool>)?;
        // The writer did its work: the Stop is applied and withdrew it.
        let state = gateway.obligation("req-1")?.map(|o| o.state);
        assert_eq!(state.as_deref(), Some("withdrawn"), "the Stop withdrew it");
        assert!(
            quiet_in(&gateway.conn, &alpha, Engine::New)?,
            "the Stop is applied"
        );
        assert!(!handed, "a withdrawn request handed on");
        assert!(!gateway.on_behalf(&alpha, "req-1")?, "withdrawn");
        Ok(())
    }
}
