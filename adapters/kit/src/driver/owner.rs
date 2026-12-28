//! Who owns the live writer of a native session when the core goes away
//! (#1633, ADR 0009): the worker that holds the session's lock. It keeps its
//! running turn until the outcome is in the journal, and then leaves. The
//! next worker waits for the lock; meanwhile it tells the core that the turn
//! is at work, and passes the core's interrupt on to the owner, through the
//! socket the owner left beside the lock, for that session and that turn
//! only. Only its end gives up the lock: the core hears nothing of the turn
//! before.
//!
//! Only the owner decides its own end ([`Driver::may_end`]): nobody else knows
//! what it has not written. The next worker asks and waits, and then says who
//! keeps the session and what is known of it ([`Holder`]). It ends one only
//! where that end was begun already ([`lease::finish`]); somebody else does with
//! `daimon-entry end-leftover`.
//! An outcome the journal cannot take keeps its worker too, which tries again
//! until it can or a stop comes.

use std::fs::{File, TryLockError};
use std::path::Path;

use daimon_core::lease::{self, Lease, Place};
use daimon_core::process::ProcessId;

use super::{
    AdapterEvent, Backend, Driver, Due, Duration, End, Holder, Instant, InterruptCause, Journal,
    Kit, Msg, Native, OpenReq, PathBuf, Request, Sender, TurnId, TurnResult, Value, VecDeque,
    bridge, json,
};
use crate::journal::safe;

/// An interrupt the harness does not obey in this time ends the harness:
/// less than the core's own grace, after which it ends the worker.
const STOP_WAIT: Duration = Duration::from_secs(4);
/// How often the owner is asked, and how long it has to answer.
const ASK: Duration = Duration::from_millis(500);
/// How long whoever stands in the way of a session has before that is said.
const LEAVE: Duration = Duration::from_secs(3);
/// How long an owner may keep the session, neither at the turn the core waits
/// for nor gone, before that is said.
const KEPT: Duration = Duration::from_secs(8);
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

/// What a worker is asked to stop for. It holds for nothing else that this
/// worker may have by the time that it is carried out.
#[derive(Clone)]
pub(super) enum Stop {
    /// The interrupt of this turn.
    Turn(TurnId),
    /// Nobody waits for what it does.
    Leave,
}

/// What the next worker of a session sees in one look at who has it.
struct Look {
    /// It says that it is at the turn this core waits for, has no core of its
    /// own and nothing that it could not write.
    follows: bool,
    /// Whether it has something it could not write, if it answered.
    unwritten: Option<bool>,
}

/// What is known of one exact process that has the session.
struct Owner {
    process: ProcessId,
    /// It said that it has something it could not write, and never since that it
    /// has not. Silence does not take that back.
    unwritten: bool,
    /// The last time that it was at the turn the core waits for.
    expected: Instant,
}

impl Owner {
    /// Whether it is to be said now that it keeps the session. Nothing that is
    /// seen of it, nor its silence, is a reason to end it.
    fn seen(&mut self, look: &Look, now: Instant) -> bool {
        self.unwritten = look.unwritten.unwrap_or(self.unwritten);
        if look.follows {
            self.expected = now;
        }
        now.duration_since(self.expected) > KEPT
    }
}

/// Why a session does not open beside a process that this record names, and
/// which it is.
fn in_the_way(state: &Path, p: &ProcessId, of: &Lease, why: &str) -> (String, Option<Holder>) {
    let holder = Holder {
        pid: p.pid,
        start: p.start,
        stopped: !p.goes_on(),
        session: of.session.clone(),
        unwritten: lease::unwritten(state, p).then_some(true),
    };
    let why = format!(
        "process {} (start {}) may still write it and {why}; it opens when that ends, or once `daimon-entry end-leftover` ends it",
        p.pid, p.start
    );
    (why, Some(holder))
}

/// Why nothing more is done to a process a record names.
fn left(proven: bool) -> &'static str {
    if proven {
        "has not ended"
    } else {
        "is not proven to be mine to end"
    }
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
        let lock = path;
        let path = lock.with_extension("owner");
        let awaited = recovering.first();
        // This turn's interrupt came: a person stopped it, or the core did as
        // its time was over.
        let mut interrupted = false;
        let mut known = None;
        let mut kept = VecDeque::new();
        // Of the state directory, before it can be moved or replaced.
        let place = Place::of(&state)?;
        let started = Instant::now();
        // Whether what was said has that something is not written.
        let mut said = None;
        let taken = loop {
            // Who may still write this session, and is not followed or ended.
            let blocked;
            // Their end was begun: whoever did it is gone, or not done yet.
            lease::finish(&state, &lock, END);
            match file.try_lock() {
                // The owner is gone; a harness it left running is not a
                // writer anyone can follow. It ends, or it is waited for.
                Ok(()) => {
                    let left = Lease::read(&path)?.unwrap_or_default();
                    let runs = left.settle(&state).into_iter().next();
                    blocked = runs
                        .map(|p| in_the_way(&state, p, &left, self::left(left.proves(&state, p))));
                    if blocked.is_none() {
                        break true;
                    }
                    // The lock file may be linked from the directory this one
                    // was copied from, whose next worker needs it.
                    file.unlock()?;
                }
                Err(TryLockError::WouldBlock) => {
                    // One that is not proven to be of this directory with this
                    // very lock is not asked, stopped or ended.
                    let owner = Lease::read(&path).map(Option::unwrap_or_default);
                    blocked = match owner {
                        Ok(owner) if owner.holds(&state, &lock) => {
                            self.look(&owner, &lock, native, req, awaited, interrupted, &mut known)
                        }
                        other => Some(match other {
                            Ok(other) => other.running().next().map_or_else(
                                || {
                                    let why = "a process its record does not name has its lock";
                                    (why.into(), None)
                                },
                                |p| in_the_way(&state, p, &other, left(other.proves(&state, p))),
                            ),
                            Err(e) => (e.to_string(), None),
                        }),
                    };
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
            // Said once, and again if something turns out not to be written; the
            // session opens here as soon as nobody is in the way.
            if let Some((why, holder)) = blocked.filter(|_| started.elapsed() > LEAVE) {
                let unwritten = holder.as_ref().is_some_and(|h| h.unwritten == Some(true));
                if said.is_none_or(|had: bool| unwritten && !had) {
                    said = Some(unwritten);
                    self.tell_unopened(why, true, holder);
                }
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
                        interrupted = true;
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

    /// One look at the owner that has the lock: asks it to leave where that is
    /// due, and returns why the session is still not open where that is to be
    /// said.
    #[allow(clippy::too_many_arguments)]
    fn look(
        &mut self,
        owner: &Lease,
        lock: &Path,
        native: &str,
        req: &OpenReq,
        awaited: Option<&TurnId>,
        interrupted: bool,
        known: &mut Option<Owner>,
    ) -> Option<(String, Option<Holder>)> {
        let state = self.kit.args.state_dir.clone();
        let worker = owner.worker.as_ref()?;
        let known = match known {
            Some(known) if known.process == *worker => known,
            other => other.insert(Owner {
                process: worker.clone(),
                unwritten: lease::unwritten(&state, worker),
                expected: Instant::now(),
            }),
        };
        let journal = Journal::load(&Journal::path(&state, native));
        let work = journal.map(|j| j.and_then(|j| j.busy));
        let rests = matches!(work, Ok(None));
        let work = work.ok().flatten();
        // Nobody waits for the turn it runs, or ran.
        let stop = interrupted || awaited.is_none() && (work.is_some() || known.unwritten);
        // `leave` tells the interrupt of that turn from a worker nobody waits
        // for: whoever gets it does not stop another turn's work for either.
        let ask = json!({ "kind": "writer", "session": req.session,
            "turn": awaited.or(work.as_ref()), "stop": stop, "leave": awaited.is_none() });
        let said = bridge::ask(&owner.socket, &ask, ASK).ok();
        let says = |what: &str| said.as_ref().and_then(|said| said[what].as_bool());
        self.busy |= says("working") == Some(true);
        // The question took time: another may have the session now.
        let same = Lease::read(&lock.with_extension("owner")).ok().flatten();
        if !same.is_some_and(|s| s.worker == owner.worker && s.holds(&state, lock)) {
            return None;
        }
        let (alone, unwritten) = (says("attached") == Some(false), says("unsaved"));
        if let Some(has) = unwritten {
            lease::say_unwritten(&state, worker, has);
        }
        let ours = awaited.is_some() && work.as_ref() == awaited;
        let sight = Look {
            follows: alone
                && ours
                && !interrupted
                && unwritten != Some(true)
                && owner.session.as_ref() == Some(&req.session),
            unwritten,
        };
        if !known.seen(&sight, Instant::now()) {
            return None;
        }
        // That nothing is lost is known only while it says so, and does nothing
        // more that it may come to lose.
        let nothing = alone && rests && unwritten == Some(false);
        let unwritten = known.unwritten.then_some(true);
        let why = unwritten.map_or("keeps it", |_| "has an answer it cannot write yet");
        let (why, holder) = in_the_way(&state, worker, owner, why);
        let unwritten = unwritten.or(nothing.then_some(false));
        Some((why, holder.map(|h| Holder { unwritten, ..h })))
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
        let unsaved = self.unsaved.is_some();
        let mut working = false;
        if ours {
            self.sign_at = Instant::now();
            working = std::mem::take(&mut self.busy) || !self.tools.is_empty() || unsaved;
            if request["stop"] == true && self.stop_by.is_none() {
                let turn = request["turn"].as_str().map(TurnId::new);
                let by = turn.filter(|_| request["leave"] != true);
                let by = by.map_or(Stop::Leave, Stop::Turn);
                if self.turn.as_ref().is_some_and(|a| a.committed) || self.may_end(&by) {
                    self.stop_turn(by);
                }
            }
        }
        let _ = reply.send(json!({ "ok": ours, "attached": !orphan, "working": working,
            "unsaved": unsaved }));
    }

    /// Whether this worker may end for that, with what it has right now: a turn
    /// that is stopped for it, and nothing that was not written and would be
    /// lost but the outcome of that very turn. What its core was told it may
    /// lose.
    fn may_end(&self, by: &Stop) -> bool {
        let of = |turn: &TurnId| matches!(by, Stop::Turn(t) if t == turn);
        let running = self.turn.as_ref().filter(|a| a.committed);
        if self.closing.is_none() {
            return true;
        }
        if running.is_some_and(|a| !of(&a.id) && !matches!(by, Stop::Leave)) {
            return false;
        }
        let Some(path) = self.jpath.as_ref().filter(|_| self.unsaved.is_some()) else {
            return true;
        };
        let unwritten = self.journal.unwritten(path);
        unwritten.is_ok_and(|u| u.iter().all(|turn| turn.as_ref().is_some_and(of)))
    }

    /// Asks the harness to stop the running turn, if any, and bounds the wait
    /// for it and for the journal.
    pub(super) fn stop_turn(&mut self, by: Stop) {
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
            .get_or_insert_with(|| (Instant::now() + STOP_WAIT, by));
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
                self.stop_turn(Stop::Leave);
            }
        }
        let (_, by) = self.stop_by.take_if(|(at, _)| Instant::now() >= *at)?;
        // What it has now may not be what it had when it was asked. Whoever
        // asks does so again.
        self.may_end(&by).then(|| self.fence())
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

#[cfg(test)]
#[path = "../../tests/unit/owner.rs"]
mod tests;
