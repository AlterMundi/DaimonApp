//! What waits for a conversation that nobody serves: what its person said, what
//! others commissioned, and what its person was told that nobody answers.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, EventKind, FlagStore, IngressKind,
    JournalEntry, OVER_MATRIX, Obligation, Owner,
};
use serde_json::{Value, json};

/// Only what this person said and did not stop since.
#[test]
fn what_a_person_said_to_one_that_nobody_serves_waits() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b] = [7, 8].map(|t| ConversationKey::topic(100, t));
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
    // One that the Gateway asked, before its asker moved: it has no number.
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
        Engine::Gateway,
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
    for (n, id) in (2..).zip(ids) {
        commission(&mut s, id, n);
    }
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

/// What came between the look and the birth, and who owns the topic then.
type Changed = fn(&mut FlagStore);

/// A store where a topic waits and nobody serves it, and the new core takes
/// new ones.
fn unopened() -> (tempfile::TempDir, FlagStore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    s.opener_worked(1).unwrap();
    s.common_topic(Some("class:goal")).unwrap();
    let report = json!({"commit": daimon_engine_flag::acceptance::commit(), "report_sha256": "r",
        "until": 900, "class": "class:goal"});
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

/// One that the new core could not take when its person opened it goes there
/// with all that waits, from the first, as if it was born there; and not once
/// anybody had anything of it, a move of it began, the Gateway is on or the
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

    let refused: [Changed; 2] = [
        // What the new core takes changed since it was looked at.
        |s| s.common_topic(None).unwrap(),
        |s| drop(s.class_stop("class:goal", Some("it failed"), 5).unwrap()),
    ];
    for (n, before) in refused.into_iter().enumerate() {
        let (_dir, mut s) = unopened();
        before(&mut s);
        assert!(!s.assign_held(&a, 1, "Garden", 6).unwrap(), "{n}");
        assert_eq!(s.owner(&a).unwrap().engine, None, "{n}");
        assert!(s.waiting().unwrap().is_empty(), "{n}");
    }
}

/// The person stops it after somebody saw that it waits and before it is given
/// to the new core: it is not, whatever they write, until their `/resume`.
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
    let (telegram, control) = (EntryPoint::Telegram, IngressKind::Control);
    let admission = s
        .admit(&a, Engine::Gateway, telegram, control, "stop", &stop, 4)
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

/// What a person wrote to a topic of the new core waits for whoever opens its
/// entry, and no more once an entry takes it or while they stopped it.
#[test]
fn what_a_person_said_to_one_of_the_new_engine_with_no_entry_is_known() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b, sleeps] = [7, 8, 9].map(|t| ConversationKey::topic(100, t));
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

const OLD: u64 = 100;
const TOLD: u64 = OLD + 50;
const MONTH: u64 = 30 * 24 * 60 * 60 * 1_000;

fn nobodys() -> (FlagStore, ConversationKey) {
    (FlagStore::memory().unwrap(), ConversationKey::topic(100, 7))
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

    // How many of these it closes.
    let close = |s: &mut FlagStore, key: &ConversationKey, seqs: &[u64], now| {
        let closed = |seq: &&u64| s.close_told(key, 1, **seq, "telegram", now).unwrap();
        seqs.iter().filter(closed).count()
    };

    // The ones that they were told of, and no other.
    let (mut s, garden) = nobodys();
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    let order = write(&mut s, &garden, "stop", control, &stop);
    write(&mut s, &garden, "later", human, &said(1, "and this"));
    let both = [one, order];
    assert_eq!(close(&mut s, &garden, &both, TOLD), 2);
    assert_eq!(close(&mut s, &garden, &both, TOLD), 0);
    assert_eq!(ids(s.untold(&garden, 1).unwrap()), ["later"]);
    assert_eq!(ids(s.journal(&garden).unwrap()), ["later"]);

    // Sent again it is the same one, and it runs nowhere.
    let (gateway, hi) = (Engine::Gateway, said(1, "hi"));
    let again = s
        .admit(&garden, gateway, telegram, human, "one", &hi, 200)
        .unwrap();
    assert!(
        matches!(again, Admission::Journaled { seq, duplicate: true, .. } if seq == one),
        "{again:?}"
    );
    assert_eq!(s.admitted("one").unwrap().unwrap().seq, one);
    assert_eq!(ids(s.written_to(&garden, 9).unwrap()), ["later", "one"]);
    assert!(s.claim(Engine::New, 200, 9).unwrap().is_empty());

    // It is forgotten a month after they were told, as what `compact` takes, and
    // then the same one would come in as new.
    let (mut s, garden) = nobodys();
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    assert_eq!(close(&mut s, &garden, &[one], TOLD), 1);
    // Until then it is not one that was never used.
    assert!(s.assign(&garden, Engine::New, 200).is_err());
    for (now, kept) in [(TOLD + MONTH, true), (TOLD + MONTH + 1, false)] {
        assert_eq!(close(&mut s, &garden, &[0], now), 0);
        assert_eq!(s.admitted("one").unwrap().is_some(), kept, "{now}");
    }
    let one = write(&mut s, &garden, "one", human, &said(1, "hi"));
    assert_eq!(close(&mut s, &garden, &[one], TOLD), 1);
    assert_eq!(s.compact(TOLD + 11, 10).unwrap(), 1);
    assert!(s.admitted("one").unwrap().is_none());

    // Nothing of one that the new core has is closed.
    let (mut s, garden) = nobodys();
    s.assign(&garden, Engine::New, 1).unwrap();
    let three = write(&mut s, &garden, "three", human, &said(1, "more"));
    assert_eq!(close(&mut s, &garden, &[three], TOLD), 0);

    // A command, a pressed button and a sticker are theirs too. Another's words,
    // what the machine brings and the topic's name are not theirs to close, and
    // wait where they were, also before it.
    let (mut s, garden) = nobodys();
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
    assert_eq!(close(&mut s, &garden, &all, TOLD), 4);
    assert_eq!(ids(s.journal(&garden).unwrap()), ["name", "beat", "other"]);
}

#[test]
fn one_without_a_record_is_nobodys_and_nobody_is_given_anything_of_it() {
    let (mut s, key) = nobodys();
    assert_eq!(s.owner(&key).unwrap(), Owner::NOBODY);
    let owner = serde_json::to_value(s.owner(&key).unwrap()).unwrap();
    assert_eq!(owner["engine"], json!(null));
    let (telegram, human) = (EntryPoint::Telegram, IngressKind::Human);
    for (n, engine) in (0..).zip([Engine::Gateway, Engine::New]) {
        assert!(s.try_direct(&key, engine, 1).unwrap().is_none());
        assert!(s.bridge_reserve(&key, engine, 0, 1).unwrap().is_none());
        for (kind, dedup) in [(human, "said"), (IngressKind::Control, "stop")] {
            let (dedup, what) = (format!("{dedup}:{n}"), json!({"text": "words"}));
            let admission = s
                .admit(&key, engine, telegram, kind, &dedup, &what, 1)
                .unwrap();
            assert!(matches!(
                admission,
                Admission::Journaled { owner: None, .. }
            ));
        }
        assert!(s.claim(engine, 2, 10).unwrap().is_empty());
        let of_it = s.claim_conversation(engine, &key, 2, 10).unwrap();
        assert!(of_it.is_empty(), "{engine}");
    }
    assert_eq!(s.journal(&key).unwrap().len(), 4);
}

/// As the store of an earlier release has them.
#[test]
fn a_record_of_an_earlier_release_says_whose_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let s = FlagStore::open(&path).unwrap();
    let [old, new] = [7, 8].map(|t| ConversationKey::topic(100, t));
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO owners(conversation, engine, revision, position, changed_at)
             VALUES(?1, 'old', 2, 0, 1), (?2, 'new', 1, 0, 1)",
            [old.as_str(), new.as_str()],
        )
        .unwrap();
    let said = [&old, &new].map(|k| s.owner(k).unwrap());
    assert_eq!(
        said.map(|o| (o.engine, o.revision)),
        [(Some(Engine::Gateway), 2), (Some(Engine::New), 1)]
    );
    assert_eq!(s.owners().unwrap().len(), 2);
}
