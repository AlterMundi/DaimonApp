//! A conversation that moves at its next message: who may, who takes the
//! message, and that one move holds the others.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, EventKind, FlagStore, IngressKind, OVER_MATRIX,
    Obligation,
};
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

/// A commission of a conversation that is on the new core opens one that
/// sleeps as a message of the person does, after the ones where a person
/// waits. Nothing else that a machine or another being sends does; nor one that
/// was answered or withdrawn, or while the person's Stop stands.
#[test]
fn a_commission_of_the_new_core_opens_one_that_sleeps() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b, asker, stays] = [7, 8, 9, 10].map(|t| ConversationKey::topic(100, t));
    s.assign(&asker, Engine::New, 1).unwrap();
    s.register_conversation(&asker, "Integradora", 1).unwrap();
    s.old_engine_off(true).unwrap();
    let ask =
        |s: &mut FlagStore, id: &str, from: &ConversationKey, to: &ConversationKey, author, at| {
            let o = Obligation {
                id: id.into(),
                requester: from.clone(),
                executor: to.clone(),
                instruction: format!("i-{id}"),
                author,
                state: "open".into(),
                epoch: String::new(),
            };
            s.register_obligation(&o, at).unwrap();
        };
    let numbered = |c: &str| json!({"kind": "session_request", "consultation": c});
    // One that the old engine asked, before its asker moved: it has no number.
    let old = json!({"kind": "session_request"});
    ask(&mut s, "before", &asker, &a, old, 2);
    // One of a conversation that sleeps too, and one of another body or being.
    ask(&mut s, "asleep", &stays, &a, numbered("c-0"), 2);
    let away = ConversationKey::new(format!("{OVER_MATRIX}other"));
    ask(&mut s, "away", &away, &a, numbered("c-0"), 2);
    // One that whoever does it is on the new core already, or did itself.
    ask(&mut s, "itself", &asker, &asker, numbered("c-0"), 2);
    let beat = json!({"text": "beat"});
    s.journal_for_owner(
        &a,
        EntryPoint::Heartbeat,
        IngressKind::Return,
        "b",
        &beat,
        3,
    )
    .unwrap();
    assert!(s.held(1).unwrap().is_empty(), "none of it opens a topic");

    ask(&mut s, "one", &asker, &a, numbered("c-1"), 4);
    ask(&mut s, "two", &asker, &a, numbered("c-2"), 6);
    let said = json!({"text": "words", "author": 1});
    s.journal_for_owner(&b, EntryPoint::Web, IngressKind::Human, "w", &said, 9)
        .unwrap();
    let held = s.held(1).unwrap();
    let who: Vec<_> = held.iter().map(|h| (&h.conversation, h.person)).collect();
    assert_eq!(who, [(&b, true), (&a, false)], "the person goes first");
    let of = &held[1];
    let all: Vec<_> = of.asked.iter().map(|o| o.id.as_str()).collect();
    assert_eq!((all, of.items), (vec!["one", "two"], 2), "one opening");
    assert_eq!(of.asked[0].name.as_deref(), Some("Integradora"));
    assert_eq!((of.since, of.before, of.at, of.seq), (4, Some(4), 6, 6));
    assert!(!json!(held).to_string().contains("words"));

    // Whoever asked is told once for each name. Blocked, it still waits.
    assert_eq!(s.tell_asked(&a, "goal", true, "why", 10).unwrap(), 2);
    assert_eq!(s.tell_asked(&a, "goal", true, "why", 11).unwrap(), 0);
    let told = s.pending_events(Engine::New).unwrap();
    assert_eq!(told[0].event_id, "one:opener:goal");
    assert_eq!(told[0].body["report"]["state"], "blocked");
    assert_eq!(s.held(1).unwrap()[1].asked.len(), 2);

    // Answered or withdrawn before it opens: it opens nothing.
    s.withdraw(&asker, Some("one"), 12).unwrap();
    assert_eq!(s.held(1).unwrap()[1].asked.len(), 1);
    let none = "no answer";
    s.emit_notice(
        "two",
        "two:x",
        EventKind::FinalUnconfirmed,
        none,
        Engine::Old,
        13,
    )
    .unwrap();
    assert_eq!(s.held(1).unwrap().len(), 1);

    // The person's Stop stands until they take it back.
    ask(&mut s, "three", &asker, &a, numbered("c-3"), 14);
    let order = |c: &str| json!({"message": {"from": {"id": 1}, "text": c}, "x_control": {"command": c, "args": ""}});
    let put = |s: &mut FlagStore, c: &str, at| {
        s.journal_for_owner(
            &a,
            EntryPoint::Telegram,
            IngressKind::Control,
            c,
            &order(c),
            at,
        )
        .unwrap();
    };
    put(&mut s, "/stop", 15);
    let held = s.held(1).unwrap().pop().unwrap();
    assert_eq!((held.person, held.stopped), (false, true));
    put(&mut s, "/resume", 16);
    let held = s.held(1).unwrap().pop().unwrap();
    assert_eq!(
        (held.person, held.stopped, held.asked.len()),
        (true, false, 1)
    );
}
