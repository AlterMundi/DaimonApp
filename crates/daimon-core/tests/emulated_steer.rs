//! The emulated steer (contract 1.11): a harness that takes no message into a
//! running turn but can end one at rest (one over ACP, say). A person's
//! message that comes while a turn runs asks that turn, once, to end as soon
//! as nothing it started still runs; the message then runs in the next turn at
//! once, led by `DURING_TURN`. Nothing else asks; stops, holds and the loop
//! brake keep their meaning; a harness that steers still steers.

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ControllerOp, ControllerReply, DURING_TURN,
    RecoveredTurn, Request, during_turn,
};
use daimon_core::events::EventKind;
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{ConsultScope, HoldScope, InterruptCause, TurnResult, Visibility};

/// As the ACP adapter declares: no steer, a native interrupt, and a stop at
/// rest; a native goal, so the goal's loop can be followed too.
fn rest() -> Capabilities {
    Capabilities {
        steer: false,
        interrupt_at_rest: true,
        part_audiences: false,
        ..caps()
    }
}

/// No request to end a turn at rest.
const NONE: Vec<TurnId> = Vec::new();

fn sim(caps: Capabilities) -> Sim {
    Sim::with(config(), Store::memory().unwrap(), caps)
}

/// The requests to end a turn at rest that the session was sent, taken.
fn rests(s: &mut Sim, sid: &SessionId) -> Vec<TurnId> {
    let mut out = Vec::new();
    while let Some(Request::InterruptAtRest { turn }) =
        s.take_request(sid, |r| matches!(r, Request::InterruptAtRest { .. }))
    {
        out.push(turn);
    }
    out
}

fn interrupts(s: &mut Sim, sid: &SessionId) -> usize {
    let mut n = 0;
    while s
        .take_request(sid, |r| matches!(r, Request::Interrupt { .. }))
        .is_some()
    {
        n += 1;
    }
    n
}

fn stopped_at_rest(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.outcome(
        sid,
        turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
}

fn rest_events(s: &Sim) -> usize {
    let events = s.core.store().events_after(0, 100_000).unwrap();
    events
        .iter()
        .filter(|(_, e)| matches!(e.kind, EventKind::RestRequested { .. }))
        .count()
}

fn running(s: &mut Sim, sid: &SessionId, text: &str) -> TurnId {
    s.say("c1", text);
    s.start(sid).0
}

#[test]
fn a_message_during_a_turn_ends_it_at_rest_and_runs_next_once() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let first = s.say("c1", "build it");
    let (t1, _) = s.start(&sid);
    let second = s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    // Nothing is stopped by it: no interrupt, and the turn may still speak.
    assert_eq!(interrupts(&mut s, &sid), 0);
    let view = s.obs().turns.into_iter().find(|t| t.id == t1).unwrap();
    assert_eq!(view.state, "running");
    assert!(view.rest_requested);
    assert!(s.take_prepare(&sid).is_none(), "one turn at a time");
    s.event(
        &sid,
        AdapterEvent::Progress {
            turn: t1.clone(),
            text: "compiling".into(),
        },
    );
    assert_eq!(
        s.core.drafts(daimon_core::model::Surface::Telegram).len(),
        1,
        "the turn still shows its work"
    );
    // A third message asks nothing more: one request per turn.
    let third = s.say("c1", "and the tests");
    assert_eq!(rests(&mut s, &sid), NONE);
    assert_eq!(rest_events(&s), 1);
    stopped_at_rest(&mut s, &sid, &t1);
    assert_eq!(s.outcome_of(&first), "interrupted");
    // The next turn runs at once, with both, each led by the framing.
    let (t2, inputs) = s.start(&sid);
    let texts: Vec<_> = inputs.iter().map(|i| i.text.clone()).collect();
    assert_eq!(
        texts,
        vec![during_turn("and the docs?"), during_turn("and the tests")]
    );
    assert!(texts[0].starts_with(DURING_TURN));
    assert_eq!(
        DURING_TURN,
        "Este mensaje llegó durante un turno activo; el trabajo en curso no se interrumpió. Evaluálo y seguí según tus instrucciones previas y lo que te dice el mensaje."
    );
    assert_eq!(rests(&mut s, &sid), NONE);
    s.complete(&sid, &t2, "docs and tests next");
    assert_eq!(s.outcome_of(&second), "settled");
    assert_eq!(s.outcome_of(&third), "settled");
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none(), "nothing runs twice");
    // A later message to an idle conversation is not framed.
    s.say("c1", "thanks");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "thanks");
}

#[test]
fn a_turn_that_ends_by_itself_first_keeps_its_answer() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let first = s.say("c1", "build it");
    let (t1, _) = s.start(&sid);
    s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    // Never at rest before its end: it completes, and answers.
    s.complete(&sid, &t1, "built");
    assert_eq!(s.outcome_of(&first), "settled");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, during_turn("and the docs?"));
}

#[test]
fn only_a_persons_own_message_ends_a_turn() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let beta = s.conversation("c2", "agy");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "ask c2");
    let (t1, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(t1.clone()),
            op: ControllerOp::Consult {
                to: c("c2"),
                question: "and now?".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    let reply = s.take_request(&sid, |r| matches!(r, Request::Controller { .. }));
    assert!(
        matches!(
            reply,
            Some(Request::Controller {
                reply: ControllerReply::Ok { .. },
                ..
            })
        ),
        "{reply:?}"
    );
    // The return of the consultation comes while the turn runs: it waits.
    s.serve(&beta, "the build is red");
    // So do a module's event and another conversation's request.
    s.module("c1", "heartbeat");
    s.session_request("c1", "check the build");
    assert_eq!(rests(&mut s, &sid), NONE);
    assert_eq!(interrupts(&mut s, &sid), 0);
    s.complete(&sid, &t1, "asked");
    // What waited runs after the end, unframed.
    let (_, inputs) = s.start(&sid);
    assert!(inputs.iter().all(|i| !i.text.starts_with(DURING_TURN)));
}

#[test]
fn a_stopped_or_held_conversation_asks_nothing() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    // Held without an interrupt: the message waits for the end.
    let t1 = running(&mut s, &sid, "build it");
    let t = s.t();
    let hold = s
        .core
        .place_hold(
            t,
            &HoldScope::Conversation { id: c("c1") },
            "test".into(),
            "a check".into(),
            60_000,
            false,
        )
        .unwrap();
    s.drain();
    s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), NONE);
    let t = s.t();
    s.core.release_hold(t, &hold).unwrap();
    s.drain();
    // The hold is gone: the next message, or the pump, asks once.
    s.advance(10);
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    s.complete(&sid, &t1, "built");
    let (t2, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, during_turn("and the docs?"));
    s.complete(&sid, &t2, "docs");
    // Stopped: the interrupt is the human's, and nothing is framed after it.
    let t3 = running(&mut s, &sid, "long one");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(interrupts(&mut s, &sid), 1);
    s.say("c1", "while stopped");
    assert_eq!(rests(&mut s, &sid), NONE);
    stopped_at_rest(&mut s, &sid, &t3);
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "while stopped");
}

#[test]
fn a_stop_after_the_request_stops_at_once_and_frames_nothing() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let t1 = running(&mut s, &sid, "build it");
    s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(
        interrupts(&mut s, &sid),
        1,
        "the stop does not wait for rest"
    );
    stopped_at_rest(&mut s, &sid, &t1);
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    // The work was stopped: the message is not told otherwise.
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "and the docs?");
}

#[test]
fn the_deadline_still_bounds_a_turn_asked_to_rest() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let t1 = running(&mut s, &sid, "build it");
    s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    // Work keeps the deadline away; the core waits for rest, with no grace.
    for _ in 0..3 {
        s.advance(6_000);
        s.event(
            &sid,
            AdapterEvent::Work {
                turn: t1.clone(),
                spend: daimon_core::model::Spend::default(),
                tools: None,
            },
        );
    }
    assert_eq!(interrupts(&mut s, &sid), 0);
    assert_eq!(
        s.ended,
        Vec::<SessionId>::new(),
        "the worker is not ended for it"
    );
    // Silence past the deadline stops it as any turn.
    s.advance(11_000);
    assert_eq!(interrupts(&mut s, &sid), 1);
}

fn restart(s: Sim, path: &Path, sid: &SessionId, recovered: Vec<RecoveredTurn>) -> Sim {
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, config(), rest(), now);
    s.event(
        sid,
        AdapterEvent::Descriptor {
            descriptor: daimon_core::contract::Descriptor {
                contract: daimon_core::contract::CONTRACT_VERSION,
                harness: "agy".into(),
                version: "v1".into(),
                profile: "sim".into(),
                capabilities: rest(),
            },
        },
    );
    assert!(s.take_open(sid));
    s.event(
        sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: daimon_core::contract::IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered,
        },
    );
    s
}

#[test]
fn a_restart_mid_way_recovers_and_runs_the_message_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), rest());
    let sid = s.conversation("c1", "agy");
    let t1 = running(&mut s, &sid, "build it");
    let second = s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    // The core goes away before the turn ends; the worker stopped it at rest.
    let mut s = restart(
        s,
        &path,
        &sid,
        vec![RecoveredTurn {
            turn: t1.clone(),
            attempts: Vec::new(),
            outcome: Some(TurnResult::interrupted(InterruptCause::Requested)),
            stopped_early: None,
            given: None,
        }],
    );
    assert!(
        rests(&mut s, &sid).is_empty(),
        "asked once, before the restart"
    );
    let (t2, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].text, during_turn("and the docs?"));
    // The core goes away again before the next turn's end: it is not framed
    // or run twice.
    let mut s = restart(
        s,
        &path,
        &sid,
        vec![RecoveredTurn {
            turn: t2.clone(),
            attempts: Vec::new(),
            outcome: Some(TurnResult::completed(vec![
                daimon_core::model::ResultPart {
                    text: "docs".into(),
                    audience: None,
                },
            ])),
            stopped_early: None,
            given: None,
        }],
    );
    assert_eq!(s.outcome_of(&second), "settled");
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none());
    assert_eq!(rests(&mut s, &sid), NONE);
    assert_eq!(rest_events(&s), 1);
}

#[test]
fn a_turn_lost_with_its_worker_frames_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), rest());
    let sid = s.conversation("c1", "agy");
    let t1 = running(&mut s, &sid, "build it");
    s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    // The worker that opens after the restart knows nothing of the turn: it
    // may have been cut, so the message is not told that it was not.
    let mut s = restart(s, &path, &sid, Vec::new());
    let view = s.obs().turns.into_iter().find(|t| t.id == t1).unwrap();
    assert_eq!(view.result, Some(TurnResult::Uncertain));
    assert!(view.rest_requested);
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert!(
        inputs[0].text.starts_with("and the docs?"),
        "{:?}",
        inputs[0].text
    );
    assert_eq!(rests(&mut s, &sid), NONE);
}

#[test]
fn a_harness_that_steers_still_steers() {
    let mut s = sim(Capabilities {
        interrupt_at_rest: true,
        ..caps()
    });
    let sid = s.conversation("c1", "steering");
    let t1 = running(&mut s, &sid, "build it");
    s.say("c1", "and the docs?");
    let steer = s.take_request(&sid, |r| matches!(r, Request::Steer { .. }));
    assert!(
        matches!(steer, Some(Request::Steer { turn, input }) if turn == t1 && input.text == "and the docs?")
    );
    assert_eq!(rests(&mut s, &sid), NONE);
}

#[test]
fn a_harness_that_cannot_rest_queues_as_before() {
    let mut s = sim(Capabilities {
        interrupt_at_rest: false,
        ..rest()
    });
    let sid = s.conversation("c1", "agy");
    let t1 = running(&mut s, &sid, "build it");
    s.say("c1", "and the docs?");
    assert_eq!(rests(&mut s, &sid), NONE);
    assert_eq!(interrupts(&mut s, &sid), 0);
    s.complete(&sid, &t1, "built");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "and the docs?");
}

#[test]
fn the_goal_goes_on_after_the_message() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    // The goal's continuation runs; a person writes meanwhile.
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r1"),
            goal_revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn: step, .. },
        ..
    }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("the continuation is allowed");
    };
    s.say("c1", "shorter, please");
    assert_eq!(rests(&mut s, &sid), vec![step.clone()]);
    stopped_at_rest(&mut s, &sid, &step);
    // One turn, the person's: the core starts no resume beside it.
    let (t2, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].text, during_turn("shorter, please"));
    assert!(s.take_prepare(&sid).is_none());
    s.complete(&sid, &t2, "noted");
    // The goal is still active, and its loop goes on after the message.
    assert_eq!(
        s.obs().goals[0].status,
        daimon_core::model::GoalStatus::Active
    );
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r2"),
            goal_revision,
        },
    );
    assert!(matches!(
        s.take_request(&sid, |r| matches!(r, Request::Continuation { .. })),
        Some(Request::Continuation {
            decision: ContinuationDecision::Continue { .. },
            ..
        })
    ));
}

#[test]
fn a_message_left_for_its_own_turn_does_not_end_the_one_before() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let t1 = running(&mut s, &sid, "build it");
    // Two messages for two audiences come meanwhile: one ends the turn.
    s.say("c1", "for everyone");
    let private = s.say_as(
        "c1",
        "only for me",
        daimon_core::model::Surface::Web,
        daimon_core::model::InputKind::Text,
        human(),
        daimon_core::model::Audience::Human {
            id: daimon_core::ids::HumanId::new("100"),
        },
    );
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    stopped_at_rest(&mut s, &sid, &t1);
    // The next turn takes one audience; the other message waits for its own
    // turn, and does not end this one.
    let (t2, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(rests(&mut s, &sid), NONE);
    s.complete(&sid, &t2, "done");
    let (t3, inputs) = s.start(&sid);
    assert_eq!(inputs[0].original, private);
    assert_eq!(inputs[0].text, during_turn("only for me"));
    s.complete(&sid, &t3, "yours");
    assert_eq!(s.outcome_of(&private), "settled");
}

/// The turn `turn` of `sid` consults `to`, and the core takes it.
fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str) {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c(to),
                question: "and now?".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    let reply = s.take_request(sid, |r| matches!(r, Request::Controller { .. }));
    assert!(
        matches!(
            reply,
            Some(Request::Controller {
                reply: ControllerReply::Ok { .. },
                ..
            })
        ),
        "{reply:?}"
    );
}

/// c1 asked c2, and c1's turn is over: c1 waits for the return.
fn asked_c2(s: &mut Sim) -> (SessionId, SessionId, daimon_core::ids::OriginalId) {
    let sid = s.conversation("c1", "agy");
    let beta = s.conversation("c2", "agy");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    let asked = s.say("c1", "ask c2");
    let (t1, _) = s.start(&sid);
    consult(s, &sid, &t1, "c2");
    s.complete(&sid, &t1, "asked");
    (sid, beta, asked)
}

/// Review r2 of #1791: a turn that answers another conversation's
/// consultation is not ended for a correction of its own conversation; the
/// one who asked gets the answer.
#[test]
fn a_turn_that_answers_a_consultation_is_not_ended_for_a_correction() {
    let mut s = sim(rest());
    let (sid, beta, asked) = asked_c2(&mut s);
    let (t2, _) = s.start(&beta);
    s.say("c2", "by the way, use the new box");
    assert_eq!(
        rests(&mut s, &beta),
        NONE,
        "the consultation's answer was cut"
    );
    s.complete(&beta, &t2, "the build is red");
    // The return reaches c1, which answers its person.
    let (t3, inputs) = s.start(&sid);
    assert!(
        inputs.iter().any(|i| i.text.contains("the build is red")),
        "{inputs:?}"
    );
    s.complete(&sid, &t3, "it is red");
    assert_eq!(s.outcome_of(&asked), "settled");
    // The correction runs after the answer, unframed: nothing was ended.
    let (_, inputs) = s.start(&beta);
    assert_eq!(inputs[0].text, "by the way, use the new box");
}

/// Review r2 of #1791: a turn that integrates a consultation's return is not
/// ended for a correction; the original that waited for it is answered.
#[test]
fn a_turn_that_integrates_a_return_is_not_ended_for_a_correction() {
    let mut s = sim(rest());
    let (sid, beta, asked) = asked_c2(&mut s);
    s.serve(&beta, "the build is red");
    let (t3, inputs) = s.start(&sid);
    assert!(inputs.iter().any(|i| i.text.contains("the build is red")));
    s.say("c1", "and the docs?");
    assert_eq!(
        rests(&mut s, &sid),
        NONE,
        "the return's integration was cut"
    );
    assert_eq!(interrupts(&mut s, &sid), 0);
    s.complete(&sid, &t3, "it is red");
    assert_eq!(s.outcome_of(&asked), "settled");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "and the docs?");
}

/// Review r2 of #1791: a correction that comes before the harness took the
/// turn's prompt does not end it then, where a stop would cut it before any
/// work; it asks once the prompt is accepted.
#[test]
fn a_turn_is_asked_to_rest_only_once_its_prompt_is_accepted() {
    let mut s = sim(rest());
    let sid = s.conversation("c1", "agy");
    let first = s.say("c1", "build it");
    let (t1, inputs) = s.take_prepare(&sid).expect("a prepare");
    s.event(&sid, AdapterEvent::Prepared { turn: t1.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_some()
    );
    s.say("c1", "and the docs?");
    assert_eq!(
        rests(&mut s, &sid),
        NONE,
        "asked before the prompt was taken"
    );
    for i in &inputs {
        s.event(
            &sid,
            AdapterEvent::Accepted {
                turn: t1.clone(),
                attempt: i.attempt.clone(),
            },
        );
    }
    assert_eq!(rests(&mut s, &sid), vec![t1.clone()]);
    stopped_at_rest(&mut s, &sid, &t1);
    assert_eq!(s.outcome_of(&first), "interrupted");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, during_turn("and the docs?"));
}
