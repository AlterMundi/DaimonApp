//! Who owns the live writer of a native session when the core goes away
//! (#1633, ADR 0009): the worker that holds the session's lock. It keeps its
//! running turn until the outcome is in the journal, and then leaves. The
//! next worker waits for the lock; meanwhile it tells the core that the turn
//! is at work, and passes the core's interrupt on to the owner, through the
//! socket the owner left beside the lock, for that session and that turn
//! only. Only its end gives up the lock: the core hears nothing of the turn
//! before.
//!
//! An owner is ended by force only for a fact, bound to what that fact names
//! ([`Owner::seen`]): its end was begun already; or it said itself that it has no
//! core, and does not leave in time. Nothing is concluded from silence. Whoever keeps the session for none of these keeps
//! it, that is said ([`Holder`]), and somebody ends it with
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
/// What an owner that answers has beyond its own wait, to leave in order; and
/// how long whoever stands in the way of a session has before that is said.
const LEAVE: Duration = Duration::from_secs(3);
/// How long an owner may keep the session, neither at the turn the core waits
/// for nor about to leave, before that is said.
const KEPT: Duration = Duration::from_secs(8);
/// Two looks further apart are none: whoever looks was stopped meanwhile.
const GAP: Duration = Duration::from_secs(2);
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

/// The turn a journal has at work. One that cannot be read is not none.
#[derive(Clone, PartialEq, Eq)]
enum Work {
    Unknown,
    None,
    Turn(TurnId),
}

impl Work {
    fn of(state: &Path, native: &str) -> Self {
        match Journal::load(&Journal::path(state, native)) {
            Ok(journal) => journal.and_then(|j| j.busy).map_or(Self::None, Self::Turn),
            Err(_) => Self::Unknown,
        }
    }

    fn turn(&self) -> Option<&TurnId> {
        match self {
            Self::Turn(turn) => Some(turn),
            _ => None,
        }
    }
}

/// What the next worker of a session sees in one look at who has it. All but
/// the answer is read after the question.
struct Look<'a> {
    /// Whether it has a core, if it said that.
    attached: Option<bool>,
    /// What it keeps is not written, as it said.
    unsaved: bool,
    /// Its turn, the same before and after the question.
    work: Work,
    /// It was seen to run, and not to be stopped.
    goes_on: bool,
    /// The turn the core waits for, and whether its interrupt came.
    awaited: Option<&'a TurnId>,
    interrupted: bool,
    /// Its record is of the session that waits. Whether somebody waits for a
    /// turn of another one is not known here.
    same_session: bool,
}

/// What follows from a look.
#[derive(Debug, PartialEq, Eq)]
enum Then {
    Wait,
    /// It keeps the session, and nothing says that it is to end.
    Keeps,
    End,
}

/// What is known of one exact process that has the session. It is kept while
/// the wait lasts, whatever could not be seen in between.
struct Owner {
    process: ProcessId,
    /// It said that it has no core, with this turn, and whether what it keeps
    /// was not written.
    gone: Option<(Work, bool)>,
    /// How long it was seen to have what is for nobody, and not leave.
    due: Option<Duration>,
    looked: Instant,
    /// The last time that it was at the turn the core waits for, or leaving.
    expected: Instant,
}

impl Owner {
    fn new(process: &ProcessId, now: Instant) -> Self {
        Self {
            process: process.clone(),
            gone: None,
            due: None,
            looked: now,
            expected: now,
        }
    }

    /// What to do about it, with this look at it.
    fn seen(&mut self, look: &Look<'_>, now: Instant) -> Then {
        let said = match look.attached {
            Some(false) if look.work != Work::Unknown => Some((look.work.clone(), look.unsaved)),
            Some(true) => None,
            _ => self.gone.clone(),
        };
        if self.gone != said {
            (self.gone, self.due) = (said, None);
        }
        // What it does is for nobody: it has no core, still has the turn it had
        // when it said so, and no core asks for one. An answer that it could
        // not write yet is no reason to end it, but one not to.
        let unwanted = look.awaited.is_none()
            && look.same_session
            && (self.gone.as_ref()).is_some_and(|(work, unsaved)| {
                *work == look.work && work.turn().is_some() && !unsaved
            });
        // One that is stopped cannot leave.
        let leaves = unwanted && look.goes_on;
        // Only the time between two looks that both saw the reason counts.
        let since = now.duration_since(self.looked);
        let more = if since > GAP { Duration::ZERO } else { since };
        self.looked = now;
        self.due = leaves.then(|| self.due.map_or(Duration::ZERO, |had| had + more));
        // Its core is gone: it is at the turn that is waited for, or leaves by
        // itself.
        let follows = match look.work {
            Work::Unknown => false,
            Work::None => true,
            Work::Turn(_) => look.awaited.is_some() && !look.interrupted && look.same_session,
        };
        if self.due.is_some() || follows && look.attached == Some(false) && !look.unsaved {
            self.expected = now;
        }
        match self.due {
            Some(had) if had > STOP_WAIT + LEAVE => Then::End,
            None if now.duration_since(self.expected) > KEPT => Then::Keeps,
            _ => Then::Wait,
        }
    }
}

/// Why a session does not open beside a process that this record names, and
/// which it is.
fn in_the_way(p: &ProcessId, of: &Lease, why: &str) -> (String, Option<Holder>) {
    let holder = Holder {
        pid: p.pid,
        start: p.start,
        stopped: !p.goes_on(),
        session: of.session.clone(),
        unwritten: false,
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
        let mut known: Vec<Owner> = Vec::new();
        let mut kept = VecDeque::new();
        // Of the state directory, before it can be moved or replaced.
        let place = Place::of(&state)?;
        let started = Instant::now();
        let mut said = false;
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
                    blocked =
                        runs.map(|p| in_the_way(p, &left, self::left(left.proves(&state, p))));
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
                        other => {
                            // Who has it is not known now: no time passes.
                            for owner in &mut known {
                                owner.due = None;
                            }
                            Some(match other {
                                Ok(other) => other.running().next().map_or_else(
                                    || {
                                        let why = "a process its record does not name has its lock";
                                        (why.into(), None)
                                    },
                                    |p| in_the_way(p, &other, left(other.proves(&state, p))),
                                ),
                                Err(e) => (e.to_string(), None),
                            })
                        }
                    };
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
            // Said once; the session opens here as soon as nobody is in the way.
            let due = !said && started.elapsed() > LEAVE;
            if let Some((why, holder)) = blocked.filter(|_| due) {
                said = true;
                self.tell_unopened(why, true, holder);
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

    /// One look at the owner that has the lock: asks it, ends it if there is a
    /// fact for that, and returns why the session is still not open where that
    /// is to be said.
    #[allow(clippy::too_many_arguments)]
    fn look(
        &mut self,
        owner: &Lease,
        lock: &Path,
        native: &str,
        req: &OpenReq,
        awaited: Option<&TurnId>,
        interrupted: bool,
        known: &mut Vec<Owner>,
    ) -> Option<(String, Option<Holder>)> {
        let state = self.kit.args.state_dir.clone();
        let worker = owner.worker.as_ref()?;
        let at = known.iter().position(|k| k.process == *worker);
        let at = at.unwrap_or_else(|| {
            known.push(Owner::new(worker, Instant::now()));
            known.len() - 1
        });
        let known = known.get_mut(at)?;
        let before = Work::of(&state, native);
        // Nobody waits for the turn it runs, or ran.
        let kept = before.turn().is_some() || known.gone.as_ref().is_some_and(|(_, u)| *u);
        let stop = interrupted || awaited.is_none() && kept;
        // `leave` tells the interrupt of that turn from a worker nobody waits
        // for: whoever gets it does not stop another turn's work for either.
        let ask = json!({ "kind": "writer", "session": req.session,
            "turn": awaited.or(before.turn()), "stop": stop, "leave": awaited.is_none() });
        let said = bridge::ask(&owner.socket, &ask, ASK).ok();
        let says = |what: &str| said.as_ref().is_some_and(|said| said[what] == true);
        self.busy |= says("working");
        // The question took time: whoever has the session now, its turn and
        // whether it is stopped are read after it, and nothing else between
        // that and its end.
        let same = Lease::read(&lock.with_extension("owner"));
        let same = same.ok().flatten();
        let same = same.is_some_and(|s| s.worker == owner.worker && s.holds(&state, lock));
        let work = Work::of(&state, native);
        let sight = Look {
            attached: said.as_ref().and_then(|said| said["attached"].as_bool()),
            unsaved: says("unsaved"),
            work: if work == before { work } else { Work::Unknown },
            goes_on: worker.goes_on(),
            awaited,
            interrupted,
            same_session: owner.session.as_ref() == Some(&req.session),
        };
        let unwritten = sight.unsaved;
        if !same {
            known.due = None;
            return None;
        }
        match known.seen(&sight, Instant::now()) {
            Then::Wait => None,
            Then::Keeps if unwritten => {
                let why = "has an answer it cannot write yet";
                let (why, holder) = in_the_way(worker, owner, why);
                let holder = holder.map(|h| Holder { unwritten, ..h });
                Some((why, holder))
            }
            Then::Keeps => Some(in_the_way(worker, owner, "keeps it")),
            Then::End if lease::end(Some(&state), worker, END) => None,
            Then::End => Some(in_the_way(worker, owner, left(true))),
        }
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

    /// Stops the turn that runs, on this worker's own account.
    pub(super) fn stop_running(&mut self) {
        let turn = self.turn.as_ref().map(|a| a.id.clone());
        self.stop_turn(turn.map_or(Stop::Leave, Stop::Turn));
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
                self.stop_running();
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
