use daimon_core::contract::{AdapterEvent, Capabilities};
use daimon_core::ids::{DeliveryId, SessionId, TurnId};
use daimon_core::model::{ResultPart, Surface, TurnResult};
use daimon_core::{CoreConfig, Store};

use super::*;
use crate::ledger::sim::{Sim, c, caps, config};

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

/// As a production entry is configured: what is said on the way stands in one
/// message that is edited.
fn sim() -> (Sim, SessionId) {
    let config = CoreConfig {
        progress_message: true,
        ..config()
    };
    let caps = Capabilities {
        part_audiences: false,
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
