//! What an earlier version wrote in a journal is still read.

use daimon_adapter_kit::journal::Journal;

#[test]
fn a_journal_of_an_earlier_version_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = Journal::path(dir.path(), "n1");
    let old = r#"{"native": "n1", "workspace": "/w", "seed_pending": null, "identity_sent": false,
        "transcript": null, "continuations": 3, "faults": [], "busy": "t1", "turns": [
        {"turn": "t1", "native": "x", "attempts": [], "outcome": null, "unreported": false}]}"#;
    std::fs::write(&path, old).unwrap();
    let journal = Journal::load(&path).unwrap().expect("read");
    assert!(journal.turns[0].given, "it may have been given");
    journal.save(&path).unwrap();
    let again = Journal::load(&path).unwrap().expect("read");
    assert_eq!(again.turns.len(), 1);
}

#[test]
fn a_journal_that_cannot_be_read_is_not_a_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = Journal::path(dir.path(), "n1");
    assert!(Journal::load(&path).unwrap().is_none());
    std::fs::create_dir(&path).unwrap();
    assert!(Journal::load(&path).is_err());
}
