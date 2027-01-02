//! Commissions: work handed over and not forgotten. The record is the
//! consultation, extended ([`Commission`]); nothing runs beside it.
//!
//! | State | The daimon's own ways out |
//! |---|---|
//! | `asked` | the answer; its check date tells whoever asked; `report` settles it |
//! | `answered` (no report) | `report` of either side; a check reminds the executor |
//! | `progress` | the same |
//! | `blocked` | any later answer or report; `report` of whoever asked |
//! | `done`, `declined` | closed; `report` declined of whoever asked still withdraws it while its executor is not done |
//!
//! Three things end external work, and all of them come back as the same
//! result: a mark the core checks (a file, a unit, a time; [`super::wait`]),
//! a task of the harness that the adapter reports, and the answer or report
//! of another conversation.
//!
//! A check is a date on the record, read by the core's one clock. Checks are
//! spaced ever wider and counted over the whole life of the commission; at
//! the limit it is `blocked` and shown to the human, and is not checked
//! again. None of it resets the loop brake.

use std::collections::BTreeSet;

use super::Incoming;
use super::handover::ReturnKey;
use super::wait::{Conditions, LONGEST, Waiter, every};
use super::{Core, turns::CORRECTIONS};
use crate::contract::{ControllerRefusal, ControllerReply, TaskEnded, WaitCondition};
use crate::declaration;
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, OriginalId, Timestamp, TurnId};
use crate::model::{
    Attachment, AttemptState, AttemptVia, Audience, Author, Commission, CommissionState,
    ConsultScope, Consultation, ConsultationState, Conversation, InputKind, Obligation,
    ObligationState, Original, Phase, Producer, ProjectMark, Receipts, Report, ReportState,
    ResultPart, ReturnAddress, Surface, SurfaceEnvelope, TakenOff, TaskEnd, Turn, TurnKind,
    TurnResult, TurnState, Visibility, Wait, WaitBy, WakeClass, WakeOn, short_time,
};
use crate::provenance::{Born, Provenance, Told};

/// The longest a check is put off.
const CHECK_MAX: u64 = 24 * 60 * 60 * 1000;
/// The longest name of a worker.
const LABEL_MAX: usize = 120;
/// The end of a task the harness only stopped listing.
const UNTOLD: &str = "the harness no longer lists it, and did not say how it ended";
/// The longest text of a report.
const REPORT_MAX: usize = 16 * 1024;
/// Why a private commission is blocked, for the human.
const PRIVATE: &str =
    "what was said is private between the two conversations; this one was told why.";
/// The last word of one the person answered.
const ANSWERED: &str = "The person answered it.";
/// How much of a question a reminder repeats.
const QUOTED: usize = 300;
/// What is shown to the human of a blocked commission's words, in characters.
const SHOWN: usize = 1_000;
/// Why a report no turn carries has no revision.
const REPORTED_APART: &str = "it was reported apart from the turn that worked on it";
/// The key of a reminder to an executor, before the commission's id.
const REMINDER: &str = "reminder:";

/// A commission as one of its sides names it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Side {
    /// This conversation asked for it, or started the worker.
    Asked(ConsultationId),
    /// This conversation serves it, asked by another one here.
    Served(ConsultationId),
    /// This conversation serves it, asked through another entry.
    Owed(OriginalId),
}

/// A request to this conversation, not the return of one of its own.
pub(crate) fn is_request(o: &Original) -> bool {
    o.consultation.is_some() && o.obligation.is_some()
}

/// A request of another entry's conversation: its id there.
pub(super) fn outside_request(o: &Original) -> Option<&str> {
    match &o.author {
        Author::Session { request, .. } => Some(request),
        _ => None,
    }
}

/// Whether nothing works on it, nor will by itself.
pub(super) fn rests(o: &Original) -> bool {
    o.phase.is_terminal() || matches!(o.phase, Phase::Unanswered { .. })
}

pub(super) fn is_reminder(o: &Original) -> bool {
    o.dedup.as_deref().is_some_and(|d| d.starts_with(REMINDER))
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// What a turn said of a commission it served: its last report there, else
/// the declaration its answer carries, else nothing. The three ways to say
/// "finished" have this one meaning from here on.
pub(crate) fn said(
    reports: &[Report],
    turn: &TurnId,
    texts: &[String],
    names: &[&str],
    request: &str,
) -> (CommissionState, Vec<String>) {
    let of: Vec<&Report> = reports
        .iter()
        .filter(|r| r.turn.as_ref() == Some(turn))
        .collect();
    let lines = of.iter().map(|r| r.line()).collect();
    if let Some(last) = of.last() {
        return (last.state.into(), lines);
    }
    let state = texts
        .iter()
        .filter_map(|t| declaration::split(t).1)
        .next_back()
        .and_then(|d| declaration::disposition(Some(&d), names, &[request]))
        .map_or(CommissionState::Answered, declared);
    (state, lines)
}

/// The one meaning of a declared disposition.
fn declared(d: declaration::Disposition) -> CommissionState {
    match d {
        declaration::Disposition::Completed => CommissionState::Done,
        declaration::Disposition::Progress => CommissionState::Progress,
        declaration::Disposition::FinalUnconfirmed => CommissionState::Answered,
    }
}

impl Core {
    // ---- the clock ------------------------------------------------------

    /// Whether something may be done for a commission of this conversation:
    /// it is served here, not stopped, and not a copy under a handover.
    pub(crate) fn commission_runs(&self, conversation: &ConversationId) -> bool {
        self.state.conversations.contains_key(conversation)
            && !self.stopped(conversation)
            && !self.paused(conversation)
            && self.handover_holds(conversation).is_empty()
    }

    /// When a commission is checked next, after so many checks: each time
    /// twice as late.
    fn check_after(&self, m: &mut Commission, checks: u32) -> Timestamp {
        m.counted_from = Some(self.now);
        let base = self.config.consultation_deadline_ms.max(1);
        let spaced = base.saturating_mul(1u64 << checks.min(32));
        self.now.plus(spaced.min(CHECK_MAX.max(base)))
    }

    /// The commissions whose check date came.
    pub(crate) fn check_commissions(&mut self) {
        // By the clock of whoever is to do it, which stands still in a pause.
        let from = |m: Option<&Commission>, at| m.and_then(|m| m.counted_from).unwrap_or(at);
        let asked: Vec<Consultation> = self
            .state
            .idx
            .asked
            .iter()
            .filter_map(|cid| self.state.consultations.get(cid))
            .filter(|c| self.due(&c.to, from(c.commission.as_ref(), c.opened_at), c.deadline))
            .cloned()
            .collect();
        for c in asked {
            self.check_asked(c);
        }
        let owed: Vec<OriginalId> = self
            .state
            .idx
            .owed
            .iter()
            .filter(|oid| {
                let o = self.state.originals.get(oid);
                o.is_some_and(|o| {
                    let (m, received) = (o.commission.as_ref(), o.receipts.reception);
                    m.and_then(|m| m.check_at)
                        .is_some_and(|at| self.due(&o.conversation, from(m, received), at))
                })
            })
            .cloned()
            .collect();
        for oid in owed {
            self.check_owed(&oid);
        }
    }

    /// The check of a commission this conversation asked for.
    fn check_asked(&mut self, mut c: Consultation) {
        // Not sent yet: it is sent or expires by itself (`engine::held`).
        if c.held().is_some() {
            return;
        }
        // What waits for the person was asked of nobody: no Stop ends it.
        if c.chain_revoked && c.wait().is_none() && !for_person(&c) {
            return self.lapse(c);
        }
        let mut m = c.commission.clone().unwrap_or_default();
        if m.state == CommissionState::Blocked
            || m.ended.is_some()
            || !self.commission_runs(&c.from)
        {
            return;
        }
        let id = c.id.0.clone();
        let here = self.state.conversations.contains_key(&c.to) && c.wait().is_none();
        // Nobody has read the last check yet, or its executor waits for work
        // of its own, whose end wakes it: put off, not counted.
        if self.goal_waits_for(&c)
            || self.unread_check(&c.from, &format!("check:{id}:{}", m.checks))
            || (here
                && (self.unread_check(&c.to, &format!("{REMINDER}{id}:{}", m.checks))
                    || self.works_for(&c.to, &id)))
        {
            c.deadline = self.check_after(&mut m, 0);
            c.commission = Some(m);
            return self.put_consultation(c);
        }
        m.checks += 1;
        m.checked_at = Some(self.now);
        let (checks, state) = (m.checks, m.state);
        if checks >= self.config.commission_checks {
            m.state = CommissionState::Blocked;
            c.commission = Some(m);
            self.put_consultation(c.clone());
            return self.checks_ran_out(&c);
        }
        c.deadline = self.check_after(&mut m, checks);
        c.commission = Some(m);
        self.put_consultation(c.clone());
        // One nobody works on any more is its executor's to finish.
        if here && self.state.originals.get(&c.request).is_some_and(rests) {
            let request = c.request.clone();
            let m = c.commission.unwrap_or_default();
            return self.remind(&request, &id, &m);
        }
        // Neither is one answered from outside this core: its own entry reminds
        // it, or the ledger pass asks the old engine once more.
        if c.wait().is_none() && c.last_return().is_some() {
            return self.commission_moved(&c.from, &id, state);
        }
        let text = self.check_text(&c, checks);
        self.queue_message(
            &c,
            text,
            Author::Core,
            WakeClass::Routine,
            Some(format!("check:{id}:{checks}")),
        );
    }

    /// A task of the harness the goal is parked for, or was a moment ago:
    /// that wait has a deadline of its own, which asks the same.
    fn goal_waits_for(&self, c: &Consultation) -> bool {
        let background = |w: &Wait| matches!(w.on, WakeOn::Background { .. });
        c.wait().is_some_and(background)
            && (self.goal_woken(&c.from)
                || self
                    .state
                    .goals
                    .get(&c.from)
                    .and_then(|g| g.waiting.as_ref())
                    .is_some_and(background))
    }

    /// The consultation of a chain the human stopped: it is over, and says so
    /// once, as before.
    fn lapse(&mut self, mut c: Consultation) {
        if let Some(last) = c.last_return().cloned() {
            if let Some(m) = c.commission.as_mut() {
                m.state = CommissionState::Declined;
            }
            return self.close(c, last);
        }
        // Outside this core (#1728) the other engine still holds the
        // request: a later answer comes as a session result, unless a Stop
        // withdrew it.
        let text = if self.state.conversations.contains_key(&c.to) {
            "The consultation expired without an answer."
        } else {
            "No answer yet. Unless a Stop withdrew it, it is still asked; a later answer comes as a session result."
        };
        let author = Author::Conversation {
            id: self.asked_as(&c),
        };
        let rid = self.queue_message(&c, text.into(), author, WakeClass::Evidence, None);
        c.state = ConsultationState::Expired { original: rid };
        let consultation = c.id.clone();
        self.put_consultation(c);
        self.emit(EventKind::ConsultationClosed { consultation });
    }

    /// What whoever asked reads at a check date.
    fn check_text(&self, c: &Consultation, checks: u32) -> String {
        let of = self.config.commission_checks;
        let (id, next) = (&c.id, short_time(c.deadline));
        let head = format!(
            "[core] Check {checks} of {of} of commission {id}, {}",
            self.named(c)
        );
        let ways = format!(
            "It is checked again at {next}. If it no longer matters, or you have what you need, call report with commission {id}, state done or declined."
        );
        if let Some(w) = c.wait() {
            return format!(
                "{head}: it has not ended ({}). Look at how it goes; its end still comes back by itself. {ways}",
                w.awaited()
            );
        }
        let last = self.last_word(c);
        format!(
            "{head}: not finished. {last} To ask again, consult it once more and name {id}. {ways}"
        )
    }

    /// The last sign of work of a commission, and what holds whom it was asked
    /// to, for whoever asked.
    fn last_word(&self, c: &Consultation) -> String {
        let sign = self.last_sign(c);
        match self.held_there(&c.to, Some(c), "Requests that wait there") {
            Some(held) => format!("{sign} {held}"),
            None => sign,
        }
    }

    fn last_sign(&self, c: &Consultation) -> String {
        let given = c
            .last_return()
            .and_then(|r| self.state.originals.get(r))
            .map(|r| short_time(r.receipts.reception));
        if let Some(at) = given {
            return format!(
                "Its last answer came at {at} and did not say it was done ({}).",
                c.stand().as_str()
            );
        }
        match self.state.originals.get(&c.request).map(|o| &o.phase) {
            Some(Phase::Queued) => "It waits in the other conversation's queue.".into(),
            Some(Phase::Submitting | Phase::Accepted) => "It is being worked on.".into(),
            Some(Phase::RetainedUnsent { retry_at, .. }) => format!(
                "The other conversation cannot work now; it is tried again at {}.",
                short_time(*retry_at)
            ),
            _ => format!("There is no word since {}.", short_time(c.opened_at)),
        }
    }

    /// Who a commission was asked to, as its owner knows them: one kept for a
    /// project is known to its own parent only.
    fn asked_as(&self, c: &Consultation) -> ConversationId {
        let at = self.address_of(&c.to);
        if at == c.from { c.to.clone() } else { at }
    }

    /// How one that waits for the person is named to them.
    fn item_name(&self, c: &Consultation) -> String {
        let own = c.commission.as_ref().and_then(|m| m.label.clone());
        own.filter(|_| for_person(c)).unwrap_or_else(|| {
            if c.visibility == Visibility::Private {
                format!("asked to {}", self.asked_as(c))
            } else {
                self.named(c)
            }
        })
    }

    /// How a commission is named to its owner.
    fn named(&self, c: &Consultation) -> String {
        match (&c.commission, c.wait()) {
            (Some(Commission { label: Some(l), .. }), None) => format!("«{l}»"),
            (Some(Commission { label: Some(l), .. }), Some(_)) => format!("your worker «{l}»"),
            (_, Some(w)) => format!("your wait «{}»", clip(&w.reason, LABEL_MAX)),
            _ => format!(
                "asked to {} («{}»)",
                self.asked_as(c),
                clip(&c.question, 80)
            ),
        }
    }

    /// The checks ran out: `blocked`, told to its owner and shown to the
    /// human once. Nothing more is checked; whatever still comes reopens it.
    fn checks_ran_out(&mut self, c: &Consultation) {
        let (id, checks) = (&c.id, c.commission.as_ref().map_or(0, |m| m.checks));
        let named = self.named(c);
        let rest = c.wait().map_or_else(
            || format!("{} An answer that still comes reopens it. You can consult it again,", self.last_word(c)),
            |w| {
                format!(
                    "What marks its end ({}) is still looked at, once an hour until {}, and comes back if it happens. You can look for yourself,",
                    w.awaited(),
                    short_time(w.since.plus(LONGEST))
                )
            },
        );
        let text = format!(
            "[core] Commission {id}, {named}, is blocked: checked {checks} times and not finished. It is not checked again. {rest} or close it with report (commission {id}, state done or declined)."
        );
        self.queue_message(
            c,
            text,
            Author::Core,
            WakeClass::Routine,
            Some(format!("check:{id}:{checks}")),
        );
        self.show(c, &format!("checked {checks} times and not finished"));
    }

    /// Shows a blocked commission to the human, at its owner's home.
    /// What two conversations agreed to keep between them is not repeated.
    fn show(&mut self, c: &Consultation, why: &str) {
        let text = self.blocked_text(c, why);
        self.notice_home(&c.from, c.original.iter().cloned().collect(), text);
    }

    fn blocked_text(&self, c: &Consultation, why: &str) -> String {
        if c.visibility == Visibility::Private {
            format!(
                "Blocked: commission {}, asked to {}. What was said is private between the two conversations; this one was told why.",
                c.id,
                self.asked_as(c)
            )
        } else {
            format!("Blocked: commission {}, {}: {}", c.id, self.named(c), why)
        }
    }

    /// The commissions of a conversation that are blocked now, oldest first:
    /// what was opened for the person, and what waits for somebody else.
    #[must_use]
    pub fn blocked_commissions(&self, conv: &ConversationId) -> Vec<Blocked> {
        let blocked = self.blocked(conv);
        let shared = |n: &str| blocked.iter().filter(|c| number(&c.id) == n).count() > 1;
        blocked
            .iter()
            .map(|c| {
                let short = number(&c.id);
                Blocked {
                    id: c.id.clone(),
                    number: if short.is_empty() || shared(short) {
                        c.id.0.clone()
                    } else {
                        short.to_string()
                    },
                    what: self.item_name(c),
                    why: if c.visibility == Visibility::Private {
                        PRIVATE.to_string()
                    } else {
                        self.why_blocked(c)
                    },
                    for_person: for_person(c),
                }
            })
            .collect()
    }

    /// Whether something that was opened for the person is open there.
    pub(crate) fn waits_for_person(&self, conv: &ConversationId) -> bool {
        self.blocked(conv).into_iter().any(for_person)
    }

    fn blocked(&self, conv: &ConversationId) -> Vec<&Consultation> {
        // What one kept for a project needs of the person is asked here too.
        let at = self.family(conv);
        let mut blocked: Vec<&Consultation> = self
            .state
            .consultations
            .values()
            .filter(|c| at.contains(&c.from) && c.state == ConsultationState::Open)
            .filter(|c| c.stand() == CommissionState::Blocked)
            .collect();
        blocked.sort_by(|a, b| (a.opened_at, &a.id).cmp(&(b.opened_at, &b.id)));
        blocked
    }

    /// The `report` call that opens what waits for the person: one more
    /// blocked commission of the conversation, asked of nobody else. The same
    /// words while it is open are the same item, with its new reason.
    pub(crate) fn for_person(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        what: &str,
        why: &str,
    ) -> ControllerReply {
        let (what, why) = (what.trim(), why.trim());
        if what.is_empty()
            || what.chars().count() > LABEL_MAX
            || what.chars().any(char::is_control)
            || why.is_empty()
            || why.len() > REPORT_MAX
        {
            return ControllerReply::Refused {
                reason: ControllerRefusal::InvalidArguments,
            };
        }
        let same = |c: &&Consultation| {
            for_person(c) && c.commission.as_ref().and_then(|m| m.label.as_deref()) == Some(what)
        };
        let open = self.blocked(&conv.id).into_iter().find(same);
        let cid = if let Some(cid) = open.map(|c| c.id.clone()) {
            cid
        } else {
            let serves = live.and_then(|t| self.served_by(t));
            self.open_own(&conv.id, Some(what), serves, (None, None), None, None)
        };
        self.settle(&cid, ReportState::Blocked, why);
        let mut note = format!(
            "Commission {cid} waits for the person and was shown to them; it stays in their /pending. Nobody is reminded of it. Close it with report (commission {cid}, state done or declined) once it is resolved; the person can also take it off, and you are told with your next turn."
        );
        let others: Vec<String> = self
            .person_items(&conv.id)
            .into_iter()
            .filter(|(id, _)| *id != cid)
            .map(|(id, what)| format!("{id} «{what}»"))
            .collect();
        if !others.is_empty() {
            note = format!("{note} Also open for them: {}.", others.join(", "));
        }
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid),
            topic: None,
            note: Some(note),
        }
    }

    /// What this conversation opened for the person and is still open.
    pub(crate) fn person_items(&self, conv: &ConversationId) -> Vec<(ConsultationId, String)> {
        self.blocked(conv)
            .into_iter()
            .filter(|c| for_person(c))
            .filter_map(|c| Some((c.id.clone(), c.commission.as_ref()?.label.clone()?)))
            .collect()
    }

    /// The person takes a blocked commission off their list, by the number
    /// it is listed with or its id, also under a Stop: it is closed as done,
    /// and the conversation learns of it with its next turn. `None`: no such
    /// one waits here.
    pub fn take_off(
        &mut self,
        now: Timestamp,
        conv: &ConversationId,
        item: &str,
    ) -> Result<Option<Blocked>, CoreError> {
        let text = "The person took it off their list.";
        self.end_item(now, conv, item, ReportState::Done, text)
    }

    /// The same, for one the person does not want any more: it is closed as
    /// declined, and what was asked of another conversation is withdrawn.
    pub fn cancel_item(
        &mut self,
        now: Timestamp,
        conv: &ConversationId,
        item: &str,
    ) -> Result<Option<Blocked>, CoreError> {
        let text = "The person cancelled it.";
        self.end_item(now, conv, item, ReportState::Declined, text)
    }

    fn end_item(
        &mut self,
        now: Timestamp,
        conv: &ConversationId,
        item: &str,
        state: ReportState,
        text: &str,
    ) -> Result<Option<Blocked>, CoreError> {
        self.run(now, |core| {
            let Some(found) = core.blocked_item(conv, item) else {
                return Ok(None);
            };
            if let Some(mut c) = core.state.consultations.get(&found.id).cloned() {
                let mut m = c.commission.take().unwrap_or_default();
                m.taken_off = Some(TakenOff {
                    at: core.now,
                    told: None,
                });
                c.commission = Some(m);
                core.put_consultation(c);
            }
            core.settle(&found.id, state, text);
            Ok(Some(found))
        })
    }

    /// The person's message `incoming` answers one that waits for them: it is
    /// received as any other of theirs, quoting what it answers, and in the
    /// same write what the daimon opened for them is closed as answered. Work
    /// of others stays until its daimon closes it: an answer does not finish
    /// it. `None`: no such one waits here, and nothing was received.
    pub fn answer_item(
        &mut self,
        now: Timestamp,
        conv: &ConversationId,
        item: &str,
        mut incoming: Incoming,
    ) -> Result<Option<(Blocked, bool)>, CoreError> {
        self.run(now, |core| {
            let Some(found) = core.blocked_item(conv, item) else {
                return Ok(None);
            };
            let closes = core.state.consultations.get(&found.id).is_some_and(for_person);
            let stands = if closes {
                "it is closed with this answer; if you still need something from me, open it again with report"
            } else {
                "it stays open: close it with report when it is resolved"
            };
            incoming.kind = InputKind::QuotedReply {
                quoted: format!(
                    "Commission {}, which waited for me in /pending ({stands}): {}: {}",
                    found.id, found.what, found.why
                ),
            };
            core.receive(now, incoming)?;
            if closes {
                core.settle(&found.id, ReportState::Done, ANSWERED);
            }
            Ok(Some((found, closes)))
        })
    }

    /// The one that waits for the person here with that number or id.
    #[must_use]
    pub fn blocked_item(&self, conv: &ConversationId, item: &str) -> Option<Blocked> {
        let mut waiting = self.blocked_commissions(conv).into_iter();
        waiting.find(|b| b.number == item || b.id.0 == item)
    }

    /// What waited for the person here and does not any more, newest first,
    /// with how each one ended.
    #[must_use]
    pub fn settled_items(&self, conv: &ConversationId) -> Vec<Settled> {
        let limit = self.config.commission_checks;
        let at = self.family(conv);
        let mut ended: Vec<Settled> = self
            .state
            .consultations
            .values()
            .filter(|c| at.contains(&c.from) && c.state != ConsultationState::Open)
            .filter_map(|c| {
                let m = c.commission.as_ref()?;
                let asked = m.reports.iter().rfind(|r| r.state == ReportState::Blocked);
                if !for_person(c) && m.taken_off.is_none() && asked.is_none() && m.checks < limit {
                    return None;
                }
                let last = m.reports.last();
                let (how, word) = match (&m.taken_off, last) {
                    (Some(_), _) if m.state == CommissionState::Declined => {
                        (Ended::Cancelled, None)
                    }
                    (Some(_), _) => (Ended::Done, None),
                    (None, Some(r)) if r.text == ANSWERED => (Ended::Answered, None),
                    (None, Some(r)) if CommissionState::from(r.state).closes() => {
                        (Ended::Closed, Some(r.text.clone()))
                    }
                    (None, _) => (Ended::Closed, None),
                };
                let private = c.visibility == Visibility::Private;
                Some(Settled {
                    id: c.id.clone(),
                    what: self.item_name(c),
                    why: if private {
                        Some(PRIVATE.to_string())
                    } else {
                        asked.map(|r| r.text.clone())
                    },
                    how,
                    word: word.filter(|_| !private),
                    at: last.map_or(c.opened_at, |r| r.at),
                })
            })
            .collect();
        ended.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
        ended
    }

    /// Whether a turn told its model nothing of what the core added to it, as
    /// far as is known.
    pub(super) fn told_nothing(&self, turn: &TurnId) -> bool {
        self.state.turns.get(turn).is_some_and(|t| match &t.state {
            TurnState::Withdrawn => true,
            TurnState::Finished { result, .. } => match result {
                TurnResult::RefusedBeforeWork { .. } | TurnResult::Uncertain => true,
                TurnResult::Interrupted { .. } => !self.heard(t),
                TurnResult::Completed { .. } => false,
            },
            _ => false,
        })
    }

    /// What the person took off their list since this conversation's last
    /// turn, for the turn that starts now. A turn that never did its work, or
    /// whose end is not known, told nothing; one that was cut told it only if
    /// its harness had read the message that carries it ([`Core::heard`]).
    pub(crate) fn taken_off_note(
        &mut self,
        conv: &ConversationId,
        turn: &TurnId,
    ) -> Option<String> {
        let unheard = |t: &TurnId| self.told_nothing(t);
        let mut news: Vec<Consultation> = self
            .state
            .consultations
            .values()
            .filter(|c| &c.from == conv)
            .filter(|c| {
                let off = c.commission.as_ref().and_then(|m| m.taken_off.as_ref());
                off.is_some_and(|off| off.told.as_ref().is_none_or(unheard))
            })
            .cloned()
            .collect();
        if news.is_empty() {
            return None;
        }
        news.sort_by(|a, b| a.id.cmp(&b.id));
        let named = |cancelled: bool| {
            let of = |c: &&Consultation| {
                let state = c.commission.as_ref().map(|m| m.state);
                (state == Some(CommissionState::Declined)) == cancelled
            };
            let name = |c: &Consultation| format!("commission {}, {}", c.id, self.named(c));
            let named: Vec<String> = news.iter().filter(of).map(name).collect();
            named.join("; ")
        };
        let mut said = Vec::new();
        let (done, cancelled) = (named(false), named(true));
        if !done.is_empty() {
            said.push(format!("the person took off their list, as done: {done}."));
        }
        if !cancelled.is_empty() {
            said.push(format!(
                "the person cancelled, and does not want done: {cancelled}."
            ));
        }
        for mut c in news {
            if let Some(off) = c.commission.as_mut().and_then(|m| m.taken_off.as_mut()) {
                off.told = Some(turn.clone());
            }
            self.put_consultation(c);
        }
        Some(format!(
            "\n[core: {} It is closed. They said nothing else of it: check what you need before you rely on it.]",
            said.join(" ")
        ))
    }

    /// Whether a turn's harness is known to have read its last message, the one
    /// that carries what the core adds. A continuation has no message, so
    /// nothing proves it.
    fn heard(&self, turn: &Turn) -> bool {
        let given = self.attempts_of(&turn.id);
        let last = turn.originals.iter().rev().find_map(|o| {
            given
                .iter()
                .find(|a| &a.original == o && a.via == AttemptVia::Submit)
        });
        last.is_some_and(|a| a.state == AttemptState::Incorporated)
    }

    /// Why it is blocked: what the last report says, else that its checks ran
    /// out, else what whoever serves it answered, without what the person
    /// wrote since the question ([`Core::queue_return`] adds it for its owner).
    fn why_blocked(&self, c: &Consultation) -> String {
        let Some(m) = &c.commission else {
            return String::new();
        };
        let reported = m.reports.last();
        if let Some(r) = reported.filter(|r| r.state == ReportState::Blocked) {
            return r.text.clone();
        }
        let given = m.returns.last().and_then(|r| self.state.originals.get(r));
        match given {
            Some(answer) if m.checks < self.config.commission_checks => {
                let authored = answer.text.split(CORRECTIONS).next();
                authored.unwrap_or_default().to_string()
            }
            _ => format!("checked {} times and not finished", m.checks),
        }
    }

    /// An earlier check's message that nobody read yet.
    fn unread_check(&self, conversation: &ConversationId, key: &str) -> bool {
        self.state
            .dedup
            .get(&(conversation.clone(), Producer::Own, key.to_string()))
            .and_then(|o| self.state.originals.get(o))
            .is_some_and(|o| !rests(o))
    }

    /// Whether external work of this conversation, registered for that
    /// commission, still runs and was not given up.
    fn works_for(&self, conversation: &ConversationId, id: &str) -> bool {
        self.state
            .idx
            .asked
            .iter()
            .filter_map(|cid| self.state.consultations.get(cid))
            .filter(|c| &c.from == conversation)
            .filter_map(|c| c.commission.as_ref())
            .any(|m| m.serves.as_deref() == Some(id) && m.state != CommissionState::Blocked)
    }

    /// The check of a request of another entry served here.
    fn check_owed(&mut self, oid: &OriginalId) {
        let Some(mut o) = self.state.originals.get(oid).cloned() else {
            return;
        };
        let Some(id) = outside_request(&o).map(str::to_owned) else {
            return;
        };
        let Some(mut m) = o
            .commission
            .take()
            .filter(|_| self.commission_runs(&o.conversation))
        else {
            return;
        };
        // It waits for its turn or runs: that turn may close it.
        if !rests(&o)
            || self.unread_check(&o.conversation, &format!("{REMINDER}{id}:{}", m.checks))
            || self.works_for(&o.conversation, &id)
        {
            m.check_at = Some(self.check_after(&mut m, 0));
            o.commission = Some(m);
            return self.put_original(o);
        }
        m.checks += 1;
        let checks = m.checks;
        if checks >= self.config.commission_checks {
            // Whoever asked is told, and shows it to its human.
            m.state = CommissionState::Blocked;
            m.check_at = None;
            m.reports.push(Report {
                state: ReportState::Blocked,
                text: format!(
                    "The conversation that serves it was reminded {} times and did not say it was finished.",
                    checks - 1
                ),
                at: self.now,
                turn: None,
                for_another: false,
                person_paused_at: None,
});
            let conversation = o.conversation.clone();
            o.commission = Some(m);
            self.put_original(o);
            return self.commission_moved(&conversation, &id, CommissionState::Blocked);
        }
        m.check_at = Some(self.check_after(&mut m, checks));
        o.commission = Some(m.clone());
        self.put_original(o);
        self.remind(oid, &id, &m);
    }

    /// Wakes the executor of a commission that it did not close: the request
    /// once more, as a request, so what it answers goes to whoever asked.
    fn remind(&mut self, request: &OriginalId, id: &str, m: &Commission) {
        let Some(mut o) = self.state.originals.get(request).cloned() else {
            return;
        };
        let n = m.checks;
        let last = match m.state {
            CommissionState::Progress if !self.cut_since(&o, m) => "you reported progress",
            CommissionState::Answered => "you answered without a report",
            _ => "the turn that had it was cut, and may have done part of it",
        };
        o.text = format!(
            "[core] Reminder {n} of {}: commission {id} is still open; {last}. If it is finished and you checked it, call report with commission {id}, state done, and the result. If it is not, finish it now, or report progress with what it waits for (register_worker wakes you at its end), blocked with who or what it needs, or declined with why. What you write in this turn goes to whoever asked. It was: «{}»",
            self.config.commission_checks.saturating_sub(1),
            clip(&o.text, QUOTED)
        );
        o.id = OriginalId::new(self.next_id("o"));
        o.attachments = Vec::<Attachment>::new();
        o.receipts = Receipts {
            reception: self.now,
            incorporation: None,
            publication: None,
            shown: None,
        };
        o.obligation = Some(Obligation {
            owner: o.conversation.clone(),
            state: ObligationState::Open,
        });
        o.phase = Phase::Queued;
        o.attempts = Vec::new();
        o.wake = WakeClass::Routine;
        o.dedup = Some(format!("{REMINDER}{id}:{n}"));
        o.envelope = SurfaceEnvelope::on_heard(o.asked_on().cloned());
        o.commission = None;
        self.emit(EventKind::OriginalReceived {
            original: o.id.clone(),
            conversation: o.conversation.clone(),
        });
        self.put_original(o);
    }

    /// Whether the turn that had the request was cut and no later one said
    /// where it stands: what the core reported of it meanwhile, or that turn
    /// itself, is no word of what was done.
    fn cut_since(&self, o: &Original, m: &Commission) -> bool {
        let cut = matches!(
            o.phase,
            Phase::Interrupted | Phase::Uncertain { .. } | Phase::Reconciliation { .. }
        );
        let had = |t: &TurnId| {
            let mut given = o.attempts.iter().filter_map(|a| self.state.attempts.get(a));
            given.any(|a| &a.turn == t)
        };
        let last = m.reports.last().and_then(|r| r.turn.as_ref());
        cut && last.is_none_or(had)
    }

    // ---- results --------------------------------------------------------

    /// A result of a commission reaches whoever asked: closed by `done` or
    /// `declined`, open and checked again by anything else. `None` when it is
    /// closed already.
    pub(crate) fn give_result(
        &mut self,
        cid: &ConsultationId,
        told: &Told,
        state: CommissionState,
        key: Option<ReturnKey>,
    ) -> Option<OriginalId> {
        let c = self
            .state
            .consultations
            .get(cid)
            .filter(|c| c.state == ConsultationState::Open)
            .cloned()?;
        // An arbiter answers once.
        let state = match state {
            CommissionState::Answered if c.scope == ConsultScope::Arbiter => CommissionState::Done,
            other => other,
        };
        let rid = self.queue_return(&c, told, key);
        let mut c = self.state.consultations.get(cid).cloned()?;
        let mut m = c.commission.take().unwrap_or_default();
        // Shown once: both sides' checks may run out.
        let shown = m.state == CommissionState::Blocked;
        m.state = state;
        m.returns.push(rid.clone());
        if state.closes() {
            c.state = ConsultationState::Returned {
                original: rid.clone(),
            };
        } else {
            let checks = m.checks;
            c.deadline = self.check_after(&mut m, checks);
        }
        c.commission = Some(m);
        self.put_consultation(c.clone());
        if state.closes() {
            self.emit(EventKind::ConsultationClosed {
                consultation: cid.clone(),
            });
        } else if state == CommissionState::Blocked && !shown {
            self.show(&c, &told.shortened(|t| clip(t, SHOWN)));
        }
        Some(rid)
    }

    /// The return of a consulted conversation, as an original of its owner.
    /// The human may have corrected the question while it was consulted: the
    /// return carries those corrections since the last one as context, so the
    /// one answer to the consulted original integrates both (ADR 0007). A
    /// correction is a message of the same author in the same place as the
    /// question whose own audience may see everything the question's answer
    /// shows; a private or unrelated message never enters the return.
    /// Only between originals of the paired human (`human_authority`): a
    /// member of the tribe's question has no corrections, and a mention is
    /// never taken for one, even kept under the same identifier.
    pub(crate) fn queue_return(
        &mut self,
        c: &Consultation,
        told: &Told,
        key: Option<ReturnKey>,
    ) -> OriginalId {
        let mut text = told.text().to_string();
        let before = c.last_return().and_then(|r| self.state.originals.get(r));
        let first = before.is_none();
        let from = before.map_or(c.opened_at, |r| r.receipts.reception);
        let question = c
            .original
            .as_ref()
            .and_then(|h| self.state.originals.get(h))
            .filter(|q| self.human_authority(q));
        let since: Vec<String> = question.map_or_else(Vec::new, |q| {
            let mut later: Vec<&Original> = self
                .state
                .originals
                .values()
                .filter(|o| {
                    o.conversation == c.from
                        && o.id != q.id
                        && o.author == q.author
                        && self.human_authority(o)
                        && o.return_address.surface == q.return_address.surface
                        && o.return_address.conversation == q.return_address.conversation
                        && (o.audience == Audience::Everyone || o.audience == q.audience)
                        && o.receipts.reception >= from
                })
                .collect();
            later.sort_by(|a, b| super::queue::admission(a).cmp(&super::queue::admission(b)));
            later.iter().map(|o| format!("«{}»", o.text)).collect()
        });
        if !since.is_empty() {
            text = format!("{text}{CORRECTIONS}{}", since.join(" "));
        }
        let author = Author::Conversation {
            id: self.asked_as(c),
        };
        let (id, dedup) = match key {
            Some(ReturnKey::Given(id)) => (id, None),
            Some(ReturnKey::Event(event)) => (OriginalId::new(self.next_id("o")), Some(event)),
            None => (OriginalId::new(self.next_id("o")), None),
        };
        let project = told.project().cloned();
        let rid = self.queue_as(id, c, text, author, (WakeClass::Evidence, project), dedup);
        if first {
            self.returned(&c.from, &rid);
        } else {
            // One question starts the brake's count again once, however many
            // answers it gets.
            self.background_ended(&c.from);
        }
        rid
    }

    /// A message about a commission in its owner's queue, addressed as its
    /// return is.
    pub(super) fn queue_message(
        &mut self,
        c: &Consultation,
        text: String,
        author: Author,
        wake: WakeClass,
        dedup: Option<String>,
    ) -> OriginalId {
        let id = OriginalId::new(self.next_id("o"));
        self.queue_as(id, c, text, author, (wake, c.project.clone()), dedup)
    }

    fn queue_as(
        &mut self,
        rid: OriginalId,
        c: &Consultation,
        text: String,
        author: Author,
        (wake, project): (WakeClass, Option<ProjectMark>),
        dedup: Option<String>,
    ) -> OriginalId {
        let human = c
            .original
            .as_ref()
            .and_then(|h| self.state.originals.get(h));
        let audience = human.map_or(Audience::Everyone, |h| h.audience.clone());
        let return_address = human
            .map(|h| h.return_address.clone())
            .or_else(|| self.home_address(&c.from))
            .unwrap_or(ReturnAddress {
                surface: Surface::Internal,
                conversation: c.from.0.clone(),
                message: None,
            });
        let speaks_to = self.home_speaks_to(&c.from);
        self.put_original(Original {
            id: rid.clone(),
            conversation: c.from.clone(),
            author,
            surface: Surface::Internal,
            kind: InputKind::Text,
            text,
            attachments: Vec::new(),
            return_address,
            audience,
            receipts: Receipts {
                reception: self.now,
                incorporation: None,
                publication: None,
                shown: None,
            },
            obligation: None,
            refers_to: c.original.clone(),
            consultation: Some(c.id.clone()),
            phase: Phase::Queued,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            wake,
            dedup,
            envelope: None,
            commission: None,
            again: None,
            speaks_to: Some(speaks_to),
            project,
        });
        self.emit(EventKind::OriginalReceived {
            original: rid.clone(),
            conversation: c.from.clone(),
        });
        rid
    }

    /// Something of a commission changed that whoever asked is told through
    /// the outbox (another entry reads it from the record).
    pub(super) fn commission_moved(
        &mut self,
        conversation: &ConversationId,
        id: &str,
        to: CommissionState,
    ) {
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: format!("commission {id}: {}", to.as_str()),
        });
    }

    // ---- external work --------------------------------------------------

    /// The `register_worker` call.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_worker(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        link: (Option<OriginalId>, Option<(u64, Author)>),
        label: &str,
        on: WaitCondition,
        check_ms: Option<u64>,
        every_ms: Option<u64>,
    ) -> ControllerReply {
        let refused = ControllerReply::Refused {
            reason: ControllerRefusal::InvalidArguments,
        };
        let label = label.trim();
        if label.is_empty()
            || label.chars().count() > LABEL_MAX
            || label.chars().any(char::is_control)
            || check_ms.is_some_and(|ms| !(1_000..=LONGEST).contains(&ms))
        {
            return refused;
        }
        let Some(on) = self.conditions(on) else {
            return refused;
        };
        // A message ends no worker: something must mark its end.
        if matches!(
            on,
            Conditions {
                on: WakeOn::Message,
                ..
            }
        ) {
            return refused;
        }
        let every = every(&on, every_ms);
        let mut wait = self.new_wait(label, on, None, every);
        wait.existing = true;
        let awaited = wait.awaited();
        let serves = live.and_then(|t| self.served_by(t));
        let cid = self.open_work(&conv.id, Some(label), serves, link, wait, check_ms);
        // Its end says whether the guide changed meanwhile.
        if let Some(id) = self.project_of(&conv.id)
            && let Some(mut c) = self.state.consultations.get(&cid).cloned()
        {
            let revision = self.revision_now(conv);
            c.project = Some(ProjectMark { id, revision });
            self.put_consultation(c);
        }
        self.count_work(&conv.id, live);
        let own = match conv
            .session
            .as_ref()
            .and_then(|sid| self.link(sid).caps().background)
        {
            Some(_) => "",
            None => {
                " This harness does not report the end of its own background tasks or subagents: one that outlives your turn must be registered too, with a file it writes at its end."
            }
        };
        let check = self
            .state
            .consultations
            .get(&cid)
            .map_or_else(String::new, |c| short_time(c.deadline));
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid.clone()),
            topic: None,
            note: Some(format!(
                "Registered as commission {cid}. Its end ({awaited}) comes back to you as a message, with or without a goal, also after a restart; if it has not ended by {check} you are told. You can end your turn.{own}"
            )),
        }
    }

    /// Opens the wait of the conversation itself.
    pub(crate) fn open_wait(
        &mut self,
        conversation: &ConversationId,
        label: Option<&str>,
        serves: Option<String>,
        wait: Wait,
    ) -> ConsultationId {
        self.open_work(conversation, label, serves, (None, None), wait, None)
    }

    pub(super) fn open_work(
        &mut self,
        conversation: &ConversationId,
        label: Option<&str>,
        serves: Option<String>,
        (original, goal): (Option<OriginalId>, Option<(u64, Author)>),
        wait: Wait,
        check_ms: Option<u64>,
    ) -> ConsultationId {
        self.open_own(
            conversation,
            label,
            serves,
            (original, goal),
            Some(wait),
            check_ms,
        )
    }

    /// Opens a commission of the conversation asked of nobody else: external
    /// work or a wait, or (with no `wait`) what waits for the person.
    fn open_own(
        &mut self,
        conversation: &ConversationId,
        label: Option<&str>,
        serves: Option<String>,
        (original, goal): (Option<OriginalId>, Option<(u64, Author)>),
        wait: Option<Wait>,
        check_ms: Option<u64>,
    ) -> ConsultationId {
        let cid = ConsultationId::new(self.next_id("c"));
        let live = self.live_turn_of(conversation);
        let (goal, another) = self.asked_for(conversation, live.as_ref(), goal);
        let effective_author = original
            .as_ref()
            .and_then(|o| self.state.originals.get(o))
            .map(Original::effective_author)
            .or_else(|| another.clone())
            .or_else(|| goal.as_ref().map(|(_, author)| author.clone()))
            .unwrap_or(Author::Conversation {
                id: conversation.clone(),
            });
        // Never asked of anybody: the consultation is with itself, which an
        // earlier release neither publishes nor answers; it says at the
        // deadline that no answer came.
        let request = OriginalId::new(self.next_id("o"));
        self.put_consultation(Consultation {
            id: cid.clone(),
            from: conversation.clone(),
            to: conversation.clone(),
            also_for: another.filter(|_| original.is_some()),
            set_off_by: self.set_off_by(original.as_ref(), goal.is_some(), live.as_ref()),
            original,
            effective_author,
            return_to: conversation.clone(),
            visibility: Visibility::Shared,
            scope: ConsultScope::Conversation,
            question: wait.as_ref().map_or_else(
                || label.unwrap_or_default().to_owned(),
                |w| format!("{}: {}", label.unwrap_or(&w.reason), w.awaited()),
            ),
            request,
            state: ConsultationState::Open,
            deadline: check_ms.map_or_else(
                || self.check_after(&mut Commission::default(), 0),
                |ms| self.now.plus(ms),
            ),
            result: Vec::new(),
            opened_at: self.now,
            answer: None,
            goal_revision: goal.map(|(revision, _)| revision),
            chain_revoked: false,
            depth: 0,
            stopped_early: None,
            commission: Some(Commission {
                label: label.map(str::to_owned),
                wait,
                serves,
                ..Commission::default()
            }),
            project: None,
            left_at: (self.state.conversations.get(conversation))
                .and_then(|c| self.revision_now(c)),
            withdrawn: false,
            goal_change: None,
            goal_ask: None,
            person_asked: None,
            shared_turn: Vec::new(),
            handed: None,
            answered_for: None,
            on_heard: None,
        });
        self.emit(EventKind::ConsultationOpened {
            consultation: cid.clone(),
        });
        cid
    }

    /// External work ended, or what the conversation waited for happened: an
    /// ordinary result of its owner, once.
    pub(crate) fn work_ended(&mut self, cid: &ConsultationId, evidence: &str) {
        let Some(mut c) = self
            .state
            .consultations
            .get(cid)
            .filter(|c| c.state == ConsultationState::Open)
            .cloned()
        else {
            return;
        };
        let m = c.commission.clone().unwrap_or_default();
        let code = if evidence.contains("exit code") {
            ""
        } else {
            " Its exit code is not known."
        };
        let (name, text) = match (&m.label, &m.wait) {
            (Some(l), _) => (
                format!("worker {l}"),
                format!(
                    "Your worker «{l}» (commission {cid}) ended: {evidence}.{code} That it ended does not say that it did the work: check its result before you report it as done."
                ),
            ),
            (None, w) => (
                "wait".to_string(),
                format!(
                    "Your wait (commission {cid}) is over: {evidence}. You waited because: {}.",
                    w.as_ref().map_or("", |w| w.reason.as_str())
                ),
            ),
        };
        let served = m.serves.as_ref().map_or_else(String::new, |id| {
            format!(" You started it for commission {id}, which is still open until you call report with commission {id}.")
        });
        let rid = self.queue_message(
            &c,
            format!("{text}{served}"),
            Author::Module { name },
            WakeClass::Evidence,
            None,
        );
        c = told(c);
        if let Some(m) = c.commission.as_mut() {
            m.returns.push(rid.clone());
        }
        self.close(c, rid);
    }

    /// Closes a commission of this conversation, on this last result.
    pub(super) fn close(&mut self, mut c: Consultation, original: OriginalId) {
        c.state = ConsultationState::Returned { original };
        let consultation = c.id.clone();
        self.put_consultation(c);
        self.drop_waiter(&Waiter::Commission(consultation.clone()));
        self.emit(EventKind::ConsultationClosed { consultation });
    }

    /// The tasks of the harness that outlived a turn are external work of the
    /// conversation: each one is recorded, and its end comes back the same
    /// way unless the harness told the model first. A task is known by its
    /// id; where the harness gives none, one of a description stands for one
    /// record, never for two.
    pub(crate) fn harness_tasks(
        &mut self,
        conversation: &ConversationId,
        tasks: &[String],
        ids: &[String],
        ended: &[TaskEnded],
    ) {
        let id = |n: usize| ids.get(n).filter(|id| !id.is_empty()).cloned();
        let mut left: Vec<(Option<String>, String)> = tasks
            .iter()
            .enumerate()
            .map(|(n, task)| (id(n), task.clone()))
            .collect();
        let mut ended: Vec<&TaskEnded> = ended.iter().collect();
        for mut c in self.harness_work(conversation) {
            let Some(m) = c.commission.as_mut() else {
                continue;
            };
            let label = m.label.clone().unwrap_or_default();
            let task = m.task.clone();
            let same = |id: Option<&String>, described: &str| match (&task, id) {
                (Some(ours), Some(id)) => ours == id,
                _ => described == label,
            };
            // How it ended is known already: another end is another task's.
            if m.ended.as_ref().is_some_and(|e| e.evidence != UNTOLD) {
                continue;
            }
            if m.ended.is_none()
                && let Some(at) = left.iter().position(|(id, t)| same(id.as_ref(), t))
            {
                left.remove(at);
                continue;
            }
            let at = ended.iter().position(|e| same(e.id.as_ref(), &e.task));
            let end = at.map(|at| ended.remove(at));
            let untold = end.is_some_and(|e| e.untold);
            let evidence = match (end, &m.ended) {
                (Some(e), _) => task_evidence(e),
                (None, Some(_)) => continue,
                (None, None) => UNTOLD.to_string(),
            };
            let (since, due) = m.ended.as_ref().map_or_else(
                || {
                    // Where the harness reopens its session at the end, the
                    // model hears of it there first, unless the harness says
                    // that it told nobody.
                    let wakes = self.task_support(conversation).is_none_or(|b| b.wakes);
                    let grace = self.config.wait_background_grace_ms;
                    let due = self.now.plus(if wakes { grace } else { 0 });
                    (Some(self.now), due)
                },
                |e| (e.since, e.due),
            );
            let (since, due) = if untold {
                (Some(self.now), self.now)
            } else {
                (since, due)
            };
            let stalled = m.ended.as_ref().and_then(|e| e.stalled);
            m.ended = Some(TaskEnd {
                evidence,
                due,
                since,
                stalled,
            });
            self.put_consultation(c);
        }
        if self.live_turn_of(conversation).is_none() {
            self.record_tasks(conversation, left);
        }
    }

    fn task_support(
        &self,
        conversation: &ConversationId,
    ) -> Option<crate::contract::BackgroundSupport> {
        let sid = self
            .state
            .conversations
            .get(conversation)?
            .session
            .as_ref()?;
        self.link(sid).caps().background
    }

    fn record_tasks(
        &mut self,
        conversation: &ConversationId,
        tasks: Vec<(Option<String>, String)>,
    ) {
        for (id, task) in tasks {
            let on = Conditions::from(WakeOn::Background {
                tasks: vec![task.clone()],
            });
            let mut wait = self.new_wait("a task of the harness", on, None, None);
            wait.by = WaitBy::Harness;
            let cid = self.open_wait(conversation, Some(&task), None, wait);
            if let Some(mut c) = self.state.consultations.get(&cid).cloned() {
                if let Some(m) = c.commission.as_mut() {
                    m.task = id;
                }
                self.put_consultation(c);
            }
        }
    }

    /// The open records of the harness's own tasks, oldest first.
    pub(crate) fn harness_work(&self, conversation: &ConversationId) -> Vec<Consultation> {
        let mut all: Vec<Consultation> = self
            .state
            .idx
            .asked
            .iter()
            .filter_map(|cid| self.state.consultations.get(cid))
            .filter(|c| &c.from == conversation)
            .filter(|c| {
                c.wait()
                    .is_some_and(|w| matches!(w.on, WakeOn::Background { .. }))
            })
            .cloned()
            .collect();
        all.sort_by_key(|c| c.opened_at);
        all
    }

    /// A message arrived: what the conversation itself waited for, when it
    /// waited for one. The message is the result; nothing else is said, and
    /// above all not later that none came. The core's own words, and the
    /// end of a worker or of another wait, are no such message.
    pub(crate) fn message_came(&mut self, o: &Original) {
        let of = o.consultation.as_ref();
        let of = of.and_then(|cid| self.state.consultations.get(cid));
        if o.author == Author::Core || of.is_some_and(|c| c.wait().is_some()) {
            return;
        }
        let waits: Vec<Consultation> = self
            .state
            .idx
            .asked
            .iter()
            .filter_map(|cid| self.state.consultations.get(cid))
            .filter(|c| c.from == o.conversation)
            .filter(|c| c.held().is_none())
            .filter(|c| c.wait().is_some_and(|w| matches!(w.on, WakeOn::Message)))
            .cloned()
            .collect();
        for c in waits {
            self.close(told(c), o.id.clone());
        }
    }

    /// The clock, for one task of the harness: its owner is told of its end
    /// unless the harness did ([`Core::tasks_told`]), and one whose process is
    /// gone has ended.
    pub(crate) fn background_commission(&mut self, c: &Consultation) {
        if self.live_turn_of(&c.from).is_some() {
            return;
        }
        if let Some(end) = c.commission.as_ref().and_then(|m| m.ended.clone()) {
            let task = c.commission.as_ref().and_then(|m| m.task.as_ref());
            if !self.told_by_now(c) {
                return;
            }
            if self.still_reads(&c.from, task) {
                return self.reading_stalls(c.clone());
            }
            // A goal that waited for it wakes with this result, which says
            // more than that nothing runs any more: one turn, not two.
            let revision = self.state.goals.get(&c.from).map(|g| g.revision);
            if let Some(revision) = revision {
                self.native_took_wake(&c.from, revision);
            }
            return self.work_ended(&c.id, &end.evidence);
        }
        let link = self
            .state
            .conversations
            .get(&c.from)
            .and_then(|conv| conv.session.as_ref())
            .map(|sid| self.link(sid))
            .unwrap_or_default();
        if link.opened && link.background.is_none() {
            self.work_ended(
                &c.id,
                "the harness process that ran it is gone, and it with it; how far it got is not known",
            );
        }
    }

    /// The harness's own run that reads the end of this task lasts more than a
    /// turn may. That is no proof that its model was not told: it is marked,
    /// and nobody else is given the end while that run lives. A person is told
    /// once, where that discloses nothing ([`Core::tell_apart`]) and without
    /// the task's name: the mark is not the proof that they were.
    fn reading_stalls(&mut self, mut c: Consultation) {
        let limit = self.config.turn_max_ms;
        let Some(end) = c.commission.as_mut().and_then(|m| m.ended.as_mut()) else {
            return;
        };
        if end.stalled.is_none() {
            // A pause cuts that run: the time in it is none of its own.
            let since = end.since.unwrap_or(end.due);
            if !self.due(&c.from, since, end.due.plus(limit)) {
                return;
            }
            end.stalled = Some(self.now);
            self.put_consultation(c.clone());
        }
        let long = super::deadline::span(limit);
        self.tell_apart(
            &c.from,
            &format!("stall:{}", c.id),
            format!(
                "[A background task ended, and the harness's own run that reads of it has not finished in {long}. I give its result to nobody else meanwhile, so that it is not worked on twice. If that run is cut or its process ends, I give it then.]"
            ),
        );
    }

    /// Whether the harness's model reads the end of a task (`None`: of any) in
    /// a native turn that still runs, however long it does.
    fn still_reads(&self, conversation: &ConversationId, task: Option<&String>) -> bool {
        let session = (self.state.conversations.get(conversation)).and_then(|c| c.session.as_ref());
        let reading = session
            .map(|sid| self.link(sid).reading)
            .unwrap_or_default();
        task.map_or(!reading.is_empty(), |t| reading.contains(t))
    }

    /// Whether what ended in the background is still read by the harness's
    /// model ([`Self::still_reads`]), or is told by the core at its next look.
    /// What is read of a task that has no record here, and so would be marked
    /// by nobody, holds a goal no longer than a turn may last.
    pub(super) fn end_comes(&self, conversation: &ConversationId, due: Timestamp) -> bool {
        let within = !self.due(conversation, due, due.plus(self.config.turn_max_ms));
        within && self.still_reads(conversation, None)
            || (self.harness_work(conversation).iter()).any(|c| self.told_by_now(c))
    }

    /// Whether the harness had its time to tell the end of this task, which a
    /// pause does not give it.
    fn told_by_now(&self, c: &Consultation) -> bool {
        let Some(end) = c.commission.as_ref().and_then(|m| m.ended.as_ref()) else {
            return false;
        };
        let grace = self.config.wait_background_grace_ms;
        let old = || Timestamp(end.due.0.saturating_sub(grace));
        self.due(&c.from, end.since.unwrap_or_else(old), end.due)
    }

    /// The harness told the model itself of the end of these tasks, by their
    /// ids: the only thing that stands for the core's own message. That a turn
    /// completed meanwhile says nothing of them.
    pub(crate) fn tasks_told(&mut self, conversation: &ConversationId, ids: &[String]) {
        for c in self.harness_work(conversation) {
            let task = c.commission.as_ref().and_then(|m| m.task.as_ref());
            if task.is_some_and(|t| ids.contains(t)) {
                let request = c.request.clone();
                self.close(told(c), request);
            }
        }
    }

    /// A turn ended during which a task did: where the harness wakes its
    /// session it may tell of it only now, so the grace starts here, once.
    fn tasks_after(&mut self, turn: &Turn) {
        if !self
            .task_support(&turn.conversation)
            .is_none_or(|b| b.wakes)
        {
            return;
        }
        let grace = self.config.wait_background_grace_ms;
        for mut c in self.harness_work(&turn.conversation) {
            if let Some(end) = c.commission.as_mut().and_then(|m| m.ended.as_mut())
                && end.due > turn.started_at.plus(grace)
            {
                (end.since, end.due) = (Some(self.now), self.now.plus(grace));
                self.put_consultation(c);
            }
        }
    }

    // ---- the turn that serves -------------------------------------------

    /// The commission a turn serves, when it is one: a worker it registers is
    /// for it, also when the turn takes the end of an earlier worker of it.
    fn served_by(&self, turn: &Turn) -> Option<String> {
        if let [one] = &self.serving(turn)[..] {
            return Some(self.side_id(one));
        }
        turn.originals.iter().find_map(|o| {
            let cid = self.state.originals.get(o)?.consultation.as_ref()?;
            self.state
                .consultations
                .get(cid)?
                .commission
                .as_ref()?
                .serves
                .clone()
        })
    }

    fn side_id(&self, side: &Side) -> String {
        match side {
            Side::Asked(cid) | Side::Served(cid) => cid.0.clone(),
            Side::Owed(oid) => self
                .state
                .originals
                .get(oid)
                .and_then(|o| outside_request(o))
                .unwrap_or(&oid.0)
                .to_string(),
        }
    }

    /// The consultation an original asks this conversation to serve: the
    /// question itself, or a reminder of it.
    pub(crate) fn requested(&self, o: &Original) -> Option<ConsultationId> {
        let cid = o.consultation.as_ref().filter(|_| is_request(o))?;
        self.state
            .consultations
            .get(cid)
            .is_some_and(|c| c.to == o.conversation)
            .then(|| cid.clone())
    }

    /// What a turn that ended said of a consultation it served.
    pub(crate) fn said_of(
        &self,
        cid: &ConsultationId,
        request: &OriginalId,
        turn: &Turn,
        parts: &[ResultPart],
    ) -> (CommissionState, Vec<String>) {
        let reports = self
            .state
            .consultations
            .get(cid)
            .and_then(|c| c.commission.as_ref())
            .map_or(&[][..], |m| &m.reports);
        let texts: Vec<String> = parts.iter().map(|p| p.text.clone()).collect();
        said(reports, &turn.id, &texts, &[&request.0, &cid.0], &cid.0)
    }

    /// The commissions whose requests a turn answers.
    fn serving(&self, turn: &Turn) -> Vec<Side> {
        let mut out = Vec::new();
        let read = |o: &&Original| {
            // Sent again later: this turn never had it.
            !matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. })
        };
        for o in turn
            .originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .filter(read)
        {
            let side = match (&o.consultation, outside_request(o)) {
                (Some(cid), _) if is_request(o) => Some(Side::Served(cid.clone())),
                (None, Some(id)) => self.owed(&o.conversation, id).map(Side::Owed),
                _ => None,
            };
            out.extend(side.filter(|s| !out.contains(s)));
        }
        out
    }

    /// The original that keeps the commission of a request of another entry.
    fn owed(&self, conversation: &ConversationId, id: &str) -> Option<OriginalId> {
        let at = self.family(conversation);
        self.state
            .originals
            .values()
            .filter(|o| at.contains(&o.conversation) && !is_reminder(o))
            .find(|o| {
                outside_request(o) == Some(id)
                    || (outside_request(o).is_some()
                        && (o.id.0 == id
                            || o.dedup
                                .as_deref()
                                .and_then(|d| d.strip_prefix("instruction:"))
                                == Some(id)))
            })
            .map(|o| o.id.clone())
    }

    /// A turn ended: what it said of the requests of other entries it served
    /// is written on them, and the tasks it left behind are recorded.
    pub(crate) fn commissions_after(&mut self, turn: &Turn, result: &TurnResult) {
        let completed = matches!(result, TurnResult::Completed { .. });
        self.tasks_after(turn);
        let link = self.link(&turn.session);
        if let Some(tasks) = link.background {
            self.harness_tasks(&turn.conversation, &tasks, &link.task_ids, &[]);
        }
        if matches!(result, TurnResult::RefusedBeforeWork { .. }) {
            return; // It is sent again.
        }
        for side in self.serving(turn) {
            match side {
                Side::Owed(oid) => self.owed_after(&oid, turn, result),
                // Answered with the turn's result (`answer`); a report of a
                // turn that was cut goes by itself.
                Side::Served(cid) if !completed => {
                    let (state, lines) = self.said_of(&cid, &OriginalId::new(""), turn, &[]);
                    if !lines.is_empty() {
                        self.answered_for(&cid, turn.for_another);
                        let by = Provenance::of(Born::Turn(turn));
                        self.give_result(&cid, &by.tells(&lines.join("\n\n")), state, None);
                    }
                }
                Side::Served(_) | Side::Asked(_) => {}
            }
        }
    }

    fn owed_after(&mut self, oid: &OriginalId, turn: &Turn, result: &TurnResult) {
        let Some(mut o) = self.state.originals.get(oid).cloned() else {
            return;
        };
        let mut m = o.commission.take().unwrap_or_default();
        if m.state.closes() {
            return;
        }
        let texts: Vec<String> = match result {
            TurnResult::Completed { parts, .. } => parts.iter().map(|p| p.text.clone()).collect(),
            _ => Vec::new(),
        };
        let id = outside_request(&o).unwrap_or_default().to_string();
        let instruction = o
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("instruction:"))
            .unwrap_or_default()
            .to_string();
        let (mut state, lines) = said(&m.reports, &turn.id, &texts, &[&instruction, &o.id.0], &id);
        // An arbiter answers once.
        if state == CommissionState::Answered
            && matches!(o.author, Author::Session { arbiter: true, .. })
        {
            state = CommissionState::Done;
        }
        if matches!(result, TurnResult::Completed { .. }) || !lines.is_empty() {
            m.state = state;
        }
        let (open, checks) = (
            !m.state.closes() && m.state != CommissionState::Blocked,
            m.checks,
        );
        m.check_at = open.then(|| self.check_after(&mut m, checks));
        let (state, conversation) = (m.state, o.conversation.clone());
        o.commission = Some(m);
        self.put_original(o);
        self.commission_moved(&conversation, &id, state);
    }

    /// The requests of other entries served here that are still open: with a
    /// check date, or not given to the harness yet.
    #[must_use]
    pub fn commissions_owed(&self, conversation: &ConversationId) -> Vec<String> {
        let at = self.family(conversation);
        let queued = at.iter().filter_map(|c| self.state.idx.queued.get(c));
        let idx = &self.state.idx;
        idx.owed
            .iter()
            .chain(queued.flatten())
            .chain(&idx.retained)
            .filter_map(|oid| self.state.originals.get(oid))
            .filter(|o| at.contains(&o.conversation))
            .filter_map(|o| outside_request(o).map(str::to_owned))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Whoever asked settled a request served here, or withdrew it: nobody is
    /// reminded of it any more, and one withdrawn before it started does not
    /// start. False when nothing of it was open.
    pub fn commission_released(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        id: &str,
        withdrawn: bool,
    ) -> Result<bool, crate::CoreError> {
        self.run(now, |core| {
            let open = core
                .owed(conversation, id)
                .and_then(|oid| core.original(&oid).ok())
                .filter(|o| {
                    o.commission
                        .as_ref()
                        .map_or(withdrawn, |m| !m.state.closes())
                });
            let Some(mut o) = open else {
                return Ok(false);
            };
            let mut m = o.commission.take().unwrap_or_default();
            m.state = if withdrawn {
                CommissionState::Declined
            } else {
                CommissionState::Done
            };
            m.check_at = None;
            o.commission = Some(m);
            let request = o.id.clone();
            core.put_original(o);
            if withdrawn {
                core.never_start(&request);
            }
            Ok(true)
        })
    }

    // ---- the `report` call ----------------------------------------------

    pub(crate) fn report(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        id: &str,
        state: ReportState,
        text: &str,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let text = text.trim();
        if text.len() > REPORT_MAX {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let serving = live.map(|t| self.serving(t)).unwrap_or_default();
        let Some(side) = self.side(conv, &serving, id.trim()) else {
            return refused(ControllerRefusal::NoCommission);
        };
        let turn = live
            .filter(|_| serving.contains(&side))
            .map(|t| t.id.clone());
        // Words are missing only where nothing else says them: the answer of
        // the turn that serves it does.
        if text.is_empty() && turn.is_none() && !matches!(side, Side::Asked(_)) {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let id = self.side_id(&side);
        let report = Report {
            state,
            text: text.to_string(),
            at: self.now,
            turn,
            for_another: self.acts_for(&conv.id, live).is_some(),
            person_paused_at: None,
        };
        let note = match side {
            Side::Asked(cid) => self.settle(&cid, state, text),
            Side::Served(cid) => self.served(&cid, report),
            Side::Owed(oid) => self.owed_report(&oid, &id, report),
        };
        ControllerReply::Ok {
            goal: None,
            consultation: self
                .state
                .consultations
                .contains_key(&ConsultationId::new(&id))
                .then(|| ConsultationId::new(&id)),
            topic: None,
            note: Some(note),
        }
    }

    /// The core's own report on a request served here, said to whoever asked.
    pub(crate) fn report_apart(&mut self, o: &Original, report: Report) {
        if let Some(cid) = o.consultation.clone().filter(|_| is_request(o)) {
            self.served(&cid, report);
        } else if let Some(id) = outside_request(o).map(str::to_owned) {
            self.owed_report(&o.id, &id, report);
        }
    }

    /// The commission a call names, by the side this conversation has in it.
    fn side(&self, conv: &Conversation, serving: &[Side], id: &str) -> Option<Side> {
        if id.is_empty() {
            return match serving {
                [one] => Some(one.clone()),
                _ => None,
            };
        }
        if let Some(c) = self.state.consultations.get(&ConsultationId::new(id)) {
            let served = Side::Served(c.id.clone());
            if serving.contains(&served) {
                return Some(served);
            }
            // Whoever is asked answers for the conversations of its projects.
            let mine = |id: &ConversationId| *id == conv.id || self.address_of(id) == conv.id;
            if mine(&c.from) {
                return Some(Side::Asked(c.id.clone()));
            }
            return mine(&c.to).then_some(served);
        }
        self.owed(&conv.id, id).map(Side::Owed)
    }

    /// A report on a commission another conversation here asked for.
    fn served(&mut self, cid: &ConsultationId, report: Report) -> String {
        let Some(mut c) = self
            .state
            .consultations
            .get(cid)
            .filter(|c| c.state == ConsultationState::Open)
            .cloned()
        else {
            return closed_note(&cid.0);
        };
        let mut m = c.commission.take().unwrap_or_default();
        let (with, line, state) = (report.turn.is_some(), report.line(), report.state);
        let another = report.for_another;
        let by = Provenance::of(Born::Apart {
            project: c.project.as_ref().map(|p| p.id.as_str()),
            why: REPORTED_APART,
        });
        m.reports.push(report);
        c.commission = Some(m);
        self.put_consultation(c);
        if !with {
            self.answered_for(cid, another);
            self.give_result(cid, &by.tells(&line), state.into(), None);
        }
        report_note(&cid.0, state, with)
    }

    /// A report on a request of another entry: its ledger pass reads it from
    /// the record.
    fn owed_report(&mut self, oid: &OriginalId, id: &str, report: Report) -> String {
        let Some(mut o) = self.state.originals.get(oid).cloned() else {
            return closed_note(id);
        };
        let mut m = o.commission.take().unwrap_or_default();
        if m.state.closes() {
            return closed_note(id);
        }
        let (with, state) = (report.turn.is_some(), report.state);
        m.reports.push(report);
        if !with {
            m.state = state.into();
            let (goes_on, checks) = (state == ReportState::Progress, m.checks);
            m.check_at = goes_on.then(|| self.check_after(&mut m, checks));
        }
        let conversation = o.conversation.clone();
        o.commission = Some(m);
        self.put_original(o);
        if !with {
            self.commission_moved(&conversation, id, state.into());
        }
        report_note(id, state, with)
    }

    /// Whoever asked for a commission, or started the worker, says where it
    /// stands for them: no answer is needed to close it.
    pub(super) fn settle(
        &mut self,
        cid: &ConsultationId,
        state: ReportState,
        text: &str,
    ) -> String {
        if state == ReportState::Declined
            && let Some(c) = self.withdrawable(cid)
        {
            return self.withdraw(c, text);
        }
        let Some(mut c) = self
            .state
            .consultations
            .get(cid)
            .filter(|c| c.state == ConsultationState::Open)
            .cloned()
        else {
            return closed_note(&cid.0);
        };
        // It waits for the person until it is closed: there is no work of
        // anybody's to check meanwhile.
        let state = match state {
            ReportState::Progress if for_person(&c) => ReportState::Blocked,
            other => other,
        };
        let mut m = c.commission.take().unwrap_or_default();
        // Shown once for as long as it stays blocked.
        let shown = m.state == CommissionState::Blocked;
        m.state = state.into();
        m.reports.push(Report {
            state,
            text: text.to_string(),
            at: self.now,
            turn: None,
            for_another: false,
            person_paused_at: None,
        });
        c.commission = Some(m.clone());
        match state {
            ReportState::Done | ReportState::Declined => {
                let last = m.returns.last().unwrap_or(&c.request).clone();
                self.close(c, last);
                format!("Commission {cid} is closed ({}).", m.state.as_str())
            }
            ReportState::Progress => {
                let checks = m.checks;
                c.deadline = self.check_after(&mut m, checks);
                c.commission = Some(m);
                let next = short_time(c.deadline);
                self.put_consultation(c);
                format!("Commission {cid} stays open and is checked at {next}.")
            }
            ReportState::Blocked => {
                self.put_consultation(c.clone());
                if !shown {
                    let by = Provenance::of(Born::Apart {
                        project: c.project.as_ref().map(|p| p.id.as_str()),
                        why: REPORTED_APART,
                    });
                    self.show(&c, &by.tells(text).shortened(|t| clip(t, SHOWN)));
                }
                format!(
                    "Commission {cid} is blocked and was shown to the human. An answer or the end of the work reopens it; report closes it.{}",
                    if for_person(&c) {
                        ""
                    } else {
                        " /pending lists it apart from what waits for the human: if it needs them, open that for them too (report with what, and no commission)."
                    }
                )
            }
        }
    }

    /// A request to another conversation that whoever asked may still
    /// withdraw: open, or closed here (by its own word, at its deadline, or by
    /// a release where any answer closed it) with its executor not done. What
    /// waits for the person was asked of no conversation.
    fn withdrawable(&self, cid: &ConsultationId) -> Option<Consultation> {
        let c = self.state.consultations.get(cid)?;
        let over = match self.state.originals.get(&c.request) {
            Some(request) if self.state.conversations.contains_key(&c.to) => {
                request.phase.is_terminal()
            }
            // Asked outside: closed by an answer, or withdrawn already.
            _ => {
                c.withdrawn
                    || c.commission
                        .as_ref()
                        .is_some_and(|m| m.state.closes() && m.reports.is_empty())
            }
        };
        (c.wait().is_none() && !for_person(c) && (c.state == ConsultationState::Open || !over))
            .then(|| c.clone())
    }

    /// Whoever asked withdraws its request. One that did not start never
    /// does; one that did goes on, and what it answers is not given. The
    /// ledger pass does the same for one asked outside this core.
    fn withdraw(&mut self, mut c: Consultation, text: &str) -> String {
        let mut m = c.commission.take().unwrap_or_default();
        m.state = CommissionState::Declined;
        m.reports.push(Report {
            state: ReportState::Declined,
            text: text.to_string(),
            at: self.now,
            turn: None,
            for_another: false,
            person_paused_at: None,
        });
        c.commission = Some(m);
        c.withdrawn = true;
        let (cid, request) = (c.id.clone(), c.request.clone());
        let last = c.last_return().unwrap_or(&request).clone();
        self.close(c, last);
        self.never_start(&request);
        format!(
            "Commission {cid} is withdrawn: if it did not start, it does not run; if it did, what it did stands, and its answer is not given to you."
        )
    }

    /// A request withdrawn before it was given to its harness is not given.
    fn never_start(&mut self, request: &OriginalId) {
        let waits = |o: &Original| {
            (is_request(o) || outside_request(o).is_some())
                && matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. })
        };
        if self.state.originals.get(request).is_some_and(waits) {
            self.release_obligation(request);
            self.force_phase(request, Phase::Interrupted);
        }
    }

    // ---- what the model reads -------------------------------------------

    /// What an input that belongs to a commission says of it: to whoever
    /// serves it, how to close it; to whoever asked, that it is still open.
    pub(crate) fn commission_note(&self, o: &Original) -> Option<String> {
        let sid = self
            .state
            .conversations
            .get(&o.conversation)?
            .session
            .as_ref()?;
        if !self.link(sid).caps().controller_tools || is_reminder(o) {
            return None;
        }
        let serve = |id: &str| {
            format!(
                "\n[core: this is commission {id}. Close it with the report tool: done once the work is finished and checked, or declined. If something still runs when you answer, register it (register_worker) and report progress; blocked if you need someone. Without a report it stays open and you are reminded.]"
            )
        };
        if let Some(id) = outside_request(o) {
            return Some(serve(id));
        }
        let c = self.state.consultations.get(o.consultation.as_ref()?)?;
        if c.state != ConsultationState::Open {
            return None;
        }
        if is_request(o) {
            return Some(serve(&c.id.0));
        }
        // A check says it all by itself.
        if o.author == Author::Core {
            return None;
        }
        let next = if c.stand() == CommissionState::Blocked {
            "It is not checked again by itself".to_string()
        } else {
            format!("It is checked again at {}", short_time(c.deadline))
        };
        Some(format!(
            "\n[core: commission {0} is still open ({1}): this is not its end. {next}. If this is all you needed, call report with commission {0}, state done.]",
            c.id,
            c.stand().as_str()
        ))
    }

    /// A worker registered, or a wait opened, by the turn that took the end of
    /// another one: work that feeds itself, with nothing from outside. It counts as a goal's
    /// continuation does, with the far backstop.
    pub(crate) fn count_work(&mut self, conversation: &ConversationId, live: Option<&Turn>) {
        let feeds = live.is_some_and(|t| {
            t.kind == TurnKind::Originals
                && !t.originals.is_empty()
                && t.originals
                    .iter()
                    .filter_map(|o| self.state.originals.get(o))
                    .all(super::brake::is_return)
        });
        if !feeds {
            return;
        }
        if let Some(mut c) = self.state.conversations.get(conversation).cloned() {
            c.automatic.continuations += 1;
            self.put_conversation(c);
        }
        self.pause_spent(conversation);
    }
}

/// A blocked commission, as `/pending` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    /// Its id.
    pub id: ConsultationId,
    /// The number the person names it by, from its id: it does not move when
    /// others come or go. The whole id while two that wait have the same.
    pub number: String,
    /// What it is.
    pub what: String,
    /// Why it waits.
    pub why: String,
    /// Whether it was opened for the person: the others wait for another
    /// conversation, or for work that runs.
    pub for_person: bool,
}

/// How one that waited for the person ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The person said it is done.
    Done,
    /// The person does not want it.
    Cancelled,
    /// The person answered it.
    Answered,
    /// Its daimon closed it, or the work ended.
    Closed,
}

/// One that waited for the person and was closed, as its history lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    /// Its id.
    pub id: ConsultationId,
    /// What it was.
    pub what: String,
    /// Why it waited, where that was said.
    pub why: Option<String>,
    /// Who closed it, and as what.
    pub how: Ended,
    /// What was said when it was closed.
    pub word: Option<String>,
    /// When.
    pub at: Timestamp,
}

impl Settled {
    /// The number it was listed with while it waited.
    #[must_use]
    pub fn number(&self) -> &str {
        let short = number(&self.id);
        if short.is_empty() { &self.id.0 } else { short }
    }
}

/// The number in an id of this core (`c-e0000000042`: `42`).
fn number(id: &ConsultationId) -> &str {
    let digits = id.0.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let digits = digits.max(id.0.len().saturating_sub(10));
    id.0[digits..].trim_start_matches('0')
}

/// Whether the conversation opened it for the person: asked of nobody else,
/// with no external work or wait behind it.
pub(super) fn for_person(c: &Consultation) -> bool {
    c.from == c.to && c.wait().is_none() && c.commission.is_some()
}

fn told(mut c: Consultation) -> Consultation {
    if let Some(m) = c.commission.as_mut() {
        m.state = CommissionState::Done;
        m.ended = None;
    }
    c
}

fn task_evidence(e: &TaskEnded) -> String {
    let code = e
        .exit_code
        .map_or_else(String::new, |c| format!(", exit code {c}"));
    let path = e
        .path
        .as_ref()
        .map_or_else(String::new, |p| format!(", output in {p}"));
    let status = e.status.as_deref().unwrap_or("not given");
    format!("status {status}{code}{path}")
}

fn closed_note(id: &str) -> String {
    format!(
        "Commission {id} is closed already: nothing was sent. If there is something new, consult whoever asked and name it."
    )
}

fn report_note(id: &str, state: ReportState, with_answer: bool) -> String {
    let state = CommissionState::from(state).as_str();
    if with_answer {
        format!(
            "Commission {id}: {state}. It goes to whoever asked with this turn's answer, as one result, when the turn ends."
        )
    } else {
        format!("Commission {id}: {state}. It goes to whoever asked.")
    }
}
