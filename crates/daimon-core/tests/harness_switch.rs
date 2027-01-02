//! #1870 review, round 1: a harness switch never runs beside the previous
//! session's worker, and never strands an active goal's continuation (it
//! carries it across: `session_change.rs` for the renewal).
//! The switch, the queue it carries and the return are in `invariants.rs`
//! (`harness_switch_*`).

mod common;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{Capabilities, continuation_prompt};
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{HarnessName, OriginalId, SessionId, SystemClock, Timestamp};
use daimon_core::model::{Author, GoalStatus};
use daimon_core::{Core, CoreError, Store};

fn operator() -> Author {
    Author::Module {
        name: "operator".into(),
    }
}

fn switch(s: &mut Sim, to: &str, send_again: Vec<OriginalId>) -> Result<SessionId, CoreError> {
    let t = s.t();
    let r = s.core.switch_harness(
        t,
        &c("c1"),
        HarnessName::new(to),
        operator(),
        "alpha's quota is exhausted".into(),
        None,
        send_again,
    );
    s.drain();
    r
}

/// Where the conversation is: its revision and session.
fn place(s: &Sim) -> (u64, Option<SessionId>) {
    let o = s.obs();
    (
        o.conversations[0].revision,
        o.conversations[0].session.clone(),
    )
}

/// An active goal is switched with its next continuation (the shared
/// session-change path, after #1870 refused it): it moves, active, to the
/// new session at a new revision, and the core takes it up there once the
/// new worker opened, since the previous worker's stop hook went with it.
/// Nothing more goes to the archived session.
#[test]
fn a_harness_switch_carries_an_active_goal_and_its_next_continuation() {
    let mut s = Sim::new();
    let first = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&first, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "keep going".into(), human())
        .unwrap();
    s.drain();
    let before = s.obs().goals[0].revision;
    s.exit(&first);
    let second = switch(&mut s, "beta", Vec::new()).unwrap();
    assert_eq!(place(&s), (2, Some(second.clone())));
    let o = s.obs();
    assert_eq!(o.goals[0].session, second);
    assert_eq!(o.goals[0].status, GoalStatus::Active);
    assert_eq!(o.goals[0].revision, before + 1);
    s.boot(&second);
    let (turn, inputs) = s.take_prepare(&second).expect("the goal goes on");
    assert_eq!(
        inputs.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        [continuation_prompt("keep going").as_str()]
    );
    assert!(
        s.obs().turns.iter().any(|t| t.id == turn && t.continuation),
        "not a continuation"
    );
    assert!(s.take_prepare(&first).is_none());
}

/// The previous worker is seen to end before the new session opens or
/// anything is sent again: refused while the core knows that worker (it
/// runs), and while a turn a lost worker left may still run in the harness
/// (recovered after a restart, before any new worker said it ended), even
/// with the uncertain original named to be sent again. A refused switch
/// changes nothing: no end, no start, nothing queued.
#[test]
fn a_harness_switch_waits_for_the_previous_worker_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let lost = Capabilities {
        resume: false,
        ..caps()
    };
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), lost.clone());
    let first = s.conversation("c1", "alpha");
    s.say("c1", "answered");
    s.serve(&first, "done");
    // Its worker runs: refused, and nothing is ended or started.
    let (ended, started) = (s.ended.len(), s.started.len());
    let refused = switch(&mut s, "beta", Vec::new());
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("seen to end")),
        "{refused:?}"
    );
    assert_eq!((s.ended.len(), s.started.len()), (ended, started));
    assert_eq!(place(&s), (1, Some(first.clone())));

    // A turn whose worker was lost: of unknown outcome, and after a restart
    // it may still run in the harness until a new worker says it ended.
    let unknown = s.say("c1", "exposed, then the worker was lost");
    let _ = s.start(&first);
    s.exit(&first);
    assert_eq!(s.outcome_of(&unknown), "uncertain");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), lost, now);
    let refused = switch(&mut s, "beta", vec![unknown.clone()]);
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("lost")),
        "{refused:?}"
    );
    assert_eq!(place(&s), (1, Some(first.clone())));
    assert_eq!(
        s.outcome_of(&unknown),
        "uncertain",
        "sent again while it may run"
    );
    assert!(!s.ended.contains(&first));

    // A new worker opens (all the earlier one ran has ended) and is seen to
    // end: the switch goes, and what was named is sent again once.
    s.boot(&first);
    s.exit(&first);
    let second = switch(&mut s, "beta", vec![unknown.clone()]).unwrap();
    assert_eq!(place(&s), (2, Some(second)));
    assert_eq!(s.outcome_of(&unknown), "queued");
}

/// A worker that only sleeps: it never opens, and ends when killed.
struct Sleeper;
impl Launcher for Sleeper {
    fn command(&self, _: &SessionId, _: &HarnessName) -> Option<Command> {
        let mut cmd = Command::new("sleep");
        cmd.arg("60");
        Some(cmd)
    }
}

/// A worker that only sleeps, and the sessions it was started for.
struct Counted(Arc<Mutex<Vec<SessionId>>>);
impl Launcher for Counted {
    fn command(&self, session: &SessionId, _: &HarnessName) -> Option<Command> {
        self.0.lock().unwrap().push(session.clone());
        let mut cmd = Command::new("sleep");
        cmd.arg("60");
        Some(cmd)
    }
}

/// Live on #Ratios (core-56c18a17): the previous worker, a tree of
/// processes, took longer than the host's single end wait to be seen to end.
/// The switch was refused, the late end restarted the old session's worker,
/// and every retry met the same. Now the switch keeps waiting for that end,
/// on the host's thread, and nothing restarts the worker meanwhile: an end
/// seen only after several waits still switches, and the old session's
/// worker is never started again.
#[test]
fn a_switch_waits_for_a_slow_end_and_the_old_worker_is_not_restarted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let first = s.conversation("c1", "alpha");
    s.say("c1", "answered");
    s.serve(&first, "done");
    let now = s.now + 10;
    drop(s);
    let core = Core::open(Store::open(&path).unwrap(), config(), Timestamp(now)).unwrap();
    let started = Arc::new(Mutex::new(Vec::new()));
    let mut host = Host::new(
        core,
        Box::new(Counted(started.clone())),
        Box::new(SystemClock),
    );
    host.apply();
    assert_eq!(*started.lock().unwrap(), std::slice::from_ref(&first));
    // Its end is seen only after the first several waits.
    host.inject_wait_failures(5);
    let second = host
        .switch_harness(
            &c("c1"),
            HarnessName::new("beta"),
            operator(),
            "alpha's quota is exhausted".into(),
            daimon_core::model::Handoff::default(),
            Vec::new(),
        )
        .unwrap();
    let _ = host.run_until(Duration::from_millis(500), |_| false);
    let o = host.core.observe();
    assert_eq!(
        (
            o.conversations[0].revision,
            o.conversations[0].session.clone()
        ),
        (2, Some(second.clone()))
    );
    assert_eq!(
        *started.lock().unwrap(),
        [first, second],
        "the old session's worker was started again"
    );
}

/// Through the host: the previous worker is ended and its end observed
/// before the core switches. When the end is not observed (a failed wait),
/// nothing is switched: the conversation stays where it was, stopped by
/// its human, the uncertain original named to be sent again is not sent
/// again, and no worker of a new session starts. Once that end is observed
/// later, the switch goes.
#[test]
fn the_host_switches_only_once_the_previous_worker_is_seen_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let lost = Capabilities {
        resume: false,
        ..caps()
    };
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), lost);
    let first = s.conversation("c1", "alpha");
    let unknown = s.say("c1", "exposed, then the worker was lost");
    let _ = s.start(&first);
    s.exit(&first);
    s.boot(&first);
    // A later turn ends well: nothing of a lost one is left to run.
    s.say("c1", "later");
    s.serve(&first, "answered");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.exit(&first);
    let unknown_phase = s.outcome_of(&unknown);
    assert!(
        ["uncertain", "reconciliation"].contains(&unknown_phase.as_str()),
        "{unknown_phase}"
    );
    let now = s.now + 10;
    drop(s);
    let core = Core::open(Store::open(&path).unwrap(), config(), Timestamp(now)).unwrap();
    let mut host = Host::new(core, Box::new(Sleeper), Box::new(SystemClock));
    host.apply();
    let at = |host: &Host| {
        let o = host.core.observe();
        let conv = &o.conversations[0];
        let phase = o
            .originals
            .iter()
            .find(|o| o.id == unknown)
            .map(|o| o.outcome.clone());
        (conv.revision, conv.session.clone(), phase)
    };
    let before = at(&host);
    assert_eq!(before.1.as_ref(), Some(&first));
    // Its end is not seen within the switch's wait.
    host.set_switch_end_wait(Duration::from_millis(300));
    host.inject_wait_failures(1_000);
    let refused = host.switch_harness(
        &c("c1"),
        HarnessName::new("beta"),
        operator(),
        "alpha's quota is exhausted".into(),
        daimon_core::model::Handoff::default(),
        vec![unknown.clone()],
    );
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("not observed")),
        "{refused:?}"
    );
    assert_eq!(at(&host), before, "switched beside a worker that may run");
    host.inject_wait_failures(0);
    // The kept worker is reaped and its end reported; the session goes on
    // where it was, with a new worker. Then the switch goes.
    let reaped = host
        .run_until(Duration::from_secs(10), |core| {
            core.check_switch(&c("c1"), &HarnessName::new("beta"), "r", &[])
                .is_ok()
        })
        .unwrap();
    assert!(reaped, "{:?}", host.trace);
    let second = host
        .switch_harness(
            &c("c1"),
            HarnessName::new("beta"),
            operator(),
            "alpha's quota is exhausted".into(),
            daimon_core::model::Handoff::default(),
            vec![unknown.clone()],
        )
        .unwrap();
    let (revision, session, phase) = at(&host);
    assert_eq!((revision, session), (2, Some(second)));
    // Queued for the new session, held while the conversation is stopped.
    assert_eq!(phase.as_deref(), Some("held"));
}
