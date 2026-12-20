//! Findings of the M5 live test move (docs/core-m5-test-move.md).

mod common;

use common::{Sim, c};
use daimon_core::contract::{AdapterEvent, Request, SteerAck};
use daimon_core::engine::Incoming;
use daimon_core::ids::{OriginalId, SessionId, TurnId};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};

/// Steers a person's message into the running turn and acknowledges it as
/// read.
fn steer_read(a: &mut Sim, sid: &SessionId, turn: &TurnId, person: &OriginalId) {
    let Some(Request::Steer {
        turn: steered,
        input,
    }) = a.take_request(sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("the person's original was not steered into the running turn");
    };
    assert_eq!(&steered, turn);
    assert_eq!(&input.original, person);
    a.event(
        sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
}

/// A harness that takes steers and says messages while a turn runs (no
/// per-part audiences), with turns of hours.
fn long_turns() -> Sim {
    let config = daimon_core::CoreConfig {
        turn_deadline_ms: 24 * 60 * 60 * 1000,
        ..common::config()
    };
    let caps = daimon_core::contract::Capabilities {
        part_audiences: false,
        ..common::caps()
    };
    Sim::with(config, daimon_core::Store::memory().unwrap(), caps)
}

const NOT_DONE: &str = "Not done.\n\n<daimon-result>{\"requests\":[\"r\"],\"covered\":[\"i\"],\"completed\":[],\"deferred\":[\"i\"]}</daimon-result>";

/// Finding 2, with a person who writes while an internal instruction runs
/// (a conversation at work must take a person's
/// message): the message reaches the running turn, the words the turn says
/// to the person answer it at once, and the instruction's answer and its
/// `<daimon-result>` declaration never reach the person: the internal
/// return keeps them.
#[test]
fn a_person_writes_into_an_internal_turn_and_is_answered_before_it_ends() {
    let mut a = long_turns();
    let sid = a.conversation("t", "alpha");
    let instruction = a.module("t", "#t run the synthetic check");
    let (turn, inputs) = a.start(&sid);
    assert!(inputs.iter().any(|i| i.original == instruction));
    // Hours of work; then a person writes.
    a.advance(3 * 60 * 60 * 1000);
    let person = a.say("t", "are you alive?");
    steer_read(&mut a, &sid, &turn, &person);
    // The turn answers the person while it goes on.
    a.event(
        &sid,
        AdapterEvent::Message {
            turn: turn.clone(),
            number: 1,
            text: "Yes, still on the check; nearly done.".into(),
        },
    );
    let early: Vec<_> = a
        .obs()
        .deliveries
        .into_iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    assert_eq!(
        early.len(),
        1,
        "the person was answered before the turn ended"
    );
    assert_eq!(early[0].destination.surface, Surface::Telegram);
    assert_eq!(early[0].text, "Yes, still on the check; nearly done.");
    a.complete(&sid, &turn, NOT_DONE);
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    for d in &to_person {
        assert_ne!(d.destination.surface, Surface::Internal);
        assert!(!d.text.contains("daimon-result"), "{}", d.text);
        assert!(
            !d.text.contains("Not done"),
            "the internal answer reached a person"
        );
    }
    assert_eq!(a.outcome_of(&person), "settled");
    // The internal return keeps its declaration (evidence for the requester).
    let internal: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&instruction))
        .collect();
    assert!(
        internal
            .iter()
            .all(|d| d.destination.surface == Surface::Internal)
    );
    assert!(internal.iter().any(|d| d.text.contains("<daimon-result>")));
    // Nothing is left for another turn.
    assert!(a.take_prepare(&sid).is_none());
}

/// The same, where the turn said nothing to the person: the person's
/// message, read, runs next in a turn of its own, and still no internal
/// answer reaches them.
#[test]
fn a_person_unanswered_in_an_internal_turn_gets_a_turn_of_their_own() {
    let mut a = Sim::new();
    let sid = a.conversation("t", "alpha");
    let instruction = a.module("t", "#t run the synthetic check");
    let (turn, _) = a.start(&sid);
    let person = a.say("t", "remember the word lapacho");
    steer_read(&mut a, &sid, &turn, &person);
    a.complete(&sid, &turn, NOT_DONE);
    let (turn2, inputs2) = a.start(&sid);
    assert_eq!(
        inputs2.iter().map(|i| &i.original).collect::<Vec<_>>(),
        vec![&person]
    );
    a.complete(
        &sid,
        &turn2,
        "Got it.\n<daimon-result>{\"requests\":[\"x\"],\"covered\":[],\"completed\":[],\"deferred\":[]}</daimon-result>",
    );
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    assert_eq!(to_person.len(), 1);
    assert_eq!(to_person[0].text, "Got it.");
    assert_ne!(to_person[0].destination.surface, Surface::Internal);
    assert!(
        obs.deliveries
            .iter()
            .filter(|d| d.covers.contains(&instruction))
            .all(|d| d.destination.surface == Surface::Internal)
    );
    let _ = c("t");
}

/// A session request of another engine's conversation: the person's
/// message reaches its turn too, and the request's answer stays its own.
#[test]
fn a_person_writes_into_a_session_request_turn() {
    let mut a = long_turns();
    let sid = a.conversation("t", "alpha");
    let request = a.session_request("t", "do the thing");
    let (turn, inputs) = a.start(&sid);
    assert_eq!(inputs[0].original, request);
    let person = a.say("t", "what are you doing?");
    steer_read(&mut a, &sid, &turn, &person);
    a.event(
        &sid,
        AdapterEvent::Message {
            turn: turn.clone(),
            number: 1,
            text: "A request of another conversation; back to you soon.".into(),
        },
    );
    a.complete(&sid, &turn, NOT_DONE);
    let obs = a.obs();
    assert!(
        obs.deliveries
            .iter()
            .filter(|d| d.covers.contains(&person))
            .all(|d| !d.text.contains("Not done") && d.destination.surface == Surface::Telegram)
    );
    assert_eq!(a.outcome_of(&person), "settled");
}

/// A report of another conversation's work, told at this conversation's
/// home (no consultation, no obligation): its turn's answer reaches the
/// person anyway, so a person who writes while it runs is steered into it
/// and is not left queued behind a long run (live, 2026-12-20: hours of
/// silence behind such a turn).
fn report(a: &mut Sim, conv: &str, home: &str, text: &str) -> OriginalId {
    let t = a.t();
    let r = a
        .core
        .receive(
            t,
            Incoming {
                conversation: c(conv),
                author: Author::Conversation { id: c("other") },
                surface: Surface::Internal,
                kind: InputKind::Text,
                text: text.into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: home.into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some(format!("event:{text}")),
                envelope: None,
            },
        )
        .unwrap();
    a.drain();
    r.original
}

#[test]
fn a_report_told_at_home_takes_a_person_steer() {
    let mut a = Sim::new();
    let sid = a.conversation("t", "alpha");
    let fyi = report(&mut a, "t", "t@Telegram", "other finished its audit");
    let (turn, inputs) = a.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].original, fyi);
    let person = a.say("t", "are you there?");
    let Some(Request::Steer {
        turn: steered,
        input,
    }) = a.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("the person's original was not steered into the report's turn");
    };
    assert_eq!(steered, turn);
    assert_eq!(input.original, person);
    a.event(
        &sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    a.complete(&sid, &turn, "Yes: the audit is in, and I am on it.");
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    assert!(!to_person.is_empty());
    for d in &to_person {
        assert_eq!(d.destination.surface, Surface::Telegram);
        assert!(d.covers.contains(&fyi), "one answer at one place");
    }
}

/// The same report told at another place than the person's: the person
/// is steered in too, and answered apart from the report's answer.
#[test]
fn a_report_told_elsewhere_answers_the_person_apart() {
    let mut a = Sim::new();
    let sid = a.conversation("t", "alpha");
    report(
        &mut a,
        "t",
        "elsewhere@Telegram",
        "other finished its audit",
    );
    let (turn, _) = a.start(&sid);
    let person = a.say("t", "are you there?");
    steer_read(&mut a, &sid, &turn, &person);
    a.complete(&sid, &turn, "Noted.");
    assert!(
        a.obs()
            .deliveries
            .iter()
            .filter(|d| d.covers.contains(&person))
            .all(|d| d.text != "Noted."),
        "the report's answer reached a person elsewhere"
    );
    let (_, inputs) = a.start(&sid);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        vec![&person]
    );
}

/// The declaration is parsed and removed; one that does not parse is still
/// removed (never shown to a person).
#[test]
fn a_declaration_is_split_from_the_answer() {
    use daimon_core::declaration::{split, strip};
    let text = "Done.\n\n<daimon-result>{\"requests\":[\"r\"],\"covered\":[\"i\"],\"completed\":[],\"deferred\":[\"i\"]}</daimon-result>\n";
    let (body, d) = split(text);
    assert_eq!(body, "Done.");
    let d = d.expect("a parsed declaration");
    assert_eq!(d.deferred, vec!["i".to_string()]);
    assert!(d.completed.is_empty());
    assert_eq!(strip("plain answer"), "plain answer");
    assert_eq!(strip("x\n<daimon-result>not json</daimon-result>"), "x");
}

/// A core time in the RFC 3339 form other engines write (M5 finding 4).
#[test]
fn a_timestamp_renders_as_rfc3339() {
    use daimon_core::ids::Timestamp;
    assert_eq!(
        Timestamp(0).rfc3339(),
        "1970-01-01T00:00:00.000000000+00:00"
    );
    assert_eq!(
        Timestamp(1_797_085_806_123).rfc3339(),
        "2026-12-12T14:30:06.123000000+00:00"
    );
}

/// The live shape (2026-12-20): a consultation this conversation
/// opened on its own (no person's original), whose return is told at the
/// conversation's home.
#[test]
fn a_return_of_an_own_consultation_takes_a_person_steer() {
    use daimon_core::contract::{ControllerOp, ControllerReply};
    use daimon_core::ids::RequestId;
    use daimon_core::model::{ConsultScope, Visibility};
    let mut a = Sim::new();
    let alpha = a.conversation("c1", "alpha");
    let _beta = a.conversation("c2", "alpha");
    let t = a.t();
    a.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    let t = a.t();
    a.core.hold_for_handover(t, &c("c2"), "snapshot").unwrap();
    a.say("c1", "hello");
    let (turn, _) = a.start(&alpha);
    a.complete(&alpha, &turn, "hi");
    a.event(
        &alpha,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: None,
            op: ControllerOp::Consult {
                to: c("c2"),
                question: "audit this".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
            },
        },
    );
    assert!(matches!(
        a.take_request(&alpha, |r| matches!(r, Request::Controller { .. })),
        Some(Request::Controller {
            reply: ControllerReply::Ok { .. },
            ..
        })
    ));
    let cid = a.obs().consultations[0].id.clone();
    assert!(a.obs().consultations[0].original.is_none());
    let t = a.t();
    let ret = a
        .core
        .receive_consultation_return(t, &cid, "audit done".into(), None, None)
        .unwrap()
        .expect("a return");
    a.drain();
    let (turn, inputs) = a.start(&alpha);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        vec![&ret]
    );
    let person = a.say("c1", "are you there?");
    let steer = a.take_request(&alpha, |r| matches!(r, Request::Steer { .. }));
    assert!(
        matches!(steer, Some(Request::Steer { turn: ref t, ref input }) if *t == turn && input.original == person),
        "the person's original was not steered into the return's turn"
    );
}
