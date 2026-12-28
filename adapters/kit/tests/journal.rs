//! What an earlier version wrote in a journal is still read.

use daimon_adapter_kit::journal::{JAttempt, JTurn, Journal};
use daimon_core::contract::SteerAck;
use daimon_core::ids::{AttemptId, TurnId};

#[test]
fn a_journal_of_an_earlier_version_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = Journal::path(dir.path(), "n1");
    let old = r#"{"native": "n1", "workspace": "/w", "seed_pending": null, "identity_sent": false,
        "transcript": null, "continuations": 3, "faults": [], "busy": "t1", "turns": [
        {"turn": "t1", "native": "x", "attempts": [], "outcome": null, "unreported": false}]}"#;
    std::fs::write(&path, old).unwrap();
    let journal = Journal::load(&path).unwrap().expect("read");
    assert!(journal.turns[0].given, "it may have been given");
    journal.save(&path).unwrap();
    let again = Journal::load(&path).unwrap().expect("read");
    assert_eq!(again.turns.len(), 1);
}

#[test]
fn a_journal_that_cannot_be_read_is_not_a_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = Journal::path(dir.path(), "n1");
    assert!(Journal::load(&path).unwrap().is_none());
    for damaged in ["", "{\"native\": \"n1\", \"turns\": [", "{}", "\0\0\0\0"] {
        std::fs::write(&path, damaged).unwrap();
        assert!(Journal::load(&path).is_err(), "{damaged:?} is no journal");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
    }
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(Journal::load(&path).is_err());
}

#[test]
fn the_turn_that_shows_that_the_session_was_used_is_kept() {
    let turn = |n: u32, ack| JTurn {
        turn: TurnId::new(format!("t{n}")),
        attempts: vec![JAttempt {
            attempt: AttemptId::new(format!("a{n}")),
            text: "Hello".into(),
            steer: false,
            ack,
        }],
        outcome: None,
        given: true,
        unreported: false,
        stopped_early: None,
    };
    let mut journal = Journal::default();
    journal.push(turn(0, None));
    journal.push(turn(1, Some(SteerAck::Incorporated)));
    (2..100).for_each(|n| journal.push(turn(n, None)));
    let of = |journal: &Journal| {
        journal
            .turns
            .iter()
            .map(|t| t.turn.0.clone())
            .collect::<Vec<_>>()
    };
    assert!(journal.taken());
    assert_eq!(
        (
            of(&journal).len(),
            of(&journal)[0].as_str(),
            of(&journal)[1].as_str()
        ),
        (64, "t1", "t37")
    );
    journal.push(turn(100, Some(SteerAck::Incorporated)));
    journal.push(turn(101, None));
    assert_eq!((of(&journal).len(), of(&journal)[0].as_str()), (64, "t38"));
}

/// The refusals just before a turn, and no older ones.
#[test]
fn the_refusals_before_a_turn_are_counted() {
    use daimon_core::model::{RefusalReason, TurnResult};
    let refused = |reason| {
        Some(TurnResult::RefusedBeforeWork {
            reason,
            reset: None,
        })
    };
    let now = TurnId::new("now");
    let count = |turns: &[(Option<TurnResult>, bool)]| {
        let mut journal = Journal::default();
        let own = (None, true);
        for (n, (outcome, given)) in turns.iter().chain([&own]).enumerate() {
            let turn = if n == turns.len() {
                now.clone()
            } else {
                TurnId::new(format!("t{n}"))
            };
            journal.push(JTurn {
                turn,
                attempts: Vec::new(),
                outcome: outcome.clone(),
                given: *given,
                unreported: false,
                stopped_early: None,
            });
        }
        journal.refused_before(&now)
    };
    let quota = || (refused(RefusalReason::Quota), true);
    let busy = || (refused(RefusalReason::Busy), true);
    let done = || (Some(TurnResult::completed(Vec::new())), true);
    assert_eq!(count(&[]), 0);
    assert_eq!(count(&[done()]), 0);
    assert_eq!(count(&[done(), quota(), busy()]), 2);
    assert_eq!(count(&[quota(), done()]), 0);
    // Never given, or refused by nobody of the provider's.
    assert_eq!(count(&[(refused(RefusalReason::Quota), false)]), 0);
    assert_eq!(count(&[(refused(RefusalReason::Unavailable), true)]), 0);
    assert_eq!(count(&[quota(), (Some(TurnResult::Uncertain), true)]), 0);
}
