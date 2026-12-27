use serde_json::json;

use super::*;

/// Every setting an earlier release refuses is a blocker, the body's base
/// context among them, so a downgrade is never reported "ok" while the
/// earlier entry would refuse the configuration.
#[test]
fn the_base_context_settings_block_a_downgrade() {
    let raw = json!({
        "dir": "/x", "human": "1", "max_file_bytes": 1,
        "body_orientation": "/o", "doctrine": "/d", "dmk_writer": "/w",
        "display_name": "n", "embodiment_label": {"being": "b", "host": "h"},
        "labels_registry": "/l",
        "human_identity": "/h", "direction": {}, "adapters": {}, "opened_by_itself": true,
        "core": {"automatic_limit": 9, "wait_background_grace_ms": 1, "failure_trials_ms": [1]}
    });
    let blockers = refused_settings(&raw);
    for key in [
        "max_file_bytes",
        "adapters",
        "body_orientation",
        "doctrine",
        "dmk_writer",
        "display_name",
        "embodiment_label",
        "labels_registry",
        "human_identity",
        "direction",
        "opened_by_itself",
        "core.wait_background_grace_ms",
        "core.failure_trials_ms",
    ] {
        assert!(
            blockers.contains(&format!("remove `{key}` from the configuration")),
            "{key}: {blockers:?}"
        );
    }
    assert!(!blockers.iter().any(|b| b.contains("automatic_limit")));
    assert!(refused_settings(&json!({"dir": "/x", "human": "1"})).is_empty());
}

/// Whatever a file of the Topic names of its release has to be there.
#[test]
fn what_a_release_lacks_is_named() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("bin")).unwrap();
    std::fs::write(dir.path().join("bin/a"), "").unwrap();
    let text = r#"{"program": "{release}/bin/a", "args": ["--x={release}/bin/b", "P={release}/bin/a:{release}/c d"], "dir": "{release}"}"#;
    assert_eq!(missing(text, dir.path()), ["bin/b", "c"]);
}

/// The four settings of projects have one place, `projects.json`. There, a file
/// that is no such one is an error with its reason, and no file is no project;
/// in `entry.json` each is refused by its name.
#[test]
fn the_settings_of_projects_have_one_place() {
    use crate::project::Settings;
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("entry.json");
    let of = |text: &str| {
        std::fs::write(dir.path().join("projects.json"), text).unwrap();
        Settings::beside(&entry)
    };
    assert!(Settings::beside(&entry).unwrap().project.is_none());
    let read = of(r#"{"projects_registry": "/p", "project": "a", "project_rest_ms": 1}"#).unwrap();
    assert_eq!(read.project.as_deref(), Some("a"));
    for wrong in [
        "",
        "{",
        "[]",
        "null",
        r#"{"projekt": "a"}"#,
        r#"{"project": "a"}"#,
    ] {
        let why = of(wrong).unwrap_err();
        assert!(why.contains("projects.json: "), "{wrong}: {why}");
    }
    std::fs::remove_file(dir.path().join("projects.json")).unwrap();
    std::os::unix::fs::symlink("/nowhere", dir.path().join("projects.json")).unwrap();
    assert!(
        Settings::beside(&entry).is_err(),
        "it is there, and not read"
    );
    for key in [
        "projects_registry",
        "project",
        "project_conversations",
        "project_rest_ms",
    ] {
        std::fs::write(&entry, json!({ key: null }).to_string()).unwrap();
        let why = Config::read(&entry).unwrap_err();
        assert!(why.contains(key) && why.contains("projects.json"), "{why}");
    }
}
