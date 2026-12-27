//! A message of the paired human goes on to the conversation it is for, word
//! for word (`route-integrator-general`).
//!
//! Which message it is is never guessed: the only one of theirs in the turn,
//! or the one the session names. Each goes once to each conversation, and
//! whoever hands it over reads how the message it sent begins.

use crate::contract::{ControllerRefusal, ControllerReply, PersonMessage};
use crate::ids::{ConversationId, OriginalId};
use crate::model::{
    AttemptState, AttemptVia, Audience, CommissionState, ConsultScope, Conversation, InputKind,
    Original, Turn, Visibility,
};
use crate::segment::shortened;

use super::Core;
use super::control::Authority;
use super::held::{Ask, Until};

/// The most of a message that names it.
const BEGINS: usize = 100;

/// A call that hands a message over.
pub(super) struct Hand {
    pub to: ConversationId,
    pub message: Option<String>,
    pub scope: ConsultScope,
    pub visibility: Visibility,
    /// The project it is about.
    pub project: Option<String>,
}

fn begins(o: &Original) -> String {
    let line = o.text.split_whitespace().collect::<Vec<_>>().join(" ");
    match o.attachments.len() {
        _ if !line.is_empty() => shortened(&line, BEGINS, " [...]"),
        n => format!("({n} files, no text)"),
    }
}

/// The same conversation, as a session may write its name.
fn same(a: &ConversationId, b: &ConversationId) -> bool {
    let plain = |c: &ConversationId| c.as_str().trim().trim_start_matches('#').to_lowercase();
    plain(a) == plain(b)
}

impl Core {
    /// The person's messages a turn can hand over: those it was given, also
    /// one on its way that the harness may have read already; and, apart,
    /// those that the answers it reads were asked for.
    fn persons_messages(&self, turn: &Turn) -> (Vec<&Original>, Vec<&Original>) {
        let sent = (self.state.attempts.values())
            .filter(|a| a.turn == turn.id && a.via == AttemptVia::Steer)
            .filter(|a| a.state != AttemptState::NotSent)
            .map(|a| &a.original);
        let mut ids: Vec<&OriginalId> = turn.originals.iter().collect();
        ids.extend(sent);
        let mut own: Vec<&Original> = Vec::new();
        let mut earlier: Vec<&Original> = Vec::new();
        for o in ids.iter().filter_map(|o| self.state.originals.get(*o)) {
            let before = o.refers_to.as_ref();
            let before = before.and_then(|o| self.state.originals.get(o));
            for (list, o) in [(&mut own, Some(o)), (&mut earlier, before)] {
                if let Some(o) = o.filter(|o| self.human_authority(o))
                    && !list.iter().any(|x| x.id == o.id)
                {
                    list.push(o);
                }
            }
        }
        earlier.retain(|e| !own.iter().any(|o| o.id == e.id));
        (own, earlier)
    }

    pub(super) fn hand_over(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        named: Option<&Turn>,
        hand: Hand,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let (own, earlier) = named.map(|t| self.persons_messages(t)).unwrap_or_default();
        let asked = hand.message.as_deref().map(str::trim);
        let asked = asked.filter(|m| !m.is_empty());
        let picked = match (asked, &own[..]) {
            (Some(id), _) => own.iter().chain(&earlier).find(|o| o.id.0 == id).copied(),
            (None, [one]) => Some(*one),
            (None, _) => None,
        };
        let Some(o) = picked.cloned() else {
            if own.is_empty() && earlier.is_empty() {
                return refused(ControllerRefusal::InvalidArguments);
            }
            let entry = |o: &&Original, earlier| PersonMessage {
                id: o.id.0.clone(),
                begins: begins(o),
                earlier,
            };
            let messages = (own.iter().map(|o| entry(o, false)))
                .chain(earlier.iter().map(|o| entry(o, true)))
                .collect();
            return ControllerReply::WhichMessage { messages };
        };
        // One that only its writer may see is not handed to anybody.
        if o.audience != Audience::Everyone {
            return refused(ControllerRefusal::PrivateMessage);
        }
        if o.text.trim().is_empty() {
            return refused(ControllerRefusal::NoText);
        }
        let project = hand.project.as_deref();
        let goes = self.route(&hand.to, project);
        let goes_to = match project.filter(|_| hand.to == conv.id) {
            Some(project) => format!("your conversation of project {project}"),
            None => hand.to.to_string(),
        };
        let before = self.state.consultations.values().find(|c| {
            let about = c.project.as_ref().map(|p| p.id.as_str());
            let to = c
                .held()
                .map_or_else(|| c.to.clone(), |h| self.route(&h.to, about));
            let undone = c.withdrawn
                || c.chain_revoked
                || (c.commission.as_ref()).is_some_and(|m| m.state == CommissionState::Declined);
            c.from == conv.id && c.handed.as_ref() == Some(&o.id) && same(&to, &goes) && !undone
        });
        if let Some(c) = before {
            return ControllerReply::Ok {
                goal: None,
                consultation: Some(c.id.clone()),
                topic: None,
                note: Some(format!(
                    "Nothing was sent: that message {} {}, as commission {}. It begins: «{}»",
                    if c.held().is_some() {
                        "already waits to go to"
                    } else {
                        "was already sent to"
                    },
                    goes_to,
                    c.id,
                    begins(&o)
                )),
            };
        }
        let ask = Ask {
            to: hand.to,
            question: self.handed_text(&o),
            scope: hand.scope,
            visibility: hand.visibility,
            project: hand.project,
            handed: Some(o.id.clone()),
        };
        let mut reply = self.send_consult(conv, live, named, ask);
        if let ControllerReply::Ok {
            consultation: Some(cid),
            note,
            ..
        } = &mut reply
        {
            if let Some(mut c) = self.state.consultations.get(cid).cloned() {
                c.handed = Some(o.id.clone());
                self.put_consultation(c);
            }
            let begins = begins(&o);
            *note = Some(match note.take() {
                Some(held) => format!(
                    "NOT delivered yet: it waits until there is room, and then goes to {goes_to} word for word: «{begins}». {held}"
                ),
                None => format!("Handed over to {goes_to}, word for word: «{begins}»"),
            });
        }
        reply
    }

    /// The message as who gets it reads it, with what it replies to.
    fn handed_text(&self, o: &Original) -> String {
        let files = match o.attachments.len() {
            0 => String::new(),
            n => format!(" ({n} files came with it; ask for them)"),
        };
        let from = (self.config.adapter.base_context.as_ref())
            .and_then(|b| b.conversation_name.as_deref())
            .unwrap_or(o.conversation.as_str());
        let quoted = match &o.kind {
            InputKind::QuotedReply { quoted } => Some(quoted),
            _ => o.envelope.as_ref().and_then(|e| e.quoted.as_ref()),
        };
        let quoted = quoted.map_or_else(String::new, |q| {
            let lines: Vec<String> = q.lines().map(|l| format!("> {l}")).collect();
            format!(
                "\n\n[It replies to this, quoted here and not written in it]\n{}",
                lines.join("\n")
            )
        });
        format!(
            "[Your paired human's message in #{from}, handed over word for word{files}]\n{}{quoted}",
            o.text
        )
    }

    /// Whether a conversation may ask this: its own side for a project, one it
    /// reaches (whom a project's conversation reaches is its parent's to
    /// say), or one of the other engine.
    pub(super) fn reaches(&self, conv: &Conversation, ask: &Ask) -> bool {
        if ask.to == conv.id {
            return ask.project.is_some();
        }
        let asker = self.state.conversations.get(&self.address_of(&conv.id));
        if self.state.conversations.contains_key(&ask.to) {
            asker.is_some_and(|c| c.reachable.contains(&ask.to))
        } else {
            self.config.outside_consult
        }
    }

    /// The text of a request, with the project it names where it leaves this
    /// core.
    pub(super) fn asked_outside(
        &self,
        to: &ConversationId,
        project: Option<&str>,
        question: String,
    ) -> String {
        match project.filter(|_| !self.state.conversations.contains_key(to)) {
            Some(project) => crate::project::addressed(project, &question),
            None => question,
        }
    }

    /// Asks another conversation, on the authority of the turn or, for a
    /// message handed over, of that message.
    pub(super) fn send_consult(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        named: Option<&Turn>,
        ask: Ask,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        // A conversation this core does not serve is asked through the
        // other engine, which decides (#1728).
        if !self.reaches(conv, &ask) {
            return refused(ControllerRefusal::Unreachable);
        }
        // Over the bound it waits its turn, with the same authority.
        if ask.to != conv.id && !self.has_room(&conv.id) {
            let longest = super::wait::LONGEST;
            return self.hold_consult(conv, live, named, ask, Until::Room, longest);
        }
        let (original, goal) = match named.map(|t| self.chain_authority(conv, t)) {
            Some(Authority::Revoked) => return refused(ControllerRefusal::ChainRevoked),
            _ if ask.handed.is_some() => (ask.handed.clone(), None),
            // No human authority is needed to consult (Nicolás,
            // 2026-12-19): a turn of a session request or of a
            // core's message consults too.
            Some(Authority::None) | None => (None, None),
            Some(Authority::Human(o)) => (Some(o), None),
            Some(Authority::Goal(revision, author)) => (None, Some((revision, author))),
        };
        // An outside consultation names the human original the turn
        // stands on when it has one; it is published without one
        // too (#1728, the gate removed on 2026-12-19).
        if self.consult_depth(live) >= self.config.consult_chain_limit {
            return refused(ControllerRefusal::ConsultationChainTooLong);
        }
        // The loop brake charges the turn that runs; a call made while
        // none runs is refused once a bound is spent.
        if live.is_none() && self.loop_braked(conv) {
            self.pause_spent(&conv.id);
            return refused(ControllerRefusal::Paused);
        }
        let cid = self.open_consultation(conv, live, original, goal, ask);
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid),
            topic: None,
            note: None,
        }
    }
}
