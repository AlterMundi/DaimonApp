use daimon_core::ids::ConversationId;
use daimon_engine_flag::PauseAsk;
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

/// The order came while nobody served the Topic: the core never saw it.
#[test]
fn an_order_the_core_never_saw_holds_the_earlier_release_too() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let path = dir.path().join("entry.json");
    let config = json!({
        "dir": dir.path().join("entry"), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "n", "harness": "h"},
        "flag_store": store, "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": dir.path().join("r"), "human": "100", "being": "b", "embodiment": "e"
    });
    std::fs::write(&path, config.to_string()).unwrap();
    let now = Timestamp::now().0;
    let mut flag = FlagStore::open(&store).unwrap();
    assert_eq!(paused(&path, 2), Ok(None));
    let stand = PauseAsk::Stand("100".into(), now + 600_000);
    flag.decide_pause((now, 1), &stand, now).unwrap();
    // The person took this conversation out of the one before, not of this.
    let conv = ConversationId::new("100:8");
    let until = Ok(Some(Timestamp(now + 600_000)));
    for (resumed, held) in [(0, until.clone()), (2, Ok(None))] {
        let mut config: Config = serde_json::from_value(config.clone()).unwrap();
        config.dir = dir.path().join("entry");
        std::fs::create_dir_all(&config.dir).unwrap();
        let store = Store::open(&config.dir.join("core.sqlite")).unwrap();
        let mut core = Core::open(store, crate::core_config(&config), Timestamp(now)).unwrap();
        crate::prepare(&mut core, &config, None).unwrap();
        let asked = Order::telegram(Timestamp(now), resumed);
        let by = crate::human(&config);
        core.resume_or_tell(Timestamp(now), &conv, by, Some(asked))
            .unwrap();
        drop(core);
        assert_eq!(paused(&path, 2), held);
    }
    flag.decide_pause((now, 3), &stand, now + 1).unwrap();
    assert_eq!(paused(&path, 2), until);
    flag.decide_pause((now, 4), &PauseAsk::End, now + 1)
        .unwrap();
    assert_eq!(paused(&path, 2), Ok(None));
}
