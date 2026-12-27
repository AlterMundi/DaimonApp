//! A request that is held until its conditions hold (`c-holds`): decided by
//! the core with no model turn, sent once, and told once when it is not sent.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, HoldCondition, Request,
};
use daimon_core::engine::Watch;
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    CommissionState, ConsultScope, Consultation, ConsultationState, ReportState, Visibility,
};
use daimon_core::{CoreConfig, Store};

const HOUR: u64 = 3_600_000;
const MARK: &str = "/w/ready";

/// c1 with its turn open, able to ask c2 (here) and c9 (outside).
fn sim(store: Store) -> (Sim, SessionId, SessionId, TurnId) {
    let mut s = Sim::with(outside(), store, caps());
    let one = s.conversation("c1", "alpha");
    let two = s.conversation("c2", "beta");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "ask when it is time");
    let (turn, _) = s.start(&one);
    (s, one, two, turn)
}

fn outside() -> CoreConfig {
    CoreConfig {
        outside_consult: true,
        ..config()
    }
}

fn call(s: &mut Sim, sid: &SessionId, turn: &TurnId, op: ControllerOp) -> ControllerReply {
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
        other => panic!("no reply: {other:?}"),
    }
}

fn held(to: &str, when: Vec<HoldCondition>) -> ControllerOp {
    ControllerOp::HeldConsult {
        project: None,
        to: c(to),
        question: "review it".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
        when,
        until_ms: HOUR,
    }
}

fn hold(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str, when: Vec<HoldCondition>) -> String {
    match call(s, sid, turn, held(to, when)) {
        ControllerReply::Ok {
            consultation: Some(id),
            note: Some(note),
            ..
        } => {
            assert!(note.contains(&id.0), "{note}");
            id.0
        }
        other => panic!("not held: {other:?}"),
    }
}

fn ask(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str) -> String {
    let op = ControllerOp::Consult {
        project: None,
        to: c(to),
        question: "first this".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
    };
    match call(s, sid, turn, op) {
        ControllerReply::Ok {
            consultation: Some(id),
            ..
        } => id.0,
        other => panic!("not asked: {other:?}"),
    }
}

fn close(s: &mut Sim, sid: &SessionId, turn: &TurnId, id: &str, state: ReportState) {
    let op = ControllerOp::Report {
        commission: id.into(),
        state,
        text: "so it is".into(),
    };
    let reply = call(s, sid, turn, op);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

fn mark() -> HoldCondition {
    HoldCondition::File { path: MARK.into() }
}

fn after(id: &str, any: bool) -> HoldCondition {
    HoldCondition::Commission {
        commission: id.into(),
        any,
    }
}

/// The host's look at the mark, as long as one is asked for.
fn look(s: &mut Sim, there: bool) {
    s.advance(0);
    while let Some((conversation, check, watch)) = s.watches.pop() {
        assert!(matches!(watch, Watch::File { .. }), "{watch:?}");
        let t = s.t();
        let found = there.then(|| format!("{MARK} is there"));
        s.core.watched(t, &conversation, check, Ok(found)).unwrap();
        s.drain();
        s.advance(0);
        if !there {
            return;
        }
    }
}

fn get(s: &Sim, id: &str) -> Consultation {
    let all = s.obs().consultations;
    all.into_iter().find(|x| x.id.0 == id).expect("kept")
}

/// What c1 was told of a held request.
fn told(s: &Sim) -> Vec<String> {
    let all = s.obs().originals;
    all.into_iter()
        .filter(|o| o.conversation == c("c1") && o.text.contains("was not sent"))
        .map(|o| o.text)
        .collect()
}

/// How often c2 was asked; a reminder of it is not the request.
fn asked_c2(s: &Sim) -> usize {
    let all = s.obs().originals;
    all.iter()
        .filter(|o| o.conversation == c("c2") && o.text == "review it")
        .count()
}

fn waiting_to_run(s: &Sim) -> bool {
    s.sent
        .iter()
        .any(|(_, r)| matches!(r, Request::Prepare { .. }))
}

#[test]
fn it_is_sent_once_when_all_of_its_conditions_hold_with_no_turn_of_the_asker() {
    let (mut s, one, two, turn) = sim(Store::memory().unwrap());
    let human = s.obs().originals[0].id.clone();
    let id = hold(
        &mut s,
        &one,
        &turn,
        "c2",
        vec![HoldCondition::Time { after_ms: 60_000 }, mark()],
    );
    s.complete(&one, &turn, "it will be asked");
    look(&mut s, true);
    assert_eq!((asked_c2(&s), get(&s, &id).to), (0, c("c1")), "one of two");
    assert!(!waiting_to_run(&s));
    s.advance(61_000);
    let sent = get(&s, &id);
    assert_eq!((asked_c2(&s), &sent.to), (1, &c("c2")));
    assert!(sent.held().is_none() && sent.state == ConsultationState::Open);
    assert_eq!(sent.original, Some(human), "under the person who asked");
    // The one turn that opens is of the asked one, and its answer returns.
    let (theirs, inputs) = s.start(&two);
    assert!(inputs[0].text.contains("review it"), "{inputs:?}");
    s.complete(&two, &theirs, "reviewed");
    let (_, inputs) = s.start(&one);
    assert!(inputs[0].text.contains("reviewed"), "{inputs:?}");
    s.advance(2 * HOUR);
    assert_eq!((asked_c2(&s), told(&s).len()), (1, 0));
}

#[test]
fn one_for_a_conversation_outside_is_the_entrys_to_publish_only_once_it_is_sent() {
    let (mut s, one, _, turn) = sim(Store::memory().unwrap());
    let id = hold(&mut s, &one, &turn, "c9", vec![mark()]);
    assert_eq!(get(&s, &id).to, c("c1"), "nobody publishes it yet");
    s.complete(&one, &turn, "held");
    look(&mut s, true);
    let sent = get(&s, &id);
    assert_eq!((&sent.to, sent.state), (&c("c9"), ConsultationState::Open));
    assert!(!waiting_to_run(&s));
}

#[test]
fn one_that_follows_another_commission_waits_for_it_to_be_done() {
    for (end, any, sent) in [
        (ReportState::Done, false, true),
        (ReportState::Declined, false, false),
        (ReportState::Declined, true, true),
    ] {
        let (mut s, one, _, turn) = sim(Store::memory().unwrap());
        let first = ask(&mut s, &one, &turn, "c9");
        let id = hold(&mut s, &one, &turn, "c2", vec![after(&first, any)]);
        s.advance(60_000);
        assert_eq!((asked_c2(&s), told(&s).len()), (0, 0));
        close(&mut s, &one, &turn, &first, end);
        for _ in 0..4 {
            s.advance(60_000);
        }
        assert_eq!(asked_c2(&s), usize::from(sent), "{end:?} {any}");
        let why = told(&s);
        assert_eq!(why.len(), usize::from(!sent), "{why:?}");
        if !sent {
            assert!(
                why[0].contains(&format!("commission {first} ended as declined")),
                "{why:?}"
            );
            let c = get(&s, &id);
            assert_eq!(c.stand(), CommissionState::Declined);
            assert_ne!(c.state, ConsultationState::Open);
        }
    }
}

#[test]
fn one_that_expired_while_the_core_was_down_is_told_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, one, _, turn) = sim(Store::open(&path).unwrap());
    let id = hold(&mut s, &one, &turn, "c2", vec![mark()]);
    s.complete(&one, &turn, "held");
    look(&mut s, false);
    let mut now = s.now;
    drop(s);
    for _ in 0..3 {
        now += 2 * HOUR;
        let mut s = Sim::reopen(&path, outside(), caps(), now);
        s.boot(&one);
        // The mark is there by now: it comes too late.
        look(&mut s, true);
        s.advance(1_000);
        let why = told(&s);
        assert_eq!((why.len(), asked_c2(&s)), (1, 0), "{why:?}");
        assert!(
            why[0].contains("expired") && why[0].contains(MARK),
            "{why:?}"
        );
        assert!(
            why[0].contains(&id) && why[0].contains("review it"),
            "{why:?}"
        );
        now = s.now;
    }
}

#[test]
fn withdrawn_or_stopped_it_is_never_sent() {
    let (mut s, one, _, turn) = sim(Store::memory().unwrap());
    let id = hold(&mut s, &one, &turn, "c2", vec![mark()]);
    close(&mut s, &one, &turn, &id, ReportState::Declined);
    look(&mut s, true);
    s.advance(2 * HOUR);
    // The reply of the withdrawal said it: nothing more comes.
    assert_eq!((asked_c2(&s), told(&s).len()), (0, 0));

    let (mut s, one, _, turn) = sim(Store::memory().unwrap());
    hold(&mut s, &one, &turn, "c2", vec![mark()]);
    s.complete(&one, &turn, "held");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    look(&mut s, true);
    s.advance(60_000);
    // Nothing is said until the person lets the conversation go on.
    assert_eq!((asked_c2(&s), told(&s).len()), (0, 0));
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.advance(2 * HOUR);
    let why = told(&s);
    assert_eq!((asked_c2(&s), why.len()), (0, 1), "{why:?}");
    assert!(why[0].contains("stopped"), "{why:?}");
}

#[test]
fn what_cannot_be_held_is_refused() {
    let (mut s, one, two, turn) = sim(Store::memory().unwrap());
    let theirs = {
        s.say("c2", "ask too");
        let (t, _) = s.start(&two);
        ask(&mut s, &two, &t, "c9")
    };
    for (to, when, reason) in [
        ("c2", vec![], ControllerRefusal::InvalidArguments),
        ("c2", vec![mark(); 17], ControllerRefusal::InvalidArguments),
        (
            "c2",
            vec![after("c-none", false)],
            ControllerRefusal::InvalidArguments,
        ),
        // It would expire first.
        (
            "c2",
            vec![mark(), HoldCondition::Time { after_ms: HOUR }],
            ControllerRefusal::InvalidArguments,
        ),
        // Another conversation's commission is not told of.
        (
            "c2",
            vec![after(&theirs, false)],
            ControllerRefusal::InvalidArguments,
        ),
        ("c1", vec![mark()], ControllerRefusal::Unreachable),
    ] {
        let reply = call(&mut s, &one, &turn, held(to, when));
        assert_eq!(reply, ControllerReply::Refused { reason }, "{to}");
    }
}
