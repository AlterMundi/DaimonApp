//! Continuity after a native compaction (contract 1.13, #1802).
//!
//! A harness compacts its own context: one replaces the conversation with
//! a summary, another keeps a summary and its most recent user messages and
//! drops every answer of its own. Either way the live conversation with the
//! human is what goes. The core holds the whole record, so the next prompt of
//! the session begins with a block built from it: the last exchanges with
//! the human (their words and the answers delivered to them, verbatim and
//! trimmed), their requests with no delivered answer, and the decisions they
//! stated. The old engine's historySeed is the precedent, with its bound.
//!
//! Before the record goes what directs the work, read now: the goal, the
//! owner's files that direct it, whole, and those it resumes from
//! ([`crate::direction`]). There are two ways to give it, and each leaves a
//! [`Restoration`]: at once, where the harness waits for it before its model
//! goes on (1.24), and else with the next prompt.

use std::fmt::Write as _;

use crate::contract::{ProjectContext, Request};
use crate::direction::DirectionFile;
use crate::ids::{ConversationId, DeliveryId, RequestId, SessionId, Timestamp, TurnId};
use crate::margin;
use crate::model::{
    Author, Compacting, Delivery, DeliveryKind, DeliveryState, FileGiven, GoalStatus, LeftOut,
    ObligationState, Original, Phase, ProjectMark, ResolveAction, Restoration, RestoreCause,
    RestoreRoute, RestoredFile, Session, Turn,
};

use super::Core;

/// The largest block, in bytes: the old engine's historySeed bound.
pub const MAX_BYTES: usize = 12 * 1024;
/// Exchanges with the human the block keeps at most, the latest ones.
pub const EXCHANGES: usize = 6;
/// The human originals looked at for open requests and decisions.
const WINDOW: usize = 50;
/// Characters kept of one human message and of one answer in an exchange.
const HUMAN_CHARS: usize = 1_200;
const ANSWER_CHARS: usize = 1_500;
/// Open requests and decisions listed at most, and characters of each.
const OPEN: usize = 6;
const OPEN_CHARS: usize = 400;
const DECISIONS: usize = 8;
const DECISION_CHARS: usize = 300;
// What directs the work goes beside [`MAX_BYTES`]. These bounds count what is
// given, margins included; what goes over one is cut or only named, in sight
// of the model and in the receipt.
/// The goal; `goal_get` has the rest of a longer one.
const GOAL_BYTES: usize = 16 * 1024;
/// The texts of the owner's files, together.
const FILES_BYTES: usize = 32 * 1024;
/// A file is not cut to less than this: it is named.
const FILE_LEAST: usize = 1024;
/// The files that are named at most.
const FILES: usize = 8;
/// The requests the turn works on, together, and characters of each.
const REQUESTS_BYTES: usize = 4 * 1024;
const REQUEST_CHARS: usize = 600;
/// The longest block there can be, so that a harness that takes it in parts
/// can tell how many it needs.
pub const BLOCK_MAX: usize = 70 * 1000;
/// Receipts a session keeps, the latest ones.
const RESTORATIONS: usize = 12;

/// In place of what you answered in a stretch that is not carried on.
const NOT_CARRIED: &str =
    "[answered in a stretch of this conversation that you were asked not to carry on]";

/// What begins the block: why it is there, and what it is worth.
pub const HEAD: &str = "Your harness compacted this conversation's context: earlier messages are now its own summary, which can lose what the human said and what you answered. Below is the Gateway's record, verbatim and trimmed. Where the summary and this record differ, the record is right. Do not ask again for what the human already decided, and treat their requests as theirs.";

/// The same after a restart, which loses nothing of the conversation: only
/// what directs it may have changed meanwhile.
pub const RESTARTED: &str = "Your harness was started again with this same conversation. What directs it is given as it is now; where you read it otherwise before, this is right.";

/// The same with the first prompt of a new session.
pub const OPENED: &str =
    "Your session is new. What directs this conversation is given as it is now.";

/// Words that state a decision or a standing instruction, in the languages
/// our humans write (lowercase, matched inside a sentence).
const DECISION_MARKERS: &[&str] = &[
    // Spanish
    "decid",
    "decisión",
    "elegí",
    "elijo",
    "elegimos",
    "vamos con",
    "usemos",
    "quiero que",
    "prefiero",
    "a partir de ahora",
    "de ahora en adelante",
    "no hagas",
    "no uses",
    "aprob",
    "queda así",
    // English
    "decided",
    "decision",
    "let's go with",
    "go with",
    "we'll use",
    "i want",
    "prefer",
    "from now on",
    "don't",
    "do not",
    "approve",
];

/// One exchange: the human's messages a single answer covered, and that
/// answer as delivered.
struct Exchange<'a> {
    humans: Vec<&'a Original>,
    answer: Option<String>,
    key: Option<Vec<DeliveryId>>,
}

impl Core {
    /// The continuity block of a session that lost the conversation from its
    /// context, under a head that says why: what directs it, and the record of
    /// its human. `None` when there is neither.
    fn continuity_block(
        &self,
        conv: &ConversationId,
        head: &str,
        direction: &str,
    ) -> Option<String> {
        let of = self.state.conversations.get(conv);
        let left_out = of.map_or(&[][..], |c| &c.left_out);
        let mut humans: Vec<&Original> = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == conv)
            .filter(|o| o.author.is_human() || o.heard().is_some())
            // What has not reached the harness yet comes as an input, the
            // current turn's among it: it is not repeated here.
            .filter(|o| {
                !matches!(
                    o.phase,
                    Phase::Queued | Phase::Submitting | Phase::RetainedUnsent { .. }
                )
            })
            .filter(|o| o.again.is_none())
            .filter(|o| !left_out.iter().any(|l| l.has(o.receipts.reception)))
            .filter(|o| {
                !matches!(
                    o.phase,
                    Phase::Resolved {
                        action: ResolveAction::Dismissed
                    }
                )
            })
            .collect();
        humans.sort_by(|a, b| (a.receipts.reception, &a.id).cmp(&(b.receipts.reception, &b.id)));
        if humans.is_empty() && direction.is_empty() {
            return None;
        }
        let window = &humans[humans.len().saturating_sub(WINDOW)..];
        let exchanges = self.exchanges(window, left_out);

        let open: Vec<String> = window
            .iter()
            .filter(|o| self.still_asked(o))
            .rev()
            .take(OPEN)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|o| {
                let why = match (&o.phase, o.obligation.as_ref().map(|ob| &ob.state)) {
                    (_, Some(ObligationState::AwaitingConsultation { .. })) => {
                        "waiting for a consultation"
                    }
                    (Phase::Uncertain { .. }, _) => "its turn ended with no known outcome",
                    (Phase::Interrupted, _) => "its turn was interrupted",
                    (Phase::Reconciliation { .. }, _) => "its turn could not finish",
                    (Phase::Unanswered { .. }, _) => "its turn had no answer for it",
                    _ => "no answer delivered",
                };
                format!(
                    "- {} {}: {} ({why})",
                    when(o.receipts.reception),
                    who(o),
                    trim(&o.text, OPEN_CHARS)
                )
            })
            .collect();

        let shown = exchanges.len().saturating_sub(EXCHANGES);
        let decisions = self.decisions(&exchanges, shown);

        let waiting: Vec<String> = self
            .person_items(conv)
            .into_iter()
            .rev()
            .take(OPEN)
            .map(|(id, what)| format!("- commission {id}: {what}"))
            .collect();

        let mut keep = exchanges.len().min(EXCHANGES);
        loop {
            let text = render(
                head,
                direction,
                &exchanges[exchanges.len() - keep..],
                &open,
                &decisions,
                &waiting,
            );
            // What directs the work has bounds of its own and is never cut
            // for the record's.
            let most = MAX_BYTES + direction.len();
            if text.len() <= most {
                return Some(text);
            }
            if keep > 1 {
                keep -= 1;
                continue;
            }
            return Some(cut_bytes(&text, most));
        }
    }

    /// The human's messages grouped by the answer that covered them, oldest
    /// first. A message with no delivered answer is an exchange of its own.
    /// Of an answer, what is of a stretch that is not carried on is only
    /// said to be so.
    fn exchanges<'a>(&self, humans: &[&'a Original], left_out: &[LeftOut]) -> Vec<Exchange<'a>> {
        let mut out: Vec<Exchange<'a>> = Vec::new();
        for o in humans {
            let mut answers: Vec<_> = self
                .state
                .idx
                .covering
                .get(&o.id)
                .into_iter()
                .flatten()
                .filter_map(|d| self.state.deliveries.get(d))
                .filter(|d| d.kind == DeliveryKind::Answer)
                .filter(|d| matches!(d.state, DeliveryState::Published { .. }))
                .collect();
            answers
                .sort_by(|a, b| (a.created_at, a.part, &a.id).cmp(&(b.created_at, b.part, &b.id)));
            let key = (!answers.is_empty()).then(|| answers.iter().map(|d| d.id.clone()).collect());
            if let Some(last) = out.last_mut()
                && key.is_some()
                && last.key == key
            {
                last.humans.push(o);
                continue;
            }
            let answer = key.as_ref().map(|_| {
                let carried = |d: &&&Delivery| !left_out.iter().any(|l| l.has(d.created_at));
                let mut text: Vec<&str> = answers
                    .iter()
                    .filter(carried)
                    .map(|d| d.text.trim())
                    .collect();
                if text.len() < answers.len() {
                    text.push(NOT_CARRIED);
                }
                text.join("\n")
            });
            out.push(Exchange {
                humans: vec![o],
                answer,
                key,
            });
        }
        out
    }

    /// Asked and not answered: no answer reached the human, and no human
    /// settled it.
    fn still_asked(&self, o: &Original) -> bool {
        if matches!(o.phase, Phase::Resolved { .. }) {
            return false;
        }
        if matches!(
            o.obligation.as_ref().map(|ob| &ob.state),
            Some(ObligationState::Released)
        ) && !matches!(o.phase, Phase::Interrupted)
        {
            return false;
        }
        !self
            .state
            .idx
            .covering
            .get(&o.id)
            .into_iter()
            .flatten()
            .filter_map(|d| self.state.deliveries.get(d))
            .any(|d| {
                d.kind == DeliveryKind::Answer && matches!(d.state, DeliveryState::Published { .. })
            })
    }

    /// Decisions the human stated before the exchanges the block shows: an
    /// answer to a question we asked them, or a sentence that decides. The
    /// latest ones, oldest first.
    fn decisions(&self, exchanges: &[Exchange<'_>], before: usize) -> Vec<String> {
        let mut out = Vec::new();
        for (i, x) in exchanges[..before].iter().enumerate().rev() {
            let asked = i
                .checked_sub(1)
                .and_then(|p| exchanges[p].answer.as_deref())
                .and_then(last_question);
            for o in x.humans.iter().rev() {
                if out.len() >= DECISIONS {
                    break;
                }
                // Only the paired human's words are their decisions
                // (`human_authority`): never a member of the tribe's.
                if !self.human_authority(o) {
                    continue;
                }
                let at = when(o.receipts.reception);
                let by = who(o);
                if let (Some(q), true) = (&asked, std::ptr::eq(*o, x.humans[0])) {
                    out.push(format!(
                        "- {at} {by}, answering your question \"{}\": {}",
                        trim(q, 160),
                        trim(&o.text, DECISION_CHARS)
                    ));
                    continue;
                }
                let found: Vec<&str> = sentences(&o.text).filter(|s| decides(s)).collect();
                if !found.is_empty() {
                    out.push(format!(
                        "- {at} {by}: {}",
                        trim(&found.join(" "), DECISION_CHARS)
                    ));
                }
            }
        }
        out.reverse();
        out
    }

    /// The harness compacts while this turn runs, or no longer does (1.33).
    pub(crate) fn compacting(&mut self, sid: &SessionId, turn: &TurnId, now: bool) {
        let live = |t: &&Turn| &t.session == sid && t.is_live();
        let Some(mut t) = self.state.turns.get(turn).filter(live).cloned() else {
            return;
        };
        match &mut t.compacting {
            Some(c) if c.until.is_none() && now => return,
            Some(c) if c.until.is_none() => t.compacts_no_more(self.now),
            _ if !now => return,
            other => {
                *other = Some(Compacting {
                    since: self.now,
                    until: None,
                });
            }
        }
        self.put_turn(t);
    }

    /// Marks the session: its harness compacted (1.13).
    pub(crate) fn on_compacted(&mut self, sid: &SessionId) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned() {
            let why = s.not_restored.take();
            if let Some(before) = s.compacted.replace(self.now) {
                let mut lost =
                    self.receipt(RestoreCause::Compacted, before, RestoreRoute::NotGiven);
                lost.why = why;
                Self::keep(&mut s, lost);
            }
            self.put_session(s);
        }
        self.project_compacted(sid);
    }

    /// The harness went on without it: why is kept until it is given.
    pub(crate) fn not_restored(&mut self, sid: &SessionId, why: String) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.compacted.is_some()
        {
            s.not_restored = Some(why);
            self.put_session(s);
        }
    }

    const fn receipt(
        &self,
        cause: RestoreCause,
        compacted: Timestamp,
        route: RestoreRoute,
    ) -> Restoration {
        Restoration {
            cause,
            compacted,
            at: self.now,
            route,
            turn: None,
            why: None,
            bound_after: None,
            goal: None,
            project: None,
            files: Vec::new(),
            gaps: Vec::new(),
            bytes: 0,
        }
    }

    /// Keeps a receipt, among the latest ones.
    fn keep(s: &mut Session, given: Restoration) {
        s.restorations.push(given);
        let over = s.restorations.len().saturating_sub(RESTORATIONS);
        s.restorations.drain(..over);
    }

    /// What directs the work, as it is now, and its receipt. `goal`: the
    /// prompt does not carry the goal itself. `live`: the turn that goes on,
    /// whose requests its prompt no longer says.
    fn direction(
        &self,
        conv: &ConversationId,
        goal: bool,
        live: Option<&[&Original]>,
        given: &mut Restoration,
    ) -> String {
        let mut out = String::new();
        let standing = |s: &GoalStatus| matches!(s, GoalStatus::Active | GoalStatus::Paused);
        if let Some(g) = self.state.goals.get(conv).filter(|g| standing(&g.status)) {
            given.goal = Some(g.revision);
            if goal {
                let paused = if g.status == GoalStatus::Paused {
                    ", paused"
                } else {
                    ""
                };
                let (said, whole) = within(&g.objective, GOAL_BYTES);
                let _ = writeln!(out, "- Goal at revision {}{paused}: {said}", g.revision);
                if !whole {
                    out.push_str("    [CUT HERE: read the rest with goal_get before you go on]\n");
                    given.gaps.push(format!(
                        "the goal is cut, for its length ({} bytes)",
                        g.objective.len()
                    ));
                }
            }
        }
        let requests = || live.into_iter().flatten().filter(|o| !o.author.is_human());
        let mut room = REQUESTS_BYTES;
        for o in requests().take(OPEN) {
            let by = match (&o.author, &o.consultation) {
                (Author::Session { request, .. }, _) => {
                    format!("request {}", margin::name(request))
                }
                (Author::ExternalWriter { .. }, _) => {
                    "words written directly into your native session".into()
                }
                (_, Some(c)) => format!("commission {c}"),
                _ => "a message of the Gateway".into(),
            };
            let (said, whole) = within(&trim(&o.text, REQUEST_CHARS), room);
            room -= said.len();
            let cut = if whole { "" } else { " [CUT HERE]" };
            let _ = writeln!(out, "- This turn works on {by}: {said}{cut}");
            if !whole {
                given.gaps.push(format!("{by} is cut, for its length"));
            }
        }
        let more = requests().count().saturating_sub(OPEN);
        if more > 0 {
            let gap = format!("{more} more requests of this turn are not repeated here");
            let _ = writeln!(out, "- GAP: {gap}.");
            given.gaps.push(gap);
        }
        let workspace = self.workspace(conv);
        let files = self.config.direction.as_ref().zip(workspace);
        files_that_direct(
            files.map_or_else(Vec::new, |(d, w)| d.now(&w)),
            &mut out,
            given,
        );
        if out.is_empty() {
            return out;
        }
        format!("\nWhat directs this work, read now:\n{out}")
    }

    /// What a session is given back, and its receipt. `None`: it is owed
    /// nothing.
    fn owed_back(
        &self,
        sid: &SessionId,
        route: RestoreRoute,
        goal: bool,
    ) -> Option<(Restoration, Option<String>)> {
        let s = self.state.sessions.get(sid)?;
        let next = route == RestoreRoute::NextPrompt;
        let (cause, at) = match (s.compacted, &s.bound_after) {
            (Some(at), _) => (RestoreCause::Compacted, at),
            (None, Some(b)) if next => (RestoreCause::Bound, b.at),
            _ => {
                (self.links.get(sid)?.began).filter(|_| next && self.config.direction.is_some())?
            }
        };
        let mut given = self.receipt(cause, at, route);
        given.bound_after.clone_from(&s.bound_after);
        given.why.clone_from(&s.not_restored);
        let live = self
            .live_turn(sid)
            .filter(|_| route == RestoreRoute::AtOnce);
        let asks: Option<Vec<&Original>> = live.map(|t| {
            t.originals
                .iter()
                .filter_map(|o| self.state.originals.get(o))
                .collect()
        });
        let direction = self.direction(&s.conversation, goal, asks.as_deref(), &mut given);
        let headed =
            |head| (!direction.is_empty()).then(|| format!("{head}\n{}", direction.trim_end()));
        let block = match cause {
            RestoreCause::Compacted | RestoreCause::Bound => {
                let bound = s.bound_after.as_ref();
                let mut head = bound.map_or_else(String::new, |b| self.bound_head(b));
                if cause == RestoreCause::Compacted {
                    let _ = writeln!(head, "{HEAD}\nCompacted at {}.", when(at));
                }
                self.continuity_block(&s.conversation, &head, &direction)
            }
            // These lost nothing of the record.
            RestoreCause::Restarted => headed(RESTARTED),
            RestoreCause::Opened => headed(OPENED),
        };
        given.bytes = block.as_ref().map_or(0, String::len) as u64;
        Some((given, block))
    }

    /// The continuity block this turn's prompt carries, if one is owed.
    pub(crate) fn continuity_with(
        &mut self,
        sid: &SessionId,
        turn: &TurnId,
        goal: bool,
    ) -> Option<String> {
        let (mut given, block) = self.owed_back(sid, RestoreRoute::NextPrompt, goal)?;
        if block.is_none() {
            self.nothing_owed(sid, given.cause);
            return None;
        }
        given.turn = Some(turn.clone());
        self.links.entry(sid.clone()).or_default().reseed = Some(given);
        block
    }

    /// There is nothing to give back: the mark goes and leaves no receipt.
    fn nothing_owed(&mut self, sid: &SessionId, cause: RestoreCause) {
        if let Some(l) = self.links.get_mut(sid) {
            l.began = None;
        }
        if matches!(cause, RestoreCause::Compacted | RestoreCause::Bound)
            && let Some(mut s) = self.state.sessions.get(sid).cloned()
        {
            (s.compacted, s.not_restored, s.bound_after) = (None, None, None);
            self.put_session(s);
        }
    }

    /// It reached the harness: the mark is cleared, unless the harness
    /// compacted again since, and the receipt is kept.
    fn continuity_given(&mut self, sid: &SessionId, given: Restoration) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        if given.cause == RestoreCause::Compacted {
            if s.compacted != Some(given.compacted) {
                return;
            }
            (s.compacted, s.not_restored) = (None, None);
        }
        if given.bound_after.is_some() {
            s.bound_after = None;
        }
        // One way or the other it was given the files as they are.
        if let Some(l) = self.links.get_mut(sid) {
            l.began = None;
        }
        if let Some(p) = &given.project {
            s.guide.clone_from(&p.revision);
        }
        Self::keep(&mut s, given);
        self.put_session(s);
    }

    /// The block went with this prepared turn: it is given once committed.
    pub(crate) fn continuity_prepared(&mut self, sid: &SessionId, turn: &TurnId) {
        if let Some(given) = self.carried(sid, turn) {
            self.continuity_given(sid, given);
        }
    }

    /// The receipt of what this prepared turn carries.
    fn carried(&mut self, sid: &SessionId, turn: &TurnId) -> Option<Restoration> {
        let link = self.links.get_mut(sid)?;
        link.reseed.take_if(|r| r.turn.as_ref() == Some(turn))
    }

    /// The answer to a harness that compacted and waits: what it lost.
    pub(crate) fn restore(
        &mut self,
        sid: &SessionId,
        request: RequestId,
        project: Option<Box<ProjectContext>>,
    ) {
        // `None`: its prompt carried it already, or nothing is known to be lost.
        let continuity = match self.owed_back(sid, RestoreRoute::AtOnce, true) {
            Some((mut given, block)) if block.is_some() || project.is_some() => {
                given.project = project.as_ref().map(|p| ProjectMark {
                    id: p.id.clone(),
                    revision: p.revision.clone(),
                });
                let link = self.links.entry(sid.clone()).or_default();
                link.restoring = Some((request.clone(), given));
                block
            }
            Some((given, _)) => {
                self.nothing_owed(sid, given.cause);
                None
            }
            None => None,
        };
        self.send(
            sid,
            Request::Restore {
                request,
                continuity,
                project,
            },
        );
    }

    /// The harness took that answer.
    pub(crate) fn on_restored(&mut self, sid: &SessionId, request: &RequestId, bytes: u64) {
        let taken = self
            .links
            .get_mut(sid)
            .and_then(|l| l.restoring.take_if(|(r, _)| r == request));
        if let Some((_, given)) = taken {
            let at = self.now;
            self.continuity_given(sid, Restoration { at, bytes, ..given });
        }
    }

    /// A turn that carried the block (a granted continuation, a committed
    /// turn) and ended refused before any work: the harness never read it,
    /// so the next prompt carries it again, unless a newer compaction is
    /// already marked. The receipt names the turn, so this holds for one that
    /// an earlier process of the entry gave.
    pub(crate) fn continuity_refused(&mut self, sid: &SessionId, turn: &TurnId, refused: bool) {
        self.carried(sid, turn);
        let Some(mut s) = self.state.sessions.get(sid).filter(|_| refused).cloned() else {
            return;
        };
        let with = |r: &Restoration| r.turn.as_ref() == Some(turn);
        let Some(i) = s.restorations.iter().rposition(with) else {
            return;
        };
        let given = s.restorations.remove(i);
        match given.cause {
            RestoreCause::Compacted if s.compacted.is_none() => {
                (s.compacted, s.not_restored) = (Some(given.compacted), given.why);
            }
            RestoreCause::Restarted | RestoreCause::Opened => {
                if let Some(l) = self.links.get_mut(sid) {
                    l.began = Some((given.cause, given.compacted));
                }
            }
            RestoreCause::Compacted | RestoreCause::Bound => {}
        }
        s.bound_after = given.bound_after.or(s.bound_after);
        self.put_session(s);
    }
}

/// The owner's files, in words, with what the receipt keeps of them.
fn files_that_direct(files: Vec<DirectionFile>, out: &mut String, given: &mut Restoration) {
    let mut room = FILES_BYTES;
    let more = files.len().saturating_sub(FILES);
    for f in files.into_iter().take(FILES) {
        let path = margin::name(&f.path);
        let what = if f.directs {
            "Directs you"
        } else {
            "Resume from"
        };
        let digest = f.sha256.as_deref().unwrap_or("not digested");
        let named = format!("- {what}: {path} ({} bytes, {digest})", f.bytes);
        let (part, gap) = match (&f.gap, &f.text) {
            (Some(why), _) => {
                let gap = format!("{path} could not be read: {}", margin::name(why));
                let _ = writeln!(out, "- {what}: GAP, {gap}. Say so if you need it.");
                (FileGiven::Unread, Some(gap))
            }
            (None, None) => (
                FileGiven::Pointer,
                Some(format!(
                    "{path} is only named: it is not text, or too long to read"
                )),
            ),
            (None, Some(text)) => {
                let (said, whole) = within(text.trim_end(), room);
                if whole {
                    room -= said.len();
                    let _ = writeln!(out, "{named}:\n    {said}");
                    (FileGiven::Whole, None)
                } else if f.directs && room >= FILE_LEAST {
                    room = 0;
                    let _ = writeln!(
                        out,
                        "{named}:\n    {said}\n    [CUT HERE: read the rest in {path} before you go on]"
                    );
                    let gap = format!("{path} is cut, for its length ({} bytes)", f.bytes);
                    (FileGiven::Cut, Some(gap))
                } else {
                    let gap = format!(
                        "{path} is only named: there was no room for its {} bytes",
                        f.bytes
                    );
                    (FileGiven::Pointer, Some(gap))
                }
            }
        };
        if part == FileGiven::Pointer {
            let _ = writeln!(out, "{named}. Not given here: read it before you go on.");
        }
        given.gaps.extend(gap);
        given.files.push(RestoredFile {
            path,
            sha256: f.sha256,
            given: part,
        });
    }
    if more > 0 {
        let gap = format!("{more} more files are configured, over the {FILES} that are given");
        let _ = writeln!(out, "- GAP: {gap}.");
        given.gaps.push(gap);
    }
}

/// The text behind the margin of an entry, cut where it takes more than
/// `room` bytes there; and whether it is whole.
fn within(text: &str, room: usize) -> (String, bool) {
    let said = margin::indented(text, "    ");
    let whole = said.len() <= room;
    (if whole { said } else { cut_bytes(&said, room) }, whole)
}

fn render(
    head: &str,
    direction: &str,
    exchanges: &[Exchange<'_>],
    open: &[String],
    decisions: &[String],
    waiting: &[String],
) -> String {
    let mut s = head.to_string();
    s.push_str(direction);
    if !exchanges.is_empty() {
        s.push_str("\nLast exchanges with the human, oldest first:\n");
        for x in exchanges {
            for o in &x.humans {
                let _ = writeln!(
                    s,
                    "- {} {}{}: {}",
                    when(o.receipts.reception),
                    who(o),
                    if o.heard().is_some() { "" } else { " wrote" },
                    indent(&trim(&o.text, HUMAN_CHARS))
                );
            }
            match &x.answer {
                Some(a) => {
                    let _ = writeln!(s, "  You answered: {}", indent(&trim(a, ANSWER_CHARS)));
                }
                None => s.push_str("  No answer of yours reached them.\n"),
            }
        }
    }
    if !open.is_empty() {
        s.push_str("\nTheir requests with no delivered answer:\n");
        for line in open {
            let _ = writeln!(s, "{}", indent(line));
        }
    }
    if !decisions.is_empty() {
        s.push_str("\nDecisions they stated earlier:\n");
        for line in decisions {
            let _ = writeln!(s, "{}", indent(line));
        }
    }
    if !waiting.is_empty() {
        s.push_str("\nWhat you opened for them and is still open (report closes it):\n");
        for line in waiting {
            let _ = writeln!(s, "{line}");
        }
    }
    s.trim_end().to_string()
}

/// `2026-12-20 02:56 UTC`.
pub(super) fn when(t: Timestamp) -> String {
    let r = t.rfc3339();
    format!("{} {} UTC", &r[..10], &r[11..16])
}

/// Who wrote it, as the record tells it: a member of the tribe is never the
/// paired human, whatever identifier an earlier entry kept, and neither is
/// somebody that a microphone heard.
fn who(o: &Original) -> String {
    if let Some(heard) = o.heard() {
        return heard.told();
    }
    if o.tribe_member() {
        return "a member of the tribe (who is not recorded; not your paired human)".into();
    }
    match &o.author {
        Author::Human { id } => match o.forwarded() {
            Some(by) => format!("human:{id}, forwarding a message of {by}"),
            None => format!("human:{id}"),
        },
        other => match o.asked_on() {
            Some(heard) => format!("{other:?}, {}", heard.behind()),
            None => format!("{other:?}"),
        },
    }
}

/// Every line after the first is indented, so no line of a text can pass
/// for another entry of the block.
fn indent(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join("\n    ")
}

/// At most `max` characters: the beginning and the end, with what was left
/// out counted between them.
pub(crate) fn trim(text: &str, max: usize) -> String {
    let text = text.trim();
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    let head = max * 2 / 3;
    let tail = max - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(n - tail).collect();
    format!(
        "{} [… {} characters left out …] {}",
        start.trim_end(),
        n - head - tail,
        end.trim_start()
    )
}

fn cut_bytes(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn sentences(text: &str) -> impl Iterator<Item = &str> {
    text.split(['.', '!', '?', '\n', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn decides(sentence: &str) -> bool {
    let s = sentence.to_lowercase();
    DECISION_MARKERS.iter().any(|m| s.contains(m))
}

/// The last question of an answer, if it asked one.
fn last_question(answer: &str) -> Option<String> {
    let end = answer.rfind('?')?;
    let start = answer[..end]
        .rfind(['.', '!', '?', '\n'])
        .map_or(0, |i| i + 1);
    let q = answer[start..=end].trim();
    (!q.is_empty()).then(|| q.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The room is what the text takes behind its margin, not what it had: one
    /// that fits only without the margin is cut, and said to be.
    #[test]
    fn a_text_is_measured_behind_its_margin() {
        let text = "ab\n".repeat(9) + "ab";
        let taken = text.len() + 9 * 4;
        assert_eq!(within(&text, taken), (text.replace('\n', "\n    "), true));
        for room in [taken - 1, text.len()] {
            let (said, whole) = within(&text, room);
            assert!(!whole && said.len() <= room, "{room}: {}", said.len());
        }
    }

    #[test]
    fn trimming_keeps_both_ends_and_counts_the_rest() {
        let t = "a".repeat(100) + &"b".repeat(100);
        let out = trim(&t, 30);
        assert!(out.starts_with(&"a".repeat(20)), "{out}");
        assert!(out.ends_with(&"b".repeat(10)), "{out}");
        assert!(out.contains("170 characters left out"), "{out}");
        assert_eq!(trim("short", 30), "short");
    }

    #[test]
    fn a_question_and_a_decision_are_found() {
        assert_eq!(
            last_question("Done. Which one plans, Carbon or Neon? I wait.").as_deref(),
            Some("Which one plans, Carbon or Neon?")
        );
        assert!(decides("Vamos con Carbon como planner"));
        assert!(decides("From now on, one release for all topics"));
        assert!(!decides("Gracias, se ve bien"));
    }

    #[test]
    fn the_cut_respects_characters() {
        assert_eq!(cut_bytes("añb", 2), "a");
    }
}
