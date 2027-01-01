//! What holds a conversation, for the others that ask it (#1998): what is
//! asked of it from another entry waits in its queue, and whoever asked is
//! told why, since when and what lifts it, in the answer to its request and in
//! its own check of the commission. It is no return and opens no turn, and no
//! request lifts anything.
//!
//! Each core knows only its own ([`Core::holding`]); what another one said of
//! itself the host answers each time that it is asked ([`Core::ask_holdings`]).

use serde::{Deserialize, Serialize};

use super::Core;
use super::commission::outside_request;
use crate::contract::ControllerReply;
use crate::ids::{ConversationId, Timestamp};
use crate::model::{Consultation, short_time};

/// What holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldKind {
    /// The person's Stop.
    Stop,
    /// The loop brake.
    LoopBrake,
    /// Its automatic turns failed in a row.
    FailedTurns,
}

/// What holds a conversation now, in facts alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holding {
    /// What does.
    pub kind: HoldKind,
    /// Since when.
    pub since: Timestamp,
    /// What lifts it, as it is read elsewhere.
    pub lifts: String,
    /// Whether only a person lifts it: no event, answer or turn does.
    pub person: bool,
    /// How many requests of other conversations wait there.
    pub waiting: u64,
}

impl Holding {
    /// By what it is held and since when, in words.
    #[must_use]
    pub fn told(&self) -> String {
        let by = match self.kind {
            HoldKind::Stop => "by a Stop",
            HoldKind::LoopBrake => "by the loop brake",
            HoldKind::FailedTurns => "for failed turns",
        };
        format!("held {by} since {}", short_time(self.since))
    }
}

/// What another conversation says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldingSeen {
    /// It says of no hold.
    Nothing,
    /// This holds it.
    Held {
        /// What does.
        by: Holding,
        /// Its name now, where the one it was asked by is no more its own.
        now_named: Option<String>,
    },
    /// What it said cannot be read, or is from before.
    NotKnown,
}

/// What holds the conversation that is asked by this name; or, of a request
/// that was sent, whoever took it, which has it whatever is called so now.
pub type AskHoldings = Box<dyn Fn(&ConversationId, Option<&Consultation>) -> HoldingSeen + Send>;

impl Core {
    /// Whom to ask what holds a conversation of another core; before that,
    /// nothing is said of any.
    pub fn ask_holdings(&mut self, ask: AskHoldings) {
        self.holdings = Some(ask);
    }

    /// What holds this conversation now: a Stop before the loop brake, and
    /// that before its failed turns, as the last to be lifted.
    #[must_use]
    pub fn holding(&self, conversation: &ConversationId) -> Option<Holding> {
        let conv = self.state.conversations.get(conversation)?;
        let count = &conv.automatic;
        let (kind, since) = match (&conv.stop, &count.paused, &count.failing) {
            (Some(stop), ..) => (HoldKind::Stop, stop.at),
            (_, Some(pause), _) => (HoldKind::LoopBrake, pause.at),
            (_, _, Some(hold)) => (HoldKind::FailedTurns, hold.at),
            _ => return None,
        };
        let lifts = match kind {
            HoldKind::Stop => "It goes on after a person's /resume there.".into(),
            // Its own words, for who is not there.
            _ => (self.lifted_by(conv).unwrap_or_default()).replace(" here", " there"),
        };
        let all = (self.state.idx.queued.values().flatten()).chain(&self.state.idx.retained);
        let waits = all.filter_map(|o| self.state.originals.get(o)).filter(|o| {
            outside_request(o).is_some() && &self.address_of(&o.conversation) == conversation
        });
        Some(Holding {
            kind,
            since,
            lifts,
            person: kind == HoldKind::Stop
                || kind == HoldKind::LoopBrake && self.cuts_hold(conversation),
            waiting: waits.count() as u64,
        })
    }

    /// What is told of the hold of a conversation that was asked, or of whoever
    /// took what was `sent`; `waits` says which requests are counted. One of this same core is not held for what
    /// this one asks it (`super::brake::waits_on_brake`).
    pub(super) fn held_there(
        &self,
        to: &ConversationId,
        sent: Option<&Consultation>,
        waits: &str,
    ) -> Option<String> {
        if self.state.conversations.contains_key(to) {
            return None;
        }
        match self.holdings.as_ref()?(to, sent) {
            HoldingSeen::Nothing => None,
            HoldingSeen::Held { by: h, now_named } => {
                let who = now_named.map_or("It".into(), |n| format!("#{n}, which has it,"));
                Some(format!(
                    "{who} is {}. {} {waits}: {}.",
                    h.told(),
                    h.lifts,
                    h.waiting
                ))
            }
            HoldingSeen::NotKnown => Some("Whether it is held is not known.".into()),
        }
    }

    /// The answer to a request that was sent, with what holds whom it asks.
    pub(super) fn with_hold(&self, mut reply: ControllerReply) -> ControllerReply {
        if let ControllerReply::Ok {
            consultation: Some(cid),
            note,
            ..
        } = &mut reply
            && let Some(c) = self.state.consultations.get(cid)
            // Not sent yet: its check will say it.
            && c.held().is_none()
            && let Some(held) =
                self.held_there(&c.to, None, "Asking does not lift it. Requests that waited there before this one")
        {
            *note = Some(match note.take() {
                Some(said) => format!("{said} {held}"),
                None => held,
            });
        }
        reply
    }
}
