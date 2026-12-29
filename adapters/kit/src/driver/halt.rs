//! A person's Stop (contract 1.15, `halt`) is a standing order: until the
//! person resumes, every turn that the core did not give is told to the core
//! and asked to stop, whenever it is seen. An answer that nothing works holds
//! only for the moment it was given.

use super::{AdapterEvent, Backend, Driver, Duration, Instant, Kit};

/// How often the harness is looked at while it works, and once at rest (what
/// it says by itself is looked at when it says it); how often it is asked to
/// stop again.
const LOOK: Duration = Duration::from_millis(500);
const WATCH: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_secs(2);
/// The harness says that a turn is over a moment after its result.
const ENDING: Duration = Duration::from_millis(300);

/// What the harness runs now, whoever started it.
#[derive(Default)]
pub struct Runs {
    /// In words for a person: the turn or subagent at work, or that the
    /// harness does not tell. `None` only where every kind of work is known
    /// to be over.
    pub works: Option<String>,
    /// Commands in the background. They are no turn, and end with the worker.
    pub background: Vec<String>,
}

impl Runs {
    /// What the end of the harness's process would cut, in words for a
    /// person: this, and what runs below it, which it need not know of
    /// (`left`, of [`Kit::left_running`]). Whoever ends a process that it
    /// need not end asks this first.
    #[must_use]
    pub fn still(self, left: std::io::Result<Vec<String>>) -> Option<String> {
        if self.works.is_some() {
            return self.works;
        }
        let found = match left {
            Ok(found) if found.is_empty() => None,
            Ok(found) => Some(format!("processes of the harness: {}", found.join(", "))),
            Err(e) => Some(format!("its processes cannot be seen: {e}")),
        };
        // Both: a task may stay listed for one that is not.
        let listed = !self.background.is_empty();
        let tasks = listed.then(|| format!("background work: {}", self.background.join("; ")));
        match (tasks, found) {
            (Some(tasks), Some(found)) => Some(format!("{tasks}; {found}")),
            (tasks, found) => tasks.or(found),
        }
    }
}

#[derive(Default)]
pub(super) struct Halt {
    /// The Stop it is of, named in each answer.
    order: u64,
    /// The last answer was that nothing works.
    rests: bool,
    /// The harness said something since it was looked at.
    pub heard: bool,
    /// It worked by itself since it was looked at, though it may be over.
    pub worked: bool,
    /// The work that the core was told of.
    told: Option<String>,
    looked: Option<Instant>,
    /// Since when it works.
    since: Option<Instant>,
    stopped: Option<Instant>,
}

impl Halt {
    pub fn new(order: u64) -> Self {
        Self {
            order,
            ..Self::default()
        }
    }
}

impl<B: Backend> Driver<B> {
    pub(super) fn halt_due(&mut self) {
        // A turn that was given has its own interrupt and its own end.
        if self.turn.is_some() || self.jpath.is_none() {
            return;
        }
        let Some(h) = self.halt.as_mut() else { return };
        let every = if h.rests { WATCH } else { LOOK };
        let due = h.looked.is_none_or(|at| at.elapsed() >= every);
        if !due && !(h.rests && (h.heard || h.worked)) {
            return;
        }
        (h.looked, h.heard) = (Some(Instant::now()), false);
        let mut now = self.b.runs(&mut self.kit);
        // What it said while it was asked is newer than some of its answers.
        let _ = self.dispatch_left();
        let own = self.outside || !self.tools.is_empty();
        let Some(h) = self.halt.as_mut() else { return };
        if own && now.works.is_none() {
            now.works = Some("the harness is in a turn it opened by itself".into());
        }
        let Some(why) = now.works else {
            if h.heard {
                h.looked = None; // no answer yet: it is looked at again
                return;
            }
            let seen = std::mem::take(&mut h.worked);
            if h.rests && seen {
                // It began and was over between two looks.
                Kit::emit(&AdapterEvent::Halted {
                    order: h.order,
                    runs: Some("the harness opened a turn by itself".into()),
                    background: now.background.clone(),
                });
            }
            if !h.rests || seen {
                Kit::emit(&AdapterEvent::Halted {
                    order: h.order,
                    runs: None,
                    background: now.background,
                });
            }
            (h.rests, h.told, h.since, h.stopped) = (true, None, None, None);
            return;
        };
        h.worked = false;
        let since = *h.since.get_or_insert_with(Instant::now);
        if !own && !h.rests && since.elapsed() < ENDING {
            h.looked = None;
            return;
        }
        h.rests = false;
        if h.told.as_ref() != Some(&why) {
            h.told = Some(why.clone());
            Kit::emit(&AdapterEvent::Halted {
                order: h.order,
                runs: Some(why),
                background: now.background,
            });
        }
        if h.stopped.is_none_or(|at| at.elapsed() >= AGAIN) {
            h.stopped = Some(Instant::now());
            self.b.halt(&mut self.kit);
        }
    }
}
