//! `tell_human` (contract 1.14, #1823 P10): the internal reaction to what
//! attention found tells the conversation's human, on its home surface.
//!
//! Attention answers internally (`answer: internal`): its turn's answer goes
//! nowhere a human reads. When the reaction decides the human must know, it
//! calls `tell_human` with the text and a key. The call is:
//!
//! - **Scoped.** Only the turn that runs, naming itself, and only when it
//!   carries an attention original. A call from outside a turn, from a goal
//!   continuation, from a turn of the human's own messages or from an
//!   arbiter is out of scope. It reaches only this conversation's home: the
//!   surface the human last wrote from (DaimonApp's when that was the app),
//!   else the conversation's own surface. Never another conversation.
//! - **Deduplicated.** One notice per (conversation, key): asked again, in
//!   this turn or any later one, the reply names the first and nothing is
//!   reserved or charged.
//! - **Reserved before it is sent, with receipts.** The call's own commit
//!   writes a pending notice delivery. The surface's writer marks it
//!   `sending` before it posts, records the surface's receipt, and leaves an
//!   unanswered post `uncertain`: never posted again, settled by a late
//!   receipt under the same delivery id or by the human.
//! - **Bounded.** Text and key in size; at most [`PER_TURN`] notices a turn
//!   and [`PER_HOUR`] an hour per conversation. A spent bound refuses with
//!   `too_many` and reserves nothing.
//!
//! The Matrix echo the old engine made of a heartbeat reply is a separate
//! obligation (the `matrix_inbox` reply, P4); a notice is never echoed.

use crate::contract::{ControllerRefusal, ControllerReply};
use crate::events::EventKind;
use crate::ids::{DeliveryId, TurnId};
use crate::model::{
    Audience, Author, Conversation, Delivery, DeliveryKind, DeliveryState, ReturnAddress, Surface,
    Tell, Turn,
};

use super::Core;

/// The longest notice, in characters: what one Telegram message carries,
/// with room for the surface's own framing.
pub const MAX_TELL_TEXT: usize = 3500;
/// The longest key, in bytes.
pub const MAX_TELL_KEY: usize = 256;
/// Notices one turn may tell.
pub const PER_TURN: usize = 3;
/// Notices one conversation may tell in a rolling hour.
pub const PER_HOUR: usize = 12;
const HOUR_MS: u64 = 3_600_000;

/// The module whose originals give a turn the right to tell.
const ATTENTION: &str = "attention";

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= MAX_TELL_TEXT
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

fn valid_key(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= MAX_TELL_KEY && !key.chars().any(char::is_control)
}

impl Core {
    /// Whether the turn carries an original of the attention module.
    fn carries_attention(&self, turn: &Turn) -> bool {
        turn.originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .any(|o| matches!(&o.author, Author::Module { name } if name == ATTENTION))
    }

    /// Where a conversation's notice to its human goes: the surface the
    /// human last wrote from, else its own surface under its own key. None
    /// when it has no human surface.
    fn tell_address(&self, conv: &Conversation) -> Option<ReturnAddress> {
        self.home_address(&conv.id)
            .or_else(|| {
                conv.home_surface.map(|surface| ReturnAddress {
                    surface,
                    conversation: conv.id.0.clone(),
                    message: None,
                })
            })
            .filter(|a| a.surface != Surface::Internal)
    }

    /// The notice already told under this key in this conversation.
    fn told_under(&self, conv: &Conversation, key: &str) -> Option<DeliveryId> {
        self.state
            .deliveries
            .values()
            .find(|d| {
                d.conversation.as_ref() == Some(&conv.id)
                    && d.tell.as_ref().is_some_and(|t| t.key == key)
            })
            .map(|d| d.id.clone())
    }

    /// A `tell_human` call of the turn `named` (the live turn, when the call
    /// names it).
    pub(crate) fn tell_human(
        &mut self,
        conv: &Conversation,
        named: Option<&Turn>,
        text: String,
        key: String,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let ok = |told: DeliveryId| ControllerReply::Ok {
            goal: None,
            consultation: None,
            topic: None,
            told: Some(told),
        };
        let Some(turn) = named.filter(|t| self.carries_attention(t)) else {
            return refused(ControllerRefusal::OutOfScope);
        };
        if !valid_text(&text) || !valid_key(&key) {
            return refused(ControllerRefusal::InvalidArguments);
        }
        // Asked again: the first, whatever happened to it since. Checked
        // before the bounds, so a repeat is never refused for them.
        if let Some(first) = self.told_under(conv, &key) {
            return ok(first);
        }
        let Some(address) = self.tell_address(conv) else {
            return refused(ControllerRefusal::Unreachable);
        };
        let since = self.now.0.saturating_sub(HOUR_MS);
        let (this_turn, this_hour) = self
            .state
            .deliveries
            .values()
            .filter(|d| d.conversation.as_ref() == Some(&conv.id))
            .filter_map(|d| d.tell.as_ref().map(|t| (t, d.created_at)))
            .fold((0, 0), |(t, h), (tell, at)| {
                (
                    t + usize::from(tell.turn == turn.id),
                    h + usize::from(at.0 > since),
                )
            });
        if this_turn >= PER_TURN || this_hour >= PER_HOUR {
            return refused(ControllerRefusal::TooMany);
        }
        let id = self.reserve_tell(conv, &turn.id, address, text, key);
        ok(id)
    }

    fn reserve_tell(
        &mut self,
        conv: &Conversation,
        turn: &TurnId,
        address: ReturnAddress,
        text: String,
        key: String,
    ) -> DeliveryId {
        let id = DeliveryId::new(self.next_id("d"));
        self.put_delivery(Delivery {
            id: id.clone(),
            conversation: Some(conv.id.clone()),
            turn: None,
            covers: Vec::new(),
            destination: address,
            audience: Audience::Everyone,
            part: 0,
            parts: 1,
            kind: DeliveryKind::Notice,
            text,
            file: None,
            state: DeliveryState::Pending,
            created_at: self.now,
            late: None,
            said: None,
            tell: Some(Tell {
                key,
                turn: turn.clone(),
            }),
        });
        self.emit(EventKind::Delivery {
            delivery: id.clone(),
            state: "pending".into(),
        });
        id
    }
}
