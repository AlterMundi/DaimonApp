//! What holds a conversation, as its entry says to the others (#1998).

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use daimon_engine_flag::{ConversationKey, Engine, FlagStore, HoldSaid, writer_lock};

fn said(waiting: u64) -> HoldSaid {
    HoldSaid {
        kind: "loop_brake".into(),
        since: 5,
        lifts: "a message".into(),
        person: true,
        waiting,
    }
}

/// An entry that serves the conversation from `at`, and the file of its lock.
fn entry(s: &mut FlagStore, path: &Path, key: &ConversationKey, at: u64) -> File {
    s.assign(key, Engine::New, 1).unwrap();
    s.register_entry(key, "Garden", at).unwrap();
    let store = std::fs::canonicalize(path).unwrap();
    File::create(writer_lock(&store, key)).unwrap()
}

/// How many wait and whether that counts, of each that is held.
fn held(s: &FlagStore) -> Vec<(String, u64, bool)> {
    let all = s.holds().unwrap().into_iter();
    all.map(|h| (h.name, h.said.waiting, h.current)).collect()
}

#[test]
fn one_row_of_each_says_what_holds_it_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let key = ConversationKey::topic(100, 8);
    let serves = entry(&mut s, &path, &key, 10);
    serves.try_lock().unwrap();
    s.say_hold(&key, None).unwrap();
    assert_eq!(held(&s), []);
    for n in [1, 27] {
        s.say_hold(&key, Some(&said(n))).unwrap();
        assert_eq!(held(&s), [("Garden".to_string(), n, true)]);
    }
    assert_eq!(s.holds().unwrap()[0].said, said(27));
    // It keeps its name's row, whatever it is called.
    s.rename_conversation(&key, "Orchard").unwrap();
    assert_eq!(held(&s), [("Orchard".to_string(), 27, true)]);
    s.say_hold(&key, None).unwrap();
    assert_eq!(held(&s), []);
}

/// Of an entry that ended it is not known, whoever takes its lock later: one
/// that starts, one of an earlier release, which removes none, or what is done
/// with the entry down.
#[test]
fn what_another_entry_left_does_not_count_until_this_one_says_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let key = ConversationKey::topic(100, 8);
    let serves = entry(&mut s, &path, &key, 10);
    serves.try_lock().unwrap();
    s.say_hold(&key, Some(&said(1))).unwrap();
    let is = |current| [("Garden".to_string(), 1, current)];
    assert_eq!(held(&s), is(true));
    serves.unlock().unwrap();
    assert_eq!(held(&s), is(false), "nobody serves it");
    let store = std::fs::canonicalize(&path).unwrap();
    let mut other = Command::new("flock")
        .arg(writer_lock(&store, &key))
        .args(["sh", "-c", "echo has it; read end"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut told = String::new();
    BufReader::new(other.stdout.take().unwrap())
        .read_line(&mut told)
        .unwrap();
    assert_eq!(told, "has it\n");
    assert!(serves.try_lock().is_err());
    assert_eq!(held(&s), is(false), "another process has its lock");
    drop(other.stdin.take());
    other.wait().unwrap();
    serves.try_lock().unwrap();
    assert_eq!(held(&s), is(true));
    // Its number came to another process.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE holds SET started = '1'", []).unwrap();
    assert_eq!(held(&s), is(false), "it is of a process that ended");
    s.say_hold(&key, Some(&said(1))).unwrap();
    assert_eq!(held(&s), is(true));
    // One that the Gateway has is none of these.
    let old = ConversationKey::topic(100, 9);
    s.assign(&old, Engine::Gateway, 1).unwrap();
    s.register_conversation(&old, "Old", 1).unwrap();
    s.say_hold(&old, Some(&said(2))).unwrap();
    assert_eq!(held(&s), is(true));
}
