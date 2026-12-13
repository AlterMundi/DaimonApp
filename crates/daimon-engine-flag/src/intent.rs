//! Withdrawal intents (review crosscheck item 6): a stop, or an R3 import,
//! withdraws obligations in this store and changes a conversation's state
//! in another store. The two commits cannot be one, so the intent is
//! written here first, with its id and epoch; while it is open no event of
//! an obligation it covers is delivered (admission stays closed), and each
//! side is completed idempotently on the next attempt or after a restart.
//! An intent for one obligation is resolved by that obligation's withdrawal;
//! one for every obligation of a requester (a stop) is resolved once the
//! requester's own store has the stop ([`FlagStore::resolve_withdrawal`]).

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::i;
use crate::{ConversationKey, FlagError, FlagStore};

/// The table, created with the store.
pub(crate) const INTENTS: &str =
    "CREATE TABLE IF NOT EXISTS withdrawal_intents(id TEXT PRIMARY KEY,
    requester TEXT NOT NULL, obligation TEXT, epoch INTEGER NOT NULL, handover TEXT,
    created_at INTEGER NOT NULL, resolved_at INTEGER)";

/// One intent to withdraw obligations of a requester.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithdrawalIntent {
    /// Its stable id (the stop's or the import's).
    pub id: String,
    /// The requester whose obligations it withdraws.
    pub requester: ConversationKey,
    /// One obligation, or every open one of the requester (a stop).
    pub obligation: Option<String>,
    /// When it was decided (milliseconds).
    pub epoch: u64,
    /// The handover it belongs to (an R3 import): it closes admission only
    /// while that handover is in progress.
    pub handover: Option<String>,
}

/// True when an open intent covers the obligation, whatever its state (a
/// withdrawal written, the stop not settled): its events wait.
pub(crate) fn closes(conn: &Connection, obligation: &str) -> Result<bool, FlagError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM obligations o JOIN withdrawal_intents w ON w.requester = o.requester
           WHERE o.id = ?1 AND w.resolved_at IS NULL
           AND (w.obligation IS NULL OR w.obligation = o.id)
           AND (w.handover IS NULL OR EXISTS(SELECT 1 FROM handovers h WHERE h.id = w.handover)))",
        params![obligation],
        |r| r.get(0),
    )?)
}

/// True while a stop of the conversation (an intent for all its
/// obligations) is unresolved: the owner may not change.
pub(crate) fn stop_open(conn: &Connection, key: &ConversationKey) -> Result<bool, FlagError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM withdrawal_intents WHERE requester = ?1
           AND obligation IS NULL AND resolved_at IS NULL)",
        params![key.as_str()],
        |r| r.get(0),
    )?)
}

impl FlagStore {
    /// Records an intent (idempotent by id; the same id for another
    /// requester or obligation is a visible conflict).
    pub fn intend_withdrawal(&mut self, w: &WithdrawalIntent, now: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        let known: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT requester, obligation FROM withdrawal_intents WHERE id = ?1",
                params![w.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match known {
            Some(k) if k != (w.requester.0.clone(), w.obligation.clone()) => {
                return Err(FlagError::ObligationConflict(w.id.clone()));
            }
            Some(_) => {}
            None => {
                tx.execute(
                    "INSERT INTO withdrawal_intents(id, requester, obligation, epoch, handover, created_at)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                    params![w.id, w.requester.as_str(), w.obligation, i(w.epoch), w.handover, i(now)],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The ledger's side of an intent, in one transaction: its open
    /// obligations are withdrawn (each once; the ids withdrawn now are
    /// returned). An intent for one obligation is resolved with it.
    pub fn withdraw_intended(&mut self, id: &str, now: u64) -> Result<Vec<String>, FlagError> {
        let tx = self.tx()?;
        let w: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT requester, obligation FROM withdrawal_intents WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((requester, only)) = w else {
            return Err(FlagError::ObligationConflict(id.into()));
        };
        let ids = crate::obligation::withdraw_in(&tx, &requester, only.as_deref(), now)?;
        if only.is_some() {
            resolve_in(&tx, id, now)?;
        }
        tx.commit()?;
        Ok(ids)
    }

    /// The other store has the intent's effect too: it no longer closes
    /// admission (idempotent).
    pub fn resolve_withdrawal(&mut self, id: &str, now: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        resolve_in(&tx, id, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Open intents, of one requester or all (oldest first).
    pub fn open_withdrawals(
        &self,
        requester: Option<&ConversationKey>,
    ) -> Result<Vec<WithdrawalIntent>, FlagError> {
        let mut q = self.conn.prepare(
            "SELECT id, requester, obligation, epoch, handover FROM withdrawal_intents
             WHERE resolved_at IS NULL AND (?1 IS NULL OR requester = ?1) ORDER BY created_at, rowid",
        )?;
        let rows = q.query_map(params![requester.map(ConversationKey::as_str)], |r| {
            Ok(WithdrawalIntent {
                id: r.get(0)?,
                requester: ConversationKey::new(r.get::<_, String>(1)?),
                obligation: r.get(2)?,
                epoch: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                handover: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

pub(crate) fn resolve_in(conn: &Connection, id: &str, now: u64) -> Result<(), FlagError> {
    conn.execute(
        "UPDATE withdrawal_intents SET resolved_at = ?2 WHERE id = ?1 AND resolved_at IS NULL",
        params![id, i(now)],
    )?;
    Ok(())
}
