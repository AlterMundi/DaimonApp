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
    /// ([`crate::Native::SteerRead`]).
    unread: Vec<String>,
}

impl Words {
    /// For a turn or a steer with a person's message.
    pub fn owe(&mut self) {
        *self = Self {
            owed: true,
            said: self.said,
            unread: std::mem::take(&mut self.unread),
            ..Self::default()
        };
    }

    /// The harness took a steer with a person's message, by its text.
    pub fn steered(&mut self, text: String) {
        self.owe();
        self.unread.push(text);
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
    /// written without it: that person is owed words again.
    pub(crate) fn steer_read(&mut self, text: &str) {
        let Some(w) = self.turn.as_mut().map(|a| &mut a.words) else {
            return;
        };
        if let Some(i) = w.unread.iter().position(|t| t == text) {
            w.unread.remove(i);
            if !w.owed {
                w.owe();
            }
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
