use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use serde_json::json;

use super::*;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("daimon-entry-body-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn put(path: &Path, text: &str, mode: u32) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn config(extra: &serde_json::Value) -> Config {
    let mut c = json!({
        "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "BrainStorm", "harness": "h"},
        "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e",
        "standing_identity": "/x/STANDING-IDENTITY.md"
    });
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    serde_json::from_value(c).unwrap_or_else(|e| panic!("{e}"))
}

/// The orientation and the DMK writer are the entry's configuration, per
/// being: nothing names the being's files in code, and without them an entry
/// is configured as before.
#[test]
fn the_base_context_is_configured_per_entry() {
    let d = dir("config");
    let orientation = d.0.join("EMBODIMENT.md");
    let writer = d.0.join("dmk");
    put(
        &orientation,
        "# Orientation\n\nOne being, several bodies.\n",
        0o644,
    );
    put(&writer, "#!/bin/sh\n", 0o755);
    let c = config(&json!({
        "standing_identity": "/x/STANDING-IDENTITY.md",
        "body_orientation": orientation,
        "dmk_writer": writer,
    }));
    check(&c).unwrap();
    let base = base_context(&c);
    assert_eq!(base.engine, ENGINE);
    assert_eq!(base.conversation_name.as_deref(), Some("BrainStorm"));
    assert_eq!(base.dmk_writer, Some(writer.display().to_string()));
    // The core gives it to every adapter it opens.
    let adapter = crate::core_config(&c).adapter;
    assert_eq!(adapter.base_context, Some(base));

    // Without them: no orientation and no writer, and the start is not refused.
    let plain = config(&json!({}));
    check(&plain).unwrap();
    assert_eq!(base_context(&plain).dmk_writer, None);
    assert_eq!(
        oriented(&plain, Some("I am Kit.".into())).as_deref(),
        Some("I am Kit.")
    );
    assert!(serde_json::from_value::<Config>(json!({"body_orientaton": "/x"})).is_err());
}

/// The standing identity stays first; the orientation follows it, before a
/// role's duties.
#[test]
fn the_orientation_follows_the_standing_identity() {
    let d = dir("order");
    let orientation = d.0.join("EMBODIMENT.md");
    put(
        &orientation,
        "# Orientation\n\nOne being, several bodies.\n",
        0o600,
    );
    let c = config(&json!({"body_orientation": orientation, "role": {"name": "general"}}));
    let text = crate::role::compose(&c, Some("I am Kit.\n".into())).unwrap();
    assert!(
        text.starts_with("I am Kit.\n\n# Orientation\n\nOne being, several bodies."),
        "{text}"
    );
    let duties = text.find("interaction_controller").unwrap();
    assert!(text.find("several bodies").unwrap() < duties);
    // Without the identity (not valid now), nothing of what follows it.
    let alone = config(&json!({"body_orientation": d.0.join("EMBODIMENT.md")}));
    assert_eq!(oriented(&alone, None), None);
}

/// An orientation or a doctrine never stands in for the standing identity:
/// a configuration with one and no identity is refused at start, and what
/// the session is given, on open as on resume (the same composed text), is
/// never those files alone.
#[test]
fn an_orientation_without_identity_never_stands_in_for_it() {
    let d = dir("noidentity");
    let orientation = d.0.join("EMBODIMENT.md");
    let doctrine = d.0.join("DOCTRINE.md");
    put(&orientation, "Orientation.", 0o600);
    put(&doctrine, "Doctrine.", 0o600);
    for extra in [
        json!({"standing_identity": null, "body_orientation": orientation}),
        json!({"standing_identity": null, "doctrine": doctrine}),
    ] {
        let c = config(&extra);
        let err = check(&c).unwrap_err();
        assert!(err.contains("without a standing identity"), "{err}");
        // Open and resume take the same composition.
        assert_eq!(crate::role::compose(&c, None), None);
    }
    // The legacy configuration without any of them stays as it was.
    let legacy = config(&json!({"standing_identity": null}));
    check(&legacy).unwrap();
    assert_eq!(crate::role::compose(&legacy, None), None);
}

/// A start with an orientation or a writer that is not valid is refused; one
/// that turns invalid later keeps the last valid revision.
#[test]
fn an_invalid_orientation_or_writer_refuses_the_start() {
    let d = dir("invalid");
    let orientation = d.0.join("EMBODIMENT.md");
    let missing = config(&json!({"body_orientation": d.0.join("none.md")}));
    assert!(check(&missing).unwrap_err().contains("body orientation"));
    put(&orientation, "Others may write this.", 0o666);
    let open = config(&json!({"body_orientation": orientation}));
    assert!(check(&open).is_err());
    put(&orientation, &"x".repeat(16 * 1024 + 1), 0o600);
    assert!(check(&open).unwrap_err().contains("over the limit"));

    let writer = d.0.join("dmk");
    put(&writer, "#!/bin/sh\n", 0o644);
    let not_executable = config(&json!({"dmk_writer": writer}));
    assert!(check(&not_executable).unwrap_err().contains("DMK writer"));
    let relative = config(&json!({"dmk_writer": "dmk"}));
    assert!(check(&relative).is_err());

    put(&orientation, "Kept orientation.", 0o600);
    check(&open).unwrap();
    put(&orientation, "", 0o600);
    assert_eq!(
        oriented(&open, Some("I am Kit.".into())).as_deref(),
        Some("I am Kit.\n\nKept orientation.")
    );
}

/// The doctrine follows the orientation, by the same rules; the paired human
/// is the entry's `human`, named only where the owner described them.
#[test]
fn the_doctrine_and_the_paired_human_are_configured_per_entry() {
    let d = dir("doctrine");
    let orientation = d.0.join("EMBODIMENT.md");
    let doctrine = d.0.join("OPERATING-DOCTRINE.md");
    put(&orientation, "Orientation.", 0o600);
    put(&doctrine, "Doctrine.", 0o600);
    let c = config(&json!({"body_orientation": orientation, "doctrine": doctrine}));
    check(&c).unwrap();
    assert_eq!(
        oriented(&c, Some("I am Kit.".into())).as_deref(),
        Some("I am Kit.\n\nOrientation.\n\nDoctrine.")
    );
    let alone = config(&json!({"doctrine": doctrine}));
    assert_eq!(oriented(&alone, None), None);
    let missing = config(&json!({"doctrine": d.0.join("none.md")}));
    assert!(check(&missing).unwrap_err().contains("doctrine"));

    let base = base_context(&c);
    // Without the owner's file: the entry's paired identifier on every
    // client, unnamed, as the entry authenticated them before.
    let human = base.human.unwrap();
    assert_eq!(human.name, None);
    for client in ["telegram", "web", "matrix"] {
        assert!(human.resolve(client, "100").paired, "{client}");
    }
    assert!(!human.resolve("telegram", "200").paired);
    assert!(base.labels.is_empty());
    assert_eq!(base.display_name, None);
    let named = config(&json!({"display_name": "CompAII · body@host"}));
    let base = base_context(&named);
    assert_eq!(base.display_name.as_deref(), Some("CompAII · body@host"));
}

/// A being whose own text was configured as its doctrine and is now beside its
/// identity has it once.
#[test]
fn the_own_text_that_is_also_the_doctrine_is_given_once() {
    let d = dir("once");
    let doctrine = d.0.join("DOCTRINE.md");
    put(&doctrine, "Doctrine.", 0o600);
    let c = config(&json!({"standing_identity": d.0.join("identity.md"), "doctrine": doctrine}));
    let given = || oriented(&c, Some("I am Kit.".into()));
    assert_eq!(given().as_deref(), Some("I am Kit.\n\nDoctrine."));
    std::os::unix::fs::symlink(&doctrine, d.0.join("OWN-TEXT.md")).unwrap();
    assert_eq!(given().as_deref(), Some("I am Kit."));
    assert!(beside(&c).is_empty());
}

/// Who the paired human is comes from the owner's file: one person, with
/// each client's identifier of them. A file that is not valid refuses the
/// start; a name is never told without it.
#[test]
fn the_paired_human_is_described_by_the_owners_file() {
    let d = dir("human");
    let file = d.0.join("human.json");
    put(
        &file,
        r#"{"name": "Ana", "identifiers": [{"client": "telegram", "id": "100"}, {"client": "web", "id": "ana@example.org"}]}"#,
        0o600,
    );
    let c = config(&json!({"human_identity": file}));
    check(&c).unwrap();
    let human = base_context(&c).human.unwrap();
    assert_eq!(human.name.as_deref(), Some("Ana"));
    assert_eq!(
        human.resolve("telegram", "100").name.as_deref(),
        Some("Ana")
    );
    assert_eq!(
        human.resolve("web", "ana@example.org").name.as_deref(),
        Some("Ana")
    );
    assert_eq!(human.resolve("telegram", "200").name, None);
    assert!(!human.resolve("web", "100").paired);

    let open = d.0.join("open.json");
    put(&open, r#"{"name": "Ana", "identifiers": []}"#, 0o666);
    let err = check(&config(&json!({"human_identity": open}))).unwrap_err();
    assert!(err.contains("human identity"), "{err}");
    for (name, text) in [
        (
            "unknown.json",
            r#"{"name": "Ana", "identifiers": [], "role": "x"}"#,
        ),
        ("blank.json", r#"{"name": "", "identifiers": []}"#),
        ("nameless.json", r#"{"identifiers": []}"#),
        (
            "noid.json",
            r#"{"name": "Ana", "identifiers": [{"client": "web", "id": " "}]}"#,
        ),
        ("text.json", "Ana"),
    ] {
        let f = d.0.join(name);
        put(&f, text, 0o600);
        let c = config(&json!({"human_identity": f}));
        assert!(check(&c).unwrap_err().contains("human identity"), "{name}");
        assert_eq!(base_context(&c).human, None, "{name}");
    }
}

/// `embodiment_label` is no name source: accepted so an earlier
/// configuration still starts, never served; only the labels registry
/// gives a label.
#[test]
fn an_embodiment_label_of_the_owner_is_not_a_source() {
    let c = config(&json!({"embodiment_label": {"being": "kit", "host": "host",
        "harnesses": {"acp": "agy"}}}));
    check(&c).unwrap();
    assert!(base_context(&c).labels.is_empty());
    let said = crate::labels::derive(&c).said;
    assert!(
        said.iter().any(|s| s.contains("not a name source")),
        "{said:?}"
    );
    // Not the old form: a fixed label would name one harness for all.
    let fixed: Result<Config, _> =
        serde_json::from_value(json!({"embodiment_label": "kit.h@host"}));
    assert!(fixed.is_err());
}
