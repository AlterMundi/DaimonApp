//! #1687: after a person's message, words before work. What the harness
//! completes while its turn runs is delivered then, once; work without words
//! is told to the person.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Capabilities, ContinuationDecision, Descriptor, IdentityCheck,
    RecoveredTurn, Request, SteerAck,
};
use daimon_core::ids::{HumanId, OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    AloudOutcome, Audience, Delivery, DeliveryKind, InputKind, InterruptCause, ResultPart, Surface,
    TurnResult,
};

/// What the production adapters declare: no audience of its own per part.
fn plain() -> Capabilities {
    Capabilities {
        part_audiences: false,
        ..caps()
    }
}

fn sim() -> Sim {
    Sim::with(config(), Store::memory().unwrap(), plain())
}

fn message(s: &mut Sim, sid: &SessionId, turn: &TurnId, number: u32, text: &str) {
    s.event(
        sid,
        AdapterEvent::Message {
            turn: turn.clone(),
            number,
            text: text.into(),
        },
    );
}

fn silent(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(sid, AdapterEvent::Silent { turn: turn.clone() });
}

fn parts(texts: &[&str]) -> Vec<ResultPart> {
    texts
        .iter()
        .map(|t| ResultPart {
            text: (*t).into(),
            audience: None,
        })
        .collect()
}

fn completed(texts: &[&str]) -> TurnResult {
    TurnResult::Completed {
        parts: parts(texts),
        files: Vec::new(),
    }
}

/// Publishes what is due, in order, and returns it: what people see.
fn publish(s: &mut Sim, surface: Surface) -> Vec<Delivery> {
    let due = s.core.pending_deliveries(surface);
    for d in &due {
        let t = s.t();
        s.core.delivery_sending(t, &d.id).unwrap();
        s.core.delivery_published(t, &d.id, None).unwrap();
    }
    due
}

fn seen(s: &mut Sim) -> Vec<String> {
    publish(s, Surface::Telegram)
        .into_iter()
        .map(|d| d.text)
        .collect()
}

fn steered(s: &mut Sim, sid: &SessionId) {
    let Some(Request::Steer { input, .. }) =
        s.take_request(sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer");
    };
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
}

#[test]
fn a_message_is_delivered_when_it_is_complete_and_the_end_delivers_the_rest() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I understood: I will build it.");
    let first = publish(&mut s, Surface::Telegram);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].text, "I understood: I will build it.");
    assert_eq!(first[0].kind, DeliveryKind::Progress);
    assert_eq!(first[0].covers, std::slice::from_ref(&o));
    assert_eq!(first[0].destination.message.as_deref(), Some("m1"));
    assert_eq!(s.original(&o).answers, 0, "the turn still runs");
    // The same message told again is the same message.
    message(&mut s, &sid, &turn, 0, "I understood: I will build it.");
    message(&mut s, &sid, &turn, 1, "Half way.");
    s.outcome(
        &sid,
        &turn,
        completed(&["I understood: I will build it.", "Half way.", "Built."]),
    );
    assert_eq!(seen(&mut s), ["Half way.", "Built."]);
    let own = s.original(&o);
    assert_eq!((own.outcome.as_str(), own.answers), ("settled", 1));
    assert!(s.obs().deliveries.iter().all(|d| d.parts == 3));
    assert_eq!(s.core.pending_deliveries(Surface::Telegram).len(), 0);
}

#[test]
fn an_answer_published_whole_while_the_turn_ran_settles_at_its_end() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "hi");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "Hello.");
    assert_eq!(seen(&mut s), ["Hello."]);
    s.complete(&sid, &turn, "Hello.");
    assert_eq!(seen(&mut s), [""; 0]);
    assert_eq!(s.outcome_of(&o), "settled");
}

#[test]
fn a_repeated_text_is_matched_once_for_each_message() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "count");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "Done.");
    s.outcome(&sid, &turn, completed(&["Done.", "Done."]));
    assert_eq!(seen(&mut s), ["Done.", "Done."]);
}

#[test]
fn a_long_message_is_told_once_in_its_pieces() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "tell me all");
    let (turn, _) = s.start(&sid);
    let long = "A sentence of the plan. ".repeat(400);
    message(&mut s, &sid, &turn, 0, &long);
    assert!(seen(&mut s).len() > 1);
    s.outcome(&sid, &turn, completed(&[&long, "End."]));
    assert_eq!(seen(&mut s), ["End."]);
    assert_eq!(s.original(&o).answers, 1);
    assert_eq!(s.outcome_of(&o), "settled");
}

#[test]
fn nothing_is_told_twice_or_lost_across_a_core_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), plain());
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    assert_eq!(seen(&mut s), ["I will build it."]);
    message(&mut s, &sid, &turn, 1, "Half way.");
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, config(), plain(), now + 100);
    s.event(
        &sid,
        AdapterEvent::Descriptor {
            descriptor: Descriptor {
                contract: CONTRACT_VERSION,
                harness: "alpha".into(),
                version: "v1".into(),
                profile: "sim".into(),
                capabilities: plain(),
            },
        },
    );
    assert!(s.take_open(&sid));
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: vec![RecoveredTurn {
                turn: turn.clone(),
                attempts: Vec::new(),
                outcome: Some(completed(&["I will build it.", "Half way.", "Built."])),
                stopped_early: None,
                given: None,
            }],
        },
    );
    assert_eq!(seen(&mut s), ["Half way.", "Built."]);
    assert_eq!(s.outcome_of(&o), "settled");
    assert_eq!(s.original(&o).answers, 1);
}

#[test]
fn a_correction_that_enters_the_turn_is_answered_at_its_own_place() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    let b = s.say("c1", "in red");
    steered(&mut s, &sid);
    message(&mut s, &sid, &turn, 1, "In red, then.");
    let told = publish(&mut s, Surface::Telegram);
    assert_eq!(told[0].destination.message.as_deref(), Some("m1"));
    assert_eq!(told[1].destination.message.as_deref(), Some("m2"));
    s.outcome(
        &sid,
        &turn,
        completed(&["I will build it.", "In red, then.", "Built."]),
    );
    assert_eq!(seen(&mut s), ["Built."]);
    for o in [&a, &b] {
        assert_eq!(s.original(o).answers, 1);
        assert_eq!(s.outcome_of(o), "settled");
    }
}

/// #1701: everything was published while the turn ran, and the correction is
/// acknowledged only after the turn's end.
#[test]
fn a_correction_acknowledged_after_the_end_takes_the_receipt_of_the_answer() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    let correction = s.say("c1", "in blue");
    message(&mut s, &sid, &turn, 0, "Built, in blue.");
    assert_eq!(seen(&mut s), ["Built, in blue."]);
    s.outcome(&sid, &turn, completed(&["Built, in blue."]));
    assert_eq!(s.outcome_of(&correction), "in_flight");
    steered(&mut s, &sid);
    let own = s.original(&correction);
    assert_eq!((own.outcome.as_str(), own.answers), ("settled", 1));
    assert!(own.receipts.publication.is_some(), "no receipt");
    let notices = s.obs().deliveries;
    assert!(notices.iter().all(|d| d.kind != DeliveryKind::Notice));
}

#[test]
fn a_private_message_is_told_to_its_audience_only() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let audience = Audience::Human {
        id: HumanId::new("100"),
    };
    s.say_as(
        "c1",
        "for me only",
        Surface::Web,
        InputKind::Text,
        human(),
        audience.clone(),
    );
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "Between us.");
    silent(&mut s, &sid, &turn);
    let all = s.obs().deliveries;
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].audience, audience);
    assert_eq!(all[0].destination.surface, Surface::Web);
}

#[test]
fn a_message_whose_audience_only_the_end_tells_is_held() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "what is my salary?");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "Your salary is 7k.");
    assert_eq!(seen(&mut s), [""; 0]);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Completed {
            parts: vec![
                ResultPart {
                    text: "Your salary is 7k.".into(),
                    audience: Some(Audience::Human {
                        id: HumanId::new("100"),
                    }),
                },
                ResultPart {
                    text: "Told privately.".into(),
                    audience: None,
                },
            ],
            files: Vec::new(),
        },
    );
    assert_eq!(seen(&mut s), ["Told privately."]);
}

#[test]
fn a_stop_ends_what_is_told() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    assert_eq!(seen(&mut s), ["I will build it."]);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    message(&mut s, &sid, &turn, 1, "Still here.");
    silent(&mut s, &sid, &turn);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: InterruptCause::Requested,
            parts: parts(&["I will build it.", "Still here."]),
        },
    );
    let after = seen(&mut s);
    assert!(
        !after
            .iter()
            .any(|t| t.contains("build it") || t.contains("Still here") || t.contains("no answer")),
        "{after:?}"
    );
}

#[test]
fn an_interrupted_turn_delivers_only_what_was_not_told() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hang");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will try.");
    assert_eq!(seen(&mut s), ["I will try."]);
    s.advance(11_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: InterruptCause::Requested,
            parts: parts(&["I will try.", "Half of it"]),
        },
    );
    let after = seen(&mut s);
    assert_eq!(after.len(), 2, "{after:?}");
    assert_eq!(after[0], "Half of it");
    assert!(
        after[1].starts_with("[This answer is incomplete"),
        "{after:?}"
    );
}

fn notices(s: &Sim) -> Vec<(OriginalId, Option<String>)> {
    s.obs()
        .deliveries
        .into_iter()
        .filter(|d| d.kind == DeliveryKind::Notice)
        .map(|d| (d.covers[0].clone(), d.destination.message))
        .collect()
}

#[test]
fn work_without_words_is_told_once_for_each_message() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    silent(&mut s, &sid, &turn);
    silent(&mut s, &sid, &turn);
    let told = seen(&mut s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("[System: "), "{told:?}");
    let b = s.say("c1", "in red");
    steered(&mut s, &sid);
    silent(&mut s, &sid, &turn);
    assert_eq!(
        notices(&s),
        [(a.clone(), Some("m1".into())), (b, Some("m2".into()))]
    );
    s.complete(&sid, &turn, "Built.");
    assert_eq!(s.outcome_of(&a), "settled");
    assert_eq!(s.original(&a).answers, 1);
}

#[test]
fn a_turn_no_person_asked_for_is_told_at_its_end_as_before() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.module("c1", "heartbeat");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "Looking around.");
    silent(&mut s, &sid, &turn);
    assert!(s.obs().deliveries.is_empty());
    s.complete(&sid, &turn, "All well.");
}

fn drafts(s: &Sim) -> Vec<String> {
    s.core
        .drafts(Surface::Telegram)
        .into_iter()
        .map(|d| d.text)
        .collect()
}

/// An adapter that names the audience of each part in the outcome: what the
/// turn writes before it is shown to nobody, not even as its last draft.
#[test]
fn text_that_waits_for_its_audience_is_shown_to_nobody() {
    for cut in [false, true] {
        let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "what do you know?");
        let (turn, _) = s.start(&sid);
        message(&mut s, &sid, &turn, 0, "private");
        s.event(
            &sid,
            AdapterEvent::Progress {
                turn: turn.clone(),
                text: "private draft".into(),
            },
        );
        assert_eq!(drafts(&s), [""; 0]);
        if cut {
            s.advance(11_000);
            s.outcome(&sid, &turn, TurnResult::Uncertain);
        }
        assert!(
            seen(&mut s).iter().all(|t| !t.contains("private")),
            "cut: {cut}"
        );
    }
}

#[test]
fn a_stopped_turn_shows_no_draft() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    let draft = |s: &mut Sim, text: &str| {
        s.event(
            &sid,
            AdapterEvent::Progress {
                turn: turn.clone(),
                text: text.into(),
            },
        );
    };
    draft(&mut s, "before");
    assert_eq!(drafts(&s), ["before"]);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(drafts(&s), [""; 0]);
    draft(&mut s, "after");
    message(&mut s, &sid, &turn, 0, "after the stop");
    assert_eq!(drafts(&s), [""; 0]);
    assert!(seen(&mut s).iter().all(|t| !t.contains("after")));
}

/// The steer the core sent last, not answered yet.
fn steer_attempt(s: &mut Sim, sid: &SessionId) -> daimon_core::ids::AttemptId {
    let Some(Request::Steer { input, .. }) =
        s.take_request(sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer");
    };
    input.attempt
}

fn ack(s: &mut Sim, sid: &SessionId, attempt: &daimon_core::ids::AttemptId, unread: bool) {
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt: attempt.clone(),
            ack: SteerAck::Incorporated,
            unread,
        },
    );
}

fn read(s: &mut Sim, sid: &SessionId, attempt: &daimon_core::ids::AttemptId) {
    s.event(
        sid,
        AdapterEvent::SteerRead {
            attempt: attempt.clone(),
        },
    );
}

/// Where each delivery replies, and whether it is a notice.
fn replies(told: &[Delivery]) -> Vec<(String, Option<String>)> {
    told.iter()
        .map(|d| (d.text.clone(), d.destination.message.clone()))
        .collect()
}

/// Review r5 of #1795, finding 1, first order: the harness takes the
/// correction, completes a message written without it, the model reads it,
/// and a tool runs without words. The message is no answer to the
/// correction, which gets its notice; later words answer it.
#[test]
fn words_written_before_the_read_do_not_answer_the_correction() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    s.say("c1", "in red");
    let attempt = steer_attempt(&mut s, &sid);
    ack(&mut s, &sid, &attempt, true);
    message(&mut s, &sid, &turn, 1, "Still on it.");
    read(&mut s, &sid, &attempt);
    silent(&mut s, &sid, &turn);
    message(&mut s, &sid, &turn, 2, "In red, then.");
    let told = publish(&mut s, Surface::Telegram);
    assert_eq!(
        replies(&told),
        [
            ("I will build it.".into(), Some("m1".into())),
            ("Still on it.".into(), Some("m1".into())),
            (told[2].text.clone(), Some("m2".into())),
            ("In red, then.".into(), Some("m2".into())),
        ]
    );
    assert_eq!(told[2].kind, DeliveryKind::Notice);
}

/// Review r5 of #1795, finding 1, second order: the model reads the
/// correction, writes words for it, and only then the harness answers the
/// steer: the words answer the correction.
#[test]
fn words_after_a_read_before_the_answer_answer_the_correction() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    let b = s.say("c1", "in red");
    let attempt = steer_attempt(&mut s, &sid);
    read(&mut s, &sid, &attempt);
    message(&mut s, &sid, &turn, 1, "In red, then.");
    ack(&mut s, &sid, &attempt, false);
    silent(&mut s, &sid, &turn);
    let told = publish(&mut s, Surface::Telegram);
    assert_eq!(
        replies(&told),
        [
            ("I will build it.".into(), Some("m1".into())),
            ("In red, then.".into(), Some("m2".into())),
        ]
    );
    s.outcome(
        &sid,
        &turn,
        completed(&["I will build it.", "In red, then.", "Built."]),
    );
    assert_eq!(seen(&mut s), ["Built."]);
    for o in [&a, &b] {
        assert_eq!(s.original(o).answers, 1);
        assert_eq!(s.outcome_of(o), "settled");
    }
}

/// Review r5 of #1795, finding 2: two corrections in a row, each read and
/// left without words: each has its own notice, and a late answer of one
/// read before it makes none again.
#[test]
fn each_correction_read_without_words_has_its_own_notice() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    let red = s.say("c1", "in red");
    let r = steer_attempt(&mut s, &sid);
    ack(&mut s, &sid, &r, true);
    read(&mut s, &sid, &r);
    silent(&mut s, &sid, &turn);
    let blue = s.say("c1", "in blue");
    let b = steer_attempt(&mut s, &sid);
    read(&mut s, &sid, &b);
    silent(&mut s, &sid, &turn);
    ack(&mut s, &sid, &b, false);
    silent(&mut s, &sid, &turn);
    assert_eq!(
        notices(&s),
        [(red, Some("m2".into())), (blue, Some("m3".into()))]
    );
    assert_eq!(s.original(&a).answers, 0);
}

/// Review r6 of #1795, first case: the harness takes the correction unread,
/// an answer written before it is completed, and the turn ends before the
/// model reads it. The result answers the first message only: the
/// correction keeps its obligation and is told so.
#[test]
fn a_correction_never_read_is_not_answered_by_the_result() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    let b = s.say("c1", "in red");
    let attempt = steer_attempt(&mut s, &sid);
    ack(&mut s, &sid, &attempt, true);
    message(&mut s, &sid, &turn, 1, "Built.");
    s.outcome(&sid, &turn, completed(&["I will build it.", "Built."]));
    assert_eq!(s.outcome_of(&a), "settled");
    assert_eq!(s.original(&a).answers, 1);
    assert_eq!(s.original(&b).answers, 0);
    assert_ne!(s.outcome_of(&b), "settled");
    let told = publish(&mut s, Surface::Telegram);
    let last = told.last().unwrap();
    assert!(
        last.text.contains("before your message was read"),
        "{told:?}"
    );
    assert_eq!(last.destination.message.as_deref(), Some("m2"));
    assert!(
        told.iter()
            .all(|d| d.kind == DeliveryKind::Notice || !d.covers.contains(&b)),
        "{told:?}"
    );
}

/// Review r6 of #1795, second case: the same, and the model reads the
/// correction after the last words and before the end: nothing written
/// after the read answers it.
#[test]
fn a_correction_read_after_the_last_words_is_not_answered_by_them() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    let b = s.say("c1", "in red");
    let attempt = steer_attempt(&mut s, &sid);
    ack(&mut s, &sid, &attempt, true);
    message(&mut s, &sid, &turn, 1, "Built.");
    read(&mut s, &sid, &attempt);
    s.outcome(&sid, &turn, completed(&["I will build it.", "Built."]));
    assert_eq!(s.outcome_of(&a), "settled");
    assert_eq!(s.original(&b).answers, 0);
    assert_ne!(s.outcome_of(&b), "settled");
    // A part completed after the read answers it.
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I will build it.");
    let b = s.say("c1", "in red");
    let attempt = steer_attempt(&mut s, &sid);
    ack(&mut s, &sid, &attempt, true);
    message(&mut s, &sid, &turn, 1, "Built.");
    read(&mut s, &sid, &attempt);
    s.outcome(
        &sid,
        &turn,
        completed(&["I will build it.", "Built.", "In red now."]),
    );
    assert_eq!(s.original(&b).answers, 1);
    assert_eq!(s.outcome_of(&b), "settled");
}

/// Review r6 of #1795: an answer to the steer that comes after its turn
/// ended, unread, is no answer to it either.
#[test]
fn a_correction_acknowledged_unread_after_the_end_is_not_answered() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let a = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    let b = s.say("c1", "in red");
    let attempt = steer_attempt(&mut s, &sid);
    s.complete(&sid, &turn, "Built.");
    ack(&mut s, &sid, &attempt, true);
    assert_eq!(s.outcome_of(&a), "settled");
    assert_eq!(s.original(&b).answers, 0);
    assert_ne!(s.outcome_of(&b), "settled");
}

/// #2189: whoever speaks to a microphone waits for the words as they come too:
/// each text is the conversation's as the harness completes it, once.
#[test]
fn what_is_heard_is_told_as_it_is_written() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.hear("c1", "are you there?");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "I am here.");
    assert_eq!(seen(&mut s), ["I am here."]);
    message(&mut s, &sid, &turn, 1, "It is noon.");
    assert_eq!(seen(&mut s), ["It is noon."]);
    s.outcome(&sid, &turn, completed(&["I am here.", "It is noon."]));
    assert!(seen(&mut s).is_empty());
}

/// #2189: what was heard of an answer is told also to a goal that goes on, which
/// reads no message.
#[test]
fn a_goal_that_goes_on_reads_what_was_heard() {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    let heard = s.hear("c1", "are you there?");
    s.serve(&sid, "I am here.");
    let t = s.t();
    (s.core)
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    if let Some(turn) = s.take_core_continuation(&sid) {
        s.complete(&sid, &turn, "a step");
    }
    let answer = (s.core.deliveries().find(|d| d.covers.contains(&heard))).unwrap();
    let (answer, t) = (answer.id.clone(), s.t());
    assert!(
        s.core
            .said_aloud(t, &answer, AloudOutcome::NotSpoken)
            .unwrap()
    );
    s.drain();
    let ask = AdapterEvent::ContinuationRequest {
        request: RequestId::new("r"),
        goal_revision: s.obs().goals[0].revision,
    };
    s.event(&sid, ask);
    let given = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }));
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { note, .. },
        ..
    }) = given
    else {
        panic!("{given:?}");
    };
    assert!(note.is_some_and(|n| n.contains("\"I am here.\": not said")));
}
