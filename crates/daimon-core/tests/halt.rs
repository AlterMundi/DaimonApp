//! A person's Stop and the turns that nobody gave (contract 1.15): "Stopped"
//! waits for the adapter's evidence that no turn runs, and says no more.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, Capabilities, ContinuationDecision, Request};
use daimon_core::engine::ConversationBundle;
use daimon_core::ids::{RequestId, SessionId, Timestamp};
use daimon_core::model::StopRecord;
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
    order(s, sid, on).is_some()
}

/// The number of the Stop it is asked for, or let go of.
fn order(s: &mut Sim, sid: &SessionId, on: bool) -> Option<u64> {
    let of = |r: &Request| matches!(r, Request::Halt { on: o, .. } if *o == on);
    match s.take_request(sid, of)? {
        Request::Halt { order, .. } => Some(order),
        _ => None,
    }
}

/// The answer to the last Stop asked for, whether the test took it or not.
fn halted(s: &mut Sim, sid: &SessionId, runs: Option<&str>, background: &[&str]) {
    let order = s.halts.get(sid).copied().unwrap_or_default();
    answers(s, sid, order, runs, background);
}

fn answers(s: &mut Sim, sid: &SessionId, order: u64, runs: Option<&str>, background: &[&str]) {
    let runs = runs.map(Into::into);
    let background = background.iter().map(ToString::to_string).collect();
    s.event(
        sid,
        AdapterEvent::Halted {
            order,
            runs,
            background,
        },
    );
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
        assert_eq!(
            heard.last().unwrap().contains("in its background: make"),
            says
        );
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
        s.advance(config().interrupt_grace_ms - 100);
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
        heard.len() == 5
            && heard[4]
                .contains("ended with its worker, and so did what ran in its background: make."),
        "{heard:?}"
    );
    resume(&mut s).unwrap();
}

/// An answer to a Stop that was resumed says nothing of the next one.
#[test]
fn an_answer_to_an_earlier_stop_does_not_confirm_the_next() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    let first = order(&mut s, &sid, true).unwrap();
    answers(&mut s, &sid, first, None, &[]);
    answers(&mut s, &sid, first, Some("a quick wake"), &[]);
    answers(&mut s, &sid, first, None, &[]);
    resume(&mut s).unwrap();
    assert_eq!(order(&mut s, &sid, false), Some(first));
    stop(&mut s);
    let second = order(&mut s, &sid, true).unwrap();
    assert_ne!(first, second);
    let before = told(&s).len();
    answers(&mut s, &sid, first, None, &[]);
    answers(&mut s, &sid, first, Some("a quick wake"), &[]);
    assert_eq!(told(&s).len(), before);
    assert!(resume(&mut s).is_err(), "the second has no answer");
    answers(&mut s, &sid, second, None, &[]);
    assert!(told(&s).last().unwrap().starts_with("Stopped"));
    resume(&mut s).unwrap();
}

/// A resume whose write fails changes nothing: the next one starts the worker
/// that the Stop ended. So does a Stop's own step.
#[test]
fn a_failed_write_keeps_what_a_stop_holds() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    s.advance(config().interrupt_grace_ms + 1);
    s.exit(&sid);
    s.say("c1", "Go on");
    s.started.clear();
    s.core.inject_commit_failures(1);
    assert!(resume(&mut s).is_err());
    assert!(s.started.is_empty());
    resume(&mut s).unwrap();
    assert!(s.started.iter().any(|(id, _)| *id == sid), "it starts");
    s.boot(&sid);
    s.serve(&sid, "done");
    // What was found is still told once the write that says so succeeds.
    stop(&mut s);
    halted(&mut s, &sid, None, &[]);
    halted(&mut s, &sid, Some("a late wake"), &[]);
    let order = s.halts[&sid];
    let rest = AdapterEvent::Halted {
        order,
        runs: None,
        background: Vec::new(),
    };
    s.core.inject_commit_failures(1);
    let t = s.t();
    assert!(s.core.on_adapter(t, &sid, rest.clone()).is_err());
    let before = told(&s).len();
    s.event(&sid, rest);
    let heard = told(&s);
    assert!(heard.len() == before + 1 && heard[before].contains("a late wake"));
}

/// The worker of a stopped conversation dies by itself: the next one is asked
/// too, and until it answers, or is seen to have ended, nothing is resumed.
#[test]
fn a_new_worker_has_to_confirm_the_stop_too() {
    for says in [true, false] {
        let (mut s, sid) = idle(halts());
        stop(&mut s);
        halted(&mut s, &sid, None, &["make"]);
        s.exit(&sid);
        s.boot(&sid);
        assert!(resume(&mut s).is_err(), "nobody knows what it runs");
        if says {
            halted(&mut s, &sid, None, &[]);
            assert_eq!(told(&s).len(), 1, "nothing new: {:?}", told(&s));
        } else {
            s.advance(config().interrupt_grace_ms + 1);
            assert_eq!(s.ended, std::slice::from_ref(&sid));
            s.advance(60_000);
            assert!(resume(&mut s).is_err(), "its end was not seen");
            let heard = told(&s);
            assert!(
                !heard
                    .iter()
                    .any(|t| t.contains("It ended") || t.starts_with("After")),
                "{heard:?}"
            );
            s.exit(&sid);
            assert!(told(&s).last().unwrap().contains("ended with its worker"));
        }
        resume(&mut s).unwrap();
    }
}

/// A person's resume that meets a new worker which was not heard yet waits for
/// it and is done, once and with nothing said, also where it does not answer;
/// another Stop withdraws it.
#[test]
fn a_resume_waits_for_the_new_worker() {
    for (says, stops) in [(true, false), (false, false), (true, true)] {
        let (mut s, sid) = idle(halts());
        stop(&mut s);
        halted(&mut s, &sid, None, &[]);
        s.exit(&sid);
        s.boot(&sid);
        let before = told(&s);
        let t = s.t();
        s.core.resume_or_tell(t, &c("c1"), human(), None).unwrap();
        s.drain();
        s.say("c1", "Go on");
        assert!(s.take_prepare(&sid).is_none() && told(&s) == before);
        if stops {
            stop(&mut s);
        }
        if says {
            halted(&mut s, &sid, None, &[]);
        } else {
            s.advance(config().interrupt_grace_ms + 1);
            assert!(s.take_prepare(&sid).is_none());
            s.exit(&sid);
            s.boot(&sid);
        }
        if stops {
            assert!(s.take_prepare(&sid).is_none() && told(&s).len() > before.len());
            resume(&mut s).unwrap();
        }
        s.serve(&sid, "done");
    }
}

/// A resume that was kept stands where work is seen before the new worker
/// rests: whoever asks again is told so, not to ask once more, and it is done
/// once, with the line about that work, however the work ends.
#[test]
fn a_kept_resume_stands_when_work_is_found() {
    for (again, ends) in [(true, true), (true, false), (false, true)] {
        let (mut s, sid) = idle(halts());
        stop(&mut s);
        halted(&mut s, &sid, None, &[]);
        s.exit(&sid);
        s.boot(&sid);
        s.say("c1", "Go on");
        let ask = |s: &mut Sim| {
            let t = s.t();
            s.core.resume_or_tell(t, &c("c1"), human(), None).unwrap();
            s.drain();
        };
        ask(&mut s);
        halted(&mut s, &sid, Some("a late wake"), &[]);
        let before = told(&s).len();
        if again {
            ask(&mut s);
        }
        let new = told(&s).split_off(before);
        let stands =
            "Not resumed yet: a late wake. You already asked: I resume it once it has stopped.";
        assert_eq!(new, vec![stands; usize::from(again)]);
        assert!(s.take_prepare(&sid).is_none());
        let before = told(&s).len();
        if ends {
            halted(&mut s, &sid, None, &[]);
        } else {
            s.advance(config().interrupt_grace_ms + 1);
            assert!(s.take_prepare(&sid).is_none() && told(&s).len() == before);
            s.exit(&sid);
            s.boot(&sid);
        }
        s.serve(&sid, "done");
        let new = told(&s).split_off(before);
        assert!(
            new.len() == 1
                && new[0].contains("work was found here: a late wake")
                && new[0].ends_with("I resume it now, as you asked."),
            "{new:?}"
        );
    }
}

/// A pause of the host is not a worker's silence, here either: the grace of a
/// Stop runs only while the host listens.
#[test]
fn a_host_that_did_not_listen_ends_no_worker() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    let grace = config().interrupt_grace_ms;
    s.now += 100 * grace;
    s.advance(1);
    assert!(!s.ended.contains(&sid));
    halted(&mut s, &sid, None, &[]);
    assert!(told(&s).last().unwrap().starts_with("Stopped."));
    // Work seen later has a grace of its own, measured the same way.
    halted(&mut s, &sid, Some("a late wake"), &[]);
    s.now += 100 * grace;
    s.advance(1);
    assert!(!s.ended.contains(&sid));
    s.advance(grace);
    assert!(s.ended.contains(&sid));
}

/// Whoever asked for a resume that work held up is told when it can be.
#[test]
fn a_refused_resume_is_told_when_it_stopped() {
    let (mut s, sid) = idle(halts());
    stop(&mut s);
    halted(&mut s, &sid, None, &[]);
    halted(&mut s, &sid, Some("a late wake"), &[]);
    let t = s.t();
    s.core.resume_or_tell(t, &c("c1"), human(), None).unwrap();
    s.drain();
    assert!(
        s.obs()
            .deliveries
            .iter()
            .any(|d| d.text.starts_with("Not resumed: a late wake"))
    );
    let before = told(&s).len();
    halted(&mut s, &sid, None, &[]);
    assert!(told(&s).len() == before + 1 && resume(&mut s).is_ok());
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

/// The Stop that a conversation moved here with waits in its journal too. It
/// is given while the worker that just started was not asked yet, and nobody
/// is told anything of it; one given here is answered as ever.
#[test]
fn a_stop_that_it_moved_here_with_is_not_said_while_its_worker_starts() {
    let (mut s, _) = idle(halts());
    let t = s.t();
    let ConversationBundle {
        conversation,
        mut docs,
        ..
    } = s.core.export_conversation(&c("c1")).unwrap();
    docs.get_mut("conversation").unwrap().get_mut("c1").unwrap()["stop"] =
        serde_json::to_value(StopRecord::settled(human(), t)).unwrap();
    let mut s = Sim::with(config(), Store::memory().unwrap(), halts());
    let bundle = ConversationBundle::new(conversation, docs);
    s.core.import_conversation(t, &bundle).unwrap();
    s.core.activate_conversation(t, &c("c1"), "test").unwrap();
    s.advance(t.0);
    s.say_taken("c1", "before the Stop", Timestamp(t.0 - 1));
    let sid = s.core.observe().conversations[0].session.clone().unwrap();
    s.boot(&sid);
    assert!(!s.core.stop_confirmed(&c("c1")), "it was not asked yet");
    assert!(s.core.stopped_with(&c("c1"), t));
    let now = s.t();
    s.core.stop_moved(now, &c("c1"), &human()).unwrap();
    s.drain();
    halted(&mut s, &sid, None, &[]);
    assert!(s.core.stop_confirmed(&c("c1")) && s.core.stopped_with(&c("c1"), t));
    assert!(told(&s).is_empty(), "{:?}", told(&s));
    // Resumed, and stopped here.
    resume(&mut s).unwrap();
    let now = s.t();
    let carried = Some(daimon_core::model::AuthorEvidence::Carried);
    (s.core.stop_from(now, &c("c1"), &human(), carried)).unwrap();
    assert!(!s.core.stopped_with(&c("c1"), t));
}

/// One that whoever moved it left closed was stopped by nobody: its person
/// reads how it opens at what they write, once for all that waits, and nothing
/// runs until they open it.
#[test]
fn a_conversation_kept_closed_says_how_it_opens() {
    let (mut s, _) = idle(halts());
    let t = s.t();
    let ConversationBundle {
        conversation,
        mut docs,
        ..
    } = s.core.export_conversation(&c("c1")).unwrap();
    let stop = StopRecord::keeps_closed("sweep", t);
    docs.get_mut("conversation").unwrap().get_mut("c1").unwrap()["stop"] =
        serde_json::to_value(stop).unwrap();
    let mut s = Sim::with(config(), Store::memory().unwrap(), halts());
    let bundle = ConversationBundle::new(conversation, docs);
    s.core.import_conversation(t, &bundle).unwrap();
    s.core.activate_conversation(t, &c("c1"), "test").unwrap();
    s.advance(t.0); // this host's clock is past that one's
    let shut = |s: &Sim| {
        let all = s.obs().deliveries.into_iter();
        all.filter(|d| d.text.contains("kept closed")).count()
    };
    assert_eq!((shut(&s), told(&s).len()), (0, 0));
    // What waited when it moved says nothing now, and hides nothing later.
    s.say_taken("c1", "before", Timestamp(t.0 - 1));
    assert_eq!((shut(&s), told(&s).len()), (0, 0));
    s.say("c1", "one");
    s.say("c1", "two");
    s.drain();
    assert_eq!((shut(&s), told(&s).len()), (1, 0));
    assert!(s.obs().turns.iter().all(|t| t.result.is_some()));
    resume(&mut s).unwrap();
    s.say("c1", "three");
    assert_eq!(shut(&s), 1);
}
