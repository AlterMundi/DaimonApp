//! A person's Stop and the turns that nobody gave (contract 1.14): "Stopped"
//! waits for the adapter's evidence that no turn runs, and says no more.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, Capabilities, ContinuationDecision, Request};
use daimon_core::ids::{RequestId, SessionId};
use daimon_core::{CoreError, Store};

fn halts() -> Capabilities {
    Capabilities {
        halt: true,
        ..caps()
    }
}

fn idle(caps: Capabilities) -> (Sim, SessionId) {
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "Hello");
    s.serve(&sid, "hello");
    (s, sid)
}

fn stop(s: &mut Sim) {
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
}

fn resume(s: &mut Sim) -> Result<(), CoreError> {
    let t = s.t();
    let r = s.core.resume(t, &c("c1"));
    s.drain();
    r
}

fn asked(s: &mut Sim, sid: &SessionId, on: bool) -> bool {
    s.take_request(sid, |r| *r == Request::Halt { on })
        .is_some()
}

fn halted(s: &mut Sim, sid: &SessionId, runs: Option<&str>, background: &[&str]) {
    let runs = runs.map(Into::into);
    let background = background.iter().map(ToString::to_string).collect();
    s.event(sid, AdapterEvent::Halted { runs, background });
}

/// What the person was told of the Stop.
fn told(s: &Sim) -> Vec<String> {
    let all = s.obs().deliveries.into_iter().map(|d| d.text);
    all.filter(|t| t.contains("topp")).collect()
}

#[test]
fn a_turn_that_nobody_gave_ends_before_stopped_is_said() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    assert!(asked(&mut s, &sid, true) && told(&s).is_empty());
    halted(&mut s, &sid, Some("a turn it opened by itself"), &[]);
    halted(&mut s, &sid, Some("a turn it opened by itself"), &[]);
    let waits = s.say("c1", "What now?");
    assert_eq!(told(&s).len(), 1);
    assert!(told(&s)[0].starts_with("Stopping: a turn it opened by itself"));
    assert!(resume(&mut s).is_err(), "it may still run");
    halted(&mut s, &sid, None, &[]);
    let heard = told(&s);
    assert!(
        heard.len() == 2 && heard[1].starts_with("Stopped. Nothing more runs"),
        "{heard:?}"
    );
    assert!(s.take_prepare(&sid).is_none());
    // Resumed, its harness is let go before it is given anything.
    resume(&mut s).unwrap();
    assert!(asked(&mut s, &sid, false));
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&waits), "settled");
    // The next Stop asks again: the answer to the first says nothing of it.
    stop(&mut s);
    assert!(asked(&mut s, &sid, true) && told(&s).len() == 2);
}

#[test]
fn stopped_names_what_goes_on_and_what_nobody_can_tell() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    halted(&mut s, &sid, None, &["cargo build"]);
    let heard = told(&s).pop().unwrap();
    assert!(heard.contains("still running in the background: cargo build"));
    assert!(!heard.contains("Nothing more"), "{heard}");
    let (mut s, sid) = idle(caps());
    stop(&mut s);
    assert!(!asked(&mut s, &sid, true));
    let heard = told(&s).pop().unwrap();
    assert!(heard.contains("cannot say") && !heard.contains("Nothing more"));
}

#[test]
fn no_answer_is_not_stopped() {
    for says in [false, true] {
        let (mut s, sid) = idle(halts());
        stop(&mut s);
        if says {
            halted(&mut s, &sid, Some("a subagent is at work"), &["make"]);
        }
        s.advance(config().interrupt_grace_ms + 1);
        assert_eq!(s.ended, std::slice::from_ref(&sid));
        let heard = told(&s);
        assert!(heard.iter().all(|t| !t.starts_with("Stopped")), "{heard:?}");
        assert!(heard.last().unwrap().starts_with("Not stopped yet"));
        assert!(resume(&mut s).is_err());
        assert_eq!(heard.last().unwrap().contains("ends too: make"), says);
        s.started.clear();
        s.exit(&sid);
        s.advance(60_000);
        assert!(
            s.started.is_empty(),
            "nothing runs, nor starts, until the resume"
        );
        let stopped = told(&s).iter().filter(|t| t.starts_with("Stopped")).count();
        assert_eq!(stopped, 1);
        resume(&mut s).unwrap();
        assert!(s.started.iter().any(|(id, _)| *id == sid), "it starts");
        s.boot(&sid);
        s.say("c1", "Again");
        s.serve(&sid, "again");
    }
}

/// "Stopped" holds until something is seen, however often and however late.
#[test]
fn what_is_seen_after_stopped_is_ended_the_same_way() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    halted(&mut s, &sid, None, &["make"]);
    assert_eq!(told(&s).len(), 1);
    for n in 0..3 {
        s.advance(1_000_000);
        halted(&mut s, &sid, Some("a turn it opened by itself"), &["make"]);
        assert!(resume(&mut s).is_err(), "it may still run");
        s.advance(config().interrupt_grace_ms - 1);
        assert!(s.ended.is_empty(), "its own grace");
        halted(&mut s, &sid, None, &["make"]);
        let heard = told(&s);
        assert_eq!(heard.len(), n + 2, "one line each: {heard:?}");
        assert!(
            heard[n + 1].starts_with("After \"Stopped\", work was found here: a turn it opened")
        );
    }
    // One that does not end takes its worker with it.
    halted(&mut s, &sid, Some("a subagent is at work"), &["make"]);
    s.advance(config().interrupt_grace_ms + 1);
    assert_eq!(s.ended, std::slice::from_ref(&sid));
    assert_eq!(told(&s).len(), 4);
    s.exit(&sid);
    let heard = told(&s);
    assert!(
        heard.len() == 5 && heard[4].contains("ended with its worker"),
        "{heard:?}"
    );
    let said = s.obs().deliveries;
    let gone = said
        .iter()
        .filter(|d| d.text.ends_with("has ended too: make."));
    assert_eq!(gone.count(), 1);
    resume(&mut s).unwrap();
}

#[test]
fn the_goal_of_a_stop_during_such_a_turn_is_resumed_once() {
    let (mut s, sid) = idle(halts());
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "Count".into(), human())
        .unwrap();
    s.drain();
    let turn = s.take_core_continuation(&sid);
    if let Some(turn) = turn {
        s.complete(&sid, &turn, "one");
    }
    stop(&mut s);
    halted(&mut s, &sid, Some("a turn it opened by itself"), &[]);
    // That turn's own stop hook asks to go on: not under a Stop.
    let revision = s.obs().goals[0].revision;
    let ask = AdapterEvent::ContinuationRequest {
        request: RequestId::new("own"),
        goal_revision: revision,
    };
    s.event(&sid, ask);
    let granted = |r: &Request| {
        matches!(
            r,
            Request::Continuation {
                decision: ContinuationDecision::Continue { .. },
                ..
            }
        )
    };
    assert!(s.take_request(&sid, granted).is_none());
    halted(&mut s, &sid, None, &[]);
    assert!(s.take_core_continuation(&sid).is_none());
    resume(&mut s).unwrap();
    s.advance(60_000);
    let turn = s.take_core_continuation(&sid).expect("it goes on");
    assert!(s.take_core_continuation(&sid).is_none(), "once");
    s.complete(&sid, &turn, "two");
}
