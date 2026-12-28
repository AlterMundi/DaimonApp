//! When the next worker of a session says who has it. It ends nobody for what it
//! sees or does not see: there is no such answer.

use super::*;

const LONG: Duration = Duration::from_secs(600);

fn owner() -> Owner {
    let own = ProcessId::own().ok().flatten();
    Owner {
        process: own.unwrap_or_else(|| panic!("not here")),
        unwritten: false,
        expected: Instant::now(),
    }
}

fn look(follows: bool, unwritten: Option<bool>) -> Look {
    Look { follows, unwritten }
}

/// Looks twice a second for this long: after how much of it the owner is said
/// to keep the session.
fn said(owner: &mut Owner, look: &Look, time: Duration) -> Option<Duration> {
    let from = owner.expected;
    let mut at = from;
    while at < from + time {
        at += ASK;
        if owner.seen(look, at) {
            return Some(at - from);
        }
    }
    None
}

#[test]
fn one_that_said_it_has_no_core_is_said_and_not_ended() {
    // It answered once that it had nothing to lose, and then no more; or it
    // still answers; or it never did.
    for first in [None, Some(false)] {
        for then in [None, Some(false)] {
            let mut o = owner();
            assert!(!o.seen(&look(false, first), o.expected + ASK));
            let at = said(&mut o, &look(false, then), LONG);
            assert!(at.is_some_and(|at| at > KEPT && at <= KEPT + 2 * ASK));
        }
    }
    // At the turn that the core waits for it has all its time.
    let mut o = owner();
    assert_eq!(said(&mut o, &look(true, Some(false)), LONG), None);
    assert!(said(&mut o, &look(false, None), LONG).is_some());
}

#[test]
fn an_answer_it_could_not_write_is_known_until_it_says_otherwise() {
    let mut o = owner();
    o.seen(&look(false, Some(true)), o.expected + ASK);
    said(&mut o, &look(false, None), LONG);
    assert!(o.unwritten, "silence took it back");
    o.seen(&look(false, Some(false)), o.expected + LONG);
    assert!(!o.unwritten);
}
