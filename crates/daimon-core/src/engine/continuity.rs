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
//! owner's role file and the files the work resumes from
//! ([`crate::direction`]); a file is a path and its digest, and its text only
//! where it is short. The project goes beside the block, as with any turn.
//! There are two ways to give it, and each leaves a [`Restoration`]: at once,
//! where the harness waits for it before its model goes on (1.17), and else
//! with the next prompt.

use std::fmt::Write as _;

use crate::contract::{ProjectContext, Request};
use crate::ids::{ConversationId, DeliveryId, RequestId, SessionId, Timestamp, TurnId};
use crate::margin;
use crate::model::{
    Author, DeliveryKind, DeliveryState, GoalStatus, ObligationState, Original, Phase, ProjectMark,
    ResolveAction, Restoration, RestoreRoute, RestoredFile,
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
/// Characters kept of the goal; `goal_get` has the rest.
const GOAL_CHARS: usize = 3_000;
/// Characters kept of a request the turn works on.
const REQUEST_CHARS: usize = 600;
/// Receipts a session keeps, the latest ones.
const RESTORATIONS: usize = 12;

/// What begins the block: why it is there, and what it is worth.
pub const HEAD: &str = "Your harness compacted this conversation's context: earlier messages are now its own summary, which can lose what the human said and what you answered. Below is the Gateway's record, verbatim and trimmed. Where the summary and this record differ, the record is right. Do not ask again for what the human already decided, and treat their requests as theirs.";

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
    /// The continuity block of a session whose harness compacted: what
    /// directs it, and the record of its human. `None` when there is neither.
    fn continuity_block(
        &self,
        conv: &ConversationId,
        compacted: Timestamp,
        direction: &str,
    ) -> Option<String> {
        let mut humans: Vec<&Original> = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == conv && o.author.is_human())
            // What has not reached the harness yet comes as an input, the
            // current turn's among it: it is not repeated here.
            .filter(|o| {
                !matches!(
                    o.phase,
                    Phase::Queued | Phase::Submitting | Phase::RetainedUnsent { .. }
                )
            })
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
        let exchanges = self.exchanges(window);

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

        let mut keep = exchanges.len().min(EXCHANGES);
        loop {
            let text = render(
                compacted,
                direction,
                &exchanges[exchanges.len() - keep..],
                &open,
                &decisions,
            );
            if text.len() <= MAX_BYTES {
                return Some(text);
            }
            if keep > 1 {
                keep -= 1;
                continue;
            }
            return Some(cut_bytes(&text, MAX_BYTES));
        }
    }

    /// The human's messages grouped by the answer that covered them, oldest
    /// first. A message with no delivered answer is an exchange of its own.
    fn exchanges<'a>(&self, humans: &[&'a Original]) -> Vec<Exchange<'a>> {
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
                answers
                    .iter()
                    .map(|d| d.text.trim())
                    .collect::<Vec<_>>()
                    .join("\n")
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

    /// Marks the session: its harness compacted (1.13).
    pub(crate) fn on_compacted(&mut self, sid: &SessionId) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned() {
            s.compacted = Some(self.now);
            self.put_session(s);
        }
        self.projects_compacted(sid);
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
                let _ = writeln!(
                    out,
                    "- Goal at revision {}{paused} (goal_get reads it whole): {}",
                    g.revision,
                    margin::indented(&trim(&g.objective, GOAL_CHARS), "    ")
                );
            }
        }
        let requests = live.into_iter().flatten().filter(|o| !o.author.is_human());
        for o in requests.take(OPEN) {
            let by = match (&o.author, &o.consultation) {
                (Author::Session { request, .. }, _) => format!("request {request}"),
                (_, Some(c)) => format!("commission {c}"),
                _ => "a message of the Gateway".into(),
            };
            let _ = writeln!(
                out,
                "- This turn works on {by}: {}",
                margin::indented(&trim(&o.text, REQUEST_CHARS), "    ")
            );
        }
        let workspace = self.state.conversations.get(conv).map(|c| &c.workspace);
        let (files, read, gaps) = self.direction_files(workspace.map(String::as_str));
        (given.files, given.gaps) = (read, gaps);
        out.push_str(&files);
        if out.is_empty() {
            return out;
        }
        format!("\nWhat directs this work, read now:\n{out}")
    }

    /// The owner's files that direct a conversation in this workspace, in
    /// words, with what a receipt keeps of them.
    pub(crate) fn direction_files(
        &self,
        workspace: Option<&str>,
    ) -> (String, Vec<RestoredFile>, Vec<String>) {
        let (mut out, mut read, mut gaps) = (String::new(), Vec::new(), Vec::new());
        let files = self.config.direction.as_ref().zip(workspace);
        for f in files.map_or_else(Vec::new, |(d, w)| d.now(w)) {
            let path = margin::name(&f.path);
            let what = if f.role {
                "Your role here"
            } else {
                "Resume from"
            };
            if let Some(why) = f.gap {
                let gap = format!("{path} could not be read: {}", margin::name(&why));
                let _ = writeln!(out, "- {what}: GAP, {gap}. Say so if you need it.");
                gaps.push(gap);
            } else {
                let digest = f.sha256.as_deref().unwrap_or("not digested");
                let _ = write!(out, "- {what}: {path} ({} bytes, {digest})", f.bytes);
                match &f.text {
                    Some(t) => {
                        let _ = writeln!(out, ":\n    {}", margin::indented(t.trim(), "    "));
                    }
                    None => out.push_str(". Read it before you go on.\n"),
                }
            }
            read.push(RestoredFile {
                path,
                sha256: f.sha256,
            });
        }
        (out, read, gaps)
    }

    /// What a session whose harness compacted is given back, and its receipt.
    /// `None`: it is owed nothing.
    fn owed_after_compaction(
        &self,
        sid: &SessionId,
        route: RestoreRoute,
        project: Option<&ProjectContext>,
        goal: bool,
    ) -> Option<(Restoration, Option<String>)> {
        let s = self.state.sessions.get(sid)?;
        let compacted = s.compacted?;
        let mut given = Restoration {
            compacted,
            at: self.now,
            route,
            goal: None,
            project: project.map(|p| ProjectMark {
                id: p.id.clone(),
                revision: p.revision.clone(),
            }),
            files: Vec::new(),
            gaps: Vec::new(),
            bytes: 0,
        };
        let live = self
            .live_turn(sid)
            .filter(|_| route == RestoreRoute::AtOnce);
        let asks: Option<Vec<&Original>> = live.map(|t| {
            t.originals
                .iter()
                .filter_map(|o| self.state.originals.get(o))
                .collect()
        });
        let mut direction = self.direction(&s.conversation, goal, asks.as_deref(), &mut given);
        let block = if self.state.is_child(&s.conversation) {
            // Nobody writes to a project's conversation: its record is the
            // dossier, whole within its own bound.
            let (dossier, _) = self.dossier_now(&s.conversation);
            if let Some(dossier) = dossier {
                let _ = write!(
                    direction,
                    "\nThe dossier of its project, read now:\n{dossier}"
                );
            }
            let head = format!("{HEAD}\nCompacted at {}.\n", when(compacted));
            (!direction.is_empty()).then(|| format!("{head}{}", direction.trim_end()))
        } else {
            direction.push_str(&self.index_block(&s.conversation));
            self.continuity_block(&s.conversation, compacted, &direction)
        };
        let project = project.map_or(0, |p| {
            p.status.len() + p.guide.as_ref().map_or(0, String::len)
        });
        given.bytes = (block.as_ref().map_or(0, String::len) + project) as u64;
        Some((given, block))
    }

    /// The continuity block this turn's prompt carries, if the session's
    /// harness compacted.
    pub(crate) fn continuity_with(
        &mut self,
        sid: &SessionId,
        turn: &TurnId,
        project: Option<&ProjectContext>,
        goal: bool,
    ) -> Option<String> {
        let (given, block) =
            self.owed_after_compaction(sid, RestoreRoute::NextPrompt, project, goal)?;
        self.links.entry(sid.clone()).or_default().reseed = Some((turn.clone(), given));
        if block.is_none() && project.is_none() {
            // There is nothing to give, whatever becomes of the turn.
            self.continuity_prepared(sid, turn);
        }
        block
    }

    /// It reached the harness: the mark is cleared, unless the harness
    /// compacted again since, and the receipt is kept.
    fn continuity_given(&mut self, sid: &SessionId, given: Restoration) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.compacted == Some(given.compacted)
        {
            s.compacted = None;
            if self.state.is_child(&s.conversation) {
                s.notes = self.state.dossiers.get(&s.conversation).map(|d| d.revision);
                // It was given the guide whole.
                if let Some(p) = given.project.clone().filter(|p| p.revision.is_some())
                    && given.route == RestoreRoute::AtOnce
                {
                    s.projects.retain(|m| m.id != p.id);
                    s.projects.push(p);
                }
            }
            s.restorations.push(given);
            let over = s.restorations.len().saturating_sub(RESTORATIONS);
            s.restorations.drain(..over);
            self.put_session(s);
        }
    }

    /// The block went with this prepared turn: it is given once committed.
    pub(crate) fn continuity_prepared(&mut self, sid: &SessionId, turn: &TurnId) {
        let given = self
            .links
            .get(sid)
            .and_then(|l| l.reseed.clone())
            .filter(|(t, _)| t == turn);
        if let Some((_, given)) = given {
            self.continuity_given(sid, given);
        }
    }

    /// The answer to a harness that compacted and waits: what it lost, with
    /// the project of its work as it was looked at just now.
    pub(crate) fn restore(
        &mut self,
        sid: &SessionId,
        request: RequestId,
        project: Option<Box<ProjectContext>>,
    ) {
        let owed = self.owed_after_compaction(sid, RestoreRoute::AtOnce, project.as_deref(), true);
        // Its prompt carried it already, or nothing is known to be lost.
        let (continuity, project) = match owed {
            Some((given, block)) => {
                self.links.entry(sid.clone()).or_default().restoring =
                    Some((request.clone(), given));
                (block, project)
            }
            None => (None, None),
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
    /// already marked.
    pub(crate) fn continuity_refused(&mut self, sid: &SessionId, turn: &TurnId, refused: bool) {
        let carried = self
            .links
            .get_mut(sid)
            .and_then(|l| l.reseed.take_if(|(t, _)| t == turn));
        if let (Some((_, given)), true) = (carried, refused)
            && let Some(mut s) = self.state.sessions.get(sid).cloned()
        {
            s.restorations.retain(|r| r != &given);
            if s.compacted.is_none() {
                s.compacted = Some(given.compacted);
            }
            self.put_session(s);
        }
    }
}

fn render(
    compacted: Timestamp,
    direction: &str,
    exchanges: &[Exchange<'_>],
    open: &[String],
    decisions: &[String],
) -> String {
    let mut s = format!("{HEAD}\nCompacted at {}.\n", when(compacted));
    s.push_str(direction);
    if !exchanges.is_empty() {
        s.push_str("\nLast exchanges with the human, oldest first:\n");
        for x in exchanges {
            for o in &x.humans {
                let _ = writeln!(
                    s,
                    "- {} {} wrote: {}",
                    when(o.receipts.reception),
                    who(o),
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
    s.trim_end().to_string()
}

/// `2026-12-20 02:56 UTC`.
fn when(t: Timestamp) -> String {
    let r = t.rfc3339();
    format!("{} {} UTC", &r[..10], &r[11..16])
}

/// Who wrote it, as the record tells it: a member of the tribe is never the
/// paired human, whatever identifier an earlier entry kept.
fn who(o: &Original) -> String {
    if o.tribe_member() {
        return "a member of the tribe (who is not recorded; not your paired human)".into();
    }
    match &o.author {
        Author::Human { id } => format!("human:{id}"),
        other => format!("{other:?}"),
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
