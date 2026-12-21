//! Producer holds (#1823 P3): the machine-checkable record that an engine's
//! attention producer for a conversation is held, published in the store
//! both engines share, so the other engine's producer can verify it before
//! it starts, never on an operator's word.
//!
//! - The holding engine publishes its hold with a generation (strictly
//!   increasing per conversation and producer) and the source binding it
//!   holds (`publish_hold`; the old engine from P6b, the CLI meanwhile).
//! - The other engine *takes* it ([`FlagStore::take_hold`]) in one
//!   transaction that checks every condition at once: the hold is published
//!   and not released, at the generation and binding expected; the taker
//!   owns the conversation at exactly its owner revision, with no handover
//!   in progress; and the held producer holds no admission on it (nothing
//!   of it is in flight: held *and drained*).
//! - While taken, the hold cannot be released: the held producer cannot
//!   resume while the taker's attention is active. The taker gives it back
//!   ([`FlagStore::give_back_hold`]), or loses it when the conversation moves
//!   away from it (its owner revision changed), after which a release is
//!   accepted.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::{handover_of, i, owner_in, u};
use crate::{ConversationKey, Engine, FlagError, FlagStore};

/// The table, created with the store.
pub(crate) const PRODUCER_HOLDS: &str = "CREATE TABLE IF NOT EXISTS producer_holds(
    conversation TEXT NOT NULL, producer TEXT NOT NULL, generation INTEGER NOT NULL,
    binding TEXT NOT NULL, held_at INTEGER NOT NULL, released_at INTEGER,
    taken_by TEXT, taken_revision INTEGER, taken_at INTEGER,
    PRIMARY KEY(conversation, producer))";

/// One producer's hold on a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProducerHold {
    /// The conversation.
    pub conversation: ConversationKey,
    /// The engine whose producer is held.
    pub producer: Engine,
    /// Its generation: a later hold has a greater one.
    pub generation: u64,
    /// The source binding it holds (what the producer reads and answers).
    pub binding: String,
    /// When it was published (milliseconds).
    pub held_at: u64,
    /// When it was released, if it was.
    pub released_at: Option<u64>,
    /// The engine that took it, and at which owner revision.
    pub taken: Option<(Engine, u64)>,
    /// When it was taken.
    pub taken_at: Option<u64>,
}

impl ProducerHold {
    /// Whether it is published and not released.
    pub fn held(&self) -> bool {
        self.released_at.is_none()
    }
}

/// Why a take was refused: each condition of the proof, named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "refused")]
pub enum TakeRefusal {
    /// No hold of the producer is published.
    NotHeld,
    /// It was released.
    Released,
    /// Another generation is published.
    Generation {
        /// The one published.
        published: u64,
    },
    /// Another binding is held.
    Binding {
        /// The one published.
        published: String,
    },
    /// The taker does not own the conversation at the revision it named.
    NotOwner,
    /// A handover of the conversation is in progress.
    HandoverInProgress,
    /// The held producer still has work in flight on it.
    Draining {
        /// Its admissions now.
        admissions: u64,
    },
    /// Another engine took it.
    TakenByOther,
}

impl std::fmt::Display for TakeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotHeld => write!(f, "no hold of the producer is published"),
            Self::Released => write!(f, "the producer's hold was released"),
            Self::Generation { published } => {
                write!(f, "the hold published is generation {published}")
            }
            Self::Binding { published } => write!(f, "the hold published binds {published}"),
            Self::NotOwner => write!(
                f,
                "the taker does not own the conversation at that revision"
            ),
            Self::HandoverInProgress => write!(f, "a handover is in progress"),
            Self::Draining { admissions } => {
                write!(
                    f,
                    "the held producer has {admissions} admission(s) in flight"
                )
            }
            Self::TakenByOther => write!(f, "another engine took the hold"),
        }
    }
}

fn read(
    conn: &rusqlite::Connection,
    key: &ConversationKey,
    producer: Engine,
) -> Result<Option<ProducerHold>, FlagError> {
    type Row = (
        i64,
        String,
        i64,
        Option<i64>,
        Option<String>,
        Option<i64>,
        Option<i64>,
    );
    let row: Option<Row> = conn
        .query_row(
            "SELECT generation, binding, held_at, released_at, taken_by, taken_revision, taken_at
             FROM producer_holds WHERE conversation = ?1 AND producer = ?2",
            params![key.as_str(), producer.as_str()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((generation, binding, held_at, released_at, taken_by, taken_revision, taken_at)) = row
    else {
        return Ok(None);
    };
    let taken = match (taken_by, taken_revision) {
        (Some(e), Some(r)) => Some((crate::named(&e)?, u(r))),
        _ => None,
    };
    Ok(Some(ProducerHold {
        conversation: key.clone(),
        producer,
        generation: u(generation),
        binding,
        held_at: u(held_at),
        released_at: released_at.map(u),
        taken,
        taken_at: taken_at.map(u),
    }))
}

/// Whether the producer's hold on the conversation is published and not
/// released: from its publication through its release the held producer
/// gets no new bridge reservation there (review #1857 §4), so nothing of it
/// starts after the drain the take proved.
pub(crate) fn held_in(
    conn: &rusqlite::Connection,
    key: &ConversationKey,
    producer: Engine,
) -> Result<bool, FlagError> {
    Ok(read(conn, key, producer)?.is_some_and(|h| h.held()))
}

/// Whether a taken hold still binds: its taker owns the conversation at
/// the revision it took it at.
fn binds(conn: &rusqlite::Connection, hold: &ProducerHold) -> Result<bool, FlagError> {
    let Some((engine, revision)) = hold.taken else {
        return Ok(false);
    };
    let owner = owner_in(conn, &hold.conversation)?;
    Ok(owner.engine == engine && owner.revision == revision)
}

impl FlagStore {
    /// The producer's hold on the conversation, if one was ever published.
    pub fn hold(
        &self,
        key: &ConversationKey,
        producer: Engine,
    ) -> Result<Option<ProducerHold>, FlagError> {
        read(&self.conn, key, producer)
    }

    /// Publishes the producer's hold: a generation greater than any
    /// published before for the conversation and producer (otherwise
    /// `Conflict`, nothing written). A new hold is not taken.
    pub fn publish_hold(
        &mut self,
        key: &ConversationKey,
        producer: Engine,
        generation: u64,
        binding: &str,
        now: u64,
    ) -> Result<ProducerHold, FlagError> {
        let tx = self.tx()?;
        if let Some(h) = read(&tx, key, producer)?
            && (h.generation >= generation || (h.taken.is_some() && binds(&tx, &h)?))
        {
            return Err(FlagError::Conflict(key.clone()));
        }
        tx.execute(
            "INSERT INTO producer_holds(conversation, producer, generation, binding, held_at)
             VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(conversation, producer) DO UPDATE SET generation = excluded.generation,
               binding = excluded.binding, held_at = excluded.held_at, released_at = NULL,
               taken_by = NULL, taken_revision = NULL, taken_at = NULL",
            params![
                key.as_str(),
                producer.as_str(),
                i(generation),
                binding,
                i(now)
            ],
        )?;
        let hold = read(&tx, key, producer)?.ok_or_else(|| FlagError::Conflict(key.clone()))?;
        tx.commit()?;
        Ok(hold)
    }

    /// Releases the producer's hold at `generation` (the producer resumes).
    /// Refused (`Conflict`, nothing written) while another engine holds it
    /// taken and still owns the conversation at the revision it took it at:
    /// two producers never run at once.
    pub fn release_hold(
        &mut self,
        key: &ConversationKey,
        producer: Engine,
        generation: u64,
        now: u64,
    ) -> Result<ProducerHold, FlagError> {
        let tx = self.tx()?;
        let Some(h) = read(&tx, key, producer)? else {
            return Err(FlagError::Conflict(key.clone()));
        };
        if h.generation != generation || binds(&tx, &h)? {
            return Err(FlagError::Conflict(key.clone()));
        }
        tx.execute(
            "UPDATE producer_holds SET released_at = COALESCE(released_at, ?3)
             WHERE conversation = ?1 AND producer = ?2",
            params![key.as_str(), producer.as_str(), i(now)],
        )?;
        let hold = read(&tx, key, producer)?.ok_or_else(|| FlagError::Conflict(key.clone()))?;
        tx.commit()?;
        Ok(hold)
    }

    /// Takes the producer's hold for `taker`, owner at `owner_revision`:
    /// the proof that the producer is held and drained, checked in one
    /// transaction (module docs). Taking it again at the same revision is
    /// the same take (a restart). The refusal names the first condition
    /// that failed; nothing is written then.
    pub fn take_hold(
        &mut self,
        key: &ConversationKey,
        producer: Engine,
        expected: (u64, &str),
        taker: (Engine, u64),
        now: u64,
    ) -> Result<Result<ProducerHold, TakeRefusal>, FlagError> {
        let tx = self.tx()?;
        let refusal = (|| -> Result<Option<TakeRefusal>, FlagError> {
            let Some(h) = read(&tx, key, producer)? else {
                return Ok(Some(TakeRefusal::NotHeld));
            };
            if !h.held() {
                return Ok(Some(TakeRefusal::Released));
            }
            if h.generation != expected.0 {
                return Ok(Some(TakeRefusal::Generation {
                    published: h.generation,
                }));
            }
            if h.binding != expected.1 {
                return Ok(Some(TakeRefusal::Binding {
                    published: h.binding,
                }));
            }
            let owner = owner_in(&tx, key)?;
            if taker.0 == producer || owner.engine != taker.0 || owner.revision != taker.1 {
                return Ok(Some(TakeRefusal::NotOwner));
            }
            if handover_of(&tx, key)?.is_some() {
                return Ok(Some(TakeRefusal::HandoverInProgress));
            }
            let admissions = u(tx.query_row(
                "SELECT COUNT(*) FROM admissions WHERE conversation = ?1 AND engine = ?2",
                params![key.as_str(), producer.as_str()],
                |r| r.get::<_, i64>(0),
            )?);
            if admissions > 0 {
                return Ok(Some(TakeRefusal::Draining { admissions }));
            }
            if h.taken.is_some_and(|t| t != taker) && binds(&tx, &h)? {
                return Ok(Some(TakeRefusal::TakenByOther));
            }
            Ok(None)
        })()?;
        if let Some(r) = refusal {
            return Ok(Err(r));
        }
        tx.execute(
            "UPDATE producer_holds SET taken_by = ?3, taken_revision = ?4,
               taken_at = CASE WHEN taken_by = ?3 AND taken_revision = ?4 THEN taken_at ELSE ?5 END
             WHERE conversation = ?1 AND producer = ?2",
            params![
                key.as_str(),
                producer.as_str(),
                taker.0.as_str(),
                i(taker.1),
                i(now)
            ],
        )?;
        let hold = read(&tx, key, producer)?.ok_or_else(|| FlagError::Conflict(key.clone()))?;
        tx.commit()?;
        Ok(Ok(hold))
    }

    /// The taker gives the hold back (its attention stopped): the held
    /// producer may be released again. Only the taker at its revision;
    /// otherwise `Conflict`.
    pub fn give_back_hold(
        &mut self,
        key: &ConversationKey,
        producer: Engine,
        taker: (Engine, u64),
    ) -> Result<ProducerHold, FlagError> {
        let tx = self.tx()?;
        let Some(h) = read(&tx, key, producer)? else {
            return Err(FlagError::Conflict(key.clone()));
        };
        if h.taken != Some(taker) {
            return Err(FlagError::Conflict(key.clone()));
        }
        tx.execute(
            "UPDATE producer_holds SET taken_by = NULL, taken_revision = NULL, taken_at = NULL
             WHERE conversation = ?1 AND producer = ?2",
            params![key.as_str(), producer.as_str()],
        )?;
        let hold = read(&tx, key, producer)?.ok_or_else(|| FlagError::Conflict(key.clone()))?;
        tx.commit()?;
        Ok(hold)
    }
}
