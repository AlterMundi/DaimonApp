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
        "human_identity": "/h", "adapters": {}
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
    ] {
        assert!(
            blockers.contains(&format!("remove `{key}` from the configuration")),
            "{key}: {blockers:?}"
        );
    }
    assert!(refused_settings(&json!({"dir": "/x", "human": "1"})).is_empty());
}

/// An open or owed episode of a kind that is new blocks; the others do not.
#[test]
fn an_alert_episode_of_a_new_kind_blocks_a_downgrade() {
    let count = |state| new_episodes(&state).len();
    assert_eq!(count(json!({})), 0);
    assert_eq!(
        count(json!({"active": {"topic_turns": {}}, "outbox": [{"kind": "identity"}]})),
        0
    );
    assert_eq!(count(json!({"active": {"harness_version": {}}})), 1);
    assert_eq!(
        count(json!({"active": {"session_start": {}}, "outbox": [{"kind": "harness_version"}]})),
        2
    );
}
