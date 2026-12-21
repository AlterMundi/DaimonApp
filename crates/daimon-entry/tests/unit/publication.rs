use super::*;
use std::os::unix::fs::PermissionsExt as _;

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

fn publisher(dir: &Path) -> Publisher {
    let key = dir.join("publication.key");
    ok(std::fs::write(&key, [b'p'; 32]));
    ok(std::fs::set_permissions(
        &key,
        std::fs::Permissions::from_mode(0o600),
    ));
    let cfg = PublicationConfig {
        surface_ref: "fixture:general-conversation".into(),
        audience: vec!["human:local:00000000-0000-4000-8000-000000000100".into()],
        signing_key_file: key,
    };
    ok(Publisher::open(cfg, dir, "100", "-1001:8"))
}

fn request(index: u32, text: &str) -> String {
    // One native obligation per text: each is a part 0 of 1 of its own.
    let binding = format!("{:0>64}", format!("{:x}", text.len() * 16 + index as usize));
    let id = uuid_v5(&format!("dm:visibility:{binding}:4102444800000:{index}"));
    json!({"schema": "dm.visibility.publication/v1", "publication_id": id,
        "binding_sha256": binding, "not_after_ms": 4_102_444_800_000_i64,
        "surface_ref": "fixture:general-conversation",
        "audience": ["human:local:00000000-0000-4000-8000-000000000100"],
        "part_index": index, "part_count": 1, "text": text})
    .to_string()
}

/// The publication id the Matrix body derives (`UUIDv5` in the URL namespace).
fn uuid_v5(name: &str) -> String {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, name.as_bytes()).to_string()
}

const RUNNING: (Option<String>, Option<&'static str>) = (None, None);

#[test]
fn a_part_is_committed_signed_repeated_confirmed_and_listed() {
    let dir = ok(tempfile::tempdir());
    let p = publisher(dir.path());
    let state = (Some("s-e0000000001".to_string()), None);
    assert_eq!(
        ok(p.answer("status", &state))["kind"],
        "conversation-journal/v1"
    );
    let raw = request(0, "An exchange, attributed");
    let receipt = ok(p.answer(&format!("commit {raw}"), &state));
    assert_eq!(
        (receipt["durable"].as_bool(), receipt["sequence"].as_i64()),
        (Some(true), Some(1))
    );
    assert!(receipt["signature"].is_string());
    assert_eq!(ok(p.answer(&format!("commit {raw}"), &state)), receipt);
    let id = receipt["publication_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert_eq!(ok(p.answer(&format!("inspect {id}"), &state)), receipt);
    let sha = receipt["request_sha256"].as_str().unwrap_or_default();
    let acked = ok(p.answer(&format!("confirm {id} {sha}"), &state));
    assert_eq!(acked["publication_acknowledged"], true);
    let page = ok(p.answer("list 0", &state));
    assert_eq!(page["items"][0]["preview"], "An exchange, attributed");
    assert_eq!(page["items"][0]["current"], true);
    // Another core session: the record is no longer current, and a repeat
    // of the same request is refused (it belongs to the earlier binding).
    let renewed = (Some("s-e0000000009".to_string()), None);
    assert_eq!(
        ok(p.answer("list 0", &renewed))["items"][0]["current"],
        false
    );
    assert!(p.answer(&format!("commit {raw}"), &renewed).is_err());
    assert_eq!(ok(p.answer("retire", &state))["pending"], "preserved");
}

#[test]
fn a_stop_or_a_handover_pauses_new_publications_not_repeats() {
    let dir = ok(tempfile::tempdir());
    let p = publisher(dir.path());
    let raw = request(0, "Before the Stop");
    let receipt = ok(p.answer(&format!("commit {raw}"), &RUNNING));
    let stopped = (None, Some("the human stopped it"));
    assert_eq!(ok(p.answer(&format!("commit {raw}"), &stopped)), receipt);
    let fresh = request(0, "After the Stop, a new one");
    let refused = p.answer(&format!("commit {fresh}"), &stopped);
    assert!(refused.is_err_and(|e| e.to_string().contains("paused")));
    assert!(p.answer("publish everything", &RUNNING).is_err());
}

#[test]
fn the_journal_survives_a_restart_and_both_settings_go_together() {
    let dir = ok(tempfile::tempdir());
    let raw = request(0, "Kept across a restart");
    let receipt = ok(publisher(dir.path()).answer(&format!("commit {raw}"), &RUNNING));
    let again = publisher(dir.path());
    let id = receipt["publication_id"].as_str().unwrap_or_default();
    assert_eq!(
        ok(again.answer(&format!("inspect {id}"), &RUNNING)),
        receipt
    );
    let cfg = again.cfg.clone();
    assert!(configured(Some(&cfg), None).is_err());
    assert!(configured(None, Some(&PathBuf::from("/tmp/x.sock"))).is_err());
    assert!(ok(configured(None, None)).is_none());
}
