//! The previous release's own core on the stores `tests/rollback.rs`
//! leaves with `ROLLBACK_SNAPSHOTS=DIR` (review r2 of #1838). Not a test of
//! this tree: `scripts/rollback_previous_release.sh REV` copies it into a
//! worktree of release REV and runs it there, against that release's core.
//!
//! Each `DIR/<name>.db` comes with `DIR/<name>.json`, what it must do:
//!
//! - `handover-running`: a renewal's handover turn was running when the
//!   core stopped, and the kit journaled its outcome. The previous release
//!   opens the session; its worker reports that outcome (recovered, then
//!   late). Nothing the handover wrote is delivered, and the conversation
//!   serves the next message.
//! - every other store (a step of a renewal, `NN-<step>.db`): the previous
//!   release opens it and admits the next message.
//! - `goal-wait`: a goal step waits (uncertain, a reconciliation, a quota
//!   reset) and a handover finished after it. The previous release resumes
//!   no goal step, but at the quota reset where there is one.

#![allow(missing_docs)]

mod common;

use std::path::Path;

use common::{Sim, caps, config};
use daimon_core::CoreConfig;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, IdentityCheck, RecoveredTurn,
};
use daimon_core::ids::{SessionId, TurnId};
use daimon_core::model::{ResultPart, TurnResult};
use serde_json::Value;

fn goal_config() -> CoreConfig {
    CoreConfig {
        automatic_limit: 3,
        human_goal_limit: 3,
        ..config()
    }
}

fn text(t: &str) -> TurnResult {
    TurnResult::Completed {
        parts: vec![ResultPart {
            text: t.into(),
            audience: None,
        }],
        files: Vec::new(),
    }
}

fn delivered(s: &Sim) -> String {
    serde_json::to_string(&s.obs().deliveries).unwrap()
}

fn open_with(s: &mut Sim, sid: &SessionId, recovered: Vec<RecoveredTurn>) {
    s.event(
        sid,
        AdapterEvent::Descriptor {
            descriptor: Descriptor {
                contract: CONTRACT_VERSION,
                harness: "alpha".into(),
                version: s.version.clone(),
                profile: "sim".into(),
                capabilities: caps(),
            },
        },
    );
    assert!(s.take_open(sid), "the session opens");
    s.event(
        sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered,
        },
    );
}

fn handover_running(path: &Path, case: &Value) {
    let sentinel = case["sentinel"].as_str().unwrap();
    let sid = SessionId::new(case["session"].as_str().unwrap());
    let turn = TurnId::new(case["turn"].as_str().unwrap());
    let mut s = Sim::reopen(path, config(), caps(), case["now"].as_u64().unwrap());
    let before = s.obs().deliveries.len();
    open_with(
        &mut s,
        &sid,
        vec![RecoveredTurn {
            turn: turn.clone(),
            attempts: Vec::new(),
            outcome: Some(text(sentinel)),
            stopped_early: None,
            given: None,
        }],
    );
    // The same outcome, as a late event of the worker.
    s.outcome(&sid, &turn, text(sentinel));
    s.advance(60_000);
    assert!(!delivered(&s).contains(sentinel), "the handover was delivered");
    assert!(
        s.obs().turns.iter().all(|t| t.id != turn),
        "the previous release took the handover as its turn"
    );
    // It serves on.
    s.say(case["conversation"].as_str().unwrap(), "after the rollback");
    s.serve(&sid, "served after the rollback");
    assert!(s.obs().deliveries.len() > before, "nothing served");
    assert!(!delivered(&s).contains(sentinel));
}

fn goal_wait(path: &Path, case: &Value) {
    let sentinel = case["sentinel"].as_str().unwrap();
    let sid = SessionId::new(case["session"].as_str().unwrap());
    let mut s = Sim::reopen(path, goal_config(), caps(), case["now"].as_u64().unwrap());
    s.boot(&sid);
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none(), "a goal step ran");
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "a goal step ran later");
    if let Some(reset) = case["reset"].as_u64() {
        let wait = reset.saturating_sub(s.now) + 1;
        s.advance(wait);
        assert!(s.take_prepare(&sid).is_some(), "not tried at the reset");
    }
    assert!(!delivered(&s).contains(sentinel), "the handover was delivered");
}

#[test]
fn the_previous_release_recovers_each_kept_store() {
    let Ok(dir) = std::env::var("ROLLBACK_SNAPSHOTS") else {
        return;
    };
    let mut stores: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .collect();
    stores.sort();
    assert!(!stores.is_empty(), "no kept stores in {dir}");
    let mut failed = Vec::new();
    for db in stores {
        let ok = std::panic::catch_unwind(|| one(&db)).is_ok();
        println!("{}: {}", db.display(), if ok { "ok" } else { "FAILED" });
        if !ok {
            failed.push(db);
        }
    }
    assert!(failed.is_empty(), "the previous release failed on {failed:?}");
}

fn one(db: &Path) {
    let work = tempfile::tempdir().unwrap();
    let path = work.path().join("core.db");
    std::fs::copy(db, &path).unwrap();
    let json = db.with_extension("json");
    if json.exists() {
        let case: Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
        match case["case"].as_str().unwrap() {
            "handover-running" => handover_running(&path, &case),
            "goal-wait" => goal_wait(&path, &case),
            other => panic!("unknown case {other}"),
        }
    } else {
        // Far enough in time for any stored timestamp.
        let mut s = Sim::reopen(&path, config(), caps(), 100_000_000);
        let o = s.say("c1", "admitted after the rollback");
        assert!(s.obs().originals.iter().any(|v| v.id == o));
    }
}
