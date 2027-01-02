//! The one session-change path a renewal and a harness switch share
//! (review of #1872, conditions 3 and 4):
//!
//! - an active goal is carried across: it moves, active, to the new session
//!   at a new revision, with what binds it at its revision (a wake no turn
//!   took, a brake), and its next continuation is the new session's, after
//!   what is queued and under the same check as any continuation;
//! - the new session opens, and anything is offered or sent again, only once
//!   the previous session's worker is seen to end; when its end cannot be
//!   confirmed nothing changes, and that worker stays accounted for.
//!
//! The switch's own cases are in `harness_switch.rs`.

mod common;
use std::process::Command;
use std::time::Duration;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ContinuationRefusal, ControllerOp,
    ControllerReply, Request, WaitCondition, continuation_prompt,
};
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{HarnessName, RequestId, SessionId, SystemClock, Timestamp, TurnId};
use daimon_core::model::{
    Author, GoalStatus, Handoff, LeftOut, RefusalReason, ReturnAddress, TurnResult,
};
use daimon_core::{Core, CoreConfig, CoreError, Store};

fn operator() -> Author {
    Author::Module {
        name: "operator".into(),
    }
}

/// Renews the session through the core, as the host does once the
/// previous worker was seen to end.
fn renew(s: &mut Sim) -> Result<SessionId, CoreError> {
    let t = s.t();
    let r = s.core.renew_session(
        t,
        &c("c1"),
        operator(),
        "the thread is refused".into(),
        None,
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

/// A goal a human set, after one answered human message.
fn with_goal(config: CoreConfig, caps: Capabilities) -> (Sim, SessionId) {
    with_goal_in(config, caps, Store::memory().unwrap())
}

fn with_goal_in(config: CoreConfig, caps: Capabilities, store: Store) -> (Sim, SessionId) {
    let mut s = Sim::with(config, store, caps);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    (s, sid)
}

fn plain() -> Capabilities {
    Capabilities {
        native_goal: None,
        ..caps()
    }
}

fn continuation(s: &Sim, turn: &TurnId) -> bool {
    s.obs()
        .turns
        .iter()
        .any(|t| &t.id == turn && t.continuation)
}

/// The harness asks to continue the current goal: the turn, or the refusal.
fn ask(s: &mut Sim, sid: &SessionId) -> Result<TurnId, ContinuationRefusal> {
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation { decision, .. }) => match decision {
            ContinuationDecision::Continue { turn, .. } => Ok(turn),
            ContinuationDecision::Refuse { reason } => Err(reason),
        },
        other => panic!("no decision: {other:?}"),
    }
}

// ---- 3: the goal is carried across ---------------------------------------

/// An active goal moves, active, with its next continuation: the previous
/// worker's stop hook went with it, so the core takes the goal up once the
/// new session is idle, once, and nothing more goes to the archived one.
#[test]
fn a_renewal_carries_an_active_goal_and_its_next_continuation() {
    let (mut s, old) = with_goal(config(), caps());
    let before = s.obs().goals[0].revision;
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    assert_eq!(place(&s), (2, Some(new.clone())));
    let g = &s.obs().goals[0];
    assert_eq!(
        (&g.session, g.status, g.revision),
        (&new, GoalStatus::Active, before + 1)
    );
    s.boot(&new);
    let (turn, inputs) = s.take_prepare(&new).expect("the goal goes on");
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].text, continuation_prompt("ship it"));
    assert!(continuation(&s, &turn));
    // Once: no second continuation beside it, none for the archived session.
    assert!(s.take_prepare(&new).is_none());
    assert!(s.take_prepare(&old).is_none());
}

/// What was queued goes first: the human's message is the new session's
/// first turn, and no continuation runs beside it.
#[test]
fn a_renewal_serves_queued_input_before_the_goal() {
    let (mut s, old) = with_goal(config(), caps());
    s.exit(&old);
    let asked = s.say("c1", "a question meanwhile");
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    let (turn, inputs) = s.start(&new);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        [&asked]
    );
    assert!(!continuation(&s, &turn));
    assert!(s.take_prepare(&new).is_none(), "a continuation beside it");
}

/// A wake no turn took yet (the core's own continuation for it was refused
/// before work) is still owed after the renewal, at the goal's new
/// revision: it is carried by the new session's next turn, on a harness
/// without a native goal too. Before, the new revision voided it and the
/// goal stalled.
#[test]
fn a_renewal_carries_a_wake_no_turn_took() {
    let cfg = CoreConfig {
        wait_backoff_ms: 60_000,
        wait_backoff_max_ms: 8 * 60_000,
        ..config()
    };
    let (mut s, old) = with_goal(cfg, plain());
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(
            t,
            &token,
            ControllerOp::GoalWait {
                reason: "CI of the PR runs".into(),
                on: WaitCondition::Time { after_ms: 5_000 },
                deadline_ms: None,
                every_ms: None,
            },
        )
        .unwrap();
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.drain();
    s.advance(6_000);
    let (turn, _) = s.take_prepare(&old).expect("the wake's turn");
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&old, |r| matches!(r, Request::Commit { .. }))
            .is_some()
    );
    s.outcome(
        &old,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    assert!(s.obs().goals[0].woken.is_some(), "not taken");
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    s.advance(10 * 60 * 1000);
    assert!(s.obs().goals[0].woken.is_some(), "the wake was voided");
    let (turn, inputs) = s.take_prepare(&new).expect("the wake is carried across");
    assert!(
        inputs[0].text.contains("its time came"),
        "{}",
        inputs[0].text
    );
    assert!(continuation(&s, &turn));
}

/// What stops a goal stays as it was: a paused goal moves paused and is
/// not taken up, and a goal the loop brake stopped is not continued again
/// by a renewal (its human is told once).
#[test]
fn a_renewal_keeps_a_pause_and_a_brake() {
    let (mut s, old) = with_goal(config(), caps());
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    assert_eq!(s.obs().goals[0].status, GoalStatus::Paused);
    assert!(s.take_prepare(&new).is_none());

    let limited = CoreConfig {
        automatic_limit: 2,
        human_goal_limit: 2,
        ..config()
    };
    let (mut s, old) = with_goal(limited, caps());
    for i in 0..2 {
        let turn = ask(&mut s, &old).unwrap();
        s.complete(&old, &turn, &format!("step {i}"));
    }
    assert_eq!(ask(&mut s, &old), Err(ContinuationRefusal::Braked));
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    assert!(s.take_prepare(&new).is_none(), "continued past the brake");
    let paused = s
        .obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Paused: "))
        .count();
    assert_eq!(paused, 1, "told once");
}

/// What the refused session kept is offered to the new one at once, whenever
/// its next try was; a quota is the same harness's still, and waits on.
#[test]
fn a_renewal_sends_what_was_kept_at_once() {
    for (reason, at_once) in [
        (RefusalReason::Unavailable, true),
        (RefusalReason::Quota, false),
    ] {
        let mut cfg = config();
        cfg.retry_backoff_ms = 60 * 60 * 1000;
        let mut s = Sim::with(cfg, Store::memory().unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "start");
        s.serve(&sid, "started");
        let kept = s.say("c1", "work");
        let (turn, _) = s.take_prepare(&sid).unwrap();
        s.outcome(
            &sid,
            &turn,
            TurnResult::RefusedBeforeWork {
                reason,
                reset: None,
            },
        );
        assert_eq!(s.outcome_of(&kept), "retained_unsent");
        let told = format!("{:?}", s.obs()).contains("/renew opens a new session");
        assert_eq!(told, at_once, "the way out, where it is one");
        s.exit(&sid);
        let new = renew(&mut s).unwrap();
        s.boot(&new);
        if at_once {
            s.serve(&new, "done");
            assert_eq!(s.outcome_of(&kept), "settled");
        } else {
            assert!(s.take_prepare(&new).is_none());
            assert_eq!(s.outcome_of(&kept), "retained_unsent");
        }
    }
}

// ---- 3b: the human and a Stop the entry holds go first -------------------

fn gated() -> CoreConfig {
    CoreConfig {
        ingress_gate: true,
        ..config()
    }
}

/// An entry with a journal may hold what the core has not seen (a human's
/// voice still being written down, a Stop): the carried goal is not
/// continued, by the core or by the new worker's hook, until the entry
/// accounts for its journal. Then it goes on, once (review of #1877).
#[test]
fn a_carried_goal_waits_for_the_entry_to_account_for_its_journal() {
    let (mut s, old) = with_goal(gated(), caps());
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    assert!(s.core.ingress_owed(&c("c1")));
    assert!(s.take_prepare(&new).is_none(), "continued past the journal");
    assert_eq!(ask(&mut s, &new), Err(ContinuationRefusal::Held));
    let t = s.t();
    s.core.ingress_accounted(t, &c("c1")).unwrap();
    s.drain();
    assert!(!s.core.ingress_owed(&c("c1")));
    let (turn, inputs) = s.take_prepare(&new).expect("the goal goes on");
    assert_eq!(inputs[0].text, continuation_prompt("ship it"));
    assert!(continuation(&s, &turn));
    assert!(s.take_prepare(&new).is_none());
}

/// The human's message the entry applies before it accounts for its
/// journal (a voice written down after the new session opened) is the new
/// session's first work: no continuation runs ahead of it or beside it.
#[test]
fn the_humans_message_held_by_the_entry_goes_before_the_carried_goal() {
    let (mut s, old) = with_goal(gated(), caps());
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    assert!(s.take_prepare(&new).is_none());
    let heard = s.say("c1", "what I said while it changed");
    let (turn, inputs) = s.start(&new);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        [&heard]
    );
    assert!(!continuation(&s, &turn));
    assert!(s.take_prepare(&new).is_none(), "a continuation beside it");
    s.complete(&new, &turn, "answered");
    assert!(
        s.take_prepare(&new).is_none(),
        "continued before the account"
    );
    assert!(
        s.obs()
            .turns
            .iter()
            .all(|t| !(t.continuation && t.session == new))
    );
}

/// A Stop the entry applies before it accounts for its journal (one that
/// arrived while the previous worker was being ended) wins: no continuation
/// is ever committed for the carried goal, which stays paused, also after
/// the account.
#[test]
fn a_stop_held_by_the_entry_leaves_the_carried_goal_paused() {
    let (mut s, old) = with_goal(gated(), caps());
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let t = s.t();
    s.core.ingress_accounted(t, &c("c1")).unwrap();
    s.drain();
    s.advance(60_000);
    assert!(s.take_prepare(&new).is_none(), "continued through the Stop");
    assert_eq!(s.obs().goals[0].status, GoalStatus::Paused);
    assert!(s.obs().turns.iter().all(|t| !t.continuation));
}

/// A gated core on a file, with its goal carried to a renewed session that
/// opened, and then restarted before the entry accounted for its journal:
/// the replacement's worker for the new session has opened.
fn restarted_before_the_account(path: &std::path::Path) -> (Sim, SessionId) {
    let (mut s, old) = with_goal_in(gated(), caps(), Store::open(path).unwrap());
    s.exit(&old);
    let new = renew(&mut s).unwrap();
    s.boot(&new);
    assert!(s.take_prepare(&new).is_none());
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, gated(), caps(), now);
    s.boot(&new);
    (s, new)
}

/// The hold is not stored: a restart rebuilds it for every active goal it
/// recovers, since the entry replays its journal beside the recovered
/// workers. Before the account nothing continues (no Prepare, the hook is
/// Held); after it the goal goes on, once (review r2 of #1877).
#[test]
fn a_restart_before_the_account_keeps_the_goal_held() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, new) = restarted_before_the_account(&path);
    assert!(s.core.ingress_owed(&c("c1")));
    assert!(s.take_prepare(&new).is_none(), "continued past the journal");
    assert_eq!(ask(&mut s, &new), Err(ContinuationRefusal::Held));
    s.advance(60_000);
    assert!(s.take_prepare(&new).is_none(), "continued past the journal");
    let t = s.t();
    s.core.ingress_accounted(t, &c("c1")).unwrap();
    s.drain();
    let (turn, inputs) = s.take_prepare(&new).expect("the goal goes on");
    assert_eq!(inputs[0].text, continuation_prompt("ship it"));
    assert!(continuation(&s, &turn));
    assert!(s.take_prepare(&new).is_none());
}

/// After the restart the human's message the entry replays is the first
/// work, and nothing continues beside it or after it before the account.
#[test]
fn after_a_restart_the_humans_message_goes_before_the_goal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, new) = restarted_before_the_account(&path);
    let heard = s.say("c1", "what I said before the restart");
    let (turn, inputs) = s.start(&new);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        [&heard]
    );
    assert!(!continuation(&s, &turn));
    s.complete(&new, &turn, "answered");
    assert!(
        s.take_prepare(&new).is_none(),
        "continued before the account"
    );
    assert!(s.obs().turns.iter().all(|t| !t.continuation));
}

/// After the restart a Stop the entry replays wins: the goal stays paused
/// and no continuation is ever committed, also after the account.
#[test]
fn after_a_restart_a_stop_leaves_the_goal_paused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, new) = restarted_before_the_account(&path);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let t = s.t();
    s.core.ingress_accounted(t, &c("c1")).unwrap();
    s.drain();
    s.advance(60_000);
    assert!(s.take_prepare(&new).is_none(), "continued through the Stop");
    assert_eq!(s.obs().goals[0].status, GoalStatus::Paused);
    assert!(s.obs().turns.iter().all(|t| !t.continuation));
}

/// Without the gate (no journal) a restart resumes the goal as before.
#[test]
fn without_the_gate_a_restart_resumes_the_goal_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal_in(config(), caps(), Store::open(&path).unwrap());
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    assert!(!s.core.ingress_owed(&c("c1")));
    let (turn, _) = s.take_prepare(&sid).expect("resumed");
    assert!(continuation(&s, &turn));
}

// ---- 4: the previous worker ends first -----------------------------------

/// A renewal never opens the new session beside the previous worker: it
/// is refused while the core knows that worker (it runs), and while a turn
/// a lost worker left may still run in the harness (after a restart,
/// before any new worker said all it started ended). A refused renewal
/// changes nothing: no end, no start, nothing sent again.
#[test]
fn a_renewal_waits_for_the_previous_worker_to_end() {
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
    let (ended, started) = (s.ended.len(), s.started.len());
    let refused = renew(&mut s);
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("seen to end")),
        "{refused:?}"
    );
    assert_eq!((s.ended.len(), s.started.len()), (ended, started));
    assert_eq!(place(&s), (1, Some(first.clone())));

    let unknown = s.say("c1", "exposed, then the worker was lost");
    let _ = s.start(&first);
    s.exit(&first);
    assert_eq!(s.outcome_of(&unknown), "uncertain");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), lost, now);
    let refused = renew(&mut s);
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("lost")),
        "{refused:?}"
    );
    assert_eq!(place(&s), (1, Some(first.clone())));
    assert!(!s.ended.contains(&first));

    // A new worker opens (all the earlier one ran has ended) and is seen to
    // end: the renewal goes, and what is of unknown outcome is not sent
    // again by it.
    s.boot(&first);
    s.exit(&first);
    let second = renew(&mut s).unwrap();
    assert_eq!(place(&s), (2, Some(second)));
    let phase = s.outcome_of(&unknown);
    assert!(
        ["uncertain", "reconciliation"].contains(&phase.as_str()),
        "{phase}"
    );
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

/// Through the host, as every entry renews: the previous worker is ended
/// and its end observed before the core renews. When that end is not
/// observed (a failed wait) nothing is renewed, and the worker stays
/// accounted for (the core refuses a session change until it ended); once
/// it is reaped and its end reported, the renewal goes.
#[test]
fn the_host_renews_only_once_the_previous_worker_is_seen_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let first = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&first, "answered");
    let now = s.now + 10;
    drop(s);
    let core = Core::open(Store::open(&path).unwrap(), config(), Timestamp(now)).unwrap();
    let mut host = Host::new(core, Box::new(Sleeper), Box::new(SystemClock));
    host.apply();
    let at = |host: &Host| {
        let o = host.core.observe();
        (
            o.conversations[0].revision,
            o.conversations[0].session.clone(),
        )
    };
    assert_eq!(at(&host), (1, Some(first.clone())));
    // Its end is not seen within the session change's wait.
    host.set_switch_end_wait(Duration::from_millis(300));
    host.inject_wait_failures(1_000);
    let refused = host.renew_session(
        &c("c1"),
        operator(),
        "refused thread".into(),
        Handoff::default(),
    );
    assert!(
        matches!(&refused, Err(CoreError::Rejected(why)) if why.contains("not observed")),
        "{refused:?}"
    );
    assert_eq!(at(&host), (1, Some(first.clone())), "renewed beside it");
    let accounted = host.core.check_renew(&c("c1"), "refused thread");
    assert!(
        matches!(&accounted, Err(CoreError::Rejected(why)) if why.contains("told to end")),
        "{accounted:?}"
    );
    host.inject_wait_failures(0);
    let reaped = host
        .run_until(Duration::from_secs(10), |core| {
            core.check_renew(&c("c1"), "r").is_ok()
        })
        .unwrap();
    assert!(reaped, "{:?}", host.trace);
    let second = host
        .renew_session(
            &c("c1"),
            operator(),
            "refused thread".into(),
            Handoff::default(),
        )
        .unwrap();
    assert_eq!(at(&host), (2, Some(second)));
}

/// A renewal that the core would refuse for where its reply goes ends no
/// worker: this release takes nothing for a client it does not name.
#[test]
fn a_renewal_told_to_another_client_leaves_the_worker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let first = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&first, "answered");
    let now = s.now + 10;
    drop(s);
    let core = Core::open(Store::open(&path).unwrap(), config(), Timestamp(now)).unwrap();
    let mut host = Host::new(core, Box::new(Sleeper), Box::new(SystemClock));
    host.apply();
    let reply = ReturnAddress {
        surface: serde_json::from_value("native-app".into()).unwrap(),
        conversation: "c1".into(),
        message: None,
    };
    let refused = host.renew_or_tell("k", &c("c1"), human(), "stuck", reply);
    assert!(
        matches!(refused, Err(CoreError::Rejected(_))),
        "{refused:?}"
    );
    assert!(!host.core.applied("k").unwrap());
    // Longer than a worker that ended waits for the next one.
    host.run_until(Duration::from_millis(400), |_| false)
        .unwrap();
    assert_eq!(host.starts.get(&first), Some(&1), "{:?}", host.trace);
    assert_eq!(host.core.observe().conversations[0].revision, 1);
}

/// What is not carried on is kept with the session change, or neither is: a
/// change that fails leaves the conversation as it was, to be asked again.
#[test]
fn what_is_left_out_is_kept_with_the_change_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let first = s.conversation("c1", "alpha");
    s.say("c1", "forbidden");
    s.serve(&first, "ok");
    s.exit(&first);
    let to = s.t();
    let stretch = LeftOut {
        from: Timestamp(0),
        to,
    };
    let handoff = || Handoff {
        seed: Some("go on".into()),
        left_out: vec![stretch],
    };
    // As it is in the store.
    let now = || {
        let read = rusqlite::Connection::open(&path).unwrap();
        let body: String = read
            .query_row(
                "SELECT body FROM docs WHERE kind = 'conversation'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let conv: daimon_core::model::Conversation = serde_json::from_str(&body).unwrap();
        (conv.session, conv.left_out)
    };
    let before = now();
    assert!(before.1.is_empty());
    for switch in [false, true] {
        s.core.inject_commit_failures(1);
        let t = s.t();
        let failed = if switch {
            let beta = HarnessName::new("beta");
            (s.core).switch_handing(t, &c("c1"), beta, operator(), "r".into(), handoff(), vec![])
        } else {
            (s.core).renew_handing(t, &c("c1"), operator(), "r".into(), handoff())
        };
        assert!(failed.is_err(), "{failed:?}");
        assert_eq!(now(), before);
    }
    let t = s.t();
    let second = (s.core)
        .renew_handing(t, &c("c1"), operator(), "r".into(), handoff())
        .unwrap();
    assert_eq!(now(), (Some(second), vec![stretch]));
}
