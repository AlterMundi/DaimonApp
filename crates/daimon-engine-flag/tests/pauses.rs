//! The person's pause of everything: one row, its end by date, and what each
//! entry says beside it.

use std::fs::File;

use daimon_engine_flag::{ConversationKey, Engine, FlagStore, Pause, PauseState, writer_lock};

fn pause(id: &str, at: u64, until: u64) -> Pause {
    Pause {
        id: id.into(),
        person: "100".into(),
        at,
        until,
        ended: None,
    }
}

#[test]
fn an_order_counts_once_and_ends_by_its_date_or_the_person() {
    let mut s = FlagStore::memory().unwrap();
    assert_eq!(s.pause().unwrap(), None);
    assert_eq!(s.resume_all(5).unwrap(), None);
    let first = pause("tg:1", 10, 100);
    assert!(s.pause_all(&first).unwrap());
    assert!(!s.pause_all(&pause("tg:1", 50, 500)).unwrap());
    assert_eq!(s.pause().unwrap(), Some(first.clone()));
    assert!(first.holds(99) && !first.holds(100));
    // Over by its date, there is nothing left to end.
    assert_eq!(s.resume_all(100).unwrap(), None);
    assert!(s.pause_all(&pause("tg:2", 110, 200)).unwrap());
    assert_eq!(s.resume_all(120).unwrap().unwrap().id, "tg:2");
    assert!(!s.pause().unwrap().unwrap().holds(130));
    // The same message, read again after that, does not begin it again.
    assert!(!s.pause_all(&pause("tg:2", 130, 200)).unwrap());
    assert!(!s.pause().unwrap().unwrap().holds(130));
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
    s.pause_all(&pause("tg:1", 10, 100)).unwrap();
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
    s.pause_all(&pause("tg:1", 10, 100)).unwrap();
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
