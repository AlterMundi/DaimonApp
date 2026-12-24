//! A conversation that moves at its next message: who may, who takes the
//! message, and that one move holds the others.

use daimon_engine_flag::{Admission, ConversationKey, Engine, EntryPoint, FlagStore, IngressKind};
use serde_json::json;

fn say(s: &mut FlagStore, key: &ConversationKey, dedup: &str, at: u64) -> Admission {
    s.admit(
        key,
        Engine::Old,
        EntryPoint::Telegram,
        IngressKind::Human,
        dedup,
        &json!({"text": "private words"}),
        at,
    )
    .unwrap()
}

#[test]
fn only_one_with_leave_and_at_rest_moves_and_one_move_holds_the_others() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b, busy] = [7, 8, 9].map(|t| ConversationKey::topic(100, t));
    assert!(s.begin_by_message(&a, 1, 100).unwrap().is_none());

    let Admission::Direct { id, .. } = say(&mut s, &busy, "tg:1", 1) else {
        panic!("the old engine takes it");
    };
    s.may_move(&[a.clone(), b.clone(), busy.clone()], 50)
        .unwrap();
    assert!(s.moves_now(&a, 49).unwrap() && !s.moves_now(&a, 50).unwrap());
    assert!(s.begin_by_message(&a, 50, 100).unwrap().is_none(), "over");
    assert!(
        s.begin_by_message(&busy, 2, 100).unwrap().is_none(),
        "not at rest"
    );
    s.release_direct(id).unwrap();

    let h = s.begin_by_message(&a, 3, 100).unwrap().unwrap();
    assert!(matches!(
        say(&mut s, &a, "tg:2", 3),
        Admission::Journaled { .. }
    ));
    assert!(!s.moves_now(&b, 3).unwrap());
    assert!(
        s.begin_by_message(&b, 4, 100).unwrap().is_none(),
        "one at a time"
    );
    assert!(s.at_rest(&h.id, 4).is_ok());
    assert_eq!(s.moves_by_message().unwrap()[0]["state"], "at_rest");

    // Nobody goes on with it: the old engine takes the message, once.
    assert!(s.claim(Engine::Old, 50, 10).unwrap().is_empty());
    let taken = s.claim(Engine::Old, 200, 10).unwrap();
    assert_eq!(
        taken.iter().map(|e| e.dedup.as_str()).collect::<Vec<_>>(),
        ["tg:2"]
    );
    s.ack(Engine::Old, taken[0].seq).unwrap();
    assert!(s.claim(Engine::New, 201, 10).unwrap().is_empty());
    let [m] = &s.moves_by_message().unwrap()[..] else {
        panic!("one move");
    };
    assert_eq!(
        (&m["state"], &m["reason"]),
        (&json!("aborted"), &json!("lease expired"))
    );
    assert!(!m.to_string().contains("private"));

    // One begun by hand is no move of a message; and leave is taken back whole.
    s.may_move(std::slice::from_ref(&a), 900).unwrap();
    s.may_move(&[], 900).unwrap();
    assert!(!s.moves_now(&a, 300).unwrap());
    s.begin(&a, Engine::New, 300, 10).unwrap();
    assert!(s.moves_by_message().unwrap().is_empty());
}

/// With the old engine switched off its messages wait in the journal, and move
/// their conversation from there: also after a move that failed, and only what
/// this person said and did not stop since.
#[test]
fn what_a_person_said_to_one_that_sleeps_waits_and_moves_it() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b] = [7, 8].map(|t| ConversationKey::topic(100, t));
    s.old_engine_off(true).unwrap();
    let mut at = 0;
    let mut put = |s: &mut FlagStore, key, entry, kind, payload: serde_json::Value| {
        at += 1;
        let dedup = format!("i:{at}");
        s.journal_for_owner(key, entry, kind, &dedup, &payload, at)
            .unwrap();
    };
    let (telegram, asked) = (EntryPoint::Telegram, EntryPoint::SessionRequest);
    let (human, control, back) = (
        IngressKind::Human,
        IngressKind::Control,
        IngressKind::Return,
    );
    let from = |id: i64, more: serde_json::Value| {
        let mut m = json!({"from": {"id": id}});
        for (k, v) in more.as_object().unwrap() {
            m[k] = v.clone();
        }
        json!({"message": m})
    };
    for (entry, kind, payload) in [
        (telegram, human, from(2, json!({"text": "another member"}))),
        (
            telegram,
            human,
            from(1, json!({"forum_topic_edited": {"name": "x"}})),
        ),
        (
            telegram,
            human,
            from(1, json!({"sticker": {"file_id": "s"}, "photo": []})),
        ),
        (
            telegram,
            control,
            json!({"callback_query": {"from": {"id": 1}, "message": {"text": "old"}}}),
        ),
        (
            asked,
            back,
            json!({"text": "a request", "from": "100:9", "obligation": "o"}),
        ),
        (EntryPoint::Heartbeat, back, json!({"text": "beat"})),
    ] {
        put(&mut s, &b, entry, kind, payload);
    }
    assert!(s.held(1).unwrap().is_empty(), "none of it opens a topic");
    put(
        &mut s,
        &a,
        telegram,
        human,
        from(1, json!({"text": "first"})),
    );
    let stop = json!({"message": {"from": {"id": 1}, "text": "/stop"}, "x_control": {"command": "/stop", "args": ""}});
    put(&mut s, &a, telegram, control, stop);
    assert!(s.held(1).unwrap().is_empty(), "stopped");
    put(
        &mut s,
        &a,
        telegram,
        human,
        from(1, json!({"voice": {"file_id": "v"}})),
    );
    put(
        &mut s,
        &a,
        asked,
        back,
        json!({"instruction": "x", "text": "from the app", "author": 1}),
    );
    let [held] = &s.held(1).unwrap()[..] else {
        panic!("one conversation");
    };
    assert_eq!((held.items, held.dedup.as_str()), (2, "i:10"));
    assert_eq!((held.since, held.before, held.at), (9, Some(9), 10));
    assert!(held.stopped, "no /resume since the Stop");
    let resume = json!({"message": {"from": {"id": 1}, "text": "/resume"}, "x_control": {"command": "/resume", "args": ""}});
    put(&mut s, &a, telegram, control, resume);
    let held = s.held(1).unwrap().remove(0);
    assert_eq!(
        (held.stopped, held.before, held.dedup.as_str()),
        (false, None, "i:11")
    );

    // It waits however many moves fail, and each finds it.
    s.may_move(std::slice::from_ref(&a), 900).unwrap();
    let h = s.begin_by_message(&a, 20, 100).unwrap().unwrap();
    s.abort(&h.id, "cut", 21).unwrap();
    assert_eq!(s.held(1).unwrap()[0].seq, held.seq);
    s.may_move(std::slice::from_ref(&a), 900).unwrap();
    assert!(s.begin_by_message(&a, 22, 100).unwrap().is_some());

    // Switched on again, what waits is the old engine's to take first.
    s.expire(200).ok();
    s.old_engine_off(false).unwrap();
    s.may_move(std::slice::from_ref(&a), 900).unwrap();
    assert!(s.begin_by_message(&a, 300, 100).unwrap().is_none());
}
