//! A pool of accounts' brake (#1911, cases 2, 7 and 10 in the core): while
//! so many of the pool's accounts are out that only a turn answering a
//! person's message gets another one, the work the brake refuses before work
//! is told once, waits for the pool's own date (asking again every few
//! minutes), and goes on as soon as a turn of the conversation completes.

mod common;

use common::Sim;
use daimon_core::contract::AdapterEvent;
use daimon_core::ids::{OriginalId, SessionId, Timestamp, TurnId};
use daimon_core::model::{PoolHold, RefusalReason, TurnResult};

const MINUTE: u64 = 60 * 1000;
const HOLD: PoolHold = PoolHold {
    exhausted: 4,
    threshold: 3,
};

/// A conversation whose first human message was answered.
fn served() -> (Sim, SessionId) {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    (s, sid)
}

/// The adapter refuses the pending turn before work, for quota.
fn refuse(s: &mut Sim, sid: &SessionId, reset: Option<u64>, hold: Option<PoolHold>) -> TurnId {
    let (turn, _) = s.take_prepare(sid).expect("a turn was offered");
    s.event(
        sid,
        AdapterEvent::Outcome {
            turn: turn.clone(),
            result: TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: reset.map(Timestamp),
            },
            ran_tool: None,
            stopped_early: None,
            pool_hold: hold,
        },
    );
    turn
}

fn paused(s: &Sim) -> Vec<String> {
    s.obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Paused by the account pool"))
        .map(|d| d.text.clone())
        .collect()
}

fn inputs_of(s: &mut Sim, sid: &SessionId) -> Option<(TurnId, Vec<OriginalId>)> {
    let (turn, inputs) = s.take_prepare(sid)?;
    Some((turn, inputs.into_iter().map(|i| i.original).collect()))
}

/// Case 2: an automatic turn the brake holds is told once in its
/// conversation, with the reason, the count and the earliest time; a retry
/// the brake holds again tells nothing more.
#[test]
fn an_automatic_hold_is_told_once_with_why_and_when() {
    let (mut s, sid) = served();
    let work = s.module("c1", "heartbeat work");
    let reset = s.now + 60 * MINUTE;
    refuse(&mut s, &sid, Some(reset), Some(HOLD));
    assert_eq!(s.outcome_of(&work), "retained_unsent");
    let told = paused(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("4 of its accounts are out of quota (it holds from 3)"));
    assert!(told[0].contains("only a turn answering a person's message gets another account"));
    assert!(
        told[0].contains("around "),
        "the earliest time: {}",
        told[0]
    );
    assert!(told[0].contains("A message from you here gets one account now"));
    // The pool is asked again in ten minutes, not at its date: still held.
    s.advance(10 * MINUTE);
    refuse(&mut s, &sid, Some(reset), Some(HOLD));
    s.advance(10 * MINUTE);
    refuse(&mut s, &sid, Some(reset), Some(HOLD));
    assert_eq!(paused(&s).len(), 1, "one notice per hold, not per retry");
    // Other automatic work that comes meanwhile is the same hold.
    s.module("c1", "more work");
    refuse(&mut s, &sid, Some(reset), Some(HOLD));
    assert_eq!(paused(&s).len(), 1);
    // A refusal that is not the brake keeps the core's own words.
    assert!(!format!("{:?}", s.obs()).contains("Not started (quota limit)"));
}

/// Case 7: what the brake holds goes on at the pool's date with nobody
/// acting; it never waits for a later date, and the pool is asked again
/// every ten minutes before it. Nothing is asked once nothing is held.
#[test]
fn held_work_goes_on_at_the_pools_date() {
    let (mut s, sid) = served();
    let work = s.module("c1", "heartbeat work");
    // The pool's date is five minutes away: that, not the ten-minute recheck.
    let soon = s.now + 5 * MINUTE;
    refuse(&mut s, &sid, Some(soon), Some(HOLD));
    s.advance(5 * MINUTE - 100);
    assert!(s.take_prepare(&sid).is_none(), "early");
    s.advance(200);
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&work), "settled");
    // A date days away (the session's own account's) is not waited for:
    // the pool is asked again in ten minutes.
    let later = s.module("c1", "more work");
    let at = s.now + 3 * 24 * 60 * MINUTE;
    refuse(&mut s, &sid, Some(at), Some(HOLD));
    s.advance(10 * MINUTE - 100);
    assert!(s.take_prepare(&sid).is_none(), "early");
    s.advance(200);
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&later), "settled");
    // Nothing held: nothing is asked again.
    s.advance(60 * MINUTE);
    assert!(s.take_prepare(&sid).is_none());
}

/// Case 10: a person's message continues the held work now. Its own turn
/// gets the account; once it completes, what the brake held is offered
/// again, in order, and runs.
#[test]
fn a_persons_message_releases_what_the_brake_holds() {
    let (mut s, sid) = served();
    let first = s.module("c1", "first work");
    let at = s.now + 3 * 60 * MINUTE;
    refuse(&mut s, &sid, Some(at), Some(HOLD));
    let second = s.module("c1", "second work");
    let at = s.now + 3 * 60 * MINUTE;
    refuse(&mut s, &sid, Some(at), Some(HOLD));
    let message = s.say("c1", "go on");
    let (turn, inputs) = s.start(&sid);
    let covered: Vec<OriginalId> = inputs.into_iter().map(|i| i.original).collect();
    assert_eq!(covered, vec![message.clone()]);
    s.complete(&sid, &turn, "on it");
    let (_, released) = inputs_of(&mut s, &sid).expect("the held work, offered at once");
    assert_eq!(released, vec![first.clone(), second.clone()], "in order");
    assert_eq!(s.outcome_of(&message), "settled");
}

/// A completed turn offers each quota refusal again once: when the account
/// serves one turn and refuses the next, the work waits again, untold, and
/// nothing is offered until its date or the next completed turn. It never
/// touches work waiting for another reason.
#[test]
fn a_release_cannot_loop() {
    let (mut s, sid) = served();
    let held = s.module("c1", "held work");
    let at = s.now + 3 * 60 * MINUTE;
    refuse(&mut s, &sid, Some(at), Some(HOLD));
    assert_eq!(paused(&s).len(), 1);
    s.say("c1", "go on");
    s.serve(&sid, "served once");
    // Offered again once, and refused again.
    let at = s.now + 3 * 60 * MINUTE;
    refuse(&mut s, &sid, Some(at), Some(HOLD));
    assert_eq!(s.outcome_of(&held), "retained_unsent");
    assert!(
        s.take_prepare(&sid).is_none(),
        "no turn without a completion"
    );
    assert_eq!(paused(&s).len(), 1, "a repeat refusal is not told");
    // A plain quota wait is offered again by a completed turn too; a busy
    // one is not.
    let busy = s.module("c1", "busy work");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    s.say("c1", "again");
    s.serve(&sid, "served twice");
    let (_, released) = inputs_of(&mut s, &sid).expect("the quota wait, offered");
    assert_eq!(released, vec![held]);
    assert_eq!(s.outcome_of(&busy), "retained_unsent");
}
