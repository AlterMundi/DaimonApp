//! The core's side of a conversation's handover between engines (core-spec
//! §5.1 R2/R3, M4). The engine flag (crate `daimon-engine-flag`) decides who
//! owns a conversation; these operations let a core give a conversation
//! away and take one in without two writers at any instant:
//!
//! - [`Core::rest`]: is the conversation at rest under its hold (no running
//!   turn, nothing submitting, no delivery in flight)?
//! - [`Core::yield_writer`] / [`Core::writer_yield`] / [`Core::end_writer`]:
//!   the external writer yields for this handover (and stays yielded until
//!   it ends), its evidence, then the worker ends.
//! - [`Core::export_conversation`] / [`Core::import_conversation`] /
//!   [`Core::verify_conversation`]: the conversation's documents as one
//!   self-checking bundle, imported held (nothing runs until activation).
//! - [`Core::activate_conversation`] (incoming, after the flip) and
//!   [`Core::retire_conversation`] (outgoing, after the flip).
//! - [`Core::outbound_returns`] and [`Core::receive_consultation_return`]:
//!   a consultation answered on one engine for a conversation that moved to
//!   the other travels through the ingress journal as a return.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, HoldId, OriginalId, Timestamp};
use crate::model::{
    Author, Commission, CommissionState, Consultation, ConsultationState, Delivery, DeliveryState,
    Hold, HoldScope, ModuleRecord, Original, Phase, ProjectMark, SessionState,
};

use super::{Core, turns::CORRECTIONS};
use crate::provenance::{Born, Provenance, Told};

/// The format name of a conversation bundle of the core.
pub const BUNDLE_FORMAT: &str = "daimon-core-conversation/1";

/// Hold owner of the outgoing engine's handover hold (R2 "place a hold").
pub const HANDOVER_HOLD: &str = "engine-flag";

/// Hold owner of a dormant copy: imported and not yet activated, or retired
/// after the flip. Activation releases both kinds.
pub const DORMANT_HOLD: &str = "engine-flag:dormant";

/// One conversation's documents, as one core exports them for another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationBundle {
    /// [`BUNDLE_FORMAT`].
    pub format: String,
    /// The conversation.
    pub conversation: ConversationId,
    /// Documents by kind, then by id (stored JSON, holds excluded).
    pub docs: BTreeMap<String, BTreeMap<String, Value>>,
    /// SHA-256 of the canonical JSON of `docs`.
    pub digest: String,
}

/// The words of the clients that these documents name. Refused where one is not
/// said as this core writes it: what reads a record takes other forms too (its
/// fields in order, without their names), and a client in one of those would
/// not be seen here.
fn clients(docs: &Docs) -> Result<BTreeSet<&str>, CoreError> {
    let mut words = BTreeSet::new();
    for (kind, path) in [
        ("original", &["surface"][..]),
        ("original", &["return_address", "surface"]),
        ("delivery", &["destination", "surface"]),
        ("conversation", &["home_surface"]),
    ] {
        for (id, doc) in docs.get(kind).into_iter().flatten() {
            let mut at = Some(doc);
            let mut named = true;
            for field in path {
                named &= at.is_some_and(Value::is_object);
                at = at.and_then(|doc| doc.get(field));
            }
            match at {
                Some(Value::String(word)) if named => {
                    words.insert(word.as_str());
                }
                // Only a conversation may have none.
                None | Some(Value::Null) if named && kind == "conversation" => {}
                _ => {
                    return Err(CoreError::Import(format!(
                        "{kind} {id} does not say its client as this core writes it"
                    )));
                }
            }
        }
    }
    Ok(words)
}

impl ConversationBundle {
    /// A bundle of the given documents, with its digest (used by the
    /// translation from another engine's continuity bundle).
    pub fn new(
        conversation: ConversationId,
        docs: BTreeMap<String, BTreeMap<String, Value>>,
    ) -> Self {
        Self {
            format: BUNDLE_FORMAT.into(),
            conversation,
            digest: digest(&docs),
            docs,
        }
    }

    /// Recomputes the digest; a bundle is intact when it matches.
    pub fn intact(&self) -> bool {
        digest(&self.docs) == self.digest
    }
}

/// Documents by kind, then by id.
type Docs = BTreeMap<String, BTreeMap<String, Value>>;

fn digest(docs: &Docs) -> String {
    let text = serde_json::to_string(docs).unwrap_or_default();
    format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
}

/// Whether a conversation is at rest for a handover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rest {
    /// A turn is preparing, running or recovering.
    pub running_turn: bool,
    /// An original is submitting (handed over, not yet acknowledged).
    pub in_flight: bool,
    /// A delivery is pending or being sent (its receipt would land on the
    /// outgoing engine).
    pub delivering: bool,
    /// A handover hold is in place (no new turn, no native continuation).
    pub held: bool,
    /// The session's worker (a writer of the native session) is still alive
    /// here; [`Core::end_writer`] ends it once the evidence is taken.
    #[serde(default)]
    pub worker: bool,
}

impl Rest {
    /// At rest: held, and nothing running, in flight or delivering.
    pub fn at_rest(&self) -> bool {
        self.quiet() && !self.worker
    }

    /// Held, and nothing running, in flight or delivering: the moment to
    /// take the writer's evidence and end the worker.
    pub fn quiet(&self) -> bool {
        self.held && !self.running_turn && !self.in_flight && !self.delivering
    }
}

/// The adapter's evidence about a second writer of the native session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "writer")]
pub enum WriterYield {
    /// The adapter does not declare `external_writer`.
    NotDeclared,
    /// The adapter declares it and reported that the writer yielded.
    Yielded {
        /// The adapter's evidence.
        evidence: String,
    },
}

/// A return for a conversation this core gave away, to be carried to its
/// owner through the ingress journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundReturn {
    /// The conversation it belongs to.
    pub conversation: ConversationId,
    /// The consultation it returns.
    pub consultation: ConsultationId,
    /// The return's text.
    pub text: String,
    /// The project and revision it was given with.
    #[serde(default)]
    pub project: Option<ProjectMark>,
    /// The answer as authored, before the human's corrections (compared
    /// when two copies of the consultation meet).
    #[serde(default)]
    pub answer: Option<String>,
    /// Where the commission stands after it.
    pub state: CommissionState,
    /// Its id, the same on every engine ([`ReturnKey::Given`]); the original
    /// left in the retired copy never runs here.
    pub original: OriginalId,
}

const FOREVER_MS: u64 = u64::MAX / 4;

/// What a return that comes from outside this core is known by.
///
/// A return has one id for good: the one of the original it was born as. Every
/// copy of it, on any engine, is an original with that id, and every package
/// names it, so taking it in is an insertion only where it is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnKey {
    /// Born here, from this event of a ledger.
    Event(String),
    /// Born elsewhere, with this id.
    Given(OriginalId),
}

/// The answers a consultation gave whoever asked, oldest first.
fn returns_of(c: &Consultation) -> Vec<OriginalId> {
    match (&c.commission, &c.state) {
        (Some(m), _) => m.returns.clone(),
        (None, ConsultationState::Returned { original }) => vec![original.clone()],
        (None, _) => Vec::new(),
    }
}

/// The original a closed consultation ended with.
fn closing(c: &Consultation) -> Option<&OriginalId> {
    match &c.state {
        ConsultationState::Open => None,
        ConsultationState::Returned { original } | ConsultationState::Expired { original } => {
            Some(original)
        }
    }
}

/// Whether each of two copies was closed by a result the other does not know.
fn apart(a: &Consultation, b: &Consultation) -> bool {
    let alone = |a: &Consultation, b: &Consultation| {
        closing(a).is_some_and(|id| returns_of(a).contains(id) && !returns_of(b).contains(id))
    };
    alone(a, b) && alone(b, a)
}

/// The returns of `a` that `b` does not have, oldest first.
fn unmatched(a: &Consultation, b: &Consultation) -> Vec<OriginalId> {
    let had = returns_of(b);
    // The same closing answer, given under another id by a release that
    // did not carry it ([`Core::agree`]).
    let twin = closing(a).filter(|_| apart(a, b));
    returns_of(a)
        .into_iter()
        .filter(|id| !had.contains(id) && Some(id) != twin)
        .collect()
}

/// One copy of two of a consultation that nobody else here asked for, and
/// the returns only this core had. A closed copy goes before an open one,
/// and the one with the latest return before the other; what either side
/// was given stays.
fn merge(here: &Consultation, theirs: Consultation) -> (Consultation, Vec<OriginalId>) {
    let open = |c: &Consultation| c.state == ConsultationState::Open;
    let mut extra = unmatched(here, &theirs);
    if !open(&theirs) && (here.chain_revoked || theirs.chain_revoked) {
        // Stopped and over: nothing of it is read any more.
        extra.clear();
    }
    let ahead = open(&theirs) && (!open(here) || !extra.is_empty());
    let returns = [returns_of(&theirs), extra.clone()].concat();
    let (mut c, other) = if ahead {
        (here.clone(), theirs)
    } else {
        (theirs, here.clone())
    };
    c.withdrawn |= other.withdrawn;
    if let Some(m) = c.commission.as_mut() {
        m.returns = returns;
        if let Some(other) = other.commission {
            m.checks = m.checks.max(other.checks);
            for (id, text) in other.texts {
                m.texts.entry(id).or_insert(text);
            }
            for (id, mark) in other.marks {
                m.marks.entry(id).or_insert(mark);
            }
        }
    }
    (c, extra)
}

impl Core {
    pub(crate) fn holds_owned(
        &self,
        conversation: &ConversationId,
        owner: Option<&str>,
    ) -> Vec<HoldId> {
        // One kept for a project is held with the one that is asked.
        let conversation = &self.address_of(conversation);
        self.state
            .holds
            .values()
            .filter(|h| {
                owner.map_or(h.owner == HANDOVER_HOLD || h.owner == DORMANT_HOLD, |o| {
                    h.owner == o
                }) && matches!(&h.scope, HoldScope::Conversation { id } if id == conversation)
            })
            .map(|h| h.id.clone())
            .collect()
    }

    /// Both kinds of engine-flag holds of a conversation.
    pub(crate) fn handover_holds(&self, conversation: &ConversationId) -> Vec<HoldId> {
        self.holds_owned(conversation, None)
    }

    /// True for a dormant copy (imported and not yet activated, or retired):
    /// its worker is not started, not even when the core opens.
    pub(crate) fn dormant(&self, conversation: &ConversationId) -> bool {
        !self
            .holds_owned(conversation, Some(DORMANT_HOLD))
            .is_empty()
    }

    fn place_dormant(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        reason: &str,
    ) -> Result<HoldId, CoreError> {
        if let Some(id) = self
            .holds_owned(conversation, Some(DORMANT_HOLD))
            .into_iter()
            .next()
        {
            return Ok(id);
        }
        self.place_hold(
            now,
            &HoldScope::Conversation {
                id: conversation.clone(),
            },
            DORMANT_HOLD.into(),
            reason.into(),
            FOREVER_MS,
            false,
        )
    }

    /// Places the handover hold (no new turn, no native continuation; a
    /// running turn finishes first, C5). Idempotent.
    pub fn hold_for_handover(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        reason: &str,
    ) -> Result<HoldId, CoreError> {
        self.conversation(conversation)?;
        if let Some(id) = self
            .holds_owned(conversation, Some(HANDOVER_HOLD))
            .into_iter()
            .next()
        {
            return Ok(id);
        }
        self.place_hold(
            now,
            &HoldScope::Conversation {
                id: conversation.clone(),
            },
            HANDOVER_HOLD.into(),
            reason.into(),
            FOREVER_MS,
            false,
        )
    }

    /// Releases the handover holds of a conversation that stays here (the
    /// handover was aborted).
    pub fn release_handover(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        let conversation = conversation.clone();
        // One operation: a failed commit leaves the holds, the evidence and
        // the yield request as they were (Core::run), so a retry reclaims
        // the writer.
        self.run(now, |core| {
            core.release_handover_holds(now, &conversation)?;
            // The conversation stays here: its worker comes back, and a
            // writer that yielded for the handover may write again.
            core.handover_evidence.remove(&conversation);
            let reclaim = core.yield_requested.remove(&conversation).is_some();
            let live = core
                .state
                .conversations
                .get(&conversation)
                .and_then(|c| c.session.clone())
                .filter(|s| core.links.contains_key(s));
            // It was ended and that is not seen yet: the next one starts once
            // it is, and reclaims the writer when it opens.
            let now = core.listened;
            let gone = live.as_ref().and_then(|sid| core.links.get_mut(sid));
            if let Some(link) = gone.filter(|l| l.unended.is_some() && l.descriptor.is_none()) {
                link.ending = link.ending.or(Some(now));
                return Ok(());
            }
            match live {
                Some(sid) if reclaim => core.send(
                    &sid,
                    crate::contract::Request::YieldWriter { handover: None },
                ),
                Some(_) => {}
                // A new worker reclaims the writer when it opens.
                None => core.restart_worker(&conversation),
            }
            Ok(())
        })
    }

    fn release_handover_holds(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        for id in self.holds_owned(conversation, Some(HANDOVER_HOLD)) {
            self.release_hold(now, &id)?;
        }
        Ok(())
    }

    pub(crate) fn restart_worker(&mut self, conversation: &ConversationId) {
        let session = self
            .state
            .conversations
            .get(conversation)
            .and_then(|c| c.session.clone());
        if let Some(sid) = session {
            if let Some(s) = self.state.sessions.get(&sid).cloned() {
                if s.state != SessionState::Archived && !self.links.contains_key(&sid) {
                    self.effect(super::Effect::Start {
                        session: sid,
                        harness: s.harness,
                    });
                }
            }
        }
    }

    /// R2/R3 "one writer": once the conversation is quiet under the handover
    /// hold, takes the external writer's evidence (refused without it: the
    /// conversation stays) and ends the session's worker, so no writer of the
    /// native session is left here while the owner changes. The evidence is
    /// kept for the handover; an aborted handover restarts the worker.
    pub fn end_writer(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<WriterYield, CoreError> {
        let rest = self.rest(conversation)?;
        // Nor while an earlier worker's end is not seen: it still counts as
        // alive, and forgetting it here would call that rest.
        self.conversation(conversation)?;
        let family = self.family(conversation);
        let sessions: Vec<_> = family
            .iter()
            .filter_map(|c| self.state.conversations.get(c)?.session.clone())
            .collect();
        let unended = sessions.iter().any(|s| self.link(s).unended.is_some());
        if !rest.quiet() || unended {
            return Err(CoreError::Busy(conversation.clone()));
        }
        // What it keeps for projects does not go along.
        if let Some((id, open)) = self.project_work(conversation).into_iter().next() {
            return Err(CoreError::Rejected(format!(
                "{id} has open work, which does not move with {conversation}: let it finish first ({})",
                open.join("; ")
            )));
        }
        let evidence = self
            .writer_yield(conversation)?
            .ok_or_else(|| CoreError::NoWriterEvidence(conversation.clone()))?;
        let conv = conversation.clone();
        let kept = evidence.clone();
        self.run(now, |core| {
            for sid in sessions {
                core.failures.remove(&sid);
                if core.links.remove(&sid).is_some() {
                    core.effect(super::Effect::End {
                        session: sid,
                        restart: false,
                    });
                }
            }
            core.handover_evidence.insert(conv, kept);
            Ok(())
        })?;
        Ok(evidence)
    }

    /// Whether the conversation is at rest.
    pub fn rest(&self, conversation: &ConversationId) -> Result<Rest, CoreError> {
        self.conversation(conversation)?;
        let held = !self.handover_holds(conversation).is_empty();
        let family = self.family(conversation);
        let running_turn = family.iter().any(|c| self.live_turn_of(c).is_some());
        // Submitting: handed to the harness and not yet acknowledged. An
        // accepted original waiting for a consultation's return is at rest:
        // the consultation moves with the conversation.
        let in_flight = self
            .state
            .originals
            .values()
            .any(|o| family.contains(&o.conversation) && matches!(o.phase, Phase::Submitting));
        let delivering = self.state.deliveries.values().any(|d| {
            matches!(
                d.state,
                DeliveryState::Pending | DeliveryState::Sending { .. }
            ) && family.iter().any(|c| self.delivers_for(d, c))
        });
        let worker = family.iter().any(|c| {
            let conv = self.state.conversations.get(c);
            conv.and_then(|c| c.session.as_ref())
                .is_some_and(|s| self.links.contains_key(s))
        });
        Ok(Rest {
            running_turn,
            in_flight,
            delivering,
            held,
            worker,
        })
    }

    /// The external-writer evidence: [`WriterYield::NotDeclared`] when the
    /// session's adapter does not declare `external_writer` (or there is no
    /// session), [`WriterYield::Yielded`] when it reported that the writer
    /// yielded, `None` otherwise (a quiet console is not evidence): then the
    /// conversation stays on its engine.
    pub fn writer_yield(
        &self,
        conversation: &ConversationId,
    ) -> Result<Option<WriterYield>, CoreError> {
        let conv = self.conversation(conversation)?;
        if let Some(ev) = self.handover_evidence.get(conversation) {
            return Ok(Some(ev.clone()));
        }
        let Some(sid) = conv.session else {
            return Ok(Some(WriterYield::NotDeclared));
        };
        let link = self.link(&sid);
        // An existing session must have described itself: without its
        // descriptor nobody can say whether another writer exists.
        let Some(descriptor) = link.descriptor else {
            return Ok(None);
        };
        if !descriptor.capabilities.external_writer {
            return Ok(Some(WriterYield::NotDeclared));
        }
        // The evidence must be for this handover: the adapter's answer to
        // the yield asked for it, after its hold was placed. A health probe
        // is never evidence (contract 1.3).
        let Some(requested) = self.yield_requested.get(conversation) else {
            return Ok(None);
        };
        let held_since = self
            .state
            .holds
            .values()
            .filter(|h| {
                h.owner == HANDOVER_HOLD
                    && matches!(&h.scope, HoldScope::Conversation { id } if id == conversation)
            })
            .map(|h| h.expires_at.0.saturating_sub(FOREVER_MS))
            .min();
        let (Some(since), Some((Some(handover), evidence, at))) = (held_since, link.writer_yield)
        else {
            return Ok(None);
        };
        if at.0 < since || &handover != requested {
            return Ok(None);
        }
        Ok(evidence.map(|evidence| WriterYield::Yielded { evidence }))
    }

    /// Asks the session's adapter to make its external writer yield the
    /// native session for this handover, and keep it from writing until the
    /// handover ends (contract 1.3). Only under the handover hold; nothing
    /// to ask where no external writer is declared.
    pub fn yield_writer(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        handover: &str,
    ) -> Result<(), CoreError> {
        let conv = self.conversation(conversation)?;
        if self
            .holds_owned(conversation, Some(HANDOVER_HOLD))
            .is_empty()
        {
            return Err(CoreError::Rejected(format!(
                "{conversation}: a writer yields only under a handover hold"
            )));
        }
        let conversation = conversation.clone();
        let handover = handover.to_string();
        // A failed commit leaves the previous yield request (Core::run).
        self.run(now, |core| {
            core.yield_requested
                .insert(conversation.clone(), handover.clone());
            let Some(sid) = conv.session else {
                return Ok(());
            };
            let declared = core
                .links
                .get(&sid)
                .and_then(|l| l.descriptor.as_ref())
                .is_some_and(|d| d.capabilities.external_writer);
            if declared {
                core.send(
                    &sid,
                    crate::contract::Request::YieldWriter {
                        handover: Some(handover),
                    },
                );
            }
            Ok(())
        })
    }

    /// Whether a delivery belongs to the conversation: rest waits for it and
    /// the export takes it. A notice, or a continuation's answer, covers no
    /// original.
    fn delivers_for(&self, d: &Delivery, conversation: &ConversationId) -> bool {
        d.conversation.as_ref() == Some(conversation)
            || d.destination.conversation == conversation.0
            || d.turn
                .as_ref()
                .and_then(|t| self.state.turns.get(t))
                .is_some_and(|t| &t.conversation == conversation)
            || d.covers.iter().any(|o| {
                self.state
                    .originals
                    .get(o)
                    .is_some_and(|o| &o.conversation == conversation)
            })
    }

    fn conversation_docs(&self, conversation: &ConversationId) -> Result<Docs, CoreError> {
        self.conversation(conversation)?;
        self.docs_of(conversation)
    }

    /// What this core holds of a conversation, also one it never had: the
    /// returns of a commission may have come before whoever asked for it.
    fn docs_of(&self, conversation: &ConversationId) -> Result<Docs, CoreError> {
        let mut docs = Docs::new();
        let mut put = |kind: &str, id: &str, v: Value| {
            docs.entry(kind.to_string())
                .or_default()
                .insert(id.to_string(), v);
        };
        if let Some(conv) = self.state.conversations.get(conversation) {
            put("conversation", &conv.id.0, serde_json::to_value(conv)?);
        }
        for s in self
            .state
            .sessions
            .values()
            .filter(|s| &s.conversation == conversation)
        {
            put("session", &s.id.0, serde_json::to_value(s)?);
        }
        for o in self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == conversation)
        {
            put("original", &o.id.0, serde_json::to_value(o)?);
            for a in &o.attempts {
                if let Some(a) = self.state.attempts.get(a) {
                    put("attempt", &a.id.0, serde_json::to_value(a)?);
                }
            }
        }
        for t in self
            .state
            .turns
            .values()
            .filter(|t| &t.conversation == conversation)
        {
            put("turn", &t.id.0, serde_json::to_value(t)?);
        }
        for d in self
            .state
            .deliveries
            .values()
            .filter(|d| self.delivers_for(d, conversation))
        {
            put("delivery", &d.id.0, serde_json::to_value(d)?);
        }
        for c in self
            .state
            .consultations
            .values()
            .filter(|c| &c.from == conversation || &c.to == conversation)
        {
            let mut c = c.clone();
            if &c.from != conversation
                && let Some(m) = c.commission.as_mut()
            {
                for id in &m.returns {
                    if let Some(o) = self.state.originals.get(id) {
                        let text = o.text.split(CORRECTIONS).next().unwrap_or_default();
                        m.texts
                            .entry(id.clone())
                            .or_insert_with(|| text.to_string());
                        if let Some(mark) = &o.project {
                            m.marks.entry(id.clone()).or_insert_with(|| mark.clone());
                        }
                    }
                }
            }
            put("consultation", &c.id.0, serde_json::to_value(&c)?);
        }
        if let Some(g) = self.state.goals.get(conversation) {
            put("goal", &conversation.0, serde_json::to_value(g)?);
        }
        // Module records (#1823) move with the conversation.
        for (id, m) in self
            .state
            .modules
            .iter()
            .filter(|(_, m)| &m.conversation == conversation)
        {
            put("module", id, serde_json::to_value(m)?);
        }
        Ok(docs)
    }

    /// Exports the conversation's documents (R2 "export"). Read only.
    pub fn export_conversation(
        &self,
        conversation: &ConversationId,
    ) -> Result<ConversationBundle, CoreError> {
        let docs = self.conversation_docs(conversation)?;
        Ok(ConversationBundle {
            format: BUNDLE_FORMAT.into(),
            conversation: conversation.clone(),
            digest: digest(&docs),
            docs,
        })
    }

    /// Imports a bundle held: the conversation's documents here (a dormant
    /// copy from an earlier ownership included) are replaced and the
    /// dormant hold is placed in the same commit, before any scheduling, so
    /// no worker is started until [`Core::activate_conversation`], not even
    /// after a crash. Refused if the bundle is not intact, or if one of its
    /// ids belongs to another conversation here.
    ///
    /// Consultations are reconciled by id first: two copies that disagree
    /// (requester, target, original, request, or two different outcomes)
    /// refuse the import with [`CoreError::ConsultationConflict`], nothing
    /// written. A consultation requested by another conversation here
    /// belongs to that conversation: it is neither forgotten nor replaced,
    /// and the bundle's part (the consulted side's answer) only moves it
    /// forward. One answered here after the bundle was taken keeps its
    /// answer and its pending return.
    pub fn import_conversation(
        &mut self,
        now: Timestamp,
        bundle: &ConversationBundle,
    ) -> Result<HoldId, CoreError> {
        if bundle.format != BUNDLE_FORMAT || !bundle.intact() {
            return Err(CoreError::Import("bundle is not intact".into()));
        }
        let conv = bundle.conversation.clone();
        self.run(now, |core| {
            let mine = core.docs_of(&conv)?;
            for (kind, ids) in &bundle.docs {
                for id in ids.keys() {
                    let here = core.state.body(kind, id)?.is_some();
                    let ours = mine.get(kind).is_some_and(|m| m.contains_key(id));
                    if here && !ours && kind != "consultation" {
                        return Err(CoreError::Import(format!(
                            "{kind} {id} belongs to another conversation here"
                        )));
                    }
                }
            }
            // A client that this release does not name comes only with what the
            // conversation has here already (#1787): an earlier release opens
            // no record that has another.
            let here = clients(&mine)?;
            for client in clients(&bundle.docs)?.difference(&here) {
                let surface: Option<crate::model::Surface> =
                    serde_json::from_value(Value::from(*client)).ok();
                if surface.is_none_or(|s| s.admitted().is_err()) {
                    return Err(CoreError::Import(
                        "it has a client that this release does not write".into(),
                    ));
                }
            }
            // Module records are checked before anything is written (#1823
            // review): only this conversation's, canonical and bounded.
            for (id, body) in bundle.docs.get("module").into_iter().flatten() {
                let m: ModuleRecord = serde_json::from_value(body.clone())?;
                if let Some(problem) = super::module::import_problem(&conv, id, &m) {
                    return Err(CoreError::Import(problem));
                }
            }
            // Consultations are reconciled by id before anything is replaced:
            // two copies that disagree refuse the import, nothing written.
            let mut keep: Vec<(&str, String)> = Vec::new();
            let mut forward = Vec::new();
            let mut merged = Vec::new();
            // A chain revoked by a stop on either side stays revoked whatever
            // copy is adopted (#1634).
            let mut revoked = Vec::new();
            for (id, body) in bundle.docs.get("consultation").into_iter().flatten() {
                let Some(here) = core.state.consultations.get(&ConsultationId::new(id)) else {
                    continue;
                };
                let theirs: Consultation = serde_json::from_value(body.clone())?;
                // Revocation merges independently of which copy survives:
                // either side's stop ends the chain (SabioGPT on #1671).
                if here.chain_revoked || theirs.chain_revoked {
                    revoked.push(here.id.clone());
                }
                core.agree(here, &theirs, &bundle.docs)?;
                if core.requester_here("consultation", id, &conv).is_some() {
                    // Another conversation here requested it: its copy stays,
                    // and the consulted side's returns are taken in.
                    let fresh = unmatched(&theirs, here);
                    forward.push((theirs, fresh));
                } else {
                    let (c, extra) = merge(here, theirs);
                    for ret in extra.iter().filter(|_| c.from == conv) {
                        keep.push(("original", ret.0.clone()));
                    }
                    merged.push((c, extra));
                }
                keep.push(("consultation", id.clone()));
            }
            let kept = |kind: &str, id: &str| keep.iter().any(|(k, i)| *k == kind && i == id);
            for (kind, ids) in &mine {
                for id in ids.keys() {
                    if !kept(kind, id) && core.requester_here(kind, id, &conv).is_none() {
                        core.forget(kind, id);
                    }
                }
            }
            for (kind, ids) in &bundle.docs {
                for (id, body) in ids {
                    if !kept(kind, id) {
                        crate::client::stored(|| core.adopt(kind, id, body))?;
                    }
                }
            }
            core.state.recompute_exchange(&conv);
            // The consulted side answered on the other engine: the return
            // is queued here for its owner, exactly as a local answer.
            for (theirs, fresh) in forward {
                core.take_returns(&theirs, &fresh);
            }
            for (c, extra) in merged {
                core.put_consultation(c.clone());
                // Known here only by the package of whoever gave them.
                for id in extra.iter().filter(|_| c.from == conv) {
                    if !core.state.originals.contains_key(id) {
                        let text = core.return_text(&c, id);
                        let told = carried(&c, id, &text).tells(&text);
                        core.queue_return(&c, &told, Some(ReturnKey::Given(id.clone())));
                    }
                }
            }
            for cid in revoked {
                if let Some(mut c) = core.state.consultations.get(&cid).cloned() {
                    if !c.chain_revoked {
                        c.chain_revoked = true;
                        core.put_consultation(c);
                    }
                }
            }
            let hold =
                core.place_dormant(now, &conv, "imported by a handover; runs after the flip")?;
            core.emit(EventKind::Hold {
                hold: HoldId::new(format!("import:{}", conv.0)),
                change: "imported".into(),
            });
            Ok(hold)
        })
    }

    /// Whether two copies of one consultation (`theirs` from `docs`) can be
    /// one: the same requester, target, original and request, and, once both
    /// are closed by a result, the same result. Whoever asked may close it by
    /// its own word: that closes it whatever the other side gave meanwhile.
    fn agree(
        &self,
        here: &Consultation,
        theirs: &Consultation,
        docs: &Docs,
    ) -> Result<(), CoreError> {
        let same = (&here.from, &here.to, &here.original, &here.request)
            == (&theirs.from, &theirs.to, &theirs.original, &theirs.request);
        let expired = |c: &Consultation| matches!(c.state, ConsultationState::Expired { .. });
        let agree = match (closing(here), closing(theirs)) {
            (Some(ours), Some(other)) if ours == other => {
                expired(here) == expired(theirs)
                    && (here.answer.is_none()
                        || theirs.answer.is_none()
                        || here.answer == theirs.answer)
            }
            _ if apart(here, theirs) => {
                self.answer_text(here, &Docs::new()) == self.answer_text(theirs, docs)
            }
            _ => true,
        };
        if same && agree {
            Ok(())
        } else {
            Err(CoreError::ConsultationConflict(here.id.clone()))
        }
    }

    /// The consulted side comes from the other engine with returns its owner
    /// here was not given: each one is queued, in order, under its own id, and
    /// only the last one says where the commission stands. What comes for one
    /// that is over is evidence: read once, it opens nothing.
    fn take_returns(&mut self, theirs: &Consultation, fresh: &[OriginalId]) {
        for id in fresh {
            let Some(mut c) = self.state.consultations.get(&theirs.id).cloned() else {
                return;
            };
            c.answered_for = c.answered_for.or_else(|| theirs.answered_for.clone());
            self.put_consultation(c.clone());
            let last = theirs.last_return() == Some(id);
            let text = self.return_text(theirs, id);
            let told = carried(theirs, id, &text).tells(&text);
            let key = Some(ReturnKey::Given(id.clone()));
            if c.state != ConsultationState::Open {
                self.keep_evidence(c, &told, key);
                continue;
            }
            let state = match c.stand() {
                _ if last => theirs.stand(),
                CommissionState::Asked => CommissionState::Answered,
                before => before,
            };
            if last {
                c.answer.clone_from(&theirs.answer);
                c.result.clone_from(&theirs.result);
                c.stopped_early.clone_from(&theirs.stopped_early);
                self.put_consultation(c);
            }
            self.give_result(&theirs.id, &told, state, key);
        }
        // Whoever asked closed it by its own word, where both were: a copy
        // left here from before is over too.
        let here = self.state.consultations.get(&theirs.id).cloned();
        if let Some(mut c) = here.filter(|c| c.state == ConsultationState::Open)
            && theirs.state != ConsultationState::Open
        {
            c.state = theirs.state.clone();
            c.withdrawn |= theirs.withdrawn;
            let mut m = c.commission.take().unwrap_or_default();
            m.state = theirs.stand();
            c.commission = Some(m);
            self.put_consultation(c);
        }
    }

    /// A return for a commission that is over: its owner reads it, and it
    /// stays over. Nothing of a chain the human stopped is read.
    fn keep_evidence(
        &mut self,
        mut c: Consultation,
        told: &Told,
        key: Option<ReturnKey>,
    ) -> Option<OriginalId> {
        if c.chain_revoked {
            return None;
        }
        let id = self.queue_return(&c, told, key);
        let mut m = c.commission.take().unwrap_or_else(|| Commission {
            state: CommissionState::Done,
            returns: returns_of(&c),
            ..Commission::default()
        });
        m.returns.push(id.clone());
        c.commission = Some(m);
        self.put_consultation(c);
        Some(id)
    }

    /// What a return said, as the package of whoever gave it carries it.
    fn return_text(&self, c: &Consultation, id: &OriginalId) -> String {
        let carried = c.commission.as_ref().and_then(|m| m.texts.get(id));
        match carried {
            Some(text) => text.clone(),
            // A package of an earlier release has only the last answer.
            None if c.last_return() == Some(id) => {
                self.returned_text(c, &c.result, c.stopped_early.as_ref(), &[])
            }
            None => "(An answer was given here, and its text did not come along.)".into(),
        }
    }

    /// The answer a closed consultation returned, as authored: the one
    /// kept with it (before the human's corrections were appended), else
    /// rendered from its result, else (a copy from before answers were
    /// kept) the whole text of its return original, from `docs` or here.
    fn answer_text(&self, c: &Consultation, docs: &Docs) -> Option<String> {
        if let Some(answer) = &c.answer {
            return Some(answer.clone());
        }
        if !c.result.is_empty() {
            return Some(self.rendered(c, &c.result));
        }
        let rid = c.last_return()?;
        docs.get("original")
            .and_then(|m| m.get(&rid.0))
            .and_then(|o| o["text"].as_str().map(str::to_string))
            .or_else(|| self.state.originals.get(rid).map(|o| o.text.clone()))
    }

    /// The consultation `id` here when another conversation here requested
    /// it: its state is that conversation's, not the imported one's.
    fn requester_here(
        &self,
        kind: &str,
        id: &str,
        conversation: &ConversationId,
    ) -> Option<Consultation> {
        if kind != "consultation" {
            return None;
        }
        self.state
            .consultations
            .get(&ConsultationId::new(id))
            .filter(|c| &c.from != conversation && self.state.conversations.contains_key(&c.from))
            .cloned()
    }

    pub(super) fn forget(&mut self, kind: &str, id: &str) {
        let s = &mut self.state;
        let known = match kind {
            "conversation" => {
                let cid = ConversationId::new(id);
                s.idx.last_exchange.remove(&cid);
                s.conversations.remove(&cid).is_some()
            }
            "session" => s.sessions.remove(&crate::ids::SessionId::new(id)).is_some(),
            "original" => {
                let o = s.originals.remove(&OriginalId::new(id));
                // The indexes drop what they held for it (review of #1579).
                if let Some(o) = &o {
                    s.idx.original(o, false);
                }
                if let Some(key) = o
                    .as_ref()
                    .and_then(|o| o.dedup.clone().map(|d| (o.conversation.clone(), d)))
                {
                    s.dedup.remove(&key);
                }
                o.is_some()
            }
            "attempt" => s.attempts.remove(&crate::ids::AttemptId::new(id)).is_some(),
            "turn" => s
                .turns
                .remove(&crate::ids::TurnId::new(id))
                .inspect(|t| s.idx.turn(t, false))
                .is_some(),
            "delivery" => s
                .deliveries
                .remove(&crate::ids::DeliveryId::new(id))
                .inspect(|d| s.idx.delivery(d, false))
                .is_some(),
            "consultation" => s
                .consultations
                .remove(&ConsultationId::new(id))
                .inspect(|c| s.idx.consultation(c, false))
                .is_some(),
            "goal" => s.goals.remove(&ConversationId::new(id)).is_some(),
            "module" => s.modules.remove(id).is_some(),
            _ => false,
        };
        if known {
            let kind: &'static str = match kind {
                "conversation" => "conversation",
                "session" => "session",
                "original" => "original",
                "attempt" => "attempt",
                "turn" => "turn",
                "delivery" => "delivery",
                "consultation" => "consultation",
                "module" => "module",
                _ => "goal",
            };
            self.dirty.insert((kind, id.to_string()));
        }
    }

    fn adopt(&mut self, kind: &str, id: &str, body: &Value) -> Result<(), CoreError> {
        let v = body.clone();
        match kind {
            "conversation" => {
                let conv: crate::model::Conversation = serde_json::from_value(v)?;
                // What is made here comes after its last Stop.
                self.state.counter = self.state.counter.max(conv.fence.unwrap_or(0));
                self.put_conversation(conv);
            }
            "session" => self.put_session(serde_json::from_value(v)?),
            // History, not an arrival: an imported goal's wait stays as it
            // was (a genuinely new return is queued by
            // `consultation_return` below, which does wake it).
            "original" => self.store_original(serde_json::from_value(v)?),
            "attempt" => self.put_attempt(serde_json::from_value(v)?),
            "turn" => self.put_turn(serde_json::from_value(v)?),
            "delivery" => {
                let d: Delivery = serde_json::from_value(v)?;
                // No attempt of it is numbered again either.
                if let DeliveryState::Uncertain { revision, .. } = d.state {
                    self.state.counter = self.state.counter.max(revision);
                }
                self.put_delivery(d);
            }
            "consultation" => self.put_consultation(serde_json::from_value(v)?),
            "goal" => self.put_goal(serde_json::from_value(v)?),
            "module" => {
                let m: ModuleRecord = serde_json::from_value(v)?;
                if super::module::record_id(&m.conversation, &m.module) != id {
                    return Err(CoreError::Import(format!(
                        "module {id} names another record"
                    )));
                }
                self.put_module(id.to_string(), m);
                // A record id carries no counter.
                return Ok(());
            }
            other => {
                return Err(CoreError::Import(format!(
                    "unknown document kind {other} ({id})"
                )));
            }
        }
        // Counters continue past every imported id, so this core never
        // reissues one.
        if let Some(n) = crate::ids::made_as(id) {
            self.state.counter = self.state.counter.max(n);
        }
        Ok(())
    }

    /// Compares the conversation here with the bundle (R2 "verify"): every
    /// document present and identical. Returns the discrepancies (empty
    /// when clean).
    pub fn verify_conversation(
        &self,
        bundle: &ConversationBundle,
    ) -> Result<Vec<String>, CoreError> {
        let mut out = Vec::new();
        if !bundle.intact() {
            out.push("bundle digest does not match its documents".to_string());
        }
        let here = match self.conversation_docs(&bundle.conversation) {
            Ok(d) => d,
            Err(CoreError::UnknownConversation(_)) => {
                out.push("conversation missing".into());
                return Ok(out);
            }
            Err(e) => return Err(e),
        };
        for (kind, ids) in &bundle.docs {
            for (id, body) in ids {
                match here.get(kind).and_then(|m| m.get(id)) {
                    None => out.push(format!("{kind} {id} lost")),
                    Some(v) if v != body && !self.covers(kind, id, body, &bundle.docs) => {
                        out.push(format!("{kind} {id} changed"));
                    }
                    Some(_) => {}
                }
            }
        }
        // A return the record lists and nobody holds is a lost result.
        for c in self.state.consultations.values() {
            let listed = c.commission.as_ref().map_or(&[][..], |m| &m.returns);
            for id in listed.iter().filter(|_| c.from == bundle.conversation) {
                if !self.state.originals.contains_key(id) {
                    out.push(format!("return {id} of consultation {} lost", c.id));
                }
            }
        }
        // The returns the bundle does not know of stay with their commission.
        let returns: Vec<OriginalId> = bundle
            .docs
            .get("consultation")
            .into_iter()
            .flatten()
            .filter_map(|(id, body)| {
                let here = self.state.consultations.get(&ConsultationId::new(id))?;
                let theirs = serde_json::from_value::<Consultation>(body.clone()).ok()?;
                Some(unmatched(here, &theirs))
            })
            .flatten()
            .collect();
        for (kind, ids) in &here {
            for id in ids.keys() {
                if !bundle.docs.get(kind).is_some_and(|m| m.contains_key(id))
                    && (kind != "original" || !returns.iter().any(|r| &r.0 == id))
                {
                    out.push(format!("{kind} {id} duplicated or added"));
                }
            }
        }
        Ok(out)
    }

    /// Whether the consultation here has all the bundle's copy says: an
    /// import never moves it back.
    fn covers(&self, kind: &str, id: &str, body: &Value, docs: &Docs) -> bool {
        let here = self.state.consultations.get(&ConsultationId::new(id));
        let theirs = serde_json::from_value::<Consultation>(body.clone()).ok();
        kind == "consultation"
            && here.zip(theirs).is_some_and(|(here, theirs)| {
                let closed = here.state != ConsultationState::Open;
                (here.chain_revoked || !theirs.chain_revoked)
                    && (here.withdrawn || !theirs.withdrawn)
                    && (closed || theirs.state == ConsultationState::Open)
                    && ((closed && here.chain_revoked) || unmatched(&theirs, here).is_empty())
                    && self.agree(here, &theirs, docs).is_ok()
            })
    }

    /// The evidence taken for a handover that ended (activation or retirement).
    fn forget_evidence(&mut self, conversation: &ConversationId) {
        self.handover_evidence.remove(conversation);
        self.yield_requested.remove(conversation);
    }

    /// After the flip, on the incoming engine: releases the handover holds
    /// and starts the session's worker; the conversation runs here now.
    pub fn activate_conversation(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        owner: &str,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.forget_evidence(conversation);
            let mut conv = core.conversation(conversation)?;
            conv.owner = owner.to_string();
            let session = conv.session.clone();
            core.put_conversation(conv);
            for id in core.handover_holds(conversation) {
                core.drop_hold(&id);
                core.emit(EventKind::Hold {
                    hold: id,
                    change: "released".into(),
                });
            }
            // A timed retry the history holds (a provider's reset, the
            // core's backoff) is scheduled here too: the hook it binds is
            // refused until then, so nothing else would take the goal up
            // (#1823 review). Other goals behave as before the change.
            if matches!(
                core.history_wait(conversation),
                super::control::HistoryWait::Retry { .. }
            ) {
                core.arm_resume(conversation);
            }
            if let Some(sid) = session {
                if let Some(s) = core.state.sessions.get(&sid).cloned() {
                    // The host starts no second worker for a session.
                    if s.state != SessionState::Archived {
                        core.effect(super::Effect::Start {
                            session: sid,
                            harness: s.harness,
                        });
                    }
                }
            }
            Ok(())
        })
    }

    /// After the flip, on the outgoing engine: the conversation stays held
    /// here forever (a dormant copy, replaced by a later import) and its
    /// worker ends, so the native session has one writer: the new owner.
    pub fn retire_conversation(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        owner: &str,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.place_dormant(now, conversation, "moved to another engine")?;
            core.release_handover_holds(now, conversation)?;
            core.forget_evidence(conversation);
            let mut conv = core.conversation(conversation)?;
            conv.owner = owner.to_string();
            let session = conv.session.clone();
            core.put_conversation(conv);
            if let Some(sid) = session {
                core.effect(super::Effect::End {
                    session: sid.clone(),
                    restart: false,
                });
                core.links.remove(&sid);
                core.failures.remove(&sid);
            }
            Ok(())
        })
    }

    /// True when the conversation is a dormant copy of this core.
    pub fn is_retired(&self, conversation: &ConversationId, local_owner: &str) -> bool {
        self.state
            .conversations
            .get(conversation)
            .is_some_and(|c| c.owner != local_owner)
    }

    /// Returns queued here for conversations this core gave away: their
    /// owner must receive them through the ingress journal.
    pub fn outbound_returns(&self, local_owner: &str) -> Vec<OutboundReturn> {
        let mut out: Vec<(&Original, OutboundReturn)> = self
            .state
            .originals
            .values()
            .filter(|o| o.phase == Phase::Queued && self.is_retired(&o.conversation, local_owner))
            .filter(|o| matches!(o.author, Author::Conversation { .. }))
            .filter_map(|o| {
                let consultation = o.consultation.clone()?;
                let c = self.state.consultations.get(&consultation);
                // A question to it is no return.
                if c.is_some_and(|c| c.from != o.conversation) {
                    return None;
                }
                // Only the last one says where the commission stands: an
                // earlier one left it open.
                let last = c.is_none_or(|c| c.last_return().is_none_or(|r| *r == o.id));
                let state = match c {
                    _ if !last => CommissionState::Answered,
                    Some(c) => c.stand(),
                    None => CommissionState::Done,
                };
                let ret = OutboundReturn {
                    conversation: o.conversation.clone(),
                    answer: c.filter(|_| last).and_then(|c| c.answer.clone()),
                    state,
                    consultation,
                    text: o.text.clone(),
                    project: o.project.clone(),
                    original: o.id.clone(),
                };
                Some((o, ret))
            })
            .collect();
        // Oldest first: the one that closes it comes last.
        out.sort_by_key(|(o, _)| (o.receipts.reception, o.id.clone()));
        out.into_iter().map(|(_, r)| r).collect()
    }

    /// A consultation return carried from the other engine: closes the
    /// consultation here and queues its return original, exactly as a
    /// local answer would, and keeps the answer as authored (`answer`,
    /// carried with it) on the consultation. A second delivery changes
    /// nothing. `key` is what the return is known by, in the same step
    /// (#1728): a ledger's event finds it again, and one born elsewhere keeps
    /// its id. `state`: what it says of the commission; only one that closes it
    /// closes the consultation, and any other is given to its owner and leaves
    /// it open. One born elsewhere for a commission closed meanwhile is given
    /// too, and opens nothing. `told`: its text, with its provenance.
    pub fn receive_consultation_return(
        &mut self,
        now: Timestamp,
        consultation: &ConsultationId,
        told: &Told,
        answer: Option<String>,
        key: Option<ReturnKey>,
        state: CommissionState,
    ) -> Result<Option<OriginalId>, CoreError> {
        self.run(now, |core| {
            let Some(mut c) = core.state.consultations.get(consultation).cloned() else {
                return Ok(None);
            };
            let known = match &key {
                Some(ReturnKey::Event(event)) => core
                    .state
                    .dedup
                    .contains_key(&(c.from.clone(), event.clone())),
                Some(ReturnKey::Given(id)) => core.state.originals.contains_key(id),
                None => false,
            };
            if known {
                return Ok(None);
            }
            if c.state != ConsultationState::Open {
                let given = matches!(key, Some(ReturnKey::Given(_)));
                return Ok(given.then(|| core.keep_evidence(c, told, key)).flatten());
            }
            c.answer = answer;
            core.put_consultation(c);
            Ok(core.give_result(consultation, told, state, key))
        })
    }

    /// The holds of a conversation (observation for the handover driver).
    pub fn holds_of(&self, conversation: &ConversationId) -> Vec<Hold> {
        self.state
            .holds
            .values()
            .filter(|h| matches!(&h.scope, HoldScope::Conversation { id } if id == conversation))
            .cloned()
            .collect()
    }
}

/// The provenance of a return that comes along in a handover, as the package
/// of whoever gave it (`c`) carries it.
fn carried(c: &Consultation, id: &OriginalId, text: &str) -> Provenance {
    Provenance::of(Born::Carried {
        mark: c.commission.as_ref().and_then(|m| m.marks.get(id)),
        text,
    })
}
