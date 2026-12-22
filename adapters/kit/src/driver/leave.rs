//! Leaving at rest (contract 1.14): the core asks a session with no turn of
//! its own to end its worker if nothing would be cut. What the kit sees and
//! what the backend knows must both be quiet; whatever nobody can tell is not
//! rest. Something that is just ending (the stop hook answered, the journal
//! being written) is given a moment; work is answered at once, by name.
//!
//! Once it accepted, the worker takes nothing more, closes its harness's
//! input and goes on reading it: a turn the harness opened by itself in that
//! very moment ends by itself, and its words are kept.

use super::{AdapterEvent, Backend, Driver, Duration, Instant, Kit};
use daimon_core::contract::CloseAnswer;

/// What is ending gets this long before the answer is that it stays.
const SETTLE: Duration = Duration::from_secs(5);
/// How often the core is told that the worker still leaves.
const SAY: Duration = Duration::from_secs(5);
/// A harness that does nothing and did not leave in this time is ended.
const LEAVE: Duration = Duration::from_secs(12);
/// How much of a task's description is told.
const WORDS: usize = 80;

/// Why a session is not at rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unrest {
    /// Something runs that the end of the worker would cut, or it cannot be
    /// told.
    Works(String),
    /// Something is about to be over by itself.
    Ending(String),
}

/// The worker leaves: when it last heard its harness, and when it last said
/// so to the core. `waits`: the harness ends by itself.
pub(super) struct Leaving {
    heard: Instant,
    said: Instant,
    waits: bool,
}

impl<B: Backend> Driver<B> {
    /// The core asks. Answered in the loop, once what came before is read.
    pub(super) fn close_asked(&mut self) {
        if self.leaving.is_none() {
            self.close_by = Some(Instant::now() + SETTLE);
        }
    }

    pub(super) fn heard(&mut self) {
        if let Some(l) = self.leaving.as_mut() {
            l.heard = Instant::now();
        }
    }

    /// Why ending the worker now would cut or lose something; none at rest.
    fn unrest(&mut self) -> Option<Unrest> {
        if self.session.is_none() || self.jpath.is_none() {
            return Some(Unrest::Works("the session is not open".into()));
        }
        if let Some(a) = &self.turn {
            return Some(Unrest::Works(format!("turn {} runs", a.id)));
        }
        if !self.background.is_empty() {
            let n = self.background.len();
            let names: Vec<String> = self
                .background
                .iter()
                .map(|t| t.chars().take(WORDS).collect())
                .collect();
            return Some(Unrest::Works(format!(
                "{n} task{} in the background: {}",
                if n == 1 { "" } else { "s" },
                names.join("; ")
            )));
        }
        // Its last turn's own tools and words are over with its result.
        if self.result_due || self.hook.is_some() || self.asking.is_some() {
            return Some(Unrest::Ending("its last turn is ending".into()));
        }
        if self.outside || !self.tools.is_empty() {
            return Some(Unrest::Works(
                "the harness is in a turn it opened by itself".into(),
            ));
        }
        if let Err(why) = self.b.rest(&mut self.kit) {
            return Some(why);
        }
        let ending = if !self.calls.is_empty() {
            "a call to the core has no answer yet"
        } else if self.unsaved.is_some() {
            "its journal is not written yet"
        } else {
            return None;
        };
        Some(Unrest::Ending(ending.into()))
    }

    /// Answers the core's question once it can be told.
    pub(super) fn close_due(&mut self) {
        let Some(by) = self.close_by else { return };
        let why = match self.unrest() {
            None => {
                self.close_by = None;
                self.gone = false;
                let now = Instant::now();
                self.leaving = Some(Leaving {
                    heard: now,
                    said: now,
                    waits: self.b.leave(),
                });
                return say(CloseAnswer::Closing);
            }
            Some(Unrest::Ending(_)) if Instant::now() < by => return,
            Some(Unrest::Ending(why) | Unrest::Works(why)) => why,
        };
        self.close_by = None;
        say(CloseAnswer::Stays { why });
    }

    /// The exit status, once the harness ended and the journal has it all.
    pub(super) fn left(&mut self) -> Option<i32> {
        let l = self.leaving.as_mut()?;
        if l.said.elapsed() >= SAY {
            l.said = Instant::now();
            say(CloseAnswer::Closing);
        }
        let late = l.heard.elapsed() > LEAVE;
        let waits = l.waits && !self.gone;
        if waits && !(late && self.unrest().is_none()) {
            return None;
        }
        let status = self.finish_close()?;
        say(CloseAnswer::Closed);
        Some(status)
    }
}

fn say(answer: CloseAnswer) {
    Kit::emit(&AdapterEvent::Close { answer });
}
