//! When the next worker of a session ends the one that has it.

use super::*;

fn work(turn: &str) -> Work {
    Work::Turn(TurnId::new(turn))
}

fn owner() -> Owner {
    let own = ProcessId::own().ok().flatten();
    let own = own.unwrap_or_else(|| panic!("not here"));
    Owner::new(&own, Instant::now())
}

/// It said this of its core; it has `t1`, runs, and nobody waits for anything.
fn said(attached: bool) -> Look<'static> {
    Look {
        attached: Some(attached),
        unsaved: false,
        work: work("t1"),
        goes_on: true,
        awaited: None,
        interrupted: false,
        same_session: true,
    }
}

fn silent() -> Look<'static> {
    Look {
        attached: None,
        ..said(true)
    }
}

const LONG: Duration = Duration::from_secs(600);

/// Looks twice a second for this long: after how much of it the owner is
/// ended, and whether it was said that it keeps the session.
fn after(owner: &mut Owner, look: &Look<'_>, time: Duration) -> (Option<Duration>, bool) {
    let from = owner.looked;
    let mut keeps = false;
    let mut at = from;
    while at < from + time {
        at += ASK;
        match owner.seen(look, at) {
            Then::End => return (Some(at - from), keeps),
            Then::Keeps => keeps = true,
            Then::Wait => {}
        }
    }
    (None, keeps)
}

fn ended((at, _): (Option<Duration>, bool), limit: Duration) -> bool {
    at.is_some_and(|at| at > limit && at <= limit + 3 * ASK)
}

#[test]
fn silence_ends_nobody_and_is_said() {
    // Whether it ever answered or not, and stopped or not.
    for goes_on in [true, false] {
        for first in [None, Some(said(true))] {
            let mut o = owner();
            if let Some(first) = first {
                assert_eq!(after(&mut o, &first, KEPT / 2), (None, false));
            }
            let quiet = Look {
                goes_on,
                ..silent()
            };
            assert_eq!(after(&mut o, &quiet, LONG), (None, true));
        }
    }
    // One that answers and has a core keeps it too, and says nothing for that
    // of when the other session ends.
    assert_eq!(after(&mut owner(), &said(true), LONG), (None, true));
    // An answer that does not say whether it has a core is no such word.
    let unclear = Look {
        attached: None,
        ..said(false)
    };
    assert_eq!(after(&mut owner(), &unclear, LONG), (None, true));
}

#[test]
fn one_that_said_it_has_no_core_has_its_time_to_leave() {
    let time = STOP_WAIT + LEAVE;
    assert!(ended(after(&mut owner(), &said(false), LONG), time));
    // It said so and answers no more: its word stands, for the turn it had.
    let mut o = owner();
    after(&mut o, &said(false), ASK);
    assert!(ended(after(&mut o, &silent(), LONG), time));
    for other in [work("t2"), Work::None, Work::Unknown] {
        let mut o = owner();
        after(&mut o, &said(false), ASK);
        let other = Look {
            work: other,
            ..silent()
        };
        assert_eq!(after(&mut o, &other, LONG), (None, true));
    }
    // Stopped, it cannot leave; it goes on, and has all its time again.
    let mut o = owner();
    after(&mut o, &said(false), time / 2);
    let stopped = Look {
        goes_on: false,
        ..silent()
    };
    assert_eq!(after(&mut o, &stopped, LONG), (None, true));
    assert!(ended(after(&mut o, &silent(), LONG), time));
    // A later word that it has a core takes the first one back.
    let mut o = owner();
    after(&mut o, &said(false), time / 2);
    after(&mut o, &said(true), ASK);
    assert_eq!(after(&mut o, &silent(), LONG).0, None);
    // An answer that it could not write is not lost by force; it is said. Nor
    // is it known here whether somebody waits for a turn of another session.
    for look in [
        Look {
            unsaved: true,
            ..said(false)
        },
        Look {
            same_session: false,
            ..said(false)
        },
    ] {
        assert_eq!(after(&mut owner(), &look, LONG), (None, true));
    }
    // At rest it leaves by itself, unless something is not written.
    let rest = |unsaved| Look {
        unsaved,
        work: Work::None,
        ..said(false)
    };
    assert_eq!(after(&mut owner(), &rest(false), LONG), (None, false));
    assert_eq!(after(&mut owner(), &rest(true), LONG), (None, true));
    // The core waits for its turn.
    let turn = TurnId::new("t1");
    let awaited = Look {
        awaited: Some(&turn),
        ..said(false)
    };
    assert_eq!(after(&mut owner(), &awaited, LONG), (None, false));
}

#[test]
fn only_the_time_between_two_looks_counts() {
    let mut o = owner();
    after(&mut o, &said(false), STOP_WAIT);
    // Whoever looks was stopped.
    let from = o.looked + LONG;
    assert_eq!(o.seen(&silent(), from), Then::Wait);
    assert!(ended(after(&mut o, &silent(), LONG), LEAVE));
    // What could not be read cuts it, and what it said stands.
    let mut o = owner();
    after(&mut o, &said(false), STOP_WAIT);
    let unread = Look {
        work: Work::Unknown,
        ..said(false)
    };
    assert_eq!(after(&mut o, &unread, LONG), (None, true));
    assert!(ended(after(&mut o, &silent(), LONG), STOP_WAIT + LEAVE));
}

#[test]
fn an_interrupt_alone_ends_nobody() {
    let turn = TurnId::new("t1");
    let stop = Look {
        interrupted: true,
        awaited: Some(&turn),
        ..silent()
    };
    assert_eq!(after(&mut owner(), &stop, LONG), (None, true));
}
