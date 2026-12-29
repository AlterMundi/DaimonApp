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
//! keeps the session ([`Holder`]). It ends one only where that end was begun
//! already ([`lease::finish`]).
//! An outcome the journal cannot take keeps its worker too, which tries again
//! until it can or a stop comes.

use std::fs::{File, TryLockError};
use std::path::Path;

use daimon_core::lease::{self, Lease, Place};
use daimon_core::process::ProcessId;

use super::{
    AdapterEvent, Backend, BackgroundTask, Driver, Due, Duration, End, Holder, Instant,
    InterruptCause, Journal, Kit, Msg, Native, OpenReq, PathBuf, Request, Sender, TurnId,
    TurnResult, Value, VecDeque, json,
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

/// Why a session does not open beside a process that this record names, and
/// which it is.
fn in_the_way(p: &ProcessId, proven: bool, why: &str) -> (String, Option<Holder>) {
    let holder = Holder {
        pid: p.pid,
        start: p.start,
        stopped: !p.goes_on(),
        proven,
    };
    let why = format!(
        "process {} (start {}) may still write it and {why}; it opens when that ends",
        p.pid, p.start
    );
    (why, Some(holder))
}

/// The same of one that is not followed.
fn left(state: &Path, p: &ProcessId, of: &Lease) -> (String, Option<Holder>) {
    let proven = of.proves(state, p);
    let why = if proven {
        "has not ended"
    } else {
        "is not proven to be mine to end"
    };
    in_the_way(p, proven, why)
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
        // The last time that the owner was at the awaited turn.
        let mut expected = None;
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
                    blocked = runs.map(|p| self::left(&state, p, &left));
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
                        Ok(owner) if owner.holds(&state, &lock) => self.look(
                            &owner,
                            &lock,
                            native,
                            req,
                            awaited,
                            interrupted,
                            &mut expected,
                        ),
                        other => Some(match other {
                            Ok(other) => other.running().next().map_or_else(
                                || {
                                    let why = "a process its record does not name has its lock";
                                    (why.into(), None)
                                },
                                |p| left(&state, p, &other),
                            ),
                            Err(e) => (e.to_string(), None),
                        }),
                    };
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
            // Said once; the session opens here as soon as nobody is in the way.
            if let Some((why, holder)) = blocked.filter(|_| !said && started.elapsed() > LEAVE) {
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
        expected: &mut Option<(ProcessId, Instant)>,
    ) -> Option<(String, Option<Holder>)> {
        let state = self.kit.args.state_dir.clone();
        let worker = owner.worker.as_ref()?;
        let journal = Journal::load(&Journal::path(&state, native));
        let work = journal.ok().flatten().and_then(|j| j.busy);
        // `leave` tells the interrupt of that turn from a worker nobody waits
        // for: whoever gets it does not stop another turn's work for either.
        let ask = json!({ "kind": "writer", "session": req.session,
            "turn": awaited.or(work.as_ref()), "stop": interrupted || awaited.is_none(), "leave": awaited.is_none() });
        let said = lease::ask(worker, &owner.socket, &ask, ASK);
        let says = |what: &str| said.as_ref().and_then(|said| said[what].as_bool());
        self.busy |= says("working") == Some(true);
        // The question took time: another may have the session now.
        let same = Lease::read(&lock.with_extension("owner")).ok().flatten();
        if !same.is_some_and(|s| s.worker == owner.worker && s.holds(&state, lock)) {
            return None;
        }
        let follows = says("attached") == Some(false)
            && awaited.is_some()
            && work.as_ref() == awaited
            && !interrupted
            && says("unsaved") != Some(true)
            && owner.session.as_ref() == Some(&req.session);
        let now = Instant::now();
        let since = match expected {
            Some((of, since)) if of == worker && !follows => *since,
            other => other.insert((worker.clone(), now)).1,
        };
        // Neither what is seen of it nor its silence is a reason to end it.
        if now.duration_since(since) <= KEPT {
            return None;
        }
        Some(in_the_way(worker, true, "keeps it"))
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
            if request["stop"] == true && request["leave"] != true {
                self.left_with = None; // Somebody stopped it after all.
            }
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

    /// Writes down what is lost with this worker, which its core left in a turn:
    /// that core heard nothing since, and the next one would not know of it.
    pub(super) fn keep_cut(&mut self) {
        let Some(turn) = self.left_with.take() else {
            return;
        };
        let mut cut = self.background.clone();
        // Once the harness's last helpers had time to end.
        if cut.is_empty() && self.still_runs().is_some() {
            // The list of a harness that names its work, or else what is seen.
            let caps = self.b.capabilities(&self.kit.args.profile);
            let lists = caps.is_some_and(|c| c.background.is_some());
            let listed = lists.then(|| self.b.runs(&mut self.kit).background);
            let mut left = listed.unwrap_or_default();
            if left.is_empty() {
                left = self.left_running().unwrap_or_default();
            }
            cut.extend(left.into_iter().map(|what| BackgroundTask {
                id: self.kit.next_id("cut"),
                what,
            }));
        }
        if cut.is_empty() {
            return;
        }
        let what: Vec<&str> = cut.iter().map(|t| t.what.as_str()).collect();
        let what = what.join("; ");
        let text = format!(
            "[Left running when the process that ran it had to end: {what}. It was cut, or goes on with nobody to tell its end; it is not started again by itself.]"
        );
        self.keep_late(Some(turn), &text);
        // One notice of the turn, for the session too.
        cut.truncate(1);
        cut[0].what = what;
        self.journal.cut = cut;
    }

    /// The harness does not stop, or the journal still fails at a stop: the
    /// harness is ended, and this worker with it. The next one reports what
    /// the journal shows.
    fn fence(&mut self) -> i32 {
        eprintln!("the turn did not stop in time, or could not be written: ending the harness");
        self.keep_cut();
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
