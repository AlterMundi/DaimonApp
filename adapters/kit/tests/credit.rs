//! Crediting recovered attempts from the native history (review M3 r2,
//! point 3): positions, unknown positions and identical texts.

use daimon_adapter_kit::driver::credit;
use daimon_adapter_kit::journal::JAttempt;
use daimon_adapter_kit::render;
use daimon_core::contract::SteerAck;
use daimon_core::ids::AttemptId;

fn steer(id: &str, text: &str, anchor: Option<u64>, ack: Option<SteerAck>) -> JAttempt {
    JAttempt {
        attempt: AttemptId::new(id),
        text: text.into(),
        steer: true,
        ack,
        anchor,
    }
}

fn run(history: &[(u64, &str)], attempts: &mut [JAttempt], others: &[JAttempt]) {
    let history: Vec<(u64, String)> = history
        .iter()
        .map(|(p, t)| (*p, (*t).to_string()))
        .collect();
    let claims: Vec<_> = attempts
        .iter()
        .chain(others)
        .filter(|a| a.steer && a.ack != Some(SteerAck::Declined))
        .map(|a| (render::norm(&a.text), a.anchor, a.attempt.clone()))
        .collect();
    let mut used = vec![false; history.len()];
    credit(&history, &mut used, &claims, attempts);
}

#[test]
fn its_own_entry_after_an_older_duplicate_is_credited() {
    let mut a = [steer("a2", "seguí", Some(5), None)];
    run(
        &[(1, "seguí"), (6, "seguí")],
        &mut a,
        &[steer("a1", "seguí", Some(0), Some(SteerAck::Incorporated))],
    );
    assert_eq!(a[0].ack, Some(SteerAck::Incorporated));
}

#[test]
fn an_unknown_position_never_takes_an_older_duplicate() {
    // The history was unreadable when it was sent; it is readable now.
    let mut a = [steer("a2", "seguí", None, None)];
    run(&[(1, "seguí")], &mut a, &[]);
    assert_eq!(a[0].ack, None);
}

#[test]
fn two_identical_attempts_and_one_entry_stay_unconfirmed() {
    let mut a = [
        steer("a1", "seguí", Some(3), None),
        steer("a2", "seguí", Some(3), None),
    ];
    run(&[(4, "seguí")], &mut a, &[]);
    assert_eq!(a[0].ack, None);
    assert_eq!(a[1].ack, None);
}

#[test]
fn a_confirmed_identical_attempt_keeps_its_entry() {
    // a1 was confirmed live and its entry landed after a2 was sent.
    let mut a = [steer("a2", "seguí", Some(3), None)];
    run(
        &[(4, "seguí")],
        &mut a,
        &[steer("a1", "seguí", Some(2), Some(SteerAck::Incorporated))],
    );
    assert_eq!(a[0].ack, None);
}

#[test]
fn two_identical_attempts_with_two_entries_are_both_credited() {
    let mut a = [
        steer("a1", "seguí", Some(3), None),
        steer("a2", "seguí", Some(3), None),
    ];
    run(&[(4, "seguí"), (5, "seguí")], &mut a, &[]);
    assert_eq!(a[0].ack, Some(SteerAck::Incorporated));
    assert_eq!(a[1].ack, Some(SteerAck::Incorporated));
}
