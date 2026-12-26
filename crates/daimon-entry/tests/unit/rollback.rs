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

/// An earlier release reads only v3's binding: with v4's its sessions would
/// have no memory, and nothing would say so.
#[test]
fn a_binding_of_dmk_v4_is_found_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, value: Value| {
        let path = dir.path().join(name);
        std::fs::write(&path, value.to_string()).unwrap();
        path
    };
    let old = ["h", "mk.deep-recall.binding/v1"].concat();
    let v3 = file("v3", json!({ "schema": old }));
    let v4 = file("v4", json!({ "schema": "dmk.deep-recall.binding/v1" }));
    let gone = dir.path().join("gone");
    let server = |binding: &PathBuf, kind| json!({ "name": "m", "custody": { "kind": kind, "binding": binding } });
    let list = file(
        "list",
        json!({ "servers": [server(&v3, "dmk_recall"), server(&v4, "dmk_recall"), server(&v4, "other"), server(&gone, "dmk_recall"), { "name": "plain" }] }),
    );
    assert_eq!(only_v4(&list), Ok(vec![v4]));
    assert!(only_v4(&gone).is_err());
}
