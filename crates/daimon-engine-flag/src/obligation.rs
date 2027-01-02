//! Cross-session obligations (review r8, part B): one ledger, in the store
//! both engines and the driver share, for every session request that
//! crosses engines.
//!
//! **Invariant.** Each admitted obligation keeps one identity, author,
//! promised destination (the requesting conversation) and one responsible
//! for its next step. While it is open it can be found here; each progress
//! or terminal result its executor emits is an event with a stable id, and
//! the requesting conversation's owner at the time of delivery applies it
//! and records the receipt once. The executor's effect and the requester's
//! receipt name the same event; a restart, a duplicate delivery or a change
//! of owner on either side keeps those references, because none of this
//! lives in either engine's copy of a conversation.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::{handover_of, i, owner_in};
use crate::{ConversationKey, Engine, EventKind, FlagError, FlagStore};

/// What the requester's key begins with when the request came over Matrix from
/// another body of the being (`/we`): `matrix:` and that body. It is no
/// conversation; the Gateway, which wrote the request, takes its events.
pub const OVER_MATRIX: &str = "matrix:";

/// What ends the id of the last word on a commission that is closed without
/// being done ([`FlagStore::close_old`]).
pub const SWEPT: &str = ":swept";

/// What names, in the id of an event, the word of whoever opens the
/// conversations that sleep ([`FlagStore::tell_asked`]).
pub const OPENER: &str = ":opener:";

/// A cross-session request: the requester asked, the executor runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Obligation {
    /// Its stable id (the requester's request id).
    pub id: String,
    /// The conversation that asked and receives the result.
    pub requester: ConversationKey,
    /// The conversation that executes it.
    pub executor: ConversationKey,
    /// The executor's instruction for it.
    pub instruction: String,
    /// Who asked, structured (never the human for a session's words).
    pub author: Value,
    /// `open` until a terminal result is delivered (`returned`) or the
    /// requester withdraws it (`withdrawn`, review r10).
    pub state: String,
    /// The requester's admission epoch when it asked (review r10): a request
    /// of an earlier epoch is no longer current.
    #[serde(default)]
    pub epoch: String,
}

/// A consultation a conversation of the new engine asks the old one
/// (#1728), keyed by its requester and consultation: `pending` until the
/// old engine takes it (its obligation) or refuses it, or the requester
/// withdraws it. Published only once the asking core committed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The asking conversation.
    pub requester: ConversationKey,
    /// The asking core's consultation.
    pub consultation: String,
    /// What is asked: `selector`, `text`, `parent` and `private`.
    pub body: Value,
    /// Why the old engine refused it.
    #[serde(default)]
    pub reason: Option<String>,
}

/// An open request that a conversation made on what a microphone heard
/// ([`FlagStore::on_heard`]). Never what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnHeard {
    /// Its obligation.
    pub id: String,
    /// The conversation that asked.
    pub requester: ConversationKey,
    /// The one that was asked.
    pub executor: ConversationKey,
}

impl std::fmt::Display for OnHeard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (id, from, to) = (&self.id, &self.requester, &self.executor);
        write!(
            f,
            "request {id}, which {from} made of {to} on what a microphone heard,"
        )
    }
}

/// Those that a release which says `number` of itself would take as any other,
/// of the whole host: who has one may ask whoever goes back.
pub(crate) fn on_heard_in(
    conn: &rusqlite::Connection,
    number: u32,
) -> Result<Vec<OnHeard>, FlagError> {
    if number >= crate::READS_HEARD {
        return Ok(Vec::new());
    }
    let mut open = conn.prepare(
        "SELECT id, requester, executor FROM obligations
         WHERE state = 'open' AND json_extract(author, '$.on_heard') IS NOT NULL
         ORDER BY created_at, id",
    )?;
    let open = open.query_map([], |r| {
        Ok(OnHeard {
            id: r.get(0)?,
            requester: ConversationKey::new(r.get::<_, String>(1)?),
            executor: ConversationKey::new(r.get::<_, String>(2)?),
        })
    })?;
    Ok(open.collect::<Result<_, _>>()?)
}

/// A commission that waits for its executor's first word
/// ([`FlagStore::asked`]). Never what it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    /// Its obligation.
    pub id: String,
    /// The conversation that asked.
    pub requester: ConversationKey,
    /// Its name, when it has one.
    pub name: Option<String>,
    /// The conversation it asked.
    pub executor: ConversationKey,
    /// The executor's instruction for it.
    pub instruction: String,
    /// When it was taken.
    pub at: u64,
    /// It asks for a change of the executor's goal, which its core settles at
    /// once, also while its person has it stopped.
    #[serde(skip)]
    pub goal: bool,
}

/// One event of an obligation (the versioned envelope both engines read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObligationEvent {
    /// Envelope version (1).
    pub v: u32,
    /// Stable id of this logical effect: the live send, a retry and R3
    /// carry the same id; a progress and a final have different ids.
    pub event_id: String,
    /// The obligation.
    pub obligation: Obligation,
    /// The disposition.
    pub kind: EventKind,
    /// Text, native thread and the executor's history reference.
    pub body: Value,
    /// The engine that emitted it.
    pub emitted_by: Engine,
    /// The requester's receipt, once delivered.
    pub receipt: Option<String>,
    /// The engine that delivered it.
    pub delivered_by: Option<Engine>,
}

/// What the requester's receiver may do with an event before its effect
/// (cross-check item 5). The first admission of an event's effect and the
/// requester's withdrawal are ordered in the ledger, each decided and
/// recorded in one transaction ([`FlagStore::effect_order`]): whichever
/// came first stands, across restarts and either engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectAdmission {
    /// Already delivered: its first receipt, which never changes.
    Delivered(String),
    /// Admitted, now or by an earlier pass, before any withdrawal: the
    /// receiver applies the effect (idempotently, under its key for the
    /// event) and records its receipt, even if a withdrawal follows.
    Admitted,
    /// The requester withdrew the obligation before any admission of this
    /// event. Unless the receiver already holds an effect for it (carried by
    /// a move), it records the suppression ([`FlagStore::deliver`] with a
    /// `suppressed:<reason>` receipt); the event stays as the executor's
    /// evidence and nothing is executed.
    Withdrawn,
    /// A stop of the requester is still settling (an open withdrawal intent
    /// covers the obligation): nothing is decided, the event stays pending.
    Settling,
}

fn log_step(
    tx: &rusqlite::Connection,
    obligation: &str,
    event: Option<&str>,
    step: &str,
    now: u64,
) -> Result<(), FlagError> {
    tx.execute(
        "INSERT INTO obligation_log(obligation, event_id, step, at) VALUES(?1, ?2, ?3, ?4)",
        params![obligation, event, step, i(now)],
    )?;
    Ok(())
}

fn content_in(conn: &rusqlite::Connection, obligation: &str) -> Result<Option<Value>, FlagError> {
    let content: Option<Option<String>> = conn
        .query_row(
            "SELECT content FROM obligations WHERE id = ?1",
            params![obligation],
            |r| r.get(0),
        )
        .optional()?;
    Ok(content
        .flatten()
        .map(|c| serde_json::from_str(&c))
        .transpose()?)
}

type Event = (String, String, String, bool);
type Undelivered = Result<Event, String>;

#[cfg(test)]
#[path = "../tests/unit/obligation.rs"]
mod tests;

const REQUESTS: &str = "SELECT json_object('requester', requester, 'consultation', consultation,
        'body', json(body), 'reason', reason) FROM requests";
// What the receiver reads for each event: each by its key, so that an event
// costs the same however long the history is.
const ONE_REQUEST: &str =
    "WHERE (?1 IS NULL OR state = ?1) AND requester = ?2 AND consultation = ?3";
const IN_STATE: &str = "WHERE state = ?1 ORDER BY at, rowid";
const UNDELIVERED: &str = "SELECT e.obligation, e.receipt, e.kind, o.requester, o.state,
        EXISTS(SELECT 1 FROM obligation_log l WHERE l.event_id = e.event_id AND l.step = 'admitted')
     FROM obligation_events e JOIN obligations o ON o.id = e.obligation WHERE e.event_id = ?1";
const OF_STATE: &str = "state = ?1";
const UNANSWERED: &str = "state = ?1 AND NOT EXISTS(SELECT 1 FROM obligation_events e
                WHERE e.obligation = obligations.id AND e.kind != 'progress')";
const NOT_RECEIVED: &str = "e.receipt IS NULL";
// Asked once for each open consultation, by whoever waits for one.
const EVENTS_OF: &str =
    "SELECT event_id, kind, emitted_by FROM obligation_events WHERE obligation = ?1";
const REVOKED: &str = "SELECT CASE WHEN r.state IN ('refused', 'closed') THEN 'request refused'
        WHEN 'withdrawn' IN (o.state, r.state) THEN 'request withdrawn' END
     FROM obligations o LEFT JOIN requests r ON r.requester = o.requester
        AND r.consultation = json_extract(o.author, '$.consultation')
     WHERE o.id = ?1";

// A commission has the number its asker's core gave it (`consultation`), and its
// asker is a conversation of the new engine in this store. One that was asked
// before its asker moved has none; what comes over Matrix has no owner here.
const ASKED: &str = "SELECT o.id, o.requester, c.name, o.executor, o.instruction, o.created_at,
            json_extract(o.author, '$.goal') IS NOT NULL
     FROM obligations o JOIN owners w ON w.conversation = o.requester AND w.engine = 'new'
     LEFT JOIN conversations c ON c.id = o.requester
     WHERE o.state = 'open' AND (?1 IS NULL OR o.executor = ?1) AND o.executor <> o.requester
       AND json_extract(o.author, '$.kind') = 'session_request'
       AND json_extract(o.author, '$.consultation') IS NOT NULL
       AND NOT EXISTS(SELECT 1 FROM obligation_events e WHERE e.obligation = o.id
             AND (e.kind <> 'progress' OR e.emitted_by = 'new'))
     ORDER BY o.created_at, o.rowid";

fn obligations_sql(condition: &str) -> String {
    format!(
        "SELECT json_object('id', id, 'requester', requester, 'executor', executor,
                'instruction', instruction, 'author', json(author), 'state', state, 'epoch', epoch)
             FROM obligations WHERE {condition} ORDER BY created_at, rowid"
    )
}

fn events_sql(condition: &str) -> String {
    format!(
        "SELECT json_object('v', 1, 'event_id', e.event_id, 'kind', e.kind, 'body', json(e.body),
                'emitted_by', e.emitted_by, 'receipt', e.receipt, 'delivered_by', e.delivered_by,
                'obligation', json_object('id', o.id, 'requester', o.requester, 'executor', o.executor,
                    'instruction', o.instruction, 'author', json(o.author), 'state', o.state,
                    'epoch', o.epoch))
             FROM obligation_events e JOIN obligations o ON o.id = e.obligation
             WHERE {condition} ORDER BY e.emitted_at, e.rowid"
    )
}

/// An event's requester, with `(obligation, kind, state, admitted)` while it is
/// not delivered, or its first receipt (`Err`) once it is.
fn event_in(
    tx: &rusqlite::Transaction<'_>,
    event_id: &str,
) -> Result<(ConversationKey, Undelivered), FlagError> {
    let row: Option<(String, Option<String>, String, String, String, bool)> = tx
        .query_row(UNDELIVERED, params![event_id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?;
    let (obligation, receipt, kind, requester, state, admitted) =
        row.ok_or_else(|| FlagError::ObligationConflict(event_id.into()))?;
    let event = receipt.map_or(Ok((obligation, kind, state, admitted)), Err);
    Ok((ConversationKey::new(requester), event))
}

/// The same, read for the engine that owns its requester with no handover in
/// progress; once delivered, whoever asks.
fn undelivered(
    tx: &rusqlite::Transaction<'_>,
    event_id: &str,
    by: Engine,
) -> Result<Undelivered, FlagError> {
    let (requester, event) = event_in(tx, event_id)?;
    if event.is_ok()
        && (owner_in(tx, &requester)?.kept_by() != by || handover_of(tx, &requester)?.is_some())
    {
        return Err(FlagError::Conflict(requester));
    }
    Ok(event)
}

/// [`FlagStore::admit_effect`] of an event not yet delivered.
fn admission_in(
    tx: &rusqlite::Transaction<'_>,
    event_id: &str,
    (obligation, _, state, admitted): &Event,
    now: u64,
) -> Result<EffectAdmission, FlagError> {
    // A stop still settling decides nothing, also for an event admitted
    // earlier (review round 3): then the durable order of admission and
    // withdrawal.
    Ok(if crate::intent::closes(tx, obligation)? {
        EffectAdmission::Settling
    } else if *admitted {
        EffectAdmission::Admitted
    } else if state == "withdrawn" {
        EffectAdmission::Withdrawn
    } else {
        log_step(tx, obligation, Some(event_id), "admitted", now)?;
        EffectAdmission::Admitted
    })
}

/// [`FlagStore::deliver`] of an event not yet delivered.
fn receive_in(
    tx: &rusqlite::Transaction<'_>,
    event_id: &str,
    (obligation, kind, _, admitted): &Event,
    by: Engine,
    receipt: &str,
    now: u64,
) -> Result<(), FlagError> {
    tx.execute(
        "UPDATE obligation_events SET receipt = ?2, delivered_by = ?3, delivered_at = ?4 WHERE event_id = ?1",
        params![event_id, receipt, by.as_str(), i(now)],
    )?;
    let suppressed = receipt.starts_with("suppressed:");
    if suppressed {
        log_step(tx, obligation, Some(event_id), "suppressed", now)?;
    } else if !admitted {
        log_step(tx, obligation, Some(event_id), "admitted", now)?;
    }
    if kind == EventKind::Completed.as_str() && !suppressed {
        tx.execute(
            "UPDATE obligations SET state = 'returned' WHERE id = ?1 AND state = 'open'",
            params![obligation],
        )?;
    }
    Ok(())
}

/// What a request asks, beyond the ids its obligation names: the text, the
/// human original it stands on and whether the topics show it. Never the
/// titles, which change.
#[must_use]
pub fn request_content(text: &str, parent: &Value, visible: bool) -> Value {
    serde_json::json!({"text": text, "parent": parent, "report_to_topic": visible})
}

/// [`FlagStore::bind_request`] inside a transaction.
fn bind_in(
    tx: &rusqlite::Transaction<'_>,
    obligation: &str,
    content: &Value,
) -> Result<(), FlagError> {
    tx.execute(
        "UPDATE obligations SET content = ?2 WHERE id = ?1 AND content IS NULL",
        params![obligation, content.to_string()],
    )?;
    if content_in(tx, obligation)?.as_ref() != Some(content) {
        return Err(FlagError::ObligationConflict(obligation.into()));
    }
    Ok(())
}

/// [`FlagStore::register_obligation`] inside a transaction.
fn register_in(tx: &rusqlite::Transaction<'_>, o: &Obligation, now: u64) -> Result<(), FlagError> {
    let known: Option<(String, String, String)> = tx
        .query_row(
            "SELECT requester, executor, instruction FROM obligations WHERE id = ?1",
            params![o.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let mine = (
        o.requester.0.clone(),
        o.executor.0.clone(),
        o.instruction.clone(),
    );
    if known.as_ref().is_some_and(|k| *k != mine) {
        return Err(FlagError::ObligationConflict(o.id.clone()));
    }
    // A consultation's request (#1728) has one outcome, decided here: once
    // its requester withdrew it, this engine refused it or another obligation
    // took it, an obligation for it is withdrawn from the start and nothing
    // runs it.
    let author = o.author.to_string();
    if known.is_none() {
        let state: String = tx.query_row(
            "INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at, epoch, withdrawn_at)
             SELECT ?1, ?2, ?3, ?4, ?5, CASE WHEN w THEN 'withdrawn' ELSE 'open' END, ?6, ?7, CASE WHEN w THEN ?6 END
             FROM (SELECT EXISTS(SELECT 1 FROM requests WHERE requester = ?2
                 AND consultation = json_extract(?5, '$.consultation')
                 AND (state IN ('withdrawn', 'refused', 'closed') OR (state = 'taken' AND obligation IS NOT ?1))) AS w)
             RETURNING state",
            params![o.id, o.requester.as_str(), o.executor.as_str(), o.instruction, author, i(now), o.epoch],
            |r| r.get(0),
        )?;
        if state == "withdrawn" {
            log_step(tx, &o.id, None, "withdrawn", now)?;
        }
    }
    tx.execute(
        "UPDATE requests SET state = 'taken', obligation = ?3
         WHERE requester = ?1 AND consultation = json_extract(?2, '$.consultation') AND state = 'pending'",
        params![o.requester.as_str(), author, o.id],
    )?;
    Ok(())
}

/// [`FlagStore::emit`] inside a transaction, for an event not known yet.
fn insert_event(
    tx: &rusqlite::Transaction<'_>,
    obligation: &str,
    event_id: &str,
    kind: EventKind,
    body: &Value,
    by: Engine,
    now: u64,
) -> Result<(), FlagError> {
    tx.execute(
        "INSERT INTO obligation_events(event_id, obligation, kind, body, emitted_by, emitted_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            event_id,
            obligation,
            kind.as_str(),
            body.to_string(),
            by.as_str(),
            i(now)
        ],
    )?;
    Ok(())
}

/// What an answer says when the requester was told before that there was none.
const CORRECTS_NOTICE: &str = "[Gateway] This is the topic's own answer. It corrects the earlier \
                               notice that the request got no answer.\n\n";

/// A consultation the old engine took, as its recovery reads it
/// ([`FlagStore::consultations`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenConsultation {
    /// Its obligation.
    pub obligation: Obligation,
    /// The ids of the events emitted so far.
    pub events: Vec<String>,
    /// One of them is final: an answer, or a notice that there is none.
    pub ended: bool,
    /// When it was taken (ms).
    pub taken_at: u64,
}

impl FlagStore {
    /// Records what a registered request asks ([`request_content`]), once,
    /// before it is sent: the executor runs this content and no other.
    /// Another content for the same obligation is a visible conflict.
    pub fn bind_request(&mut self, obligation: &str, content: &Value) -> Result<(), FlagError> {
        let tx = self.tx()?;
        bind_in(&tx, obligation, content)?;
        tx.commit()?;
        Ok(())
    }

    /// The content [`FlagStore::bind_request`] recorded, if any.
    pub fn bound_request(&self, obligation: &str) -> Result<Option<Value>, FlagError> {
        content_in(&self.conn, obligation)
    }

    /// Whether a stop of the requester that covers the obligation is still
    /// settling: nothing of it is decided meanwhile.
    pub fn settling(&self, obligation: &str) -> Result<bool, FlagError> {
        crate::intent::closes(&self.conn, obligation)
    }

    /// The events of one obligation that its requester was given: admitted
    /// before any withdrawal ([`FlagStore::admit_effect`]) and not
    /// suppressed. One nobody decided yet is not among them.
    pub fn admitted_events(
        &self,
        requester: &ConversationKey,
        obligation: &str,
    ) -> Result<Vec<ObligationEvent>, FlagError> {
        let admitted: Vec<String> = self
            .effect_order(obligation)?
            .into_iter()
            .filter(|(step, _)| step == "admitted")
            .filter_map(|(_, event)| event)
            .collect();
        let mut events = self.obligation_events(requester)?;
        events.retain(|e| {
            e.obligation.id == obligation
                && &e.obligation.requester == requester
                && match &e.receipt {
                    Some(receipt) => !receipt.starts_with("suppressed:"),
                    None => admitted.contains(&e.event_id),
                }
        });
        Ok(events)
    }

    /// Records an obligation (idempotent). The same id with another
    /// requester, executor or instruction is a visible conflict.
    pub fn register_obligation(&mut self, o: &Obligation, now: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        register_in(&tx, o, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Emits an event of a registered obligation (idempotent by
    /// its `event_id`). True when new; the same id with another kind or body is
    /// a visible conflict.
    pub fn emit(
        &mut self,
        obligation: &str,
        event_id: &str,
        kind: EventKind,
        body: &Value,
        by: Engine,
        now: u64,
    ) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        let known: Option<(String, String, String)> = tx
            .query_row(
                "SELECT obligation, kind, body FROM obligation_events WHERE event_id = ?1",
                params![event_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let fresh = if let Some((o, k, b)) = known {
            if o != obligation || k != kind.as_str() || serde_json::from_str::<Value>(&b)? != *body
            {
                return Err(FlagError::ObligationConflict(event_id.into()));
            }
            false
        } else {
            insert_event(&tx, obligation, event_id, kind, body, by, now)?;
            true
        };
        tx.commit()?;
        Ok(fresh)
    }

    /// Emits a result of the executor for an obligation, registered with it.
    /// A notice that there was no answer ([`FlagStore::emit_notice`]) never
    /// closes the way to one: it is emitted all the same, once, and a final
    /// one says that it corrects the notice. True when new; the same id with another kind
    /// or parts is a visible conflict.
    pub fn emit_answer(
        &mut self,
        o: &Obligation,
        event_id: &str,
        kind: EventKind,
        body: &Value,
        by: Engine,
        now: u64,
    ) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        register_in(&tx, o, now)?;
        let known: Option<(String, String, String)> = tx
            .query_row(
                "SELECT obligation, kind, body FROM obligation_events WHERE event_id = ?1",
                params![event_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let fresh = known.is_none();
        if let Some((of, k, b)) = known {
            let b = serde_json::from_str::<Value>(&b)?;
            if of != o.id || k != kind.as_str() || b["parts"] != body["parts"] {
                return Err(FlagError::ObligationConflict(event_id.into()));
            }
        } else {
            let noticed = kind != EventKind::Progress
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM obligation_events WHERE obligation = ?1
                        AND kind != 'progress' AND json_extract(body, '$.notice') = 1)",
                    params![o.id],
                    |r| r.get(0),
                )?;
            let mut body = body.clone();
            if noticed {
                let text = body["text"].as_str().unwrap_or_default();
                body["text"] = format!("{CORRECTS_NOTICE}{text}").into();
                body["corrects_notice"] = true.into();
            }
            insert_event(&tx, &o.id, event_id, kind, &body, by, now)?;
        }
        tx.commit()?;
        Ok(fresh)
    }

    /// Emits the executor's engine's own word on a request (it waits, or it
    /// got no answer), marked as a `notice`: only while the obligation is open
    /// with no answer, decided in the transaction that writes it, and once
    /// per `event_id`. True when new.
    pub fn emit_notice(
        &mut self,
        obligation: &str,
        event_id: &str,
        kind: EventKind,
        text: &str,
        by: Engine,
        now: u64,
    ) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        let due: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM obligations WHERE id = ?1 AND state = 'open')
                AND NOT EXISTS(SELECT 1 FROM obligation_events
                    WHERE event_id = ?2 OR (obligation = ?1 AND kind != 'progress'))",
            params![obligation, event_id],
            |r| r.get(0),
        )?;
        if due {
            let body = serde_json::json!({"text": text, "parts": [], "notice": true});
            insert_event(&tx, obligation, event_id, kind, &body, by, now)?;
        }
        tx.commit()?;
        Ok(due)
    }

    /// The commissions of conversations of the new engine that wait for the
    /// first word of whoever has to do them, or of this one, the oldest first.
    /// One that was answered, refused, closed or withdrawn, or that a Stop of
    /// its asker is withdrawing, waits no more.
    pub fn asked(&self, executor: Option<&ConversationKey>) -> Result<Vec<Asked>, FlagError> {
        asked_in(&self.conn, executor)
    }

    /// Tells whoever commissioned something to this conversation, and waits
    /// for its first word, what holds it: once for each `name` and commission.
    /// `blocked`: it does not open, and the commission is blocked with that;
    /// it stays, and is done if that ends.
    /// Otherwise it goes on waiting. Returns how many were told now.
    pub fn tell_asked(
        &mut self,
        executor: &ConversationKey,
        name: &str,
        blocked: bool,
        text: &str,
        now: u64,
    ) -> Result<usize, FlagError> {
        let waiting = self.asked(Some(executor))?;
        self.tell_waiting(waiting, name, blocked, text, now)
    }

    /// The same, blocked, of a conversation that runs and that its person
    /// stopped. Not of a change of its goal: that one does not wait for their
    /// `/resume`, its core says at once whether it was made.
    pub fn tell_stopped(
        &mut self,
        executor: &ConversationKey,
        text: &str,
        now: u64,
    ) -> Result<usize, FlagError> {
        let mut waiting = self.asked(Some(executor))?;
        waiting.retain(|one| !one.goal);
        self.tell_waiting(waiting, "stopped", true, text, now)
    }

    fn tell_waiting(
        &mut self,
        waiting: Vec<Asked>,
        name: &str,
        blocked: bool,
        text: &str,
        now: u64,
    ) -> Result<usize, FlagError> {
        let body = if blocked {
            serde_json::json!({"text": text, "parts": [], "report": {"state": "blocked"}})
        } else {
            serde_json::json!({"text": text, "parts": [], "notice": true})
        };
        // Asked again all the time a conversation is stopped: nothing is
        // written, nor its writer held, for those that were told.
        let written = "SELECT EXISTS(SELECT 1 FROM obligation_events WHERE event_id = ?1)";
        let mut fresh = Vec::new();
        for one in waiting {
            let event = format!("{}{OPENER}{name}", one.id);
            let told: bool = self.conn.query_row(written, [event], |r| r.get(0))?;
            if !told {
                fresh.push(one);
            }
        }
        if fresh.is_empty() {
            return Ok(0);
        }
        let tx = self.tx()?;
        let mut told = 0;
        for one in fresh {
            let event = format!("{}{OPENER}{name}", one.id);
            let due: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM obligations WHERE id = ?1 AND state = 'open')
                    AND NOT EXISTS(SELECT 1 FROM obligation_events
                        WHERE event_id = ?2 OR (obligation = ?1 AND kind != 'progress'))",
                params![one.id, event],
                |r| r.get(0),
            )?;
            if due {
                let progress = EventKind::Progress;
                insert_event(&tx, &one.id, &event, progress, &body, Engine::Old, now)?;
                told += 1;
            }
        }
        tx.commit()?;
        Ok(told)
    }

    /// Ends one that was asked of `executor`, which sleeps, before `before`,
    /// with no turn and no notice. `text` is why it is
    /// closed without being done: written as the executor's last word, a
    /// `declined` report, with its receipt in the same write, so nobody is ever
    /// given it. Without one it was done, and its answer received: only its
    /// state was left open. `Some`, why it is not closed: another being asked
    /// it, whoever asked is still to be told something of it, or it does not
    /// sleep here any more, also of one that this ledger does not have. Again
    /// it changes nothing.
    pub fn close_old(
        &mut self,
        id: &str,
        executor: &ConversationKey,
        text: Option<&str>,
        before: u64,
        now: u64,
    ) -> Result<Option<&'static str>, FlagError> {
        let tx = self.tx()?;
        if !crate::store::off_in(&tx)? {
            return Ok(Some("the old engine is not switched off"));
        }
        if owner_in(&tx, executor)?.kept_by() != Engine::Old
            || handover_of(&tx, executor)?.is_some()
        {
            return Ok(Some("it does not sleep any more"));
        }
        let row: Option<(String, String, u64, bool, bool)> = tx
            .query_row(
                "SELECT requester, state, created_at,
                        EXISTS(SELECT 1 FROM obligation_events e WHERE e.obligation = o.id AND e.receipt IS NULL),
                        COALESCE(json_extract(author, '$.kind'), '') = 'session_request'
                 FROM obligations o WHERE id = ?1 AND executor = ?2",
                params![id, executor.as_str()],
                |r| {
                    let at = crate::store::u(r.get(2)?);
                    Ok((r.get(0)?, r.get(1)?, at, r.get(3)?, r.get(4)?))
                },
            )
            .optional()?;
        let Some((requester, state, at, untold, ours)) = row else {
            return Ok(None); // Only the old engine's store has it.
        };
        if state != "open" {
            return Ok(None);
        }
        let why = if requester.starts_with(OVER_MATRIX) || !ours {
            "another being asked it"
        } else if at >= before {
            "it was asked since"
        } else if untold || crate::intent::closes(&tx, id)? {
            "whoever asked is still to be told something of it"
        } else {
            if let Some(text) = text {
                let event = format!("{id}{SWEPT}");
                let body = serde_json::json!({"text": text, "parts": [], "notice": true, "report": {"state": "declined"}});
                insert_event(
                    &tx,
                    id,
                    &event,
                    EventKind::Completed,
                    &body,
                    Engine::Old,
                    now,
                )?;
                tx.execute(
                    "UPDATE obligation_events SET receipt = 'swept', delivered_by = 'old', delivered_at = ?2 WHERE event_id = ?1",
                    params![event, i(now)],
                )?;
            }
            tx.execute(
                "UPDATE obligations SET state = 'returned' WHERE id = ?1",
                params![id],
            )?;
            log_step(&tx, id, None, "closed", now)?;
            tx.commit()?;
            return Ok(None);
        };
        Ok(Some(why))
    }

    /// Events not yet delivered whose requester `engine` owns now, with no
    /// handover in progress (oldest first): the ones it must apply. The old
    /// engine's Gateway also tells those of one that sleeps
    /// ([`crate::Owner::kept_by`]).
    pub fn pending_events(&self, engine: Engine) -> Result<Vec<ObligationEvent>, FlagError> {
        let all = self.events_where(NOT_RECEIVED, &[])?;
        let mut out = Vec::new();
        for e in all {
            let r = &e.obligation.requester;
            // An open withdrawal intent keeps its events waiting (crosscheck 6).
            if owner_in(&self.conn, r)?.kept_by() == engine
                && handover_of(&self.conn, r)?.is_none()
                && !crate::intent::closes(&self.conn, &e.obligation.id)?
            {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// Decides, in one transaction, whether the requester's owner may apply
    /// an event's effect (cross-check item 5): its first receipt once
    /// delivered; admitted when an earlier pass admitted it or the
    /// obligation is not withdrawn (recorded now, ordered before any later
    /// withdrawal); withdrawn when the withdrawal came first. Only the
    /// engine that owns the requester, with no handover in progress, asks.
    pub fn admit_effect(
        &mut self,
        event_id: &str,
        by: Engine,
        now: u64,
    ) -> Result<EffectAdmission, FlagError> {
        let tx = self.tx()?;
        let admission = match undelivered(&tx, event_id, by)? {
            Ok(event) => admission_in(&tx, event_id, &event, now)?,
            Err(receipt) => return Ok(EffectAdmission::Delivered(receipt)),
        };
        tx.commit()?;
        Ok(admission)
    }

    /// The ordered record of an obligation's admissions, withdrawal and
    /// suppressions: `(step, event)`, oldest first (`admitted`,
    /// `withdrawn`, `suppressed`).
    pub fn effect_order(
        &self,
        obligation: &str,
    ) -> Result<Vec<(String, Option<String>)>, FlagError> {
        let mut q = self.conn.prepare(
            "SELECT step, event_id FROM obligation_log WHERE obligation = ?1 ORDER BY seq",
        )?;
        let rows = q.query_map(params![obligation], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Records the requester's receipt of an event, once. Only the engine
    /// that owns the requester (no handover in progress) delivers; a second
    /// delivery returns the first receipt. A completed event returns the
    /// obligation, unless the requester suppressed it (a receipt
    /// `suppressed:<reason>`: the request was withdrawn or no longer current,
    /// review r9; the event stays as the executor's evidence). The receipt
    /// is ordered with the withdrawal ([`FlagStore::admit_effect`]): a
    /// suppression is recorded as such, and a receipt naming an effect
    /// records that effect's admission if no pass recorded it (an effect a
    /// move carried).
    pub fn deliver(
        &mut self,
        event_id: &str,
        by: Engine,
        receipt: &str,
        now: u64,
    ) -> Result<String, FlagError> {
        let tx = self.tx()?;
        match undelivered(&tx, event_id, by)? {
            Ok(event) => receive_in(&tx, event_id, &event, by, receipt, now)?,
            Err(first) => return Ok(first),
        }
        tx.commit()?;
        Ok(receipt.into())
    }

    /// The requester withdrew its open obligations (all of them, or one), by
    /// a stop or because its own store says so (review r10). Returns the ids
    /// withdrawn now, each recorded in order with the admissions: an event
    /// not admitted before it is suppressed ([`FlagStore::admit_effect`]),
    /// one admitted before it keeps its effect and receipt.
    pub fn withdraw(
        &mut self,
        requester: &ConversationKey,
        only: Option<&str>,
        now: u64,
    ) -> Result<Vec<String>, FlagError> {
        let tx = self.tx()?;
        let ids = withdraw_in(&tx, requester.as_str(), only, now)?;
        tx.commit()?;
        Ok(ids)
    }

    /// The requester closed a consultation by its own word: what it asked for
    /// it under this key is open no more. An obligation is `returned` and a
    /// request nobody took is withdrawn. The caller knows the request the key
    /// holds is its own. Returns how many changed.
    pub fn close_asked(
        &mut self,
        requester: &ConversationKey,
        key: &str,
        now: u64,
    ) -> Result<usize, FlagError> {
        let tx = self.tx()?;
        let who = requester.as_str();
        let ids: Vec<String> = tx
            .prepare(
                "UPDATE obligations SET state = 'returned' WHERE requester = ?1 AND state = 'open'
                 AND json_extract(author, '$.consultation') = ?2 RETURNING id",
            )?
            .query_map(params![who, key], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in &ids {
            log_step(&tx, id, None, "closed", now)?;
        }
        let pending = tx.execute(
            "UPDATE requests SET state = 'withdrawn' WHERE requester = ?1 AND state = 'pending'
             AND consultation = ?2",
            params![who, key],
        )?;
        tx.commit()?;
        Ok(ids.len() + pending)
    }

    /// The requester withdraws one consultation: its request under this key
    /// and the obligation it became, also one it had closed before, so what
    /// still comes for it is suppressed and its executor learns of it on
    /// either engine. The caller knows the request the key holds is its own.
    /// Returns how many changed.
    pub fn withdraw_asked(
        &mut self,
        requester: &ConversationKey,
        key: &str,
        now: u64,
    ) -> Result<usize, FlagError> {
        let tx = self.tx()?;
        let who = requester.as_str();
        // Closed before: withdrawn as an open one is.
        tx.execute(
            "UPDATE obligations SET state = 'open' WHERE requester = ?1 AND state = 'returned'
             AND json_extract(author, '$.consultation') = ?2",
            params![who, key],
        )?;
        let ids: Vec<String> = tx
            .prepare(
                "SELECT id FROM obligations WHERE requester = ?1 AND state = 'open'
                 AND json_extract(author, '$.consultation') = ?2",
            )?
            .query_map(params![who, key], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut changed = 0;
        for id in &ids {
            changed += withdraw_in(&tx, who, Some(id), now)?.len();
        }
        // Not taken yet, or refused and not read yet.
        changed += tx.execute(
            "UPDATE requests SET state = 'withdrawn' WHERE requester = ?1 AND consultation = ?2
             AND state IN ('pending', 'taken', 'refused')",
            params![who, key],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// The open requests made on what a microphone heard, of every conversation,
    /// for a release that says `number` of itself.
    pub fn on_heard(&self, number: u32) -> Result<Vec<OnHeard>, FlagError> {
        on_heard_in(&self.conn, number)
    }

    /// Obligations in one state (`open`, `returned`, `withdrawn`).
    pub fn obligations_in(&self, state: &str) -> Result<Vec<Obligation>, FlagError> {
        self.obligations_where(OF_STATE, state)
    }

    /// The open obligations with no answer yet: what a requester still waits
    /// for. One answered without its executor's confirmation stays open, but
    /// waits for nothing.
    pub fn unanswered(&self) -> Result<Vec<Obligation>, FlagError> {
        self.obligations_where(UNANSWERED, "open")
    }

    /// The consultations taken as obligations (`author.consultation`) that
    /// are open, with a final event or not, since an answer of theirs may
    /// still be missing here; with `returned`, also those that returned.
    pub fn consultations(&self, returned: bool) -> Result<Vec<TakenConsultation>, FlagError> {
        let found = self.obligations_where(
            "json_extract(author, '$.consultation') IS NOT NULL
                AND (state = 'open' OR (state = 'returned' AND ?1 = 'returned'))",
            if returned { "returned" } else { "open" },
        )?;
        let mut events = self.conn.prepare(EVENTS_OF)?;
        let mut taken = self
            .conn
            .prepare("SELECT created_at FROM obligations WHERE id = ?1")?;
        found
            .into_iter()
            .map(|obligation| {
                let known = events
                    .query_map(params![obligation.id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(TakenConsultation {
                    ended: known
                        .iter()
                        .any(|(_, kind)| kind != EventKind::Progress.as_str()),
                    events: known.into_iter().map(|(id, _)| id).collect(),
                    taken_at: crate::store::u(
                        taken.query_row(params![obligation.id], |r| r.get(0))?,
                    ),
                    obligation,
                })
            })
            .collect()
    }

    /// Why nothing of an obligation is work any more, if so: it is withdrawn, or
    /// its consultation's request (#1728) is withdrawn, refused or closed,
    /// also when the obligation returned before the Stop, or an earlier
    /// version left it open for a request it had refused. It is not handed,
    /// and an event of it is only evidence. A refusal is named also once it
    /// is read (`closed`) and when it withdrew the obligation.
    pub fn revoked(&self, obligation: &str) -> Result<Option<String>, FlagError> {
        revoked_in(&self.conn, obligation)
    }

    /// One obligation by its id (review r11: a receiver reads exactly the
    /// one it applies).
    pub fn obligation(&self, id: &str) -> Result<Option<Obligation>, FlagError> {
        Ok(self.obligations_where("id = ?1", id)?.pop())
    }

    /// Whether a request was recorded before the conversation that asked it
    /// passed to the new engine: one the old engine asked in its name, so with
    /// no consultation of a core.
    pub fn asked_before_moving(&self, id: &str) -> Result<bool, FlagError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM obligations o JOIN history h ON h.conversation = o.requester
             WHERE o.id = ?1 AND o.created_at <= h.at AND json_extract(h.event, '$.owner') = 'new'
               AND json_extract(h.event, '$.event') IN ('flipped', 'assigned'))",
            params![id],
            |r| r.get(0),
        )?)
    }

    /// Publishes a consultation the new engine asks the old one (#1728),
    /// pending, once: the request its key holds, this one or the one held
    /// before (the requester compares them).
    pub fn request(&mut self, r: &Request, now: u64) -> Result<Vec<Request>, FlagError> {
        let (who, body) = (r.requester.as_str(), r.body.to_string());
        self.conn.execute(
            "INSERT INTO requests(requester, consultation, body, state, at)
             VALUES(?1, ?2, ?3, 'pending', ?4) ON CONFLICT DO NOTHING",
            params![who, r.consultation, body, i(now)],
        )?;
        self.requests(None, Some((&r.requester, &r.consultation)))
    }

    /// A consultation one conversation of the new engine asks another one
    /// of it directly (#1778), with no old engine between them. The request
    /// is recorded already `taken` by its obligation, so the old engine
    /// never sees it pending, together with the obligation (as
    /// [`FlagStore::register_obligation`], withdrawn at once if the
    /// requester withdrew the request first) and its content (as
    /// [`FlagStore::bind_request`]), all in one transaction: all of it or
    /// nothing. Idempotent. Returns the request its key
    /// holds, as [`FlagStore::request`] does: another one there is the
    /// requester's to see, and nothing else is written then. One made on what a
    /// microphone heard is not written where an entry that does not know that
    /// served the asked one last ([`FlagError::NotRead`]).
    pub fn request_direct(
        &mut self,
        r: &Request,
        o: &Obligation,
        content: &Value,
        now: u64,
    ) -> Result<Vec<Request>, FlagError> {
        let (who, body) = (r.requester.as_str(), r.body.to_string());
        let tx = self.tx()?;
        // Whoever asks may have heard it before whoever is asked went back.
        if !o.author["on_heard"].is_null() && crate::commands::served(&tx, &o.executor)? {
            crate::aside::reads(&tx, &o.executor, crate::heard::MODULE)?;
        }
        tx.execute(
            "INSERT INTO requests(requester, consultation, body, state, obligation, at)
             VALUES(?1, ?2, ?3, 'taken', ?4, ?5) ON CONFLICT DO NOTHING",
            params![who, r.consultation, body, o.id, i(now)],
        )?;
        let held: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT body, obligation FROM requests WHERE requester = ?1 AND consultation = ?2",
                params![who, r.consultation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let ours = held.is_some_and(|(b, obligation)| {
            serde_json::from_str::<Value>(&b).ok().as_ref() == Some(&r.body)
                && obligation.as_deref() == Some(o.id.as_str())
        });
        // The request, its obligation and its content in one transaction
        // (#1783 review): a crash never leaves it taken with no executor.
        if ours {
            register_in(&tx, o, now)?;
            bind_in(&tx, &o.id, content)?;
        }
        tx.commit()?;
        self.requests(None, Some((&r.requester, &r.consultation)))
    }

    /// The requests in one state, or the one a key holds, oldest first.
    pub fn requests(
        &self,
        state: Option<&str>,
        key: Option<(&ConversationKey, &str)>,
    ) -> Result<Vec<Request>, FlagError> {
        let read = |of: &str, args: &[&dyn rusqlite::ToSql]| {
            let mut q = self.conn.prepare(&format!("{REQUESTS} {of}"))?;
            let rows = q.query_map(args, |r| r.get::<_, String>(0))?;
            rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
        };
        match key {
            // By the primary key: read for each event and each consultation.
            Some((who, consultation)) => read(ONE_REQUEST, &[&state, &who.as_str(), &consultation]),
            None if state.is_some() => read(IN_STATE, &[&state]),
            None => read("ORDER BY at, rowid", &[]),
        }
    }

    /// The old engine refuses a pending request (`refused`, with why); its
    /// requester closes it against the receipt of the refusal (`closed`).
    /// False when it was not in the state before. A refusal and an open
    /// obligation exclude each other: whichever this ledger wrote first
    /// stands (see [`FlagStore::register_obligation`]).
    pub fn settle_request(
        &mut self,
        r: &Request,
        refused: bool,
        note: &str,
    ) -> Result<bool, FlagError> {
        let (from, to) = [("refused", "closed"), ("pending", "refused")][usize::from(refused)];
        let n = self.conn.execute(
            "UPDATE requests SET state = ?4, reason = CASE WHEN ?4 = 'refused' THEN ?5 ELSE reason END,
                receipt = CASE WHEN ?4 = 'closed' THEN ?5 END
             WHERE requester = ?1 AND consultation = ?2 AND state = ?3
                AND (?4 <> 'refused' OR NOT EXISTS(SELECT 1 FROM obligations o WHERE o.requester = ?1
                    AND json_extract(o.author, '$.consultation') = ?2))",
            params![r.requester.as_str(), r.consultation, from, to, note],
        )?;
        Ok(n == 1)
    }

    fn obligations_where(&self, condition: &str, arg: &str) -> Result<Vec<Obligation>, FlagError> {
        let mut q = self.conn.prepare(&obligations_sql(condition))?;
        let rows = q.query_map(params![arg], |r| r.get::<_, String>(0))?;
        rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
    }

    /// Every event of the obligations a conversation asked or executes
    /// (observation, and R3's comparison).
    pub fn obligation_events(
        &self,
        key: &ConversationKey,
    ) -> Result<Vec<ObligationEvent>, FlagError> {
        self.events_where("o.requester = ?1 OR o.executor = ?1", params![key.as_str()])
    }

    /// What each event of an obligation is and whose engine said it, by its
    /// key: for whoever asks this again and again, of many obligations.
    pub fn said_of(&self, id: &str) -> Result<Vec<(String, EventKind, Engine)>, FlagError> {
        let mut q = self.conn.prepare_cached(EVENTS_OF)?;
        let rows = q.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.map(|r| {
            let (event, kind, by): (String, String, String) = r?;
            Ok((event, crate::named(&kind)?, Engine::parse(&by)?))
        })
        .collect()
    }

    /// Whether the ledger holds this event.
    pub fn holds_event(&self, event_id: &str) -> Result<bool, FlagError> {
        let mut q = self
            .conn
            .prepare_cached("SELECT 1 FROM obligation_events WHERE event_id = ?1")?;
        Ok(q.exists(params![event_id])?)
    }

    fn events_where(
        &self,
        condition: &str,
        with: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<ObligationEvent>, FlagError> {
        let mut stmt = self.conn.prepare(&events_sql(condition))?;
        let rows = stmt
            .query_map(with, |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.iter()
            .map(|s| serde_json::from_str(s).map_err(FlagError::from))
            .collect()
    }
}

/// Whether something that was asked of a conversation is open: once it is
/// served, that begins a turn.
pub(crate) fn commissioned(
    conn: &rusqlite::Connection,
    key: &ConversationKey,
) -> Result<bool, FlagError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM obligations WHERE executor = ?1 AND state = 'open')",
        params![key.as_str()],
        |r| r.get(0),
    )?)
}

/// The answers that nobody gave `key`, for the seed of its move: each admitted
/// now, unless what it asked was `withdrawn` before (each of those, or
/// `all` by a Stop), which is suppressed. None while one of them settles.
pub(crate) fn carries(
    tx: &rusqlite::Transaction<'_>,
    key: &ConversationKey,
    withdrawn: &[String],
    all: bool,
    now: u64,
) -> Result<Option<Vec<String>>, FlagError> {
    for id in withdrawn {
        withdraw_in(tx, key.as_str(), Some(id), now)?;
    }
    if all {
        withdraw_in(tx, key.as_str(), None, now)?;
    }
    let events: Vec<String> = tx
        .prepare(
            "SELECT e.event_id FROM obligation_events e JOIN obligations o ON o.id = e.obligation
             WHERE o.requester = ?1 AND e.receipt IS NULL ORDER BY e.emitted_at, e.rowid",
        )?
        .query_map(params![key.as_str()], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for id in events {
        let Ok(event) = undelivered(tx, &id, Engine::Old)? else {
            continue;
        };
        match admission_in(tx, &id, &event, now)? {
            EffectAdmission::Settling => return Ok(None),
            EffectAdmission::Withdrawn => {
                let why = "suppressed:request withdrawn";
                receive_in(tx, &id, &event, Engine::Old, why, now)?;
            }
            EffectAdmission::Admitted => out.push(id),
            EffectAdmission::Delivered(_) => {}
        }
    }
    Ok(Some(out))
}

/// The conversation has them, in the seed of its move: the receipt of what
/// that move [`carries`], in the write that makes the move. What came for it
/// since it began is not there, and is delivered like any other.
pub(crate) fn seeded(
    tx: &rusqlite::Transaction<'_>,
    h: &crate::Handover,
    now: u64,
) -> Result<(), FlagError> {
    let events: Vec<String> = tx
        .prepare(
            "SELECT c.value FROM history b, json_each(b.event, '$.carries') c
             WHERE b.conversation = ?1 AND json_extract(b.event, '$.event') = 'begun'
               AND json_extract(b.event, '$.handover') = ?2",
        )?
        .query_map(params![h.conversation.as_str(), h.id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in events {
        if let (_, Ok(event)) = event_in(tx, &id)? {
            receive_in(tx, &id, &event, h.from, "in the seed of its move", now)?;
        }
    }
    Ok(())
}

/// [`FlagStore::asked`], also within a write.
pub(crate) fn asked_in(
    conn: &rusqlite::Connection,
    executor: Option<&ConversationKey>,
) -> Result<Vec<Asked>, FlagError> {
    let mut q = conn.prepare(ASKED)?;
    let rows = q
        .query_map(params![executor.map(ConversationKey::as_str)], |r| {
            Ok(Asked {
                id: r.get(0)?,
                requester: ConversationKey::new(r.get::<_, String>(1)?),
                name: r.get(2)?,
                executor: ConversationKey::new(r.get::<_, String>(3)?),
                instruction: r.get(4)?,
                at: crate::store::u(r.get(5)?),
                goal: r.get(6)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for one in rows {
        if revoked_in(conn, &one.id)?.is_none() && !crate::intent::closes(conn, &one.id)? {
            out.push(one);
        }
    }
    Ok(out)
}

fn revoked_in(conn: &rusqlite::Connection, id: &str) -> Result<Option<String>, FlagError> {
    let why = conn.query_row(REVOKED, params![id], |r| r.get(0));
    Ok(why.optional()?.flatten())
}

/// Withdraws the requester's open obligations (all, or one); an intent for
/// exactly one of them is resolved with it (crosscheck 6).
pub(crate) fn withdraw_in(
    tx: &rusqlite::Connection,
    requester: &str,
    only: Option<&str>,
    now: u64,
) -> Result<Vec<String>, FlagError> {
    let mut q = tx.prepare(
        "UPDATE obligations SET state = 'withdrawn', withdrawn_at = ?3
         WHERE requester = ?1 AND state = 'open' AND (?2 IS NULL OR id = ?2) RETURNING id",
    )?;
    let rows = q.query_map(params![requester, only, i(now)], |r| r.get(0))?;
    let ids = rows.collect::<Result<Vec<String>, _>>()?;
    // Requests not taken yet, or refused and not read yet, are withdrawn
    // with them (#1728).
    tx.execute(
        "UPDATE requests SET state = 'withdrawn'
         WHERE requester = ?1 AND state IN ('pending', 'taken', 'refused') AND (?2 IS NULL OR obligation = ?2)",
        params![requester, only],
    )?;
    for id in &ids {
        log_step(tx, id, None, "withdrawn", now)?;
        tx.execute(
            "UPDATE withdrawal_intents SET resolved_at = ?2 WHERE obligation = ?1 AND resolved_at IS NULL",
            params![id, i(now)],
        )?;
    }
    Ok(ids)
}
