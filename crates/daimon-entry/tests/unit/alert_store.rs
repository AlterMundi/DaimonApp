use serde_json::json;

use super::*;

fn config(dir: &Path) -> Config {
    let config = json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "n", "harness": "h"},
        "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.join("r"), "human": "100",
        "being": "b", "embodiment": "e"
    });
    serde_json::from_value(config).unwrap_or_else(|e| panic!("{e}"))
}

fn state(kinds: &[&str]) -> Value {
    let episode = |k: &str| json!({"incident": format!("i-{k}"), "open": {}, "pinned": true});
    let owed = |k: &str| json!({"incident": format!("i-{k}"), "kind": k, "stage": "open", "payload": {"phase": k}});
    json!({
        "active": kinds.iter().map(|k| ((*k).to_string(), episode(k))).collect::<serde_json::Map<_, _>>(),
        "outbox": kinds.iter().map(|k| owed(k)).collect::<Vec<_>>(),
    })
}

fn put(dir: &Path, name: &str, body: &Value) {
    std::fs::write(dir.join(name), body.to_string()).unwrap_or_else(|e| panic!("{e}"));
}

fn kinds(dir: &Path, name: &str) -> (Vec<String>, Vec<String>) {
    let stored = read(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
    (
        stored.active.into_keys().collect(),
        stored.outbox.into_iter().map(|p| p.kind).collect(),
    )
}

/// `alerts.json` never holds a kind that an earlier entry does not know, for
/// every kind there is, and nothing is lost between the two files.
#[test]
fn a_new_kind_is_never_where_an_earlier_entry_reads() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let config = config(dir.path());
    // As a build from before the second file left it.
    let all = [
        "goal_recovery",
        "harness_version",
        "identity",
        "loop_brake",
        "session_start",
        "topic_turns",
    ];
    let new = ["harness_version", "session_start"]
        .map(String::from)
        .to_vec();
    put(dir.path(), "alerts.json", &state(&all));
    assert_eq!(misplaced(&config), Ok(new.clone()));
    let read = load(&config).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((read.active.len(), read.outbox.len()), (6, 6));
    assert_eq!(save(&config, &read), Ok(()));
    assert_eq!(misplaced(&config), Ok(Vec::new()));
    let old = ["goal_recovery", "identity", "loop_brake", "topic_turns"].map(String::from);
    assert_eq!(
        kinds(dir.path(), "alerts.json"),
        (old.to_vec(), old.to_vec())
    );
    assert_eq!(kinds(dir.path(), "alerts-later.json"), (new.clone(), new));
    let again = load(&config).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((&again.active, again.outbox.len()), (&read.active, 6));
    // It ended between the two writes: nothing is owed twice.
    put(dir.path(), "alerts.json", &state(&all));
    let again = load(&config).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(again.outbox.len(), 6);
}

/// What only a later entry knows does not keep this one from starting: it is
/// delivered as written, and its episode stays as it was.
#[test]
fn a_kind_of_a_later_entry_is_kept() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let config = config(dir.path());
    let later = state(&["of_tomorrow"]);
    put(dir.path(), "alerts-later.json", &later);
    let mut read = load(&config).unwrap_or_else(|e| panic!("{e}"));
    assert!(read.active.is_empty());
    assert_eq!(
        read.outbox.first().map(|p| p.kind.as_str()),
        Some("of_tomorrow")
    );
    assert_eq!(waiting(&config).map(|w| w.len()), Ok(1));
    read.outbox.clear();
    assert_eq!(save(&config, &read), Ok(()));
    assert_eq!(waiting(&config).map(|w| w.len()), Ok(0));
    let again = load(&config).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        again.unknown.get("of_tomorrow"),
        Some(&later["active"]["of_tomorrow"])
    );
}
