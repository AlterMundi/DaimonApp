//! Obligation transfer (#1823 P3, design §9.4): an inventory imported into
//! the module record offline, verified, and exported back; bound to the
//! conversation, the held producer, its generation, binding and the owner
//! revision.

#![allow(missing_docs)]

#[path = "../../../crates/daimon-core/tests/common/mod.rs"]
mod common;

use common::{Sim, c};
use daimon_attention::config::{BacklogLimits, BatchLimits, Projection};
use daimon_attention::driver::{self, MODULE};
use daimon_attention::state::Body;
use daimon_attention::transfer::{self, Binding};
use daimon_attention::{AttentionConfig, SourceConfig, SourceKind};
use serde_json::json;

fn setup() -> (Sim, tempfile::TempDir, AttentionConfig) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Sim::new();
    s.conversation("t", "alpha");
    let config = AttentionConfig {
        conversation: "t".into(),
        interval_ms: 1_000,
        stuck_after_ms: 60_000,
        max_wakes_per_hour: 12,
        batch: BatchLimits::default(),
        backlog: BacklogLimits::default(),
        provenance: Some("the test (original o1)".into()),
        sources: vec![SourceConfig {
            id: "incidents".into(),
            kind: SourceKind::ReportFile {
                path: dir.path().join("r.json"),
                pointers: vec!["/incidents".into()],
                projection: Projection::IncidentSet,
            },
            min_severity: None,
            remind_after_ms: None,
            every_crossing: false,
            instructions_version: None,
        }],
    };
    config.validate().unwrap();
    (s, dir, config)
}

fn binding(rev: u64) -> Binding {
    Binding {
        producer: "old".into(),
        generation: 1,
        binding: "b".into(),
        owner_revision: rev,
    }
}

fn inventory() -> Vec<u8> {
    json!({"schema": transfer::SCHEMA, "conversation": "t", "producer": "old", "generation": 1,
        "binding": "b", "next_seq": 50,
        "sources": {"incidents": {"items": [
            {"scope": "/incidents#-#p", "id": "x", "open": true, "severity": "warning", "episode": 1, "transition": 1}]}},
        "unreconciled": [{"batch": "old1", "dedup": "heartbeat:old1", "members": ["k1"], "phase": "uncertain"}]})
    .to_string()
    .into_bytes()
}

fn report(dir: &tempfile::TempDir, sev: &str) {
    std::fs::write(
        dir.path().join("r.json"),
        json!({"incidents": [{"producer_id": "p", "incident_id": "x", "severity": sev, "processing_state": "open"}]})
            .to_string(),
    )
    .unwrap();
}

fn body(s: &Sim) -> Body {
    serde_json::from_value(s.core.module_record(&c("t"), MODULE).unwrap().body).unwrap()
}

#[test]
fn an_imported_baseline_is_not_offered_again_and_a_change_is() {
    let (mut s, dir, config) = setup();
    let t = s.t();
    let inv = inventory();
    let receipt = transfer::import(&mut s.core, t, &config, &inv, &binding(3)).unwrap();
    assert!(receipt.verified_at.is_none());
    let t = s.t();
    let v = transfer::verify(&mut s.core, t, &config, &inv, &binding(3)).unwrap();
    assert!(v.clean, "{v:?}");
    assert!(
        transfer::receipt(&s.core, &config)
            .unwrap()
            .verified_at
            .is_some()
    );
    report(&dir, "warning");
    let obs: Vec<_> = driver::sources(&config)
        .iter_mut()
        .map(|r| r.poll(s.now))
        .collect();
    let snap = driver::snapshot(&s.core, &config, 3).unwrap();
    let t = s.t();
    let stepped = driver::step(&mut s.core, t, &config, snap, &obs, None).unwrap();
    assert!(
        stepped.admitted.is_none(),
        "the reviewed baseline was offered again"
    );
    report(&dir, "critical");
    let obs: Vec<_> = driver::sources(&config)
        .iter_mut()
        .map(|r| r.poll(s.now))
        .collect();
    let snap = driver::snapshot(&s.core, &config, 3).unwrap();
    let t = s.t();
    let stepped = driver::step(&mut s.core, t, &config, snap, &obs, None).unwrap();
    stepped.admitted.expect("the change");
    let b = body(&s);
    let key = &b.pending.as_ref().unwrap().members[0].key;
    assert!(key.contains(":n51:"), "the sequence continues: {key}");
    assert_eq!(b.unreconciled.len(), 1, "the unknown outcome is carried");
}

#[test]
fn an_import_is_bound_to_its_conversation_producer_generation_and_binding() {
    let (mut s, _dir, config) = setup();
    let inv = inventory();
    for wrong in [
        Binding {
            generation: 2,
            ..binding(3)
        },
        Binding {
            binding: "other".into(),
            ..binding(3)
        },
        Binding {
            producer: "new".into(),
            ..binding(3)
        },
    ] {
        let t = s.t();
        assert!(transfer::import(&mut s.core, t, &config, &inv, &wrong).is_err());
    }
    let t = s.t();
    transfer::import(&mut s.core, t, &config, &inv, &binding(3)).unwrap();
    // Verified only at the owner revision it was imported under, and only
    // for the same document.
    let t = s.t();
    assert!(
        !transfer::verify(&mut s.core, t, &config, &inv, &binding(4))
            .unwrap()
            .clean
    );
    let mut other: serde_json::Value = serde_json::from_slice(&inv).unwrap();
    other["next_seq"] = json!(51);
    let other = other.to_string().into_bytes();
    let t = s.t();
    assert!(
        !transfer::verify(&mut s.core, t, &config, &other, &binding(3))
            .unwrap()
            .clean
    );
    assert!(
        transfer::receipt(&s.core, &config)
            .unwrap()
            .verified_at
            .is_none()
    );
}

#[test]
fn export_carries_what_a_reverse_transfer_needs() {
    let (mut s, _dir, config) = setup();
    let inv = inventory();
    let t = s.t();
    transfer::import(&mut s.core, t, &config, &inv, &binding(3)).unwrap();
    let out = transfer::export(&s.core, &config, "new", 7, "b").unwrap();
    assert_eq!((out.producer.as_str(), out.generation), ("new", 7));
    assert_eq!(out.next_seq, 50);
    assert_eq!(out.unreconciled.len(), 1);
    assert!(
        out.sources["incidents"]
            .items
            .iter()
            .any(|i| i.id == "x" && i.open)
    );
}

#[test]
fn giving_back_needs_a_pause_and_clears_the_verification() {
    let (mut s, _dir, config) = setup();
    let inv = inventory();
    let t = s.t();
    transfer::import(&mut s.core, t, &config, &inv, &binding(3)).unwrap();
    let t = s.t();
    transfer::verify(&mut s.core, t, &config, &inv, &binding(3)).unwrap();
    let t = s.t();
    assert!(
        transfer::give_back(&mut s.core, t, &config, 3, 0).is_err(),
        "not paused"
    );
    let t = s.t();
    let g = driver::control(&mut s.core, t, &config, 3, true, None).unwrap();
    let t = s.t();
    transfer::give_back(&mut s.core, t, &config, 3, g).unwrap();
    assert!(
        transfer::receipt(&s.core, &config)
            .unwrap()
            .verified_at
            .is_none()
    );
}
