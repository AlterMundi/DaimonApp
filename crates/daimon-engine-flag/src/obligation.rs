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
use crate::{ConversationKey, Engine, FlagError, FlagStore};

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

/// The executor's disposition, as it declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Progress: the dependency stays open.
    Progress,
    /// A final answer without a declaration of completion: delivered as
    /// evidence; the dependency stays open.
    FinalUnconfirmed,
    /// A declared completion: delivered, the obligation is returned.
    Completed,
}

impl EventKind {
    /// Its name in event ids and the ledger.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        ["progress", "final_unconfirmed", "completed"][self as usize]
    }
}

/// A worker's declaration (`<daimon-result>`): what its answer covered,
/// completed and deferred. The worker's word, never native proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    /// The requests it answers.
    pub requests: Vec<String>,
    /// The instructions it covered.
    pub covered: Vec<String>,
    /// Requests completed (addressing one is not completing it).
    #[serde(default)]
    pub completed: Vec<String>,
    /// Instructions left open on purpose.
    #[serde(default)]
    pub deferred: Vec<String>,
}

/// An answer without its trailing declaration, and the declaration when it
/// is valid: the one reader both engines use (review r9).
#[must_use]
pub fn declaration(text: &str) -> (&str, Option<Declaration>) {
    let Some((body, raw)) = text
        .trim_end()
        .rsplit_once("\n<daimon-result>")
        .and_then(|(body, tail)| Some((body, tail.strip_suffix("</daimon-result>")?)))
    else {
        return (text, None);
    };
    let valid = |c: &Declaration| {
        let sizes = [
            c.requests.len(),
            c.covered.len(),
            c.completed.len(),
            c.deferred.len(),
        ];
        let mut ids = c
            .requests
            .iter()
            .chain(&c.covered)
            .chain(&c.completed)
            .chain(&c.deferred);
        !body.trim().is_empty()
            && sizes[0] > 0
            && sizes
                .iter()
                .zip([64, 128, 64, 128])
                .all(|(n, max)| *n <= max)
            && c.completed.iter().all(|id| c.requests.contains(id))
            && ids.all(|id| !id.is_empty() && id.len() <= 128)
    };
    (
        body.trim_end(),
        serde_json::from_str(raw).ok().filter(valid),
    )
}

/// The disposition of a result for the instruction it answers, by the
/// native rule (the old engine's `result_status_on`), from `[declared,
/// covered, completed, deferred]`: a declaration that does not cover the
/// instruction returns nothing; a completed request is returned; a deferred
/// instruction is progress; anything else is an unconfirmed final, evidence
/// that leaves the dependency open.
#[must_use]
pub fn disposition(result: [bool; 4]) -> Option<EventKind> {
    match result {
        [true, false, ..] => None,
        [_, _, true, _] => Some(EventKind::Completed),
        [true, _, _, true] => Some(EventKind::Progress),
        _ => Some(EventKind::FinalUnconfirmed),
    }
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

impl FlagStore {
    /// Records an obligation (idempotent). The same id with another
    /// requester, executor or instruction is a visible conflict.
    pub fn register_obligation(&mut self, o: &Obligation, now: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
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
        if known.is_none() {
            tx.execute(
                "INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at, epoch)
                 VALUES(?1, ?2, ?3, ?4, ?5, 'open', ?6, ?7)",
                params![o.id, o.requester.as_str(), o.executor.as_str(), o.instruction, o.author.to_string(), i(now), o.epoch],
            )?;
        }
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
            tx.execute(
                "INSERT INTO obligation_events(event_id, obligation, kind, body, emitted_by, emitted_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                params![event_id, obligation, kind.as_str(), body.to_string(), by.as_str(), i(now)],
            )?;
            true
        };
        tx.commit()?;
        Ok(fresh)
    }

    /// Events not yet delivered whose requester `engine` owns now, with no
    /// handover in progress (oldest first): the ones it must apply.
    pub fn pending_events(&self, engine: Engine) -> Result<Vec<ObligationEvent>, FlagError> {
        let all = self.events_where("e.receipt IS NULL")?;
        let mut out = Vec::new();
        for e in all {
            let r = &e.obligation.requester;
            // An open withdrawal intent keeps its events waiting (crosscheck 6).
            if owner_in(&self.conn, r)?.engine == engine
                && handover_of(&self.conn, r)?.is_none()
                && !crate::intent::closes(&self.conn, &e.obligation)?
            {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// Records the requester's receipt of an event, once. Only the engine
    /// that owns the requester (no handover in progress) delivers; a second
    /// delivery returns the first receipt. A completed event returns the
    /// obligation, unless the requester suppressed it (a receipt
    /// `suppressed:<reason>`: the request was withdrawn or no longer current,
    /// review r9; the event stays as the executor's evidence).
    pub fn deliver(
        &mut self,
        event_id: &str,
        by: Engine,
        receipt: &str,
        now: u64,
    ) -> Result<String, FlagError> {
        let tx = self.tx()?;
        let row: Option<(String, Option<String>, String, String)> = tx
            .query_row(
                "SELECT e.obligation, e.receipt, e.kind, o.requester FROM obligation_events e
                 JOIN obligations o ON o.id = e.obligation WHERE e.event_id = ?1",
                params![event_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((obligation, existing, kind, requester)) = row else {
            return Err(FlagError::ObligationConflict(event_id.into()));
        };
        if let Some(existing) = existing {
            tx.commit()?;
            return Ok(existing);
        }
        let requester = ConversationKey::new(requester);
        if owner_in(&tx, &requester)?.engine != by || handover_of(&tx, &requester)?.is_some() {
            return Err(FlagError::Conflict(requester));
        }
        tx.execute(
            "UPDATE obligation_events SET receipt = ?2, delivered_by = ?3, delivered_at = ?4 WHERE event_id = ?1",
            params![event_id, receipt, by.as_str(), i(now)],
        )?;
        if kind == EventKind::Completed.as_str() && !receipt.starts_with("suppressed:") {
            tx.execute(
                "UPDATE obligations SET state = 'returned' WHERE id = ?1 AND state = 'open'",
                params![obligation],
            )?;
        }
        tx.commit()?;
        Ok(receipt.into())
    }

    /// The requester withdrew its open obligations (all of them, or one), by
    /// a stop or because its own store says so (review r10). Returns the ids
    /// withdrawn now. An event delivered afterwards is suppressed.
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

    /// Obligations in one state (`open`, `returned`, `withdrawn`).
    pub fn obligations_in(&self, state: &str) -> Result<Vec<Obligation>, FlagError> {
        self.obligations_where("state = ?1", state)
    }

    /// One obligation by its id (review r11: a receiver reads exactly the
    /// one it applies).
    pub fn obligation(&self, id: &str) -> Result<Option<Obligation>, FlagError> {
        Ok(self.obligations_where("id = ?1", id)?.pop())
    }

    fn obligations_where(&self, condition: &str, arg: &str) -> Result<Vec<Obligation>, FlagError> {
        let mut q = self.conn.prepare(&format!(
            "SELECT json_object('id', id, 'requester', requester, 'executor', executor,
                'instruction', instruction, 'author', json(author), 'state', state, 'epoch', epoch)
             FROM obligations WHERE {condition} ORDER BY created_at, rowid"
        ))?;
        let rows = q.query_map(params![arg], |r| r.get::<_, String>(0))?;
        rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
    }

    /// Every event of the obligations a conversation asked or executes
    /// (observation, and R3's comparison).
    pub fn obligation_events(
        &self,
        key: &ConversationKey,
    ) -> Result<Vec<ObligationEvent>, FlagError> {
        Ok(self
            .events_where("1")?
            .into_iter()
            .filter(|e| &e.obligation.requester == key || &e.obligation.executor == key)
            .collect())
    }

    fn events_where(&self, condition: &str) -> Result<Vec<ObligationEvent>, FlagError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT json_object('v', 1, 'event_id', e.event_id, 'kind', e.kind, 'body', json(e.body),
                'emitted_by', e.emitted_by, 'receipt', e.receipt, 'delivered_by', e.delivered_by,
                'obligation', json_object('id', o.id, 'requester', o.requester, 'executor', o.executor,
                    'instruction', o.instruction, 'author', json(o.author), 'state', o.state,
                    'epoch', o.epoch))
             FROM obligation_events e JOIN obligations o ON o.id = e.obligation
             WHERE {condition} ORDER BY e.emitted_at, e.rowid"
        ))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.iter()
            .map(|s| serde_json::from_str(s).map_err(FlagError::from))
            .collect()
    }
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
    for id in &ids {
        tx.execute(
            "UPDATE withdrawal_intents SET resolved_at = ?2 WHERE obligation = ?1 AND resolved_at IS NULL",
            params![id, i(now)],
        )?;
    }
    Ok(ids)
}
