//! The person's pause of everything: one row, its end by date, and what each
//! entry says beside it.

use std::fs::File;

use daimon_engine_flag::{
    ConversationKey, Engine, FlagStore, Pause, PauseAsk, PauseCame, PauseOrder, PauseState,
    writer_lock,
};

fn pause(id: &str, at: u64, until: u64) -> Pause {
    Pause {
        id: id.into(),
        person: "100".into(),
        at,
        until,
        ended: None,
        since: at,
    }
}

/// The person's message `number`, sent at `sent` and read at `now`.
fn order(s: &mut FlagStore, number: u64, sent: u64, until: Option<u64>, now: u64) -> PauseCame {
    decide(s, number, sent, until, now).0
}

fn decide(
    s: &mut FlagStore,
    number: u64,
    sent: u64,
    until: Option<u64>,
    now: u64,
) -> (PauseCame, bool) {
    let id = format!("tg:{number}");
    let asks = until.map_or(PauseAsk::End, |until| {
        PauseAsk::Stand(Pause {
            since: now,
            ..pause(&id, sent, until)
        })
    });
    let order = PauseOrder {
        id,
        sent,
        number,
        asks,
    };
    s.decide_pause(&order, now).unwrap()
}

#[test]
fn an_order_counts_once_and_ends_by_its_date_or_the_person() {
    let mut s = FlagStore::memory().unwrap();
    assert_eq!(s.pause().unwrap(), None);
    let first = pause("tg:2", 10, 100);
    let ordered = PauseCame::Ordered(first.clone());
    assert_eq!(
        decide(&mut s, 2, 10, Some(100), 10),
        (ordered.clone(), true)
    );
    assert_eq!(decide(&mut s, 2, 10, Some(500), 50), (ordered, false));
    assert_eq!(s.pause().unwrap(), Some(first.clone()));
    assert!(first.holds(99) && !first.holds(100));
    // Over by its date, there is nothing left to end.
    assert_eq!(order(&mut s, 3, 100, None, 100), PauseCame::Nothing);
    order(&mut s, 4, 110, Some(200), 110);
    let ended = order(&mut s, 5, 120, None, 120);
    assert!(matches!(&ended, PauseCame::Ended(p) if p.id == "tg:4" && p.ended == Some(120)));
    // The same messages, read again after that, neither begin nor end one.
    let again = order(&mut s, 4, 110, Some(200), 130);
    assert!(matches!(again, PauseCame::Ordered(p) if !p.holds(130)));
    order(&mut s, 6, 140, Some(300), 140);
    assert_eq!(decide(&mut s, 5, 120, None, 150), (ended, false));
    assert!(s.pause().unwrap().unwrap().holds(150));
}

/// Each topic hands its messages over by itself, so the person's come in
/// another order than they wrote them, also after a restart.
#[test]
fn an_earlier_message_that_comes_later_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    order(&mut s, 1, 10_000, Some(910_000), 10_100);
    // Resume (2) waits in a topic that is being made; the new order (3) does not.
    order(&mut s, 3, 30_000, Some(930_000), 30_100);
    drop(s);
    let mut s = FlagStore::open(&path).unwrap();
    assert_eq!(
        decide(&mut s, 2, 20_000, None, 40_000),
        (PauseCame::Overtaken, true)
    );
    assert!(s.pause().unwrap().unwrap().holds(40_000));
    // An end that found nothing to end is kept too: an order from before it
    // does not begin.
    let mut s = FlagStore::memory().unwrap();
    assert_eq!(order(&mut s, 5, 20_000, None, 20_100), PauseCame::Nothing);
    // Of the same second, the number says which was first.
    assert_eq!(
        order(&mut s, 4, 20_000, Some(920_000), 20_200),
        PauseCame::Overtaken
    );
    assert_eq!(s.pause().unwrap(), None);
    // Telegram may number anew after a week with nothing: the date is first.
    let anew = order(&mut s, 1, 800_000_000, Some(800_900_000), 800_000_100);
    assert!(matches!(anew, PauseCame::Ordered(_)));
}

/// The time that a conversation stood paused is of the rows, whoever looked.
#[test]
fn the_time_that_it_stood_is_known_to_who_was_not_looking() {
    let mut s = FlagStore::memory().unwrap();
    let key = ConversationKey::topic(100, 8);
    // Ended early; another takes the place of one that still stands.
    order(&mut s, 1, 10_000, Some(910_000), 12_000);
    order(&mut s, 2, 15_000, None, 15_500);
    order(&mut s, 3, 20_000, Some(920_000), 21_000);
    order(&mut s, 4, 30_000, Some(930_000), 31_000);
    let spans = s.pauses_after(0).unwrap();
    let spans: Vec<_> = spans.iter().map(|p| (p.n, p.pause.since, p.end)).collect();
    assert_eq!(
        spans,
        [
            (1, 12_000, 15_500),
            (2, 21_000, 31_000),
            (3, 31_000, 930_000)
        ]
    );
    assert_eq!(s.pauses_after(2).unwrap().len(), 1);
    let stood = |s: &FlagStore, from, to| s.paused_ms(&key, from, to).unwrap();
    assert_eq!(stood(&s, 0, 20_000), 3_500);
    assert_eq!(stood(&s, 14_000, 41_000), 1_500 + 20_000);
    assert_eq!(stood(&s, 2_000_000, 3_000_000), 0);
    // Taken out, and said again by an entry that started anew.
    for at in [50_000, 70_000] {
        s.answer_pause("tg:4", &key, (PauseState::Lifted, ""), at)
            .unwrap();
    }
    assert_eq!(stood(&s, 31_000, 5_000_000), 19_000);
}

#[test]
fn an_entry_answers_for_its_own_and_one_that_is_gone_is_known_by_its_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let [one, two, old] = [8, 9, 10].map(|t| ConversationKey::topic(100, t));
    for key in [&one, &two] {
        s.assign(key, Engine::New, 1).unwrap();
    }
    s.assign(&old, Engine::Old, 1).unwrap();
    s.register_conversation(&one, "Garden", 1).unwrap();
    order(&mut s, 1, 10, Some(100), 10);
    // One entry serves the first; nobody the second.
    let store = std::fs::canonicalize(&path).unwrap();
    let lock = File::create(writer_lock(&store, &one)).unwrap();
    lock.try_lock().unwrap();
    File::create(writer_lock(&store, &two)).unwrap();
    let served = |s: &FlagStore| -> Vec<_> {
        let all = s.pause_answers("tg:1").unwrap().into_iter();
        all.map(|a| (a.name, a.said, a.served)).collect()
    };
    let nobody = (two.to_string(), None, false);
    assert_eq!(served(&s), [("Garden".into(), None, true), nobody.clone()]);
    for (state, detail) in [(PauseState::Stopping, "a turn"), (PauseState::Stopped, "")] {
        s.answer_pause("tg:1", &one, (state, detail), 20).unwrap();
        let said = Some((state, detail.to_string()));
        assert_eq!(served(&s), [("Garden".into(), said, true), nobody.clone()]);
    }
    // What was said of one pause is not said of the next.
    assert!(
        s.pause_answers("tg:2")
            .unwrap()
            .iter()
            .all(|a| a.said.is_none())
    );
    drop(lock);
    assert!(served(&s).iter().all(|(_, _, served)| !served));
}

#[test]
fn a_clock_set_back_and_a_state_of_another_release() {
    let order = pause("tg:1", 10_000_000, 10_900_000);
    assert!(order.holds(9_999_000), "it was corrected by a second");
    assert!(!order.holds(5_000_000));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let [one, two] = [8, 9].map(|t| ConversationKey::topic(100, t));
    for key in [&one, &two] {
        s.assign(key, Engine::New, 1).unwrap();
        s.answer_pause("tg:1", key, (PauseState::Stopped, ""), 1)
            .unwrap();
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    let later = "UPDATE pause_receipts SET state = 'later' WHERE conversation = ?1";
    db.execute(later, [one.as_str()]).unwrap();
    let said = s.pause_answers("tg:1").unwrap().into_iter();
    let said: Vec<_> = said.map(|a| a.said.map(|(s, _)| s)).collect();
    assert_eq!(said, [None, Some(PauseState::Stopped)]);
}

/// Other processes of the host take and let go locks meanwhile.
#[test]
fn an_entry_that_serves_is_seen_while_other_locks_come_and_go() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    order(&mut s, 1, 10, Some(100), 10);
    let store = std::fs::canonicalize(&path).unwrap();
    let mut held = Vec::new();
    for thread in 0..40 {
        let key = ConversationKey::topic(100, thread + 1);
        s.assign(&key, Engine::New, 1).unwrap();
        let lock = File::create(writer_lock(&store, &key)).unwrap();
        lock.try_lock().unwrap();
        held.push(lock);
    }
    let over = std::sync::atomic::AtomicBool::new(false);
    let mut missed = 0;
    std::thread::scope(|threads| {
        for n in 0..4 {
            let (dir, over) = (dir.path(), &over);
            threads.spawn(move || {
                while !over.load(std::sync::atomic::Ordering::Relaxed) {
                    let other = |i| File::create(dir.join(format!("other-{n}-{i}"))).unwrap();
                    let others: Vec<_> = (0..60).map(other).collect();
                    for f in &others {
                        f.try_lock().unwrap();
                    }
                }
            });
        }
        for _ in 0..60 {
            let all = s.pause_answers("tg:1").unwrap();
            missed += all.iter().filter(|a| !a.served).count();
        }
        over.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    assert_eq!(missed, 0);
}
