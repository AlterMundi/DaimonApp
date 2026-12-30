//! The sweep of the conversations that sleep: one moves with nobody writing
//! only where nothing of it could begin a turn, and what was asked of it before
//! is closed with nobody told.

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, EventKind, FlagStore, IngressKind, Obligation,
};
use serde_json::{Value, json};

const OLD: u64 = 100;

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
    s.begin_asleep(key, 200, 1_000).unwrap().unwrap_err()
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
    assert_eq!(s.close_old("a", Some("old"), 150, 200).unwrap(), None);

    ask(&mut s, "b", garden.as_str(), &asker, "session_request", OLD);
    let said = json!({"text": "t", "parts": []});
    s.emit("b", "b:1", EventKind::Completed, &said, Engine::New, OLD)
        .unwrap();
    assert!(refused(&mut s, &garden).starts_with("an answer to something"));
    s.deliver("b:1", Engine::Old, "in its seed", 200).unwrap();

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
    let h = s.begin_asleep(&garden, 200, 1_000).unwrap().unwrap();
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
        assert_eq!(s.close_old("a", Some("not done"), 150, 200).unwrap(), None);
        assert_eq!(s.close_old("done", None, 150, 200).unwrap(), None);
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
    ] {
        assert_eq!(s.close_old(id, Some("x"), 150, 200).unwrap(), Some(why));
        assert_eq!(state(&s, id), "open", "{id}");
    }
    assert_eq!(s.close_old("unknown", Some("x"), 150, 200).unwrap(), None);
    s.old_engine_off(false).unwrap();
    assert!(s.close_old("today", Some("x"), 900, 200).unwrap().is_some());
}
