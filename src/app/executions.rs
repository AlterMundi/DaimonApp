//! The running execution of a conversation and how it is stopped.
//!
//! A human's Stop ends the work and is also the answer to the steers that are
//! still open: one that is refused afterwards is kept and told, not sent again.
//! Both belong to the execution that was stopped, never to its topic, so the
//! token itself stays in here and [`Execution::stop`] is the only Stop.
use super::*;
use std::sync::{
    OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub(super) struct Execution(Arc<State>);

struct State {
    cancel: CancellationToken,
    stopped: AtomicBool,
    /// The local turn whose steers this execution takes.
    turn: OnceLock<i64>,
}

impl Execution {
    /// A human's Stop. False when the execution had already ended.
    pub(super) fn stop(&self) -> bool {
        self.0.stopped.store(true, Ordering::SeqCst);
        let running = !self.is_cancelled();
        self.0.cancel.cancel();
        running
    }

    pub(super) fn stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.0.cancel.is_cancelled()
    }

    /// What the work listens to. It may cancel this itself, at a deadline or
    /// on a failure: no human did, so a refused steer may still run.
    pub(super) fn signal(&self) -> CancellationToken {
        self.0.cancel.child_token()
    }

    /// The execution as the steer handle of its local turn keeps it.
    pub(super) fn of_turn(&self, turn: i64) -> Self {
        let _ = self.0.turn.set(turn);
        self.clone()
    }
}

/// The executions of one session worker: the one at work, and those that ended
/// while a steer written to them is still open.
#[derive(Clone, Default)]
pub(super) struct Executions(Arc<StdMutex<Known>>);

#[derive(Default)]
struct Known {
    running: Option<Execution>,
    /// Their open steers keep them, or a Stop that is still on its way.
    ended: Vec<Weak<State>>,
}

impl Known {
    fn end(&mut self) {
        if let Some(execution) = self.running.take() {
            execution.0.cancel.cancel();
            self.ended.retain(|ended| ended.strong_count() > 0);
            self.ended.push(Arc::downgrade(&execution.0));
        }
    }

    fn all(&self) -> Vec<Execution> {
        let ended = self.ended.iter().filter_map(Weak::upgrade).map(Execution);
        ended.chain(self.running.clone()).collect()
    }
}

impl Executions {
    pub(super) fn begin(&self, cancel: CancellationToken) -> Execution {
        let execution = Execution(Arc::new(State {
            cancel,
            stopped: AtomicBool::new(false),
            turn: OnceLock::new(),
        }));
        let mut known = self.known();
        known.end();
        known.running = Some(execution.clone());
        execution
    }

    pub(super) fn end(&self) {
        self.known().end();
    }

    pub(super) fn running(&self) -> Option<Execution> {
        self.known().running.clone()
    }

    pub(super) fn busy(&self) -> bool {
        self.known().running.is_some()
    }

    /// The executions a Stop given now is meant for. One that begins later is
    /// not among them.
    pub(super) fn now(&self) -> Vec<Execution> {
        self.known().all()
    }

    /// The execution of one local turn, at work or with open steers.
    pub(super) fn turn(&self, turn: i64) -> Option<Execution> {
        self.now()
            .into_iter()
            .find(|execution| execution.0.turn.get() == Some(&turn))
    }

    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.0.lock().expect("executions mutex poisoned")
    }
}

/// Stops every execution of `selected`. True when one of them was at work.
pub(super) fn stop(selected: &[Execution]) -> bool {
    // Each of them, also after one that was at work.
    let running = selected.iter().filter(|execution| execution.stop());
    running.count() > 0
}
