//! Whose a message is, and whom an answer speaks to.
//!
//! One place says it, by the client and the identifier together
//! ([`Core::wrote_paired`]), and it is said when it is decided: an answer
//! takes it from what it covers, a goal's step from the turn it goes on from,
//! and a notice from the message that gives it its place. It is written with
//! the delivery and nobody works it out later, when others may have written.

use super::Core;
use super::queue::admission;
use crate::ids::{ConversationId, OriginalId};
use crate::model::{Original, SpeaksTo, Turn, TurnState};

impl Core {
    /// Whom it speaks to when it answers these.
    pub(crate) fn speaks_to(&self, covers: &[OriginalId]) -> SpeaksTo {
        let mut to = None;
        for id in covers {
            match (self.state.originals.get(id)).map_or(SpeaksTo::Unknown, |o| self.whose(o)) {
                SpeaksTo::Paired => return SpeaksTo::Paired,
                SpeaksTo::Unknown => to = Some(SpeaksTo::Unknown),
                SpeaksTo::Another => to = to.or(Some(SpeaksTo::Another)),
            }
        }
        to.unwrap_or_default()
    }

    /// Whose words it brings, or whose message it returns to.
    fn whose(&self, o: &Original) -> SpeaksTo {
        if o.author.is_human() {
            return SpeaksTo::of(self.wrote_paired(o));
        }
        let Some(about) = &o.refers_to else {
            return o.speaks_to.unwrap_or_default();
        };
        match self.state.originals.get(about) {
            Some(about) if about.author.is_human() => SpeaksTo::of(self.wrote_paired(about)),
            about => about.and_then(|o| o.speaks_to).unwrap_or_default(),
        }
    }

    /// Whom a turn speaks to: whoever wrote what it took, or whom it was
    /// begun for.
    pub(crate) fn turn_speaks_to(&self, turn: &Turn) -> SpeaksTo {
        if turn.originals.is_empty() {
            return turn.speaks_to.unwrap_or_default();
        }
        let read = |o: &&OriginalId| !turn.unread.contains(o);
        let read: Vec<_> = turn.originals.iter().filter(read).cloned().collect();
        self.speaks_to(&read)
    }

    /// Whom an answer of this turn speaks to, which covers these or nothing.
    pub(super) fn answers_whom(&self, turn: &Turn, covers: &[OriginalId]) -> SpeaksTo {
        if covers.is_empty() {
            self.turn_speaks_to(turn)
        } else {
            self.speaks_to(covers)
        }
    }

    /// Whom a goal's step speaks to, as it begins: whom the turn before it
    /// did, leaving out those that no person's message is behind (what
    /// another conversation asked). Where there was none, whoever wrote last.
    pub(super) fn goes_on_for(&self, conversation: &ConversationId) -> SpeaksTo {
        let person =
            |t: &&Turn| t.originals.is_empty() || self.speaks_to(&t.originals) != SpeaksTo::Unknown;
        let before = (self.state.turns.values())
            .filter(|t| &t.conversation == conversation && t.state != TurnState::Withdrawn)
            .filter(person)
            .max_by_key(|t| (t.started_at, &t.id));
        before.map_or_else(
            || self.home_speaks_to(conversation),
            |t| self.turn_speaks_to(t),
        )
    }

    /// Whom the conversation's own words speak to: whoever wrote the message
    /// that gives them their place ([`Core::home_address`]).
    pub(crate) fn home_speaks_to(&self, conversation: &ConversationId) -> SpeaksTo {
        (self.home_original(&self.address_of(conversation)))
            .map_or(SpeaksTo::Unknown, |o| SpeaksTo::of(self.wrote_paired(o)))
    }

    /// The latest message a person wrote in a conversation, in admission
    /// order.
    pub(super) fn home_original(&self, conversation: &ConversationId) -> Option<&Original> {
        (self.state.originals.values())
            .filter(|o| &o.conversation == conversation && o.author.is_human())
            .max_by(|a, b| admission(a).cmp(&admission(b)))
    }
}
