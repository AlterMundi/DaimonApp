//! A conversation that moves at its next message: who may, who takes the
//! message, and that one move holds the others.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, EventKind, FlagError, FlagStore, IngressKind,
    OVER_MATRIX, Obligation, WithdrawalIntent, WriterEvidence,
};
use serde_json::{Value, json};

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

    // Stopped by its person: a change of its goal is refused at once, and
    // nobody is told that it is kept until their /resume.
    let goal = json!({"kind": "session_request", "consultation": "c-3", "goal": "resume"});
    ask(&mut s, "goal", &asker, &a, goal, 11);
    assert_eq!(s.tell_stopped(&a, "kept", 11).unwrap(), 2);
    let told = s.pending_events(Engine::New).unwrap();
    let kept = told.iter().filter(|e| e.body["text"] == "kept");
    let kept: Vec<_> = kept.map(|e| e.obligation.id.as_str()).collect();
    assert_eq!(kept, ["one", "two"]);
    s.withdraw(&asker, Some("goal"), 11).unwrap();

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

/// A question about a Stop, or an order with words after it, is something that
/// is to be answered: what waits before it goes on waiting, and stands stopped
/// by nobody.
#[test]
fn a_question_about_a_stop_stops_nothing_that_waits() {
    for (command, args) in [
        ("/stop", "status"),
        ("/stop", "status 0199a1b2-0000-7000-8000-000000000001"),
        ("/interrupt", "and look at this"),
    ] {
        let (mut s, a, _) = asleep(&[]);
        writes(&mut s, "words", 5);
        let order = json!({"message": {"from": {"id": 1}, "text": format!("{command} {args}")}, "x_control": {"command": command, "args": args}});
        let (door, kind) = (EntryPoint::Telegram, IngressKind::Control);
        s.journal_for_owner(&a, door, kind, "query", &order, 6)
            .unwrap();
        let [held] = &s.held(1).unwrap()[..] else {
            panic!("{command} {args}: it waits")
        };
        assert_eq!((held.person, held.stopped, held.items), (true, false, 2));
    }
}

/// Conversation 9 of the new core commissions these to 7, which sleeps.
fn asleep(ids: &[&str]) -> (FlagStore, ConversationKey, ConversationKey) {
    let mut s = FlagStore::memory().unwrap();
    let [a, asker] = [7, 9].map(|t| ConversationKey::topic(100, t));
    s.assign(&asker, Engine::New, 1).unwrap();
    s.old_engine_off(true).unwrap();
    for (n, id) in (2..).zip(ids) {
        commission(&mut s, id, n);
    }
    s.may_move(std::slice::from_ref(&a), 900).unwrap();
    (s, a, asker)
}

fn commission(s: &mut FlagStore, id: &str, at: u64) {
    let o = Obligation {
        id: id.into(),
        requester: ConversationKey::topic(100, 9),
        executor: ConversationKey::topic(100, 7),
        instruction: format!("i-{id}"),
        author: json!({"kind": "session_request", "consultation": format!("c-{id}")}),
        state: "open".into(),
        epoch: String::new(),
    };
    s.register_obligation(&o, at).unwrap();
}

fn writes(s: &mut FlagStore, dedup: &str, at: u64) {
    let said = json!({"text": "private words", "author": 1});
    let (a, web) = (ConversationKey::topic(100, 7), EntryPoint::Web);
    s.journal_for_owner(&a, web, IngressKind::Human, dedup, &said, at)
        .unwrap();
}

fn asked(cause: &Value) -> Vec<&str> {
    let all = cause["asked"].as_array().unwrap().iter();
    all.map(|a| a["id"].as_str().unwrap()).collect()
}

/// The steps of a move up to its flip.
type Step = fn(&mut FlagStore, &str) -> Result<(), FlagError>;
const STEPS: [Step; 9] = [
    |s, id| s.renew(id, 20, 100).map(drop),
    |s, id| s.at_rest(id, 20).map(drop),
    |s, id| {
        let evidence = Some(WriterEvidence::NotDeclared);
        s.writer_yielded(id, evidence, 20).map(drop)
    },
    |s, id| s.exported(id, "sha256:x", 20).map(drop),
    |s, id| s.positioned(id, 20).map(drop),
    |s, id| s.imported(id, 20).map(drop),
    |s, id| s.verified(id, true, 20).map(drop),
    |s, id| s.flip(id, || 20).map(drop),
    |s, id| s.release(id, 20).map(drop),
];

/// What began the move of one that sleeps is kept with it: what comes later is
/// not what began it.
#[test]
fn a_move_keeps_what_began_it() {
    let (mut s, a, _) = asleep(&["one", "two", "started"]);
    let mut held = s.held(1).unwrap().pop().unwrap();
    // Whoever begins it says which ones may.
    held.asked.retain(|o| o.id != "started");
    assert!(s.begin_by_held(&held, 1, 10, 100).unwrap().is_some());
    commission(&mut s, "later", 11);
    writes(&mut s, "w", 12);
    let m = s.moves_by_message().unwrap().pop().unwrap();
    let cause = &m["cause"];
    assert_eq!(asked(cause), ["one", "two"]);
    assert_eq!(
        (&cause["person"], &cause["dedup"], &cause["seq"]),
        (&json!(false), &json!("instruction:i-two"), &json!(3))
    );
    s.stop(&a, 13).unwrap();
    let m = s.moves_by_message().unwrap().pop().unwrap();
    assert_eq!((&m["reason"], &m["cause"]), (&json!("human stop"), cause));

    // The person's words begin it as theirs, whatever else waits.
    let (mut s, _, asker) = asleep(&["one"]);
    writes(&mut s, "w", 9);
    let held = s.held(1).unwrap().pop().unwrap();
    let h = s.begin_by_held(&held, 1, 10, 100).unwrap().unwrap();
    s.withdraw(&asker, None, 11).unwrap();
    writes(&mut s, "w2", 12);
    for step in STEPS {
        step(&mut s, &h.id).unwrap();
    }
    let m = s.moves_by_message().unwrap().pop().unwrap();
    let cause = &m["cause"];
    assert_eq!(
        (&cause["person"], &cause["dedup"]),
        (&json!(true), &json!("w"))
    );
    assert!(!m.to_string().contains("private"));

    // A message to an engine that serves is not in the journal yet.
    let (mut s, a, _) = asleep(&[]);
    s.old_engine_off(false).unwrap();
    s.begin_by_message(&a, 10, 100).unwrap().unwrap();
    assert!(s.moves_by_message().unwrap()[0]["cause"].is_null());
}

/// What was seen to wait and was taken back before the move begins, begins
/// nothing: and the leave is there for what comes.
#[test]
fn what_is_withdrawn_before_the_move_begins_nothing() {
    let (mut s, a, asker) = asleep(&["one", "two"]);
    let held = s.held(1).unwrap().pop().unwrap();
    s.withdraw(&asker, Some("two"), 5).unwrap();
    let mut other = held.clone();
    other.asked.retain(|o| o.id == "two");
    assert!(s.begin_by_held(&other, 1, 10, 100).unwrap().is_none());
    // The person stopped it since.
    let order = json!({"message": {"from": {"id": 1}, "text": "/stop"}, "x_control": {"command": "/stop", "args": ""}});
    let (door, kind) = (EntryPoint::Telegram, IngressKind::Control);
    let (mut stopped, ..) = asleep(&["one"]);
    stopped
        .journal_for_owner(&a, door, kind, "stop", &order, 9)
        .unwrap();
    assert!(stopped.begin_by_held(&held, 1, 10, 100).unwrap().is_none());
    // The one that is left does.
    assert!(s.moves_now(&a, 10).unwrap());
    assert!(s.begin_by_held(&held, 1, 10, 100).unwrap().is_some());
    let m = s.moves_by_message().unwrap().pop().unwrap();
    assert_eq!(asked(&m["cause"]), ["one"]);
}

/// Before the flip, the move ends with the last commission that began it,
/// whatever came since; after it, the conversation has moved.
#[test]
fn a_move_ends_with_the_last_commission_that_began_it() {
    for at in 0..STEPS.len() {
        for stops in [false, true] {
            let (mut s, a, asker) = asleep(&["one", "two"]);
            let held = s.held(1).unwrap().pop().unwrap();
            let h = s.begin_by_held(&held, 1, 10, 100).unwrap().unwrap();
            s.withdraw(&asker, Some("one"), 11).unwrap();
            for step in &STEPS[..at] {
                step(&mut s, &h.id).unwrap();
            }
            commission(&mut s, "later", 12);
            writes(&mut s, "w", 13);
            if stops {
                // The asker was stopped, which its own store does not have yet.
                let w = WithdrawalIntent {
                    id: "stop".into(),
                    requester: asker,
                    obligation: None,
                    epoch: 14,
                    handover: None,
                };
                s.intend_withdrawal(&w, 14).unwrap();
            } else {
                s.withdraw(&asker, Some("two"), 14).unwrap();
            }
            let went = STEPS[at](&mut s, &h.id);
            let m = s.moves_by_message().unwrap().pop().unwrap();
            assert_eq!(asked(&m["cause"]), ["one", "two"]);
            if at == STEPS.len() - 1 {
                went.unwrap();
                assert_eq!(m["state"], "released");
                assert_eq!(s.owner(&a).unwrap().engine, Some(Engine::New));
                continue;
            }
            assert!(matches!(went, Err(FlagError::NoHandover(_))), "step {at}");
            assert_eq!(
                (&m["state"], &m["reason"]),
                (&json!("aborted"), &json!("withdrawn")),
                "step {at}"
            );
            assert_eq!(s.owner(&a).unwrap().engine, None); // it sleeps on
            // What came since waits, and begins its own.
            s.may_move(std::slice::from_ref(&a), 900).unwrap();
            let held = s.held(1).unwrap().pop().unwrap();
            assert!(held.person);
            let next = s.begin_by_held(&held, 1, 30, 100).unwrap().unwrap();
            assert_ne!(next.id, h.id);
        }
    }
}

/// What came between the look and the birth, and who owns the topic then.
type Changed = (fn(&mut FlagStore), Option<Engine>);

/// A store where a topic waits with the old engine off, and the new one takes
/// new ones.
fn unopened() -> (tempfile::TempDir, FlagStore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    s.old_engine_off(true).unwrap();
    s.opener_worked(1).unwrap();
    s.common_topic(Some("class:goal")).unwrap();
    let report = json!({"commit": daimon_engine_flag::acceptance::commit(), "report_sha256": "r",
        "words": {}, "until": 900, "class": "class:goal"});
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO meta VALUES('class:goal', ?1)",
            [report.to_string()],
        )
        .unwrap();
    writes(&mut s, "one", 2);
    writes(&mut s, "two", 3);
    (dir, s)
}

/// One that the new engine could not take when its person opened it goes there
/// with all that waits, from the first, as if it was born there; and not once
/// anybody had anything of it, a move of it began, the old engine is on or the
/// new one takes none.
#[test]
fn what_waits_goes_whole_to_the_engine_that_takes_the_topic_late() {
    let a = ConversationKey::topic(100, 7);
    let (_dir, mut s) = unopened();
    // Not for another person, nor where nobody waits.
    assert!(!s.assign_held(&a, 2, "Garden", 5).unwrap());
    let empty = ConversationKey::topic(100, 8);
    assert!(!s.assign_held(&empty, 1, "Meadow", 5).unwrap());
    assert!(s.assign_held(&a, 1, "Garden", 5).unwrap());
    assert!(s.born(&a).unwrap() && s.held(1).unwrap().is_empty());
    let [w] = &s.waiting().unwrap()[..] else {
        panic!("it waits for its entry")
    };
    assert_eq!(
        (w.items, w.since, w.name.as_deref()),
        (2, 2, Some("Garden"))
    );
    writes(&mut s, "three", 6);
    let taken = s.claim(Engine::New, 8, 10).unwrap();
    let dedups: Vec<_> = taken.iter().map(|e| e.dedup.as_str()).collect();
    assert_eq!(dedups, ["one", "two", "three"]);
    // Again is no second birth.
    assert!(!s.assign_held(&a, 1, "Garden", 7).unwrap());

    let refused: [Changed; 5] = [
        (|s| s.old_engine_off(false).unwrap(), Some(Engine::Old)),
        (
            |s| {
                s.old_engine_off(false).unwrap();
                assert_eq!(s.claim(Engine::Old, 4, 1).unwrap().len(), 1);
                s.old_engine_off(true).unwrap();
            },
            None,
        ),
        (
            |s| {
                let a = ConversationKey::topic(100, 7);
                s.may_move(std::slice::from_ref(&a), 900).unwrap();
                let h = s.begin_by_message(&a, 4, 100).unwrap().unwrap();
                s.abort(&h.id, "it failed", 5).unwrap();
            },
            None,
        ),
        // What the new engine takes changed since it was looked at.
        (|s| s.common_topic(None).unwrap(), None),
        (
            |s| drop(s.class_stop("class:goal", Some("it failed"), 5).unwrap()),
            None,
        ),
    ];
    for (n, (before, owner)) in refused.into_iter().enumerate() {
        let (_dir, mut s) = unopened();
        before(&mut s);
        assert!(!s.assign_held(&a, 1, "Garden", 6).unwrap(), "{n}");
        assert_eq!(s.owner(&a).unwrap().engine, owner, "{n}");
        assert!(s.waiting().unwrap().is_empty(), "{n}");
    }
}

/// The person stops it after somebody saw that it waits and before it is given
/// to the new engine: it is not, whatever they write, until their `/resume`.
#[test]
fn a_stop_between_the_look_and_the_late_birth_holds_until_resume() {
    let a = ConversationKey::topic(100, 7);
    let (_dir, mut s) = unopened();
    let [seen] = &s.held(1).unwrap()[..] else {
        panic!("it waits")
    };
    assert!(seen.person && !seen.stopped);
    let stop = json!({"x_control": {"command": "/stop", "args": ""},
        "message": {"from": {"id": 1}, "text": "/stop"}});
    let (_, admission) = s
        .stop_admit(&a, Engine::Old, EntryPoint::Telegram, "stop", &stop, 4)
        .unwrap();
    assert!(matches!(admission, Admission::Journaled { .. }));
    let refused = |s: &mut FlagStore, at| {
        assert!(!s.assign_held(&a, 1, "Garden", at).unwrap());
        assert_eq!(s.owner(&a).unwrap().engine, None);
        assert!(s.waiting().unwrap().is_empty());
        assert!(s.claim(Engine::New, at, 10).unwrap().is_empty());
    };
    refused(&mut s, 5);
    writes(&mut s, "while stopped", 6);
    refused(&mut s, 7);

    let resume = json!({"text": "/resume", "author": 1});
    s.journal_for_owner(
        &a,
        EntryPoint::Web,
        IngressKind::Human,
        "resume",
        &resume,
        8,
    )
    .unwrap();
    assert!(s.assign_held(&a, 1, "Garden", 9).unwrap());
    assert!(!s.assign_held(&a, 1, "Garden", 10).unwrap());
    let [w] = &s.waiting().unwrap()[..] else {
        panic!("one birth")
    };
    assert!(w.born_here);
    let taken = s.claim(Engine::New, 11, 10).unwrap();
    let dedups: Vec<_> = taken.iter().map(|e| e.dedup.as_str()).collect();
    assert_eq!(dedups, ["one", "two", "stop", "while stopped", "resume"]);
}

/// What a person wrote to a topic of the new engine waits for whoever opens its
/// entry, and no more once an entry takes it or while they stopped it.
#[test]
fn what_a_person_said_to_one_of_the_new_engine_with_no_entry_is_known() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b, sleeps] = [7, 8, 9].map(|t| ConversationKey::topic(100, t));
    s.old_engine_off(true).unwrap();
    for key in [&a, &b] {
        s.assign(key, Engine::New, 1).unwrap();
    }
    let words = |text: &str| json!({"message": {"from": {"id": 1}, "text": text}});
    let command = |text: &str| json!({"message": {"from": {"id": 1}, "text": text}, "x_control": {"command": text, "args": ""}});
    let (telegram, human, control) = (
        EntryPoint::Telegram,
        IngressKind::Human,
        IngressKind::Control,
    );
    let mut put = |key, kind, dedup: &str, payload: &Value, at| {
        s.journal_for_owner(key, telegram, kind, dedup, payload, at)
            .unwrap();
    };
    put(&a, human, "tg:1", &words("one"), 2);
    put(&b, human, "tg:2", &words("two"), 3);
    put(&b, control, "tg:3", &command("/stop"), 4);
    put(&b, human, "tg:4", &words("three"), 5);
    put(&sleeps, human, "tg:5", &words("four"), 6);
    s.journal_for_owner(
        &b,
        EntryPoint::Heartbeat,
        IngressKind::Return,
        "beat",
        &json!({"text": "beat"}),
        7,
    )
    .unwrap();
    let waits = |s: &FlagStore| {
        let all = s.unopened(1).unwrap().into_iter();
        all.map(|h| (h.conversation.as_str().to_owned(), h.items, h.stopped))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        waits(&s),
        [
            (a.as_str().to_owned(), 1, false),
            (b.as_str().to_owned(), 1, true)
        ]
    );
    let taken = s.claim(Engine::New, 8, 10).unwrap();
    for one in taken {
        s.ack(Engine::New, one.seq).unwrap();
    }
    assert!(waits(&s).is_empty(), "an entry took them");
}
