use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;

const BEING: &str = "dm:being:v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const OTHER: &str = "dm:being:v1:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("daimon-entry-labels-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn put(path: &Path, value: &Value, mode: u32) {
    std::fs::write(path, value.to_string()).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn registry(beings: &Value) -> Value {
    json!({"schema": "dm.labels.registry/v1", "beings": beings, "overrides": {}})
}

/// An MCP list with the DMK binding of `body` for `harness`, and a server of
/// another harness that must not be taken for it.
fn servers(harness: &str, being: &str, body: &str) -> Value {
    json!({"servers": [
        {"name": "dmk", "command": "c", "harnesses": [harness],
         "custody": {"kind": "dmk_recall", "binding": "/b", "being_ref": being, "body_ref": body}},
        {"name": "dmk-other", "command": "c", "harnesses": ["elsewhere"],
         "custody": {"kind": "dmk_recall", "binding": "/b", "being_ref": OTHER, "body_ref": "elsewhere:x:y"}},
        {"name": "chat", "command": "c", "custody": {"kind": "matrix_chat", "being_ref": OTHER}}
    ]})
}

/// An entry on harness `h` with a second adapter for `g2`.
fn config(d: &Path, extra: &Value) -> Config {
    let mut c = json!({
        "dir": "/tmp/x",
        "adapter": {"program": "a", "profile": "p", "mcp_servers": d.join("h.json")},
        "adapters": {"g2": {"program": "a", "profile": "p", "mcp_servers": d.join("g2.json")}},
        "conversation": {"id": "100:8", "name": "BrainStorm", "harness": "h"},
        "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e",
        "standing_identity": "/x/STANDING-IDENTITY.md",
        "labels_registry": d.join("registry.json")
    });
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    serde_json::from_value(c).unwrap_or_else(|e| panic!("{e}"))
}

fn bodies(d: &Path) {
    put(
        &d.join("h.json"),
        &servers("h", BEING, "h:itaca:kit"),
        0o600,
    );
    put(
        &d.join("g2.json"),
        &servers("g2", BEING, "g2:itaca:kit"),
        0o600,
    );
}

/// Each harness's label: the registry's name for its binding's being, its
/// `body_ref`'s host and the harness, so a switch changes the label.
#[test]
fn the_label_is_derived_from_the_registry_and_the_binding() {
    let d = dir("derived");
    bodies(&d.0);
    put(
        &d.0.join("registry.json"),
        &registry(&json!({BEING: "kit", OTHER: "other"})),
        0o600,
    );
    let c = config(&d.0, &json!({}));
    let derived = derive(&c);
    assert_eq!(derived.said, Vec::<String>::new());
    assert_eq!(derived.labels["h"].label, "kit.h@itaca");
    assert_eq!(derived.labels["g2"].label, "kit.g2@itaca");
    assert_eq!(derived.labels["g2"].body_ref, "g2:itaca:kit");
    assert_eq!(derived.labels["g2"].being_ref, BEING);
    assert_eq!(crate::body::base_context(&c).labels, derived.labels);

    // One that chose how it is called is shown so, also where others read who
    // wrote, and the label that the registry gives is the one compared.
    let mut called = registry(&json!({BEING: "kit", OTHER: "other"}));
    called["display_names"] = json!({BEING: "Ñandú D'Or"});
    put(&d.0.join("registry.json"), &called, 0o600);
    let same = json!({"embodiment_label": {"being": "kit", "host": "itaca"}});
    let shown = derive(&config(&d.0, &same));
    assert_eq!(shown.said, Vec::<String>::new());
    assert_eq!(shown.labels["h"].label, "Ñandú D'Or.h@itaca");
    assert_eq!(shown.labels["h"].being_ref, BEING);
    let names = names(&c);
    assert_eq!((&*names[BEING], &*names[OTHER]), ("Ñandú D'Or", "Other"));
    called["display_names"] = json!({});
    put(&d.0.join("registry.json"), &called, 0o600);
    assert_eq!(derive(&c), derived);

    // An owner's earlier parts that agree say nothing; that differ are said
    // and never serve.
    let same = config(
        &d.0,
        &json!({"embodiment_label": {"being": "kit", "host": "itaca"}}),
    );
    assert_eq!(derive(&same).said, Vec::<String>::new());
    let other = config(
        &d.0,
        &json!({"embodiment_label": {"being": "kat", "host": "itaca"}}),
    );
    let derived = derive(&other);
    assert_eq!(derived.labels["h"].label, "kit.h@itaca");
    assert!(
        derived
            .said
            .iter()
            .any(|s| s.contains("kat.h@itaca") && s.contains("the registry's serves")),
        "{:?}",
        derived.said
    );
}

/// A being the registry does not name has no label, and that is said: a
/// name is never invented, nor taken from anywhere else.
#[test]
fn an_unnamed_being_has_no_label_and_it_is_said() {
    let d = dir("unnamed");
    bodies(&d.0);
    put(
        &d.0.join("registry.json"),
        &registry(&json!({OTHER: "other"})),
        0o600,
    );
    let c = config(
        &d.0,
        &json!({"embodiment_label": {"being": "kit", "host": "itaca"}}),
    );
    let derived = derive(&c);
    assert!(derived.labels.is_empty());
    assert!(
        derived
            .said
            .iter()
            .any(|s| s.contains("labels_being_name_missing")),
        "{:?}",
        derived.said
    );
    assert!(crate::body::base_context(&c).labels.is_empty());
    crate::body::check(&c).unwrap();

    // Nor without a registry, a binding, or with a body of another harness.
    let none = config(&d.0, &json!({"labels_registry": null}));
    assert!(derive(&none).labels.is_empty());
    assert!(derive(&none).said[0].contains("no labels_registry"));
    put(
        &d.0.join("registry.json"),
        &registry(&json!({BEING: "kit"})),
        0o600,
    );
    put(
        &d.0.join("h.json"),
        &servers("h", BEING, "g2:itaca:kit"),
        0o600,
    );
    let derived = derive(&config(&d.0, &json!({})));
    assert_eq!(derived.labels.keys().collect::<Vec<_>>(), ["g2"]);
    assert!(
        derived.said[0].contains("another harness"),
        "{:?}",
        derived.said
    );
    put(&d.0.join("h.json"), &json!({"servers": []}), 0o600);
    let derived = derive(&config(&d.0, &json!({})));
    assert!(
        derived.said[0].contains("no DMK binding"),
        "{:?}",
        derived.said
    );
}

/// The registry by daimon-matrix's rules; one that is not valid, or that
/// others may write, gives no label; overrides keyed by embodiment cannot
/// be matched to a binding, so none is derived while there are any.
#[test]
fn the_registry_is_validated_by_daimon_matrixs_rules() {
    assert_eq!(validate(&registry(&json!({BEING: "kit"}))), Ok(()));
    let invalid = Err("labels_registry_invalid".to_string());
    let mut extra = registry(&json!({}));
    extra["more"] = json!({});
    assert_eq!(validate(&extra), invalid);
    let mut schema = registry(&json!({}));
    schema["schema"] = json!("dm.labels.registry/v2");
    assert_eq!(validate(&schema), invalid);
    assert_eq!(
        validate(&json!({"schema": "dm.labels.registry/v1", "beings": {}})),
        invalid
    );
    for beings in [
        json!({"dm:being:v1:short": "kit"}),
        json!({BEING: "Kit"}),
        json!({BEING: "-kit"}),
        json!({BEING: "k".repeat(32)}),
        json!({BEING: 1}),
    ] {
        assert_eq!(validate(&registry(&beings)), invalid, "{beings}");
    }
    assert_eq!(
        validate(&registry(&json!({BEING: "kit", OTHER: "kit"}))),
        Err("labels_being_name_duplicated".into())
    );
    let called = |names: Value| {
        let mut r = registry(&json!({BEING: "kit", OTHER: "other"}));
        r["display_names"] = names;
        validate(&r)
    };
    for good in [
        "L",
        "C-137",
        "Ana María",
        "O'Hara",
        "美咲",
        "सीता",
        "กิตติ",
        &"ก".repeat(40),
    ] {
        assert_eq!(called(json!({BEING: good})), Ok(()), "{good}");
    }
    for bad in [
        "",
        " ",
        "a\nb",
        "L\n",
        "L\u{1b}",
        "a\u{2028}b",
        &"k".repeat(41),
    ] {
        assert_eq!(called(json!({BEING: bad})), invalid, "{bad:?}");
    }
    let nobody = "dm:being:v1:CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";
    for bad in [json!([]), json!({BEING: 1}), json!({nobody: "L"})] {
        assert_eq!(called(bad.clone()), invalid, "{bad}");
    }
    for taken in [json!({BEING: "Other"}), json!({BEING: "L", OTHER: "l"})] {
        let twice = Err("labels_display_name_duplicated".into());
        assert_eq!(called(taken.clone()), twice, "{taken}");
    }
    let with = |overrides: Value| json!({"schema": "dm.labels.registry/v1", "beings": {BEING: "kit"}, "overrides": overrides});
    assert_eq!(
        validate(&with(json!({"embodiment:e1": {"harness": "other-kind"}}))),
        Ok(())
    );
    for overrides in [
        json!({"e1": {"harness": "other-kind"}}),
        json!({"embodiment:e1": {}}),
        json!({"embodiment:e1": {"name": "x"}}),
        json!({"embodiment:e1": {"discriminator": "a"}}),
        json!({"embodiment:e1": {"host": "Host"}}),
    ] {
        assert_eq!(validate(&with(overrides.clone())), invalid, "{overrides}");
    }

    let d = dir("rules");
    bodies(&d.0);
    put(
        &d.0.join("registry.json"),
        &with(json!({"embodiment:e1": {"harness": "other-kind"}})),
        0o600,
    );
    let derived = derive(&config(&d.0, &json!({})));
    assert!(derived.labels.is_empty());
    assert!(derived.said[0].contains("labels_override_unresolved"));
    put(
        &d.0.join("registry.json"),
        &registry(&json!({BEING: "kit"})),
        0o666,
    );
    let derived = derive(&config(&d.0, &json!({})));
    assert!(derived.labels.is_empty());
    assert!(
        derived.said[0].contains("only its owner can write"),
        "{:?}",
        derived.said
    );
}
