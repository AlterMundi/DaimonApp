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
    let journal = Journal::load(&path).expect("read");
    assert!(journal.turns[0].given, "it may have been given");
    journal.save(&path).unwrap();
    assert_eq!(Journal::load(&path).unwrap().turns.len(), 1);
}
