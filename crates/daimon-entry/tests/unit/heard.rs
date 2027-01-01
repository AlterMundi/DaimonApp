use daimon_core::contract::{AdapterEvent, Capabilities, Request, SteerAck, TurnInput};
use daimon_core::ids::{DeliveryId, SessionId, TurnId};
use daimon_core::model::{RefusalReason, ResultPart, Surface, TurnResult};
use daimon_core::{CoreConfig, Store};

use super::*;
use crate::ledger::sim::{Sim, c, caps, config};

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

/// As a production entry is configured: what is said on the way stands in one
/// message that is edited.
fn sim() -> (Sim, SessionId) {
    sim_as(true)
}

/// The same, on a harness that takes messages into a running turn or not.
fn sim_as(steer: bool) -> (Sim, SessionId) {
    let config = CoreConfig {
        progress_message: true,
        ..config()
    };
    let caps = Capabilities {
        part_audiences: false,
        steer,
        ..caps()
    };
    let mut s = Sim::with(config, ok(Store::memory()), caps);
    let sid = s.conversation("c1", "alpha");
    (s, sid)
}

fn say(s: &mut Sim, sid: &SessionId, turn: &TurnId, number: u32, text: &str) {
    let (turn, text) = (turn.clone(), text.into());
    s.event(sid, AdapterEvent::Message { turn, number, text });
}

fn completed(texts: &[&str]) -> TurnResult {
    let part = |text: &&str| ResultPart {
        text: (*text).into(),
        audience: None,
    };
    TurnResult::Completed {
        parts: texts.iter().map(part).collect(),
        files: Vec::new(),
    }
}

fn publish(s: &mut Sim) {
    let due: Vec<DeliveryId> = (s.core.pending_deliveries(Surface::Telegram).into_iter())
        .map(|d| d.id)
        .collect();
    for (n, id) in due.iter().enumerate() {
        let t = s.t();
        ok(s.core.delivery_sending(t, id));
        ok(s.core.delivery_published(t, id, Some(format!("m{n}"))));
    }
}

/// The dedup of the first thing heard, and of the next.
const FIRST: &str = "h1";

fn asked(s: &Sim, dedup: &str, after: usize) -> Value {
    next(&s.core, &c("c1"), dedup, after)
}

fn waits(how: &str) -> Value {
    json!({"state": "not_yet", "as": how})
}

fn piece(n: usize, text: &str) -> Value {
    json!({"state": "piece", "piece": n, "kind": "text", "text": text})
}

/// Each text as the conversation has it, in order and once, then the end.
#[test]
fn its_answer_is_given_piece_by_piece_and_then_its_end() {
    let (mut s, sid) = sim();
    assert_eq!(asked(&s, FIRST, 0), waits("not_here"));
    s.hear("c1", "are you there?");
    let (turn, _) = s.start(&sid);
    assert_eq!(asked(&s, FIRST, 0), waits("working"));
    say(&mut s, &sid, &turn, 0, "I am here.");
    assert_eq!(asked(&s, FIRST, 0), piece(1, "I am here."));
    assert_eq!(asked(&s, FIRST, 1), waits("working"));
    say(&mut s, &sid, &turn, 1, "It is noon.");
    publish(&mut s);
    let texts = ["I am here.", "It is noon.", "Bye."];
    s.outcome(&sid, &turn, completed(&texts));
    for (after, text) in texts.iter().enumerate() {
        assert_eq!(asked(&s, FIRST, after), piece(after + 1, text));
    }
    let end = json!({"state": "finished", "as": "answered", "pieces": 3});
    assert_eq!(asked(&s, FIRST, 3), end);
    publish(&mut s);
    assert_eq!(asked(&s, FIRST, 3), end);
    // Of anything that was not heard, nothing is told here.
    let wrote = s.say("c1", "hello");
    let id = (s.core.originals().find(|o| o.id == wrote)).and_then(|o| o.dedup.clone());
    assert_eq!(asked(&s, &id.unwrap_or_default(), 0), waits("not_here"));
}

/// The text that the progress message holds and the answer carries again is
/// given once.
#[test]
fn the_last_text_said_on_the_way_is_given_once() {
    let (mut s, sid) = sim();
    s.hear("c1", "are you there?");
    let (turn, _) = s.start(&sid);
    say(&mut s, &sid, &turn, 0, "I look.");
    say(&mut s, &sid, &turn, 1, "It is noon.");
    publish(&mut s);
    s.outcome(&sid, &turn, completed(&["I look.", "It is noon."]));
    let moved = |d: &Delivery| matches!(d.progress, Some(ProgressText::Moved { .. }));
    assert!(s.core.deliveries().any(moved));
    let end = asked(&s, FIRST, 2);
    assert_eq!(end["state"], "finished", "{end}");
}

/// What its door held, and what ended and nobody knows how.
#[test]
fn what_is_held_and_what_failed_say_so() {
    let (mut s, sid) = sim();
    s.hear_counted("c1", "past it", true);
    assert_eq!(asked(&s, FIRST, 0), waits("held"));
    s.hear("c1", "again");
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    let end = (0..3).map(|after| asked(&s, "h2", after)).last();
    let end = end.unwrap_or_default();
    assert_eq!(
        (&end["state"], &end["as"]),
        (&"finished".into(), &"failed".into())
    );
}

/// Something heard, and the dedup under which it was given.
fn hear(s: &mut Sim, text: &str) -> String {
    hear_in(s, "kitchen", text)
}

fn hear_in(s: &mut Sim, place: &str, text: &str) -> String {
    let id = s.hear_in(place, "c1", text);
    let given = s.core.originals().find(|o| o.id == id);
    given_as(given.and_then(|o| o.dedup.as_deref()).unwrap_or_default()).into()
}

/// What the core offers to the turn that runs, as the harness answers it.
fn steered(s: &mut Sim, sid: &SessionId, ack: SteerAck) -> Option<TurnInput> {
    let steer = s.take_request(sid, |r| matches!(r, Request::Steer { .. }));
    let Some(Request::Steer { input, .. }) = steer else {
        return None;
    };
    let taken = input.clone();
    let attempt = input.attempt;
    let unread = false;
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt,
            ack,
            unread,
        },
    );
    Some(taken)
}

fn with(dedup: &str) -> Value {
    json!({"state": "joined", "with": dedup})
}

/// The next turn, on this alone, has its own answer.
fn has_its_own(s: &mut Sim, sid: &SessionId, dedup: &str) {
    let (turn, inputs) = s.start(sid);
    assert_eq!(inputs.len(), 1);
    s.outcome(sid, &turn, completed(&["Its own."]));
    assert_eq!(asked(s, dedup, 0), piece(1, "Its own."));
}

/// Two heard before the turn share it, and its answer is read by the first. In
/// the turn of a person they do not go.
#[test]
fn two_heard_before_the_turn_are_answered_once() {
    let (mut s, sid) = sim();
    s.say("c1", "hello");
    let (turn, _) = s.start(&sid);
    let (one, two) = (hear(&mut s, "what time is it?"), hear(&mut s, "time is it"));
    assert!(steered(&mut s, &sid, SteerAck::Incorporated).is_none());
    assert_eq!(asked(&s, &two, 0), waits("waiting"));
    s.outcome(&sid, &turn, completed(&["Hello."]));
    let (turn, inputs) = s.start(&sid);
    let texts: Vec<&str> = inputs.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["what time is it?", "time is it"], "each as it was");
    assert_eq!(asked(&s, &two, 0), with(&one));
    s.outcome(&sid, &turn, completed(&["It is noon."]));
    assert_eq!(asked(&s, &one, 0), piece(1, "It is noon."));
    assert_eq!(asked(&s, &one, 1)["state"], "finished");
    assert_eq!(asked(&s, &two, 0), with(&one));
}

/// One heard while another is being answered joins its turn; once that ended,
/// or where the harness no longer takes it, it has its own.
#[test]
fn one_heard_while_another_is_answered_joins_it() {
    let (mut s, sid) = sim();
    let one = hear(&mut s, "what time is it?");
    let (turn, _) = s.start(&sid);
    say(&mut s, &sid, &turn, 0, "I look.");
    let two = hear(&mut s, "time is it");
    assert_eq!(asked(&s, &two, 0), waits("working"), "nobody took it yet");
    let taken = steered(&mut s, &sid, SteerAck::Incorporated);
    assert_eq!(taken.map(|i| i.text).as_deref(), Some("time is it"));
    assert_eq!(asked(&s, &two, 0), with(&one));
    let late = hear(&mut s, "and the day?");
    assert!(steered(&mut s, &sid, SteerAck::Declined).is_some());
    assert_eq!(asked(&s, &late, 0), waits("waiting"));
    s.outcome(&sid, &turn, completed(&["I look.", "It is noon."]));
    for (after, text) in ["I look.", "It is noon."].iter().enumerate() {
        assert_eq!(asked(&s, &one, after), piece(after + 1, text));
    }
    assert_eq!(asked(&s, &one, 2)["state"], "finished");
    has_its_own(&mut s, &sid, &late);
    let after = hear(&mut s, "thank you");
    has_its_own(&mut s, &sid, &after);
}

/// A person who writes between the two keeps their place: what is heard after
/// it waits for its own turn.
#[test]
fn a_person_between_two_heard_keeps_them_apart() {
    let (mut s, sid) = sim();
    let one = hear(&mut s, "what time is it?");
    let (turn, _) = s.start(&sid);
    s.say("c1", "I write");
    let two = hear(&mut s, "time is it");
    let taken = steered(&mut s, &sid, SteerAck::Incorporated);
    assert_eq!(taken.map(|i| i.text).as_deref(), Some("I write"));
    assert!(steered(&mut s, &sid, SteerAck::Incorporated).is_none());
    s.outcome(&sid, &turn, completed(&["Noon."]));
    assert_eq!(asked(&s, &one, 0), piece(1, "Noon."));
    has_its_own(&mut s, &sid, &two);
}

/// A harness that takes nothing into a running turn answers it in the next.
#[test]
fn a_harness_without_steer_answers_the_second_in_the_next_turn() {
    let (mut s, sid) = sim_as(false);
    hear(&mut s, "what time is it?");
    let (turn, _) = s.start(&sid);
    let two = hear(&mut s, "time is it");
    assert!(steered(&mut s, &sid, SteerAck::Incorporated).is_none());
    assert_eq!(asked(&s, &two, 0), waits("waiting"));
    s.outcome(&sid, &turn, completed(&["Noon."]));
    has_its_own(&mut s, &sid, &two);
}

/// The same sentence by the microphones of two places is one turn and one
/// answer: the places are not compared, and the model reads each one's own.
#[test]
fn the_same_call_heard_in_two_places_is_answered_once() {
    let (mut s, sid) = sim();
    let one = hear_in(&mut s, "the laboratory", "what time is it?");
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].author.contains("the laboratory"));
    let two = hear_in(&mut s, "the living room", "what time is it?");
    let taken = steered(&mut s, &sid, SteerAck::Incorporated);
    assert!(taken.is_some_and(|i| i.author.contains("the living room")));
    s.outcome(&sid, &turn, completed(&["It is noon."]));
    assert!(s.take_prepare(&sid).is_none(), "a second turn");
    let answers = s.core.deliveries().filter(|d| d.text == "It is noon.");
    assert_eq!(answers.count(), 1);
    assert_eq!(asked(&s, &one, 0), piece(1, "It is noon."));
    assert_eq!(asked(&s, &one, 1)["state"], "finished");
    assert_eq!(asked(&s, &two, 0), with(&one));
}

fn receipt(s: &mut Sim, dedup: &str, piece: usize, how: Value) -> Result<String, String> {
    let dedup = dedup.into();
    let how = ok(serde_json::from_value(how));
    let t = s.t();
    let said = Receipt { dedup, piece, how };
    let answer = record(&mut s.core, t, &c("c1"), said)?;
    Ok(answer["state"].as_str().unwrap_or_default().into())
}

fn spoken() -> Value {
    json!({"outcome": "spoken"})
}

fn cut(text: &str) -> Value {
    json!({"outcome": "cut", "text": text})
}

/// One heard, answered in these texts.
fn answered(s: &mut Sim, sid: &SessionId, texts: &[&str]) -> String {
    let one = hear(s, "what time is it?");
    let (turn, _) = s.start(sid);
    for (n, text) in (0..).zip(texts) {
        say(s, sid, &turn, n, text);
    }
    s.outcome(sid, &turn, completed(texts));
    one
}

/// A receipt is of one piece of one answer, and is given once: another for the
/// same piece, or a cut that is not its beginning, is refused.
#[test]
fn a_receipt_is_of_a_piece_and_is_given_once() {
    let (mut s, sid) = sim();
    let one = answered(&mut s, &sid, &["It is\nnoon.", "Good day."]);
    for (dedup, piece, how) in [
        ("other", 1, spoken()),
        (one.as_str(), 0, spoken()),
        (one.as_str(), 3, spoken()),
        (one.as_str(), 1, cut("noon")),
        (one.as_str(), 1, cut(" ")),
    ] {
        assert!(receipt(&mut s, dedup, piece, how).is_err());
    }
    let heard = receipt(&mut s, &one, 1, cut("It  is no"));
    assert_eq!(heard.as_deref(), Ok("recorded"));
    let again = receipt(&mut s, &one, 1, cut("It is no"));
    assert_eq!(again.as_deref(), Ok("already"));
    for other in [spoken(), cut("It is")] {
        assert!(receipt(&mut s, &one, 1, other).is_err());
    }
}

/// The receipts begin what the model reads next, before the words of whoever
/// speaks, in the order of the pieces and once; and they open no turn.
#[test]
fn the_next_turn_begins_with_what_was_heard_of_the_last_answer() {
    let (mut s, sid) = sim();
    let one = answered(&mut s, &sid, &["It is noon.", "Good day.", "Bye."]);
    for (piece, how) in [
        (3, json!({"outcome": "not_spoken"})),
        (2, cut("Good")),
        (1, spoken()),
    ] {
        ok(receipt(&mut s, &one, piece, how));
    }
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "a receipt opened a turn");
    hear(&mut s, "and the day?");
    let Some((turn, inputs)) = s.take_prepare(&sid) else {
        panic!("no turn");
    };
    let text = &inputs[0].text;
    let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
    let order = [
        at("\"It is noon.\": said whole"),
        at("\"Good day.\": cut, approximately after \"Good\""),
        at("\"Bye.\": not said"),
        at("and the day?"),
    ];
    assert!(order.is_sorted(), "{text}");
    // A turn that never did its work told nothing.
    let busy = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Busy,
        reset: None,
    };
    s.outcome(&sid, &turn, busy);
    s.advance(60_000);
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("said whole"));
    s.outcome(&sid, &turn, completed(&["Friday."]));
    s.say("c1", "hello");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "hello", "told once, and the rest not known");
}

/// Whoever speaks over the answer is heard while its turn runs: what was cut
/// goes with what they say. If the harness does not take it, with the next turn,
/// whatever opens it.
#[test]
fn a_receipt_goes_with_what_is_heard_right_after_it() {
    let (mut s, sid) = sim();
    let one = hear(&mut s, "what time is it?");
    let (turn, _) = s.start(&sid);
    say(&mut s, &sid, &turn, 0, "It is noon.");
    ok(receipt(&mut s, &one, 1, cut("It is")));
    hear(&mut s, "wait");
    let taken = steered(&mut s, &sid, SteerAck::Declined);
    let taken = taken.map(|i| i.text).unwrap_or_default();
    assert!(
        taken.starts_with("[core: ") && taken.ends_with("\n\nwait"),
        "{taken}"
    );
    s.outcome(&sid, &turn, completed(&["It is noon."]));
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, taken);
    hear(&mut s, "one more");
    let taken = steered(&mut s, &sid, SteerAck::Incorporated);
    assert_eq!(taken.map(|i| i.text).as_deref(), Some("one more"));
    s.outcome(&sid, &turn, completed(&["Yes."]));
    let person = answered(&mut s, &sid, &["Here."]);
    ok(receipt(&mut s, &person, 1, spoken()));
    s.say("c1", "I write");
    let (_, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("\"Here.\": said whole"));
    assert!(inputs[0].text.ends_with("\n\nI write"));
}
