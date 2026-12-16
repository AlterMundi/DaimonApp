//! #1680: the turn deadline measures silence, a turn it stops tells its
//! human, and what a native session writes outside any turn is published once.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, ControllerOp, Request};
use daimon_core::ids::{HumanId, OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, ConsultScope, Delivery, DeliveryKind, InputKind, InterruptCause, ResultPart, Spend,
    Surface, TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

fn interrupted(text: &str) -> TurnResult {
    TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: vec![ResultPart {
            text: text.into(),
            audience: None,
        }],
    }
}

fn work(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(
        sid,
        AdapterEvent::Work {
            turn: turn.clone(),
            spend: Spend::default(),
        },
    );
}

fn asked_to_stop(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| matches!(r, Request::Interrupt { .. }))
        .is_some()
}

fn late(s: &mut Sim, sid: &SessionId, id: &str, turn: Option<&TurnId>, text: &str) {
    s.event(
        sid,
        AdapterEvent::LateText {
            id: id.into(),
            turn: turn.cloned(),
            text: text.into(),
        },
    );
}

/// What the human can be shown now.
fn shown(s: &Sim) -> Vec<Delivery> {
    s.core.pending_deliveries(Surface::Telegram)
}

fn texts(s: &Sim) -> Vec<String> {
    shown(s).into_iter().map(|d| d.text).collect()
}

fn notices(s: &Sim) -> Vec<Delivery> {
    let mut all = s.obs().deliveries;
    all.retain(|d| d.kind == DeliveryKind::Notice);
    all
}

fn say_private(s: &mut Sim, text: &str) -> OriginalId {
    s.say_as(
        "c1",
        text,
        Surface::Telegram,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("100"),
        },
    )
}

#[test]
fn a_turn_that_shows_work_outlives_the_deadline() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    for i in 0..20 {
        s.advance(9_000);
        if i % 2 == 0 {
            work(&mut s, &sid, &turn);
        } else {
            s.event(
                &sid,
                AdapterEvent::Progress {
                    turn: turn.clone(),
                    text: format!("step {i}"),
                },
            );
        }
        assert!(!asked_to_stop(&mut s, &sid), "cut at step {i}");
    }
    s.complete(&sid, &turn, "built");
    assert_eq!(s.outcome_of(&o), "settled");
    assert_eq!(texts(&s), ["built"]);
}

#[test]
fn the_limit_of_a_whole_turn_still_stops_it() {
    let limited = CoreConfig {
        turn_max_ms: 30_000,
        ..config()
    };
    let mut s = Sim::with(limited, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "loop");
    let (turn, _) = s.start(&sid);
    let mut steps = 0;
    while !asked_to_stop(&mut s, &sid) {
        steps += 1;
        assert!(steps < 10, "never stopped");
        s.advance(5_000);
        work(&mut s, &sid, &turn);
    }
    assert!((5..=6).contains(&steps), "{steps}");
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    assert_eq!(
        texts(&s),
        [
            "[No answer: the turn reached the limit of 30 seconds, so it was stopped. Ask the same conversation to continue.]"
        ]
    );
}

#[test]
fn a_silent_turn_is_stopped_with_its_text_and_one_notice() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "hang");
    let (turn, _) = s.start(&sid);
    s.advance(9_000);
    assert!(!asked_to_stop(&mut s, &sid));
    s.advance(2_000);
    assert!(asked_to_stop(&mut s, &sid));
    // An interrupt already asked stands, whatever arrives now.
    work(&mut s, &sid, &turn);
    s.outcome(&sid, &turn, interrupted("half of it"));
    for _ in 0..5 {
        s.advance(60_000);
    }
    let seen = shown(&s);
    assert_eq!(
        seen.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(),
        [
            "half of it",
            "[This answer is incomplete: the turn showed no sign of work for 10 seconds, so it was stopped. Ask the same conversation to continue.]"
        ]
    );
    let own = s.original(&o);
    assert_eq!(own.outcome, "interrupted");
    for d in &seen {
        assert_eq!(d.covers, std::slice::from_ref(&o));
        assert_eq!(d.destination.message.as_deref(), Some("m1"));
    }
    assert_eq!(notices(&s).len(), 1);
    assert!(s.ended.is_empty(), "the worker confirmed the stop");
    // The request can be resumed at once.
    let again = s.say("c1", "continue");
    s.serve(&sid, "the rest");
    assert_eq!(s.outcome_of(&again), "settled");
}

#[test]
fn a_hung_worker_is_ended_with_one_notice() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "hang");
    let (turn, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::Progress {
            turn,
            text: "I was saying".into(),
        },
    );
    s.advance(11_000);
    assert!(asked_to_stop(&mut s, &sid));
    s.advance(2_000);
    assert_eq!(s.ended, std::slice::from_ref(&sid));
    s.exit(&sid);
    s.boot(&sid);
    s.advance(60_000);
    assert_eq!(s.outcome_of(&o), "uncertain");
    let seen = shown(&s);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].text, "I was saying");
    assert_eq!(seen[0].kind, DeliveryKind::Progress);
    assert!(
        seen[1].text.contains("no sign of work for 10 seconds") && seen[1].text.contains("Resolve"),
        "{}",
        seen[1].text
    );
    assert_eq!(notices(&s).len(), 1);
}

#[test]
fn a_private_originals_notice_stays_private() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = say_private(&mut s, "between us");
    let (turn, _) = s.start(&sid);
    s.advance(11_000);
    assert!(asked_to_stop(&mut s, &sid));
    s.outcome(&sid, &turn, interrupted("a secret"));
    // A later public message moves the conversation's home, not the notice.
    s.say("c1", "public");
    let about: Vec<Delivery> = shown(&s)
        .into_iter()
        .filter(|d| d.covers.contains(&o))
        .collect();
    assert_eq!(about.len(), 2);
    for d in shown(&s) {
        assert_ne!(d.audience, Audience::Everyone, "{d:?}");
        assert_eq!(d.destination.message.as_deref(), Some("m1"));
    }
    // So does what its work writes later, known or not to be its own.
    let public = s.start(&sid).0;
    s.complete(&sid, &public, "to all");
    late(&mut s, &sid, "l1", Some(&turn), "its secret report");
    late(&mut s, &sid, "l2", None, "someone's report");
    late(&mut s, &sid, "l3", Some(&public), "public report");
    for d in shown(&s).iter().filter(|d| d.late.is_some()) {
        let private = d.late.as_deref() != Some("l3");
        assert_eq!(d.audience != Audience::Everyone, private, "{d:?}");
    }
}

#[test]
fn a_human_stop_gets_no_deadline_notice() {
    for past_deadline in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        let o = s.say("c1", "work");
        let (turn, _) = s.start(&sid);
        if past_deadline {
            s.advance(11_000);
        }
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.outcome(&sid, &turn, interrupted("half of it"));
        s.advance(60_000);
        assert_eq!(s.outcome_of(&o), "interrupted");
        for text in texts(&s) {
            assert!(text.starts_with("Stop"), "{text}");
        }
    }
}

#[test]
fn late_text_reaches_the_human_once_also_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "long work");
    let (turn, _) = s.start(&sid);
    s.advance(11_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    let live = s.obs().turns.len();
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    // The adapter sends again what the core may have missed.
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    late(&mut s, &sid, "l2", None, "written while the core was away");
    let written: Vec<Delivery> = shown(&s).into_iter().filter(|d| d.late.is_some()).collect();
    assert_eq!(
        written.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(),
        ["the report", "written while the core was away"]
    );
    for d in &written {
        assert_eq!(d.kind, DeliveryKind::Answer);
        assert_eq!(d.destination.message.as_deref(), Some("m1"));
    }
    // It is no answer of the turn, and starts none.
    assert_eq!(s.original(&o).answers, 0);
    assert_eq!(s.obs().turns.len(), live);
}

#[test]
fn late_text_waits_while_the_conversation_is_stopped() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    s.advance(60_000);
    assert!(!texts(&s).contains(&"the report".to_string()));
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    assert!(texts(&s).contains(&"the report".to_string()));
}

#[test]
fn a_session_that_keeps_waking_itself_is_paused() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "watch it");
    let turn = s.serve(&sid, "watching");
    let limit = config().automatic_limit as usize;
    for i in 0..limit + 10 {
        late(&mut s, &sid, &format!("l{i}"), Some(&turn), "again");
        for d in shown(&s) {
            let t = s.t();
            s.core.delivery_sending(t, &d.id).unwrap();
            s.core.delivery_published(t, &d.id, None).unwrap();
        }
    }
    let published = |s: &Sim| {
        let all = s.obs().deliveries;
        all.iter()
            .filter(|d| d.late.is_some() && d.state != daimon_core::model::DeliveryState::Pending)
            .count()
    };
    assert_eq!(published(&s), limit);
    assert_eq!(notices(&s).len(), 1);
    assert!(notices(&s)[0].text.starts_with("Paused: "));
    // Nothing is lost: the next message lets the rest through.
    s.say("c1", "go on");
    assert_eq!(shown(&s).len(), 10);
}

#[test]
fn a_consulting_conversation_is_told_of_the_deadline() {
    let mut s = Sim::new();
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "ask beta");
    let (turn, _) = s.start(&alpha);
    s.event(
        &alpha,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c("c2"),
                question: "what does beta know?".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
            },
        },
    );
    s.complete(&alpha, &turn, "consulting");
    let (asked, _) = s.start(&beta);
    s.advance(11_000);
    assert!(asked_to_stop(&mut s, &beta));
    s.outcome(&beta, &asked, interrupted("half of it"));
    let (_, inputs) = s.start(&alpha);
    assert!(
        inputs[0].text.contains("half of it") && inputs[0].text.contains("no sign of work"),
        "{}",
        inputs[0].text
    );
}

#[test]
fn a_session_request_is_told_of_the_deadline() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.session_request("c1", "check it");
    let (turn, _) = s.start(&sid);
    s.advance(11_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    let answers = s.obs().logical_answers(&o);
    assert_eq!(answers.len(), 1);
    assert!(answers[0].rendered("").contains("no sign of work"));
}
