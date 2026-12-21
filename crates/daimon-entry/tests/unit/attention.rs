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

/// #1823 P5: the liveness bounds are settings of the entry's attention,
/// each at least the read interval.
#[test]
fn the_liveness_bounds_are_settings_at_least_the_interval() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let mut v = base(dir.path());
    v["interval_ms"] = json!(1_000);
    v["offer_within_ms"] = json!(5_000);
    v["source_failing_after_ms"] = json!(2_000);
    let c = parse(&v).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((c.offer_bound(), c.failing_bound()), (5_000, 2_000));
    for key in ["offer_within_ms", "source_failing_after_ms"] {
        let mut short = v.clone();
        short[key] = json!(999);
        assert!(parse(&short).is_err(), "{key} under the interval accepted");
    }
    let c = parse(&base(dir.path())).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        (c.offer_bound(), c.failing_bound()),
        (3_600_000, daimon_attention::health::FAILING_AFTER_MS)
    );
}
