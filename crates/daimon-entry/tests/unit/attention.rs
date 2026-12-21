use super::*;

fn parse(v: &Value) -> Result<AttentionConfig, String> {
    let a: EntryAttention = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
    a.module("100:8")
}

fn base(dir: &Path) -> Value {
    json!({
        "authority": {"by": "N", "original_ref": "o-1", "note": "standing"},
        "transfer": {"generation": 1, "binding": "b"},
        "sources": [{"id": "s", "kind": "report_file", "path": dir.join("r.json"),
                     "pointers": ["/incidents"], "projection": "incident_set"}]
    })
}

#[test]
fn the_entry_configuration_carries_authority_and_pins_instructions() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let file = dir.path().join("s.md");
    std::fs::write(&file, "look at the incidents").unwrap_or_else(|e| panic!("{e}"));
    let mut v = base(dir.path());
    v["sources"][0]["instructions_file"] = json!(file);
    let c = parse(&v).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(c.conversation, "100:8");
    assert_eq!(c.provenance.as_deref(), Some("N (original o-1) — standing"));
    let version = c.sources[0]
        .instructions_version
        .clone()
        .unwrap_or_default();
    assert_eq!(
        version,
        daimon_attention::config::instructions_version(b"look at the incidents")
    );
}

#[test]
fn what_the_entry_cannot_honour_refuses_the_start() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let ok = base(dir.path());
    assert!(parse(&ok).is_ok());
    for (pointer, value) in [
        ("/answer", json!("telegram")),
        ("/authority/by", json!("")),
        ("/transfer/generation", json!(0)),
        ("/transfer/producer", json!("new")),
        ("/sources/0/instructions_file", json!("relative.md")),
    ] {
        let mut v = ok.clone();
        let (parent, key) = pointer.rsplit_once('/').unwrap_or_default();
        let target = if parent.is_empty() {
            &mut v
        } else {
            v.pointer_mut(parent).unwrap_or_else(|| panic!("{parent}"))
        };
        target[key] = value;
        assert!(parse(&v).is_err(), "{pointer} accepted");
    }
    let mut typo = ok;
    typo["interval"] = json!(5);
    assert!(parse(&typo).is_err(), "an unknown setting accepted");
}
