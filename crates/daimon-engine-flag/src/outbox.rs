//! What the conversations of the new engine say through a client of the
//! Gateway (#1787, step 3): the owing half of the client contract.
//!
//! The entry of a conversation puts an item here and reads its result here.
//! The client takes it with `delivery.next` and answers `delivery.receipt`.
//! An item says what is shown and never how a client shows it.
//!
//! An item is **owed** when it creates something a person sees once: it stays
//! until the client says what became of it, and one whose client ended with it
//! in hand is uncertain, never given again by itself. Any other one is the
//! state of something that exists: only the latest of its slot is worth
//! showing, it is never uncertain, and showing it again changes nothing. One
//! that also expires ("working now") is forgotten as it is given.
//!
//! It is a table of its own, beside `gateway_answers`: a Gateway of an earlier
//! release shows in the app every row of that one, whoever it is for.

use std::collections::BTreeSet;

use daimon_client::delivery::{Failed, Outcome};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store::{i, u};
use crate::{ConversationKey, FlagError, FlagStore};

pub(crate) const OUTBOX: &str = "CREATE TABLE IF NOT EXISTS outbox(
    seq INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL, id TEXT NOT NULL,
    client TEXT NOT NULL, kind TEXT NOT NULL, place TEXT NOT NULL, slot TEXT, document TEXT,
    digest TEXT NOT NULL, at INTEGER NOT NULL, expires_at INTEGER, state TEXT NOT NULL,
    holder TEXT, result TEXT, settled_at INTEGER, UNIQUE(conversation, id));
    CREATE INDEX IF NOT EXISTS outbox_open ON outbox(client, state, seq);
    CREATE TABLE IF NOT EXISTS outbox_clients(client TEXT PRIMARY KEY, holder TEXT NOT NULL,
    kinds TEXT NOT NULL, at INTEGER NOT NULL)";

/// How long the result of an owed item is kept, and of one that was not.
const OWED_KEPT_MS: u64 = 30 * 24 * 3_600_000;
const LATEST_KEPT_MS: u64 = 3_600_000;

/// How long a run that ended without a word is waited for, once another has its
/// place: its goodbye may still be on its way, and says what never reached it.
const GOODBYE_MS: u64 = 10_000;

/// What an earlier run has, when its goodbye is waited for no more. A clock
/// that went back waits for nothing.
const LEFT: &str = "client = ?1 AND state = 'taken' AND holder <> ?2 AND EXISTS(
    SELECT 1 FROM outbox_clients c WHERE c.client = ?1 AND c.holder = ?2
      AND (c.at <= ?3 - ?4 OR c.at > ?3))";

/// What a run was given and does not have: its answer was lost on the way.
const LOST: &str = "client = ?1 AND holder = ?2 AND state = 'taken' AND NOT EXISTS(
    SELECT 1 FROM json_each(?3) h WHERE json_extract(h.value, '$[0]') = outbox.conversation
      AND json_extract(h.value, '$[1]') = outbox.id)";

/// One thing a conversation says through a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutItem {
    /// The conversation that says it.
    pub conversation: ConversationKey,
    /// Its id within the conversation: the one identity on both sides.
    pub id: String,
    /// The client it is for (`telegram`).
    pub client: String,
    /// What it is (`message`, `file`, `live`, …).
    pub kind: String,
    /// Where in the client.
    pub place: String,
    /// What it is the latest of. `None`: it is owed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// When it is not worth showing any more, if it was not taken (ms). Never
    /// for an owed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// What it says.
    pub document: Value,
}

/// Where an item is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutState {
    /// No client took it yet.
    Waiting,
    /// A client has it in hand.
    Taken,
    /// What became of it.
    Settled(Outcome),
}

fn digest(item: &OutItem) -> Result<String, FlagError> {
    let whole = (
        (&item.client, &item.kind, &item.place),
        &item.slot,
        &item.document,
    );
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&whole)?)))
}

/// What was given to a run and is not in its hand waits again.
fn give_back(
    conn: &rusqlite::Connection,
    client: &str,
    holder: &str,
    in_hand: &[(ConversationKey, String)],
) -> Result<(), FlagError> {
    let in_hand = serde_json::to_string(in_hand)?;
    // Asked with each item, and almost never so: only a read then.
    let lost: bool = conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM outbox WHERE {LOST})"),
        [client, holder, &in_hand],
        |r| r.get(0),
    )?;
    if lost {
        conn.execute(
            &format!("UPDATE outbox SET state = 'waiting', holder = NULL WHERE {LOST}"),
            [client, holder, &in_hand],
        )?;
    }
    Ok(())
}

/// What an earlier run of the client still has is nobody's now: it may be
/// shown, and nobody will say.
fn settle(
    conn: &rusqlite::Connection,
    client: &str,
    holder: &str,
    now: u64,
) -> Result<(), FlagError> {
    let lost = Outcome::Uncertain {
        reason: "the client ended before it said".into(),
    };
    conn.execute(
        "UPDATE outbox SET state = 'settled', result = ?3, settled_at = ?4, document = NULL
         WHERE client = ?1 AND state = 'taken' AND holder <> ?2",
        params![client, holder, serde_json::to_string(&lost)?, i(now)],
    )?;
    Ok(())
}

impl FlagStore {
    /// A client says who it is and what it shows, as it starts. Items another
    /// run of it had in hand are nobody's now: an owed one is uncertain, any
    /// other one is gone. Where that run said no goodbye, it is waited for a
    /// moment: one of them may never have reached it ([`Self::next_out`]).
    pub fn out_client(
        &mut self,
        client: &str,
        holder: &str,
        kinds: &[&str],
        now: u64,
    ) -> Result<(), FlagError> {
        let tx = self.tx()?;
        let before: Option<String> = tx
            .query_row(
                "SELECT holder FROM outbox_clients WHERE client = ?1",
                [client],
                |r| r.get(0),
            )
            .optional()?;
        tx.execute(
            "DELETE FROM outbox WHERE client = ?1 AND state = 'taken' AND holder <> ?2
             AND slot IS NOT NULL",
            [client, holder],
        )?;
        // The one before said goodbye: what it kept is known.
        if before.is_some_and(|b| b.is_empty()) {
            settle(&tx, client, holder, now)?;
        }
        tx.execute(
            "INSERT INTO outbox_clients(client, holder, kinds, at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(client) DO UPDATE SET
               kinds = excluded.kinds,
               at = CASE holder WHEN excluded.holder THEN at ELSE excluded.at END,
               holder = excluded.holder",
            params![client, holder, serde_json::to_string(kinds)?, i(now)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A run of a client takes no more, and says what it still has in hand:
    /// anything else it was given never reached it. A question of that run that
    /// is still being answered is given nothing after this.
    pub fn out_close(
        &mut self,
        client: &str,
        holder: &str,
        in_hand: &[(ConversationKey, String)],
    ) -> Result<(), FlagError> {
        let tx = self.tx()?;
        tx.execute(
            "UPDATE outbox_clients SET holder = '' WHERE client = ?1 AND holder = ?2",
            [client, holder],
        )?;
        give_back(&tx, client, holder, in_hand)?;
        tx.commit()?;
        Ok(())
    }

    /// An item that a run was given and that could not be handed to it.
    pub fn out_not_handed(
        &mut self,
        client: &str,
        holder: &str,
        (conversation, id): (&ConversationKey, &str),
    ) -> Result<(), FlagError> {
        self.conn.execute(
            "UPDATE outbox SET state = 'waiting', holder = NULL WHERE client = ?1 AND holder = ?2
               AND conversation = ?3 AND id = ?4 AND state = 'taken'",
            [client, holder, conversation.as_str(), id],
        )?;
        Ok(())
    }

    /// What a client shows; `None`: it never said who it is.
    pub fn out_kinds(&self, client: &str) -> Result<Option<BTreeSet<String>>, FlagError> {
        let kinds: Option<String> = self
            .conn
            .query_row(
                "SELECT kinds FROM outbox_clients WHERE client = ?1",
                [client],
                |r| r.get(0),
            )
            .optional()?;
        Ok(kinds.map(|k| serde_json::from_str(&k)).transpose()?)
    }

    /// Puts an item for its client. The same one again changes nothing, unless
    /// the client could not show it then: it waits again. One that ends by
    /// itself and still waits lasts until the new end. Other content
    /// under the same id is refused. One that is the latest of its slot takes
    /// the place of those of the slot that no client took.
    pub fn put_out(&mut self, item: &OutItem, now: u64) -> Result<(), FlagError> {
        let digest = digest(item)?;
        let tx = self.tx()?;
        let known: Option<(String, Option<String>, bool)> = tx
            .query_row(
                "SELECT digest, result, state = 'waiting' AND expires_at IS NOT NULL
                 FROM outbox WHERE conversation = ?1 AND id = ?2",
                [item.conversation.as_str(), &item.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((kept, result, lasts)) = known {
            if kept != digest {
                return Err(FlagError::DeliveryConflict(
                    item.conversation.clone(),
                    item.id.clone(),
                ));
            }
            let result: Option<Outcome> = result.map(|r| serde_json::from_str(&r)).transpose()?;
            let later = |r| {
                matches!(
                    r,
                    Outcome::Failed {
                        failure: Failed::Later,
                        ..
                    }
                )
            };
            // one that ends by itself, said again, lasts until the new end
            if !lasts && !result.is_some_and(later) {
                return Ok(());
            }
            tx.execute(
                "DELETE FROM outbox WHERE conversation = ?1 AND id = ?2",
                [item.conversation.as_str(), &item.id],
            )?;
        }
        if let Some(slot) = &item.slot {
            tx.execute(
                "DELETE FROM outbox WHERE conversation = ?1 AND client = ?2 AND slot = ?3
                 AND state = 'waiting'",
                [item.conversation.as_str(), &item.client, slot],
            )?;
        }
        tx.execute(
            "INSERT INTO outbox(conversation, id, client, kind, place, slot, document, digest,
               at, expires_at, state)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'waiting')",
            params![
                item.conversation.as_str(),
                item.id,
                item.client,
                item.kind,
                item.place,
                item.slot,
                serde_json::to_string(&item.document)?,
                digest,
                i(now),
                item.slot.as_ref().and(item.expires_at).map(i),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Whether this run is the latest of its client: another one takes nothing.
    pub fn out_holds(&self, client: &str, holder: &str) -> Result<bool, FlagError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM outbox_clients WHERE client = ?1 AND holder = ?2)",
            [client, holder],
            |r| r.get(0),
        )?)
    }

    /// Gives the client its next item and records that it has it, in one
    /// write: what it returns is in hand from then on. One at a time for each
    /// conversation, in the order they were put; one conversation never waits
    /// for another. Nothing for a run that is not the latest of its client.
    ///
    /// `in_hand`: all that this run has and has not answered for, by
    /// conversation and id. One given to it that is not there never reached
    /// it, so nothing was done with it, and it waits again. A run asks one at
    /// a time.
    pub fn next_out(
        &mut self,
        client: &str,
        holder: &str,
        in_hand: &[(ConversationKey, String)],
        now: u64,
    ) -> Result<Option<OutItem>, FlagError> {
        give_back(&self.conn, client, holder, in_hand)?;
        let left: bool = self.conn.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM outbox WHERE {LEFT})"),
            params![client, holder, i(now), i(GOODBYE_MS)],
            |r| r.get(0),
        )?;
        if left {
            settle(&self.conn, client, holder, now)?;
        }
        // Asked often and almost always empty: only a read then.
        let waits = |conn: &rusqlite::Connection| {
            conn.query_row(
                "SELECT o.seq FROM outbox o JOIN outbox_clients c ON c.client = o.client
                 WHERE o.client = ?1 AND c.holder = ?2 AND o.state = 'waiting'
                   AND (o.expires_at IS NULL OR o.expires_at > ?3)
                   AND EXISTS(SELECT 1 FROM json_each(c.kinds) k WHERE k.value = o.kind)
                   AND NOT EXISTS(SELECT 1 FROM outbox t WHERE t.client = o.client
                     AND t.conversation = o.conversation AND t.state = 'taken')
                 ORDER BY o.seq LIMIT 1",
                params![client, holder, i(now)],
                |r| r.get::<_, i64>(0),
            )
            .optional()
        };
        if waits(&self.conn)?.is_none() {
            return Ok(None);
        }
        let tx = self.tx()?;
        let Some(seq) = waits(&tx)? else {
            return Ok(None);
        };
        let (item, document) = tx.query_row(
            "SELECT conversation, id, client, kind, place, slot, expires_at, document
             FROM outbox WHERE seq = ?1",
            [seq],
            |r| {
                let item = OutItem {
                    conversation: ConversationKey::new(r.get::<_, String>(0)?),
                    id: r.get(1)?,
                    client: r.get(2)?,
                    kind: r.get(3)?,
                    place: r.get(4)?,
                    slot: r.get(5)?,
                    expires_at: r.get::<_, Option<i64>>(6)?.map(u),
                    document: Value::Null,
                };
                Ok((item, r.get::<_, String>(7)?))
            },
        )?;
        let document = serde_json::from_str(&document)?;
        if item.expires_at.is_some() {
            tx.execute("DELETE FROM outbox WHERE seq = ?1", [seq])?;
        } else {
            tx.execute(
                "UPDATE outbox SET state = 'taken', holder = ?2 WHERE seq = ?1",
                params![seq, holder],
            )?;
        }
        tx.commit()?;
        Ok(Some(OutItem { document, ..item }))
    }

    /// The client says what became of an item it has in hand, written once;
    /// what it said lets go of the content. False, and nothing changes, when
    /// that run does not have it: its word came after it was given up.
    pub fn out_receipt(
        &mut self,
        client: &str,
        holder: &str,
        (conversation, id): (&ConversationKey, &str),
        result: &Outcome,
        now: u64,
    ) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        let written = tx.execute(
            "UPDATE outbox SET state = 'settled', result = ?5, settled_at = ?6, document = NULL
             WHERE client = ?1 AND holder = ?2 AND conversation = ?3 AND id = ?4
               AND state = 'taken'",
            params![
                client,
                holder,
                conversation.as_str(),
                id,
                serde_json::to_string(result)?,
                i(now)
            ],
        )?;
        tx.execute(
            "DELETE FROM outbox WHERE (state = 'settled' AND settled_at < ?1)
               OR (slot IS NOT NULL AND ((state = 'settled' AND settled_at < ?2)
                 OR (state = 'waiting' AND expires_at <= ?3)))",
            params![
                i(now.saturating_sub(OWED_KEPT_MS)),
                i(now.saturating_sub(LATEST_KEPT_MS)),
                i(now)
            ],
        )?;
        tx.commit()?;
        Ok(written == 1)
    }

    /// Takes an item back while no client has it, for whoever put it (a Stop).
    /// False: it was given, so it is shown or will be known.
    pub fn take_out_back(
        &mut self,
        conversation: &ConversationKey,
        id: &str,
    ) -> Result<bool, FlagError> {
        Ok(self.conn.execute(
            "DELETE FROM outbox WHERE conversation = ?1 AND id = ?2 AND state = 'waiting'",
            [conversation.as_str(), id],
        )? == 1)
    }

    /// Whoever put an item tries it no more: this is what became of it, and
    /// the reason is kept as any other result. False: a client has it.
    pub fn out_given_up(
        &mut self,
        conversation: &ConversationKey,
        id: &str,
        reason: &str,
        now: u64,
    ) -> Result<bool, FlagError> {
        let result = Outcome::Failed {
            failure: Failed::Refused,
            reason: reason.into(),
            retry_after_ms: None,
        };
        let tx = self.tx()?;
        tx.execute(
            "UPDATE outbox SET state = 'settled', result = ?3, settled_at = ?4, document = NULL
             WHERE conversation = ?1 AND id = ?2 AND state <> 'taken'",
            params![
                conversation.as_str(),
                id,
                serde_json::to_string(&result)?,
                i(now)
            ],
        )?;
        let taken = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM outbox WHERE conversation = ?1 AND id = ?2
               AND state = 'taken')",
            [conversation.as_str(), id],
            |r| r.get::<_, bool>(0),
        )?;
        tx.commit()?;
        Ok(!taken)
    }

    /// Where an item is. `None`: it was never put, or it was not owed and a
    /// newer one took its place.
    pub fn out_state(
        &self,
        conversation: &ConversationKey,
        id: &str,
    ) -> Result<Option<OutState>, FlagError> {
        let kept: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT state, result FROM outbox WHERE conversation = ?1 AND id = ?2",
                [conversation.as_str(), id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((state, result)) = kept else {
            return Ok(None);
        };
        Ok(Some(match (state.as_str(), result) {
            ("settled", Some(result)) => OutState::Settled(serde_json::from_str(&result)?),
            ("taken", _) => OutState::Taken,
            _ => OutState::Waiting,
        }))
    }

    /// Whether the client shows this for the conversation, by its own name.
    pub fn out_shown(
        &self,
        client: &str,
        conversation: &ConversationKey,
        receipt: &str,
    ) -> Result<bool, FlagError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM outbox WHERE conversation = ?1 AND client = ?2
               AND slot IS NULL AND state = 'settled'
               AND json_extract(result, '$.receipt') = ?3)",
            [conversation.as_str(), client, receipt],
            |r| r.get(0),
        )?)
    }

    /// Since when the client leaves an owed item it shows without taking it:
    /// behind one of the same conversation in hand it only waits its turn.
    pub fn out_untaken_since(&self, client: &str) -> Result<Option<u64>, FlagError> {
        let at: Option<i64> = self.conn.query_row(
            "SELECT MIN(o.at) FROM outbox o WHERE o.client = ?1 AND o.state = 'waiting'
               AND o.slot IS NULL AND NOT EXISTS(SELECT 1 FROM outbox t
                 WHERE t.client = o.client AND t.conversation = o.conversation
                   AND t.state = 'taken')",
            [client],
            |r| r.get(0),
        )?;
        Ok(at.map(u))
    }
}
