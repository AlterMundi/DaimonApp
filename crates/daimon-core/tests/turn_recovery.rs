//! #1667, #1665: an accepted message always has an owner. A worker that never
//! gets a turn ready gives it back, what may have been cut is told wherever it
//! came from, and a session that does not open is tried again and announced.

mod common;

use std::process::Command;
use std::time::Duration;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, ContinuationDecision, Descriptor, IdentityCheck, Request,
};
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{HarnessName, OriginalId, RequestId, SessionId, SystemClock, TurnId};
use daimon_core::model::{DeliveryKind, EarlyStop, TurnResult};
use daimon_core::{CoreConfig, Store};

fn notices(s: &Sim) -> Vec<String> {
    let mut all = s.obs().deliveries;
    all.retain(|d| d.kind == DeliveryKind::Notice);
    all.into_iter().map(|d| d.text).collect()
}

fn up(s: &mut Sim, sid: &SessionId) -> Option<String> {
    let descriptor = Descriptor {
        contract: CONTRACT_VERSION,
        harness: "x".into(),
        version: "v1".into(),
        profile: "sim".into(),
        capabilities: caps(),
    };
    s.event(sid, AdapterEvent::Descriptor { descriptor });
    match s.take_request(sid, |r| matches!(r, Request::Open { .. })) {
        Some(Request::Open { native_session, .. }) => native_session,
        _ => panic!("no open"),
    }
}

fn open_failed(s: &mut Sim, sid: &SessionId) {
    up(s, sid);
    let reason = "the account is closed".to_string();
    s.event(sid, AdapterEvent::OpenFailed { reason });
}

/// The core ended the session's worker, and hears that it did.
fn ended(s: &mut Sim, sid: &SessionId) -> bool {
    let asked = s.ended.iter().any(|e| e == sid);
    s.ended.clear();
    if asked {
        s.exit(sid);
    }
    asked
}

fn opened(s: &mut Sim, sid: &SessionId) {
    s.event(
        sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: Vec::new(),
        },
    );
}

fn cut(s: &mut Sim, sid: &SessionId) -> (TurnId, OriginalId) {
    let original = s.module("c1", "Check the disk");
    let (turn, _) = s.start(sid);
    s.outcome(sid, &turn, TurnResult::Uncertain);
    (turn, original)
}

#[test]
fn a_turn_that_is_never_ready_is_given_back_and_told() {
    let config = CoreConfig {
        prepare_deadline_ms: 5_000,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "x");
    let original = s.say("c1", "Work");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    s.advance(4_000);
    assert!(s.ended.is_empty(), "ended while it was still in time");
    s.advance(2_000);
    assert!(ended(&mut s, &sid), "a worker that hangs keeps the message");
    assert_eq!(s.outcome_of(&original), "retained_unsent");
    assert!(notices(&s)[0].starts_with("Not started (harness unavailable)"));
    // It is sent once more, to the next worker, and a late word of the first
    // turn commits nothing.
    s.boot(&sid);
    s.event(&sid, AdapterEvent::Prepared { turn });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none()
    );
    s.advance(600);
    s.serve(&sid, "Done");
    assert_eq!(s.outcome_of(&original), "settled");
}

#[test]
fn the_prepare_deadline_never_cuts_a_committed_turn() {
    let config = CoreConfig {
        prepare_deadline_ms: 2_000,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "x");
    let original = s.session_request("c1", "A long task");
    let (turn, _) = s.start(&sid);
    s.advance(8_000);
    assert!(s.ended.is_empty());
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Interrupt { .. }))
            .is_none()
    );
    s.complete(&sid, &turn, "Done");
    assert_eq!(s.outcome_of(&original), "settled");
}

#[test]
fn an_item_of_no_human_that_may_be_lost_is_told_at_home() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    let (_, original) = cut(&mut s, &sid);
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(&format!("Resolve {original}")), "{told:?}");
}

#[test]
fn what_nobody_could_be_told_is_told_at_the_first_message() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let (_, original) = cut(&mut s, &sid);
    assert!(notices(&s).is_empty());
    s.say("c1", "Hello");
    s.say("c1", "Are you there?");
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(&format!("Resolve {original}")), "{told:?}");
}

#[test]
fn a_continuation_that_may_be_lost_is_told() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "the report".into(), human())
        .unwrap();
    s.drain();
    let request = RequestId::new("r1");
    let goal_revision = goal.revision;
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request,
            goal_revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn },
        ..
    }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("no continuation");
    };
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("goal"), "{told:?}");
}

#[test]
fn a_session_that_does_not_open_is_tried_again_and_told_once() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let original = s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    s.exit(&sid);
    let waiting = s.say("c1", "Are you there?");
    open_failed(&mut s, &sid);
    assert!(notices(&s).is_empty(), "one failure is not told");
    s.advance(600);
    assert!(ended(&mut s, &sid), "nobody tries again");
    open_failed(&mut s, &sid);
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("the account is closed"), "{told:?}");
    // The wait doubles; a person's message ends it.
    s.advance(600);
    assert!(!ended(&mut s, &sid));
    s.advance(500);
    assert!(ended(&mut s, &sid));
    open_failed(&mut s, &sid);
    s.say("c1", "And now?");
    s.advance(10);
    assert!(ended(&mut s, &sid), "a new message tries at once");
    assert_eq!(up(&mut s, &sid), Some(format!("native-{sid}")));
    opened(&mut s, &sid);
    s.serve(&sid, "I am");
    assert_eq!(notices(&s).len(), 1, "told again");
    assert_eq!(s.outcome_of(&original), "settled");
    assert_eq!(s.outcome_of(&waiting), "settled");
}

#[test]
fn trying_again_does_not_lift_the_hold_of_what_may_be_lost() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let lost = s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    s.exit(&sid);
    open_failed(&mut s, &sid);
    let next = s.say("c1", "Are you there?");
    s.advance(10);
    assert!(ended(&mut s, &sid));
    up(&mut s, &sid);
    opened(&mut s, &sid);
    assert_eq!(s.outcome_of(&lost), "uncertain");
    assert_eq!(s.outcome_of(&next), "queued");
    assert!(s.take_prepare(&sid).is_none(), "went on past it");
}

#[test]
fn a_worker_that_ends_before_it_opens_counts_as_a_failure() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    s.started.clear();
    s.exit(&sid);
    s.exit(&sid);
    assert_eq!(s.started.len(), 2, "once may be chance");
    assert!(notices(&s).is_empty());
    s.exit(&sid);
    assert_eq!(s.started.len(), 2, "started again without a wait");
    assert_eq!(notices(&s).len(), 1);
    s.advance(1_100);
    assert_eq!(s.started.len(), 3);
}

/// An adapter that cannot even be started.
struct Missing;

impl Launcher for Missing {
    fn command(&self, _: &SessionId, _: &HarnessName) -> Option<Command> {
        Some(Command::new("/nonexistent/adapter"))
    }
}

#[test]
fn an_adapter_that_does_not_start_is_told() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    s.exit(&sid);
    let mut host = Host::new(s.core, Box::new(Missing), Box::new(SystemClock));
    let t = host.now();
    host.core.on_adapter_exit(t, &sid).unwrap();
    let told = host
        .run_until(Duration::from_secs(5), |core| {
            let all = core.observe().deliveries;
            all.iter().any(|d| d.text.contains("does not open"))
        })
        .unwrap();
    assert!(told, "{:?}", host.trace);
}

/// #1665: whatever a turn ended as, the conversation goes on in the native
/// session it had.
#[test]
fn a_turn_that_fails_never_hides_the_session_to_resume() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    let stopped = s.say("c1", "Loop");
    let (turn, _) = s.start(&sid);
    s.stop_early(
        &sid,
        &turn,
        Some("So far"),
        ("a hook stopped the loop", true),
    );
    assert_eq!(s.outcome_of(&stopped), "settled");
    assert_eq!(
        notices(&s),
        [EarlyStop {
            reason: "a hook stopped the loop".into(),
            can_continue: true,
            ..EarlyStop::default()
        }
        .notice(true)]
    );
    let failed = s.say("c1", "Fail");
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    assert_eq!(s.outcome_of(&failed), "uncertain");
    s.exit(&sid);
    assert_eq!(up(&mut s, &sid), Some(format!("native-{sid}")));
}
