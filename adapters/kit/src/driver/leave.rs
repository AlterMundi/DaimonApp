//! Leaving at rest (contract 1.16): the core asks a session with no turn of
//! its own whether the end of its worker would cut anything. What the kit
//! sees and what the backend knows must both be quiet; whatever nobody can
//! tell is not rest. Something that is just ending (the stop hook answered,
//! the journal being written) is given a moment; work is answered at once, by
//! name. It is looked at once everything the harness said so far is read,
//! never answered from what was seen before.
//!
//! One that accepted changes nothing: it tells the core at once if something
//! begins after all, and that turn is a turn like any other. Told to leave, it
//! looks again, closes its harness's input and goes on reading it. What still
//! begins in that very moment withdraws it too, and is not cut: the harness
//! ends that turn, and the worker ends after it.

use super::{AdapterEvent, Backend, Driver, Duration, Instant, Kit};
use daimon_core::contract::CloseAnswer;

/// What is ending gets this long before the answer is that it stays.
const SETTLE: Duration = Duration::from_secs(5);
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

impl Unrest {
    fn words(&self) -> &str {
        let (Self::Works(why) | Self::Ending(why)) = self;
        why
    }
}

/// Where the core's question stands.
pub(super) enum Close {
    /// Answered by then.
    Asked(Instant),
    /// It was answered that it is at rest, and nothing began since.
    Rests,
    /// It was, and this began: what comes of it is told too, for a person.
    Began(String),
    /// It is to leave.
    Go,
    /// Its harness has no input any more. Since when it is silent, and
    /// whether it ends by itself.
    Leaving { silent: Instant, waits: bool },
    /// The same, and it is in a turn of its own.
    Shut { silent: Instant },
}

impl Close {
    pub fn asked() -> Self {
        Self::Asked(Instant::now() + SETTLE)
    }
}

impl<B: Backend> Driver<B> {
    pub(super) fn leave_asked(&mut self) {
        // One that is no longer at rest has said so already.
        if matches!(self.close, Some(Close::Rests)) {
            self.close = Some(Close::Go);
        }
    }

    /// It takes nothing more.
    pub(super) fn leaves(&self) -> bool {
        matches!(
            self.close,
            Some(Close::Go | Close::Leaving { .. } | Close::Shut { .. })
        )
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
                .map(|t| t.what.chars().take(WORDS).collect())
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

    /// `quiet`: everything the harness said so far was read.
    pub(super) fn close_due(&mut self, quiet: bool) {
        let heard = match &self.close {
            None => return,
            Some(_) => self.heard.take(),
        };
        // While it is only asked, or has only accepted, what is looked at is
        // new: something was said, or it has to answer.
        let answers = quiet && matches!(self.close, Some(Close::Asked(_) | Close::Go));
        if !answers && heard.is_none() && self.calls.is_empty() {
            return;
        }
        if matches!(self.close, Some(Close::Asked(_))) && !quiet {
            return;
        }
        let why = self.unrest();
        if why.is_none() {
            // What it said while it was asked is newer than some of its answers.
            self.dispatch_left();
            if self.heard.is_some() {
                return; // it is looked at again
            }
        }
        self.close = match (self.close.take(), why) {
            (Some(Close::Asked(_)), None) => {
                say(CloseAnswer::Rests);
                Some(Close::Rests)
            }
            (Some(Close::Asked(by)), Some(Unrest::Ending(_))) if Instant::now() < by => {
                Some(Close::Asked(by))
            }
            (Some(Close::Asked(_)), Some(why)) => {
                stays(&why, false);
                None
            }
            (Some(Close::Rests | Close::Go), Some(why)) => {
                stays(&why, false);
                Some(Close::Began(why.words().into()))
            }
            (Some(Close::Began(was)), Some(why)) => {
                if was != why.words() {
                    stays(&why, false);
                }
                Some(Close::Began(why.words().into()))
            }
            (Some(Close::Began(_)), None) => None,
            (Some(Close::Go), None) if quiet => {
                self.gone = false;
                Some(Close::Leaving {
                    silent: Instant::now(),
                    waits: self.b.leave(),
                })
            }
            (Some(Close::Leaving { .. }), Some(why)) if !self.gone => {
                stays(&why, true);
                Some(Close::Shut {
                    silent: Instant::now(),
                })
            }
            (Some(Close::Leaving { waits, .. }), _) => Some(Close::Leaving {
                silent: Instant::now(),
                waits,
            }),
            (Some(Close::Shut { .. }), _) => Some(Close::Shut {
                silent: Instant::now(),
            }),
            (same, _) => same,
        };
    }

    /// The exit status, once the harness ended and the journal has it all.
    pub(super) fn left(&mut self) -> Option<i32> {
        let (silent, waits, shut) = match self.close {
            Some(Close::Leaving { silent, waits }) => (silent, waits, false),
            Some(Close::Shut { silent }) => (silent, true, true),
            _ => return None,
        };
        if waits && !self.gone && (silent.elapsed() < LEAVE || self.unrest().is_some()) {
            return None;
        }
        let status = self.finish_close()?;
        if !shut {
            say(CloseAnswer::Closed);
        }
        Some(status)
    }
}

fn stays(why: &Unrest, shut: bool) {
    let why = why.words().into();
    say(CloseAnswer::Stays { why, shut });
}

fn say(answer: CloseAnswer) {
    Kit::emit(&AdapterEvent::Close { answer });
}
