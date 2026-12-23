//! A record of the embedder that could not be written alone goes with what
//! the core commits next, and never stops it (#1918, review of 7cb095f8).

mod common;

use common::{Sim, caps, config};
use daimon_core::Store;
use std::path::{Path, PathBuf};

fn sim(dir: &Path) -> (Sim, PathBuf) {
    let path = dir.join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    s.conversation("t", "alpha");
    (s, path)
}

fn refuse(path: &Path, what: &str) {
    let sql = format!(
        "CREATE TRIGGER no BEFORE INSERT ON meta WHEN NEW.key {what}
         BEGIN SELECT RAISE(ABORT,'no room'); END"
    );
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(&sql)
        .unwrap();
}

fn allow(path: &Path) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch("DROP TRIGGER no")
        .unwrap();
}

fn mark(path: &Path) -> Option<String> {
    let now = 9_000_000;
    let s = Sim::reopen(path, config(), caps(), now);
    s.core.mark("x").unwrap()
}

#[test]
fn an_owed_mark_is_kept_with_the_next_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, path) = sim(dir.path());
    s.core.inject_commit_failures(1);
    let now = s.t();
    assert!(s.core.set_mark(now, "x", "first".into()).is_err());
    s.core.owe_mark("x", "first".into());
    assert_eq!(s.core.mark("x").unwrap(), None);
    s.say("t", "hello");
    assert_eq!(s.core.mark("x").unwrap().as_deref(), Some("first"));
    drop(s);
    assert_eq!(mark(&path).as_deref(), Some("first"));
}

/// The commit that fails keeps neither, and the next one still has it.
#[test]
fn an_owed_mark_outlives_a_failed_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _path) = sim(dir.path());
    s.core.owe_mark("x", "first".into());
    s.core.inject_commit_failures(1);
    let now = s.t();
    assert!(s.core.set_mark(now, "y", "other".into()).is_err());
    assert_eq!(s.core.mark("x").unwrap(), None);
    s.say("t", "hello");
    assert_eq!(s.core.mark("x").unwrap().as_deref(), Some("first"));
}

/// A store that refuses the record alone keeps it under its second key, in
/// the same transaction as the work.
#[test]
fn a_row_refused_alone_is_kept_under_the_second_key() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, path) = sim(dir.path());
    refuse(&path, "= 'mark:x'");
    s.core.owe_mark("x", "first".into());
    let said = s.say("t", "hello");
    drop(s);
    assert_eq!(mark(&path).as_deref(), Some("first"));
    let s = Sim::reopen(&path, config(), caps(), 9_000_001);
    assert!(s.obs().originals.iter().any(|o| o.id == said));
}

/// Both refused: the core serves, and owes it until it is taken.
#[test]
fn a_mark_refused_whole_stops_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, path) = sim(dir.path());
    refuse(&path, "LIKE 'mark%'");
    s.core.owe_mark("x", "first".into());
    s.say("t", "hello");
    assert_eq!(s.core.mark("x").unwrap(), None);
    allow(&path);
    s.say("t", "again");
    assert_eq!(s.core.mark("x").unwrap().as_deref(), Some("first"));
}

#[test]
fn an_owed_mark_never_replaces_one() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _path) = sim(dir.path());
    let now = s.t();
    s.core.set_mark(now, "x", "there".into()).unwrap();
    s.core.owe_mark("x", "late".into());
    s.say("t", "hello");
    assert_eq!(s.core.mark("x").unwrap().as_deref(), Some("there"));
    // One written on purpose does, and what was owed is gone.
    s.core.owe_mark("x", "late".into());
    let now = s.t();
    s.core.set_mark(now, "x", "decided".into()).unwrap();
    s.say("t", "again");
    assert_eq!(s.core.mark("x").unwrap().as_deref(), Some("decided"));
}
