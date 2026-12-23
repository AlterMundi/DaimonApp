//! A person's Stop (contract 1.14, `halt`): the turns that the core did not
//! give end too. The answer that no turn runs is what the harness shows and
//! says at that moment; until the person resumes, a turn it opens by itself
//! later is stopped as it begins.

use super::{AdapterEvent, Backend, Driver, Duration, Instant, Kit};

/// How often the harness is looked at, and asked to stop again.
const LOOK: Duration = Duration::from_millis(500);
const AGAIN: Duration = Duration::from_secs(2);
/// The harness says that a turn is over a moment after its result.
const ENDING: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct Halt {
    /// It was answered that no turn runs.
    over: bool,
    /// The harness said something since it was looked at.
    pub heard: bool,
    /// The turn of its own that the core was told of.
    told: Option<String>,
    looked: Option<Instant>,
    /// Since when it runs a turn, as it says.
    since: Option<Instant>,
    stopped: Option<Instant>,
}

impl<B: Backend> Driver<B> {
    pub(super) fn halt_due(&mut self) {
        // A turn that was given has its own interrupt and its own end.
        if self.turn.is_some() || self.jpath.is_none() {
            return;
        }
        let Some(h) = self.halt.as_mut() else { return };
        // Once over, only what the harness says can change it, and at once.
        let heard = std::mem::take(&mut h.heard);
        let due = h.looked.is_none_or(|at| at.elapsed() >= LOOK);
        if !(due && !h.over || h.over && (heard || h.since.is_some() && due)) {
            return;
        }
        h.looked = Some(Instant::now());
        let own = self.outside || !self.tools.is_empty();
        let runs = match self.b.runs(&mut self.kit) {
            Ok(left) if !own => Ok(left),
            Ok(_) => Err("the harness is in a turn it opened by itself".into()),
            Err(why) => Err(why),
        };
        let Some(h) = self.halt.as_mut() else { return };
        match runs {
            Ok(_) if h.over => h.since = None,
            Ok(background) => {
                (h.over, h.since) = (true, None);
                Kit::emit(&AdapterEvent::Halted {
                    runs: None,
                    background,
                });
            }
            Err(why) => {
                let since = *h.since.get_or_insert_with(Instant::now);
                if !own && !h.over && since.elapsed() < ENDING {
                    h.looked = None;
                    return;
                }
                if !h.over && h.told.as_ref() != Some(&why) {
                    h.told = Some(why.clone());
                    Kit::emit(&AdapterEvent::Halted {
                        runs: Some(why),
                        background: Vec::new(),
                    });
                }
                if h.stopped.is_none_or(|at| at.elapsed() >= AGAIN) {
                    h.stopped = Some(Instant::now());
                    self.b.halt(&mut self.kit);
                }
            }
        }
    }
}
