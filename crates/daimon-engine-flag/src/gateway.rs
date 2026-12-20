//! The way back to the old Gateway (#1785): answers the new core owes on a
//! surface only the Gateway serves (DaimonApp, web and voice), and the state
//! of journal items the Gateway handed over.
//!
//! An entry of the new core cannot publish in the app: the Gateway is its
//! backend. So the entry hands each such delivery here, once, under the core's
//! own delivery id, and records its publication with this store's receipt; the
//! Gateway takes the pending ones, shows them in the app (where its audio
//! client speaks them) and records its own receipt. Both writes are idempotent
//! by the delivery id, so a crash on either side, or both, repeats nothing:
//! the entry hands the same id again (ignored), the Gateway shows the same id
//! again (its projection is keyed by it too) and receipts never change once
//! written.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::{i, u};
use crate::{ConversationKey, FlagError, FlagStore};

/// The table, created with the store (schema 3).
pub(crate) const GATEWAY_DELIVERIES: &str =
    "CREATE TABLE IF NOT EXISTS gateway_deliveries(id TEXT PRIMARY KEY, conversation TEXT NOT NULL,
    surface TEXT NOT NULL, destination TEXT NOT NULL, message TEXT, text TEXT NOT NULL,
    part INTEGER NOT NULL, parts INTEGER NOT NULL, at INTEGER NOT NULL,
    receipt TEXT, delivered_at INTEGER)";

/// One answer of a new-core conversation for a surface the Gateway serves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayDelivery {
    /// The core's delivery id: the one identity on both sides.
    pub id: String,
    /// The new-core conversation that answers.
    pub conversation: ConversationKey,
    /// The surface (`web`).
    pub surface: String,
    /// The surface's conversation key the answer is promised to (for the app,
    /// the Gateway conversation `CHAT:THREAD` where the human wrote).
    pub destination: String,
    /// The surface's original it answers (the app's input id), when known.
    pub message: Option<String>,
    /// The text.
    pub text: String,
    /// Part index, from 0.
    pub part: u32,
    /// Number of parts of this answer.
    pub parts: u32,
    /// The Gateway's receipt, once shown.
    pub receipt: Option<String>,
}

const COLUMNS: &str = "id, conversation, surface, destination, message, text, part, parts, receipt";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<GatewayDelivery> {
    Ok(GatewayDelivery {
        id: r.get(0)?,
        conversation: ConversationKey::new(r.get::<_, String>(1)?),
        surface: r.get(2)?,
        destination: r.get(3)?,
        message: r.get(4)?,
        text: r.get(5)?,
        part: u32::try_from(u(r.get(6)?)).unwrap_or(0),
        parts: u32::try_from(u(r.get(7)?)).unwrap_or(1),
        receipt: r.get(8)?,
    })
}

impl FlagStore {
    /// The entry hands one delivery to the Gateway (idempotent by id: the
    /// first content stays). Returns this store's receipt for it.
    pub fn hand_to_gateway(&mut self, d: &GatewayDelivery, now: u64) -> Result<String, FlagError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO gateway_deliveries(id, conversation, surface, destination, message,
               text, part, parts, at) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                d.id,
                d.conversation.as_str(),
                d.surface,
                d.destination,
                d.message,
                d.text,
                i64::from(d.part),
                i64::from(d.parts),
                i(now)
            ],
        )?;
        Ok(format!("gateway:{}", d.id))
    }

    /// Deliveries the Gateway has not shown yet, oldest first.
    pub fn gateway_pending(&self, limit: usize) -> Result<Vec<GatewayDelivery>, FlagError> {
        let mut q = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM gateway_deliveries WHERE receipt IS NULL ORDER BY at, rowid LIMIT ?1"
        ))?;
        let rows = q.query_map(params![i64::try_from(limit).unwrap_or(i64::MAX)], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One delivery, by id.
    pub fn gateway_delivery(&self, id: &str) -> Result<Option<GatewayDelivery>, FlagError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM gateway_deliveries WHERE id = ?1"),
                params![id],
                row,
            )
            .optional()?)
    }

    /// The Gateway showed the delivery: its receipt, written once.
    pub fn gateway_delivered(
        &mut self,
        id: &str,
        receipt: &str,
        now: u64,
    ) -> Result<(), FlagError> {
        self.conn.execute(
            "UPDATE gateway_deliveries SET receipt = ?2, delivered_at = ?3 WHERE id = ?1 AND receipt IS NULL",
            params![id, receipt, i(now)],
        )?;
        Ok(())
    }

    /// Whether the journal item of a conversation under `dedup` was applied
    /// by the engine that took it: `None` when there is no such item (never
    /// journaled, or compacted, which only happens once it was applied).
    pub fn journal_applied(
        &self,
        key: &ConversationKey,
        dedup: &str,
    ) -> Result<Option<bool>, FlagError> {
        Ok(self
            .conn
            .query_row(
                "SELECT applied FROM journal WHERE conversation = ?1 AND dedup = ?2",
                params![key.as_str(), dedup],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|a| a != 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EntryPoint, IngressKind};
    use serde_json::json;

    fn answer(id: &str, text: &str) -> GatewayDelivery {
        GatewayDelivery {
            id: id.into(),
            conversation: ConversationKey::topic(100, 8),
            surface: "web".into(),
            destination: "100:1".into(),
            message: Some("input-1".into()),
            text: text.into(),
            part: 0,
            parts: 1,
            receipt: None,
        }
    }

    #[test]
    fn a_delivery_is_handed_and_shown_once() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let receipt = s.hand_to_gateway(&answer("d-1", "hello"), 1)?;
        assert_eq!(receipt, "gateway:d-1");
        // Handed again after a crash, with whatever text: the first stays.
        s.hand_to_gateway(&answer("d-1", "other"), 2)?;
        let pending = s.gateway_pending(10)?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].text, "hello");
        s.gateway_delivered("d-1", "native:7", 3)?;
        s.gateway_delivered("d-1", "native:8", 4)?;
        assert!(s.gateway_pending(10)?.is_empty());
        let shown = s.gateway_delivery("d-1")?.map(|d| d.receipt);
        assert_eq!(
            shown,
            Some(Some("native:7".into())),
            "the first receipt stays"
        );
        Ok(())
    }

    #[test]
    fn the_applied_state_of_a_journal_item_is_read_by_its_dedup() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let k = ConversationKey::topic(100, 1);
        s.assign(&k, Engine::New, 1)?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, None);
        s.admit(
            &k,
            Engine::Old,
            EntryPoint::Heartbeat,
            IngressKind::Return,
            "heartbeat:b-1",
            &json!({"text": "batch"}),
            2,
        )?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, Some(false));
        let taken = s.claim_conversation(Engine::New, &k, 3, 10)?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, Some(false));
        s.ack(Engine::New, taken[0].seq)?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, Some(true));
        Ok(())
    }
}
