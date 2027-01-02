//! The host: runs the core on one thread, starts one adapter worker per
//! session, and carries out the core's effects.
//!
//! Workers are processes speaking the contract over standard input and
//! output (one JSON frame per line). Each worker has a generation number;
//! frames from a worker the core already ended are ignored. Other threads
//! (transports, the test entry's HTTP server) reach the core through a
//! [`HostHandle`], so the core keeps a single writer.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::contract::AdapterEvent;
use crate::engine::{Core, Effect, Watch, look};
use crate::error::CoreError;
use crate::history::Recall;
use crate::ids::{Clock, ConversationId, HarnessName, OriginalId, RequestId, SessionId, Timestamp};
use crate::lease;
use crate::model::{Author, Handoff, ReturnAddress, SessionState, TurnState};
use crate::process::ProcessId;
use crate::report::{PendingReports, Report};

/// Builds the command of a session's adapter worker. The command gets an
/// explicit environment only: nothing ambient reaches the adapter (F16).
pub trait Launcher: Send {
    /// The worker command for this harness, or `None` if it cannot start.
    fn command(&self, session: &SessionId, harness: &HarnessName) -> Option<Command>;

    /// A worker of this harness was started with that command.
    fn started(&self, _harness: &HarnessName) {}
}

/// The state directory an adapter started with this command takes: the last
/// it is given, as the adapter reads its arguments (`adapters/kit`, `args`).
#[must_use]
pub fn state_dir(cmd: &Command) -> Option<PathBuf> {
    let mut args = cmd.get_args();
    let mut dir = None;
    while let Some(arg) = args.next() {
        if arg == "--test-faults" || arg == "--check-config" {
            continue;
        }
        let value = args.next();
        if arg == "--state-dir" {
            dir = value.map(PathBuf::from);
        }
    }
    dir
}

/// A message to the host thread.
pub enum Inbound {
    /// A frame from a worker.
    Event {
        /// Session.
        session: SessionId,
        /// Worker generation.
        generation: u64,
        /// The frame.
        event: AdapterEvent,
    },
    /// A worker's output closed.
    Exited {
        /// Session.
        session: SessionId,
        /// Worker generation.
        generation: u64,
    },
    /// Run a closure on the host thread.
    Call(Box<dyn FnOnce(&mut Host) + Send>),
}

struct Worker {
    child: Child,
    /// Who it is, from its start on; none when it ended at once.
    process: Option<ProcessId>,
    /// Its state directory, where its next worker looks.
    state: Option<PathBuf>,
    stdin: Option<ChildStdin>,
    generation: u64,
}

/// The host.
pub struct Host {
    /// The core.
    pub core: Core,
    launcher: Box<dyn Launcher>,
    clock: Box<dyn Clock>,
    workers: HashMap<SessionId, Worker>,
    generation: u64,
    tx: Sender<Inbound>,
    rx: Receiver<Inbound>,
    restarts: Vec<(Timestamp, SessionId, HarnessName)>,
    /// Frames exchanged, newest last (bounded), for diagnostics.
    pub trace: Vec<String>,
    /// Workers started so far, per session.
    pub starts: HashMap<SessionId, u32>,
    /// Sessions whose worker did not start, or was ended after a failed core
    /// operation; the core is told as soon as an operation commits again.
    resync: Vec<SessionId>,
    /// Workers killed whose end was not yet observed.
    unreaped: Vec<Killed>,
    /// Fault injection: reaping attempts that fail.
    fail_waits: u32,
    /// How long a session change waits for the previous worker's end
    /// ([`SWITCH_END`]; shorter in tests).
    switch_end: Duration,
    /// How long one try to end a worker takes ([`END`]; shorter in tests).
    end_wait: Duration,
    /// Checks of waiting goals running on their threads, with the flag that
    /// cancels each.
    watches: HashMap<u64, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Shared by the reads of the record that run now ([`Host::recall`]).
    reading: std::sync::Arc<()>,
    /// Checks that ended and whose end the core has not recorded yet
    /// ([`crate::report`]): only the record is retried, never the check.
    watched: PendingReports<Watched>,
    /// Until when what the host did is accounted for ([`Host::listened`]).
    accounted: Timestamp,
}

/// The end of one check of a waiting goal's condition, as the host saw it.
struct Watched {
    conversation: ConversationId,
    check: u64,
    outcome: Result<Option<String>, String>,
}

impl Report for Watched {
    fn operation(&self) -> String {
        format!("check {} of {}", self.check, self.conversation)
    }

    fn record(&self, core: &mut Core, now: Timestamp) -> Result<(), CoreError> {
        core.watched(now, &self.conversation, self.check, self.outcome.clone())
    }
}

/// A worker killed and not yet seen to end.
struct Killed {
    session: SessionId,
    /// With its input still open: closed, it could leave what it started.
    worker: Worker,
    /// The core waits for the observed end.
    report: bool,
}

/// Ends a worker with all below it and reaps it. True only when that was seen;
/// otherwise its process is left to find the rest by.
fn ended(worker: &mut Worker, within: Duration) -> bool {
    let (process, state) = (worker.process.as_ref(), worker.state.as_deref());
    process.is_none_or(|p| lease::end(state, p, within))
        && matches!(worker.child.try_wait(), Ok(Some(_)))
}

/// A cloneable handle to the host thread.
#[derive(Clone)]
pub struct HostHandle {
    tx: Sender<Inbound>,
}

impl HostHandle {
    /// Runs `f` on the host thread and returns its result; `None` if the
    /// host is gone.
    pub fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Host) -> R + Send + 'static,
    ) -> Option<R> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(Inbound::Call(Box::new(move |host| {
                let _ = rtx.send(f(host));
            })))
            .ok()?;
        rrx.recv().ok()
    }
}

const TRACE_KEEP: usize = 400;
/// Past this, what the host does without waiting for its workers is a pause:
/// its disk stalled, or the machine slept ([`Core::host_listened`]).
const STALL: Duration = Duration::from_secs(1);
const RESTART_DELAY_MS: u64 = 100;
/// How long the processes below a killed worker may take to end.
const END: Duration = Duration::from_secs(2);
/// How long a session change (a harness switch, a renewal) waits, on the
/// host's thread, for the previous worker and everything it started to be
/// seen to end. A harness that is a
/// tree of processes (an adapter, its supervisor, a relay and the native
/// server) can take longer than [`END`] on a loaded host; nothing
/// restarts it meanwhile, since nothing else runs on this thread. Below the
/// operator's own request timeout (30 s).
const SWITCH_END: Duration = Duration::from_secs(20);

impl Host {
    /// A host around a core.
    pub fn new(core: Core, launcher: Box<dyn Launcher>, clock: Box<dyn Clock>) -> Self {
        let (tx, rx) = mpsc::channel();
        let accounted = clock.now();
        let mut host = Self {
            core,
            launcher,
            clock,
            workers: HashMap::new(),
            generation: 0,
            tx,
            rx,
            restarts: Vec::new(),
            trace: Vec::new(),
            starts: HashMap::new(),
            resync: Vec::new(),
            unreaped: Vec::new(),
            fail_waits: 0,
            switch_end: SWITCH_END,
            end_wait: END,
            watches: HashMap::new(),
            reading: std::sync::Arc::new(()),
            watched: PendingReports::new(),
            accounted,
        };
        host.apply();
        host
    }

    /// A handle for other threads.
    pub fn handle(&self) -> HostHandle {
        HostHandle {
            tx: self.tx.clone(),
        }
    }

    /// The host clock.
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn note(&mut self, line: String) {
        self.trace.push(line);
        if self.trace.len() > TRACE_KEEP {
            let cut = self.trace.len() - TRACE_KEEP;
            self.trace.drain(..cut);
        }
    }

    /// Carries out the core's effects.
    pub fn apply(&mut self) {
        loop {
            let effects = self.core.take_effects();
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                match effect {
                    Effect::Start { session, harness } => {
                        if self.workers.contains_key(&session) {
                            continue;
                        }
                        let delayed = self.starts.get(&session).copied().unwrap_or(0) > 0;
                        if delayed {
                            let at = self.now().plus(RESTART_DELAY_MS);
                            self.restarts.push((at, session, harness));
                        } else {
                            self.start(&session, &harness);
                        }
                    }
                    Effect::Send { session, request } => {
                        let Ok(line) = serde_json::to_string(&request) else {
                            continue;
                        };
                        self.note(format!("-> {session} {line}"));
                        let failed = match self.workers.get_mut(&session) {
                            Some(Worker {
                                stdin: Some(stdin), ..
                            }) => writeln!(stdin, "{line}")
                                .and_then(|()| stdin.flush())
                                .is_err(),
                            _ => false,
                        };
                        if failed {
                            self.worker_down(&session);
                        }
                    }
                    Effect::End { session, restart } => {
                        // The core is told only once the end of that worker
                        // instance is observed (reaped); a worker not found
                        // has already been reported through its exit.
                        if self.end_observed(&session, restart) && restart {
                            self.report_end(&session);
                        }
                    }
                    Effect::Watch {
                        conversation,
                        check,
                        watch,
                    } => self.watch(conversation, check, watch),
                    Effect::Look {
                        look,
                        project,
                        since,
                        ..
                    } => self.look_at(look, project, since),
                    Effect::Recall {
                        session,
                        call,
                        recall,
                    } => self.recall(session, call, *recall),
                    Effect::Unwatch { check } => {
                        if let Some(cancel) = self.watches.get(&check) {
                            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    /// Reads a project's guide on a thread of its own (git may take its
    /// bounded time) and reports it on the host thread. A report that is not
    /// recorded is not repeated: the core goes on without it, past its bound.
    fn look_at(&mut self, look: u64, project: String, since: Vec<String>) {
        self.note(format!("?? look {look} at project {project}"));
        let report = move |host: &mut Host, result| {
            let now = host.now();
            if let Err(e) = host.core.looked(now, look, &result) {
                host.note(format!("!! look {look} was not recorded: {e}"));
            }
        };
        let Some(projects) = self.core.config().projects.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("project-look".into())
            .spawn(move || {
                let result = projects.look(&project, &since);
                let _ = tx.send(Inbound::Call(Box::new(move |host: &mut Host| {
                    report(host, result);
                })));
            });
        if let Err(e) = spawned {
            let why = format!("no thread to read its guide: {e}");
            report(self, crate::project::Look::unverified(why));
        }
    }

    /// Checks a waiting goal's condition on a thread of its own (a command
    /// may take its bounded time) and reports it on the host thread.
    fn watch(&mut self, conversation: ConversationId, check: u64, watch: Watch) {
        self.note(format!("?? {conversation} watch {check}: {watch:?}"));
        let tx = self.tx.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.watches.insert(check, cancel.clone());
        let whose = conversation.clone();
        let spawned = std::thread::Builder::new()
            .name("goal-watch".into())
            .spawn(move || {
                let outcome = look(&watch, &cancel);
                let _ = tx.send(Inbound::Call(Box::new(move |host: &mut Host| {
                    host.watch_ended(&conversation, check, outcome);
                })));
            });
        // No thread: the check ends now, not checked, and is tried again.
        if let Err(e) = spawned {
            self.watch_ended(&whose, check, Err(format!("no thread for the check: {e}")));
        }
    }

    /// Reads the record on a thread of its own, a few at once, and gives the
    /// answer to the worker that asked.
    fn recall(&mut self, session: SessionId, call: RequestId, recall: Recall) {
        const AT_ONCE: usize = 4;
        let none = |why: &str| Err(format!("{why} Nothing was read: call again."));
        let (tx, reading) = (self.tx.clone(), self.reading.clone());
        // Each read holds a share of it.
        if std::sync::Arc::strong_count(&reading) > AT_ONCE + 1 {
            return self
                .core
                .recalled(&session, call, none("Several reads run already."));
        }
        let asked = (session.clone(), call.clone());
        let spawned = std::thread::Builder::new()
            .name("history".into())
            .spawn(move || {
                let said = std::panic::catch_unwind(|| recall.run())
                    .unwrap_or_else(|_| none("The read failed."));
                drop(reading);
                let _ = tx.send(Inbound::Call(Box::new(move |host: &mut Host| {
                    host.core.recalled(&session, call, said);
                })));
            });
        if spawned.is_err() {
            self.core
                .recalled(&asked.0, asked.1, none("No thread to read with."));
        }
    }

    /// A check ended (or never ran): the core is told, which frees its place.
    /// Its end is held until the core records it (review of #1798, round 4):
    /// a failed record is retried on every step, and the check is not run
    /// again for it.
    fn watch_ended(
        &mut self,
        conversation: &ConversationId,
        check: u64,
        outcome: Result<Option<String>, String>,
    ) {
        self.watches.remove(&check);
        self.watched.hold(Watched {
            conversation: conversation.clone(),
            check,
            outcome,
        });
        self.record_watched();
    }

    /// Asks the core to record the ends of checks it has not recorded yet.
    fn record_watched(&mut self) {
        if self.watched.is_empty() {
            return;
        }
        let now = self.now();
        let done = self.watched.record(&mut self.core, now);
        for (operation, e) in done.settled {
            self.note(format!("!! {operation}: settled already ({e})"));
        }
        if let Some((operation, e)) = done.failed {
            self.note(format!("!! {operation}: {e}; its end is reported again"));
        }
    }

    fn start(&mut self, session: &SessionId, harness: &HarnessName) {
        // An archived session never runs again: a restart asked for before
        // it was archived (its worker's end, at a switch) is void.
        if self
            .core
            .state
            .sessions
            .get(session)
            .is_some_and(|s| s.state == SessionState::Archived)
        {
            return;
        }
        let Some(mut cmd) = self.launcher.command(session, harness) else {
            self.note(format!("!! no adapter for {session}"));
            self.resync.push(session.clone());
            return;
        };
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                self.note(format!("!! spawn {session}: {e}"));
                self.resync.push(session.clone());
                return;
            }
        };
        let process = match ProcessId::of_child(&child) {
            Ok(process) => process,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                self.note(format!("!! spawn {session}: who it is cannot be read: {e}"));
                self.resync.push(session.clone());
                return;
            }
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return;
        };
        self.launcher.started(harness);
        self.generation += 1;
        let generation = self.generation;
        *self.starts.entry(session.clone()).or_default() += 1;
        let tx = self.tx.clone();
        let sid = session.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(event) = serde_json::from_str::<AdapterEvent>(&line) {
                    if tx
                        .send(Inbound::Event {
                            session: sid.clone(),
                            generation,
                            event,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            let _ = tx.send(Inbound::Exited {
                session: sid,
                generation,
            });
        });
        self.workers.insert(
            session.clone(),
            Worker {
                child,
                process,
                state: state_dir(&cmd),
                stdin: Some(stdin),
                generation,
            },
        );
    }

    fn end(&mut self, session: &SessionId) {
        self.end_observed(session, false);
    }

    /// Kills a worker, with the harness it runs, and reaps it. Returns true only when the end of this
    /// instance was observed; otherwise the child is kept and reaped later
    /// (`report`: tell the core when it is).
    fn end_observed(&mut self, session: &SessionId, report: bool) -> bool {
        let Some(mut w) = self.workers.remove(session) else {
            return false;
        };
        let ended = ended(&mut w, self.end_wait);
        if self.fail_waits > 0 {
            self.fail_waits -= 1;
        } else if ended {
            return true;
        }
        let process = w.child.id();
        self.core.on_adapter_unended(session, process);
        self.unreaped.push(Killed {
            session: session.clone(),
            worker: w,
            report,
        });
        false
    }

    /// Tells the core a worker's end was observed. If the core cannot
    /// commit, only this notification is retried (each step).
    fn report_end(&mut self, session: &SessionId) {
        let now = self.now();
        if let Err(e) = self.core.on_adapter_exit(now, session) {
            self.note(format!("!! {session}: {e}; the end is reported again"));
            if !self.resync.contains(session) {
                self.resync.push(session.clone());
            }
        }
    }

    /// Every path that loses a worker (closed output, failed write, a core
    /// error on its behalf, an asked end) goes through here: the core is
    /// told, and a replacement started, only once the end of that instance
    /// is observed (reaped). Until then the child is kept and reaped later.
    fn worker_down(&mut self, session: &SessionId) {
        if self.end_observed(session, true) {
            self.report_end(session);
        }
    }

    /// Retries reaping killed workers; reports each observed end once.
    fn reap(&mut self) {
        let mut observed = Vec::new();
        for mut killed in std::mem::take(&mut self.unreaped) {
            let reaped = if self.fail_waits > 0 {
                self.fail_waits -= 1;
                false
            } else {
                ended(&mut killed.worker, Duration::ZERO)
            };
            if !reaped {
                self.unreaped.push(killed);
            } else if killed.report
                || self
                    .core
                    .on_adapter_end_seen(&killed.session, killed.worker.child.id())
            {
                observed.push(killed.session);
            }
        }
        for session in observed {
            self.report_end(&session);
        }
    }

    /// [`Core::switch_harness`] once the previous session's worker is seen
    /// to end (#1870 review): the switch is checked first
    /// ([`Core::check_switch`]), then that worker is ended
    /// ([`Host::end_previous`]), and only then is the new session opened
    /// and anything offered or sent again. In one operation of the host's
    /// thread: nothing else happens between.
    #[allow(clippy::too_many_arguments)]
    pub fn switch_harness(
        &mut self,
        conversation: &ConversationId,
        harness: HarnessName,
        by: Author,
        reason: String,
        handoff: Handoff,
        send_again: Vec<OriginalId>,
    ) -> Result<SessionId, CoreError> {
        let previous = self
            .core
            .check_switch(conversation, &harness, &reason, &send_again)?;
        self.end_previous(&previous, "switched")?;
        let now = self.now();
        let switched =
            self.core
                .switch_handing(now, conversation, harness, by, reason, handoff, send_again);
        self.apply();
        switched
    }

    /// [`Core::renew_session`] once the previous session's worker is seen
    /// to end, as [`Host::switch_harness`] does: checked first
    /// ([`Core::check_renew`]), that worker ended ([`Host::end_previous`]),
    /// and only then the new session opened. In one operation of the
    /// host's thread.
    pub fn renew_session(
        &mut self,
        conversation: &ConversationId,
        by: Author,
        reason: String,
        handoff: Handoff,
    ) -> Result<SessionId, CoreError> {
        let previous = self.core.check_renew(conversation, &reason)?;
        self.end_previous(&previous, "renewed")?;
        let now = self.now();
        let renewed = self
            .core
            .renew_handing(now, conversation, by, reason, handoff);
        self.apply();
        renewed
    }

    /// Binds the conversation back to one of its archived sessions
    /// ([`Core::bind_session`]), the previous worker seen to end first as for
    /// a renewal.
    pub fn bind_session(
        &mut self,
        conversation: &ConversationId,
        to: &SessionId,
        by: Author,
        reason: String,
    ) -> Result<SessionId, CoreError> {
        let previous = self.core.check_bind(conversation, to, &reason)?;
        self.end_previous(&previous, "bound")?;
        let now = self.now();
        let bound = self.core.bind_session(now, conversation, to, by, reason);
        self.apply();
        bound
    }

    /// The paired human's `/renew` through the session-change path, applied
    /// once under `key` (the entry's item): the previous session's worker
    /// is ended and seen to end first ([`Host::end_previous`]), then
    /// [`Core::renew_or_tell`]. When that end is not observed nothing is
    /// renewed and the human is told so where they asked. A renewal the
    /// core would refuse anyway ends nothing: the core tells why.
    pub fn renew_or_tell(
        &mut self,
        key: &str,
        conversation: &ConversationId,
        by: Author,
        reason: &str,
        reply: ReturnAddress,
    ) -> Result<(), CoreError> {
        if self.core.applied(key)? {
            return Ok(());
        }
        // What the core would refuse ends no worker.
        reply.surface.admitted()?;
        let now = self.now();
        let checked = self
            .core
            .check_renew(conversation, &crate::engine::human_renew_reason(reason));
        if let Ok(previous) = checked
            && let Err(e) = self.end_previous(&previous, "renewed")
        {
            return self
                .core
                .apply_once(now, key, |core, now| {
                    core.tell_not_renewed(now, conversation, reply, e)
                })
                .map(|_| ());
        }
        let now = self.now();
        let told = self
            .core
            .apply_once(now, key, |core, now| {
                if core.renew_or_tell(now, conversation, by, reason, reply)? {
                    core.apply_once(now, &crate::engine::renewed_key(key), |_, _| Ok(()))?;
                }
                Ok(())
            })
            .map(|_| ());
        self.apply();
        told
    }

    /// The first step of every session change: the previous session's
    /// worker, with the harness it runs, is ended and reaped
    /// ([`Host::end_for_change`], waiting up to `switch_end`), and the core
    /// told, before the new session opens or anything is offered or sent
    /// again. Fails closed: when its end is not observed nothing changes
    /// (an error saying so), the worker stays accounted for, is reaped
    /// later and the core told then, and the session goes on where it was
    /// (a new worker for it). Call it after the change was checked and
    /// before the core makes it, in the same operation of the host's
    /// thread. `verb`: what was not done, in words.
    pub fn end_previous(&mut self, previous: &SessionId, verb: &str) -> Result<(), CoreError> {
        let unreaped = self.unreaped.iter().any(|k| &k.session == previous);
        if unreaped || self.workers.contains_key(previous) {
            if !self.end_for_change(previous) {
                self.apply();
                return Err(CoreError::Rejected(format!(
                    "the worker of {previous} was told to end and its end was not observed within {} s: nothing was {verb} (the session goes on once it has ended)",
                    self.switch_end.as_secs()
                )));
            }
            self.report_end(previous);
        }
        Ok(())
    }

    /// Ends a session's worker for a session change (a switch, a renewal),
    /// with all it started, and waits until that end is observed (reaped),
    /// for at most `switch_end`: true
    /// once it is. One already told to end and not reaped yet is waited for
    /// the same way. The wait is on the host's thread, so nothing restarts
    /// the worker meanwhile (#1870, live: a harness tree took longer
    /// than [`END`], the refused switch restarted it, and every retry met the
    /// same). When the time runs out it is kept, reaped later and reported
    /// then, as any worker whose end was not observed.
    fn end_for_change(&mut self, session: &SessionId) -> bool {
        let mut worker = if let Some(w) = self.workers.remove(session) {
            w
        } else {
            let Some(i) = self.unreaped.iter().position(|k| &k.session == session) else {
                return true;
            };
            self.unreaped.swap_remove(i).worker
        };
        let deadline = Instant::now() + self.switch_end;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let ended = if self.fail_waits > 0 {
                self.fail_waits -= 1;
                std::thread::sleep(left.min(Duration::from_millis(20)));
                false
            } else {
                ended(&mut worker, left.min(END))
            };
            if ended {
                return true;
            }
            if Instant::now() >= deadline {
                let process = worker.child.id();
                self.core.on_adapter_unended(session, process);
                self.unreaped.push(Killed {
                    session: session.clone(),
                    worker,
                    report: true,
                });
                return false;
            }
        }
    }

    /// How long a session change waits for the previous worker's end (for
    /// tests).
    pub fn set_switch_end_wait(&mut self, wait: Duration) {
        self.switch_end = wait;
    }

    /// How long one try to end a worker takes (for tests).
    pub fn set_end_wait(&mut self, wait: Duration) {
        self.end_wait = wait;
    }

    /// Fault injection: the next `n` reaping attempts fail, as a failed
    /// `wait` would. For tests of the stop confirmation.
    pub fn inject_wait_failures(&mut self, n: u32) {
        self.fail_waits = n;
    }

    /// Kills a worker without telling the core (a crash, for tests and
    /// fault injection). The core learns of it from the closed output.
    pub fn crash_worker(&mut self, session: &SessionId) {
        if let Some(w) = self.workers.get_mut(session) {
            let _ = w.child.kill();
        }
    }

    /// Processes one inbound message (waiting at most `wait`), the restarts
    /// due, and a tick.
    pub fn step(&mut self, wait: Duration) -> Result<(), CoreError> {
        let received = self.rx.recv_timeout(wait);
        self.listened(wait);
        match received {
            Ok(msg) => self.dispatch(msg),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
        while let Ok(msg) = self.rx.try_recv() {
            self.dispatch(msg);
        }
        let now = self.now();
        let due: Vec<(Timestamp, SessionId, HarnessName)> = {
            let (due, later) = std::mem::take(&mut self.restarts)
                .into_iter()
                .partition(|(at, _, _)| *at <= now);
            self.restarts = later;
            due
        };
        for (_, session, harness) in due {
            if !self.workers.contains_key(&session) {
                self.start(&session, &harness);
            }
        }
        self.reap();
        self.record_watched();
        for session in std::mem::take(&mut self.resync) {
            if let Err(e) = self.core.on_adapter_exit(now, &session) {
                self.note(format!("!! resync {session}: {e}"));
                self.resync.push(session);
            }
        }
        // The clock may have moved since the last message.
        let now = self.listened(Duration::ZERO);
        if let Err(e) = self.core.tick(now) {
            self.note(format!("!! tick: {e}"));
        }
        self.apply();
        Ok(())
    }

    /// Tells the core how long it listened since the last call, in which the
    /// host waited for its workers for `wait` at most: all of it, unless it
    /// went well past that wait ([`STALL`]), and then the wait alone.
    /// Returns the time now.
    fn listened(&mut self, wait: Duration) -> Timestamp {
        let now = self.now();
        let since = Duration::from_millis(now.0.saturating_sub(self.accounted.0));
        self.accounted = now;
        let paused = since.saturating_sub(wait);
        if paused > STALL {
            self.note(format!("!! not listening for {} ms", paused.as_millis()));
            self.core.host_listened(wait);
        } else {
            self.core.host_listened(since);
        }
        now
    }

    /// A core operation on behalf of a worker failed and was rolled back:
    /// whatever the worker holds may be ahead of the store, so it is ended
    /// and the core learns of the end once it can commit again.
    fn desync(&mut self, session: &SessionId, error: &CoreError) {
        self.note(format!("!! {session}: {error}; ending the worker"));
        self.worker_down(session);
    }

    fn dispatch(&mut self, msg: Inbound) {
        let now = self.listened(Duration::ZERO);
        match msg {
            Inbound::Event {
                session,
                generation,
                event,
            } => {
                if self.workers.get(&session).map(|w| w.generation) != Some(generation) {
                    return;
                }
                if let Ok(line) = serde_json::to_string(&event) {
                    self.note(format!("<- {session} {line}"));
                }
                if let Err(e) = self.core.on_adapter(now, &session, event) {
                    self.desync(&session, &e);
                }
            }
            Inbound::Exited {
                session,
                generation,
            } => {
                if self.workers.get(&session).map(|w| w.generation) != Some(generation) {
                    return;
                }
                // A closed output is not proof the process ended: reap it.
                self.note(format!("xx {session} output closed"));
                self.worker_down(&session);
            }
            Inbound::Call(f) => f(self),
        }
        self.apply();
    }

    /// Steps until `done` holds or `timeout` passes. Returns whether it held.
    pub fn run_until(
        &mut self,
        timeout: Duration,
        mut done: impl FnMut(&Core) -> bool,
    ) -> Result<bool, CoreError> {
        let start = Instant::now();
        loop {
            if done(&self.core) {
                return Ok(true);
            }
            if start.elapsed() >= timeout {
                return Ok(false);
            }
            self.step(Duration::from_millis(20))?;
        }
    }

    /// Runs until `stop` returns true or the core leaves for another release
    /// ([`Core::leaves`]), both checked between steps.
    pub fn run(&mut self, stop: impl Fn() -> bool) -> Result<(), CoreError> {
        while !stop() && !self.core.leaves() {
            self.step(Duration::from_millis(25))?;
        }
        self.shutdown();
        Ok(())
    }

    /// Leaves every worker as a crash of this process does: their input
    /// closes and nobody ends them. For tests.
    pub fn abandon(&mut self) {
        self.workers.clear();
    }

    /// Ends the workers as this process stops: their input closes, they get
    /// a moment to keep what they finished, then they end. One with a running
    /// turn is left alone: it owns that turn until its outcome is in its own
    /// journal, where the next core's worker finds it (ADR 0009).
    pub fn shutdown(&mut self) {
        for w in self.workers.values_mut() {
            w.stdin.take();
        }
        let core = &self.core;
        self.workers.retain(|session, _| {
            core.live_turn(session)
                .is_none_or(|t| t.state != TurnState::Running)
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        for w in self.workers.values_mut() {
            while Instant::now() < deadline {
                if matches!(w.child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let sessions: Vec<SessionId> = self.workers.keys().cloned().collect();
        for s in sessions {
            self.end(&s);
        }
        for mut killed in std::mem::take(&mut self.unreaped) {
            // One that cannot be killed would keep this process for ever. It
            // stays stopped, and its next worker ends it ([`lease::end`]).
            let _ = ended(&mut killed.worker, self.end_wait);
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}
