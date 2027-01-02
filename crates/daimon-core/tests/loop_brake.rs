//! #1636: no conversation runs on by itself without end, whatever its
//! harness. Only turns nobody outside asked for are counted, never time; the
//! pause has a stored, visible reason, drops nothing, and is lifted by a
//! human message or a new external result.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ContinuationRefusal, ControllerOp,
    ControllerRefusal, ControllerReply, Request, SteerAck,
};
use daimon_core::engine::HoldKind;
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Author, ConsultScope, DeliveryKind, GoalStatus, InputKind, InterruptCause, Phase,
    RefusalReason, ResultPart, Spend, Surface, TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

const LIMIT: u32 = 3;

fn limited() -> CoreConfig {
    CoreConfig {
        automatic_limit: LIMIT,
        human_goal_limit: LIMIT,
        // The brake on its own: the back-off before it is goal_wait.rs's.
        wait_backoff_ms: 0,
        ..config()
    }
}

/// The default configuration, with the brake alone (no back-off).
fn brake_only() -> Sim {
    let config = CoreConfig {
        wait_backoff_ms: 0,
        ..config()
    };
    Sim::with(config, Store::memory().unwrap(), caps())
}

fn sim(caps: Capabilities) -> Sim {
    Sim::with(limited(), Store::memory().unwrap(), caps)
}

fn op(s: &mut Sim, sid: &SessionId, turn: &TurnId, op: ControllerOp) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn consult_c2() -> ControllerOp {
    ControllerOp::Consult {
        to: c("c2"),
        question: "and now?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
        project: None,
    }
}

fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    let reply = op(s, sid, turn, consult_c2());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

/// A call with the session's own capability, which names no turn.
fn by_token(s: &mut Sim, op: ControllerOp) -> ControllerReply {
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s.core.controller(t, &token, op).unwrap();
    s.drain();
    reply
}

/// A second conversation c1 may consult.
fn consultable(s: &mut Sim) -> SessionId {
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    beta
}

/// The transport publishes what is pending, notices or the rest.
fn publish(s: &mut Sim, notices: bool) {
    for d in s.core.pending_deliveries(Surface::Telegram) {
        if (d.kind == DeliveryKind::Notice) == notices {
            let t = s.t();
            s.core.delivery_sending(t, &d.id).unwrap();
            s.core.delivery_published(t, &d.id, None).unwrap();
        }
    }
}

/// The harness asks to continue the current goal; the turn, or the refusal.
fn ask(s: &mut Sim, sid: &SessionId) -> Result<TurnId, ContinuationRefusal> {
    // A goal made eligible on an idle conversation went on in the core's
    // own turn: that is its continuation.
    if let Some(turn) = s.take_core_continuation(sid) {
        return Ok(turn);
    }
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

/// Continues the goal `n` times, each turn with a different answer.
fn continue_times(s: &mut Sim, sid: &SessionId, n: u32) {
    for i in 0..n {
        let turn = ask(s, sid).unwrap_or_else(|r| panic!("continuation {i} refused: {r:?}"));
        s.complete(sid, &turn, &format!("step {i}"));
    }
}

/// Continues the goal `n` times with an adapter that says whether a tool ran,
/// at the pace of real work.
fn work_times(s: &mut Sim, sid: &SessionId, n: u32, ran_tool: Option<bool>) {
    paced(s, sid, n, ran_tool, 20_000);
}

/// The same, each continuation `ms` after the one before ended.
fn paced(s: &mut Sim, sid: &SessionId, n: u32, ran_tool: Option<bool>, ms: u64) {
    for i in 0..n {
        s.advance(ms);
        let turn = ask(s, sid).unwrap_or_else(|r| panic!("continuation {i} refused: {r:?}"));
        s.event(
            sid,
            AdapterEvent::Outcome {
                turn,
                result: TurnResult::Completed {
                    parts: vec![ResultPart {
                        text: format!("step {i}"),
                        audience: None,
                    }],
                    files: Vec::new(),
                },
                ran_tool,
                stopped_early: None,
            },
        );
    }
}

/// The session replaces its goal from outside any turn. The core continues
/// it at once on the idle conversation (nothing else would): that first
/// step runs here, as work, so the counts that follow are the test's.
fn set_own_goal(s: &mut Sim) {
    let objective = "my own idea".into();
    let reply = by_token(s, ControllerOp::GoalSet { objective });
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let sid = s.obs().conversations[0].session.clone().unwrap();
    let Some((turn, _)) = s.take_prepare(&sid) else {
        return;
    };
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
    s.event(
        &sid,
        AdapterEvent::Outcome {
            turn,
            result: TurnResult::Completed {
                parts: vec![ResultPart {
                    text: "started on my own idea".into(),
                    audience: None,
                }],
                files: Vec::new(),
            },
            ran_tool: Some(true),
            stopped_early: None,
        },
    );
}

fn paused(s: &Sim) -> Option<String> {
    s.obs()
        .conversations
        .into_iter()
        .find(|v| v.id == c("c1"))
        .unwrap()
        .loop_paused
        .map(|p| p.reason)
}

/// Held for its failed turns (#1833).
fn failing(s: &Sim) -> Option<String> {
    let mut all = s.obs().conversations.into_iter();
    let view = all.find(|v| v.id == c("c1")).unwrap();
    view.failures_held.map(|p| p.reason)
}

fn notices(s: &Sim) -> usize {
    s.obs()
        .deliveries
        .iter()
        .filter(|d| d.kind == DeliveryKind::Notice && d.text.starts_with("Paused: "))
        .count()
}

/// A goal a human set, after one answered human message.
fn with_goal(s: &mut Sim) -> SessionId {
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    sid
}

/// The session replaces its own goal in every continuation: each revision
/// is new, so a brake per revision never trips. The core's does, once,
/// visibly, with the goal still active.
#[test]
fn a_goal_the_session_keeps_replacing_is_paused() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    for i in 0..LIMIT {
        let turn = ask(&mut s, &sid).unwrap();
        op(
            &mut s,
            &sid,
            &turn,
            ControllerOp::GoalSet {
                objective: format!("write {i}"),
            },
        );
        s.complete(&sid, &turn, &format!("still on it {i}"));
    }
    assert_eq!(paused(&s), None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().contains("3 automatic turns"));
    assert_eq!(notices(&s), 1, "told once");
    let goal = s.obs().goals[0].clone();
    assert_eq!(goal.status, GoalStatus::Active);
    assert!(goal.braked.is_some());
}

/// A human message, or a module's event, starts the count again and lifts
/// the pause.
#[test]
fn a_human_message_or_an_external_event_lifts_the_pause() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    for input in ["human", "module"] {
        continue_times(&mut s, &sid, LIMIT);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        assert!(paused(&s).is_some());
        if input == "human" {
            s.say("c1", "go on");
        } else {
            s.module("c1", "CI finished: green");
        }
        assert_eq!(paused(&s), None, "{input}");
        assert!(s.obs().goals[0].braked.is_none());
        s.serve(&sid, "ok");
    }
    continue_times(&mut s, &sid, LIMIT);
}

/// The human resumes a braked goal, as a decision on the goal itself.
#[test]
fn resuming_the_goal_lifts_the_pause() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let before = s.obs().goals[0].revision;
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    assert_eq!(s.obs().goals[0].revision, before + 1);
    continue_times(&mut s, &sid, LIMIT);
}

/// A long wait runs no turn, so it is never counted: the goal is parked for
/// a day, the event arrives, and the goal goes on.
#[test]
fn a_wait_that_runs_no_turn_is_never_cut() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT - 1);
    for _ in 0..24 {
        s.advance(3_600_000);
    }
    assert_eq!(paused(&s), None);
    assert_eq!(notices(&s), 0);
    continue_times(&mut s, &sid, 1);
}

/// The count and the pause are stored: a restart neither forgets nor
/// repeats them.
#[test]
fn the_pause_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    assert!(paused(&s).is_some());
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert_eq!(notices(&s), 1);
}

/// A harness with no native goal (the ACP family), and no goal set, loops by
/// consulting again from each return. At the bound the return waits in the queue,
/// nothing is dropped, and a human message takes both.
#[test]
fn a_chain_that_feeds_itself_is_paused_on_a_harness_without_goals() {
    let mut s = sim(Capabilities {
        native_goal: None,
        ..caps()
    });
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "sort it out with c2");
    let (mut turn, _) = s.start(&alpha);
    for i in 0..=LIMIT {
        consult(&mut s, &alpha, &turn);
        s.complete(&alpha, &turn, "asked");
        s.serve(&beta, &format!("thought {i}"));
        if i < LIMIT {
            turn = s.start(&alpha).0;
        }
    }
    assert!(s.take_prepare(&alpha).is_none(), "the chain went on");
    s.advance(1_000);
    assert!(paused(&s).is_some());
    assert_eq!(notices(&s), 1);
    let held: Vec<_> = s
        .obs()
        .originals
        .into_iter()
        .filter(|o| o.conversation == c("c1") && o.phase == Phase::Queued)
        .collect();
    assert_eq!(held.len(), 1);
    s.say("c1", "what do you have so far?");
    assert_eq!(paused(&s), None);
    let (_, inputs) = s.start(&alpha);
    assert_eq!(inputs.len(), 2, "the held return and the human's message");
}

/// Two bounds written by harness, as an entry computes them (#1886).
fn by_account() -> Sim {
    let config = CoreConfig {
        automatic_limits: [("pool".into(), 50), ("other".into(), 500)].into(),
        ..config()
    };
    let caps = Capabilities {
        steer: false,
        ..caps()
    };
    Sim::with(config, Store::memory().unwrap(), caps)
}

/// Rounds of c1 that consults c2 again from each return, until it is paused
/// or `n` were done: how many were, with the last answer waiting to be read.
fn rounds(s: &mut Sim, alpha: &SessionId, beta: &SessionId, n: usize) -> usize {
    let (mut turn, _) = s.start(alpha);
    for i in 0..n {
        // Two of each turn: more than one answer waits at the bound.
        consult(s, alpha, &turn);
        consult(s, alpha, &turn);
        s.complete(alpha, &turn, "asked");
        while s
            .sent
            .iter()
            .any(|(x, r)| x == beta && matches!(r, Request::Prepare { .. }))
        {
            s.serve(beta, &format!("thought {i} at {}", s.now));
        }
        s.advance(1_000);
        if paused(s).is_some() {
            return i;
        }
        turn = s.start(alpha).0;
    }
    s.complete(alpha, &turn, "enough");
    n
}

fn lifted_by(s: &Sim) -> Option<String> {
    let mut all = s.obs().conversations.into_iter();
    all.find(|v| v.id == c("c1")).unwrap().lifted_by
}

/// The bound is the one of the harness the conversation is on: 50 rounds are
/// nothing outside the pool, and pause on it. What the pause says lifts it
/// does, `goal_resume` answers the same and lifts nothing, and the person's
/// message delivers every answer that waited.
#[test]
fn the_automatic_limit_is_of_the_harness_the_conversation_is_on() {
    let mut s = by_account();
    let alpha = s.conversation("c1", "other");
    let beta = consultable(&mut s);
    s.say("c1", "sort it out with c2");
    assert_eq!(rounds(&mut s, &alpha, &beta, 60), 60);
    assert_eq!((paused(&s), lifted_by(&s)), (None, None));

    let mut s = by_account();
    let alpha = s.conversation("c1", "pool");
    let beta = consultable(&mut s);
    s.say("c1", "sort it out with c2");
    assert_eq!(rounds(&mut s, &alpha, &beta, 60), 50);
    let why = paused(&s).unwrap();
    assert!(why.starts_with("50 rounds of requests to other"), "{why}");
    let lifts = lifted_by(&s).unwrap();
    assert!(lifts.contains("neither goal_resume nor the answers"));
    let told = |s: &Sim, text: &str| s.obs().deliveries.iter().any(|d| d.text.contains(text));
    assert!(told(&s, &format!("Paused: {why}. ")) && told(&s, &lifts));
    let waiting: Vec<_> = (s.obs().originals.into_iter())
        .filter(|o| o.conversation == c("c1") && o.phase == Phase::Queued)
        .map(|o| o.id)
        .collect();
    assert!(waiting.len() > 1, "{waiting:?}");

    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), Author::Core)
        .unwrap();
    s.drain();
    let ControllerReply::Ok { note, .. } = by_token(&mut s, ControllerOp::GoalResume) else {
        panic!("refused");
    };
    let note = note.unwrap();
    assert!(note.contains(&why) && note.ends_with(&lifts), "{note}");
    assert!(told(&s, &note), "the person reads another thing");
    assert!(s.take_prepare(&alpha).is_none(), "goal_resume lifted it");

    s.say("c1", "go on");
    assert_eq!((paused(&s), lifted_by(&s)), (None, None));
    let mut served = Vec::new();
    while let Some((turn, inputs)) = s.take_prepare(&alpha) {
        s.event(&alpha, AdapterEvent::Prepared { turn: turn.clone() });
        served.extend(inputs.iter().map(|i| i.original.clone()));
        s.complete(&alpha, &turn, "noted");
        if waiting.iter().all(|o| served.contains(o)) {
            break;
        }
    }
    assert!(waiting.iter().all(|o| served.contains(o)), "{served:?}");
}

/// Each pause says only what lifts it.
#[test]
fn what_lifts_a_pause_is_told_by_its_cause() {
    // A stall: also the end of its own background work.
    let mut s = brake_only();
    let sid = with_goal(&mut s);
    work_times(&mut s, &sid, 5, Some(false));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(lifted_by(&s).unwrap().contains("background work"));
    // A backstop: a new answer, and not that.
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let lifts = lifted_by(&s).unwrap();
    assert!(lifts.contains("a new answer") && !lifts.contains("background"));
    // Failed turns: one that completes.
    let mut s = sim(caps());
    held_after_rounds(&mut s);
    assert!(lifted_by(&s).unwrap().contains("a turn that completes"));
}

/// Several consultations from one human turn are one request, not a loop:
/// every return is served.
#[test]
fn a_fan_out_is_not_a_loop() {
    let mut s = sim(Capabilities {
        steer: false,
        ..caps()
    });
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "ask many things");
    let (turn, _) = s.start(&alpha);
    for _ in 0..LIMIT * 2 {
        consult(&mut s, &alpha, &turn);
    }
    s.complete(&alpha, &turn, "asked");
    while s
        .sent
        .iter()
        .any(|(_, r)| matches!(r, Request::Prepare { .. }))
    {
        for sid in [&beta, &alpha] {
            if s.sent
                .iter()
                .any(|(x, r)| x == sid && matches!(r, Request::Prepare { .. }))
            {
                s.serve(sid, "done");
            }
        }
    }
    assert_eq!(paused(&s), None);
    assert!(
        s.obs().originals.iter().all(|o| o.phase != Phase::Queued),
        "a return was held"
    );
}

/// A consultation's new answer is a new result for a goal that waited for
/// it; the same answer again is not, and waits: never exposed while paused,
/// not even after a restart, and once after a human message.
#[test]
fn a_new_return_lets_the_goal_go_on_and_a_repeated_one_waits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
    let sid = with_goal(&mut s);
    let beta = consultable(&mut s);
    for (answer, lifted) in [("the build is red", true), ("the build is red", false)] {
        let turn = ask(&mut s, &sid).unwrap();
        consult(&mut s, &sid, &turn);
        s.complete(&sid, &turn, "asked");
        continue_times(&mut s, &sid, LIMIT - 1);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        s.serve(&beta, answer);
        assert_eq!(paused(&s).is_none(), lifted, "{answer}");
        if lifted {
            s.serve(&sid, "noted");
        }
    }
    assert!(s.take_prepare(&sid).is_none(), "served while paused");
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    s.advance(1_000);
    assert!(s.take_prepare(&sid).is_none(), "served after a restart");
    s.say("c1", "go on");
    let mut served = 0;
    while let Some(i) = s
        .sent
        .iter()
        .position(|(x, r)| x == &sid && matches!(r, Request::Prepare { .. }))
    {
        if let Request::Prepare { inputs, .. } = &s.sent[i].1 {
            served += inputs
                .iter()
                .filter(|i| i.text.contains("the build is red"))
                .count();
        }
        s.serve(&sid, "noted");
    }
    assert_eq!(served, 1);
}

/// A return is not steered into a running turn while paused either.
#[test]
fn a_repeated_return_is_not_steered_while_paused() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    let beta = consultable(&mut s);
    s.say("c1", "ask c2");
    let (turn, _) = s.start(&sid);
    consult(&mut s, &sid, &turn);
    s.complete(&sid, &turn, "asked");
    s.serve(&beta, "the build is red");
    s.serve(&sid, "noted");
    s.say("c1", "ask c2 again");
    let (turn, _) = s.start(&sid);
    consult(&mut s, &sid, &turn);
    for i in 0..=LIMIT {
        background_ends(&mut s, &sid, &format!("job {i}"));
    }
    assert!(paused(&s).is_some());
    s.serve(&beta, "the build is red");
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "steered while paused"
    );
    s.complete(&sid, &turn, "asked");
    assert!(s.take_prepare(&sid).is_none(), "served while paused");
    s.say("c1", "go on");
    assert_eq!(s.start(&sid).1.len(), 2, "the return and the message");
}

/// A consultation opened with the session's own capability, or under a turn
/// id the core does not know, is charged to the turn that runs, once, and
/// carries no human authority.
#[test]
fn a_consultation_that_names_no_turn_is_charged_to_the_one_that_runs() {
    for unknown in [false, true] {
        let mut s = sim(caps());
        let sid = with_goal(&mut s);
        let beta = consultable(&mut s);
        let mut turn = ask(&mut s, &sid).unwrap();
        for i in 1..=LIMIT {
            assert_eq!(paused(&s), None, "round {i}");
            for _ in 0..2 {
                let reply = if unknown {
                    op(&mut s, &sid, &TurnId::new("t-unknown"), consult_c2())
                } else {
                    by_token(&mut s, consult_c2())
                };
                assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
            }
            s.complete(&sid, &turn, "asked");
            while s
                .sent
                .iter()
                .any(|(x, r)| x == &beta && matches!(r, Request::Prepare { .. }))
            {
                s.serve(&beta, &format!("thought {i}"));
            }
            if i < LIMIT {
                turn = s.start(&sid).0;
            }
        }
        assert!(s.take_prepare(&sid).is_none(), "the chain went on");
        assert!(paused(&s).is_some());
        assert_eq!(notices(&s), 1);
        assert!(
            s.obs()
                .consultations
                .iter()
                .all(|c| c.original.is_none() && c.goal_revision.is_none())
        );
    }
}

/// Between turns each opening is a round, and none is taken once the bound
/// is spent; a human message allows them again.
#[test]
fn consultations_opened_between_turns_are_bounded() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    let beta = consultable(&mut s);
    s.say("c1", "start");
    s.serve(&sid, "started");
    for i in 1..=LIMIT {
        let reply = by_token(&mut s, consult_c2());
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        s.serve(&beta, &format!("thought {i}"));
        if i < LIMIT {
            s.serve(&sid, "noted");
        }
    }
    let refused = ControllerReply::Refused {
        reason: ControllerRefusal::Paused,
    };
    assert_eq!(by_token(&mut s, consult_c2()), refused);
    assert!(paused(&s).is_some());
    assert_eq!(notices(&s), 1);
    s.say("c1", "go on");
    let reply = by_token(&mut s, consult_c2());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

/// Asks another conversation with the session's own capability.
fn forward(s: &mut Sim, from: &str, to: &str) -> ControllerReply {
    let token = s.core.controller_token(&c(from)).unwrap();
    let t = s.t();
    let ask = ControllerOp::Consult {
        to: c(to),
        question: "and you?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
        project: None,
    };
    let reply = s.core.controller(t, &token, ask).unwrap();
    s.drain();
    reply
}

/// Conversations that each may ask the next one.
fn ring(s: &mut Sim, names: &[&str]) -> Vec<SessionId> {
    let sids = names.iter().map(|n| s.conversation(n, "alpha")).collect();
    for (i, name) in names.iter().enumerate() {
        let t = s.t();
        let next = c(names[(i + 1) % names.len()]);
        s.core.set_reachable(t, &c(name), vec![next]).unwrap();
    }
    sids
}

fn nobody_paused(s: &Sim) -> bool {
    let all = s.obs().conversations;
    all.iter().all(|v| v.loop_paused.is_none())
}

fn all_answered(s: &Sim) -> bool {
    let all = s.obs().consultations;
    all.iter().all(|x| x.last_return().is_some())
}

/// Conversations that forward every question while they serve it, two of
/// them or a ring (#1679): the chain ends at its bound, also with two
/// consultations a turn or a restart after every turn. Every question is
/// answered and nobody is paused.
#[test]
fn a_chain_of_consultations_ends_at_its_bound() {
    for (names, fan, restart) in [
        (&["c1", "c2"][..], 1, false),
        (&["c1", "c2"][..], 1, true),
        (&["c1", "c2"][..], 2, false),
        (&["c1", "c2", "c3"][..], 1, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
        let sids = ring(&mut s, names);
        s.say("c1", "start");
        s.serve(&sids[0], "started");
        let reply = forward(&mut s, "c1", "c2");
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        let mut refused = 0;
        let mut turns = 0;
        while let Some(i) = sids.iter().position(|sid| {
            s.sent
                .iter()
                .any(|(x, r)| x == sid && matches!(r, Request::Prepare { .. }))
        }) {
            turns += 1;
            assert!(turns < 200, "{names:?} still run");
            let (turn, _) = s.start(&sids[i]);
            let obs = s.obs();
            let served = obs.turns.iter().find(|t| t.id == turn).unwrap();
            let asked = obs
                .originals
                .iter()
                .any(|o| served.originals.contains(&o.id) && o.obligation.is_some());
            for _ in 0..if asked { fan } else { 0 } {
                match forward(&mut s, names[i], names[(i + 1) % names.len()]) {
                    ControllerReply::Ok { .. } => {}
                    ControllerReply::Refused { reason } => {
                        assert_eq!(reason, ControllerRefusal::ConsultationChainTooLong);
                        refused += 1;
                    }
                    other => panic!("{other:?}"),
                }
            }
            s.complete(&sids[i], &turn, "answered");
            if restart {
                let now = s.now + 10;
                drop(s);
                s = Sim::reopen(&path, limited(), caps(), now);
                for sid in &sids {
                    s.boot(sid);
                }
            }
        }
        let all = s.obs().consultations;
        let limit = limited().consult_chain_limit;
        assert!(refused > 0);
        assert_eq!(all.iter().map(|x| x.depth).max(), Some(limit - 1));
        if fan == 1 {
            assert_eq!(all.len(), limit as usize, "{names:?}, restart {restart}");
        }
        assert!(all_answered(&s), "a question was not answered");
        assert!(nobody_paused(&s));
    }
}

/// A topic that forwards one question for each it is asked serves any number
/// of them with no human in it: each is a short chain of its own.
#[test]
fn many_forwarded_questions_pause_nobody() {
    let mut s = sim(caps());
    let sids = ring(&mut s, &["c1", "c2", "c3"]);
    for i in 0..200 {
        s.say("c1", &format!("question {i}"));
        let (turn, _) = s.start(&sids[0]);
        consult(&mut s, &sids[0], &turn);
        s.complete(&sids[0], &turn, "asked");
        let (serving, _) = s.start(&sids[1]);
        let reply = forward(&mut s, "c2", "c3");
        assert!(
            matches!(reply, ControllerReply::Ok { .. }),
            "{i}: {reply:?}"
        );
        s.serve(&sids[2], &format!("c3 knows {i}"));
        s.complete(&sids[1], &serving, &format!("c2 answers {i}"));
        s.serve(&sids[1], "noted");
        s.serve(&sids[0], "the answer");
    }
    assert!(nobody_paused(&s));
    assert!(all_answered(&s));
}

/// Asking again from a return's turn is the same step of the chain: it
/// neither restarts the chain nor makes it longer.
#[test]
fn a_return_keeps_its_place_in_the_chain() {
    let mut s = sim(caps());
    let sids = ring(&mut s, &["c1", "c2", "c3"]);
    s.say("c1", "ask c2");
    let (turn, _) = s.start(&sids[0]);
    consult(&mut s, &sids[0], &turn);
    s.complete(&sids[0], &turn, "asked");
    let (turn, _) = s.start(&sids[1]);
    forward(&mut s, "c2", "c3");
    s.complete(&sids[1], &turn, "c2 answers");
    s.serve(&sids[2], "c3 answers");
    s.start(&sids[1]);
    let reply = forward(&mut s, "c2", "c3");
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let depths: Vec<u32> = s.obs().consultations.iter().map(|x| x.depth).collect();
    assert_eq!(depths, [0, 1, 1]);
}

/// The notice of a pause is the conversation's: a handover waits for it (as
/// for a continuation's answer, which covers no original either), and an
/// export takes it.
#[test]
fn a_handover_does_not_lose_the_notice() {
    let spaced = |space: &str| CoreConfig {
        id_space: space.into(),
        ..limited()
    };
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = with_goal(&mut a);
    publish(&mut a, false);
    continue_times(&mut a, &sid, LIMIT);
    assert_eq!(ask(&mut a, &sid), Err(ContinuationRefusal::Braked));
    let t = a.t();
    a.core.hold_for_handover(t, &c("c1"), "test").unwrap();
    publish(&mut a, true);
    assert!(a.core.rest(&c("c1")).unwrap().delivering, "the answers");
    publish(&mut a, false);
    let t = a.t();
    a.core.end_writer(t, &c("c1")).unwrap();
    assert!(a.core.rest(&c("c1")).unwrap().at_rest());

    // The same with the notice as the only thing pending.
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = with_goal(&mut a);
    continue_times(&mut a, &sid, LIMIT);
    assert_eq!(ask(&mut a, &sid), Err(ContinuationRefusal::Braked));
    publish(&mut a, false);
    let t = a.t();
    a.core.hold_for_handover(t, &c("c1"), "test").unwrap();
    let t = a.t();
    assert!(a.core.end_writer(t, &c("c1")).is_err(), "still to be told");
    publish(&mut a, true);
    let t = a.t();
    a.core.end_writer(t, &c("c1")).unwrap();
    assert!(a.core.rest(&c("c1")).unwrap().at_rest());
    let bundle = a.core.export_conversation(&c("c1")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    assert!(paused(&b).is_some());
    assert_eq!(notices(&b), 1, "it travels");
    assert!(b.core.pending_deliveries(Surface::Telegram).is_empty());
}

/// A goal set before any human message has nowhere to tell its pause: the
/// notice is kept, also across a restart, and told once at the first one.
#[test]
fn a_pause_with_no_home_is_told_at_the_first_message() {
    let told = |s: &Sim| {
        s.obs()
            .deliveries
            .iter()
            .filter(|d| d.kind == DeliveryKind::Notice && d.text.contains("3 automatic turns"))
            .count()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert_eq!(told(&s), 0);
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    for _ in 0..2 {
        s.say("c1", "how is it going?");
        s.serve(&sid, "ok");
        assert_eq!(told(&s), 1);
    }
}

/// The human stopped a braked goal: while stopped the session changes
/// nothing; the human's Resume resumes the goal its Stop paused (and starts
/// the count again), and the session manages it again.
#[test]
fn a_stop_holds_the_session_until_the_human_resumes() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let refused = ControllerReply::Refused {
        reason: ControllerRefusal::Paused,
    };
    let objective = "my own idea".into();
    assert_eq!(
        by_token(&mut s, ControllerOp::GoalSet { objective }),
        refused
    );
    assert_eq!(by_token(&mut s, ControllerOp::GoalClear), refused);
    assert_eq!(by_token(&mut s, ControllerOp::GoalResume), refused);
    assert_eq!(s.obs().goals[0].objective, "write");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    assert_eq!(s.obs().goals[0].status, GoalStatus::Active);
    set_own_goal(&mut s);
    assert_eq!(s.obs().goals[0].objective, "my own idea");
}

/// A stopped conversation starts nothing and sets no goal by itself, with or
/// without an earlier goal, also while the stop waits for the running turn.
/// It can still read its goal.
#[test]
fn a_stopped_session_changes_nothing() {
    for (goal, running) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut s = sim(caps());
        let sid = s.conversation("c1", "alpha");
        let beta = consultable(&mut s);
        s.say("c1", "start");
        s.serve(&sid, "started");
        if goal {
            let t = s.t();
            s.core
                .set_goal(t, &c("c1"), "write".into(), human())
                .unwrap();
            s.drain();
        }
        let turn = running.then(|| {
            s.say("c1", "work");
            s.start(&sid).0
        });
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        let set = || ControllerOp::GoalSet {
            objective: "my own idea".into(),
        };
        for what in [consult_c2(), set(), ControllerOp::GoalClear] {
            let refused = ControllerReply::Refused {
                reason: ControllerRefusal::Paused,
            };
            assert_eq!(by_token(&mut s, what.clone()), refused);
            if let Some(turn) = &turn {
                assert_eq!(op(&mut s, &sid, turn, what), refused);
            }
        }
        let read = by_token(&mut s, ControllerOp::GoalGet);
        assert!(matches!(read, ControllerReply::Ok { .. }), "{read:?}");
        assert!(s.obs().consultations.is_empty());
        assert!(s.take_prepare(&beta).is_none());
        let goals = s.obs().goals;
        assert_eq!(goals.len(), usize::from(goal));
        assert!(
            goals
                .iter()
                .all(|g| g.objective == "write" && g.status == GoalStatus::Paused)
        );
    }
}

/// A human's correction arrives during a continuation, which then ends
/// without a tool: whether the harness took the correction or not, that
/// turn began before it and is not the first idle one after it.
#[test]
fn a_corrected_continuation_is_not_idle() {
    for ack in [SteerAck::Incorporated, SteerAck::Declined] {
        let mut s = brake_only();
        let sid = with_goal(&mut s);
        let turn = ask(&mut s, &sid).unwrap();
        s.say("c1", "use the other file");
        let Some(Request::Steer { input, .. }) =
            s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
        else {
            panic!("the correction was not offered");
        };
        s.event(
            &sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack,
                unread: false,
            },
        );
        s.event(
            &sid,
            AdapterEvent::Outcome {
                turn,
                result: TurnResult::Completed {
                    parts: vec![ResultPart {
                        text: "noted".into(),
                        audience: None,
                    }],
                    files: Vec::new(),
                },
                ran_tool: Some(false),
                stopped_early: None,
            },
        );
        if ack == SteerAck::Declined {
            s.serve(&sid, "ok");
        }
        work_times(&mut s, &sid, 5, Some(false));
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    }
}

/// A human leaves a goal working overnight: continuations that run tools go
/// far past 200, also when one now and then only talks. The backstop is 500.
#[test]
fn a_human_goal_that_works_goes_on_past_the_automatic_limit() {
    let mut s = brake_only();
    let sid = with_goal(&mut s);
    for _ in 0..100 {
        work_times(&mut s, &sid, 1, Some(true));
        work_times(&mut s, &sid, 4, Some(false));
    }
    assert_eq!(paused(&s), None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().starts_with("500 automatic turns"));
}

/// Five continuations in a row with no tool are idle, whoever set the goal.
#[test]
fn an_idle_goal_is_paused_after_five() {
    for own in [false, true] {
        let mut s = brake_only();
        let sid = with_goal(&mut s);
        if own {
            set_own_goal(&mut s);
        }
        work_times(&mut s, &sid, 4, Some(false));
        work_times(&mut s, &sid, 1, Some(true));
        work_times(&mut s, &sid, 5, Some(false));
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        let reason = paused(&s).unwrap();
        assert!(reason.contains("ran no tool"), "{reason}");
        assert_eq!(notices(&s), 1);
        s.say("c1", "go on");
        s.serve(&sid, "ok");
        work_times(&mut s, &sid, 5, Some(false));
    }
}

/// Continuations that each run one useless tool and end in two seconds (our
/// loops of 2026-12-03, 12-08 and 12-09: 81 to 1,413 in a row) are no work:
/// paused after twenty, told once, whether the adapter names the tool or not.
#[test]
fn quick_continuations_are_paused_also_when_each_runs_a_tool() {
    for ran_tool in [Some(true), None] {
        let mut s = brake_only();
        let sid = with_goal(&mut s);
        paced(&mut s, &sid, 21, ran_tool, 2_000);
        assert_eq!(paused(&s), None);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        let reason = paused(&s).unwrap();
        assert!(
            reason.starts_with("20 automatic turns in a row"),
            "{reason}"
        );
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        assert_eq!(notices(&s), 1, "told once");
        assert_eq!(s.obs().goals[0].status, GoalStatus::Active);
        s.say("c1", "go on");
        s.serve(&sid, "ok");
        paced(&mut s, &sid, 21, ran_tool, 2_000);
    }
}

/// A turn that waits (a build, a subagent) ends the streak, however quick
/// the ones around it are, and so does a wait between two turns.
#[test]
fn quick_continuations_around_a_wait_are_not_a_loop() {
    let mut s = brake_only();
    let sid = with_goal(&mut s);
    for _ in 0..5 {
        paced(&mut s, &sid, 20, Some(true), 2_000);
        let turn = ask(&mut s, &sid).unwrap();
        for _ in 0..120 {
            s.event(
                &sid,
                AdapterEvent::Work {
                    turn: turn.clone(),
                    spend: Spend::default(),
                    tools: None,
                },
            );
            s.advance(5_000);
        }
        s.complete(&sid, &turn, "the build is done");
    }
    paced(&mut s, &sid, 20, Some(true), 2_000);
    paced(&mut s, &sid, 1, Some(true), 600_000);
    paced(&mut s, &sid, 20, Some(true), 2_000);
    assert_eq!(paused(&s), None);
}

/// The native session writes on its own, woken by work it left behind.
fn background_ends(s: &mut Sim, sid: &SessionId, id: &str) {
    s.event(
        sid,
        AdapterEvent::LateText {
            id: id.into(),
            turn: None,
            text: format!("{id} is done"),
        },
    );
}

/// The goal waits for a subagent by asking again and again: it is paused,
/// and goes on by itself, with no human, when the subagent ends. The report
/// is read, not held by the pause; sent again, it is not a second result.
#[test]
fn background_work_that_ends_lifts_a_stalled_pause() {
    for (ran_tool, n, again) in [(Some(true), 21, 20), (Some(false), 5, 5)] {
        let mut s = brake_only();
        let sid = with_goal(&mut s);
        paced(&mut s, &sid, n, ran_tool, 2_000);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        assert!(paused(&s).is_some());
        background_ends(&mut s, &sid, "the subagent");
        assert_eq!(paused(&s), None);
        assert!(s.obs().goals[0].braked.is_none());
        paced(&mut s, &sid, again - 1, ran_tool, 2_000);
        background_ends(&mut s, &sid, "the subagent");
        paced(&mut s, &sid, 1, ran_tool, 2_000);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        assert_eq!(notices(&s), 2, "told once for each pause");
    }
}

/// A goal that leaves new work in the background each time feeds itself: it
/// meets the backstop, which that work does not lift.
#[test]
fn background_work_does_not_lift_a_backstop() {
    let mut s = brake_only();
    let sid = with_goal(&mut s);
    for i in 0..200 {
        work_times(&mut s, &sid, 1, Some(false));
        background_ends(&mut s, &sid, &format!("job {i}"));
    }
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().starts_with("200 automatic turns"));
    background_ends(&mut s, &sid, "one more");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert_eq!(notices(&s), 1);
}

/// An adapter that does not say whether a tool ran is unknown, not idle: it
/// neither adds to the streak nor ends it, and only the backstop applies.
#[test]
fn unknown_is_never_idle() {
    let mut s = brake_only();
    let sid = with_goal(&mut s);
    work_times(&mut s, &sid, 4, Some(false));
    work_times(&mut s, &sid, 100, None);
    assert_eq!(paused(&s), None);
    work_times(&mut s, &sid, 1, Some(false));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
}

/// A goal the session set itself stops at 200 even while it works, and the
/// turns it ran for the human's goal before that are not held against it.
#[test]
fn a_goal_the_session_set_itself_is_paused_at_two_hundred() {
    let mut s = brake_only();
    let sid = with_goal(&mut s);
    work_times(&mut s, &sid, 60, Some(true));
    // Each replacement goes on once (counted): in the core's own turn once
    // the stop hook's grace has passed. One of the two hundred per round.
    for _ in 0..200 {
        set_own_goal(&mut s);
        work_times(&mut s, &sid, 1, Some(true));
    }
    assert_eq!(paused(&s), None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().starts_with("200 automatic turns"));
}

fn session() -> Author {
    Author::Session {
        id: "100:7".into(),
        name: Some("Integradora".into()),
        request: "r1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    }
}

/// #1694: a request of another engine's conversation is nothing from
/// outside. It lifts no pause and waits behind it; a human message lifts it,
/// is served first, and the request follows in its own turn.
#[test]
fn another_engines_request_waits_for_the_pause_and_after_the_human() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert!(ask(&mut s, &sid).is_err());
    assert!(paused(&s).is_some());
    let request = s.request_from("c1", "the request", session());
    assert!(paused(&s).is_some(), "the request lifted the pause");
    assert!(s.take_prepare(&sid).is_none(), "served while paused");
    // What the others are told of it (#1998).
    let holding = |s: &Sim| s.core.holding(&c("c1"));
    let held = holding(&s).expect("held");
    assert_eq!((held.kind, held.waiting), (HoldKind::LoopBrake, 1));
    assert!(held.lifts.contains("a person's message there"), "{held:?}");
    assert!(!held.lifts.contains(" here"), "{held:?}");

    let message = s.say("c1", "go on");
    assert!(paused(&s).is_none());
    assert_eq!(holding(&s), None);
    let (turn, inputs) = s.start(&sid);
    let of = |inputs: &[daimon_core::contract::TurnInput]| {
        inputs
            .iter()
            .map(|i| i.original.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(of(&inputs), [message]);
    s.complete(&sid, &turn, "going on");
    let (turn, inputs) = s.start(&sid);
    assert_eq!(of(&inputs), [request]);
    assert_eq!(
        inputs[0].author,
        "session_request r1 from Integradora (100:7)"
    );
    s.complete(&sid, &turn, "done");
}

/// A Stop holds it, and it keeps its place until Resume.
#[test]
fn another_engines_request_waits_for_resume() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let request = s.request_from("c1", "the request", session());
    assert!(s.take_prepare(&sid).is_none(), "served while stopped");
    let held = s.core.holding(&c("c1")).expect("held");
    assert_eq!(
        (held.kind, held.since, held.waiting),
        (HoldKind::Stop, t, 1)
    );
    assert!(held.lifts.contains("/resume there"), "{held:?}");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].original, request);
}

/// It is a step of a chain, and gives no human authority; its turn consults
/// all the same (2026-12-19), and unnamed, the consultation counts one step
/// more.
#[test]
fn another_engines_request_is_a_step_with_no_human_authority() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    consultable(&mut s);
    s.request_from("c1", "the request", session());
    let (turn, _) = s.start(&sid);
    let named = op(&mut s, &sid, &turn, consult_c2());
    assert!(matches!(named, ControllerReply::Ok { .. }), "{named:?}");
    let reply = by_token(&mut s, consult_c2());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let obs = s.obs();
    assert!(
        obs.consultations.iter().all(|c| c.depth == 1),
        "{:?}",
        obs.consultations
    );
}

/// Routine attention (#1823, design §9.3): a heartbeat runs as its own
/// outside-asked turn while the goal is braked, and leaves the brake, the
/// pause and the count as they are; only evidence lifts them.
#[test]
fn routine_module_input_leaves_the_brake_and_counters_as_they_are() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    // The count: routine attention between continuations does not start it
    // again.
    continue_times(&mut s, &sid, LIMIT - 1);
    s.routine("c1", "[attention] incidents changed");
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("incidents changed"));
    s.complete(&sid, &turn, "noted");
    continue_times(&mut s, &sid, 1);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let reason = paused(&s);
    assert!(reason.is_some());
    // Braked: routine attention still runs as its own turn, and the goal
    // stays braked.
    s.routine("c1", "[attention] sysops report");
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("sysops report"));
    s.complete(&sid, &turn, "noted");
    assert_eq!(paused(&s), reason, "the pause stays");
    assert!(s.obs().goals[0].braked.is_some(), "the brake stays");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    // Evidence still lifts it, as before.
    s.module("c1", "CI finished: green");
    assert_eq!(paused(&s), None);
    s.serve(&sid, "ok");
    continue_times(&mut s, &sid, LIMIT);
}

/// A Stop still holds routine attention; it runs after the resume.
#[test]
fn a_stop_still_holds_routine_attention() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let o = s.routine("c1", "[attention] alert");
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none(), "held by the stop");
    assert_eq!(s.outcome_of(&o), "held");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("alert"));
    s.complete(&sid, &turn, "seen");
}

/// Probe of #1881 finding 4: the human resumes a goal the brake alone held
/// (still active), with no turn running: it goes on exactly once, in the
/// core's own turn, and nothing more after it.
#[test]
fn a_human_resume_of_a_braked_goal_goes_on_once() {
    use daimon_core::engine::{GoalChange, HumanGoal};
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "braked");
    let t = s.t();
    let r = s
        .core
        .human_goal(t, &c("c1"), HumanGoal::Resume, human())
        .unwrap();
    s.drain();
    assert_eq!(r.change, GoalChange::Resumed);
    s.advance(5_000);
    let turn = s.take_core_continuation(&sid).expect("it goes on");
    s.complete(&sid, &turn, "step");
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "once");
}

/// The arbiter (2026-12-22): the session resuming a goal the brake stopped
/// does not reset the brake's counters. The brake still binds, nothing
/// starts, and the human is told so once.
#[test]
fn a_session_resume_of_a_braked_goal_keeps_the_brake() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let reply = by_token(&mut s, ControllerOp::GoalResume);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let told = s
        .obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("The loop brake still holds this goal"))
        .count();
    assert_eq!(told, 1);
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "the brake binds");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    // A human's message lifts it, as before.
    s.say("c1", "go on");
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "ok");
    assert!(ask(&mut s, &sid).is_ok());
}

// ---- what holds a goal, and every way out (review of #1881, round 2) ----

/// What holds the goal before the operation.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Holder {
    Nothing,
    SessionPause,
    HumanPause,
    Stop,
    Brake,
    BrakeAndPause,
    Waiting,
}

/// Who does what.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    HumanResume,
    HumanSet,
    HumanPause,
    ConversationResume,
    SessionResume,
    SessionSet,
    SessionPause,
}

const HOLDERS: [Holder; 7] = [
    Holder::Nothing,
    Holder::SessionPause,
    Holder::HumanPause,
    Holder::Stop,
    Holder::Brake,
    Holder::BrakeAndPause,
    Holder::Waiting,
];

const ACTS: [Act; 7] = [
    Act::HumanResume,
    Act::HumanSet,
    Act::HumanPause,
    Act::ConversationResume,
    Act::SessionResume,
    Act::SessionSet,
    Act::SessionPause,
];

/// An idle conversation whose goal `holder` holds; the hook stays silent
/// from here on.
fn held(holder: Holder) -> (Sim, SessionId) {
    use daimon_core::contract::WaitCondition;
    use daimon_core::engine::HumanGoal;
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    let human_goal = |s: &mut Sim, op| {
        let t = s.t();
        s.core.human_goal(t, &c("c1"), op, human()).unwrap();
        s.drain();
    };
    if matches!(holder, Holder::Brake | Holder::BrakeAndPause) {
        continue_times(&mut s, &sid, LIMIT);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    } else {
        continue_times(&mut s, &sid, 1);
    }
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "{holder:?}: idle");
    match holder {
        Holder::Nothing | Holder::Brake => {}
        Holder::SessionPause => {
            by_token(&mut s, ControllerOp::GoalPause);
        }
        Holder::HumanPause | Holder::BrakeAndPause => human_goal(&mut s, HumanGoal::Pause),
        Holder::Stop => {
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
        }
        Holder::Waiting => {
            let reply = by_token(
                &mut s,
                ControllerOp::GoalWait {
                    reason: "the reply".into(),
                    on: WaitCondition::Message,
                    deadline_ms: None,
                    every_ms: None,
                },
            );
            assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        }
    }
    (s, sid)
}

/// The operation; for the human's, what they were told.
fn act(s: &mut Sim, a: Act) -> Option<daimon_core::engine::GoalChange> {
    use daimon_core::engine::HumanGoal;
    let human_goal = |s: &mut Sim, op| {
        let t = s.t();
        let r = s.core.human_goal(t, &c("c1"), op, human()).unwrap();
        s.drain();
        Some(r.change)
    };
    match a {
        Act::HumanResume => human_goal(s, HumanGoal::Resume),
        Act::HumanSet => human_goal(s, HumanGoal::Set("a new objective".into())),
        Act::HumanPause => human_goal(s, HumanGoal::Pause),
        Act::ConversationResume => {
            let t = s.t();
            s.core.resume_as(t, &c("c1"), human()).unwrap();
            s.drain();
            None
        }
        Act::SessionResume => {
            by_token(s, ControllerOp::GoalResume);
            None
        }
        Act::SessionSet => {
            by_token(
                s,
                ControllerOp::GoalSet {
                    objective: "my own new objective".into(),
                },
            );
            None
        }
        Act::SessionPause => {
            by_token(s, ControllerOp::GoalPause);
            None
        }
    }
}

/// The core's continuations from now on, the hook silent: each committed
/// and completed, then a minute for any duplicate.
fn goes_on(s: &mut Sim, sid: &SessionId) -> usize {
    s.advance(5_000);
    let mut n = 0;
    while let Some(turn) = s.take_core_continuation(sid) {
        n += 1;
        s.complete(sid, &turn, "a step");
        s.advance(60_000);
    }
    n
}

/// What the table expects: whether the goal goes on (once) after `a`.
#[allow(clippy::match_same_arms)] // a table: one row per rule
fn expected(h: Holder, a: Act) -> usize {
    use Act as A;
    use Holder as H;
    usize::from(match (h, a) {
        // Only the human's Resume lifts a Stop; it resumes what it paused.
        (H::Stop, A::ConversationResume) => true,
        (H::Stop, _) => false,
        // The human releases whatever holds it; nothing to release, nothing new.
        (H::Nothing, A::HumanResume) => false,
        (_, A::HumanResume | A::HumanSet) => true,
        (_, A::HumanPause | A::SessionPause | A::ConversationResume) => false,
        // The session never clears the brake's counters.
        (H::Brake | H::BrakeAndPause, A::SessionResume | A::SessionSet) => false,
        (H::Nothing, A::SessionResume) => false,
        (_, A::SessionResume | A::SessionSet) => true,
    })
}

/// Every holder × every actor and operation: the final state goes on exactly
/// once or not at all, as the table says, the human is told what really
/// happened, and every row has a way out the human can take.
#[test]
fn every_holder_and_every_operation_has_a_way_out() {
    use daimon_core::engine::GoalChange;
    for h in HOLDERS {
        for a in ACTS {
            let (mut s, sid) = held(h);
            let told = act(&mut s, a);
            if a == Act::HumanResume {
                let want = if h == Holder::Nothing {
                    GoalChange::NotPaused
                } else {
                    GoalChange::Resumed
                };
                assert_eq!(told, Some(want), "{h:?} × {a:?}");
            }
            let n = goes_on(&mut s, &sid);
            assert_eq!(n, expected(h, a), "{h:?} × {a:?}");
            if n == 1 {
                continue;
            }
            // The way out: the human's Resume of a stopped conversation, then
            // /goal resume; a goal nothing holds goes on at their message.
            if s.core.stopped(&c("c1")) {
                let t = s.t();
                s.core.resume_as(t, &c("c1"), human()).unwrap();
                s.drain();
                // A goal resumed or set during the Stop goes on after it.
                if goes_on(&mut s, &sid) == 1 {
                    continue;
                }
            }
            let resumed = act(&mut s, Act::HumanResume);
            let n = goes_on(&mut s, &sid);
            if resumed == Some(GoalChange::NotPaused) {
                assert_eq!(n, 0, "{h:?} × {a:?}: nothing held it");
                s.say("c1", "go on");
                let (turn, _) = s.start(&sid);
                s.complete(&sid, &turn, "ok");
            } else {
                assert_eq!(resumed, Some(GoalChange::Resumed), "{h:?} × {a:?}: exit");
                assert_eq!(n, 1, "{h:?} × {a:?}: the way out goes on once");
            }
        }
    }
}

/// `SabioAstra`'s sequence: the session resumes or replaces a braked goal (it
/// keeps the counters, nothing starts), then the human sends the command the
/// notice names: one committed step, no duplicate, the hook silent.
#[test]
fn the_human_resume_after_the_sessions_releases_the_brake() {
    use daimon_core::engine::{GoalChange, HumanGoal};
    for a in [Act::SessionResume, Act::SessionSet] {
        let (mut s, sid) = held(Holder::Brake);
        act(&mut s, a);
        assert_eq!(goes_on(&mut s, &sid), 0, "{a:?}: the brake binds");
        let t = s.t();
        let r = s
            .core
            .human_goal(t, &c("c1"), HumanGoal::Show, human())
            .unwrap();
        assert!(r.braked && !r.goes_on, "{a:?}: told it is braked: {r:?}");
        let t = s.t();
        let r = s
            .core
            .human_goal(t, &c("c1"), HumanGoal::Resume, human())
            .unwrap();
        s.drain();
        assert_eq!(r.change, GoalChange::Resumed, "{a:?}");
        assert!(!r.braked, "{a:?}");
        assert_eq!(goes_on(&mut s, &sid), 1, "{a:?}: one step, no duplicate");
    }
}

/// A turn that ends with nobody knowing how; another worker opens.
fn fails(s: &mut Sim, sid: &SessionId) {
    let (turn, _) = s.start(sid);
    s.outcome(sid, &turn, TurnResult::Uncertain);
    s.exit(sid);
    s.boot(sid);
}

/// #1833: each automatic turn of a conversation that fails would spend on the
/// same failure. After three in a row what no person sent waits, the person is
/// told once, and their message lets everything go on, in order.
#[test]
fn a_streak_of_failed_turns_holds_the_automatic_ones_until_a_person_writes() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "hi");
    let told = notices(&s);
    for round in ["one", "two"] {
        s.routine("c1", round);
        fails(&mut s, &sid);
    }
    assert_eq!(failing(&s), None);
    s.routine("c1", "three");
    fails(&mut s, &sid);
    assert_eq!(
        failing(&s).as_deref(),
        Some("3 automatic turns in a row failed")
    );
    // Neither another round, a module's evidence nor another conversation's
    // request goes on, or lifts it.
    let round = s.routine("c1", "four");
    let evidence = s.say_as(
        "c1",
        "the build ended",
        Surface::Internal,
        InputKind::Text,
        Author::Module { name: "ci".into() },
        Audience::Everyone,
    );
    let request = s.request_from("c1", "the request", session());
    s.advance(20 * 60 * 1000);
    assert!(s.take_prepare(&sid).is_none(), "served while held");
    assert_eq!(notices(&s), told + 1, "told once");
    let held = s.core.holding(&c("c1")).expect("held");
    assert_eq!((held.kind, held.waiting), (HoldKind::FailedTurns, 1));
    // A person's message is served first, and nothing was lost.
    let message = s.say("c1", "try now");
    assert_eq!(failing(&s), None);
    let mut served = Vec::new();
    while let Some((turn, inputs)) = s.take_prepare(&sid) {
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        served.extend(inputs.iter().map(|i| i.original.clone()));
        s.complete(&sid, &turn, "done");
    }
    assert_eq!(served[0], message);
    for o in [round, evidence, request] {
        assert!(served.contains(&o), "{o:?} was lost");
    }
    assert_eq!(notices(&s), told + 1);
}

/// The person's own failed turn does not hold the next automatic one, a
/// success in between ends the streak, and the quota has a wait of its own.
#[test]
fn a_person_a_success_and_the_quota_are_no_streak() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    for _ in 0..4 {
        s.say("c1", "again");
        fails(&mut s, &sid);
    }
    assert_eq!(failing(&s), None);
    for _ in 0..2 {
        s.routine("c1", "round");
        fails(&mut s, &sid);
    }
    s.routine("c1", "round");
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "done");
    for _ in 0..2 {
        s.routine("c1", "round");
        fails(&mut s, &sid);
    }
    assert_eq!(failing(&s), None);
    for _ in 0..3 {
        s.routine("c1", "round");
        let (turn, _) = s.start(&sid);
        s.outcome(
            &sid,
            &turn,
            TurnResult::interrupted(InterruptCause::QuotaAfterWork { observed_spend: 1 }),
        );
    }
    assert_eq!(failing(&s), None);
}

fn rounds_fail(s: &mut Sim, sid: &SessionId, n: usize) {
    for _ in 0..n {
        s.routine("c1", "round");
        fails(s, sid);
    }
}

/// #1989 review: heartbeats go on while the loop brake holds a conversation,
/// and their failures open the other hold, told too. Neither lifts the other.
#[test]
fn the_loop_brake_and_the_hold_for_failures_are_apart() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert!(ask(&mut s, &sid).is_err());
    assert!(paused(&s).is_some());
    let told = notices(&s);
    rounds_fail(&mut s, &sid, 3);
    assert!(paused(&s).is_some() && failing(&s).is_some());
    assert_eq!(notices(&s), told + 1, "the failures are told as well");
    s.routine("c1", "round");
    assert!(s.take_prepare(&sid).is_none(), "served while held");
    // Another conversation's question is served, and its success ends the
    // hold for failures alone, with no word of a person.
    s.say_as(
        "c1",
        "how is it going?",
        Surface::Internal,
        InputKind::Text,
        Author::Conversation { id: c("c2") },
        Audience::Everyone,
    );
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "well");
    assert!(failing(&s).is_none(), "a success lifts it");
    assert!(paused(&s).is_some(), "and not the loop brake");
    assert!(
        s.take_prepare(&sid).is_some(),
        "the round that waited goes on"
    );
    s.exit(&sid);
    s.boot(&sid);

    // The other way: something new from outside lifts the loop brake alone.
    s.say("c1", "both");
    assert!(failing(&s).is_none() && paused(&s).is_none());
}

#[test]
fn a_modules_evidence_lifts_the_loop_brake_and_not_the_hold_for_failures() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert!(ask(&mut s, &sid).is_err());
    rounds_fail(&mut s, &sid, 3);
    s.say_as(
        "c1",
        "the build ended",
        Surface::Internal,
        InputKind::Text,
        Author::Module { name: "ci".into() },
        Audience::Everyone,
    );
    assert!(paused(&s).is_none() && failing(&s).is_some());
    assert!(s.take_prepare(&sid).is_none());
}

/// A turn the core cut because it showed no sign of work failed. One of a
/// person begins the streak anew however it ends, and so does their Resume.
#[test]
fn silent_turns_count_and_a_person_begins_anew() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    let stopped = |s: &mut Sim| {
        let (turn, _) = s.start(&sid);
        s.advance(config().turn_deadline_ms + 1_000);
        s.outcome(
            &sid,
            &turn,
            TurnResult::interrupted(InterruptCause::Requested),
        );
    };
    rounds_fail(&mut s, &sid, 2);
    // By the quota, which is no failure: the two before are forgotten.
    s.say("c1", "again");
    let (turn, _) = s.start(&sid);
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::QuotaAfterWork { observed_spend: 1 }),
    );
    for _ in 0..2 {
        s.routine("c1", "round");
        stopped(&mut s);
    }
    assert_eq!(failing(&s), None);
    s.routine("c1", "round");
    stopped(&mut s);
    assert!(failing(&s).is_some());
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    assert_eq!(failing(&s), None);
    rounds_fail(&mut s, &sid, 2);
    assert_eq!(failing(&s), None, "the old failures counted");
}

fn back(s: &Sim) -> usize {
    let all = s.obs().deliveries;
    all.iter()
        .filter(|d| d.kind == DeliveryKind::Notice && d.text.starts_with("Going on again"))
        .count()
}

fn retry_at(s: &Sim) -> Option<u64> {
    let mut all = s.obs().conversations.into_iter();
    all.find(|v| v.id == c("c1"))?
        .failures_retry_at
        .map(|t| t.0)
}

const MINUTE: u64 = 60 * 1000;

/// Every notice, whatever it says.
fn every_notice(s: &Sim) -> Vec<String> {
    let all = s.obs().deliveries.into_iter();
    all.filter(|d| d.kind == DeliveryKind::Notice)
        .map(|d| d.text)
        .collect()
}

/// What the hold says it does by itself.
fn trial_told(s: &Sim) -> String {
    let mut all = s.obs().conversations.into_iter();
    all.find(|v| v.id == c("c1"))
        .and_then(|v| v.failures_trial)
        .unwrap_or_default()
}

/// A person heard and answered, then three failed rounds.
fn held_after_rounds(s: &mut Sim) -> SessionId {
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hi");
    rounds_fail(s, &sid, 3);
    assert!(failing(s).is_some());
    sid
}

/// A failure that ends by itself needs no person: one thing that waits is
/// tried, later after each failure, also after a restart, with no word of the
/// failed trials. The one that completes lets the rest go on, told once.
#[test]
fn a_held_conversation_tries_one_thing_now_and_then() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::reopen(&path, limited(), caps(), 1_000_000);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hi");
    let told = notices(&s);
    rounds_fail(&mut s, &sid, 3);
    let waiting: Vec<_> = (0..7)
        .map(|n| s.routine("c1", &format!("waits {n}")))
        .collect();
    let notices_then = every_notice(&s);
    for (n, wait) in [30, 60, 120, 360, 360].into_iter().enumerate() {
        if n == 2 {
            let now = s.now;
            drop(s);
            s = Sim::reopen(&path, limited(), caps(), now);
            s.boot(&sid);
        }
        s.advance(wait * MINUTE - 5 * MINUTE);
        assert!(s.take_prepare(&sid).is_none(), "trial {n} came early");
        s.advance(5 * MINUTE);
        let (turn, inputs) = s
            .take_prepare(&sid)
            .unwrap_or_else(|| panic!("no trial {n}"));
        let tried: Vec<_> = inputs.iter().map(|i| i.original.clone()).collect();
        assert_eq!(tried, [waiting[n].clone()], "one, the first");
        assert!(retry_at(&s) > Some(s.now), "no other is due while it runs");
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        s.outcome(&sid, &turn, TurnResult::Uncertain);
        s.exit(&sid);
        s.boot(&sid);
        assert!(failing(&s).is_some());
    }
    assert_eq!(every_notice(&s), notices_then, "a failed trial was told");
    s.advance(360 * MINUTE);
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "done");
    assert_eq!((failing(&s), retry_at(&s)), (None, None));
    assert_eq!((notices(&s), back(&s)), (told + 1, 1));
    let now = every_notice(&s);
    assert_eq!(now.len(), notices_then.len() + 1);
    assert!(
        now.last().unwrap().contains("Tried meanwhile and cut: 5."),
        "{now:?}"
    );
    let (_, inputs) = s.take_prepare(&sid).expect("the rest goes on");
    assert_eq!(inputs[0].original, waiting[6]);
}

/// A trial passes no Stop, nor the loop brake, and lifts neither.
#[test]
fn a_trial_passes_no_stop_and_no_other_brake() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hi");
    rounds_fail(&mut s, &sid, 3);
    s.routine("c1", "waits");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.advance(600 * MINUTE);
    assert!(s.take_prepare(&sid).is_none(), "tried under a Stop");
    assert!(failing(&s).is_some());

    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert!(ask(&mut s, &sid).is_err());
    rounds_fail(&mut s, &sid, 3);
    s.request_from("c1", "the request", session());
    s.advance(600 * MINUTE);
    assert!(s.take_prepare(&sid).is_none(), "tried past the loop brake");
    assert!(paused(&s).is_some() && failing(&s).is_some());
}

/// A trial that meets the quota waits for its reset, and not the next step.
#[test]
fn a_trial_that_meets_the_quota_waits_for_its_reset() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    rounds_fail(&mut s, &sid, 3);
    s.routine("c1", "waits");
    s.advance(30 * MINUTE);
    let (turn, _) = s.take_prepare(&sid).expect("a trial");
    let reset = s.t().plus(200 * MINUTE);
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: Some(reset),
        },
    );
    assert_eq!(retry_at(&s), Some(reset.0));
    s.advance(190 * MINUTE);
    assert!(s.take_prepare(&sid).is_none());
    s.advance(11 * MINUTE);
    assert!(s.take_prepare(&sid).is_some());
}

/// With nothing in the queue the trial is the goal's next step, and its
/// success lets the goal go on. A goal its person paused is not tried.
#[test]
fn a_trial_is_the_goals_when_nothing_else_waits() {
    for pause in [false, true] {
        let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
        let sid = with_goal(&mut s);
        s.exit(&sid);
        s.boot(&sid);
        for n in 0..3 {
            s.advance(10 * MINUTE);
            let (turn, _) = s
                .take_prepare(&sid)
                .unwrap_or_else(|| panic!("no step {n}"));
            let all = s.obs().turns;
            assert!(all.iter().any(|t| t.id == turn && t.continuation));
            let refused = TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Unavailable,
                reset: None,
            };
            s.outcome(&sid, &turn, refused);
            s.exit(&sid);
            s.boot(&sid);
        }
        assert!(failing(&s).is_some());
        if pause {
            let t = s.t();
            s.core.pause_goal(t, &c("c1"), &human()).unwrap();
        }
        assert!(s.take_prepare(&sid).is_none());
        s.advance(31 * MINUTE);
        let trial = s.take_prepare(&sid);
        assert_eq!(trial.is_some(), !pause);
        let Some((turn, _)) = trial else { continue };
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        s.complete(&sid, &turn, "a step");
        assert_eq!(failing(&s), None);
        s.advance(MINUTE);
        assert!(s.take_prepare(&sid).is_some(), "the goal goes on");
    }
}

/// #1989 review: a trial withdrawn before it began, because its worker died
/// or the core did, is followed by another.
#[test]
fn a_withdrawn_trial_is_followed_by_another() {
    for core_dies in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::reopen(&path, limited(), caps(), 1_000_000);
        let sid = held_after_rounds(&mut s);
        let round = s.routine("c1", "waits");
        for _ in 0..3 {
            s.advance(31 * MINUTE);
            let (_, inputs) = s.take_prepare(&sid).expect("a trial");
            assert_eq!(inputs[0].original, round);
            if core_dies {
                let now = s.now;
                drop(s);
                s = Sim::reopen(&path, limited(), caps(), now);
            } else {
                s.exit(&sid);
            }
            s.boot(&sid);
            assert!(s.take_prepare(&sid).is_none(), "tried again at once");
            assert!(failing(&s).is_some() && retry_at(&s) > Some(s.now));
        }
        s.advance(31 * MINUTE);
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "done");
        assert_eq!(failing(&s), None);
    }
}

/// #1989 review: however a trial fails, nothing is told until the hold ends:
/// a goal's step with no known end, a turn the core cut, a quota after work.
#[test]
fn no_failed_trial_is_told_however_it_fails() {
    // A step of the goal.
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
    let sid = goal_held(&mut s);
    let before = every_notice(&s);
    s.advance(31 * MINUTE);
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    s.exit(&sid);
    s.boot(&sid);
    assert_eq!(every_notice(&s), before);
    assert!(trial_told(&s).contains("it tries its goal's next step"));
    // The next round goes, and with it the hold; what was cut is told then.
    s.routine("c1", "a round");
    s.advance(61 * MINUTE);
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "done");
    let now = every_notice(&s);
    assert_eq!(now.len(), before.len() + 1);
    let last = now.last().unwrap();
    assert!(last.contains("cut: 1.") && !last.contains("after your next message"));
    s.advance(MINUTE);
    let (_, inputs) = s.take_prepare(&sid).expect("the goal goes on too");
    assert!(inputs[0].text.contains("was cut"), "{inputs:?}");

    // A turn the core cut for its silence, and one the quota cut.
    let mut s = sim(caps());
    let sid = held_after_rounds(&mut s);
    let before = every_notice(&s);
    s.routine("c1", "silent");
    s.routine("c1", "costly");
    s.advance(31 * MINUTE);
    let (turn, _) = s.start(&sid);
    s.advance(config().turn_deadline_ms + 1_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    s.advance(61 * MINUTE);
    let (turn, _) = s.start(&sid);
    let spent = InterruptCause::QuotaAfterWork { observed_spend: 1 };
    s.outcome(&sid, &turn, TurnResult::interrupted(spent));
    assert_eq!(every_notice(&s), before);
    // A person lifts it: they are told, once, of what was cut.
    s.say("c1", "are you there?");
    let now = every_notice(&s);
    assert_eq!(now.len(), before.len() + 1);
    assert!(now.last().unwrap().contains("cut: 2."), "{now:?}");
}

/// A conversation held for three refused steps of its goal, with nothing in
/// the queue.
fn goal_held(s: &mut Sim) -> SessionId {
    let sid = with_goal(s);
    steps_refused(s, &sid);
    sid
}

fn steps_refused(s: &mut Sim, sid: &SessionId) {
    s.exit(sid);
    s.boot(sid);
    for n in 0..3 {
        s.advance(20_000);
        let (turn, _) = s.take_prepare(sid).unwrap_or_else(|| panic!("no step {n}"));
        let refused = TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Unavailable,
            reset: None,
        };
        s.outcome(sid, &turn, refused);
        s.exit(sid);
        s.boot(sid);
    }
    assert!(failing(s).is_some());
}

/// #1989 review: the hold promises a trial only where there is one, and says
/// what it waits for where there is none.
#[test]
fn the_hold_says_what_it_tries_or_why_nothing() {
    // Its goal.
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
    goal_held(&mut s);
    assert!(trial_told(&s).starts_with("it tries its goal's next step at "));
    let notice = every_notice(&s).pop().unwrap();
    assert!(
        notice.contains("Meanwhile it tries its goal's next step at "),
        "{notice}"
    );
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    assert!(trial_told(&s).starts_with("nothing is tried: its goal is paused"));
    s.routine("c1", "a round");
    assert!(trial_told(&s).starts_with("it tries one thing that waits at "));

    // Nothing at all, and then a round.
    let mut s = sim(caps());
    held_after_rounds(&mut s);
    assert!(
        trial_told(&s).starts_with("nothing waits, and the next thing that comes is tried at ")
    );
    let notice = every_notice(&s).pop().unwrap();
    assert!(notice.contains("Meanwhile nothing waits, and"), "{notice}");

    // A step kept for reconciliation, before the streak.
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
    let sid = with_goal(&mut s);
    s.exit(&sid);
    s.boot(&sid);
    s.advance(MINUTE);
    let (turn, _) = s.start(&sid);
    let spent = InterruptCause::QuotaAfterWork { observed_spend: 1 };
    s.outcome(&sid, &turn, TurnResult::interrupted(spent));
    rounds_fail(&mut s, &sid, 3);
    let notice = every_notice(&s).pop().unwrap();
    assert!(
        notice.contains("Meanwhile nothing is tried: its goal waits for your message"),
        "{notice}"
    );

    // The loop brake as well.
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert!(ask(&mut s, &sid).is_err());
    rounds_fail(&mut s, &sid, 3);
    s.request_from("c1", "the request", session());
    assert_eq!(
        trial_told(&s),
        "nothing is tried: the loop brake holds what waits"
    );
}

/// While a trial runs, what the hold keeps is not steered into it.
#[test]
fn nothing_held_joins_a_running_trial() {
    let limits = CoreConfig {
        failure_trials_ms: vec![MINUTE],
        consultation_deadline_ms: 1_000 * MINUTE,
        ..config()
    };
    let mut s = Sim::with(limits, Store::memory().unwrap(), caps());
    let sid = with_goal(&mut s);
    let other = consultable(&mut s);
    s.say("c1", "ask them");
    let (turn, _) = s.start(&sid);
    consult(&mut s, &sid, &turn);
    s.complete(&sid, &turn, "asked");
    steps_refused(&mut s, &sid);
    s.advance(MINUTE + 1_000);
    let (turn, _) = s.start(&sid);
    let all = s.obs().turns;
    let trial = all.iter().find(|t| t.id == turn).unwrap();
    assert!(trial.continuation, "{trial:?}");
    s.serve(&other, "their answer");
    s.advance(1_000);
    let joined = s.take_request(&sid, |r| matches!(r, Request::Steer { .. }));
    assert!(joined.is_none(), "{joined:?}");
}

/// A round that a trial tries and that ends with nothing known.
fn trial_cut(s: &mut Sim, sid: &SessionId) {
    s.routine("c1", "tried");
    s.advance(400 * MINUTE);
    let (turn, _) = s.start(sid);
    s.outcome(sid, &turn, TurnResult::Uncertain);
    s.exit(sid);
    s.boot(sid);
}

fn told_cut(s: &Sim, n: usize) -> usize {
    let words = format!("Tried meanwhile and cut: {n}.");
    let all = every_notice(s).into_iter();
    all.filter(|t| t.contains(&words)).count()
}

/// #1989 review: whatever ends the hold, what its trials left cut is told
/// once: a message, a Resume, a turn that completes; also after a restart.
#[test]
fn what_the_trials_cut_is_told_however_the_hold_ends() {
    for way in ["message", "resume", "success", "writer"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::reopen(&path, config(), caps(), 1_000_000);
        let sid = held_after_rounds(&mut s);
        trial_cut(&mut s, &sid);
        trial_cut(&mut s, &sid);
        let before = every_notice(&s);
        let now = s.now;
        drop(s);
        let mut s = Sim::reopen(&path, config(), caps(), now);
        s.boot(&sid);
        match way {
            "message" => {
                s.say("c1", "hello?");
            }
            "resume" => {
                let t = s.t();
                s.core.stop(t, &c("c1"), &human()).unwrap();
                s.drain();
                assert_eq!(told_cut(&s, 2), 0, "still held");
                s.core.resume(t, &c("c1")).unwrap();
                s.drain();
            }
            "success" => {
                s.routine("c1", "goes well");
                s.advance(400 * MINUTE);
                s.serve(&sid, "done");
            }
            _ => {
                s.say_as(
                    "c1",
                    "typed in the session",
                    Surface::Internal,
                    InputKind::Text,
                    Author::ExternalWriter {
                        label: "terminal".into(),
                    },
                    Audience::Everyone,
                );
            }
        }
        assert_eq!(failing(&s), None, "{way}");
        assert_eq!(told_cut(&s, 2), 1, "{way}: {:?}", every_notice(&s));
        let own = every_notice(&s).len() - before.len();
        // The Stop has a notice of its own.
        assert_eq!(
            own,
            1 + usize::from(way == "resume"),
            "{way}: {:?}",
            every_notice(&s)
        );
        s.say("c1", "and now");
        s.advance(MINUTE);
        assert_eq!(told_cut(&s, 2), 1, "{way}: told again");
    }
}

/// #1989 review: where nobody wrote yet there is nowhere to tell it: it is
/// owed until the first message, also when a turn that completed had ended
/// the hold before.
#[test]
fn what_the_trials_cut_waits_for_a_place_to_be_told() {
    for success in [false, true] {
        let mut s = sim(caps());
        let sid = s.conversation("c1", "alpha");
        rounds_fail(&mut s, &sid, 3);
        trial_cut(&mut s, &sid);
        if success {
            s.routine("c1", "goes well");
            s.advance(400 * MINUTE);
            s.serve(&sid, "done");
            assert_eq!(failing(&s), None);
        }
        assert!(every_notice(&s).is_empty());
        s.say("c1", "hello, is there anybody?");
        assert_eq!(failing(&s), None);
        assert_eq!(told_cut(&s, 1), 1, "{:?}", every_notice(&s));
        s.say("c1", "and now");
        assert_eq!(told_cut(&s, 1), 1, "told again");
    }
}

/// #1989 review: a trial cut at the limit of a whole turn is neither a
/// failure nor a success, and what it left cut is owed as well, of a round and
/// of a goal's step. The next trial comes after the wait, not at once.
#[test]
fn a_trial_cut_at_the_whole_limit_is_owed_and_the_next_one_waits() {
    for goal in [false, true] {
        let limits = CoreConfig {
            turn_max_ms: 45 * MINUTE,
            turn_deadline_ms: 30 * MINUTE,
            ..config()
        };
        let mut s = Sim::with(limits, Store::memory().unwrap(), caps());
        let sid = if goal {
            goal_held(&mut s)
        } else {
            let sid = held_after_rounds(&mut s);
            s.routine("c1", "long");
            sid
        };
        let before = every_notice(&s);
        s.advance(31 * MINUTE);
        let (turn, _) = s.start(&sid);
        s.advance(25 * MINUTE);
        s.event(&sid, AdapterEvent::Silent { turn: turn.clone() });
        s.advance(21 * MINUTE);
        s.outcome(
            &sid,
            &turn,
            TurnResult::interrupted(InterruptCause::Requested),
        );
        assert_eq!(every_notice(&s), before, "a trial is not told");
        assert!(failing(&s).is_some());
        let next = s.routine("c1", "next");
        s.advance(25 * MINUTE);
        assert!(s.take_prepare(&sid).is_none(), "tried again at once");
        s.advance(6 * MINUTE);
        let (_, inputs) = s.take_prepare(&sid).expect("the next trial");
        assert_eq!(inputs[0].original, next);
        s.say("c1", "hello?");
        assert_eq!(told_cut(&s, 1), 1, "{:?}", every_notice(&s));
    }
}

/// #2189: the answer may come out of a loudspeaker that the microphone hears.
/// A turn on what was heard counts; past the bound the next one waits, the
/// conversation says so once, and only a person's message lets it go on.
#[test]
fn what_is_heard_is_answered_up_to_the_bound_and_the_conversation_says_so() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    for n in 0..LIMIT {
        s.hear("c1", &format!("call {n}"));
        s.serve(&sid, "here");
    }
    assert_eq!((paused(&s), notices(&s)), (None, 0), "nothing waits yet");
    let waits = s.hear("c1", "one call more");
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "it went on");
    let reason = "3 turns on what a microphone heard, with no message of a person";
    assert_eq!((paused(&s).as_deref(), notices(&s)), (Some(reason), 1));
    s.hear("c1", "and another");
    s.advance(60_000);
    assert_eq!(notices(&s), 1, "it is said once");
    // An alert is heard of all the same, and lifts nothing.
    s.routine("c1", "[attention] alert");
    s.serve(&sid, "noted");
    // Nor does what its own work brings.
    s.module("c1", "CI finished: green");
    s.serve(&sid, "ok");
    assert_eq!((paused(&s).as_deref(), notices(&s)), (Some(reason), 1));
    assert_eq!(s.outcome_of(&waits), "queued");
    s.say("c1", "it is me");
    s.serve(&sid, "hello");
    assert_eq!(paused(&s), None);
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("one call more"));
    s.complete(&sid, &turn, "here");
}

/// #2189: who gave something says which it is, and never its id: what was heard,
/// an alert and a word of the core's own ledger under one text are three, in any
/// order, and each given again is the one that there was. So it is after a restart,
/// and where an earlier release wrote them again and lost who gave one.
#[test]
fn the_same_id_of_two_producers_is_two_things_in_any_order() {
    let dir = tempfile::tempdir().unwrap();
    let config = || CoreConfig {
        adapter: daimon_core::contract::AdapterConfig::default(),
        ..limited()
    };
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [1, 0, 2]] {
        let path = dir.path().join(format!("{order:?}.sqlite"));
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        s.conversation("c1", "alpha");
        let give = |s: &mut Sim, who: usize| {
            let name = [
                "heard, on somebody else's words",
                "alerts",
                "session_request",
            ][who];
            let heard = serde_json::json!({"chat_type": null, "raw": null, "heard": {"place": "kitchen", "microphone": "table", "at": 1}});
            let t = s.t();
            let incoming = daimon_core::engine::Incoming {
                conversation: c("c1"),
                author: Author::Module { name: name.into() },
                surface: Surface::Internal,
                kind: InputKind::Text,
                text: name.into(),
                attachments: Vec::new(),
                return_address: daimon_core::model::ReturnAddress {
                    surface: Surface::Internal,
                    conversation: "c1".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some("gone_back:c-e0000000004".into()),
                envelope: (who == 0).then(|| serde_json::from_value(heard).unwrap()),
                wake: daimon_core::model::WakeClass::Routine,
            };
            let before = s.core.received_before(&incoming).cloned();
            let got = s.core.receive(t, incoming).unwrap();
            assert_eq!(before, got.duplicate.then(|| got.original.clone()));
            got
        };
        let first: Vec<_> = order.iter().map(|who| give(&mut s, *who)).collect();
        assert!(first.iter().all(|r| !r.duplicate), "{order:?}: {first:?}");
        for after in ["now", "a restart", "an earlier release"] {
            if after == "an earlier release" {
                let t = s.t();
                s.core.stop(t, &c("c1"), &human()).unwrap();
                s.core.set_heard_aside(t).unwrap();
            }
            if after != "now" {
                let now = s.now + 10;
                drop(s);
                if after == "an earlier release" {
                    written_before(&path, "original");
                }
                s = Sim::reopen(&path, config(), caps(), now);
                let t = s.t();
                s.core.serves_again(t).unwrap();
            }
            for (who, first) in order.iter().zip(&first) {
                let again = give(&mut s, *who);
                assert!(
                    again.duplicate && again.original == first.original,
                    "{after} {order:?} {who}"
                );
            }
        }
        assert_eq!(s.core.originals().count(), 3);
    }
}

/// #2189: what joins the turn that answers another counts as one with its own:
/// a loudspeaker heard by its microphone does not go on for ever in one turn.
#[test]
fn what_is_heard_and_joins_a_turn_counts_too() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    s.hear("c1", "a call");
    let (turn, _) = s.start(&sid);
    let steer = |s: &mut Sim| s.take_request(&sid, |r| matches!(r, Request::Steer { .. }));
    for _ in 1..LIMIT {
        s.hear("c1", "its echo");
        let Some(Request::Steer { input, .. }) = steer(&mut s) else {
            panic!("it does not join");
        };
        let event = AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        };
        s.event(&sid, event);
    }
    let waits = s.hear("c1", "its echo");
    assert!(steer(&mut s).is_none(), "it went on");
    s.complete(&sid, &turn, "here");
    assert!(s.take_prepare(&sid).is_none(), "it went on");
    assert_eq!(s.outcome_of(&waits), "queued");
}

/// A goal paused by the brake leaves what is heard answered, as an alert is;
/// when that reaches its own bound the conversation says that too.
#[test]
fn what_is_heard_is_never_mute_under_another_pause() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let goal = paused(&s);
    assert!(goal.is_some());
    for _ in 0..LIMIT {
        s.hear("c1", "a call");
        s.serve(&sid, "here");
    }
    assert_eq!((paused(&s), notices(&s)), (goal, 1));
    s.hear("c1", "one more");
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none());
    assert_eq!(notices(&s), 2);
    assert!(paused(&s).unwrap().contains("microphone"));
}

/// #2189: in the conversation made to speak with the being the door counts what
/// is heard, by the hour and the day: it spends nothing here. What comes past
/// that is kept, which is said once, until a person writes or there is room.
#[test]
fn what_its_door_counted_spends_no_turn_and_waits_only_past_its_cap() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    for n in 0..3 * LIMIT {
        s.hear_counted("c1", &format!("call {n}"), false);
        s.serve(&sid, "here");
    }
    assert_eq!((paused(&s), notices(&s)), (None, 0));
    let kept_notices = |s: &Sim| {
        let told = s.obs().deliveries.into_iter().map(|d| d.text);
        told.filter(|t| t.starts_with("Kept: what the microphones hear"))
            .count()
    };
    for (release, person) in [("there is room", false), ("it is me", true)] {
        let told = kept_notices(&s);
        let kept = s.hear_counted("c1", "past it", true);
        s.hear_counted("c1", "past it too", true);
        s.advance(60_000);
        assert!(s.take_prepare(&sid).is_none(), "it went on");
        assert_eq!(
            (paused(&s), kept_notices(&s)),
            (None, told + 1),
            "said once"
        );
        assert_eq!(s.outcome_of(&kept), "queued");
        // What its own work brings goes on, and frees nothing.
        s.module("c1", "CI finished: green");
        s.serve(&sid, "ok");
        assert_eq!(s.outcome_of(&kept), "queued");
        if person {
            s.say("c1", release);
        } else {
            s.hear_counted("c1", release, false);
        }
        for _ in 0..2 {
            if s.outcome_of(&kept) != "settled" {
                s.serve(&sid, "yes");
            }
        }
        assert_eq!(s.outcome_of(&kept), "settled", "{release}");
    }
}

/// The documents of a kind, as an earlier release reads them.
fn docs(path: &std::path::Path, kind: &str) -> Vec<serde_json::Value> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut all = db
        .prepare("SELECT body FROM docs WHERE kind = ?1 ORDER BY id")
        .unwrap();
    let rows = all.query_map([kind], |r| r.get::<_, String>(0)).unwrap();
    rows.map(|b| serde_json::from_str(&b.unwrap()).unwrap())
        .collect()
}

/// What a release that does not know `heard` makes of a document that it writes
/// again.
fn written_before(path: &std::path::Path, kind: &str) {
    let db = rusqlite::Connection::open(path).unwrap();
    for mut doc in docs(path, kind) {
        let before = doc.clone();
        for (at, lost) in [
            ("/envelope", "heard"),
            ("/automatic", "heard"),
            ("/automatic", "heard_past"),
            ("", "aloud"),
        ] {
            if let Some(of) = doc.pointer_mut(at).and_then(|d| d.as_object_mut()) {
                of.remove(lost);
            }
        }
        db.execute(
            "UPDATE docs SET body = ?1 WHERE kind = ?2 AND body = ?3",
            [doc.to_string(), kind.into(), before.to_string()],
        )
        .unwrap();
    }
}

/// #2189: a release that does not know what was heard finds none of it waiting,
/// whatever it writes again loses nothing for good, and what was past its limit
/// is past it here again, until a person writes.
#[test]
fn what_was_heard_is_not_there_for_an_earlier_release_and_comes_back_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let config = || CoreConfig {
        adapter: daimon_core::contract::AdapterConfig::default(),
        ..limited()
    };
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let answered = s.hear_counted("c1", "one call", false);
    s.serve(&sid, "here");
    let kept = s.hear_counted("c1", "past it", true);
    s.advance(60_000);
    let seen = |s: &Sim| serde_json::to_value(s.original(&kept)).unwrap();
    let before = seen(&s);
    let told = notices_all(&s);
    drop(s);
    let whole = docs(&path, "original");
    assert_eq!(whole.len(), 2);

    let mut s = Sim::reopen(&path, config(), caps(), 100_000);
    assert!(s.core.owes_heard_aside());
    for _ in 0..2 {
        let t = s.t();
        s.core.set_heard_aside(t).unwrap();
        assert!(!s.core.owes_heard_aside());
    }
    // Nothing goes on here until it is back, nor is that said.
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none());
    drop(s);
    let there = docs(&path, "original");
    assert_eq!(there.len(), 1, "it would take it: {there:?}");
    assert_eq!(there[0]["id"], answered.0);
    for kind in ["original", "conversation", "delivery"] {
        written_before(&path, kind);
    }

    let mut s = Sim::reopen(&path, config(), caps(), 200_000);
    let t = s.t();
    s.core.serves_again(t).unwrap();
    assert_eq!(seen(&s), before);
    assert_eq!(notices_all(&s), told, "it is not said again");
    assert!(docs(&path, "heard_aside").is_empty());
    let same = docs(&path, "original");
    let origin = |all: &[serde_json::Value]| {
        let of = all.iter().map(|o| o["envelope"]["heard"].clone());
        of.collect::<Vec<_>>()
    };
    assert_eq!(origin(&same), origin(&whole));
    s.advance(60_000);
    s.boot(&sid);
    assert!(s.take_prepare(&sid).is_none(), "its limit was let go of");
    s.say("c1", "it is me");
    for _ in 0..2 {
        if s.outcome_of(&kept) != "settled" {
            s.serve(&sid, "yes");
        }
    }
    assert_eq!(s.outcome_of(&kept), "settled");
}

fn notices_all(s: &Sim) -> usize {
    (s.obs().deliveries.iter())
        .filter(|d| d.kind == DeliveryKind::Notice)
        .count()
}

/// #2189: one that a turn has is not set aside: nothing is changed then. A
/// person closes it where its turn cannot end, and that is the way out.
#[test]
fn what_was_heard_and_a_turn_has_ends_first_or_a_person_closes_it() {
    let mut s = sim(caps());
    let sid = s.conversation("c1", "alpha");
    let one = s.hear("c1", "one call");
    s.start(&sid);
    assert_eq!(s.core.heard_begun(), [(c("c1"), one.clone())]);
    let t = s.t();
    let no = s.core.set_heard_aside(t).unwrap_err().to_string();
    assert!(no.contains(&one.0) && no.contains("is open"), "{no}");
    assert!(s.core.owes_heard_aside());
    let t = s.t();
    let closed = s.core.close_projects(t, "it does not start").unwrap();
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert!(s.core.heard_begun().is_empty());
    let t = s.t();
    s.core.set_heard_aside(t).unwrap();
    s.core.serves_again(t).unwrap();
    assert!(s.original(&one).heard.is_some());
    assert_eq!(s.outcome_of(&one), "interrupted");
}
