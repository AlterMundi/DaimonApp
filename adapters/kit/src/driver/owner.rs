//! Who owns the live writer of a native session when the core goes away
//! (#1633, ADR 0009): the worker that holds the session's lock. It keeps its
//! running turn until the outcome is in the journal, and then leaves. The
//! next worker waits for the lock; meanwhile it tells the core that the turn
//! is at work, and passes the core's interrupt on to the owner, through the
//! socket the owner left beside the lock, for that session and that turn
//! only. An owner that cannot be asked, or does not obey, is ended, and only
//! its end gives up the lock: the core hears nothing of the turn before.
//! An outcome the journal cannot take keeps its worker too, which tries again
//! until it can or a stop comes.

use std::fs::{File, TryLockError};

use daimon_core::lease::{self, Lease, Place};
use daimon_core::process::ProcessId;

use super::{
    AdapterEvent, Backend, Driver, Due, Duration, End, Instant, InterruptCause, Journal, Kit, Msg,
    Native, OpenReq, PathBuf, Request, Sender, TurnId, TurnResult, Value, VecDeque, bridge, json,
};
use crate::journal::safe;

/// An interrupt the harness does not obey in this time ends the harness:
/// less than the core's own grace, after which it ends the worker.
const STOP_WAIT: Duration = Duration::from_secs(4);
/// How often the owner is asked, and how long it has to answer.
const ASK: Duration = Duration::from_millis(500);
/// An owner that answers nothing for this long after a stop is ended.
const UNANSWERED: Duration = Duration::from_secs(2);
/// What an owner that answers has beyond its own wait, to leave in order; and
/// how long whoever stands in the way of a session has before that is said.
const LEAVE: Duration = Duration::from_secs(3);
/// A turn that shows nothing for this long, with no core asking for it, is
/// stopped: no deadline but this one applies to it (the core's default).
const ORPHAN: Duration = Duration::from_secs(30 * 60);
const END: Duration = Duration::from_secs(2);

/// The one-writer lock of a native session, held.
pub(super) struct Lock {
    /// Held open for the lock on it; it has no content.
    _file: File,
    path: PathBuf,
    record: Lease,
    /// The file may not say what the record does.
    stale: bool,
}

impl Lock {
    fn write(&mut self) -> std::io::Result<()> {
        self.stale = true;
        self.record.write(&self.path)?;
        self.stale = false;
        Ok(())
    }
}

/// Why a session does not open beside a process, short enough for a notice.
fn in_the_way(p: &ProcessId, proven: bool) -> String {
    let why = if proven {
        "has not ended"
    } else {
        "is not proven to be mine to end"
    };
    format!(
        "process {} (start {}) may still write it and {why}; it opens when that ends, or once `daimon-entry end-leftover` ends it",
        p.pid, p.start
    )
}

impl<B: Backend> Driver<B> {
    /// Takes the lock of a native session, after its owner left it. False
    /// when the core left first.
    pub(super) fn take_lock(
        &mut self,
        native: &str,
        req: &OpenReq,
        recovering: &[TurnId],
    ) -> std::io::Result<bool> {
        let state = self.kit.args.state_dir.clone();
        let path = state.join(format!("adapter-{}.lock", safe(native)));
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let path = path.with_extension("owner");
        let awaited = recovering.first();
        let mut stop: Option<Instant> = None;
        let mut answered: Option<Instant> = None;
        let mut unsaved = false;
        let mut kept = VecDeque::new();
        // Of the state directory, before it can be moved or replaced.
        let place = Place::of(&state)?;
        let started = Instant::now();
        let mut said = false;
        let taken = loop {
            // Who may still write this session, and is not followed or ended.
            let blocked;
            match file.try_lock() {
                // The owner is gone; a harness it left running is not a
                // writer anyone can follow. It ends, or it is waited for.
                Ok(()) => {
                    let left = Lease::read(&path)?.unwrap_or_default();
                    let runs = left.settle(&state).into_iter().next();
                    blocked = runs.map(|p| in_the_way(p, left.proves(&state, p)));
                    if blocked.is_none() {
                        break true;
                    }
                    // The lock file may be linked from the directory this one
                    // was copied from, whose next worker needs it.
                    file.unlock()?;
                }
                Err(TryLockError::WouldBlock) => {
                    // One that cannot be asked is waited for, and so is one
                    // that is not proven to be of this directory with this
                    // very lock: it is not asked, stopped or ended.
                    let lock = path.with_extension("lock");
                    let mut owner = Lease::default();
                    blocked = match Lease::read(&path).map(Option::unwrap_or_default) {
                        Ok(named) if named.holds(&state, &lock) => {
                            owner = named;
                            None
                        }
                        Ok(other) => Some(other.running().next().map_or_else(
                            || "a process its record does not name has its lock".into(),
                            |p| in_the_way(p, other.proves(&state, p)),
                        )),
                        Err(e) => Some(e.to_string()),
                    };
                    // Its end was begun: whoever did it is gone, or not done yet.
                    if let Some(worker) = &owner.worker
                        && lease::being_ended(&state, worker)
                        && !lease::end(Some(&state), worker, END)
                    {
                        eprintln!("the previous worker does not end");
                    }
                    let left = Journal::load(&Journal::path(&state, native)).ok().flatten();
                    let left = left.and_then(|j| j.busy);
                    if awaited.is_none() && (left.is_some() || unsaved) {
                        // Nobody waits for the turn it runs, or ran.
                        stop.get_or_insert_with(Instant::now);
                    }
                    let ask = json!({ "kind": "writer", "session": req.session,
                        "turn": awaited.or(left.as_ref()), "stop": stop.is_some() });
                    let mut attached = false;
                    if let Ok(said) = bridge::ask(&owner.socket, &ask, ASK) {
                        answered = Some(Instant::now());
                        attached = said["attached"] == true;
                        self.busy |= said["working"] == true;
                        unsaved = said["unsaved"] == true;
                    }
                    if let Some(since) = stop.filter(|_| !attached)
                        && let Some(worker) = &owner.worker
                        && since.elapsed()
                            > answered
                                .filter(|at| *at > since)
                                .map_or(UNANSWERED, |_| STOP_WAIT + LEAVE)
                        && !lease::end(Some(&state), worker, END)
                    {
                        eprintln!("the previous worker does not end");
                    }
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
            // Said once; the session opens here as soon as nobody is in the way.
            if let Some(why) = blocked.filter(|_| !said && started.elapsed() > LEAVE) {
                said = true;
                self.tell_unopened(why, true);
            }
            if let Some(turn) = awaited {
                self.alive(Some(turn));
            }
            match self.kit.recv(ASK / 2) {
                Some(Msg::Closed) => {
                    self.on_closed();
                    break false;
                }
                Some(m) => {
                    if matches!(&m, Msg::Request(Request::Interrupt { turn }) if Some(turn) == awaited)
                    {
                        stop.get_or_insert_with(Instant::now);
                    }
                    kept.push_back(m);
                }
                None => {}
            }
        };
        kept.append(&mut self.kit.backlog);
        self.kit.backlog = kept;
        if taken {
            let mut lock = Lock {
                _file: file,
                path,
                record: Lease {
                    worker: ProcessId::own()?,
                    session: Some(req.session.clone()),
                    conversation: Some(req.conversation.clone()),
                    place: Some(place),
                    ..Lease::default()
                },
                stale: true,
            };
            lock.write()?;
            self.lock = Some(lock);
        }
        Ok(taken)
    }

    /// Where the next worker asks for this one.
    pub(super) fn reachable(&mut self, socket: &std::path::Path) -> std::io::Result<()> {
        let Some(lock) = self.lock.as_mut() else {
            return Ok(());
        };
        lock.record.socket = socket.into();
        lock.write()
    }

    /// Writes down the harness processes started since the last time; done
    /// with the journal, so before anything is sent to them.
    pub(super) fn record_natives(&mut self) -> std::io::Result<()> {
        self.kit.started.retain(ProcessId::runs);
        let new = !self.kit.started.is_empty();
        let Some(lock) = self.lock.as_mut().filter(|l| new || l.stale) else {
            return Ok(());
        };
        lock.record.natives.retain(ProcessId::runs);
        lock.record.natives.append(&mut self.kit.started);
        lock.write()
    }

    /// The next worker asks about the turn this one kept from the last core,
    /// running or ended and not written yet.
    pub(super) fn writer(&mut self, request: &Value, reply: &Sender<Value>) {
        let orphan = self.closing.is_some();
        let ours = orphan
            && request["session"].as_str() == self.session.as_ref().map(|s| s.0.as_str())
            && match self.turn.as_ref().filter(|a| a.committed) {
                Some(a) => request["turn"].as_str() == Some(a.id.0.as_str()),
                None => self.unsaved.is_some(),
            };
        let unsaved = orphan && self.unsaved.is_some();
        let mut working = false;
        if ours {
            self.sign_at = Instant::now();
            working = std::mem::take(&mut self.busy) || !self.tools.is_empty() || unsaved;
            if request["stop"] == true && self.stop_by.is_none() {
                self.stop_turn();
            }
        }
        let _ = reply.send(json!({ "ok": ours, "attached": !orphan, "working": working,
            "unsaved": unsaved }));
    }

    /// Asks the harness to stop the running turn, if any, and bounds the wait
    /// for it and for the journal.
    pub(super) fn stop_turn(&mut self) {
        if let Some(a) = self.turn.as_mut() {
            a.stopped = true;
            if let Some(due) = a.due.take() {
                // The harness has nothing of it.
                if let Due::Hook(token, _) = due {
                    self.b.answer_stop(&mut self.kit, &token, None);
                }
                return self.native(Native::Ended(End::Interrupted));
            }
            self.b.interrupt(&mut self.kit);
        }
        self.stop_by
            .get_or_insert_with(|| Instant::now() + STOP_WAIT);
    }

    /// What ends a worker besides the end of its turn: the exit status.
    pub(super) fn over(&mut self) -> Option<i32> {
        if self.unsaved.is_some_and(|(at, _)| Instant::now() >= at) {
            self.save();
        }
        if let Some(at) = self.closing {
            let running = self.turn.as_ref().is_some_and(|a| a.committed);
            if !running
                && self.unsaved.is_none()
                && (!self.outside || at.elapsed() > super::CLOSE_GRACE)
                && let Some(status) = self.finish_close()
            {
                return Some(status);
            }
            if !self.kit.args.state_dir.exists() {
                return Some(self.fence());
            }
            if running && self.sign_at.elapsed() > ORPHAN && self.stop_by.is_none() {
                self.stop_turn();
            }
        }
        self.stop_by
            .is_some_and(|at| Instant::now() >= at)
            .then(|| self.fence())
    }

    /// The harness does not stop, or the journal still fails at a stop: the
    /// harness is ended, and this worker with it. The next one reports what
    /// the journal shows.
    fn fence(&mut self) -> i32 {
        eprintln!("the turn did not stop in time, or could not be written: ending the harness");
        if let Some(lock) = &self.lock {
            for p in &lock.record.natives {
                // Without its root nobody would find the rest of a harness.
                while !p.terminate(END) {
                    eprintln!("the harness does not end");
                }
            }
        }
        self.b.kill(&mut self.kit);
        self.journal.busy = None;
        if !self.save() {
            eprintln!("the journal cannot be written: what it does not hold is lost");
        }
        5
    }

    /// A stop for a turn of a session that did not open: no writer is left,
    /// and nothing else will report that turn.
    pub(super) fn settle_unopened(&mut self, turn: TurnId) {
        if !self.alone || !self.unsettled.contains(&turn) {
            return;
        }
        self.unsettled.retain(|t| t != &turn);
        self.b.kill(&mut self.kit);
        let known = self.journal.turn(&turn).and_then(|t| t.outcome.clone());
        Kit::emit(&AdapterEvent::Outcome {
            turn,
            result: known.unwrap_or_else(|| TurnResult::interrupted(InterruptCause::WorkerEnded)),
            ran_tool: None,
            stopped_early: None,
        });
    }
}
