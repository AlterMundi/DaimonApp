//! The sweep of the conversations that sleep: one moves with nobody writing
//! only where nothing of it could begin a turn, and what was asked of it before
//! is closed with nobody told.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, EventKind, FlagStore, Handover, IngressKind,
    JournalEntry, Obligation, WithdrawalIntent, WriterEvidence,
};
use serde_json::{Value, json};

const OLD: u64 = 100;
const TOLD: u64 = OLD + 50;
const MONTH: u64 = 30 * 24 * 60 * 60 * 1_000;

fn asleep() -> (FlagStore, ConversationKey, ConversationKey) {
    let mut s = FlagStore::memory().unwrap();
    let [garden, asker] = [7, 9].map(|t| ConversationKey::topic(100, t));
    s.assign(&asker, Engine::New, 1).unwrap();
    s.old_engine_off(true).unwrap();
    (s, garden, asker)
}

fn ask(s: &mut FlagStore, id: &str, from: &str, to: &ConversationKey, kind: &str, at: u64) {
    let o = Obligation {
        id: id.into(),
        requester: ConversationKey::new(from),
        executor: to.clone(),
        instruction: format!("i-{id}"),
        author: json!({"kind": kind}),
        state: "open".into(),
        epoch: String::new(),
    };
    s.register_obligation(&o, at).unwrap();
}

fn state(s: &FlagStore, id: &str) -> String {
    s.obligation(id).unwrap().unwrap().state
}

fn refused(s: &mut FlagStore, key: &ConversationKey) -> &'static str {
    s.begin_asleep(key, 200, 1_000, false, &[])
        .unwrap()
        .unwrap_err()
}

#[test]
fn one_moves_asleep_only_where_nothing_of_it_begins_a_turn() {
    let (mut s, garden, asker) = asleep();
    let telegram = EntryPoint::Telegram;
    let rename = json!({"message": {"from": {"id": 1}, "forum_topic_edited": {"name": "x"}}});
    s.journal_for_owner(&garden, telegram, IngressKind::Control, "r", &rename, OLD)
        .unwrap();

    ask(&mut s, "a", asker.as_str(), &garden, "session_request", OLD);
    assert_eq!(refused(&mut s, &garden), "a commission of it is open");
    assert_eq!(
        s.close_old("a", &garden, Some("old"), 150, 200).unwrap(),
        None
    );

    s.old_engine_off(false).unwrap();
    assert_eq!(
        refused(&mut s, &garden),
        "the old engine is not switched off"
    );
    s.old_engine_off(true).unwrap();
    assert!(refused(&mut s, &asker).starts_with("it is on the new"));

    // Its leave and that of the others go with it, and it is listed as the sweep's.
    let other = ConversationKey::topic(100, 8);
    s.may_move(std::slice::from_ref(&other), 900).unwrap();
    let h = s
        .begin_asleep(&garden, 200, 1_000, false, &[])
        .unwrap()
        .unwrap();
    assert!(!s.moves_now(&other, 201).unwrap());
    let moves = s.moves_by_message().unwrap();
    assert_eq!(
        (&moves[0]["id"], &moves[0]["by"], moves.len()),
        (&json!(h.id), &json!("sweep"), 1)
    );
    assert_eq!(refused(&mut s, &other), "a move goes on");
    s.abort(&h.id, "x", 201).unwrap();

    for (entry, payload) in [
        (
            telegram,
            json!({"message": {"from": {"id": 1}, "text": "hi"}}),
        ),
        (EntryPoint::Heartbeat, json!({"text": "beat"})),
    ] {
        let (mut s, garden, _) = asleep();
        s.journal_for_owner(&garden, entry, IngressKind::Return, "w", &payload, OLD)
            .unwrap();
        assert_eq!(refused(&mut s, &garden), "something waits in its journal");
    }
}

#[test]
fn an_old_commission_is_closed_as_not_done_and_nobody_is_given_it() {
    let (mut s, garden, asker) = asleep();
    ask(&mut s, "a", asker.as_str(), &garden, "session_request", OLD);
    ask(
        &mut s,
        "done",
        asker.as_str(),
        &garden,
        "session_request",
        OLD,
    );
    for _ in 0..2 {
        assert_eq!(
            s.close_old("a", &garden, Some("not done"), 150, 200)
                .unwrap(),
            None
        );
        assert_eq!(s.close_old("done", &garden, None, 150, 200).unwrap(), None);
    }
    assert_eq!(
        (state(&s, "a"), state(&s, "done")),
        ("returned".into(), "returned".into())
    );
    let [e] = &s.obligation_events(&garden).unwrap()[..] else {
        panic!("one word, of the one that was not done")
    };
    assert_eq!(
        (
            e.body["report"]["state"].as_str(),
            e.body["text"].as_str(),
            e.receipt.as_deref()
        ),
        (Some("declined"), Some("not done"), Some("swept"))
    );
    assert!(s.pending_events(Engine::New).unwrap().is_empty());
    assert!(s.pending_events(Engine::Old).unwrap().is_empty());
}

#[test]
fn what_is_not_an_old_one_of_ours_is_not_closed() {
    let (mut s, garden, asker) = asleep();
    let me = asker.as_str();
    ask(
        &mut s,
        "matrix",
        "matrix:another",
        &garden,
        "session_request",
        OLD,
    );
    ask(&mut s, "module", me, &garden, "matrix_request", OLD);
    ask(&mut s, "today", me, &garden, "session_request", 150);
    ask(&mut s, "told", me, &garden, "session_request", OLD);
    let word: Value = json!({"text": "t", "parts": []});
    s.emit(
        "told",
        "e",
        EventKind::FinalUnconfirmed,
        &word,
        Engine::Old,
        OLD,
    )
    .unwrap();
    ask(
        &mut s,
        "there",
        garden.as_str(),
        &asker,
        "session_request",
        OLD,
    );
    for (id, why) in [
        ("matrix", "another being asked it"),
        ("module", "another being asked it"),
        ("today", "it was asked since"),
        ("told", "whoever asked is still to be told something of it"),
        ("there", "it does not sleep any more"),
        ("unknown", "it does not sleep any more"),
    ] {
        let there = matches!(id, "there" | "unknown");
        let of = if there { &asker } else { &garden };
        let closed = s.close_old(id, of, Some("x"), 150, 200).unwrap();
        assert_eq!(closed, Some(why), "{id}");
        if id != "unknown" {
            assert_eq!(state(&s, id), "open", "{id}");
        }
    }
    let close = |s: &mut FlagStore, id| s.close_old(id, &garden, Some("x"), 900, 200).unwrap();
    assert_eq!(close(&mut s, "unknown"), None);
    s.old_engine_off(false).unwrap();
    assert!(close(&mut s, "today").is_some());
}

/// Garden asked each, and each has its answer, that nobody gave it.
fn answered(s: &mut FlagStore, garden: &ConversationKey, asker: &ConversationKey, ids: &[&str]) {
    for id in ids {
        ask(s, id, garden.as_str(), asker, "session_request", OLD);
        let said = json!({"text": id, "parts": []});
        let event = format!("{id}:1");
        s.emit(id, &event, EventKind::Completed, &said, Engine::New, OLD)
            .unwrap();
    }
}

/// The receipts of what `of` asked for or answered, but of one closed unanswered.
fn receipts(s: &FlagStore, of: &ConversationKey) -> Vec<Option<String>> {
    let events = s.obligation_events(of).unwrap().into_iter();
    let told = events.filter(|e| e.receipt.as_deref() != Some("swept"));
    told.map(|e| e.receipt).collect()
}

fn flips(s: &mut FlagStore, h: &Handover) {
    s.at_rest(&h.id, 201).unwrap();
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 202)
        .unwrap();
    s.exported(&h.id, "sha256:x", 203).unwrap();
    s.positioned(&h.id, 204).unwrap();
    s.imported(&h.id, 205).unwrap();
    s.verified(&h.id, true, 206).unwrap();
}

#[test]
fn what_it_was_never_told_has_its_receipt_only_once_its_seed_is_there() {
    let (mut s, garden, asker) = asleep();
    answered(&mut s, &garden, &asker, &["a", "back", "first"]);
    // One that it took back before anybody admitted it, as its own store says,
    // and one that was admitted first.
    s.admit_effect("first:1", Engine::Old, 150).unwrap();
    let taken = ["back", "first"].map(String::from);

    // A refusal decides nothing.
    ask(
        &mut s,
        "held",
        asker.as_str(),
        &garden,
        "session_request",
        OLD,
    );
    let begun = s.begin_asleep(&garden, 200, 1_000, false, &taken).unwrap();
    assert_eq!(begun.unwrap_err(), "a commission of it is open");
    assert_eq!(
        (receipts(&s, &asker), state(&s, "back")),
        (vec![None; 3], "open".into())
    );
    s.close_old("held", &garden, Some("x"), 150, 200).unwrap();

    // Nor does a move that does not happen: what it carried waits as before.
    let h = s
        .begin_asleep(&garden, 200, 1_000, false, &taken)
        .unwrap()
        .unwrap();
    assert_eq!(
        s.moves_by_message().unwrap()[0]["carries"],
        json!(["a:1", "first:1"])
    );
    let gone = Some("suppressed:request withdrawn".to_string());
    assert_eq!(receipts(&s, &asker), [None, gone.clone(), None]);
    s.abort(&h.id, "cut", 201).unwrap();
    assert_eq!(receipts(&s, &asker), [None, gone.clone(), None]);

    // What comes while it moves is not in its seed.
    let h = s
        .begin_asleep(&garden, 200, 1_000, false, &taken)
        .unwrap()
        .unwrap();
    answered(&mut s, &garden, &asker, &["late"]);
    flips(&mut s, &h);
    s.flip(&h.id, || 207).unwrap();
    let seed = Some("in the seed of its move".to_string());
    assert_eq!(receipts(&s, &asker), [seed.clone(), gone, seed, None]);
    assert_eq!(
        (state(&s, "a"), state(&s, "back")),
        ("returned".into(), "withdrawn".into())
    );
    s.release(&h.id, 208).unwrap();
    let pending = s.pending_events(Engine::New).unwrap();
    assert_eq!(
        pending.iter().map(|e| &*e.event_id).collect::<Vec<_>>(),
        ["late:1"]
    );
}

#[test]
fn a_withdrawal_that_settles_holds_its_move() {
    let (mut s, garden, asker) = asleep();
    answered(&mut s, &garden, &asker, &["a"]);
    let w = WithdrawalIntent {
        id: "w".into(),
        requester: garden.clone(),
        obligation: Some("a".into()),
        epoch: 1,
        handover: None,
    };
    s.intend_withdrawal(&w, 150).unwrap();
    assert_eq!(
        refused(&mut s, &garden),
        "a withdrawal of something it asked settles"
    );
    s.withdraw_intended("w", 160).unwrap();
    s.begin_asleep(&garden, 200, 1_000, false, &[])
        .unwrap()
        .unwrap();
    assert!(s.moves_by_message().unwrap()[0]["carries"].is_null());
}

#[test]
fn a_stop_that_settled_moves_with_what_waits_and_one_that_settles_holds() {
    let telegram = EntryPoint::Telegram;
    let words = json!({"message": {"from": {"id": 1}, "text": "hi"}});
    let stop = json!({"message": {"from": {"id": 1}, "text": "/stop"}, "x_control": {"command": "/stop", "args": ""}});
    let of = |command: &str| json!({"message": {"from": {"id": 1}, "text": command}, "x_control": {"command": command, "args": ""}});
    let query = |command: &str, args: &str| json!({"message": {"from": {"id": 1}, "text": format!("{command} {args}")}, "x_control": {"command": command, "args": args}});
    let status = "status 0199a1b2-0000-7000-8000-000000000001".to_owned();
    let (human, control) = (IngressKind::Human, IngressKind::Control);
    let beat = json!({"text": "beat"});
    let waits = |items: &[(IngressKind, &Value)]| {
        let (mut s, garden, asker) = asleep();
        answered(&mut s, &garden, &asker, &["a"]);
        for (n, (kind, payload)) in items.iter().enumerate() {
            let at = OLD + n as u64;
            s.journal_for_owner(&garden, telegram, *kind, &n.to_string(), payload, at)
                .unwrap();
        }
        (s, garden)
    };
    for items in [
        &[(control, &stop)][..],
        &[
            (human, &words),
            (control, &stop),
            (IngressKind::Return, &beat),
        ],
    ] {
        let (mut s, garden) = waits(items);
        let at = s.stopped_asleep(&garden).unwrap().unwrap().at;
        assert_eq!(at, OLD + u64::from(items.len() > 1));
        s.begin_asleep(&garden, 200, 1_000, false, &[])
            .unwrap()
            .unwrap();
        // The Stop took back what it had asked.
        assert_eq!(state(&s, "a"), "withdrawn");
    }
    for items in [
        &[(human, &words)][..],
        &[(control, &stop), (human, &of("/resume"))],
        &[(control, &of("/status")), (control, &stop)],
        // A command that is answered stops nothing, whatever it is called.
        &[(human, &words), (control, &query("/stop", "status"))],
        &[(human, &words), (control, &query("/stop", &status))],
        &[(control, &query("/stop", &status))],
        &[(control, &query("/interrupt", "and look at this"))],
        &[(control, &stop), (control, &query("/stop", &status))],
        &[(control, &stop), (control, &words)],
    ] {
        let (mut s, garden) = waits(items);
        assert!(s.stopped_asleep(&garden).unwrap().is_none());
        assert_eq!(refused(&mut s, &garden), "something waits in its journal");
        assert_eq!(state(&s, "a"), "open");
        // Nor in one that moves closed, where only words go along.
        if items.iter().any(|(kind, _)| *kind == control) {
            let begun = s.begin_asleep(&garden, 200, 1_000, true, &[]).unwrap();
            assert_eq!(begun.unwrap_err(), "something waits in its journal");
        }
    }
    // One that moves closed takes its words along, and no order.
    let (mut s, garden) = waits(&[(human, &words), (human, &of("/resume"))]);
    let begun = s.begin_asleep(&garden, 200, 1_000, true, &[]).unwrap();
    assert_eq!(begun.unwrap_err(), "something waits in its journal");
    let (mut s, garden) = waits(&[(human, &words)]);
    s.begin_asleep(&garden, 200, 1_000, true, &[])
        .unwrap()
        .unwrap();
    assert_eq!(state(&s, "a"), "open", "nobody took it back");

    // Also with nothing left to take back.
    let (mut s, garden, _) = asleep();
    let w = WithdrawalIntent {
        id: "stop".into(),
        requester: garden.clone(),
        obligation: None,
        epoch: 1,
        handover: None,
    };
    s.intend_withdrawal(&w, 150).unwrap();
    assert!(refused(&mut s, &garden).starts_with("a Stop of it"));
}

#[test]
fn what_a_person_was_told_nobody_answers_is_kept_and_no_engine_takes_it() {
    let telegram = EntryPoint::Telegram;
    let (human, control) = (IngressKind::Human, IngressKind::Control);
    let said = |from: i64, text: &str| json!({"message": {"from": {"id": from}, "text": text}});
    let stop = json!({"message": {"from": {"id": 1}, "text": "/stop"}, "x_control": {"command": "/stop", "args": ""}});
    let beat = json!({"text": "beat"});
    let write = |s: &mut FlagStore, key: &ConversationKey, id: &str, kind, payload: &Value| {
        let Admission::Journaled { seq, .. } = s
            .journal_for_owner(key, telegram, kind, id, payload, OLD)
            .unwrap()
        else {
            panic!("{id} is not journaled");
        };
        seq
    };
    let ids = |all: Vec<JournalEntry>| all.into_iter().map(|e| e.dedup).collect::<Vec<_>>();

    // The ones that they were told of, and no other; at the moment they were.
    let (mut s, garden, _) = asleep();
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    let order = write(&mut s, &garden, "stop", control, &stop);
    write(&mut s, &garden, "later", human, &said(1, "and this"));
    assert_eq!(s.close_told(&garden, 1, &[order], TOLD, TOLD).unwrap(), 1);
    assert_eq!(
        s.last_told(&garden, 1, "telegram").unwrap(),
        None,
        "a Stop's answer does not say it all"
    );
    let both = [one, order];
    assert_eq!(s.close_told(&garden, 1, &both, TOLD, TOLD).unwrap(), 1);
    assert_eq!(s.close_told(&garden, 1, &both, TOLD, TOLD).unwrap(), 0);
    let last = |human, at| s.last_told(&garden, human, at).unwrap();
    assert_eq!(last(1, "telegram"), Some(TOLD));
    assert_eq!((last(2, "telegram"), last(1, "web:100:1")), (None, None));
    assert_eq!(ids(s.untold(&garden, 1).unwrap()), ["later"]);
    assert_eq!(ids(s.journal(&garden).unwrap()), ["later"]);

    // Sent again it is the same one, wherever it is asked for, and it runs
    // nowhere: with the old engine on again too.
    for off in [true, false] {
        s.old_engine_off(off).unwrap();
        let again = s
            .admit(
                &garden,
                Engine::Old,
                telegram,
                human,
                "one",
                &said(1, "hi"),
                200,
            )
            .unwrap();
        assert!(
            matches!(again, Admission::Journaled { seq, duplicate: true, .. } if seq == one),
            "{again:?}"
        );
    }
    assert_eq!(s.admitted("one").unwrap().unwrap().seq, one);
    assert_eq!(ids(s.written_to(&garden, 9).unwrap()), ["later", "one"]);
    assert_eq!(ids(s.claim(Engine::Old, 200, 9).unwrap()), ["later"]);

    // It is forgotten a month after they were told, as what `compact` takes, and
    // then the same one would come in as new.
    let (mut s, garden, _) = asleep();
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    s.close_told(&garden, 1, &[one], TOLD, TOLD).unwrap();
    // Until then it is not one that was never used.
    assert!(s.assign(&garden, Engine::New, 200).is_err());
    for (now, kept) in [(TOLD + MONTH, true), (TOLD + MONTH + 1, false)] {
        s.close_told(&garden, 1, &[], now, now).unwrap();
        assert_eq!(s.admitted("one").unwrap().is_some(), kept, "{now}");
    }
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    s.close_told(&garden, 1, &[one], TOLD, TOLD).unwrap();
    assert_eq!(s.compact(TOLD + 11, 10).unwrap(), 1);
    assert!(s.admitted("one").unwrap().is_none());

    // Nor does the new one, if it moves some day.
    let (mut s, garden, _) = asleep();
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    s.close_told(&garden, 1, &[one], TOLD, TOLD).unwrap();
    let h = s
        .begin_asleep(&garden, 200, 1_000, false, &[])
        .unwrap()
        .unwrap();
    // Nothing is closed while it moves.
    let two = write(&mut s, &garden, "two", human, &said(1, "so?"));
    assert_eq!(s.close_told(&garden, 1, &[two], TOLD, TOLD).unwrap(), 0);
    flips(&mut s, &h);
    s.flip(&h.id, || 207).unwrap();
    s.release(&h.id, 208).unwrap();
    let claimed = s.claim(Engine::New, 209, 9).unwrap();
    assert_eq!(
        claimed.iter().map(|e| &*e.dedup).collect::<Vec<_>>(),
        ["two"]
    );
    let three = write(&mut s, &garden, "three", human, &said(1, "more"));
    assert_eq!(
        s.close_told(&garden, 1, &[three], TOLD, TOLD).unwrap(),
        0,
        "it is of the new one"
    );

    // A command, a pressed button and a sticker are theirs too. Another's words,
    // what the machine brings and the topic's name are not theirs to close, and
    // wait where they were, also before it.
    let (mut s, garden, _) = asleep();
    let from = json!({"id": 1});
    let press = json!({"callback_query": {"from": from}, "message": null});
    let sticker = json!({"message": {"from": from, "sticker": {"emoji": "x"}}});
    let name = json!({"message": {"from": from, "forum_topic_edited": {"name": "Garden"}}});
    let mut all = Vec::new();
    for (id, kind, payload) in [
        ("name", control, &name),
        ("beat", IngressKind::Return, &beat),
        ("other", human, &said(2, "me too")),
        ("one", human, &said(1, "hi")),
        ("resume", control, &said(1, "/resume")),
        ("press", control, &press),
        ("sticker", human, &sticker),
    ] {
        all.push(write(&mut s, &garden, id, kind, payload));
    }
    let theirs = ids(s.untold(&garden, 1).unwrap());
    assert_eq!(theirs, ["one", "resume", "press", "sticker"]);
    assert_eq!(s.close_told(&garden, 1, &all, TOLD, TOLD).unwrap(), 4);
    s.old_engine_off(false).unwrap();
    let claimed = ids(s.claim(Engine::Old, 200, 9).unwrap());
    assert_eq!(claimed, ["name", "beat", "other"]);

    // With the old engine on nothing is closed: it answers.
    let (mut s, garden, _) = asleep();
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    s.old_engine_off(false).unwrap();
    assert_eq!(s.close_told(&garden, 1, &[one], TOLD, TOLD).unwrap(), 0);
}

#[test]
fn the_conversations_that_stay_are_the_ones_said_last() {
    let (s, _, _) = asleep();
    assert!(s.stays().unwrap().is_empty());
    let all = ["100:7", "100:8"].map(String::from);
    s.say_stays(&all).unwrap();
    assert_eq!(s.stays().unwrap(), all);
    s.say_stays(&all[..1]).unwrap();
    assert_eq!(s.stays().unwrap(), all[..1]);
    s.say_stays(&[]).unwrap();
    assert!(s.stays().unwrap().is_empty());
}
