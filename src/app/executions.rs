//! The running execution of a conversation and how it is stopped.
//!
//! A human's Stop ends the work and is also the answer to the steers that are
//! still open: one that is refused afterwards is kept and told, not sent again.
//! Both belong to the execution that was stopped, never to its topic, so the
//! token itself stays in here and [`Execution::stop`] is the only Stop.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
pub(super) struct Execution(Arc<State>);

struct State {
    cancel: CancellationToken,
    stopped: AtomicBool,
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
}

/// The execution a session worker has at work, if any. It has no steer open
/// when it ends, so a Stop that comes later has nothing of it to settle.
#[derive(Clone, Default)]
pub(super) struct Executions(Arc<StdMutex<Option<Execution>>>);

impl Executions {
    pub(super) fn begin(&self, cancel: CancellationToken) -> Execution {
        self.end();
        let execution = Execution(Arc::new(State {
            cancel,
            stopped: AtomicBool::new(false),
        }));
        *self.slot() = Some(execution.clone());
        execution
    }

    pub(super) fn end(&self) {
        if let Some(execution) = self.slot().take() {
            execution.0.cancel.cancel();
        }
    }

    pub(super) fn running(&self) -> Option<Execution> {
        self.slot().clone()
    }

    pub(super) fn busy(&self) -> bool {
        self.slot().is_some()
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Execution>> {
        self.0.lock().expect("executions mutex poisoned")
    }
}

/// The turn at work for one who writes to it. A human's Stop closes it at that
/// same moment: what is written before is retained and told, and what comes
/// after finds no turn and waits in the ordinary queue for the next execution.
pub(super) fn steering(turn: Option<&ActiveTurnSteerHandle>) -> Option<&ActiveTurnSteerHandle> {
    turn.filter(|turn| !turn.execution.stopped())
}
