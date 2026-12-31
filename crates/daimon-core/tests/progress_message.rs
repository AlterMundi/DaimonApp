//! #1931: the texts of a running turn stand in one message that is edited;
//! the answer is a message of its own, and nothing is ever missing from the
//! chat.

mod common;

use std::collections::BTreeMap;

use common::{Sim, caps};
use daimon_core::contract::{AdapterEvent, Capabilities, ContinuationDecision, Request, SteerAck};
use daimon_core::engine::status_line::StatusEnd;
use daimon_core::ids::{DeliveryId, HumanId, SessionId, Timestamp, TurnId};
use daimon_core::model::Spend;
use daimon_core::model::{
    Author, Delivery, DeliveryKind, DeliveryState, ProgressText, ResolveAction, ResultPart,
    Surface, TurnResult,
};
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
        turn_deadline_ms: 600_000,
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

/// The answer that took each of the texts that stood in a progress message, by
/// what both say. A text that is moving names the same answer.
fn took(s: &Sim) -> Vec<(DeliveryId, String)> {
    let all = s.obs().deliveries;
    let find = |id: &DeliveryId| all.iter().find(|d| d.id == *id).unwrap();
    for d in &all {
        if let Some(ProgressText::Moved { to }) = &d.progress {
            assert_eq!(find(to).took.as_ref(), Some(&d.id));
        }
    }
    (all.iter())
        .filter_map(|d| {
            let was = find(d.took.as_ref()?);
            assert_eq!((was.kind, &was.text), (DeliveryKind::Progress, &d.text));
            assert_eq!((d.kind, &d.turn), (DeliveryKind::Answer, &was.turn));
            Some((was.id.clone(), d.text.clone()))
        })
        .collect()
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
        let taken = took(&s);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].1, "Built.");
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
        assert_eq!(took(&s), taken, "also once it is taken out");
    }
}

#[test]
fn a_person_who_settles_an_answer_that_may_be_lost_ends_its_removal() {
    for action in [ResolveAction::Settled, ResolveAction::Dismissed] {
        let (mut s, mut chat) = (sim(), Chat::default());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "build it");
        let (turn, _) = s.start(&sid);
        told(&mut s, &mut chat, &sid, &turn, &["One.", "Built."]);
        s.outcome(&sid, &turn, completed(&["One.", "Built."]));
        let now = s.t();
        let id = s.core.pending_deliveries(Surface::Telegram)[0].id.clone();
        s.core.delivery_sending(now, &id).unwrap();
        s.core.delivery_unacknowledged(now, &id).unwrap();
        let lost = s.obs().deliveries.into_iter().find(|d| d.id == id).unwrap();
        let attempt = lost.state.attempt().unwrap().clone();
        let by = Author::Human {
            id: HumanId::new("100"),
        };
        s.core
            .resolve_delivery(now, (&id, &attempt), action, by, "seen".into())
            .unwrap();
        assert_eq!(chat.all(&mut s), ["One.\n\nBuilt."]);
        let moved = |d: &Delivery| matches!(d.progress, Some(ProgressText::Moved { .. }));
        assert!(!s.core.observe().deliveries.iter().any(moved));
        assert_eq!(took(&s).len(), 1, "a person settles whether it arrived");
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

impl Chat {
    /// One pass for the status lines.
    fn lines(&mut self, s: &mut Sim) -> usize {
        let now = s.t();
        let due = s.core.status_writes(Surface::Telegram, now);
        for w in &due {
            if w.shows {
                s.core.status_writing(now, w).unwrap();
            }
            assert!(w.text.encode_utf16().count() <= 4_096);
            let id = w.message.as_ref().map(|m| m.parse().unwrap());
            let end = match id {
                None => StatusEnd::Sent(self.post(&w.text)),
                Some(id) if !self.shown.contains_key(&id) => StatusEnd::Never,
                Some(id) if w.text.is_empty() => {
                    self.shown.remove(&id);
                    StatusEnd::Done
                }
                Some(id) => {
                    self.shown.insert(id, w.text.clone());
                    StatusEnd::Done
                }
            };
            s.core.status_written(now, w, end).unwrap();
        }
        due.len()
    }
}

fn works(s: &mut Sim, sid: &SessionId, turn: &TurnId, tools: Option<u32>) {
    s.event(
        sid,
        AdapterEvent::Work {
            turn: turn.clone(),
            spend: Spend::default(),
            tools,
        },
    );
}

/// The model says nothing while its harness compacts (1.33): the line says
/// so, and the turn keeps when it began and ended.
#[test]
fn a_turn_whose_harness_compacts_says_so_until_it_goes_on() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    let compacting = |s: &mut Sim, now| {
        let turn = turn.clone();
        s.event(&sid, AdapterEvent::Compacting { turn, now });
        s.obs().turns[0].compacting
    };
    assert_eq!(compacting(&mut s, false), None, "it never began");
    let first = compacting(&mut s, true).unwrap();
    assert_eq!(first.until, None);
    s.advance(10_000);
    assert_eq!(compacting(&mut s, true), Some(first), "told once");
    assert_eq!(chat.lines(&mut s), 1);
    assert!(chat.all(&mut s)[0].contains("\n\nCompacting · "));
    // It compacted, and the turn goes on.
    let ours = Some(turn.clone());
    s.event(&sid, AdapterEvent::Compacted { turn: ours });
    let ended = s.obs().turns[0].compacting.unwrap();
    assert!(ended.since == first.since && ended.until > Some(first.since));
    assert_eq!(compacting(&mut s, false), Some(ended));
    s.advance(30_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert!(chat.all(&mut s)[0].contains("\n\nWorking · "));
    // Another one, that it leaves; and none once the turn ended.
    let second = compacting(&mut s, true).unwrap();
    assert!(second.since > first.since && second.until.is_none());
    let left = compacting(&mut s, false);
    assert!(left.unwrap().until.is_some());
    s.complete(&sid, &turn, "Built.");
    assert_eq!(compacting(&mut s, true), left);
}

/// Its harness compacts now, and that began here.
fn begins_to_compact(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    let turn = turn.clone();
    s.event(sid, AdapterEvent::Compacting { turn, now: true });
    assert_eq!(s.obs().turns[0].compacting.unwrap().until, None);
}

/// It recovers, and is not told to compact any more.
fn recovers_without_it(s: &Sim) {
    let t = &s.obs().turns[0];
    assert_eq!(t.state, "recovering");
    assert!(t.compacting.unwrap().until.is_some());
}

/// Nobody sees whether a harness still compacts once its worker is gone
/// (#2160): the line stops saying so while the turn recovers.
#[test]
fn a_turn_that_lost_its_worker_compacts_no_more() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    begins_to_compact(&mut s, &sid, &turn);
    s.advance(12_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert!(chat.all(&mut s)[0].contains("\n\nCompacting · "));
    s.exit(&sid);
    recovers_without_it(&s);
    s.advance(90_000);
    chat.lines(&mut s);
    assert!(!chat.all(&mut s)[0].contains("Compacting"));
}

/// Nor once the core itself was gone.
#[test]
fn a_turn_that_lost_its_core_compacts_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), plain());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    begins_to_compact(&mut s, &sid, &turn);
    let now = s.t().0;
    drop(s);
    let s = Sim::reopen(&path, config(), plain(), now + 1_000);
    recovers_without_it(&s);
}

#[test]
fn a_quiet_turn_has_a_last_line_that_goes_with_the_next_text_and_with_the_turn() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    // No progress message yet: no line, however long it takes.
    s.advance(20_000);
    assert_eq!(chat.lines(&mut s), 0);
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    works(&mut s, &sid, &turn, Some(2));
    s.advance(9_000);
    assert_eq!(chat.lines(&mut s), 0, "not quiet for long");
    s.advance(1_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert_eq!(
        chat.all(&mut s),
        ["One.\n\nWorking · 32 s · 2 tools running"]
    );
    s.advance(29_000);
    assert_eq!(chat.lines(&mut s), 0, "seldom");
    // An event without a number leaves the last one; one tool ends.
    works(&mut s, &sid, &turn, None);
    s.advance(1_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert_eq!(
        chat.all(&mut s),
        ["One.\n\nWorking · 1 min · 2 tools running"]
    );
    // A text takes its place, and another comes after the quiet and the pause.
    message(&mut s, &sid, &turn, 1, "Two.");
    s.advance(2_000);
    chat.pass(&mut s);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo."]);
    works(&mut s, &sid, &turn, Some(0));
    s.advance(12_000);
    assert_eq!(chat.lines(&mut s), 0, "seldom, also with a new text");
    s.advance(20_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo.\n\nWorking · 1 min"]);
    s.outcome(&sid, &turn, completed(&["One.", "Two.", "Built."]));
    chat.pass(&mut s);
    chat.lines(&mut s);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo.", "Built."]);
    assert_eq!(chat.lines(&mut s), 0);
}

#[test]
fn a_message_that_is_full_leaves_no_line_behind_and_a_deleted_one_gets_none() {
    let (mut s, mut chat) = (sim(), Chat::default());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    let long = "x".repeat(4_000);
    told(&mut s, &mut chat, &sid, &turn, &[&long]);
    s.advance(10_000);
    assert_eq!(chat.lines(&mut s), 1);
    message(&mut s, &sid, &turn, 1, &"y".repeat(200));
    s.advance(2_000);
    chat.pass(&mut s);
    assert_eq!(chat.lines(&mut s), 1, "out of the one before");
    assert_eq!(chat.all(&mut s), [long, "y".repeat(200)]);
    // A person deletes the message: the line brings nothing back.
    chat.shown.remove(&2);
    s.advance(60_000);
    assert_eq!(chat.lines(&mut s), 1);
    s.advance(60_000);
    assert_eq!(chat.lines(&mut s), 0);
    assert_eq!(chat.all(&mut s).len(), 1);
}

fn writes(s: &mut Sim, sid: &SessionId, turn: &TurnId, text: &str) {
    s.event(
        sid,
        AdapterEvent::Progress {
            turn: turn.clone(),
            text: text.into(),
        },
    );
}

/// A running turn that has completed no text.
fn silent() -> (Sim, Chat, SessionId, TurnId) {
    let mut s = sim();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    (s, Chat::default(), sid, turn)
}

#[test]
fn what_is_being_written_is_seen_below_the_texts_and_leaves_with_the_next() {
    let (mut s, mut chat, sid, turn) = silent();
    told(&mut s, &mut chat, &sid, &turn, &["One."]);
    // Some harnesses say again what they completed.
    writes(&mut s, &sid, &turn, "One.");
    s.advance(10_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert_eq!(chat.all(&mut s), ["One.\n\nWorking · 12 s"]);
    writes(&mut s, &sid, &turn, "One.\n\nTwo is");
    s.advance(29_000);
    assert_eq!(chat.lines(&mut s), 0, "no sooner than the line");
    s.advance(1_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo is\n\nWorking · 42 s"]);
    let owed = s.obs().deliveries.len();
    assert_eq!(owed, 1, "what is being written is no delivery");
    message(&mut s, &sid, &turn, 1, "Two is done.");
    s.advance(2_000);
    assert_eq!(chat.all(&mut s), ["One.\n\nTwo is done."]);
    // Past the message's limit its end is what is seen.
    writes(
        &mut s,
        &sid,
        &turn,
        &format!("{}the end", "word ".repeat(2_000)),
    );
    s.advance(40_000);
    assert_eq!(chat.lines(&mut s), 1);
    let shown = chat.all(&mut s).remove(0);
    assert!(
        shown.starts_with("One.\n\nTwo is done.\n\n… word "),
        "{shown}"
    );
    assert!(shown.ends_with("the end\n\nWorking · 1 min"), "{shown}");
    assert!(shown.encode_utf16().count() > 4_000);
    // Stopped, it says no more, and only the texts stay.
    let now = s.t();
    (s.core.stop(now, &common::c("c1"), &common::human())).unwrap();
    s.advance(40_000);
    chat.lines(&mut s);
    assert!(!chat.all(&mut s).iter().any(|t| t.contains("word")));
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: daimon_core::model::InterruptCause::Requested,
            parts: Vec::new(),
        },
    );
    chat.pass(&mut s);
    chat.lines(&mut s);
    assert_eq!(chat.all(&mut s)[0], "One.\n\nTwo is done.");
}

#[test]
fn a_turn_with_no_text_yet_gets_its_message_when_it_writes() {
    let (mut s, mut chat, sid, turn) = silent();
    writes(&mut s, &sid, &turn, "On");
    s.advance(9_000);
    assert_eq!(chat.lines(&mut s), 0, "not quiet for long");
    s.advance(1_000);
    assert_eq!(chat.lines(&mut s), 1);
    assert_eq!(chat.all(&mut s), ["On\n\nWorking · 10 s"]);
    // The text takes its place, in the same message.
    message(&mut s, &sid, &turn, 0, "One.");
    s.advance(2_000);
    assert_eq!(chat.all(&mut s), ["One."]);
    assert_eq!(chat.next, 1);
    s.outcome(&sid, &turn, completed(&["One.", "Built."]));
    chat.lines(&mut s);
    assert_eq!(chat.all(&mut s), ["One.", "Built."]);
}

#[test]
fn an_answer_seen_while_it_was_written_is_there_before_that_goes() {
    for last in [Some("The answer."), None] {
        let (mut s, mut chat, sid, turn) = silent();
        writes(&mut s, &sid, &turn, "The ans");
        s.advance(10_000);
        assert_eq!(chat.lines(&mut s), 1);
        let answer: Vec<&str> = last.into_iter().collect();
        s.outcome(&sid, &turn, completed(&answer));
        if last.is_some() {
            assert_eq!(chat.lines(&mut s), 0, "the answer first");
        }
        chat.pass(&mut s);
        assert_eq!(chat.lines(&mut s), 1);
        let shown = chat.all(&mut s);
        assert!(!shown.iter().any(|t| t.contains("Working")), "{shown:?}");
        assert_eq!(
            shown.iter().filter(|t| *t == "The answer.").count(),
            answer.len()
        );
        assert_eq!(chat.lines(&mut s), 0);
    }
}

#[test]
fn a_first_message_that_may_be_there_is_never_sent_again() {
    let (mut s, mut chat, sid, turn) = silent();
    writes(&mut s, &sid, &turn, "On");
    s.advance(10_000);
    let now = s.t();
    let due = s.core.status_writes(Surface::Telegram, now);
    // Proven not sent: again, no sooner than the line.
    s.core.status_writing(now, &due[0]).unwrap();
    s.core
        .status_written(now, &due[0], StatusEnd::Unsent)
        .unwrap();
    assert_eq!(chat.lines(&mut s), 0);
    s.advance(30_000);
    let now = s.t();
    let due = s.core.status_writes(Surface::Telegram, now);
    assert_eq!(due.len(), 1);
    // Its answer never came.
    s.core.status_writing(now, &due[0]).unwrap();
    s.advance(60_000);
    writes(&mut s, &sid, &turn, "One");
    assert_eq!(chat.lines(&mut s), 0);
    message(&mut s, &sid, &turn, 0, "One.");
    s.advance(2_000);
    assert_eq!(chat.all(&mut s), ["One."]);
}

/// A Stop holds what the session writes late, for as long as it lasts: what
/// was shown of the turn does not wait for it.
#[test]
fn a_late_text_that_a_stop_holds_keeps_nothing_half_written() {
    let (mut s, mut chat, sid, turn) = silent();
    writes(&mut s, &sid, &turn, "Half a");
    s.advance(10_000);
    assert_eq!(chat.lines(&mut s), 1);
    let now = s.t();
    (s.core.stop(now, &common::c("c1"), &common::human())).unwrap();
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: daimon_core::model::InterruptCause::Requested,
            parts: Vec::new(),
        },
    );
    s.event(
        &sid,
        AdapterEvent::LateText {
            id: "late".into(),
            turn: Some(turn.clone()),
            text: "Late.".into(),
        },
    );
    let owed = |s: &Sim| {
        let all = s.obs().deliveries;
        all.iter()
            .any(|d| d.text.contains("Late.") && d.state == DeliveryState::Pending)
    };
    assert!(owed(&s), "the late text is held");
    chat.lines(&mut s);
    let shown = chat.all(&mut s);
    assert!(!shown.iter().any(|t| t.contains("Half a")), "{shown:?}");
    assert!(owed(&s), "and still is");
}

/// A turn that serves nobody (a goal's) writes, and a person writes to it: its
/// draft begins no message for them before its model read theirs.
#[test]
fn a_draft_begins_no_message_for_who_was_not_read_yet() {
    let mut s = sim();
    let mut chat = Chat::default();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    chat.pass(&mut s);
    let now = s.t();
    (s.core)
        .set_goal(now, &common::c("c1"), "write".into(), common::human())
        .unwrap();
    s.drain();
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: daimon_core::ids::RequestId::new("r"),
            goal_revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, .. },
        ..
    }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("no continuation");
    };
    writes(&mut s, &sid, &turn, "Chapter one");
    s.say("c1", "in red");
    let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer");
    };
    let attempt = input.attempt;
    s.event(
        &sid,
        AdapterEvent::Steered {
            attempt: attempt.clone(),
            ack: SteerAck::Incorporated,
            unread: true,
        },
    );
    s.advance(12_000);
    assert_eq!(chat.lines(&mut s), 0);
    s.event(&sid, AdapterEvent::SteerRead { attempt });
    s.advance(12_000);
    assert_eq!(chat.lines(&mut s), 1);
}
