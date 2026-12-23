//! #1931: the texts of a running turn stand in one message that is edited;
//! the answer is a message of its own, and nothing is ever missing from the
//! chat.

mod common;

use std::collections::BTreeMap;

use common::{Sim, caps};
use daimon_core::contract::{AdapterEvent, Capabilities, Request, SteerAck};
use daimon_core::ids::{SessionId, Timestamp, TurnId};
use daimon_core::model::{DeliveryState, ResultPart, Surface, TurnResult};
use daimon_core::{CoreConfig, Store};

fn plain() -> Capabilities {
    Capabilities {
        part_audiences: false,
        ..caps()
    }
}

fn config() -> CoreConfig {
    CoreConfig {
        progress_message: true,
        ..common::config()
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

fn completed(texts: &[&str]) -> TurnResult {
    TurnResult::Completed {
        parts: (texts.iter())
            .map(|t| ResultPart {
                text: (*t).into(),
                audience: None,
            })
            .collect(),
        files: Vec::new(),
    }
}

/// What a person sees, and the entry's part in it.
#[derive(Default)]
struct Chat {
    shown: BTreeMap<u32, String>,
    next: u32,
    edits: usize,
}

impl Chat {
    fn post(&mut self, text: &str) -> String {
        self.next += 1;
        self.shown.insert(self.next, text.into());
        self.next.to_string()
    }

    fn has(&self, id: &str) -> bool {
        self.shown.contains_key(&id.parse().unwrap())
    }

    /// One pass of the entry's loop.
    fn pass(&mut self, s: &mut Sim) {
        let now = s.t();
        for d in s.core.pending_deliveries(Surface::Telegram) {
            if s.core.progress_waits(&d, now) {
                continue;
            }
            if d.progress.is_none() {
                s.core.delivery_sending(now, &d.id).unwrap();
                let id = self.post(&d.text);
                s.core.delivery_published(now, &d.id, Some(id)).unwrap();
                continue;
            }
            // Written with an earlier one in this pass.
            let Some(w) = s.core.progress_write(&d.id, now) else {
                continue;
            };
            assert!(w.text.encode_utf16().count() <= 4_096);
            s.core
                .progress_sending(now, &w.deliveries, w.message.as_deref())
                .unwrap();
            let id = match w.message {
                Some(id) if self.has(&id) => {
                    self.edits += 1;
                    self.shown.insert(id.parse().unwrap(), w.text);
                    id
                }
                Some(id) => {
                    s.core.progress_gone(now, &w.deliveries, &id).unwrap();
                    return self.pass(s);
                }
                None => self.post(&w.text),
            };
            s.core
                .progress_published(now, &w.deliveries, Some(&id))
                .unwrap();
        }
    }

    fn removals(&mut self, s: &mut Sim) {
        for r in s.core.progress_removals(Surface::Telegram) {
            let id = r.message.parse().unwrap();
            match r.text {
                Some(text) => self.shown.insert(id, text),
                None => self.shown.remove(&id),
            };
            let now = s.t();
            s.core.progress_removed(now, &r.deliveries).unwrap();
        }
    }

    fn all(&mut self, s: &mut Sim) -> Vec<String> {
        self.pass(s);
        self.removals(s);
        self.shown.values().cloned().collect()
    }
}

/// Shows each text while it is the newest, as a turn that works on does.
fn told(s: &mut Sim, chat: &mut Chat, sid: &SessionId, turn: &TurnId, texts: &[&str]) {
    for (n, text) in (0..).zip(texts) {
        message(s, sid, turn, n, text);
        s.advance(2_000);
        chat.pass(s);
    }
}

#[test]
fn each_text_is_added_to_one_message_and_the_answer_is_a_new_one() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One.", "Two.", "Three."]);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo.\n\nThree."]);
    assert_eq!((chat.next, chat.edits), (1, 2));
    message(&mut s, &sid, &turn, 3, "Built.");
    // It waits: it may be the answer, and proves to be.
    assert_eq!(chat.all(&mut s).len(), 1);
    s.outcome(
        &sid,
        &turn,
        completed(&["One.", "Two.", "Three.", "Built."]),
    );
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo.\n\nThree.", "Built."]);
    assert_eq!(s.outcome_of(&o), "settled");
    assert!(s.original(&o).receipts.publication.is_some());
}

#[test]
fn a_turn_with_one_text_has_no_progress_message() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hi");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "Hello.");
    assert_eq!(chat.all(&mut s), [""; 0]);
    s.outcome(&sid, &turn, completed(&["Hello."]));
    assert_eq!(chat.all(&mut s), ["Hello."]);
    assert_eq!(chat.next, 1);
}

/// The answer was shown as progress before the turn's end: it is published
/// as a message of its own first, and only then taken out.
#[test]
fn an_answer_shown_early_is_never_missing_from_the_chat() {
    for texts in [&["One.", "Built."][..], &["Built."]] {
        let (mut s, mut chat) = (sim(), Chat::default());
        let sid = s.conversation("c1", "alpha");
        let o = s.say("c1", "build it");
        let (turn, _) = s.start(&sid);
        told(&mut s, &mut chat, &sid, &turn, texts);
        s.outcome(&sid, &turn, completed(texts));
        assert!(s.core.progress_removals(Surface::Telegram).is_empty());
        assert!(s.original(&o).receipts.publication.is_none());
        // Handed over and not confirmed, or lost: it stays where it is.
        let now = s.t();
        let answer = s.core.pending_deliveries(Surface::Telegram);
        assert_eq!(answer.len(), 1);
        s.core.delivery_sending(now, &answer[0].id).unwrap();
        assert!(s.core.progress_removals(Surface::Telegram).is_empty());
        s.core.delivery_unacknowledged(now, &answer[0].id).unwrap();
        assert!(s.core.progress_removals(Surface::Telegram).is_empty());
        let id = chat.post("Built.");
        s.core
            .delivery_published(now, &answer[0].id, Some(id))
            .unwrap();
        let mut expected = texts[..texts.len() - 1].to_vec();
        expected.push("Built.");
        assert_eq!(chat.all(&mut s), expected);
        assert_eq!(s.outcome_of(&o), "settled");
        assert!(s.core.progress_removals(Surface::Telegram).is_empty());
    }
}

#[test]
fn a_full_message_is_followed_by_a_new_one_and_no_text_is_lost() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "tell me all");
    let (turn, _) = s.start(&sid);
    let (a, b) = ("a".repeat(3_000), "b".repeat(1_094));
    let long = "A sentence of the plan. ".repeat(400);
    // 3,000 + a blank line + 1,094 fill the message exactly.
    told(&mut s, &mut chat, &sid, &turn, &[&a, &b, "c", &long, "d"]);
    s.outcome(&sid, &turn, completed(&[&a, &b, "c", &long, "d", "End."]));
    let shown = chat.all(&mut s);
    assert_eq!(shown[0], format!("{a}\n\n{b}"));
    assert_eq!(shown[1], "c");
    assert_eq!(shown.last().unwrap(), "End.");
    let plan = shown[2..shown.len() - 1].concat();
    assert_eq!(plan, format!("{long}\n\nd"));
}

/// A long answer shown early is taken out of every message it filled.
#[test]
fn a_long_answer_shown_early_is_sent_whole_then_taken_out() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "tell me all");
    let (turn, _) = s.start(&sid);
    let long = "A sentence of the plan. ".repeat(400);
    told(&mut s, &mut chat, &sid, &turn, &["One.", &long]);
    s.outcome(&sid, &turn, completed(&["One.", &long]));
    let shown = chat.all(&mut s);
    assert_eq!(shown[0], "One.");
    assert_eq!(shown[1..].concat(), long);
}

#[test]
fn a_message_sent_meanwhile_is_answered_on_its_own_and_moves_nothing() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    s.say("c1", "in red");
    let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer");
    };
    s.event(
        &sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    message(&mut s, &sid, &turn, 1, "In red, then.");
    assert_eq!(chat.all(&mut s), ["One.", "In red, then."]);
    message(&mut s, &sid, &turn, 2, "Two.");
    s.advance(2_000);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo.", "In red, then."]);
    let all = ["One.", "In red, then.", "Two.", "Built."];
    s.outcome(&sid, &turn, completed(&all));
    assert_eq!(
        chat.all(&mut s),
        ["One.\n\nTwo.", "In red, then.", "Built."]
    );
}

#[test]
fn a_message_that_is_gone_is_followed_by_one_with_everything() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One.", "Two."]);
    chat.shown.clear();
    message(&mut s, &sid, &turn, 2, "Three.");
    s.advance(2_000);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo.\n\nThree."]);
}

/// A restart finds an edit under way: it is made again, never asked about.
/// A new message under way may have arrived, and is not repeated.
#[test]
fn a_restart_goes_on_in_the_same_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut chat = Chat::default();
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), plain());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    message(&mut s, &sid, &turn, 1, "Two.");
    s.advance(2_000);
    let now = s.t();
    let due = s.core.pending_deliveries(Surface::Telegram);
    let w = s.core.progress_write(&due[0].id, now).unwrap();
    assert_eq!(w.message.as_deref(), Some("1"));
    s.core
        .progress_sending(now, &w.deliveries, w.message.as_deref())
        .unwrap();
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, config(), plain(), now + 2_000);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo."]);
    assert_eq!(chat.next, 1);

    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    message(&mut s, &sid, &turn, 0, "One.");
    let due = s.core.pending_deliveries(Surface::Telegram);
    let later = Timestamp(s.now + 2_000);
    s.core
        .progress_sending(later, &[due[0].id.clone()], None)
        .unwrap();
    s.core
        .progress_unacknowledged(later, &[due[0].id.clone()])
        .unwrap();
    assert!(matches!(
        s.obs().deliveries[0].state,
        DeliveryState::Uncertain { .. }
    ));
}

/// The edit that adds the second text was made and nobody knows whether it
/// arrived, or the turn ends while it is under way. That text proves to be the
/// answer: it is sent, and is in the progress message no more.
#[test]
fn an_answer_perhaps_added_is_taken_out_too() {
    for (arrived, ends_first, restart) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (false, true, false),
        (true, false, true),
        (false, false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut chat = Chat::default();
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), plain());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "build it");
        let (turn, _) = s.start(&sid);
        told(&mut s, &mut chat, &sid, &turn, &["One."]);
        message(&mut s, &sid, &turn, 1, "Built.");
        s.advance(2_000);
        let now = s.t();
        let due = s.core.pending_deliveries(Surface::Telegram);
        let w = s.core.progress_write(&due[0].id, now).unwrap();
        s.core
            .progress_sending(now, &w.deliveries, w.message.as_deref())
            .unwrap();
        if arrived {
            chat.shown.insert(1, w.text);
        }
        if restart {
            let now = s.now;
            drop(s);
            s = Sim::reopen(&path, config(), plain(), now + 1);
        }
        if ends_first {
            s.outcome(&sid, &turn, completed(&["One.", "Built."]));
        }
        if !restart {
            let now = s.t();
            s.core.progress_unsent(now, &w.deliveries).unwrap();
        }
        if !ends_first && !restart {
            s.outcome(&sid, &turn, completed(&["One.", "Built."]));
        }
        if restart {
            // The turn is recovered with its outcome, or goes on: either way
            // the text stands once.
            assert_eq!(chat.all(&mut s), ["One.\n\nBuilt."]);
        } else {
            assert_eq!(chat.all(&mut s), ["One.", "Built."]);
        }
        assert!(s.core.pending_deliveries(Surface::Telegram).is_empty());
    }
}

/// A message that takes no edit stays as it is: the next texts go on in a new
/// one, silent too, and what was in the first is not said again.
#[test]
fn a_message_that_takes_no_edit_is_followed_by_a_new_one() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    message(&mut s, &sid, &turn, 1, "Two.");
    s.advance(2_000);
    let now = s.t();
    let due = s.core.pending_deliveries(Surface::Telegram);
    let w = s.core.progress_write(&due[0].id, now).unwrap();
    s.core
        .progress_sending(now, &w.deliveries, w.message.as_deref())
        .unwrap();
    s.core.progress_refused(now, &w.deliveries).unwrap();
    assert_eq!(chat.all(&mut s), ["One.", "Two."]);
    message(&mut s, &sid, &turn, 2, "Three.");
    s.advance(2_000);
    assert_eq!(chat.all(&mut s), ["One.", "Two.\n\nThree."]);
    s.outcome(&sid, &turn, completed(&["One.", "Two.", "Three."]));
    assert_eq!(chat.all(&mut s), ["One.", "Two.", "Three."]);
}
