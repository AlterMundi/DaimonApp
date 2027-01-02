//! Findings of the M5 live test move.

mod common;

use common::{Sim, c};
use daimon_core::contract::{AdapterEvent, Request, SteerAck};
use daimon_core::engine::Incoming;
use daimon_core::ids::{OriginalId, SessionId, TurnId};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
use daimon_core::provenance::{Born, Provenance};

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

/// The kit's real order at the end of a turn: every completed part is said
/// as a message while the turn runs (the last one too), then the outcome.
fn say_then_complete(a: &mut Sim, sid: &SessionId, turn: &TurnId, parts: &[&str]) {
    for (n, text) in (1u32..).zip(parts) {
        a.event(
            sid,
            AdapterEvent::Message {
                turn: turn.clone(),
                number: n,
                text: (*text).into(),
            },
        );
    }
    a.complete(sid, turn, parts.last().copied().unwrap_or_default());
}

/// No steer is offered to this session.
fn no_steer(a: &mut Sim, sid: &SessionId) {
    assert!(
        a.take_request(sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "a person's original was steered into a turn answered elsewhere"
    );
}

/// Finding 2: a person who writes while an internal item answered elsewhere
/// runs is not steered into its turn, which says every part while it runs
/// (the kit's order): nothing of that turn reaches the person, whose
/// message waits for a turn of its own; the instruction's `<daimon-result>`
/// declaration never reaches a person and the internal return keeps it.
fn internal_lead_keeps_the_person_apart(a: &mut Sim, sid: &SessionId, internal: &OriginalId) {
    let (turn, inputs) = a.start(sid);
    assert!(inputs.iter().any(|i| &i.original == internal));
    let person = a.say("t", "remember the word lapacho");
    no_steer(a, sid);
    say_then_complete(
        a,
        sid,
        &turn,
        &["Step 3 of the check passed, running step 4.", NOT_DONE],
    );
    assert!(
        a.obs()
            .deliveries
            .iter()
            .all(|d| !d.covers.contains(&person)),
        "a word of the internal turn reached the person"
    );
    assert_ne!(
        a.outcome_of(&person),
        "settled",
        "answered by a turn that was not its own"
    );
    let (turn2, inputs2) = a.start(sid);
    assert_eq!(
        inputs2.iter().map(|i| &i.original).collect::<Vec<_>>(),
        vec![&person]
    );
    say_then_complete(
        a,
        sid,
        &turn2,
        &[
            "Got it.\n<daimon-result>{\"requests\":[\"x\"],\"covered\":[],\"completed\":[],\"deferred\":[]}</daimon-result>",
        ],
    );
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person) || d.turn.as_ref() == Some(&turn2))
        .collect();
    assert!(!to_person.is_empty());
    for d in &to_person {
        assert_ne!(d.destination.surface, Surface::Internal);
        assert!(!d.text.contains("daimon-result"), "{}", d.text);
        assert!(
            !d.text.contains("Not done"),
            "the internal answer reached a person"
        );
        assert!(
            !d.text.contains("Step 3"),
            "the internal work reached a person"
        );
        assert_eq!(d.text, "Got it.");
    }
    let internal: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(internal))
        .collect();
    assert!(
        internal
            .iter()
            .all(|d| d.destination.surface == Surface::Internal)
    );
    assert!(internal.iter().any(|d| d.text.contains("<daimon-result>")));
}

#[test]
fn a_module_instruction_turn_takes_no_person_steer() {
    let mut a = long_turns();
    let sid = a.conversation("t", "alpha");
    let instruction = a.module("t", "#t run the synthetic check");
    internal_lead_keeps_the_person_apart(&mut a, &sid, &instruction);
}

#[test]
fn a_session_request_turn_takes_no_person_steer() {
    let mut a = long_turns();
    let sid = a.conversation("t", "alpha");
    let request = a.session_request("t", "do the thing");
    internal_lead_keeps_the_person_apart(&mut a, &sid, &request);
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
                wake: daimon_core::model::WakeClass::Evidence,
            },
        )
        .unwrap();
    a.drain();
    r.original
}

#[test]
fn a_report_told_at_home_takes_a_person_steer() {
    let mut a = long_turns();
    let sid = a.conversation("t", "alpha");
    let fyi = report(&mut a, "t", "t@Telegram", "other finished its audit");
    let (turn, inputs) = a.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].original, fyi);
    let person = a.say("t", "are you there?");
    steer_read(&mut a, &sid, &turn, &person);
    say_then_complete(
        &mut a,
        &sid,
        &turn,
        &["Yes: the audit is in, and I am on it."],
    );
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    assert!(!to_person.is_empty());
    for d in &to_person {
        assert_eq!(d.destination.surface, Surface::Telegram);
    }
    assert_eq!(a.outcome_of(&person), "settled");
}

/// The same report told at another place than the person's: its words
/// would go there, so the person waits for a turn of their own.
#[test]
fn a_report_told_elsewhere_takes_no_person_steer() {
    let mut a = long_turns();
    let sid = a.conversation("t", "alpha");
    report(
        &mut a,
        "t",
        "elsewhere@Telegram",
        "other finished its audit",
    );
    let (turn, _) = a.start(&sid);
    let person = a.say("t", "are you there?");
    no_steer(&mut a, &sid);
    say_then_complete(&mut a, &sid, &turn, &["Noted."]);
    assert!(
        a.obs()
            .deliveries
            .iter()
            .all(|d| !d.covers.contains(&person))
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
    use daimon_core::model::{ConsultScope, HoldScope, Visibility};
    let mut a = long_turns();
    let alpha = a.conversation("c1", "alpha");
    let _beta = a.conversation("c2", "alpha");
    let t = a.t();
    a.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    let t = a.t();
    a.core
        .place_hold(
            t,
            &HoldScope::Conversation { id: c("c2") },
            "test".into(),
            "test".into(),
            u64::MAX / 4,
            false,
        )
        .unwrap();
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
                project: None,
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
        .receive_consultation_return(
            t,
            &cid,
            &Provenance::of(Born::Carried {
                mark: None,
                text: "",
            })
            .tells("audit done"),
            None,
            None,
            daimon_core::model::CommissionState::Done,
        )
        .unwrap()
        .expect("a return");
    a.drain();
    let (turn, inputs) = a.start(&alpha);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        vec![&ret]
    );
    let person = a.say("c1", "are you there?");
    steer_read(&mut a, &alpha, &turn, &person);
    say_then_complete(
        &mut a,
        &alpha,
        &turn,
        &["The audit is in; and yes, I am here."],
    );
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    assert!(!to_person.is_empty(), "the person was not answered");
    assert!(
        to_person
            .iter()
            .all(|d| d.destination.surface == Surface::Telegram)
    );
    assert_eq!(a.outcome_of(&person), "settled");
}
