//! What a module tells the person is told in one way, and this store says which.

use daimon_engine_flag::notice::Stands;
use daimon_engine_flag::{ConversationKey, Engine, FlagStore, JournalEntry, READS_NOTICE};
use serde_json::{Value, json};

fn key() -> ConversationKey {
    ConversationKey::new("100:8")
}

fn store(dir: &tempfile::TempDir) -> FlagStore {
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    // Once: it is no change after that.
    if s.assign(&key(), Engine::New, 1).is_ok() {
        s.put_back(&key(), READS_NOTICE).unwrap();
    }
    s
}

fn take(s: &mut FlagStore) -> Vec<JournalEntry> {
    s.claim_conversation(Engine::New, &key(), 5, 50).unwrap()
}

#[test]
fn whoever_comes_second_finds_it_done() {
    let dir = tempfile::tempdir().unwrap();
    // The entry and who watches, each with its own connection.
    let (mut entry, mut watcher) = (store(&dir), store(&dir));
    for dedup in ["a", "b"] {
        let stands = watcher.journal_notice(&key(), dedup, "The disk is full", 2);
        assert_eq!(stands, Ok(Stands::Written));
    }
    // Withdrawn first: no entry has it, nor the same one written again.
    let withdrawn = watcher.withdraw_notice(&key(), "a", 3).unwrap();
    assert_eq!(withdrawn, Stands::Withdrawn);
    let again = watcher.journal_notice(&key(), "a", "The disk is full", 4);
    assert_eq!(again, Ok(Stands::Withdrawn));
    // Taken first: it is not withdrawn, before nor after it is told.
    let taken = take(&mut entry);
    let names: Vec<_> = taken.iter().map(|e| e.dedup.as_str()).collect();
    assert_eq!(names, ["b"]);
    for _ in 0..2 {
        let stands = watcher.withdraw_notice(&key(), "b", 6).unwrap();
        assert_eq!(stands, Stands::Taken);
        entry.ack(Engine::New, taken[0].seq).unwrap();
    }
    assert!(take(&mut entry).is_empty());
}

#[test]
fn two_at_the_same_moment_have_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    drop(store(&dir));
    for n in 0..40 {
        let dedup = format!("n{n}");
        let (mut entry, mut watcher) = (store(&dir), store(&dir));
        watcher.journal_notice(&key(), &dedup, "x", 2).unwrap();
        let start = std::sync::Barrier::new(2);
        let (taken, stands) = std::thread::scope(|s| {
            let taken = s.spawn(|| {
                start.wait();
                take(&mut entry).len()
            });
            start.wait();
            let stands = watcher.withdraw_notice(&key(), &dedup, 3).unwrap();
            (taken.join().unwrap(), stands)
        });
        let one = [(1, Stands::Taken), (0, Stands::Withdrawn)];
        assert!(one.contains(&(taken, stands)), "{n}: {taken} {stands:?}");
    }
}

#[test]
fn with_the_entry_down_it_is_withdrawn_until_the_entry_took_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut watcher = store(&dir);
    watcher.journal_notice(&key(), "a", "x", 2).unwrap();
    // No entry ran: it comes back later and finds nothing.
    let stands = watcher.withdraw_notice(&key(), "a", 3).unwrap();
    assert_eq!(stands, Stands::Withdrawn);
    assert!(take(&mut store(&dir)).is_empty());
    // One that ended after it took it has it still when it comes back.
    watcher.journal_notice(&key(), "b", "x", 4).unwrap();
    assert_eq!(take(&mut store(&dir)).len(), 1);
    let stands = watcher.withdraw_notice(&key(), "b", 5).unwrap();
    assert_eq!(stands, Stands::Taken);
    let back = store(&dir).unapplied_conversation(Engine::New, &key());
    assert_eq!(back.unwrap().len(), 1);
}

#[test]
fn a_dedup_is_of_one_notice_and_an_alert_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir);
    assert_eq!(s.notice_stands(&key(), "a").unwrap(), Stands::None);
    assert_eq!(s.withdraw_notice(&key(), "a", 2).unwrap(), Stands::None);
    s.journal_notice(&key(), "a", "x", 2).unwrap();
    assert!(s.journal_notice(&key(), "a", "y", 2).is_err());
    assert!(s.journal_notice(&key(), "b", " ", 2).is_err());
    assert!(
        s.journal_notice(&key(), "b", &"x".repeat(4_001), 2)
            .is_err()
    );
    let alert = json!({"module": "alerts", "kind": "alert", "dedup": "c", "text": "x"});
    let (by, kind) = (
        daimon_engine_flag::EntryPoint::Alert,
        daimon_engine_flag::IngressKind::Return,
    );
    s.journal_for_owner(&key(), by, kind, "c", &alert, 2)
        .unwrap();
    assert!(s.journal_notice(&key(), "c", "x", 2).is_err());
    assert_eq!(s.withdraw_notice(&key(), "c", 2).unwrap(), Stands::None);
    let left: Vec<_> = take(&mut s).into_iter().map(|e| e.dedup).collect();
    assert_eq!(left, ["a", "c"]);
}

#[test]
fn the_command_says_where_it_stands() {
    let dir = tempfile::tempdir().unwrap();
    drop(store(&dir));
    let run = |args: &[&str]| -> Value {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"))
            .arg(dir.path().join("flag.sqlite"))
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let is = |args: &[&str], state: &str| assert_eq!(run(args), json!({"state": state}));
    is(&["notice-state", "100:8", "a"], "none");
    is(&["notice", "100:8", "a", "The disk is full"], "written");
    is(&["notice-withdraw", "100:8", "a"], "withdrawn");
    is(&["notice-state", "100:8", "a"], "withdrawn");
    is(&["notice", "100:8", "b", "x"], "written");
    take(&mut store(&dir));
    // No entry is there to say more.
    is(&["notice-withdraw", "100:8", "b"], "taken");
}

/// An earlier release would begin a turn with one: it finds none, of before nor
/// of meanwhile. Who wrote it may take it back all the same, and what nobody took
/// back is told once by the one that knows it.
#[test]
fn an_earlier_release_finds_none_and_none_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir);
    let write = |s: &mut FlagStore, dedup: &str| s.journal_notice(&key(), dedup, "x", 2);
    for dedup in ["had", "before", "no more"] {
        assert_eq!(write(&mut s, dedup), Ok(Stands::Written));
        if dedup == "had" {
            assert_eq!(take(&mut s).len(), 1);
        }
    }
    assert_eq!(s.set_aside(&key(), READS_NOTICE - 1).unwrap(), 3);
    for dedup in ["meanwhile", "nor this"] {
        assert_eq!(write(&mut s, dedup), Ok(Stands::Written));
        assert_eq!(write(&mut s, dedup), Ok(Stands::Written), "once");
    }
    assert!(s.journal_notice(&key(), "before", "y", 3).is_err());
    assert!(s.journal(&key()).unwrap().is_empty());
    assert!(take(&mut s).is_empty());
    for (dedup, stands) in [
        ("had", Stands::Taken),
        ("no more", Stands::Withdrawn),
        ("nor this", Stands::Withdrawn),
    ] {
        assert_eq!(s.withdraw_notice(&key(), dedup, 4).unwrap(), stands);
        assert_eq!(s.notice_stands(&key(), dedup).unwrap(), stands);
        assert_eq!(write(&mut s, dedup), Ok(stands));
    }
    assert_eq!(s.put_back(&key(), READS_NOTICE).unwrap(), 3);
    let names = |all: Vec<JournalEntry>| all.into_iter().map(|e| e.dedup).collect::<Vec<_>>();
    let had = s.unapplied_conversation(Engine::New, &key()).unwrap();
    assert_eq!(names(had), ["had"]);
    assert_eq!(names(take(&mut s)), ["before", "meanwhile"]);
    let after = s.withdraw_notice(&key(), "meanwhile", 5).unwrap();
    assert_eq!(after, Stands::Taken);
}
