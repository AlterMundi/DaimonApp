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

/// Review #1857 §4, §5: every commit checks the active receipt (the entry
/// asks the module to), and the exact instruction bytes are kept in the
/// content store under their pinned digest, attached to each batch.
#[test]
fn the_entry_requires_the_receipt_and_keeps_the_instructions_themselves() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let file = dir.path().join("s.md");
    std::fs::write(&file, "look at the incidents").unwrap_or_else(|e| panic!("{e}"));
    let mut v = base(dir.path());
    v["sources"][0]["instructions_file"] = json!(file);
    let a: EntryAttention = serde_json::from_value(v).unwrap_or_else(|e| panic!("{e}"));
    let c = a.module("100:8").unwrap_or_else(|e| panic!("{e}"));
    assert!(c.transfer_required);
    assert_eq!(c.sources[0].instructions_bytes, Some(21));
    let store = dir.path().join("attachments");
    a.instructions(&c, &store).unwrap_or_else(|e| panic!("{e}"));
    let version = c.sources[0]
        .instructions_version
        .clone()
        .unwrap_or_default();
    let kept = std::fs::read(store.join(version.trim_start_matches("sha256:")))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(kept, b"look at the incidents");
    // A file changed since the configuration was read refuses.
    std::fs::write(&file, "something else").unwrap_or_else(|e| panic!("{e}"));
    assert!(a.instructions(&c, &store).is_err());
}

/// Review #1857 §4: one writer of attention's record at a time; the right
/// is held across threads and released when its guard is dropped.
#[test]
fn the_exclusive_right_serializes_its_holders() {
    let x = Exclusive::default();
    let held = x.take().unwrap_or_else(|| panic!("taken"));
    let shared = Exclusive(x.0.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _second = shared.take();
        let _ = tx.send(());
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "a second holder while the first holds it"
    );
    drop(held);
    assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok());
    let _ = waiter.join();
}

/// One answering owner per feed (#1823 P4, design §9.4 point 7): a second
/// holder of the same (being, embodiment, channel) is refused across
/// handles; another channel is another feed; the lock ends with its holder.
#[test]
fn one_answering_owner_per_feed() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let store = dir.path().join("flag.sqlite");
    std::fs::write(&store, b"").unwrap_or_else(|e| panic!("{e}"));
    let feed = ("dm:being:v1:me", "embodiment:me", "tribe");
    let held = answering_lock(&store, feed).unwrap_or_else(|e| panic!("{e}"));
    let refused = answering_lock(&store, feed).err().unwrap_or_default();
    assert!(refused.contains("another process answers"), "{refused}");
    let other = answering_lock(&store, ("dm:being:v1:me", "embodiment:me", "general"));
    assert!(other.is_ok());
    drop(held);
    assert!(answering_lock(&store, feed).is_ok());
}

#[test]
fn an_inbox_source_is_validated_at_load() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let mut v = base(dir.path());
    v["sources"] = json!([{"id": "tribe", "kind": "matrix_inbox",
        "command": ["/usr/bin/matrix_operator", "--binding", "/b"],
        "owner": {"being_ref": "dm:being:v1:me", "embodiment_id": "embodiment:me"},
        "channel_id": "tribe", "every_crossing": true}]);
    assert!(parse(&v).is_ok(), "{:?}", parse(&v));
    v["sources"][0]["command"] = json!(["relative/operator"]);
    assert!(parse(&v).is_err());
    v["sources"][0]["command"] = json!(["/usr/bin/x"]);
    v["sources"][0]["exclude"] = json!(["not-a-uuid"]);
    assert!(parse(&v).is_err());
}
