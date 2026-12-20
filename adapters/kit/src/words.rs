//! Words before work (#1687): after a person's message, the first thing they
//! see is what was understood and what will be done. While a person has no
//! words yet, a tool call is refused with a reason that asks for them, at
//! most [`REFUSALS`] times in a row; a tool the harness gives no chance to
//! refuse is answered with one steer that says the same. Work that goes on
//! after that is told to the core ([`AdapterEvent::Silent`]) and never held.

use std::time::{Duration, Instant};

use daimon_core::contract::AdapterEvent;
use daimon_core::ids::AttemptId;

use crate::driver::{Backend, Driver, Kit};
use crate::render;

/// The refusals before the tool runs anyway.
const REFUSALS: u8 = 2;

/// How long a person waits for the words a steer asked for, before the core
/// is told: the one delay of this rule, only where no tool can be refused
/// (option `words-wait-ms`).
const WORDS_WAIT: Duration = Duration::from_secs(60);

/// What the people of a turn still wait for.
#[derive(Default)]
pub struct Words {
    /// A person's message has no words yet.
    owed: bool,
    refused: u8,
    /// The model step refused last, and when: its parallel calls are one
    /// refusal. No later step can ask before that answer.
    step: Option<String>,
    refused_at: Option<Instant>,
    /// The steer that asked for words, when, and whether it is answered.
    steer: Option<(AttemptId, Instant, bool)>,
    /// The core was told.
    silent: bool,
    /// Messages completed in this turn.
    said: u32,
    /// The texts of a person's steers the harness took that the model has
    /// not read yet, where the harness tells when it reads one
    /// ([`crate::Native::SteerRead`]), with their attempts.
    unread: Vec<(String, AttemptId)>,
    /// The texts of a person's steers the model read before the harness's
    /// answer to them: that answer owes nothing more.
    read_early: Vec<String>,
}

impl Words {
    /// For a turn or a steer with a person's message.
    pub fn owe(&mut self) {
        *self = Self {
            owed: true,
            said: self.said,
            unread: std::mem::take(&mut self.unread),
            read_early: std::mem::take(&mut self.read_early),
            ..Self::default()
        };
    }

    /// The harness took a steer with a person's message, by its text, under
    /// this attempt. `at_read`: the harness says when the model reads it, and
    /// the words are owed from then; otherwise from now. Where the model
    /// already read it, the debt was made then and is not made again, even
    /// if words answered it since, nor are its refusals or its notice given
    /// again. True: the model has not read it yet, and the core is told so
    /// (#1795 review r5).
    pub fn steered(&mut self, text: String, attempt: AttemptId, at_read: bool) -> bool {
        if let Some(i) = self.read_early.iter().position(|t| *t == text) {
            self.read_early.remove(i);
            return false;
        }
        if !at_read {
            self.owe();
            return false;
        }
        self.unread.push((text, attempt));
        true
    }

    /// The model read a steer, by its text; `pending` is the attempt of a
    /// person's steer of that text whose answer has not come yet. A message
    /// completed before the read was written without it: that person is
    /// owed words from the read, whichever came first, the read or the
    /// answer. Each person's message read anew has its own right to words,
    /// to the refusals that ask for them and to a notice, whatever the one
    /// before it used up (#1795 review r5). The attempt read, if any.
    pub fn read(&mut self, text: &str, pending: Option<AttemptId>) -> Option<AttemptId> {
        let attempt = if let Some(i) = self.unread.iter().position(|(t, _)| t == text) {
            self.unread.remove(i).1
        } else {
            let attempt = pending.filter(|_| !self.read_early.iter().any(|t| t == text))?;
            self.read_early.push(text.to_owned());
            attempt
        };
        self.owe();
        Some(attempt)
    }

    /// A person still waits for words.
    #[cfg(test)]
    fn owes(&self) -> bool {
        self.owed
    }

    /// The model completed a message: its number in the turn.
    pub fn said(&mut self) -> u32 {
        self.owed = false;
        self.said += 1;
        self.said - 1
    }
}

/// A tool call the harness holds until it is answered.
pub struct Asked {
    /// The backend's name for it.
    pub token: String,
    /// The model step that made it, when known.
    pub step: Option<String>,
    /// When it was asked.
    pub at: Instant,
}

impl<B: Backend> Driver<B> {
    /// The words of the running turn, while a person waits for them.
    fn owed(&mut self) -> Option<&mut Words> {
        if self.closing.is_some() || !self.in_turn() {
            return None;
        }
        self.turn.as_mut().map(|a| &mut a.words).filter(|w| w.owed)
    }

    /// Answers the tool calls held.
    pub(crate) fn answer_tools(&mut self) {
        for a in std::mem::take(&mut self.asked) {
            let refuse = match self.owed() {
                None => false,
                Some(w) => {
                    let same = w.refused_at.is_some_and(|at| a.at <= at)
                        || (w.refused > 0 && a.step.is_some() && w.step == a.step);
                    let refuse = same || w.refused < REFUSALS;
                    if refuse && !same {
                        w.refused += 1;
                        w.step.clone_from(&a.step);
                        w.refused_at = Some(Instant::now());
                    }
                    if !refuse {
                        self.silent();
                    }
                    refuse
                }
            };
            self.b
                .answer_tool(&mut self.kit, &a.token, refuse.then_some(render::SAY_FIRST));
        }
    }

    /// A tool started that the harness let nobody refuse.
    pub(crate) fn unrefused(&mut self) {
        let can_steer = self.caps.steer;
        let Some(w) = self.owed() else { return };
        match &w.steer {
            None if can_steer && w.refused == 0 => {
                let id = AttemptId::new(self.kit.next_id("words"));
                let sent = self.b.steer(&mut self.kit, &id, render::SAY_FIRST).is_ok();
                match self.owed() {
                    Some(w) if sent => w.steer = Some((id, Instant::now(), false)),
                    _ => self.silent(),
                }
            }
            Some((_, _, false)) => {}
            _ => self.silent(),
        }
    }

    /// The answer to the steer that asked for words; false for any other.
    pub(crate) fn words_steered(&mut self, attempt: &AttemptId, joined: bool) -> bool {
        let Some((_, _, answered)) = self
            .turn
            .as_mut()
            .and_then(|a| a.words.steer.as_mut())
            .filter(|(id, ..)| id == attempt)
        else {
            return false;
        };
        *answered = true;
        if !joined {
            self.silent();
        }
        true
    }

    /// The model may read the steer only after a long tool, or never: the
    /// person is not left waiting for it longer than [`WORDS_WAIT`].
    pub(crate) fn words_due(&mut self) {
        let wait = self
            .kit
            .args
            .option("words-wait-ms")
            .and_then(|v| v.parse().ok())
            .map_or(WORDS_WAIT, Duration::from_millis);
        if self
            .owed()
            .and_then(|w| w.steer.as_ref())
            .is_some_and(|(_, at, _)| at.elapsed() >= wait)
        {
            self.silent();
        }
    }

    /// The model read a steer at its next step. A message it completed
    /// between the harness taking a person's steer and reading it was
    /// written without it: that person is owed words again, and the core is
    /// told which message the words answer from now (#1795 review r5).
    pub(crate) fn steer_read(&mut self, text: &str) {
        let Some(a) = self.turn.as_mut() else { return };
        let pending = (a.steers.iter())
            .find(|s| render::from_person(s) && render::steer(s) == text)
            .map(|s| s.attempt.clone());
        if let Some(attempt) = a.words.read(text, pending) {
            Kit::emit(&AdapterEvent::SteerRead { attempt });
        }
    }

    /// Work goes on without words: the core is told once.
    fn silent(&mut self) {
        let Some(w) = self.owed() else { return };
        if !std::mem::replace(&mut w.silent, true)
            && let Some(a) = &self.turn
        {
            Kit::emit(&AdapterEvent::Silent { turn: a.id.clone() });
        }
    }
}

#[cfg(test)]
mod tests {
    use daimon_core::ids::AttemptId;

    use super::Words;

    fn at(id: &str) -> AttemptId {
        AttemptId::new(id)
    }

    /// After the turn's first words, as when a person corrects it.
    fn spoken() -> Words {
        let mut w = Words::default();
        w.owe();
        w.said();
        w
    }

    /// ACK, a message written before the read, the read: owed (review r2).
    #[test]
    fn a_message_before_the_read_is_not_the_words() {
        let mut w = spoken();
        w.steered("In red".into(), at("In red"), true);
        assert!(!w.owes(), "nothing is owed before the model reads it");
        w.said();
        w.read("In red", None);
        assert!(w.owes());
        w.said();
        assert!(!w.owes());
    }

    /// The read, then the ACK: owed from the read, and the late ACK makes no
    /// new debt once words answered it (review r2, row 2).
    #[test]
    fn a_read_before_the_answer_counts_and_the_answer_owes_nothing_more() {
        let mut w = spoken();
        w.read("In red", Some(at("In red")));
        assert!(w.owes(), "the read makes the debt, before the answer");
        w.said();
        w.steered("In red".into(), at("In red"), true);
        assert!(!w.owes(), "a late answer recreated a satisfied debt");
        // Without words in between, the late answer leaves the debt as it is.
        let mut w = spoken();
        w.read("In blue", Some(at("In blue")));
        w.refused = 1;
        w.steered("In blue".into(), at("In blue"), true);
        assert!(w.owes() && w.refused == 1, "the refusals start over");
    }

    /// ACK, then a tool, then the read: the tool is not refused before the
    /// model reads the correction (review r2, row 3).
    #[test]
    fn nothing_is_owed_between_the_answer_and_the_read() {
        let mut w = spoken();
        w.steered("In red".into(), at("In red"), true);
        assert!(!w.owes());
        w.read("In red", None);
        assert!(w.owes());
    }

    /// A harness that does not say when the model reads a steer owes from its
    /// answer; a read of anything not pending (the prompt, a module's steer)
    /// owes nothing.
    #[test]
    fn without_reads_the_answer_owes() {
        let mut w = spoken();
        w.steered("In red".into(), at("In red"), false);
        assert!(w.owes());
        let mut w = spoken();
        w.read("Look around", None);
        assert!(!w.owes());
    }

    /// Review r5 of #1795, finding 1: the attempt the model read is what
    /// the core is told, in either order; an answer after the read says
    /// nothing is left unread.
    #[test]
    fn the_read_names_its_attempt_in_either_order() {
        let mut w = spoken();
        assert!(w.steered("In red".into(), at("a1"), true), "taken, unread");
        assert_eq!(w.read("In red", None), Some(at("a1")));
        assert_eq!(w.read("In red", None), None, "read once");
        let mut w = spoken();
        assert_eq!(w.read("In red", Some(at("a2"))), Some(at("a2")));
        assert_eq!(w.read("In red", Some(at("a2"))), None, "read once");
        assert!(!w.steered("In red".into(), at("a2"), true), "read before");
    }

    /// Review r5 of #1795, finding 2: two corrections in a row with no words
    /// between: the second has its own refusals and its own notice, and a
    /// late answer of the second gives neither again.
    #[test]
    fn each_correction_read_has_its_own_right_to_a_notice() {
        let mut w = spoken();
        w.steered("Red".into(), at("r"), true);
        w.read("Red", None);
        // Red's debt is used up: refused twice, then the core was told.
        w.refused = 2;
        w.silent = true;
        w.steered("Blue".into(), at("b"), true);
        assert!(
            w.silent && w.refused == 2,
            "nothing changes before the read"
        );
        w.read("Blue", None);
        assert!(
            w.owes() && w.refused == 0 && !w.silent,
            "Blue inherited Red's debt"
        );
        // The read before the answer: the answer comes after the notice.
        let mut w = spoken();
        w.steered("Red".into(), at("r"), true);
        w.read("Red", None);
        w.refused = 2;
        w.silent = true;
        w.read("Blue", Some(at("b")));
        assert!(w.refused == 0 && !w.silent, "Blue inherited Red's debt");
        w.refused = 2;
        w.silent = true;
        assert!(!w.steered("Blue".into(), at("b"), true));
        assert!(
            w.owes() && w.silent && w.refused == 2,
            "the late answer gave them again"
        );
    }
}
