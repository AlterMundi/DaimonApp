//! #1667, #1665: an accepted message always has an owner. A worker that never
//! gets a turn ready gives it back, what may have been cut is told wherever it
//! came from, and a session that does not open is tried again and announced.

mod common;

use std::process::Command;
use std::time::Duration;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, ContinuationDecision, Descriptor, IdentityCheck, ProbeResult,
    RecoveredTurn, Request, SteerAck,
};
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{HarnessName, OriginalId, RequestId, SessionId, SystemClock, TurnId};
use daimon_core::model::{
    DeliveryKind, EarlyStop, FenceReason, ResolveAction, SessionState, TurnResult,
};
use daimon_core::{CoreConfig, Store};

fn notices(s: &Sim) -> Vec<String> {
    let mut all = s.obs().deliveries;
    all.retain(|d| d.kind == DeliveryKind::Notice);
    all.into_iter().map(|d| d.text).collect()
}

fn up(s: &mut Sim, sid: &SessionId) -> (Option<String>, Vec<TurnId>) {
    let descriptor = Descriptor {
        contract: CONTRACT_VERSION,
        harness: "x".into(),
        version: "v1".into(),
        profile: "sim".into(),
        capabilities: caps(),
    };
    s.event(sid, AdapterEvent::Descriptor { descriptor });
    match s.take_request(sid, |r| matches!(r, Request::Open { .. })) {
        Some(Request::Open {
            native_session,
            recovering,
            ..
        }) => (native_session, recovering),
        _ => panic!("no open"),
    }
}

fn open_failed(s: &mut Sim, sid: &SessionId) {
    up(s, sid);
    let reason = "the account is closed".to_string();
    s.event(
        sid,
        AdapterEvent::OpenFailed {
            holder: None,
            gone: false,
            reason,
            ended: false,
            account: false,
            waits: false,
        },
    );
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

/// The worker the core ended is gone and another opened.
fn replaced(s: &mut Sim, sid: &SessionId) {
    assert!(ended(s, sid), "its worker was left alone with the turn");
    s.boot(sid);
}

/// A notice asks nobody to settle anything.
fn nothing_to_resolve(told: &[String], original: &OriginalId) {
    for text in told {
        assert!(!text.contains("esolve"), "{text}");
        assert!(!text.contains(original.as_str()), "{text}");
        assert!(text.contains("the conversation goes on"), "{text}");
    }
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
    assert!(told[0].contains("no person wrote"), "{told:?}");
    nothing_to_resolve(&told, &original);
}

#[test]
fn what_nobody_could_be_told_is_told_at_the_first_message() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let (_, original) = cut(&mut s, &sid);
    assert!(notices(&s).is_empty());
    replaced(&mut s, &sid);
    s.say("c1", "Hello");
    s.say("c1", "Are you there?");
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("no person wrote"), "{told:?}");
    nothing_to_resolve(&told, &original);
}

/// The review's sequence: the person writes while the session does not open.
#[test]
fn what_nobody_could_be_told_is_told_also_while_the_session_does_not_open() {
    // The item is uncertain before the person writes, or only once the worker
    // that was lost with it is replaced.
    for known in [true, false] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        if known {
            cut(&mut s, &sid);
            assert!(ended(&mut s, &sid));
        } else {
            s.module("c1", "Check the disk");
            s.start(&sid);
            s.exit(&sid);
        }
        open_failed(&mut s, &sid);
        let waiting = s.say("c1", "Hello");
        s.advance(10);
        assert!(ended(&mut s, &sid), "a message tries at once");
        s.boot(&sid);
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1, "sent again: {inputs:?}");
        s.complete(&sid, &turn, "Hi");
        assert_eq!(s.outcome_of(&waiting), "settled");
        let told = notices(&s);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("no person wrote"), "{told:?}");
    }
}

#[test]
fn a_goal_step_lost_before_anybody_wrote_is_told_at_the_first_message() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.module("c1", "Check the disk");
    s.serve(&sid, "Full");
    let turn = goal_step(&mut s, &sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    assert!(notices(&s).is_empty());
    replaced(&mut s, &sid);
    s.say("c1", "Hello");
    s.say("c1", "Are you there?");
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("goal"), "{told:?}");
}

/// The session goes on with its goal by itself.
fn goal_step(s: &mut Sim, sid: &SessionId) -> TurnId {
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "the report".into(), human())
        .unwrap();
    s.drain();
    let request = RequestId::new("r1");
    let goal_revision = goal.revision;
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request,
            goal_revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, .. },
        ..
    }) = s.take_request(sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("no continuation");
    };
    turn
}

#[test]
fn a_continuation_that_may_be_lost_is_told_and_the_conversation_goes_on() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    let turn = goal_step(&mut s, &sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("goal"), "{told:?}");
    let next = s.say("c1", "Are you there?");
    assert!(s.take_prepare(&sid).is_none(), "ran beside the native turn");
    replaced(&mut s, &sid);
    s.serve(&sid, "I am");
    assert_eq!(s.outcome_of(&next), "settled");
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
    assert_eq!(up(&mut s, &sid).0, Some(format!("native-{sid}")));
    opened(&mut s, &sid);
    s.serve(&sid, "I am");
    let told = notices(&s);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told[0].contains("/renew"), "no way out: {told:?}");
    assert!(told[1].contains("is open again"), "{told:?}");
    assert_eq!(s.outcome_of(&original), "settled");
    assert_eq!(s.outcome_of(&waiting), "settled");
    // It is over: the next worker that opens has nothing to say.
    s.exit(&sid);
    assert_eq!(up(&mut s, &sid).0, Some(format!("native-{sid}")));
    opened(&mut s, &sid);
    assert_eq!(notices(&s).len(), 2);
}

/// The worker that says it lost a turn may still run it: it is ended, and only
/// the next one serves. Nothing is sent again, nobody has to decide anything.
#[test]
fn what_may_be_lost_holds_only_until_a_new_worker_opened() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let lost = s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    nothing_to_resolve(&notices(&s), &lost);
    let next = s.say("c1", "Are you there?");
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "ran beside the native turn");
    assert!(
        ended(&mut s, &sid),
        "its worker was left alone with the turn"
    );
    // A worker that does not open serves nothing either.
    open_failed(&mut s, &sid);
    assert!(s.take_prepare(&sid).is_none());
    s.advance(600);
    assert!(ended(&mut s, &sid));
    s.boot(&sid);
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1, "sent again: {inputs:?}");
    assert_eq!(inputs[0].original, next);
    assert!(inputs[0].text.contains("was cut"), "{}", inputs[0].text);
    s.complete(&sid, &turn, "I am");
    assert_eq!(s.outcome_of(&next), "settled");
    assert_eq!(s.outcome_of(&lost), "uncertain");
    assert_eq!(notices(&s).len(), 1, "told again");
    // The turn after it needs no warning.
    s.say("c1", "Good");
    assert_eq!(s.start(&sid).1[0].text, "Good");
}

/// The worker died while its turn ran and the next one knows nothing of it.
#[test]
fn the_conversation_goes_on_after_its_worker_died_in_a_turn() {
    for module in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        let lost = if module {
            s.module("c1", "Check the disk")
        } else {
            s.say("c1", "Work")
        };
        s.start(&sid);
        s.exit(&sid);
        let next = s.say("c1", "Are you there?");
        assert!(s.take_prepare(&sid).is_none(), "served before it opened");
        s.ended.clear();
        s.boot(&sid);
        assert!(s.ended.is_empty(), "the new worker was ended too");
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1, "sent again: {inputs:?}");
        s.complete(&sid, &turn, "I am");
        assert_eq!(s.outcome_of(&next), "settled");
        assert_eq!(s.outcome_of(&lost), "uncertain");
        assert_eq!(notices(&s).len(), 1);
        nothing_to_resolve(&notices(&s), &lost);
    }
}

/// The core and its harness die together in a turn on a person's message: they
/// are told what is unfinished and what they can ask. The message is not given
/// again, and their goal goes on by itself, told of the cut, whether that turn
/// was a step of it or not.
#[test]
fn what_a_forced_end_left_unfinished_is_named_and_the_goal_goes_on() {
    for step in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "x");
        s.say("c1", "Hello");
        s.serve(&sid, "Hi");
        if step {
            goal_step(&mut s, &sid);
        } else {
            let t = s.t();
            let goal = "the report".to_string();
            s.core.set_goal(t, &c("c1"), goal, human()).unwrap();
            s.drain();
            s.say("c1", &format!("Paint\nthe hull{}", " well".repeat(60)));
            s.start(&sid);
        }
        let now = s.now;
        drop(s);
        let mut s = Sim::reopen(&path, config(), caps(), now);
        s.boot(&sid);
        s.advance(60_000);
        let told = notices(&s);
        assert_eq!(told.len(), 1, "{told:?}");
        let named = if step {
            "goal (\u{201c}the report\u{201d}) was cut"
        } else {
            "message (\u{201c}Paint the hull well"
        };
        assert!(told[0].contains(named), "{told:?}");
        let next = if step {
            "The goal goes on by itself"
        } else {
            "ask me to go on with it"
        };
        assert!(told[0].contains(next), "{told:?}");
        assert!(told[0].chars().count() < 600, "{told:?}");
        let (_, inputs) = s.take_prepare(&sid).expect("the goal goes on");
        let text = &inputs[0].text;
        assert!(text.contains("the report") && text.contains("was cut"));
        assert!(!text.contains("Paint"), "{text}");
    }
}

/// The answer to a steer crosses the end of its turn (J16 under load): the
/// worker is left to give it, and nothing is served or told meanwhile.
#[test]
fn a_steer_answered_after_the_end_of_its_turn_is_not_lost() {
    for declined in [true, false] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        s.say("c1", "Work");
        let (turn, _) = s.start(&sid);
        let steer = s.say("c1", "And this");
        let Some(Request::Steer { input, .. }) =
            s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
        else {
            panic!("not steered");
        };
        s.complete(&sid, &turn, "Done");
        let next = s.say("c1", "Are you there?");
        assert!(s.take_prepare(&sid).is_none(), "it may still run");
        s.advance(300);
        assert!(s.ended.is_empty() && notices(&s).is_empty());
        let ack = if declined {
            SteerAck::Declined
        } else {
            SteerAck::Incorporated
        };
        s.event(
            &sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack,
                unread: false,
            },
        );
        while s.outcome_of(&next) != "settled" {
            s.serve(&sid, "Yes");
        }
        assert_eq!(s.outcome_of(&steer), "settled", "declined: {declined}");
        s.advance(60_000);
        assert!(s.ended.is_empty() && notices(&s).is_empty());
    }
}

/// Its worker ends, the wait is over, or the core restarts meanwhile.
#[test]
fn a_steer_whose_answer_never_comes_is_told_once() {
    for how in ["exit", "wait", "restart"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "x");
        s.say("c1", "Work");
        let (turn, _) = s.start(&sid);
        let steer = s.say("c1", "And this");
        s.complete(&sid, &turn, "Done");
        assert_eq!(s.outcome_of(&steer), "in_flight");
        assert!(notices(&s).is_empty(), "told before it is known");
        match how {
            "exit" => s.exit(&sid),
            "wait" => {
                s.advance(1_100);
                assert!(ended(&mut s, &sid));
            }
            _ => {
                let now = s.now;
                drop(s);
                s = Sim::reopen(&path, config(), caps(), now);
            }
        }
        assert!(notices(&s).is_empty(), "the next worker was not asked");
        s.boot(&sid);
        s.advance(60_000);
        let told = notices(&s);
        assert_eq!(told.len(), 1, "{how}");
        assert!(told[0].ends_with("send it again.\n\nAnd this"), "{told:?}");
        assert_eq!(s.outcome_of(&steer), "uncertain");
    }
}

/// The person can send it again as it was, whatever its length.
#[test]
fn a_long_steer_is_told_whole() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    let text = "word ".repeat(1_500);
    s.say("c1", &text);
    s.complete(&sid, &turn, "Done");
    s.exit(&sid);
    s.boot(&sid);
    let told = notices(&s);
    assert!(told.len() > 1 && told.iter().all(|t| t.chars().count() <= 4_096));
    let words = |t: &str| t.matches("word").count();
    assert_eq!(told.iter().map(|t| words(t)).sum::<usize>(), 1_500);
}

/// The next worker knows what the last one could not say any more.
#[test]
fn the_next_worker_may_answer_for_a_steer_of_a_turn_that_is_over() {
    for ack in [SteerAck::Declined, SteerAck::Incorporated] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        s.say("c1", "Work");
        let (turn, _) = s.start(&sid);
        let steer = s.say("c1", "And this");
        let sent = s.obs().originals.into_iter().find(|o| o.id == steer);
        let attempt = sent.unwrap().attempts[0].id.clone();
        s.complete(&sid, &turn, "Done");
        s.exit(&sid);
        let (_, recovering) = up(&mut s, &sid);
        assert_eq!(recovering, std::slice::from_ref(&turn), "not asked for");
        s.event(
            &sid,
            AdapterEvent::Opened {
                native_session: format!("native-{sid}"),
                identity: IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                recovered: vec![RecoveredTurn {
                    turn,
                    attempts: vec![(attempt, ack)],
                    outcome: None,
                    stopped_early: None,
                    given: None,
                }],
            },
        );
        if ack == SteerAck::Declined {
            s.serve(&sid, "Yes");
        }
        assert_eq!(s.outcome_of(&steer), "settled", "{ack:?}");
        assert!(notices(&s).is_empty());
    }
}

/// What the worker died without reading was never given to its harness (J2 on
/// the production entry, under load): it is served, and only the rest is told.
#[test]
fn what_a_dying_worker_never_read_waits_again() {
    for prompt_given in [true, false] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        let work = s.say("c1", "Work");
        let (turn, inputs) = s.take_prepare(&sid).unwrap();
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        let after = s.say("c1", "And this");
        s.exit(&sid);
        up(&mut s, &sid);
        let given = prompt_given.then(|| inputs[0].attempt.clone());
        s.event(
            &sid,
            AdapterEvent::Opened {
                native_session: format!("native-{sid}"),
                identity: IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                recovered: vec![RecoveredTurn {
                    turn,
                    attempts: Vec::new(),
                    outcome: None,
                    stopped_early: None,
                    given: Some(given.into_iter().collect()),
                }],
            },
        );
        while s.outcome_of(&after) != "settled" {
            s.serve(&sid, "Yes");
        }
        let expected = if prompt_given { "uncertain" } else { "settled" };
        assert_eq!(s.outcome_of(&work), expected);
        assert_eq!(notices(&s).len(), usize::from(prompt_given));
    }
}

/// Review of #1710, round 5: neither an older notice about a message nor the
/// end of its turn, whatever it was, says what became of a steer.
#[test]
fn only_the_next_worker_says_what_became_of_a_steer() {
    for busy in [true, false] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        let (steer, turn);
        if busy {
            steer = s.say("c1", "And this");
            let (refused, _) = s.take_prepare(&sid).unwrap();
            let reason = daimon_core::model::RefusalReason::Busy;
            let result = TurnResult::RefusedBeforeWork {
                reason,
                reset: None,
            };
            s.outcome(&sid, &refused, result);
            s.say("c1", "Work");
            turn = s.start(&sid).0;
            s.advance(600);
            s.complete(&sid, &turn, "Done");
        } else {
            s.say("c1", "Work");
            turn = s.start(&sid).0;
            steer = s.say("c1", "And this");
            s.outcome(&sid, &turn, TurnResult::Uncertain);
        }
        assert_eq!(notices(&s).len(), 1);
        s.exit(&sid);
        let (_, recovering) = up(&mut s, &sid);
        assert_eq!(recovering, std::slice::from_ref(&turn), "busy: {busy}");
        s.event(
            &sid,
            AdapterEvent::Opened {
                native_session: format!("native-{sid}"),
                identity: IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                recovered: vec![RecoveredTurn {
                    turn,
                    attempts: Vec::new(),
                    outcome: None,
                    stopped_early: None,
                    given: Some(Vec::new()),
                }],
            },
        );
        s.serve(&sid, "Yes");
        assert_eq!(s.outcome_of(&steer), "settled", "busy: {busy}");
        assert_eq!(notices(&s).len(), 1);
    }
}

/// A steer nobody acknowledged may run as a native turn of its own.
#[test]
fn a_lost_steer_holds_only_until_a_new_worker_opened() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    let steer = s.say("c1", "And this");
    s.complete(&sid, &turn, "Done");
    let next = s.say("c1", "Are you there?");
    s.advance(1_100);
    assert!(s.take_prepare(&sid).is_none(), "ran beside the native turn");
    replaced(&mut s, &sid);
    s.serve(&sid, "I am");
    assert_eq!(s.outcome_of(&next), "settled");
    assert_eq!(s.outcome_of(&steer), "uncertain");
}

/// A worker that is being ended takes nothing more.
#[test]
fn nothing_is_handed_to_a_worker_that_is_being_ended() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let lost = s.say("c1", "Work");
    s.start(&sid);
    s.advance(11_000);
    s.advance(1_100);
    assert_eq!(s.ended, std::slice::from_ref(&sid));
    let next = s.say("c1", "Are you there?");
    assert_eq!(s.outcome_of(&next), "queued");
    replaced(&mut s, &sid);
    s.serve(&sid, "I am");
    assert_eq!(s.outcome_of(&next), "settled");
    assert_eq!(s.outcome_of(&lost), "uncertain");
}

/// A session an earlier version left waiting for somebody's decision.
#[test]
fn a_stored_hold_ends_at_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "x");
    let lost = s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    let waiting = s.say("c1", "Are you there?");
    let now = s.now + 10;
    drop(s);
    let db = rusqlite::Connection::open(&path).unwrap();
    let read = "SELECT body FROM docs WHERE kind = 'session'";
    let body: String = db.query_row(read, [], |r| r.get(0)).unwrap();
    let mut body: serde_json::Value = serde_json::from_str(&body).unwrap();
    body["state"] = serde_json::to_value(SessionState::Fenced {
        reason: FenceReason::Uncertain { original: lost },
    })
    .unwrap();
    let wrote = db.execute(
        "UPDATE docs SET body = ?1 WHERE kind = 'session'",
        [body.to_string()],
    );
    assert_eq!(wrote, Ok(1));
    drop(db);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    let state = |s: &Sim| s.obs().conversations[0].session_state.clone();
    assert!(state(&s).starts_with("fenced:Uncertain"), "{}", state(&s));
    s.boot(&sid);
    s.serve(&sid, "I am");
    assert_eq!(s.outcome_of(&waiting), "settled");
}

#[test]
fn a_person_may_still_send_a_lost_message_again() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    let lost = s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    let t = s.t();
    s.core.resolve(t, &lost, ResolveAction::SendAgain).unwrap();
    s.drain();
    assert!(s.take_prepare(&sid).is_none(), "ran beside the native turn");
    replaced(&mut s, &sid);
    s.serve(&sid, "Done");
    assert_eq!(s.outcome_of(&lost), "settled");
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
    assert_eq!(up(&mut s, &sid).0, Some(format!("native-{sid}")));
}

/// What a person typed in a console is sent again at every open, by its name in
/// the console's record: the conversation has it once.
#[test]
fn what_a_person_typed_in_the_session_is_kept_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let typed = |s: &mut Sim, id: &str| {
        s.event(
            &sid,
            AdapterEvent::ExternalOriginal {
                id: Some(id.into()),
                label: "console".into(),
                text: "the same words".into(),
            },
        );
        s.obs().originals.len()
    };
    assert_eq!(typed(&mut s, "row-1"), 1);
    assert_eq!(typed(&mut s, "row-1"), 1);
    assert_eq!(typed(&mut s, "row-2"), 2);
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    assert_eq!(typed(&mut s, "row-1"), 2);
}

/// What the worker's probe answers.
fn probed(s: &mut Sim, sid: &SessionId, healthy: bool, version: &str) {
    s.event(
        sid,
        AdapterEvent::Probed {
            result: ProbeResult {
                healthy,
                version: version.into(),
                identity: IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                quota: None,
                writer_yielded: None,
            },
        },
    );
}

fn probe_asked(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| matches!(r, Request::Probe))
        .is_some()
}

/// The 2026-12-20 deploy: a bridge that printed no version fenced the
/// session for its probe, and the probe failed. The core restarts with the
/// bridge repaired, at the version the session had: it is left as
/// fenced:NeedsProbe, with what was written queued.
fn left_needing_a_probe() -> (tempfile::TempDir, Sim, SessionId, OriginalId) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "x");
    s.say("c1", "Hello");
    s.serve(&sid, "Hi");
    s.exit(&sid);
    s.version = String::new();
    s.boot(&sid);
    assert!(probe_asked(&mut s, &sid), "no probe after a version change");
    probed(&mut s, &sid, false, "");
    let waiting = s.say("c1", "Are you there?");
    assert!(s.take_prepare(&sid).is_none(), "served before its probe");
    let now = s.now + 10;
    drop(s);
    let s = Sim::reopen(&path, config(), caps(), now);
    let state = s.obs().conversations[0].session_state.clone();
    assert_eq!(state, "fenced:NeedsProbe");
    assert_eq!(s.outcome_of(&waiting), "queued");
    (dir, s, sid, waiting)
}

#[test]
fn a_session_fenced_for_its_probe_is_probed_again_at_the_same_version() {
    let (_dir, mut s, sid, waiting) = left_needing_a_probe();
    assert_eq!(s.version, "v1");
    s.boot(&sid);
    assert!(
        probe_asked(&mut s, &sid),
        "a fenced:NeedsProbe session not probed"
    );
    probed(&mut s, &sid, true, "v1");
    assert!(s.take_open(&sid), "not opened after its probe passed");
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: Vec::new(),
        },
    );
    assert_eq!(s.obs().conversations[0].session_state, "open");
    s.serve(&sid, "I am");
    assert_eq!(s.outcome_of(&waiting), "settled");
}

#[test]
fn a_failed_probe_stays_fenced_is_told_and_is_tried_again() {
    let (_dir, mut s, sid, waiting) = left_needing_a_probe();
    // The failure before the restart was told when it happened.
    let before = notices(&s).len();
    assert_eq!(before, 1);
    s.boot(&sid);
    assert!(probe_asked(&mut s, &sid));
    probed(&mut s, &sid, false, "v1");
    // Fenced. Its human was told before the restart, and is told no more.
    let state = |s: &Sim| s.obs().conversations[0].session_state.clone();
    assert_eq!(state(&s), "fenced:NeedsProbe");
    let told = notices(&s);
    assert_eq!(told.len(), before, "{told:?}");
    assert!(told[0].contains("does not open"), "{told:?}");
    assert!(told[0].contains("probe is unhealthy"), "{told:?}");
    assert!(s.take_prepare(&sid).is_none(), "served while fenced");
    // Tried again after a wait, with a new worker.
    s.ended.clear();
    s.started.clear();
    s.advance(400);
    assert!(s.ended.is_empty(), "tried again before its wait");
    s.advance(200);
    assert_eq!(s.ended, vec![sid.clone()], "not tried again");
    s.exit(&sid);
    assert_eq!(s.started.len(), 1, "no new worker");
    s.boot(&sid);
    assert!(probe_asked(&mut s, &sid), "the new worker was not probed");
    // It fails again: told no more, and the wait grows.
    probed(&mut s, &sid, false, "v1");
    assert_eq!(state(&s), "fenced:NeedsProbe");
    assert_eq!(notices(&s).len(), before, "told again");
    s.ended.clear();
    s.advance(600);
    assert!(s.ended.is_empty(), "the wait did not grow");
    // Its human writes: tried again at once.
    let more = s.say("c1", "Hello?");
    s.advance(10);
    assert_eq!(
        s.ended,
        vec![sid.clone()],
        "not tried again when written to"
    );
    s.exit(&sid);
    s.boot(&sid);
    assert!(probe_asked(&mut s, &sid));
    probed(&mut s, &sid, true, "v1");
    assert!(s.take_open(&sid), "not opened after its probe passed");
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: Vec::new(),
        },
    );
    s.serve(&sid, "Here");
    let told = notices(&s);
    assert_eq!(told.len(), before + 1, "{told:?}");
    assert!(told[before].contains("is open again"), "{told:?}");
    assert_eq!(s.outcome_of(&waiting), "settled");
    assert_eq!(s.outcome_of(&more), "settled");
}
