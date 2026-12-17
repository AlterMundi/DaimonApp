//! #1637: a turn whose outcome never reached the core is recovered with the
//! harness's early stop, also from a journal read back from disk.

use daimon_adapter_kit::journal::{JTurn, Journal};
use daimon_core::ids::TurnId;
use daimon_core::model::{EarlyStop, TurnResult};

#[test]
fn recovered_evidence_keeps_the_early_stop() {
    let stop = EarlyStop {
        reason: "refusal".into(),
        can_continue: false,
        ..EarlyStop::default()
    };
    let turn = JTurn {
        given: true,
        turn: TurnId::new("t1"),
        native: None,
        attempts: Vec::new(),
        outcome: Some(TurnResult::Completed { parts: Vec::new() }),
        unreported: true,
        stopped_early: Some(stop.clone()),
    };
    let read: JTurn = serde_json::from_value(serde_json::to_value(&turn).unwrap()).unwrap();
    assert_eq!(Journal::evidence(&read).stopped_early, Some(stop));
}
