use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Aside, Before, Refused, before, find};

#[test]
fn the_record_of_a_session_is_found_wherever_it_worked() {
    let dir = std::env::temp_dir().join(format!("transcript-find-{}", std::process::id()));
    let env = [("CLAUDE_CONFIG_DIR".into(), dir.display().to_string())];
    assert_eq!(find(&env, "n1"), Ok(None));
    let projects = dir.join("projects");
    assert!(std::fs::create_dir_all(projects.join("-w")).is_ok());
    assert!(std::fs::write(projects.join("a-file"), "").is_ok());
    assert_eq!(find(&env, "n1"), Ok(None));
    let path = projects.join("-w/n1.jsonl");
    assert!(std::fs::write(&path, "").is_ok());
    assert_eq!(find(&env, "n1"), Ok(Some(path.display().to_string())));
    // What cannot be looked at is not missing.
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    assert!(std::os::unix::fs::symlink("projects", projects).is_ok());
    assert!(find(&env, "n1").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A history where each entry follows the one before it, `(id, entry)`; an
/// entry with a parent of its own keeps it.
fn history(name: &str, rows: &[(&str, Value)]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("transcript-{name}-{}", std::process::id()));
    let mut last = Value::Null;
    let mut text = String::new();
    for (id, row) in rows {
        let mut row = row.clone();
        row["uuid"] = json!(id);
        if row.get("parentUuid").is_none() {
            row["parentUuid"] = last;
        }
        last = json!(id);
        text.push_str(&row.to_string());
        text.push_str("\n{\"type\":\"last-prompt\"}\n");
    }
    assert!(std::fs::write(&path, text).is_ok());
    path
}

fn user(said: &str) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": said }] } })
}

fn answer() -> Value {
    json!({ "type": "assistant", "message": { "content": [] } })
}

fn refusal() -> Value {
    json!({ "type": "assistant", "isApiErrorMessage": true, "message": { "content": [] } })
}

fn attached(kind: &str) -> Value {
    json!({ "type": "attachment", "attachment": { "type": kind } })
}

#[test]
fn a_session_goes_on_from_before_what_was_refused() {
    let refused = ["r1", "r2", "Stop hook feedback:\nGo on"].map(String::from);
    let entry = |id: &str| Some(Before::Entry(id.into()));
    let start = [("u1", user("First")), ("a1", answer())];
    let after = |more: &[(&str, Value)]| {
        let rows = [&start, more].concat();
        let path = history("before", &rows);
        let found = before(&path, &refused);
        let _ = std::fs::remove_file(path);
        found
    };
    let companion = json!({ "type": "user", "turnCompanion": true, "message": { "content": [] } });
    // One, several in a row, and one with what Claude writes beside it.
    assert_eq!(after(&[("r1", user("x")), ("e1", refusal())]), entry("a1"));
    assert_eq!(
        after(&[
            ("r1", user("x")),
            ("e1", refusal()),
            ("r2", user("x")),
            ("i", companion),
            ("d", attached("date")),
            ("e2", refusal()),
        ]),
        entry("a1")
    );
    // The step of a goal, which a Stop hook gave.
    let step = json!({ "type": "user", "isMeta": true, "message": { "content": "Stop hook feedback:\nGo on" } });
    assert_eq!(after(&[("s", step), ("e1", refusal())]), entry("a1"));
    // One that was left on another branch is not found again.
    let mut left = user("Next");
    left["parentUuid"] = json!("a1");
    assert_eq!(after(&[("r1", user("x")), ("u2", left)]), None);
    // A subagent's entries are no part of it.
    let mut side = answer();
    side["isSidechain"] = json!(true);
    side["parentUuid"] = json!("r1");
    assert_eq!(after(&[("r1", user("x")), ("side", side)]), entry("a1"));
}

#[test]
fn whatever_else_came_after_it_stays() {
    let refused = ["r1", "r2"].map(String::from);
    let stop = user("[Request interrupted by user]");
    let boundary = json!({ "type": "system", "subtype": "compact_boundary" });
    for (name, kept) in [
        ("work", answer()),
        ("another message", user("<task-notification>")),
        ("a message that waited", attached("queued_command")),
        ("a task", attached("task_status")),
        ("a compaction", boundary),
        ("a Stop", stop),
        ("what nobody knows", attached("new")),
    ] {
        let start = [("u1", user("First")), ("a1", answer()), ("r1", user("x"))];
        let alone = history("kept", &[&start[..], &[("k", kept.clone())]].concat());
        assert_eq!(before(&alone, &refused), None, "{name}");
        // Only the refusal after it is left out.
        let more = [("k", kept), ("r2", user("x")), ("e", refusal())];
        let both = history("kept", &[&start[..], &more].concat());
        assert_eq!(
            before(&both, &refused),
            Some(Before::Entry("k".into())),
            "{name}"
        );
        let _ = std::fs::remove_file(both);
    }
}

#[test]
fn a_session_begins_again_only_where_nothing_was_served() {
    let refused = ["r1".to_string()];
    let only = history("first", &[("r1", user("x")), ("e", refusal())]);
    assert_eq!(before(&only, &refused), Some(Before::Nothing));
    // Its history is kept, and is no session's.
    let name = only.display().to_string();
    let aside = Aside::of(&name);
    assert!(aside.put() && !only.exists() && !aside.put());
    // It comes back, but over nothing that was asked since.
    assert!(aside.back() && only.exists() && aside.put());
    let since = history("first", &[("r2", user("x"))]);
    assert!(aside.back() && std::fs::read_to_string(&since).is_ok_and(|t| t.contains("r2")));
    // That one says all that it did, so it is gone; where not, it is kept.
    assert!(!PathBuf::from(&aside.kept).exists());
    assert!(aside.put());
    let other = history("first", &[("r3", user("y"))]);
    assert!(aside.back() && PathBuf::from(&aside.kept).exists());
    let _ = std::fs::remove_file(other);
    let kept = std::env::temp_dir().read_dir().into_iter().flatten();
    let kept: Vec<PathBuf> = kept
        .flatten()
        .map(|f| f.path())
        .filter(|f| f.display().to_string().starts_with(&name))
        .collect();
    assert_eq!(kept.len(), 1);
    for file in kept {
        assert!(file.display().to_string().contains(".refused-"));
        let _ = std::fs::remove_file(file);
    }
    // One that lost its chain, but answered once, is not set aside.
    let mut root = user("x");
    root["parentUuid"] = Value::Null;
    let lost = history("lost", &[("a1", answer()), ("r1", root), ("e", refusal())]);
    assert_eq!(before(&lost, &refused), None);
    let _ = std::fs::remove_file(lost);
}

#[test]
fn a_prompt_leaves_out_only_what_it_says_whole() {
    let refused = |text: &str, of: &[&str]| Refused {
        id: "r1".into(),
        text: text.into(),
        of: of.iter().map(ToString::to_string).collect(),
    };
    let one = refused(
        "[Now: 2026-01-01T00:00:00.5+00:00. Place: here.]\n\nana: Yes",
        &["o1"],
    );
    let given = |of: &[&str]| of.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert!(one.comes_with(&given(&["o1"])) && one.comes_with(&given(&["o1", "o2"])));
    assert!(!one.comes_with(&given(&["o2"])) && !one.comes_with(&[]));
    assert!(!refused("Go on", &[]).comes_with(&given(&["o1"])));
    // When it was given is all that may differ.
    assert!(
        one.is_in("[Now: 2026-01-02T00:00:00.5+00:00. Place: here.]\n\nana: Yes\nana: And more")
    );
    assert!(!one.is_in("[Now: 2026-01-02T00:00:00.5+00:00. Place: there.]\n\nana: Yes"));
    let twice = refused("ana: Yes\nana: Yes", &["o1", "o2"]);
    assert!(twice.is_in("ana: Yes\nana: No\nana: Yes") && !twice.is_in("ana: Yes\nana: No"));
    // The step of a goal, as a Stop hook gave it and as a prompt.
    assert!(refused("Stop hook feedback:\nGo on", &[]).is_in("Go on"));
}
