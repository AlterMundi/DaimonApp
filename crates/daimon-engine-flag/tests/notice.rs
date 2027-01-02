//! What a module tells the person is told in one way, and this store says which.

mod releases;

use daimon_engine_flag::notice::Stands;
use daimon_engine_flag::{ConversationKey, Engine, FlagStore, JournalEntry};
use releases::installed;
use serde_json::{Value, json};

fn key() -> ConversationKey {
    ConversationKey::new("100:8")
}

fn store(dir: &tempfile::TempDir) -> FlagStore {
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    // Once: it is no change after that.
    if s.assign(&key(), Engine::New, 1).is_ok() {
        installed(dir.path(), &[("core-b", true)]);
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
        let stands = watcher.journal_notice(
            &key(),
            dedup,
            "The disk is full",
            &dir.path().join("releases"),
            2,
        );
        assert_eq!(stands, Ok(Stands::Written));
    }
    // Withdrawn first: no entry has it, nor the same one written again.
    let withdrawn = watcher.withdraw_notice(&key(), "a", 3).unwrap();
    assert_eq!(withdrawn, Stands::Withdrawn);
    let again = watcher.journal_notice(
        &key(),
        "a",
        "The disk is full",
        &dir.path().join("releases"),
        4,
    );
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
        watcher
            .journal_notice(&key(), &dedup, "x", &dir.path().join("releases"), 2)
            .unwrap();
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
    watcher
        .journal_notice(&key(), "a", "x", &dir.path().join("releases"), 2)
        .unwrap();
    // No entry ran: it comes back later and finds nothing.
    let stands = watcher.withdraw_notice(&key(), "a", 3).unwrap();
    assert_eq!(stands, Stands::Withdrawn);
    assert!(take(&mut store(&dir)).is_empty());
    // One that ended after it took it has it still when it comes back.
    watcher
        .journal_notice(&key(), "b", "x", &dir.path().join("releases"), 4)
        .unwrap();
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
    s.journal_notice(&key(), "a", "x", &dir.path().join("releases"), 2)
        .unwrap();
    assert!(
        s.journal_notice(&key(), "a", "y", &dir.path().join("releases"), 2)
            .is_err()
    );
    assert!(
        s.journal_notice(&key(), "b", " ", &dir.path().join("releases"), 2)
            .is_err()
    );
    assert!(
        s.journal_notice(
            &key(),
            "b",
            &"x".repeat(4_001),
            &dir.path().join("releases"),
            2
        )
        .is_err()
    );
    let alert = json!({"module": "alerts", "kind": "alert", "dedup": "c", "text": "x"});
    let (by, kind) = (
        daimon_engine_flag::EntryPoint::Alert,
        daimon_engine_flag::IngressKind::Return,
    );
    s.journal_for_owner(&key(), by, kind, "c", &alert, 2)
        .unwrap();
    assert!(
        s.journal_notice(&key(), "c", "x", &dir.path().join("releases"), 2)
            .is_err()
    );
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
            .env("DAIMON_CORE_RELEASES", dir.path().join("releases"))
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
    // Who only asks moves nothing: its entry is told when one is given.
    let at = dir.path().join("door.sock");
    store(&dir).say_door(&key(), &at).unwrap();
    let door = std::os::unix::net::UnixListener::bind(&at).unwrap();
    door.set_nonblocking(true).unwrap();
    is(&["notice-state", "100:8", "b"], "written");
    assert!(door.accept().is_err(), "its entry was told");
    is(&["notice", "100:8", "b", "x"], "written");
    assert!(door.accept().is_ok());
    drop(door);
    take(&mut store(&dir));
    // No entry is there to say more.
    is(&["notice-withdraw", "100:8", "b"], "taken");
}

/// Another store in the place of one, also in the same file, knows nothing of it:
/// that it does not have a notice does not say that nobody took it.
#[test]
fn a_store_answers_only_for_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let run = |args: &[&str]| -> (Option<i32>, Value) {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"))
            .env("DAIMON_CORE_RELEASES", dir.path().join("releases"))
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice(&out.stdout).unwrap(),
        )
    };
    // Who asks makes none.
    assert_eq!(run(&["identity"]), (Some(0), Value::Null));
    assert_eq!(run(&["of", "x", "notice", "100:8", "a", "x"]).0, Some(1));
    assert!(!path.exists());
    drop(store(&dir));
    let first = FlagStore::identity(&path).unwrap().unwrap();
    assert_eq!(run(&["identity"]), (Some(0), json!(first)));
    let commands = ["notice", "notice-state", "notice-withdraw", "bot-write"];
    let asks = |of: &str, command: &str| {
        let args: &[&str] = match command {
            "notice" => &["of", of, command, "100:8", "a", "x"],
            "bot-write" => &["of", of, command, "telegram"],
            _ => &["of", of, command, "100:8", "a"],
        };
        run(args)
    };
    let another = (Some(0), json!({"state": "another_store"}));
    for command in commands {
        assert_eq!(asks("another", command), another, "{command}");
    }
    assert_eq!(asks(&first, "notice").1["state"], "written");
    // It is the same one when it is opened again, and when it is moved.
    drop(store(&dir));
    let away = dir.path().join("away");
    std::fs::rename(&path, &away).unwrap();
    assert_eq!(FlagStore::identity(&away).unwrap(), Some(first.clone()));
    // Another one in the same place, and one that is opened already.
    let mut open = FlagStore::of(&away, &first).unwrap();
    drop(store(&dir));
    for command in commands {
        assert_eq!(asks(&first, command), another, "{command}");
    }
    assert_eq!(
        store(&dir).notice_stands(&key(), "a").unwrap(),
        Stands::None
    );
    let other = rusqlite::Connection::open(&away).unwrap();
    other
        .execute(
            "UPDATE meta SET value = 'another' WHERE key = 'identity'",
            [],
        )
        .unwrap();
    assert!(open.notice_stands(&key(), "a").is_err());
    assert!(open.withdraw_notice(&key(), "a", 3).is_err());
    assert!(
        open.journal_notice(&key(), "b", "x", &dir.path().join("releases"), 3)
            .is_err()
    );
    // One that no release gave an identity to is of nobody.
    other
        .execute("DELETE FROM meta WHERE key = 'identity'", [])
        .unwrap();
    assert!(FlagStore::of(&away, &first).is_err());
    assert_eq!(FlagStore::identity(&away).unwrap(), None);
}

/// A store that goes away and comes back, as a disk or a folder does: who asks
/// which one it is hears of that one or of none, never of one made meanwhile.
#[test]
fn a_store_that_goes_away_comes_back_as_the_same_one() {
    let dir = tempfile::tempdir().unwrap();
    let (path, away) = (dir.path().join("flag.sqlite"), dir.path().join("away"));
    drop(store(&dir));
    let first = FlagStore::identity(&path).unwrap().unwrap();
    let notice = || {
        let mut that = FlagStore::of(&path, &first).map_err(|e| e.to_string())?;
        that.journal_notice(&key(), "a", "x", &dir.path().join("releases"), 3)
    };
    assert_eq!(notice().unwrap(), Stands::Written);
    let end = std::sync::atomic::AtomicBool::new(false);
    let (mut there, mut none) = (0, 0);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !end.load(std::sync::atomic::Ordering::Relaxed) {
                std::fs::rename(&path, &away).unwrap();
                std::fs::rename(&away, &path).unwrap();
            }
        });
        let began = std::time::Instant::now();
        while began.elapsed() < std::time::Duration::from_secs(20) && (there < 500 || none < 500) {
            match FlagStore::identity(&path) {
                Ok(Some(is)) => {
                    assert_eq!(is, first);
                    there += 1;
                }
                Ok(None) => none += 1,
                // it came back before it was known that it was not there
                Err(_) => {}
            }
        }
        end.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    assert!(there > 0 && none > 0, "{there} {none}");
    std::fs::rename(&path, &away).unwrap();
    assert_eq!(FlagStore::identity(&path).unwrap(), None);
    assert!(notice().is_err() && !path.exists());
    std::fs::rename(&away, &path).unwrap();
    // it has the one that it was given, and no other
    assert_eq!(FlagStore::identity(&path).unwrap(), Some(first.clone()));
    assert_eq!(notice().unwrap(), Stands::Written);
    let taken = take(&mut store(&dir));
    assert_eq!(taken.iter().map(|e| &e.dedup).collect::<Vec<_>>(), ["a"]);
}

/// An earlier release would begin a turn with one: none is written while one may
/// come to have it, which is named. What was written before stands as it did.
#[test]
fn none_is_written_while_a_release_that_does_not_know_it_may_have_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir);
    let releases = dir.path().join("releases");
    let write = |s: &mut FlagStore, dedup: &str| s.journal_notice(&key(), dedup, "x", &releases, 2);
    assert_eq!(write(&mut s, "before"), Ok(Stands::Written));
    installed(dir.path(), &[("core-a", false)]);
    let no = write(&mut s, "meanwhile").unwrap_err();
    assert!(no.contains("core-a"), "{no}");
    assert_eq!(s.notice_stands(&key(), "meanwhile").unwrap(), Stands::None);
    assert_eq!(write(&mut s, "before"), Ok(Stands::Written));
    std::fs::remove_dir_all(releases.join("core-a")).unwrap();
    assert_eq!(write(&mut s, "meanwhile"), Ok(Stands::Written));
    let names = take(&mut s).into_iter().map(|e| e.dedup);
    assert_eq!(names.collect::<Vec<_>>(), ["before", "meanwhile"]);
}
