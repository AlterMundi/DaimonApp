//! #1870 review, round 1: a harness switch never runs beside the previous
//! session's worker, and never strands an active goal's continuation.
//! The switch, the queue it carries and the return are in `invariants.rs`
//! (`harness_switch_*`).

mod common;
use std::process::Command;
use std::time::Duration;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::Capabilities;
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

/// An active goal is not switched: the switch does not carry its next
/// continuation yet, so it is paused first. Paused, it moves and stays
/// paused on the new session.
#[test]
fn a_harness_switch_is_refused_while_the_goal_is_active() {
    let mut s = Sim::new();
    let first = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&first, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "keep going".into(), human())
        .unwrap();
    s.drain();
    s.exit(&first);
    let refused = switch(&mut s, "beta", Vec::new());
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("goal is active")),
        "{refused:?}"
    );
    assert_eq!(place(&s), (1, Some(first.clone())));
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    let second = switch(&mut s, "beta", Vec::new()).unwrap();
    let o = s.obs();
    assert_eq!(o.goals[0].session, second);
    assert_eq!(o.goals[0].status, GoalStatus::Paused);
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
    host.inject_wait_failures(1);
    let refused = host.switch_harness(
        &c("c1"),
        HarnessName::new("beta"),
        operator(),
        "alpha's quota is exhausted".into(),
        None,
        vec![unknown.clone()],
    );
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("not observed")),
        "{refused:?}"
    );
    assert_eq!(at(&host), before, "switched beside a worker that may run");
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
            None,
            vec![unknown.clone()],
        )
        .unwrap();
    let (revision, session, phase) = at(&host);
    assert_eq!((revision, session), (2, Some(second)));
    // Queued for the new session, held while the conversation is stopped.
    assert_eq!(phase.as_deref(), Some("held"));
}
