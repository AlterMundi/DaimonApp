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
        "projects_registry": "/p", "project": "p", "project_conversations": 2, "project_rest_ms": 1,
        "core": {"automatic_limit": 9, "wait_background_grace_ms": 1, "failure_trials_ms": [1]}
    });
    let mut blockers = refused_settings(&raw);
    blockers.extend(project_settings(&raw));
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
        "projects_registry",
        "project",
        "project_conversations",
        "project_rest_ms",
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

/// A release that says 3 or more reads the pause: nothing is asked of it.
#[test]
fn a_release_that_reads_the_pause_is_not_kept_by_it() {
    let nothing = Path::new("/nonexistent/entry.json");
    assert_eq!(check(nothing, 3), Ok(Vec::new()));
    assert!(check(nothing, 2).is_err());
}
