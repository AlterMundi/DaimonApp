//! The alert loop alone: nothing here starts `goal_recovery::run`, so what
//! arrives does not need the old engine's recovery to exist.
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const HUMAN: i64 = 100;
const ENTRY: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 1,
};

/// The Alerts service's side of the adapter: keeps what it is given and
/// accepts it, as the maintained adapter reports it.
const ADAPTER: &str = r#"
import json, sys
p = json.load(sys.stdin)
open(sys.argv[1], "a").write(json.dumps(p) + "\n")
print(json.dumps({"schema": "daimon-alerts/v1", **{k: p[k] for k in ("producer_id", "incident_id", "revision")}}))
"#;

/// An identity that cannot be read, a mail nobody took and a Heartbeat whose
/// contract ran out: each reaches the Alerts service, once, and the identity's
/// ends when its file is right again.
#[tokio::test]
async fn identity_mailbox_and_heartbeat_alerts_arrive_without_goal_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let (report, took) = (dir.path().join("report.json"), dir.path().join("took"));
    std::fs::write(&report, br#"{"offers":[]}"#).unwrap();
    let identity = dir.path().join("identity.md");
    let write_identity = |text: &str| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&identity, text).unwrap();
        std::fs::set_permissions(&identity, std::fs::Permissions::from_mode(0o600)).unwrap();
    };
    write_identity("");
    let (mut app, db) = super::tests::sample_app();
    let config = &mut Arc::get_mut(&mut app.shared).unwrap().config;
    config.goal_recovery.enabled = false;
    config.interaction = Some(
        serde_json::from_value(json!({"human_id": HUMAN, "chat_id": ENTRY.chat_id,
            "topic_id": ENTRY.thread_id, "matrix_inbox_channel": "tribe"}))
        .unwrap(),
    );
    config.identity_prompt = Some(
        serde_json::from_value(json!({"being_ref": "dm:being:v1:fixture", "file": identity}))
            .unwrap(),
    );
    config.alerts = serde_json::from_value(json!({"interval_seconds": 5, "service": {
        "command": ["python3", "-c", ADAPTER, took], "human_id": HUMAN, "producer_id": "gateway",
        "receiving_scope": "fictional-human", "resource_ref": "fictional-gateway"}}))
    .unwrap();
    let store = &app.shared.store;
    let session = store
        .ensure_session(ENTRY, HUMAN, &app.shared.session_defaults)
        .unwrap()
        .id;
    store
        .set_session_codex_thread(ENTRY, "native-entry")
        .unwrap();
    store.configure_test_report_heartbeat(HUMAN, ENTRY, &report);
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    let ran_out = sql
        .execute(
            "UPDATE bot_state SET value=json_set(value,'$.contract.expires_at_unix_ms',1) WHERE key=?1",
            [format!("heartbeat_producer:{HUMAN}:{session}")],
        )
        .unwrap();
    assert_eq!(ran_out, 1);
    sql.execute(
        "INSERT INTO distribution_jobs(id,sender,message_id,message_hash,effect,destination,human_id,created_at,created_ms)
         VALUES('mail','peer','m','h','e',?1,?2,'2026-01-01T00:00:00Z',1)",
        rusqlite::params![session, HUMAN],
    )
    .unwrap();

    let running = tokio::spawn(alert_loop::run(app.clone()));
    let arrived = || -> Vec<Value> {
        let lines = std::fs::read_to_string(&took).unwrap_or_default();
        lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let phases = |state: &str| -> BTreeSet<String> {
        arrived()
            .iter()
            .filter(|p| p["processing_state"] == state)
            .map(|p| p["phase"].as_str().unwrap().to_owned())
            .collect()
    };
    let until = async |done: &dyn Fn() -> bool| {
        for _ in 0..300 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("Not in 30 seconds; arrived: {:?}", arrived());
    };
    until(&|| phases("open").len() >= 3).await;
    assert_eq!(
        phases("open"),
        BTreeSet::from(
            [
                "heartbeat_reports",
                "mailbox_distribution",
                "standing_identity"
            ]
            .map(String::from)
        )
    );
    write_identity("A daimon is a being.\n");
    until(&|| phases("resolved").contains("standing_identity")).await;
    let arrived = arrived();
    let once: BTreeSet<_> = arrived
        .iter()
        .map(|p| (p["incident_id"].to_string(), p["revision"].as_i64()))
        .collect();
    assert_eq!(once.len(), arrived.len(), "{arrived:?}");
    app.shared.shutdown.cancel();
    running.await.unwrap();
}
