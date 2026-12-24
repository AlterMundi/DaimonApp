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

use std::fmt::Write as _;

use crate::ids::{ConversationId, DeliveryId, SessionId, Timestamp, TurnId};
use crate::model::{
    Author, DeliveryKind, DeliveryState, ObligationState, Original, Phase, ResolveAction,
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
    /// The continuity block for the next prompt of a session whose harness
    /// compacted, or `None` when the record has nothing of a human here.
    pub(crate) fn continuity_block(&self, conv: &ConversationId, head: &str) -> Option<String> {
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
        if humans.is_empty() {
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
                &exchanges[exchanges.len() - keep..],
                &open,
                &decisions,
                &waiting,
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
            s.bound_after = None;
            self.put_session(s);
        }
    }

    /// The continuity block a session's next prompt carries, if it compacted.
    /// A record with nothing of a human here has nothing to give: the mark is
    /// cleared.
    pub(crate) fn continuity_due(&mut self, sid: &SessionId) -> Option<(Timestamp, String)> {
        let s = self.state.sessions.get(sid)?;
        let at = s.compacted?;
        let head = match &s.bound_after {
            None => format!("{HEAD}\nCompacted at {}.\n", when(at)),
            Some(replaced) => self.bound_head(replaced, at),
        };
        let block = self.continuity_block(&s.conversation, &head);
        if block.is_none() {
            self.continuity_given(sid, at);
        }
        Some((at, block?))
    }

    /// The block reached the harness: the mark is cleared, unless the
    /// harness compacted again since.
    pub(crate) fn continuity_given(&mut self, sid: &SessionId, at: Timestamp) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.compacted == Some(at)
        {
            s.compacted = None;
            s.bound_after = None;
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
        if let Some((_, at)) = given {
            self.continuity_given(sid, at);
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
        if let (Some((_, at)), true) = (carried, refused)
            && let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.compacted.is_none()
        {
            s.compacted = Some(at);
            self.put_session(s);
        }
    }
}

fn render(
    head: &str,
    exchanges: &[Exchange<'_>],
    open: &[String],
    decisions: &[String],
    waiting: &[String],
) -> String {
    let mut s = head.to_string();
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
/// paired human, whatever identifier an earlier entry kept.
fn who(o: &Original) -> String {
    if o.tribe_member() {
        return "a member of the tribe (who is not recorded; not your paired human)".into();
    }
    match &o.author {
        Author::Human { id } => match o.forwarded() {
            Some(by) => format!("human:{id}, forwarding a message of {by}"),
            None => format!("human:{id}"),
        },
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
